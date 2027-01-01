//! The weather's cloud layers, drawn over the sky dome.
//!
//! Skyrim draws its clouds as the shapes of `meshes/sky/clouds.nif`. Each shape is one layer: its
//! position among the mesh root's geometry children is the layer number, and the weather record gives
//! that layer's texture, colour, alpha and scroll speed (skyrim_decomp SPEC-4 sections 6.3 and 8.2). A
//! clear-noon capture of retail 1.7.104.0 agrees: `SkyrimClear` draws its twelve shown layers in
//! ascending order with the record's day colours and alphas.
//!
//! The converter saves that position on each sky shape as `skyChildIndex`. We can't just count the
//! converted meshes, because a shape that a mod scales to zero never makes it into the pack and
//! everything after it would be off by one. Older packs don't have the number or the
//! `weather_cloud_layers` table, so they get a warning and no clouds.
//!
//! Each layer is its own alpha-blended draw, parented to the camera's [`SkyDome`] so it moves and
//! hides with it. The water reflection shows them as well. Still to do: weather transitions and
//! lightning flashes.

use crate::{
    color_pipeline::SceneGradeSource,
    sky::{DOME_RADIUS, DOME_SORT_BIAS, FogLook, RetailSkyInputs, SkyDome, SkyPalette},
    sun::GameClock,
    weather_sky::{SlotWeights, WeatherSky},
    world::environment::{CloudLayer, Weather},
};
use bevy::{
    asset::{LoadState, RecursiveDependencyLoadState, embedded_asset},
    camera::visibility::NoFrustumCulling,
    gltf::{Gltf, GltfMesh, GltfNode},
    image::{
        ImageAddressMode, ImageFilterMode, ImageLoaderSettings, ImageSampler,
        ImageSamplerDescriptor,
    },
    light::NotShadowCaster,
    math::DVec2,
    mesh::MeshVertexBufferLayoutRef,
    pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin},
    prelude::*,
    render::render_resource::{
        AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};

use std::collections::HashMap;

const CLOUD_SHADER: &str = "embedded://engine/shaders/clouds.wgsl";
const CLOUD_MODEL: &str = "meshes/sky/clouds.glb";

/// Layers the retail cloud object holds at most (SPEC-4 section 8.2).
const MAX_LAYERS: u8 = 32;

/// `fWeatherCloudSpeedMax` (SPEC-4 section 3): the speed of byte 254, and minus that of byte 0.
const SPEED_MAX: f32 = 0.1;

/// Texture units a layer moves per second at speed 1 (SPEC-4 section 8.2). Nobody has traced what
/// unit retail's time is in, but seconds match the offsets in our clear-noon capture.
const SCROLL_RATE: f32 = 0.1;

/// The speed byte of both axes when the weather's layer count is zero or less.
const FALLBACK_SPEED: u8 = 0x33;
/// The colours of a layer in that case: sunrise, day, sunset, night.
const FALLBACK_COLOURS: [[u8; 3]; 4] = [
    [0x46, 0x4b, 0x5b],
    [0x9b, 0x9b, 0x9b],
    [0x53, 0x59, 0x6c],
    [0x0f, 0x14, 0x1c],
];
/// The values a weather object holds before its record is read (SPEC-4 section 3).
const DEFAULT_SPEED: u8 = 0x7f;
const DEFAULT_LAYER_COUNT: i32 = 3;

/// Sort gap between two layers. This looks huge, but `f32` only has steps of 64 units out at
/// [`DOME_SORT_BIAS`], and the gap also has to swamp each layer's distance from the camera.
const LAYER_SORT_STEP: f32 = 1.0e6;

/// How much larger the layers are drawn than their mesh, which reaches about 500 units from the
/// camera. The camera they are centred on sees no difference. The mirrored camera of a water
/// reflection stands twice the eye height below it: at 500 units it would see the horizon's clouds
/// high in the sky, so the layers get the size of the dome (see [`DOME_RADIUS`]).
const CLOUD_SCALE: f32 = DOME_RADIUS / 512.0;

/// One shown cloud layer of a weather, ready to blend at any game hour.
#[derive(Debug, Clone, PartialEq)]
pub struct CloudLook {
    /// The position of its shape among the root's geometry children in `clouds.nif`.
    pub layer: u8,
    /// The converted texture path.
    pub texture: String,
    /// Texture units per second.
    velocity: Vec2,
    colours: [[u8; 3]; 4],
    alphas: [f32; 4],
}

impl CloudLook {
    /// The layer colour (record bytes / 255) and alpha for the four time-of-day weights. The alpha
    /// is not limited to 1.
    fn colour_at(&self, weights: SlotWeights) -> Vec4 {
        let mut mixed = Vec4::ZERO;
        for ((rgb, alpha), weight) in self.colours.iter().zip(self.alphas).zip(weights) {
            let [r, g, b] = rgb.map(|byte| f32::from(byte) / 255.0);
            mixed += weight * Vec4::new(r, g, b, alpha);
        }
        mixed.truncate().min(Vec3::ONE).extend(mixed.w)
    }
}

fn speed(byte: u8) -> f32 {
    -SPEED_MAX + f32::from(byte) * 2.0 * SPEED_MAX / 254.0
}

/// The layers `weather` shows, in layer order, plus any layers we refused for a bad texture path.
///
/// A layer at or past the weather's layer count borrows layer 0's colour, alpha and speed but keeps
/// its own texture (SPEC-4 section 6.3).
pub fn cloud_looks(weather: &Weather) -> (Vec<CloudLook>, Vec<u8>) {
    let disabled = weather.disabled_cloud_mask();
    let count = weather
        .authored_cloud_layer_count()
        .unwrap_or(DEFAULT_LAYER_COUNT);
    let record = |layer: u8| {
        weather
            .cloud_layers()
            .iter()
            .find(|cloud| cloud.layer == layer)
    };
    let mut looks = Vec::new();
    let mut refused = Vec::new();
    for cloud in weather.cloud_layers() {
        let layer = cloud.layer;
        let Some(texture) = &cloud.texture else {
            continue;
        };
        if layer >= MAX_LAYERS || disabled >> layer & 1 == 1 {
            continue;
        }
        let Some(texture) = shared::texture_aliases::converted_record_texture_path(texture) else {
            refused.push(layer);
            continue;
        };
        let (colours, alphas, [x, y]) = if count <= 0 {
            (FALLBACK_COLOURS, [1.0; 4], [FALLBACK_SPEED; 2])
        } else {
            let source = if i32::from(layer) < count { layer } else { 0 };
            let values = record(source).cloned().unwrap_or(CloudLayer::default());
            (
                values.colors.map(Option::unwrap_or_default),
                values.alphas.map(|alpha| alpha.unwrap_or(1.0)),
                values.speed.map(|byte| byte.unwrap_or(DEFAULT_SPEED)),
            )
        };
        looks.push(CloudLook {
            layer,
            texture,
            velocity: SCROLL_RATE * Vec2::new(speed(x), speed(y)),
            colours,
            alphas,
        });
    }
    looks.sort_by_key(|look| look.layer);
    (looks, refused)
}

#[derive(ShaderType, Debug, Clone, PartialEq)]
pub struct CloudUniform {
    colour: Vec4,
    params: Vec4,
    retail: Vec4,
}

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct CloudMaterial {
    #[uniform(0)]
    cloud: CloudUniform,
    /// `None` when the texture is not a flat colour image: the layer then draws nothing.
    #[texture(1)]
    #[sampler(2)]
    texture: Option<Handle<Image>>,
    layer: u8,
}

impl CloudMaterial {
    /// Lets `keep` drop a texture the shader can't read before it reaches the GPU. The layer goes
    /// invisible if it does. Returns how many slots were cleared.
    pub(crate) fn sanitize_texture(
        &mut self,
        keep: impl FnOnce(&mut Option<Handle<Image>>) -> bool,
    ) -> usize {
        let kept = keep(&mut self.texture);
        if !kept {
            self.cloud.colour.w = 0.0;
        }
        usize::from(!kept)
    }
}

/// The sort offset of a layer: after the dome, in ascending layer order, before everything else.
fn layer_sort_bias(layer: u8) -> f32 {
    DOME_SORT_BIAS + (f32::from(layer) + 1.0) * LAYER_SORT_STEP
}

impl Material for CloudMaterial {
    fn vertex_shader() -> ShaderRef {
        CLOUD_SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        CLOUD_SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
    }

    fn depth_bias(&self) -> f32 {
        layer_sort_bias(self.layer)
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.vertex.buffers = vec![layout.0.get_layout(&[
            Mesh::ATTRIBUTE_POSITION.at_shader_location(0),
            Mesh::ATTRIBUTE_UV_0.at_shader_location(1),
            Mesh::ATTRIBUTE_COLOR.at_shader_location(2),
        ])?];
        // We're inside the dome, and mirrored reflection cameras can see either side.
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

type Offsets = [DVec2; MAX_LAYERS as usize];

/// How far each layer's texture has moved. Retail keeps a running position per layer, so clouds
/// carry on from where they are when their speed changes instead of jumping ([SPEC-4] section 8.2).
///
/// [SPEC-4]: https://github.com/Mudcrab-Team/skyrim_decomp/blob/main/findings/spec-sky-weather-retail-facts.md
#[derive(Resource, Debug, Default)]
pub struct CloudScroll {
    offsets: Offsets,
    /// The weather that goes, and its layers. They go on from where they were at their own speed.
    leaving: Option<(u32, Offsets)>,
    /// Set for automated captures, otherwise two shots of the same view would never match.
    frozen: bool,
}

impl CloudScroll {
    pub fn from_config(config: &crate::config::EngineConfig) -> Self {
        Self {
            offsets: Default::default(),
            leaving: None,
            frozen: crate::sun::is_frozen_run(config),
        }
    }

    fn advance(&mut self, looks: &[CloudLook], seconds: f64) {
        if self.frozen {
            return;
        }
        scroll(&mut self.offsets, looks, seconds);
    }

    /// The same for the weather that goes, while there is one.
    fn advance_leaving(&mut self, weather: Option<(u32, &[CloudLook])>, seconds: f64) {
        let Some((id, looks)) = weather else {
            self.leaving = None;
            return;
        };
        if self.frozen {
            return;
        }
        let (_, offsets) = match &mut self.leaving {
            Some(leaving) if leaving.0 == id => leaving,
            leaving => leaving.insert((id, self.offsets)),
        };
        scroll(offsets, looks, seconds);
    }

    fn offset(&self, layer: u8, leaves: bool) -> Vec2 {
        let offsets = match &self.leaving {
            Some((_, offsets)) if leaves => offsets,
            _ => &self.offsets,
        };
        offsets
            .get(usize::from(layer))
            .map_or(Vec2::ZERO, |offset| offset.as_vec2())
    }
}

fn scroll(offsets: &mut Offsets, looks: &[CloudLook], seconds: f64) {
    for look in looks {
        if let Some(offset) = offsets.get_mut(usize::from(look.layer)) {
            // The textures repeat, so only the fraction matters.
            *offset = (*offset + look.velocity.as_dvec2() * seconds).fract();
        }
    }
}

/// A drawn cloud layer.
#[derive(Component, Debug)]
struct CloudShape {
    look: CloudLook,
    /// The weather that it belongs to.
    weather: u32,
}

/// The cloud model while it loads, and the shapes read from it.
#[derive(Resource, Default)]
enum CloudModel {
    #[default]
    Unloaded,
    Loading(Handle<Gltf>),
    Ready(Vec<LayerShape>),
    /// Something went wrong and we've already logged it, so don't keep trying.
    Unavailable,
}

#[derive(Debug, Clone)]
pub(crate) struct LayerShape {
    pub layer: u8,
    pub mesh: Handle<Mesh>,
    pub transform: Transform,
}

/// The layers a dome was built for. A weather with other layers replaces them.
#[derive(Component)]
struct BuiltClouds(Vec<(u32, CloudLook)>);

/// The layers of the weather and of the one that it replaces.
fn shown_layers(source: Option<&SceneGradeSource>) -> Vec<(u32, CloudLook)> {
    let Some(source) = source else {
        return Vec::new();
    };
    let leaving = source.turning.as_ref().map(|(weather, _)| weather);
    let weathers = leaving.into_iter().chain(&source.weather);
    let layers = weathers.flat_map(|weather| {
        let form = weather.form_id;
        weather.clouds.iter().map(move |look| (form, look.clone()))
    });
    layers.collect()
}

pub struct CloudsPlugin;

impl Plugin for CloudsPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "shaders/clouds.wgsl");
        let scroll = app
            .world()
            .get_resource::<crate::config::EngineConfig>()
            .map_or_else(CloudScroll::default, CloudScroll::from_config);
        app.insert_resource(scroll)
            .add_plugins(MaterialPlugin::<CloudMaterial>::default())
            .init_resource::<CloudModel>()
            .init_resource::<CloudReadiness>()
            .add_systems(
                Update,
                (
                    load_cloud_model,
                    build_cloud_layers,
                    advance_clouds,
                    read_cloud_readiness,
                )
                    .chain(),
            )
            // After the dome, so both draw this frame's image space.
            .add_systems(PostUpdate, drive_clouds.after(crate::sky::SkyApplied));
    }
}

fn load_cloud_model(
    mut model: ResMut<CloudModel>,
    source: Option<Res<SceneGradeSource>>,
    server: Option<Res<AssetServer>>,
    gltfs: Option<Res<Assets<Gltf>>>,
    nodes: Option<Res<Assets<GltfNode>>>,
    gltf_meshes: Option<Res<Assets<GltfMesh>>>,
    meshes: Option<Res<Assets<Mesh>>>,
) {
    let (Some(server), Some(gltfs), Some(nodes), Some(gltf_meshes), Some(meshes)) =
        (server, gltfs, nodes, gltf_meshes, meshes)
    else {
        return;
    };
    match &*model {
        CloudModel::Unloaded => {
            let shows_clouds = source
                .as_ref()
                .and_then(|source| source.weather.as_ref())
                .is_some_and(|weather| !weather.clouds.is_empty());
            if shows_clouds {
                *model = CloudModel::Loading(server.load(CLOUD_MODEL));
            }
        }
        CloudModel::Loading(handle) => match server.recursive_dependency_load_state(handle) {
            RecursiveDependencyLoadState::Loaded => {
                let Some(gltf) = gltfs.get(handle) else {
                    return;
                };
                let next = match layer_shapes(gltf, &nodes, &gltf_meshes, &meshes) {
                    Ok(shapes) => CloudModel::Ready(shapes),
                    Err(reason) => {
                        warn!("clouds: {CLOUD_MODEL}: {reason}; no clouds are drawn");
                        CloudModel::Unavailable
                    }
                };
                *model = next;
            }
            RecursiveDependencyLoadState::Failed(error) => {
                warn!("clouds: {CLOUD_MODEL} did not load ({error}); no clouds are drawn");
                *model = CloudModel::Unavailable;
            }
            _ => {}
        },
        CloudModel::Ready(_) | CloudModel::Unavailable => {}
    }
}

/// What a mesh primitive says about its cloud layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayerTag {
    /// No layer number: not a cloud shape, or a pack converted before the number.
    Absent,
    Layer(u8),
    /// A readable number past [`MAX_LAYERS`].
    PastLimit(u64),
}

/// Reads the layer number the converter wrote on a sky shape. No number is fine (it's just not a
/// cloud), but one we can't read is an error.
fn layer_tag(extras: Option<&str>) -> Result<LayerTag, String> {
    let Some(extras) = extras else {
        return Ok(LayerTag::Absent);
    };
    let extras: serde_json::Value =
        serde_json::from_str(extras).map_err(|error| format!("unreadable extras: {error}"))?;
    let Some(value) = extras.pointer("/openSkyrim/skyChildIndex") else {
        return Ok(LayerTag::Absent);
    };
    let number = value
        .as_u64()
        .ok_or_else(|| format!("layer number {value} is not a whole number"))?;
    Ok(match u8::try_from(number) {
        Ok(layer) if layer < MAX_LAYERS => LayerTag::Layer(layer),
        _ => LayerTag::PastLimit(number),
    })
}

/// Orders the nodes so every parent comes before its children. `children[i]` holds the positions of
/// node `i`'s children. Two parents or a cycle that no root reaches is an error, because skipping
/// those nodes would quietly lose their shapes.
fn parents_first(children: &[Vec<usize>]) -> Result<Vec<(usize, Option<usize>)>, &'static str> {
    let mut is_child = vec![false; children.len()];
    for &child in children.iter().flatten() {
        *is_child.get_mut(child).ok_or("a child node is missing")? = true;
    }
    let mut pending: Vec<(usize, Option<usize>)> = (0..children.len())
        .filter(|&node| !is_child[node])
        .map(|root| (root, None))
        .collect();
    let mut visited = vec![false; children.len()];
    let mut order = Vec::with_capacity(children.len());
    while let Some((node, parent)) = pending.pop() {
        if std::mem::replace(&mut visited[node], true) {
            return Err("a node has more than one parent");
        }
        order.push((node, parent));
        pending.extend(children[node].iter().map(|&child| (child, Some(node))));
    }
    if order.len() != children.len() {
        return Err("some nodes form a cycle that no root reaches");
    }
    Ok(order)
}

/// Every shape of a sky model with its transform under the sky root.
pub(crate) fn layer_shapes(
    gltf: &Gltf,
    nodes: &Assets<GltfNode>,
    gltf_meshes: &Assets<GltfMesh>,
    meshes: &Assets<Mesh>,
) -> Result<Vec<LayerShape>, String> {
    let loaded: Vec<&GltfNode> = gltf
        .nodes
        .iter()
        .map(|node| nodes.get(node).ok_or("a node is missing"))
        .collect::<Result<_, _>>()?;
    let position: HashMap<_, _> = gltf
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id(), index))
        .collect();
    let children: Vec<Vec<usize>> = loaded
        .iter()
        .map(|node| {
            node.children
                .iter()
                // Point an unknown child past the end so `parents_first` rejects it.
                .map(|child| position.get(&child.id()).copied().unwrap_or(loaded.len()))
                .collect()
        })
        .collect();
    let mut transforms = vec![Transform::IDENTITY; loaded.len()];
    let mut shapes = Vec::new();
    for (index, parent) in parents_first(&children)? {
        let node = loaded[index];
        let transform = parent.map_or(node.transform, |parent| transforms[parent] * node.transform);
        transforms[index] = transform;
        let Some(mesh) = node.mesh.as_ref() else {
            continue;
        };
        let mesh = gltf_meshes.get(mesh).ok_or("a mesh is missing")?;
        for primitive in &mesh.primitives {
            let extras = primitive
                .extras
                .as_ref()
                .map(|extras| extras.value.as_str());
            let layer = match layer_tag(extras) {
                Ok(LayerTag::Layer(layer)) => layer,
                Ok(LayerTag::Absent) => continue,
                Ok(LayerTag::PastLimit(number)) => {
                    info!(
                        "clouds: shape {} is layer {number}; Skyrim draws layers 0 to {}",
                        node.name,
                        MAX_LAYERS - 1
                    );
                    continue;
                }
                Err(reason) => {
                    warn!("clouds: shape {}: {reason}; skipped", node.name);
                    continue;
                }
            };
            let drawable = meshes.get(&primitive.mesh).is_some_and(|mesh| {
                mesh.contains_attribute(Mesh::ATTRIBUTE_UV_0)
                    && mesh.contains_attribute(Mesh::ATTRIBUTE_COLOR)
            });
            if !drawable {
                warn!(
                    "clouds: shape {} (layer {layer}) has no texture coordinates or vertex colours; skipped",
                    node.name
                );
                continue;
            }
            shapes.push(LayerShape {
                layer,
                mesh: primitive.mesh.clone(),
                transform,
            });
        }
    }
    if shapes.is_empty() {
        return Err(
            "no shape carries a usable layer number; convert the game data again with this version"
                .to_owned(),
        );
    }
    shapes.sort_by_key(|shape| shape.layer);
    Ok(shapes)
}

/// A texture of the sky, as its stored bytes.
pub(crate) fn cloud_texture(server: &AssetServer, path: &str) -> Handle<Image> {
    server
        .load_builder()
        .with_settings(|settings: &mut ImageLoaderSettings| {
            // The shader wants the raw bytes in both profiles, so don't let the GPU decode sRGB.
            settings.is_srgb = false;
            // Retail wraps cloud textures and filters them bilinearly (SPEC-4 section 9.3).
            settings.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
                address_mode_u: ImageAddressMode::Repeat,
                address_mode_v: ImageAddressMode::Repeat,
                mag_filter: ImageFilterMode::Linear,
                min_filter: ImageFilterMode::Linear,
                mipmap_filter: ImageFilterMode::Nearest,
                ..default()
            });
        })
        .load(path.to_owned())
}

/// Builds the layers for a new dome, and those of a weather that comes. Those of a weather that is
/// gone go with it.
fn build_cloud_layers(
    mut commands: Commands,
    domes: Query<(Entity, Option<&BuiltClouds>), With<SkyDome>>,
    drawn: Query<(Entity, &ChildOf, &CloudShape)>,
    model: Res<CloudModel>,
    source: Option<Res<SceneGradeSource>>,
    server: Option<Res<AssetServer>>,
    mut materials: ResMut<Assets<CloudMaterial>>,
) {
    let (CloudModel::Ready(shapes), Some(server)) = (&*model, server) else {
        return;
    };
    let wanted = shown_layers(source.as_deref());
    for (dome, built) in &domes {
        if built.is_some_and(|built| built.0 == wanted) {
            continue;
        }
        let here = drawn
            .iter()
            .filter(|(_, parent, _)| parent.parent() == dome);
        for (shape, _, cloud) in here {
            let same = |(weather, look): &(u32, CloudLook)| {
                *weather == cloud.weather && *look == cloud.look
            };
            if !wanted.iter().any(same) {
                commands.entity(shape).despawn();
            }
        }
        let missing = wanted
            .iter()
            .filter(|layer| built.is_none_or(|built| !built.0.contains(layer)));
        for (weather, look) in missing {
            let mut drawn = false;
            // Every mesh we've seen has one shape per layer, but draw all the matches anyway so a
            // mod that splits a layer doesn't lose half of it.
            for shape in shapes.iter().filter(|shape| shape.layer == look.layer) {
                drawn = true;
                let material = materials.add(CloudMaterial {
                    cloud: CloudUniform {
                        colour: Vec4::ZERO,
                        params: Vec4::ZERO,
                        retail: Vec4::ZERO,
                    },
                    texture: Some(cloud_texture(&server, &look.texture)),
                    layer: look.layer,
                });
                commands.spawn((
                    Name::new(format!("Cloud layer {}", look.layer)),
                    CloudShape {
                        look: look.clone(),
                        weather: *weather,
                    },
                    ChildOf(dome),
                    Mesh3d(shape.mesh.clone()),
                    MeshMaterial3d(material),
                    Transform::from_scale(Vec3::splat(CLOUD_SCALE)) * shape.transform,
                    NotShadowCaster,
                    NoFrustumCulling,
                ));
            }
            if !drawn {
                info!(
                    "clouds: the weather shows layer {}, which {CLOUD_MODEL} has no shape for",
                    look.layer
                );
            }
        }
        commands.entity(dome).insert(BuiltClouds(wanted.clone()));
    }
}

fn advance_clouds(
    time: Res<Time>,
    source: Option<Res<SceneGradeSource>>,
    mut scroll: ResMut<CloudScroll>,
) {
    if let Some(weather) = source.as_ref().and_then(|source| source.weather.as_ref()) {
        let seconds = time.delta_secs_f64();
        let before = source.as_ref().and_then(|source| source.turning.as_ref());
        let before = before.map(|(before, _)| (before.form_id, before.clouds.as_slice()));
        scroll.advance_leaving(before, seconds);
        scroll.advance(&weather.clouds, seconds);
    }
}

/// Whether the clouds the weather shows are still loading. An automated shot waits for it.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CloudReadiness {
    pub pending: bool,
    /// The model or a texture did not load, so the view lacks clouds that it should have.
    pub failed: bool,
}

impl CloudReadiness {
    /// Whether a capture must still wait for the clouds.
    pub fn is_pending(&self) -> bool {
        self.pending
    }

    /// Whether the view lacks clouds that did not load.
    pub fn has_failed(&self) -> bool {
        self.failed
    }
}

/// Waits for the model and textures to load or fail. A failure is final and reported apart. Loaded
/// doesn't mean drawn yet, but the shot's quiet window covers those last few frames. A hidden sky,
/// as inside a house, has nothing to wait for.
#[expect(
    clippy::too_many_arguments,
    reason = "a Bevy system: each argument is a resource or query it reads"
)]
fn read_cloud_readiness(
    domes: Query<(Option<&BuiltClouds>, Option<&Visibility>), With<SkyDome>>,
    drawn: Query<&MeshMaterial3d<CloudMaterial>, With<CloudShape>>,
    materials: Res<Assets<CloudMaterial>>,
    model: Res<CloudModel>,
    source: Option<Res<SceneGradeSource>>,
    server: Option<Res<AssetServer>>,
    bodies: Option<Res<crate::sky_bodies::BodiesLoad>>,
    mut readiness: ResMut<CloudReadiness>,
) {
    let looks = shown_layers(source.as_deref());
    let hidden = !domes.is_empty()
        && domes
            .iter()
            .all(|(_, visibility)| visibility == Some(&Visibility::Hidden));
    let shown = !looks.is_empty() && !hidden;
    let failed = shown
        && match &*model {
            CloudModel::Unloaded | CloudModel::Loading(_) => false,
            CloudModel::Unavailable => true,
            // A texture that failed was taken out of its material.
            CloudModel::Ready(_) => drawn
                .iter()
                .filter_map(|material| materials.get(&material.0))
                .any(|material| material.texture.is_none()),
        };
    let pending = shown
        && match &*model {
            CloudModel::Unloaded | CloudModel::Loading(_) => true,
            CloudModel::Unavailable => false,
            CloudModel::Ready(_) => {
                domes
                    .iter()
                    .any(|(built, _)| built.is_none_or(|built| built.0 != looks))
                    || drawn
                        .iter()
                        .filter_map(|material| materials.get(&material.0)?.texture.as_ref())
                        .any(|texture| {
                            server.as_ref().is_some_and(|server| {
                                matches!(
                                    server.get_load_state(texture.id()),
                                    Some(LoadState::NotLoaded | LoadState::Loading)
                                )
                            })
                        })
            }
        };
    // The sun, the moons and the stars are waited for with them.
    let pending = pending || (!hidden && bodies.is_some_and(|bodies| bodies.0));
    readiness.set_if_neq(CloudReadiness { pending, failed });
}

/// The uniform of one layer at `weights`, with its texture moved by `offset`.
fn cloud_uniform(
    look: &CloudLook,
    weights: SlotWeights,
    offset: Vec2,
    brightness: f32,
    retail_sky_scale: Option<f32>,
) -> CloudUniform {
    let (scale, added_light, retail) = match retail_sky_scale {
        Some(sky_scale) => {
            let k = crate::retail_lighting::OUTPUT_SCALE;
            (k * brightness, k * sky_scale, 1.0)
        }
        None => (brightness, 0.0, 0.0),
    };
    CloudUniform {
        colour: look.colour_at(weights),
        params: Vec4::new(offset.x, offset.y, scale, added_light),
        retail: Vec4::new(retail, 0.0, 0.0, 0.0),
    }
}

/// Writes each layer's uniform. Distinguishes failed texture loads from pending loads, and clears
/// failed handles so the layer remains transparent and the error is only logged once.
#[expect(
    clippy::too_many_arguments,
    reason = "a Bevy system: each argument is a resource or query it reads"
)]
fn drive_clouds(
    shapes: Query<(&CloudShape, &MeshMaterial3d<CloudMaterial>)>,
    scroll: Res<CloudScroll>,
    game_clock: Option<Res<GameClock>>,
    source: Option<Res<SceneGradeSource>>,
    palette: Option<Res<SkyPalette>>,
    settings: Option<Res<crate::settings::RenderingSettings>>,
    retail: RetailSkyInputs,
    server: Res<AssetServer>,
    mut materials: ResMut<Assets<CloudMaterial>>,
) {
    let (Some(game_clock), Some(palette)) = (game_clock, palette) else {
        return;
    };

    let Some(weather): Option<&WeatherSky> =
        source.as_ref().and_then(|source| source.weather.as_ref())
    else {
        return;
    };

    let share = source.as_ref().and_then(|source| source.weather_share());
    // silent-ok: the weather above is there, and with it its share.
    let share = share.unwrap_or(1.0);
    let weights = weather.slot_weights_at(game_clock.hour);
    let brightness = crate::sky::scaled_palette(&palette, settings.as_deref()).brightness;
    let sky_scale = (retail.look() == FogLook::Retail).then(|| retail.sky_scale());

    for (shape, material) in &shapes {
        let Some(current) = materials.get(&material.0) else {
            continue;
        };

        // Check whether the texture has permanently failed to load.
        let failed = if let Some(handle) = current.texture.as_ref()
            && let Some(LoadState::Failed(error)) = server.get_load_state(handle.id())
        {
            warn!("Cloud texture failed to load: {error}");
            true
        } else {
            false
        };

        let leaves = shape.weather != weather.form_id;
        let offset = scroll.offset(shape.look.layer, leaves);
        let mut cloud = cloud_uniform(&shape.look, weights, offset, brightness, sky_scale);
        cloud.colour.w *= if leaves { 1.0 - share } else { share };

        if current.texture.is_none() || failed {
            cloud.colour.w = 0.0;
        }

        if (current.cloud != cloud || failed)
            && let Some(mut current) = materials.get_mut(&material.0)
        {
            if failed {
                current.texture = None;
            }

            current.cloud = cloud;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(layer: u8, texture: Option<&str>) -> CloudLayer {
        CloudLayer {
            layer,
            texture: texture.map(str::to_owned),
            speed: [Some(168), Some(114)],
            colors: [
                [layer, 0, 0],
                [layer, 10, 0],
                [layer, 20, 0],
                [layer, 30, 0],
            ]
            .map(Some),
            alphas: [0.5, 1.0, 1.4, 0.0].map(Some),
        }
    }

    fn weather(count: Option<i32>, disabled: u32, clouds: Vec<CloudLayer>) -> Weather {
        Weather {
            clouds,
            disabled_cloud_layers: Some(disabled),
            cloud_layer_count: count,
            ..Default::default()
        }
    }

    #[test]
    fn a_disabled_or_untextured_layer_is_not_shown() {
        let clouds = vec![
            layer(0, Some("Sky\\A.dds")),
            layer(1, None),
            layer(2, Some("Sky\\C.dds")),
            layer(3, Some("..\\escape.dds")),
        ];
        let (looks, refused) = cloud_looks(&weather(Some(29), 0b100, clouds));
        assert_eq!(looks.len(), 1);
        assert_eq!(looks[0].layer, 0);
        assert_eq!(looks[0].texture, "textures/sky/a.ktx2");
        assert_eq!(refused, [3]);
    }

    #[test]
    fn a_layer_past_the_count_takes_the_values_of_layer_zero() {
        let clouds = vec![
            layer(0, None),
            layer(3, Some("a.dds")),
            layer(4, Some("b.dds")),
        ];
        let (looks, _) = cloud_looks(&weather(Some(4), 0, clouds));
        assert_eq!(looks[0].colours[1], [3, 10, 0]);
        assert_eq!(
            looks[1].colours[1],
            [0, 10, 0],
            "layer 4 of 4 reads layer 0"
        );
        assert!(
            looks[1].texture.ends_with("b.ktx2"),
            "its texture stays its own"
        );
    }

    #[test]
    fn a_weather_without_layers_takes_the_compiled_fallback() {
        let (looks, _) = cloud_looks(&weather(Some(0), 0, vec![layer(0, Some("a.dds"))]));
        assert_eq!(looks[0].colours, FALLBACK_COLOURS);
        assert_eq!(looks[0].alphas, [1.0; 4]);
        assert_eq!(looks[0].velocity, SCROLL_RATE * Vec2::splat(speed(0x33)));
    }

    #[test]
    fn the_alpha_is_mixed_by_time_of_day_and_not_limited() {
        let (looks, _) = cloud_looks(&weather(Some(29), 0, vec![layer(0, Some("a.dds"))]));
        assert_eq!(looks[0].colour_at([0.0, 0.0, 1.0, 0.0]).w, 1.4);
        assert!((looks[0].colour_at([0.0, 0.5, 0.5, 0.0]).w - 1.2).abs() < 1.0e-6);
    }

    /// Two layers of the clear-noon capture: the offsets of layer 0 (bytes 168, 114) and layer 3
    /// (172, 127) come from one elapsed time.
    #[test]
    fn scroll_offsets_match_the_retail_capture() {
        assert_eq!(speed(127), 0.0);
        let seconds = 0.045_69 / (SCROLL_RATE * speed(168));
        assert!((SCROLL_RATE * speed(114) * seconds + 0.014_49).abs() < 2.0e-5);
        assert!((SCROLL_RATE * speed(172) * seconds - 0.050_15).abs() < 2.0e-5);
    }

    #[test]
    fn the_retail_uniform_is_the_captured_noon_pixel() {
        let (looks, _) = cloud_looks(&weather(Some(29), 0, vec![layer(0, Some("a.dds"))]));
        let uniform = cloud_uniform(&looks[0], [0.0, 1.0, 0.0, 0.0], Vec2::ZERO, 1.0, Some(0.05));
        // Retail binds k = 0.83333 and k x SkyScale = 0.04167 for `SkyrimClear` at noon.
        assert!((uniform.params.z - 0.833_33).abs() < 1.0e-5);
        assert!((uniform.params.w - 0.041_67).abs() < 1.0e-5);
    }

    /// The dome adds `k x SkyScale` whatever the player's brightness is, so the clouds must too: at
    /// brightness 0 they would turn black over a dome that still has light.
    #[test]
    fn the_players_brightness_scales_the_colour_and_not_the_added_light() {
        let (looks, _) = cloud_looks(&weather(Some(29), 0, vec![layer(0, Some("a.dds"))]));
        for brightness in [0.0, 0.5, 2.0] {
            let uniform = cloud_uniform(
                &looks[0],
                [0.0, 1.0, 0.0, 0.0],
                Vec2::ZERO,
                brightness,
                Some(0.05),
            );
            assert!((uniform.params.w - 0.041_67).abs() < 1.0e-5, "{brightness}");
            assert!((uniform.params.z - 0.833_33 * brightness).abs() < 1.0e-4);
        }
    }

    /// The scene picks its image space in `PostUpdate`. The clouds must read it after the dome does,
    /// or they draw one frame of the old scene's light over the new dome.
    #[test]
    fn the_clouds_use_the_image_space_of_the_same_frame_as_the_dome() {
        use crate::{retail_hdr::RetailImageSpace, sky::SkyPlugin, visual_profile::VisualProfile};
        #[derive(Resource)]
        struct Selected(f32);
        let mut app = cloud_app(vec![shape(0)], vec![layer(0, Some("a.dds"))]);
        app.add_plugins((
            bevy::mesh::MeshPlugin,
            TransformPlugin,
            bevy::camera::visibility::VisibilityPlugin,
            SkyPlugin,
        ))
        .insert_resource(VisualProfile::Skyrim)
        .insert_resource(GameClock {
            hour: 12.0,
            days: 0.0,
            timescale: 0.0,
        })
        .init_resource::<RetailImageSpace>()
        .init_resource::<CloudScroll>()
        .insert_resource(Selected(0.05))
        .add_systems(
            PostUpdate,
            (
                (|selected: Res<Selected>, mut scene: ResMut<RetailImageSpace>| {
                    scene.block.sky_scale = selected.0;
                })
                .before(crate::sky::SkyApplied),
                drive_clouds.after(crate::sky::SkyApplied),
            ),
        );
        let camera = app.world_mut().spawn_empty().id();
        app.world_mut().spawn(SkyDome { camera });
        let added_light = |app: &mut App| {
            let material = app
                .world_mut()
                .query::<&MeshMaterial3d<CloudMaterial>>()
                .single(app.world())
                .unwrap()
                .0
                .clone();
            let materials = app.world().resource::<Assets<CloudMaterial>>();
            materials.get(&material).unwrap().cloud.params.w
        };
        app.update();
        for sky_scale in [0.05, 0.25] {
            app.insert_resource(Selected(sky_scale));
            app.update();
            let expected = crate::retail_lighting::OUTPUT_SCALE * sky_scale;
            assert!(
                (added_light(&mut app) - expected).abs() < 1.0e-6,
                "{sky_scale}"
            );
        }
    }

    /// One texture is missing and one never finishes loading here: only the failed one is dropped.
    #[test]
    fn a_failed_texture_hides_its_layer_and_leaves_the_others() {
        let mut app = cloud_app(
            vec![shape(0), shape(1)],
            vec![layer(0, Some("absent.dds")), layer(1, Some("b.dds"))],
        );
        app.insert_resource(SkyPalette::default())
            .insert_resource(GameClock {
                hour: 12.0,
                days: 0.0,
                timescale: 0.0,
            })
            .init_resource::<CloudScroll>()
            .add_systems(PostUpdate, drive_clouds);
        let camera = app.world_mut().spawn_empty().id();
        app.world_mut().spawn(SkyDome { camera });
        app.world_mut().run_schedule(Update);
        // A handle the server does not load has no load state, like an image still on its way.
        let pending = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .reserve_handle();
        let materials: Vec<_> = app
            .world_mut()
            .query::<(&CloudShape, &MeshMaterial3d<CloudMaterial>)>()
            .iter(app.world())
            .map(|(shape, material)| (shape.look.layer, material.0.clone()))
            .collect();
        let of = |wanted: u8| {
            materials
                .iter()
                .find(|(layer, _)| *layer == wanted)
                .map(|(_, material)| material.clone())
                .unwrap()
        };
        let (missing, waiting) = (of(0), of(1));
        app.world_mut()
            .resource_mut::<Assets<CloudMaterial>>()
            .get_mut(&waiting)
            .unwrap()
            .texture = Some(pending.clone());

        let read = |app: &App, material: &Handle<CloudMaterial>| {
            let materials = app.world().resource::<Assets<CloudMaterial>>();
            let material = materials.get(material).unwrap();
            (material.texture.clone(), material.cloud.colour.w)
        };
        for _ in 0..2_000 {
            app.update();
            if read(&app, &missing).0.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(read(&app, &missing), (None, 0.0));
        assert_eq!(read(&app, &waiting), (Some(pending), 1.0));
    }

    fn readiness(app: &mut App) -> bool {
        app.world_mut()
            .run_system_cached(read_cloud_readiness)
            .unwrap();
        app.world().resource::<CloudReadiness>().pending
    }

    #[test]
    fn a_shot_waits_for_the_model_the_layers_and_the_textures() {
        let mut app = cloud_app(vec![shape(0)], vec![layer(0, Some("absent.dds"))]);
        app.init_resource::<CloudReadiness>();
        let camera = app.world_mut().spawn_empty().id();
        app.world_mut().spawn(SkyDome { camera });

        app.insert_resource(CloudModel::Loading(Handle::default()));
        assert!(readiness(&mut app), "the model is loading");
        app.insert_resource(CloudModel::Unavailable);
        assert!(!readiness(&mut app), "a failed model is final");
        assert!(app.world().resource::<CloudReadiness>().failed);
        let dome = app
            .world_mut()
            .query_filtered::<Entity, With<SkyDome>>()
            .single(app.world())
            .unwrap();
        app.world_mut().entity_mut(dome).insert(Visibility::Hidden);
        app.insert_resource(CloudModel::Loading(Handle::default()));
        assert!(!readiness(&mut app), "a hidden sky waits for nothing");
        app.world_mut().entity_mut(dome).remove::<Visibility>();
        app.insert_resource(CloudModel::Ready(vec![shape(0)]));
        assert!(readiness(&mut app), "the dome has no layers yet");

        app.update();
        // The file does not exist, so the texture ends as a failure, which is final too.
        for _ in 0..2_000 {
            if !readiness(&mut app) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
            app.update();
        }
        assert!(!readiness(&mut app), "a failed texture is final");

        app.insert_resource(source_with(Vec::new()));
        app.insert_resource(CloudModel::Unloaded);
        assert!(
            !readiness(&mut app),
            "a weather without clouds waits for nothing"
        );
    }

    /// Transparent draws sort by distance plus bias. A cloud vertex mean lies within the mesh
    /// radius of the camera, so each layer must stay clear of its neighbours by more than that.
    #[test]
    fn layers_sort_in_order_between_the_dome_and_the_scene() {
        let mut previous = DOME_SORT_BIAS + crate::sky::DOME_RADIUS;
        for layer in 0..MAX_LAYERS {
            let bias = layer_sort_bias(layer);
            assert!(bias - 10_000.0 > previous, "layer {layer}");
            previous = bias + 10_000.0;
        }
        assert!(
            previous < -1.0e6,
            "a scene draw at 1,000,000 units still sorts after"
        );
    }

    /// Absent, unreadable and out of range are three different things to report.
    #[test]
    fn a_layer_tag_tells_absent_from_invalid() {
        let tag = |value: &str| {
            layer_tag(Some(&format!(
                r#"{{"openSkyrim":{{"skyChildIndex":{value}}}}}"#
            )))
        };
        assert_eq!(tag("28"), Ok(LayerTag::Layer(28)));
        assert_eq!(tag("32"), Ok(LayerTag::PastLimit(32)));
        assert_eq!(tag("70000"), Ok(LayerTag::PastLimit(70_000)));
        for invalid in ["-1", "1.5", "\"3\"", "null"] {
            assert!(tag(invalid).is_err(), "{invalid}");
        }
        assert_eq!(layer_tag(None), Ok(LayerTag::Absent));
        assert_eq!(layer_tag(Some("{}")), Ok(LayerTag::Absent));
        assert!(layer_tag(Some("not json")).is_err());
    }

    #[test]
    fn a_node_order_puts_parents_first_and_refuses_what_it_cannot_reach() {
        // Node 2 is the root of 0 and 1; node 3 is a root of its own.
        let order = parents_first(&[vec![], vec![], vec![0, 1], vec![]]).unwrap();
        assert_eq!(order.len(), 4);
        let at = |node| order.iter().position(|(other, _)| *other == node).unwrap();
        assert!(at(2) < at(0) && at(2) < at(1));
        assert!(order.contains(&(0, Some(2))) && order.contains(&(3, None)));

        let cycle = [vec![], vec![2], vec![1]];
        assert!(parents_first(&cycle).is_err(), "1 and 2 hold each other");
        assert!(
            parents_first(&[vec![2], vec![2], vec![]]).is_err(),
            "two parents"
        );
        assert!(parents_first(&[vec![7]]).is_err(), "a missing child");
        assert!(parents_first(&[vec![0]]).is_err(), "its own child");
    }

    #[test]
    fn a_layer_that_changes_speed_goes_on_from_where_it_is() {
        let look = |x: u8| {
            let mut cloud = layer(0, Some("a.dds"));
            cloud.speed = [Some(x), Some(127)];
            cloud_looks(&weather(Some(29), 0, vec![cloud])).0
        };
        let mut scroll = CloudScroll::default();
        scroll.advance(&look(254), 10.0);
        assert!((scroll.offset(0, false).x - 0.1).abs() < 1.0e-6);
        scroll.advance(&look(0), 4.0);
        assert!((scroll.offset(0, false).x - 0.06).abs() < 1.0e-6);
        // The one that goes keeps its way, and the one that comes starts where it was.
        scroll.advance_leaving(Some((1, &look(254))), 10.0);
        scroll.advance(&look(0), 1.0);
        assert!((scroll.offset(0, true).x - 0.16).abs() < 1.0e-6);
        assert!((scroll.offset(0, false).x - 0.05).abs() < 1.0e-6);
        scroll.advance_leaving(None, 1.0);
        scroll.advance(&look(254), 1.0);
        scroll.frozen = true;
        scroll.advance(&look(254), 10.0);
        assert!(
            (scroll.offset(0, false).x - 0.06).abs() < 1.0e-6,
            "a capture stays still"
        );
    }

    fn cloud_app(shapes: Vec<LayerShape>, clouds: Vec<CloudLayer>) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<CloudMaterial>()
            .insert_resource(CloudModel::Ready(shapes))
            .insert_resource(source_with(clouds))
            .add_systems(Update, build_cloud_layers);
        app
    }

    fn source_with(clouds: Vec<CloudLayer>) -> SceneGradeSource {
        let mut source = SceneGradeSource::default();
        source.weather = Some(WeatherSky::for_cloud_tests(
            cloud_looks(&weather(Some(29), 0, clouds)).0,
        ));
        source
    }

    fn shape(layer: u8) -> LayerShape {
        LayerShape {
            layer,
            mesh: Handle::default(),
            transform: Transform::IDENTITY,
        }
    }

    /// The drawn layers of every dome, with their dome.
    fn drawn(app: &mut App) -> Vec<(Entity, u8)> {
        let mut drawn: Vec<_> = app
            .world_mut()
            .query::<(&ChildOf, &CloudShape)>()
            .iter(app.world())
            .map(|(parent, shape)| (parent.parent(), shape.look.layer))
            .collect();
        drawn.sort();
        drawn
    }

    /// A camera mirrored in the water 500 units below the eye still sees a cloud near where the
    /// main camera does.
    #[test]
    fn a_mirrored_camera_sees_the_clouds_in_their_place() {
        let mut app = cloud_app(vec![shape(0)], vec![layer(0, Some("a.dds"))]);
        let camera = app.world_mut().spawn_empty().id();
        app.world_mut().spawn(SkyDome { camera });
        app.update();
        let transform = *app
            .world_mut()
            .query_filtered::<&Transform, With<CloudShape>>()
            .single(app.world())
            .unwrap();
        let cloud = Vec3::new(500.0, 100.0, 0.0);
        let drawn = transform.transform_point(cloud);
        assert!(drawn.angle_between(cloud) < 1.0e-3);
        let mirrored = drawn + Vec3::Y * 1000.0;
        assert!(mirrored.angle_between(cloud).to_degrees() < 2.0);
    }

    #[test]
    fn a_weather_change_replaces_the_layers_of_a_built_dome() {
        let clouds = |first: &str| vec![layer(0, Some(first)), layer(1, Some("b.dds"))];
        let mut app = cloud_app(vec![shape(0), shape(1), shape(2)], clouds("a.dds"));
        let camera = app.world_mut().spawn_empty().id();
        let dome = app.world_mut().spawn(SkyDome { camera }).id();
        app.update();
        assert_eq!(drawn(&mut app), [(dome, 0), (dome, 1)]);
        app.update();
        assert_eq!(
            drawn(&mut app).len(),
            2,
            "the same weather builds nothing new"
        );

        app.insert_resource(source_with(vec![
            layer(0, Some("changed.dds")),
            layer(2, Some("c.dds")),
        ]));
        app.update();
        assert_eq!(drawn(&mut app), [(dome, 0), (dome, 2)]);
        let textures: Vec<_> = app
            .world_mut()
            .query::<&CloudShape>()
            .iter(app.world())
            .map(|shape| shape.look.texture.clone())
            .collect();
        assert!(textures.contains(&"textures/changed.ktx2".to_owned()));
    }

    #[test]
    fn a_layer_split_into_two_shapes_draws_both() {
        let mut app = cloud_app(
            vec![shape(0), shape(0)],
            vec![layer(0, Some("a.dds")), layer(5, Some("b.dds"))],
        );
        let camera = app.world_mut().spawn_empty().id();
        let dome = app.world_mut().spawn(SkyDome { camera }).id();
        app.update();
        assert_eq!(
            drawn(&mut app),
            [(dome, 0), (dome, 0)],
            "layer 5 has no shape"
        );
    }
}
