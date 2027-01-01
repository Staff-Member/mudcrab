//! The sun disc and its glare, the two moons and the stars.
//!
//! The paths, fades, sizes and blends are those of the sky findings (SPEC-4 sections 8.3 to 8.5,
//! 9.1 and 9.3). Every body adds to the dome behind it and is drawn before the clouds. The colours
//! come from the weather, the textures and the moons from the climate.
//!
//! STAND-IN(#891): the glare belongs after the composite with a size that follows an occlusion
//! query. Here it is a disc like the sun's that the land hides.

use crate::{
    clouds::{LayerShape, cloud_texture, layer_shapes},
    color_pipeline::SceneGradeSource,
    config::EngineConfig,
    sky::{DOME_RADIUS, DOME_SORT_BIAS, FogLook, RetailSkyInputs, SkyDome, SkyPalette},
    streaming::ActiveSpace,
    sun::{GameClock, sun_alpha, sun_disc_position, world_sun_inputs},
    world::environment::EnvironmentCatalog,
};
use bevy::{
    asset::{LoadState, RecursiveDependencyLoadState, embedded_asset},
    camera::visibility::NoFrustumCulling,
    gltf::{Gltf, GltfMesh, GltfNode},
    light::NotShadowCaster,
    mesh::MeshVertexBufferLayoutRef,
    pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin},
    prelude::*,
    render::render_resource::{
        AsBindGroup, BlendComponent, BlendFactor, BlendOperation, BlendState,
        RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};
use shared::coordinates::creation_to_runtime_vector;

const SHADER: &str = "embedded://engine/shaders/sky_bodies.wgsl";
/// STAND-IN(#891): the climate names its own star model; the converted climates lack it.
const STAR_MODEL: &str = "meshes/sky/stars.glb";
/// STAND-IN(#891): the textures of the shapes of the game's star model, which the converted model
/// lacks.
const STAR_TEXTURES: [&str; 4] = [
    "Sky\\SkyrimConstellations01.dds",
    "Sky\\SkyrimConstellations02.dds",
    "Sky\\SkyrimGalaxy.dds",
    "Sky\\SkyStars.dds",
];
const MOON_MASK: &str = "Sky\\MoonShadow.dds";
/// The phases in their order; a climate says how many days each one lasts.
const PHASES: [&str; 8] = [
    "full",
    "three_wan",
    "half_wan",
    "one_wan",
    "new",
    "one_wax",
    "half_wax",
    "three_wax",
];
/// The distance of the moons, in units of the sky.
const MOON_DISTANCE: f32 = 512.0;
/// Units of the world in a unit of the sky. The sky is drawn behind everything at any size.
const SCALE: f32 = DOME_RADIUS / MOON_DISTANCE;
/// Half sizes of the sun's disc and its glare (`fSunBaseSize`, `fSunGlareSize`).
const SUN_SIZE: f32 = 425.0;
const GLARE_SIZE: f32 = 600.0;
/// `fSunGlareMultiplier`.
const GLARE_BOOST: f32 = 2.0;
/// `fStarsRotateDays` and the axis of the turning sky, as `Skyrim.esm` has them.
const STAR_DAYS: f64 = 1.002_7;
const STAR_AXIS: [f32; 3] = [-0.09, 0.35, 1.0];

/// The settings of a moon, as `Skyrim.esm` has them over the built-in ones.
#[derive(Debug)]
struct MoonPath {
    name: &'static str,
    /// Its bit in the climate's moon byte.
    bit: u8,
    /// Degrees in an hour.
    speed: f64,
    /// How far its path leans to the east, in degrees.
    lean: f64,
    size: f32,
    /// Degrees over the horizon where it starts to fade, and where it is gone.
    fade: (f64, f64),
}

const MOONS: [MoonPath; 2] = [
    MoonPath {
        name: "Masser",
        bit: 0x80,
        speed: 15.0,
        lean: 35.0,
        size: 90.0,
        fade: (35.0, 20.0),
    },
    MoonPath {
        name: "Secunda",
        bit: 0x40,
        speed: 18.0,
        lean: 50.0,
        size: 40.0,
        fade: (35.0, 20.0),
    },
];
/// `fMasserAngleShadowEarlyFade` and the same of Secunda, in degrees.
const MASK_EARLY: f64 = 0.5;

impl MoonPath {
    /// The angle on its path: it rises at 0, is highest at 90 and sets at 180.
    fn angle(&self, clock: &GameClock) -> f64 {
        (90.0 + self.speed * (clock.days() * 24.0 + clock.hour())).rem_euclid(360.0)
    }

    /// How much of it shows at an angle, when it is gone at `end`.
    #[allow(clippy::cast_possible_truncation, reason = "a share is at most 1")]
    fn share(&self, angle: f64, end: f64) -> f32 {
        if angle > 180.0 {
            return 0.0;
        }
        let over = angle.min(180.0 - angle);
        ((over - end) / (self.fade.0 - self.fade.1)).clamp(0.0, 1.0) as f32
    }

    fn place(&self, angle: f64) -> Quad {
        let (sin, cos) = angle.to_radians().sin_cos();
        let (lean_sin, lean_cos) = self.lean.to_radians().sin_cos();
        let vector = |x: f64, y: f64, z: f64| {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a direction needs no more than f32"
            )]
            Vec3::from(creation_to_runtime_vector([x as f32, y as f32, z as f32]))
        };
        Quad {
            centre: vector(lean_sin, lean_cos * cos, lean_cos * sin) * MOON_DISTANCE,
            right: vector(lean_cos, -lean_sin * cos, -lean_sin * sin),
            up: vector(0.0, -sin, cos),
            size: self.size,
        }
    }
}

/// The phase after so many days (`byte` is the climate's moon byte).
fn phase(byte: u8, days: f64) -> usize {
    let length = f64::from(byte & 63);
    if length == 0.0 {
        return 0;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the number is from 0 to 8"
    )]
    let phase = (days.rem_euclid(8.0 * length) / length) as usize;
    phase.min(PHASES.len() - 1)
}

/// A square in the sky, seen from its middle.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Quad {
    centre: Vec3,
    right: Vec3,
    up: Vec3,
    /// Half the length of a side.
    size: f32,
}

impl Quad {
    /// A square that faces the middle of the sky, its upper side up.
    fn facing(centre: Vec3, size: f32) -> Self {
        let toward = centre.normalize_or(Vec3::Y);
        let right = toward.cross(Vec3::Y).normalize_or(Vec3::X);
        Self {
            centre,
            right,
            up: right.cross(toward),
            size,
        }
    }

    fn transform(&self) -> Transform {
        let back = self.right.cross(self.up);
        Transform {
            translation: self.centre * SCALE,
            rotation: Quat::from_mat3(&Mat3::from_cols(self.right, self.up, back)),
            scale: Vec3::splat(self.size * SCALE),
        }
    }
}

/// The turn of the stars.
fn star_turn(clock: &GameClock) -> Quat {
    let days = clock.days() + clock.hour() / 24.0;
    let axis = Vec3::from(creation_to_runtime_vector(STAR_AXIS)).normalize();
    #[allow(clippy::cast_possible_truncation, reason = "an angle fits into f32")]
    let angle = (std::f64::consts::TAU * (days / STAR_DAYS).fract()) as f32;
    // The sky turns against the axis.
    Quat::from_axis_angle(axis, -angle)
}

#[derive(ShaderType, Debug, Clone, PartialEq)]
struct BodyUniform {
    /// The colour as record bytes / 255, and how much of the body shows.
    colour: Vec4,
    /// x: the scale of the colour. y: the light added to it. z: 1 for the `skyrim` pixel on raw
    /// bytes. w: 1 for stars.
    params: Vec4,
    /// Of each moon that hides stars: the way to its middle, and its right and upper sides so that
    /// they measure 1 at its edge. w of the first is 1 when it hides stars.
    moons: [Vec4; 6],
}

impl BodyUniform {
    const HIDDEN: Self = Self {
        colour: Vec4::ZERO,
        params: Vec4::ZERO,
        moons: [Vec4::ZERO; 6],
    };
}

/// A body that adds its light to the sky.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct SkyBodyMaterial {
    #[uniform(0)]
    body: BodyUniform,
    #[texture(1)]
    #[sampler(2)]
    texture: Option<Handle<Image>>,
    /// The shape of the moons, for the stars behind them.
    #[texture(3)]
    mask: Option<Handle<Image>>,
}

impl SkyBodyMaterial {
    /// Lets `keep` drop a texture that the shader cannot read. Returns how many were dropped.
    pub(crate) fn sanitize_textures(
        &mut self,
        mut keep: impl FnMut(&mut Option<Handle<Image>>) -> bool,
    ) -> usize {
        usize::from(!keep(&mut self.texture)) + usize::from(!keep(&mut self.mask))
    }
}

impl Material for SkyBodyMaterial {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
    }

    fn depth_bias(&self) -> f32 {
        // After the dome, before the lowest clouds.
        DOME_SORT_BIAS + 5.0e5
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
        ])?];
        descriptor.primitive.cull_mode = None;
        let targets = descriptor
            .fragment
            .iter_mut()
            .flat_map(|fragment| &mut fragment.targets);
        for target in targets.flatten() {
            target.blend = Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::SrcAlpha,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
                alpha: BlendComponent {
                    src_factor: BlendFactor::Zero,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
            });
        }
        Ok(())
    }
}

/// What a drawn body is.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
enum Body {
    Sun,
    Glare,
    /// A moon by its number, and the phase that it was given.
    Moon(usize, Option<usize>),
    /// A shape of the star model, with its place in it.
    Stars(Transform),
}

/// The star model while it loads, and its shapes.
#[derive(Resource, Default)]
enum StarModel {
    #[default]
    Unloaded,
    Loading(Handle<Gltf>),
    Ready(Vec<LayerShape>),
    /// It failed, which is logged, so it is not tried again.
    Unavailable,
}

/// Whether the stars or a picture of the sun or a moon still load. An automated shot waits for it.
#[derive(Resource, Debug, Default, PartialEq)]
pub struct BodiesLoad(pub bool);

fn wait_for_bodies(
    model: Res<StarModel>,
    source: Option<Res<SceneGradeSource>>,
    bodies: Query<(&Body, &MeshMaterial3d<SkyBodyMaterial>)>,
    materials: Res<Assets<SkyBodyMaterial>>,
    server: Option<Res<AssetServer>>,
    mut load: ResMut<BodiesLoad>,
) {
    let (Some(source), Some(server)) = (source, server) else {
        return;
    };
    let model = matches!(*model, StarModel::Unloaded | StarModel::Loading(_));
    // A moon of a new dome asks for its picture only later in the frame.
    let moons = bodies
        .iter()
        .any(|(body, _)| matches!(body, Body::Moon(_, None)));
    let mut pictures = bodies
        .iter()
        .filter_map(|(_, material)| materials.get(&material.0))
        .flat_map(|material| [&material.texture, &material.mask])
        .flatten();
    let pictures = pictures.any(|picture| {
        let state = server.get_load_state(picture.id());
        matches!(state, Some(LoadState::NotLoaded | LoadState::Loading))
    });
    load.set_if_neq(BodiesLoad(
        source.weather.is_some() && (model || moons || pictures),
    ));
}

/// The bodies of a dome: for which climate, and whether the stars are there.
#[derive(Component, Debug, PartialEq)]
struct BuiltBodies {
    climate: Option<u32>,
    stars: bool,
}

pub struct SkyBodiesPlugin;

impl Plugin for SkyBodiesPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "shaders/sky_bodies.wgsl");
        app.add_plugins(MaterialPlugin::<SkyBodyMaterial>::default())
            .init_resource::<StarModel>()
            .init_resource::<BodiesLoad>()
            .add_systems(Update, (load_stars, build_bodies, wait_for_bodies).chain())
            .add_systems(
                PostUpdate,
                move_bodies.before(bevy::transform::TransformSystems::Propagate),
            )
            // After the dome, so both draw this frame's image space.
            .add_systems(
                PostUpdate,
                light_bodies
                    .after(crate::sky::SkyApplied)
                    .after(move_bodies),
            );
    }
}

fn load_stars(
    mut model: ResMut<StarModel>,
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
        StarModel::Unloaded => {
            if source.is_some_and(|source| source.weather.is_some()) {
                *model = StarModel::Loading(server.load(STAR_MODEL));
            }
        }
        StarModel::Loading(handle) => match server.recursive_dependency_load_state(handle) {
            RecursiveDependencyLoadState::Loaded => {
                let Some(gltf) = gltfs.get(handle) else {
                    return;
                };
                *model = match layer_shapes(gltf, &nodes, &gltf_meshes, &meshes) {
                    Ok(shapes) => StarModel::Ready(shapes),
                    Err(reason) => {
                        warn!("stars: {STAR_MODEL}: {reason}; no stars are drawn");
                        StarModel::Unavailable
                    }
                };
            }
            RecursiveDependencyLoadState::Failed(error) => {
                warn!("stars: {STAR_MODEL} did not load ({error}); no stars are drawn");
                *model = StarModel::Unavailable;
            }
            _ => {}
        },
        StarModel::Ready(_) | StarModel::Unavailable => {}
    }
}

/// A texture that a record names. `None` is logged once by the caller's single build.
fn texture(server: &AssetServer, path: &str) -> Option<Handle<Image>> {
    let converted = shared::texture_aliases::converted_record_texture_path(path);
    if converted.is_none() {
        warn!("the sky does not draw {path}: the path is not safe");
    }
    converted.map(|path| cloud_texture(server, &path))
}

/// The world whose sky the player sees.
fn world_here(space: Option<&ActiveSpace>, config: &EngineConfig) -> u32 {
    space.map_or(config.worldspace_id(), |space| {
        space.exterior_worldspace(config.worldspace_id())
    })
}

/// Gives a dome the bodies of its climate.
#[expect(
    clippy::too_many_arguments,
    reason = "a Bevy system: each argument is a resource or query it reads"
)]
fn build_bodies(
    mut commands: Commands,
    domes: Query<(Entity, Option<&BuiltBodies>), With<SkyDome>>,
    drawn: Query<(Entity, &ChildOf), With<Body>>,
    model: Res<StarModel>,
    catalog: Option<Res<EnvironmentCatalog>>,
    space: Option<Res<ActiveSpace>>,
    config: Option<Res<EngineConfig>>,
    server: Option<Res<AssetServer>>,
    source: Option<Res<SceneGradeSource>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<SkyBodyMaterial>>,
) {
    let (Some(catalog), Some(server), Some(config), Some(source)) =
        (catalog, server, config, source)
    else {
        return;
    };
    if source.weather.is_none() {
        return;
    }
    let climate = catalog.worldspace_climate(world_here(space.as_deref(), &config));
    let stars: &[LayerShape] = match &*model {
        StarModel::Ready(shapes) => shapes,
        _ => &[],
    };
    let wanted = BuiltBodies {
        climate,
        stars: !stars.is_empty(),
    };
    for (dome, built) in &domes {
        if built == Some(&wanted) {
            continue;
        }
        for (old, _) in drawn.iter().filter(|(_, parent)| parent.parent() == dome) {
            commands.entity(old).despawn();
        }
        let square = meshes.add(Rectangle::new(2.0, 2.0));
        let mut spawn = |name: String, body, mesh, texture, mask| {
            let material = materials.add(SkyBodyMaterial {
                body: BodyUniform::HIDDEN,
                texture,
                mask,
            });
            commands.spawn((
                Name::new(name),
                body,
                ChildOf(dome),
                Mesh3d(mesh),
                MeshMaterial3d(material),
                Transform::IDENTITY,
                Visibility::Hidden,
                NotShadowCaster,
                NoFrustumCulling,
            ));
        };
        for shape in stars {
            let Some(path) = STAR_TEXTURES.get(usize::from(shape.layer)) else {
                info!("stars: shape {} has no texture", shape.layer);
                continue;
            };
            spawn(
                format!("Stars {}", shape.layer),
                Body::Stars(shape.transform),
                shape.mesh.clone(),
                texture(&server, path),
                texture(&server, MOON_MASK),
            );
        }
        if let Some(look) = climate.and_then(|climate| catalog.climate_bodies(climate)) {
            // A climate without the byte has no moons.
            let moons = look.moons.unwrap_or(0);
            for (number, moon) in MOONS.iter().enumerate() {
                if moons & moon.bit != 0 {
                    let body = Body::Moon(number, None);
                    spawn(moon.name.to_owned(), body, square.clone(), None, None);
                }
            }
            for (name, body, path) in [
                ("Sun", Body::Sun, &look.sun),
                ("Sun glare", Body::Glare, &look.glare),
            ] {
                if let Some(path) = path {
                    let image = texture(&server, path);
                    spawn(name.to_owned(), body, square.clone(), image, None);
                }
            }
        }
        commands.entity(dome).insert(BuiltBodies { ..wanted });
    }
}

/// Puts every body where it is at this hour.
fn move_bodies(
    clock: Option<Res<GameClock>>,
    catalog: Option<Res<EnvironmentCatalog>>,
    space: Option<Res<ActiveSpace>>,
    config: Option<Res<EngineConfig>>,
    mut bodies: Query<(&Body, &mut Transform)>,
) {
    let (Some(clock), Some(catalog), Some(config)) = (clock, catalog, config) else {
        return;
    };
    let sun = world_sun_inputs(
        &config,
        Some(&catalog),
        world_here(space.as_deref(), &config),
    )
    .and_then(|(_, timing, settings)| sun_disc_position(clock.hour(), timing, settings));
    for (body, mut transform) in &mut bodies {
        let place = match body {
            Body::Sun | Body::Glare => {
                let size = if *body == Body::Sun {
                    SUN_SIZE
                } else {
                    GLARE_SIZE
                };
                let Some(sun) = sun else { continue };
                Quad::facing(sun, size).transform()
            }
            Body::Moon(number, _) => {
                let moon = &MOONS[*number];
                moon.place(moon.angle(&clock)).transform()
            }
            Body::Stars(shape) => Transform {
                translation: Vec3::ZERO,
                rotation: star_turn(&clock),
                scale: Vec3::splat(SCALE),
            }
            .mul_transform(*shape),
        };
        transform.set_if_neq(place);
    }
}

/// Gives every body its light and the moons their phase.
#[expect(
    clippy::too_many_arguments,
    reason = "a Bevy system: each argument is a resource or query it reads"
)]
fn light_bodies(
    clock: Option<Res<GameClock>>,
    catalog: Option<Res<EnvironmentCatalog>>,
    space: Option<Res<ActiveSpace>>,
    config: Option<Res<EngineConfig>>,
    source: Option<Res<SceneGradeSource>>,
    palette: Option<Res<SkyPalette>>,
    settings: Option<Res<crate::settings::RenderingSettings>>,
    retail: RetailSkyInputs,
    server: Option<Res<AssetServer>>,
    mut bodies: Query<(&mut Body, &mut Visibility, &MeshMaterial3d<SkyBodyMaterial>)>,
    mut materials: ResMut<Assets<SkyBodyMaterial>>,
) {
    let (Some(clock), Some(catalog), Some(config), Some(palette), Some(server)) =
        (clock, catalog, config, palette, server)
    else {
        return;
    };
    let Some(weather) = source.as_ref().and_then(|source| source.weather.as_ref()) else {
        return;
    };
    let hour = clock.hour();
    let world = world_here(space.as_deref(), &config);
    let climate = catalog.worldspace_climate(world);
    // Without a path of its own a world has no sun to draw.
    let sun = world_sun_inputs(&config, Some(&catalog), world)
        .and_then(|(_, timing, settings)| sun_alpha(hour, timing, settings))
        .unwrap_or(0.0);
    // None shows from the middle of the sunrise to the middle of the sunset, as the night's colours.
    let [.., stars] = weather.slot_weights_at(hour);
    let colours = weather.body_colours(hour);
    let phase = climate
        .and_then(|climate| catalog.climate_bodies(climate))
        .and_then(|look| look.moons)
        .map_or(0, |byte| phase(byte, clock.days()));
    // The colour of the moons is what makes them drawn, and with them what they hide.
    let moonlit = colours.moon != Vec3::ZERO;
    let mut hiding = [Vec4::ZERO; 6];
    for (body, ..) in &bodies {
        if let Body::Moon(number, _) = body {
            let moon = &MOONS[*number];
            let angle = moon.angle(&clock);
            if moonlit && stars > 0.0 && moon.share(angle, moon.fade.1 - MASK_EARLY) > 0.0 {
                let quad = moon.place(angle);
                let reach = MOON_DISTANCE / quad.size;
                let vectors = &mut hiding[number * 3..][..3];
                vectors[0] = (quad.centre / MOON_DISTANCE).extend(1.0);
                vectors[1] = (quad.right * reach).extend(0.0);
                vectors[2] = (quad.up * reach).extend(0.0);
            }
        }
    }
    let brightness = crate::sky::scaled_palette(&palette, settings.as_deref()).brightness;
    let is_retail = retail.look() == FogLook::Retail;
    let k = if is_retail {
        crate::retail_lighting::OUTPUT_SCALE
    } else {
        1.0
    };
    let added = if is_retail {
        k * retail.sky_scale()
    } else {
        0.0
    };
    let raw = f32::from(u8::from(is_retail));
    for (mut body, mut visibility, handle) in &mut bodies {
        let (colour, share, added, star) = match *body {
            Body::Sun => (colours.sun, sun, added, 0.0),
            Body::Glare => (
                colours.glare * GLARE_BOOST,
                sun * colours.glare_share,
                0.0,
                0.0,
            ),
            Body::Moon(number, _) => {
                let moon = &MOONS[number];
                let share = moon.share(moon.angle(&clock), moon.fade.1);
                (colours.moon, share, 0.0, 0.0)
            }
            Body::Stars(_) => (colours.stars, stars, added, 1.0),
        };
        if let Body::Moon(number, shown) = *body
            // A moon changes only while nobody sees it.
            && (shown.is_none() || (shown != Some(phase) && share <= 0.0))
        {
            let path = format!("Sky\\{}_{}.dds", MOONS[number].name, PHASES[phase]);
            if let Some(mut material) = materials.get_mut(&handle.0) {
                material.texture = texture(&server, &path);
            }
            *body = Body::Moon(number, Some(phase));
        }
        let Some(current) = materials.get(&handle.0) else {
            continue;
        };
        let drawn = share > 0.0 && colour != Vec3::ZERO && current.texture.is_some();
        visibility.set_if_neq(if drawn {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
        if !drawn {
            continue;
        }
        let uniform = BodyUniform {
            colour: colour.extend(share),
            params: Vec4::new(k * brightness, added, raw, star),
            moons: if star > 0.0 { hiding } else { [Vec4::ZERO; 6] },
        };
        if current.body != uniform
            && let Some(mut material) = materials.get_mut(&handle.0)
        {
            material.body = uniform;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(days: f64, hour: f64) -> GameClock {
        GameClock {
            hour,
            days,
            timescale: 20.0,
        }
    }

    #[test]
    fn masser_is_where_the_findings_put_it() {
        let masser = &MOONS[0];
        // SPEC-4, example E3, at 22 hours.
        let angle = masser.angle(&at(0.0, 22.0));
        assert!((angle - 60.0).abs() < 1e-9);
        let centre = masser.place(angle).centre;
        let wanted = creation_to_runtime_vector([293.671, 209.703, 363.216]);
        assert!(centre.distance(Vec3::from(wanted)) < 0.01, "{centre}");
        // It is highest at midnight and comes back to the same place every day.
        assert!((masser.angle(&at(3.0, 0.0)) - 90.0).abs() < 1e-9);
        // Secunda is faster, so it does not.
        assert!((MOONS[1].angle(&at(1.0, 0.0)) - 162.0).abs() < 1e-9);
    }

    #[test]
    fn a_moon_square_faces_the_middle_of_the_sky() {
        for moon in &MOONS {
            for angle in [20.0, 90.0, 150.0] {
                let quad = moon.place(angle);
                let toward = quad.centre.normalize();
                assert!((quad.centre.length() - MOON_DISTANCE).abs() < 0.01);
                assert!(quad.right.dot(toward).abs() < 1e-5 && quad.up.dot(toward).abs() < 1e-5);
                assert!((quad.right.cross(quad.up) + toward).length() < 1e-4);
            }
        }
        let sun = Quad::facing(Vec3::new(200.0, 200.0, -40.0), 1.0);
        assert!(
            sun.up.y > 0.0 && (sun.right.cross(sun.up) + sun.centre.normalize()).length() < 1e-5
        );
    }

    #[test]
    fn a_moon_fades_near_the_horizon() {
        let moon = &MOONS[0];
        let shares =
            [10.0, 20.0, 27.5, 35.0, 90.0, 152.5, 160.0, 200.0].map(|a| moon.share(a, 20.0));
        assert_eq!(shares, [0.0, 0.0, 0.5, 1.0, 1.0, 0.5, 0.0, 0.0]);
        // It hides stars a little longer than it shows.
        assert!(moon.share(19.8, 20.0 - MASK_EARLY) > 0.0);
    }

    #[test]
    fn a_phase_lasts_as_long_as_the_climate_says() {
        // The byte of Skyrim's climate: both moons, three days.
        let phases = [0.0, 2.9, 3.0, 12.0, 23.5, 24.0].map(|days| phase(195, days));
        assert_eq!(phases, [0, 0, 1, 4, 7, 0]);
        assert_eq!(phase(192, 50.0), 0);
    }

    #[test]
    fn the_stars_turn_once_in_a_day_of_the_stars() {
        let start = star_turn(&at(0.0, 0.0));
        let whole = star_turn(&at(1.0, 0.0027 * 24.0));
        assert!(start.angle_between(whole) < 1e-2);
        let half = star_turn(&at(0.0, 12.0));
        assert!(start.angle_between(half) > 3.0);
    }
}
