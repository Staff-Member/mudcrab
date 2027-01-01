//! Rain and snow: the particles that a weather lets fall around the camera (`SPGD`).
//!
//! When and how dense they fall follows the sky findings (SPEC-4 section 8.7). The particles are
//! points of a box around the view that repeats itself, so that it needs no births and no deaths:
//! the graphics card finds the place of each one from its number and the time.
//!
//! STAND-IN(#891): nobody has observed the pixels of the game's own rain and snow. The turn of the
//! flakes, the length of a streak and how large both are for the numbers of the record are this engine's own.
//!
//! Nothing falls under a roof. The game draws the world a second time from above to know that. Here
//! a few rays a frame feel for roofs, which costs next to nothing.

use crate::{
    clouds::cloud_texture,
    physics::GROUP_WORLD,
    sky::{FogLook, RetailSkyInputs, SkyPalette},
    streaming::{ActiveSpace, RenderOrigin},
    texture_binding::TextureSlotExpectation,
    world::components::StreamingCamera,
};
use bevy::{
    asset::{RenderAssetUsages, embedded_asset},
    camera::visibility::{NoFrustumCulling, RenderLayers},
    light::NotShadowCaster,
    math::{DVec3, Vec3Swizzles},
    mesh::{Indices, MeshVertexBufferLayoutRef, PrimitiveTopology},
    pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin},
    prelude::*,
    render::{
        render_resource::{
            AsBindGroup, BlendComponent, BlendFactor, BlendOperation, BlendState, Extent3d,
            RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError, TextureDimension,
            TextureFormat,
        },
        renderer::RenderDevice,
    },
    shader::ShaderRef,
};
use bevy_rapier3d::prelude::{CollisionGroups, Group, QueryFilter, ReadRapierContext};
use color_eyre::eyre::{OptionExt, Result};
use shared::coordinates::creation_to_runtime_vector;

const SHADER: &str = "embedded://engine/shaders/precipitation.wgsl";
/// Particles in the box at density 1, and the most densities that are drawn.
const PARTICLES: u32 = 1000;
const MOST_LAYERS: f32 = 16.0;
/// `fPrecipWindMult`.
const WIND: f32 = 500.0;
/// The size of the box when the record has none.
const BOX: f32 = 4096.0;
/// The map of roofs: squares on a side, and the size of a square.
const ROOFS: i32 = 64;
const ROOF_SIZE: f32 = 48.0;
/// How far over and under the camera roofs are felt for.
const ROOF_REACH: f32 = 4000.0;
/// Rays a frame over ground that is new, and over ground that is known already.
const NEW_RAYS: usize = 128;
const OLD_RAYS: usize = 24;
/// The height of a roof where no ray was sent yet, which hides the particles, and where none is.
const UNKNOWN: f32 = 1.0e9;
const OPEN: f32 = -1.0e9;

/// What falls, as its record says (`SPGD`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Particles {
    /// Units a second, downward.
    fall: f32,
    /// Degrees a second.
    spin: f32,
    size: Vec2,
    /// The nearest and the farthest a flake turns about its own middle.
    swing: Vec2,
    /// The range of the first turn, in degrees.
    turn: f32,
    /// How many pictures the texture has side by side and one over the other.
    pictures: UVec2,
    snow: bool,
    /// The side of the box that repeats.
    box_size: f32,
    density: f32,
    texture: String,
}

impl Particles {
    /// Reads the fields `DATA` and `ICON`.
    pub(crate) fn read(data: &[u8], texture: &[u8]) -> Result<Self> {
        let word = |index: usize| -> Option<[u8; 4]> {
            data.get(index * 4..)
                .and_then(|data| data.first_chunk())
                .copied()
        };
        let float = |index| {
            word(index)
                .map(f32::from_le_bytes)
                .filter(|n| n.is_finite())
        };
        let number = |index| word(index).map(u32::from_le_bytes);
        let needed = || -> Option<Self> {
            #[allow(clippy::cast_precision_loss, reason = "a box is a few thousand units")]
            let box_size = number(10).filter(|size| *size > 0).map(|size| size as f32);
            // Form version 43 and older end before the density.
            let density = float(11).filter(|density| density.abs() > 1.0e-4);
            Some(Self {
                fall: float(0)?,
                spin: float(1)?,
                size: Vec2::new(float(2)?, float(3)?),
                swing: Vec2::new(float(4)?, float(5)?),
                turn: float(6)?,
                pictures: UVec2::new(number(7)?, number(8)?).max(UVec2::ONE),
                snow: number(9)? == 1,
                box_size: box_size.unwrap_or(BOX),
                density: density.unwrap_or(1.0),
                texture: String::from_utf8_lossy(texture)
                    .trim_end_matches('\0')
                    .to_owned(),
            })
        };
        needed().ok_or_eyre("the record of the particles is too short")
    }
}

/// How dense the particles of the weather that comes fall, at a share of its change.
pub(crate) fn coming(share: f32, begin: f32) -> f32 {
    let begin = 0.999 * begin;
    ((share - begin) / (1.0 - begin)).clamp(0.0, 1.0)
}

/// The same of the weather that goes.
pub(crate) fn going(share: f32, end: f32) -> f32 {
    let end = 0.999 * end + 0.001;
    (1.0 - share / end).clamp(0.0, 1.0)
}

/// Particles that fall now.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Fall {
    /// The record.
    pub id: u32,
    pub particles: Particles,
    /// From 0 to 1.
    pub amount: f32,
    /// From 0 to 1, and the direction in degrees.
    pub wind: (f32, f32),
}

impl Fall {
    /// Units a second in the world.
    fn velocity(&self) -> Vec3 {
        // STAND-IN(#891): what the angle means in the world is not known. Here it is that of a
        // compass, and the wind blows that way.
        let (sin, cos) = self.wind.1.to_radians().sin_cos();
        let wind = self.wind.0 * WIND;
        Vec3::from(creation_to_runtime_vector([
            sin * wind,
            cos * wind,
            -self.particles.fall,
        ]))
    }

    /// Adds as much of the same again. The wind becomes one between both.
    pub fn join(&mut self, amount: f32, wind: (f32, f32)) {
        let share = amount / (self.amount + amount);
        let turn = (wind.1 - self.wind.1 + 180.0).rem_euclid(360.0) - 180.0;
        self.wind.0 += (wind.0 - self.wind.0) * share;
        self.wind.1 += turn * share;
        self.amount = (self.amount + amount).min(1.0);
    }

    /// How many times [`PARTICLES`] fall, the last of them faint.
    fn layers(&self) -> f32 {
        (self.particles.density.abs() * self.amount).min(MOST_LAYERS)
    }
}

/// Everything that falls: what the weather brings, and what the last one still has.
#[derive(Resource, Debug, Default, PartialEq)]
pub(crate) struct Falling(pub Vec<Fall>);

#[derive(ShaderType, Debug, Clone, Copy, PartialEq, Default)]
struct FallUniform {
    /// The middle of the box, and its side.
    middle: Vec4,
    /// How far the box moved through the particles, as a share of its side. w: the turn so far.
    moved: Vec4,
    /// The way they fall. w: the length of a streak.
    way: Vec4,
    /// The width and the height to each side, and how far flakes swing at least and at most.
    shape: Vec4,
    /// x: layers of particles. y: 1 for snow. zw: pictures in the texture.
    look: Vec4,
    /// The light on them. w: the range of the first turn.
    light: Vec4,
    /// x: the size of a square of the map of roofs. y: squares on its side. zw: the one that the
    /// camera is in.
    roofs: Vec4,
}

/// Particles that add their light to the picture.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct PrecipitationMaterial {
    #[uniform(0)]
    fall: FallUniform,
    #[texture(1)]
    #[sampler(2)]
    texture: Option<Handle<Image>>,
    #[texture(3, sample_type = "float", filterable = false, visibility(vertex))]
    roofs: Option<Handle<Image>>,
}

impl PrecipitationMaterial {
    /// Lets `keep` drop a texture that the shader cannot read, by what it expects of the picture
    /// of the particles and of the map of roofs. Returns how many were dropped.
    pub(crate) fn sanitize_textures(
        &mut self,
        mut keep: impl FnMut(&mut Option<Handle<Image>>, TextureSlotExpectation) -> bool,
    ) -> usize {
        let picture = keep(&mut self.texture, TextureSlotExpectation::FLAT_2D_LINEAR);
        if !picture {
            // This comes after `draw`, which hides it only in the next frame. Until then it would be
            // white squares, so it has no particles.
            self.fall.look.x = 0.0;
        }
        let roofs = keep(
            &mut self.roofs,
            TextureSlotExpectation::FLAT_2D_UNFILTERABLE_FLOAT,
        );
        usize::from(!picture) + usize::from(!roofs)
    }
}

impl Material for PrecipitationMaterial {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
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
        descriptor.vertex.buffers = vec![
            layout
                .0
                .get_layout(&[Mesh::ATTRIBUTE_POSITION.at_shader_location(0)])?,
        ];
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

/// The drawn particles of a record.
#[derive(Component, Debug)]
struct Drawn {
    id: u32,
    /// How far they fell, in units.
    fallen: DVec3,
    /// Degrees.
    turned: f32,
}

/// The heights of the roofs around the camera.
#[derive(Resource)]
struct Roofs {
    image: Handle<Image>,
    /// The square that each entry is of, and its height.
    squares: Vec<(Option<IVec2>, f32)>,
    /// The next entry to look at again.
    next: usize,
}

pub struct PrecipitationPlugin;

impl Plugin for PrecipitationPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "shaders/precipitation.wgsl");
        app.add_plugins(MaterialPlugin::<PrecipitationMaterial>::default())
            .init_resource::<Falling>()
            .add_systems(
                PostUpdate,
                (feel_roofs, draw)
                    .chain()
                    .after(bevy::transform::TransformSystems::Propagate)
                    .run_if(resource_exists::<RenderDevice>),
            );
    }
}

/// The square around `middle` that an entry stands for.
fn square_of(entry: usize, middle: IVec2) -> IVec2 {
    let entry = i32::try_from(entry).unwrap_or(0);
    let low = middle - IVec2::splat(ROOFS / 2);
    let at = IVec2::new(entry % ROOFS, entry / ROOFS);
    low + (at - low).rem_euclid(IVec2::splat(ROOFS))
}

/// Finds the roofs over the ground around the camera.
fn feel_roofs(
    falling: Res<Falling>,
    origin: Option<Res<RenderOrigin>>,
    cameras: Query<&GlobalTransform, With<StreamingCamera>>,
    physics: ReadRapierContext,
    roofs: Option<ResMut<Roofs>>,
    mut images: ResMut<Assets<Image>>,
    mut commands: Commands,
) {
    if falling.0.is_empty() {
        return;
    }
    let count = (ROOFS * ROOFS).unsigned_abs();
    let Some(mut roofs) = roofs else {
        let side = ROOFS.unsigned_abs();
        let image = Image::new(
            Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            (0..count).flat_map(|_| UNKNOWN.to_le_bytes()).collect(),
            TextureFormat::R32Float,
            RenderAssetUsages::default(),
        );
        commands.insert_resource(Roofs {
            image: images.add(image),
            squares: vec![(None, UNKNOWN); count as usize],
            next: 0,
        });
        return;
    };
    // One of each in a game; a start or an end of a world has none for a moment.
    let (Ok(camera), Ok(physics)) = (cameras.single(), physics.single()) else {
        return;
    };
    let eye = camera.translation();
    let middle = (eye.xz() / ROOF_SIZE).floor().as_ivec2();
    let moved = origin.is_some_and(|origin| origin.is_changed());
    let filter = QueryFilter::default().groups(CollisionGroups::new(Group::ALL, GROUP_WORLD));
    let height = |square: IVec2| {
        let at = (square.as_vec2() + 0.5) * ROOF_SIZE;
        let from = Vec3::new(at.x, eye.y + ROOF_REACH, at.y);
        physics
            .cast_ray(from, Vec3::NEG_Y, 2.0 * ROOF_REACH, true, filter)
            .map_or(OPEN, |(_, distance)| from.y - distance)
    };
    let mut found = Vec::new();
    for (entry, (known, _)) in roofs.squares.iter().enumerate() {
        let square = square_of(entry, middle);
        if moved || *known != Some(square) {
            found.push((entry, square));
        }
    }
    let new = found.len();
    // The nearest first.
    found.sort_unstable_by_key(|(_, square)| square.distance_squared(middle));
    // Ground that has to wait is unknown, not what was there before.
    let waiting = found.split_off(new.min(NEW_RAYS));
    for step in 0..OLD_RAYS {
        let entry = (roofs.next + step) % roofs.squares.len();
        found.push((entry, square_of(entry, middle)));
    }
    roofs.next = (roofs.next + OLD_RAYS) % roofs.squares.len();
    let mut changes = Vec::new();
    for (entry, _) in waiting {
        changes.push((entry, None, UNKNOWN));
    }
    for (entry, square) in found {
        changes.push((entry, Some(square), height(square)));
    }
    changes.retain(|(entry, square, height)| {
        let (known, before) = roofs.squares[*entry];
        known != *square || (before - height).abs() > 1.0
    });
    if changes.is_empty() {
        return;
    }
    let handle = roofs.image.clone();
    let Some(mut image) = images.get_mut(&handle) else {
        return;
    };
    let Some(data) = image.data.as_mut() else {
        return;
    };
    for (entry, square, height) in changes {
        roofs.squares[entry] = (square, height);
        data[entry * 4..][..4].copy_from_slice(&height.to_le_bytes());
    }
}

/// Squares that carry their number and their corner. The shader finds their places.
fn squares(layers: f32) -> Mesh {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "from 1 to MOST_LAYERS"
    )]
    let count = PARTICLES * layers.ceil().max(1.0) as u32;
    let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    #[allow(clippy::cast_precision_loss, reason = "a few thousand at most")]
    let places: Vec<[f32; 3]> = (0..count)
        .flat_map(|number| corners.map(|[x, y]| [x, y, number as f32]))
        .collect();
    let indices =
        (0..count).flat_map(|number| [0, 1, 2, 2, 3, 0].map(|corner| number * 4 + corner));
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, places)
    .with_inserted_indices(Indices::U32(indices.collect()))
}

/// Draws what falls.
#[expect(
    clippy::too_many_arguments,
    reason = "a Bevy system: each argument is a resource or query it reads"
)]
fn draw(
    mut commands: Commands,
    falling: Res<Falling>,
    roofs: Option<Res<Roofs>>,
    space: Option<Res<ActiveSpace>>,
    time: Res<Time>,
    cameras: Query<&GlobalTransform, With<StreamingCamera>>,
    palette: Option<Res<SkyPalette>>,
    retail: RetailSkyInputs,
    server: Option<Res<AssetServer>>,
    mut drawn: Query<(
        Entity,
        &mut Drawn,
        &mut Visibility,
        &MeshMaterial3d<PrecipitationMaterial>,
    )>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<PrecipitationMaterial>>,
) {
    for (entity, drawn, ..) in &drawn {
        if !falling.0.iter().any(|fall| fall.id == drawn.id) {
            commands.entity(entity).despawn();
        }
    }
    let (Some(roofs), Some(server), Some(palette), Ok(camera)) =
        (roofs, server, palette, cameras.single())
    else {
        return;
    };
    let outside = space.is_none_or(|space| space.interior_cell().is_none());
    // The pictures of drops and flakes are their light: neither the sun nor the fog changes them.
    let light = if retail.look() == FogLook::Retail {
        Vec3::ONE
    } else {
        Vec3::splat(palette.brightness)
    };
    for fall in &falling.0 {
        let Some((_, mut state, mut visibility, handle)) =
            drawn.iter_mut().find(|(_, drawn, ..)| drawn.id == fall.id)
        else {
            let path = &fall.particles.texture;
            let texture = shared::texture_aliases::converted_record_texture_path(path);
            if texture.is_none() {
                warn!("nothing falls: the path {path} is not safe");
            }
            let material = materials.add(PrecipitationMaterial {
                fall: FallUniform::default(),
                texture: texture.map(|path| cloud_texture(&server, &path)),
                roofs: Some(roofs.image.clone()),
            });
            let most = fall.particles.density.abs().min(MOST_LAYERS);
            commands.spawn((
                Name::new("Precipitation"),
                Drawn {
                    id: fall.id,
                    fallen: DVec3::ZERO,
                    turned: 0.0,
                },
                Mesh3d(meshes.add(squares(most))),
                MeshMaterial3d(material),
                Transform::IDENTITY,
                Visibility::Hidden,
                NotShadowCaster,
                NoFrustumCulling,
                RenderLayers::layer(crate::render::WATER_LAYER),
            ));
            continue;
        };
        let velocity = fall.velocity();
        state.fallen += velocity.as_dvec3() * time.delta_secs_f64();
        state.turned = (state.turned + fall.particles.spin * time.delta_secs()) % 360.0;
        // Without its picture it would be drawn as white squares.
        let drawable = (materials.get(&handle.0)).is_some_and(|known| known.texture.is_some());
        let shown = outside && drawable && fall.layers() > 0.0;
        visibility.set_if_neq(if shown {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
        if shown && let Some(mut material) = materials.get_mut(&handle.0) {
            material.fall = uniform(fall, &state, camera, light);
        }
    }
}

fn uniform(fall: &Fall, state: &Drawn, camera: &GlobalTransform, light: Vec3) -> FallUniform {
    let particles = &fall.particles;
    let side = particles.box_size;
    // Half a box ahead, so that few particles are behind the view.
    let middle = camera.translation() + camera.forward() * (0.5 * side);
    let moved = ((state.fallen - middle.as_dvec3()) / f64::from(side)).map(|n| n.rem_euclid(1.0));
    /// STAND-IN(#891): how long a streak is for each unit of its height.
    const STREAK: f32 = 12.0;
    #[allow(clippy::cast_precision_loss, reason = "a few pictures and squares")]
    let (pictures, squares) = (particles.pictures.as_vec2(), ROOFS as f32);
    let under = (camera.translation().xz() / ROOF_SIZE).floor();
    FallUniform {
        middle: middle.extend(side),
        moved: moved.as_vec3().extend(state.turned.to_radians()),
        way: fall
            .velocity()
            .normalize_or(Vec3::NEG_Y)
            .extend(particles.size.y * STREAK),
        shape: Vec4::new(
            particles.size.x,
            particles.size.y,
            particles.swing.x,
            particles.swing.y,
        ),
        look: Vec4::new(
            fall.layers(),
            f32::from(u8::from(particles.snow)),
            pictures.x,
            pictures.y,
        ),
        light: light.extend(particles.turn.to_radians()),
        roofs: Vec4::new(ROOF_SIZE, squares, under.x, under.y),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_falls_in_the_frame_that_takes_its_picture() {
        let mut material = PrecipitationMaterial {
            fall: FallUniform {
                look: Vec4::splat(2.0),
                ..default()
            },
            texture: Some(Handle::default()),
            roofs: Some(Handle::default()),
        };
        assert_eq!(material.sanitize_textures(|_, _| true), 0);
        assert!(material.fall.look.x > 0.0);
        let dropped = material.sanitize_textures(|texture, wanted| {
            let fits = wanted != TextureSlotExpectation::FLAT_2D_LINEAR;
            if !fits {
                *texture = None;
            }
            fits
        });
        assert_eq!(dropped, 1);
        assert!(material.fall.look.x <= 0.0);
    }

    /// A square of the map for every place: the map repeats itself like the box.
    fn entry(square: IVec2) -> usize {
        let at = square.rem_euclid(IVec2::splat(ROOFS));
        #[allow(clippy::cast_sign_loss, reason = "both are at least 0")]
        let entry = (at.y * ROOFS + at.x) as usize;
        entry
    }

    /// The rain of a storm as `Skyrim.esm` has it (`RainStormParticles`).
    fn storm() -> Particles {
        let mut data = Vec::new();
        for value in [675.0_f32, 0.0, 0.35, 2.0, 0.0, 0.0, 0.0] {
            data.extend(value.to_le_bytes());
        }
        for value in [4_u32, 2, 0, 1400] {
            data.extend(value.to_le_bytes());
        }
        data.extend(2.0_f32.to_le_bytes());
        Particles::read(&data, b"Effects\\FXRaindrops.dds\0").unwrap()
    }

    #[test]
    fn a_record_says_what_falls() {
        let rain = storm();
        assert_eq!((rain.fall, rain.size), (675.0, Vec2::new(0.35, 2.0)));
        assert_eq!((rain.pictures, rain.snow), (UVec2::new(4, 2), false));
        assert_eq!((rain.box_size, rain.density), (1400.0, 2.0));
        assert_eq!(rain.texture, "Effects\\FXRaindrops.dds");
        assert!(Particles::read(&[0; 20], b"").is_err());
        // Old records end before the density, which then is 1.
        let old = Particles::read(&[0; 40], b"").unwrap();
        assert_eq!((old.box_size, old.density), (BOX, 1.0));
    }

    #[test]
    fn the_same_rain_before_and_after_falls_as_both_together() {
        let mut fall = Fall {
            id: 1,
            particles: storm(),
            amount: 0.25,
            wind: (0.2, 350.0),
        };
        fall.join(0.25, (0.4, 10.0));
        assert_eq!(fall.amount, 0.5);
        assert!((fall.wind.0 - 0.3).abs() < 1e-6 && (fall.wind.1 - 360.0).abs() < 1e-3);
        fall.join(0.9, (0.4, 10.0));
        assert_eq!(fall.amount, 1.0);
    }

    #[test]
    fn rain_comes_late_and_goes_early() {
        // SPEC-4, example E3: byte 100 on both sides.
        let byte = 100.0 / 255.0;
        assert_eq!(coming(0.2, byte), 0.0);
        assert!((going(0.2, byte) - 0.490_789).abs() < 1e-5);
        assert!((coming(0.6, byte) - 0.342_360).abs() < 1e-5);
        assert_eq!(going(0.6, byte), 0.0);
        assert_eq!((coming(1.0, byte), going(0.0, byte)), (1.0, 1.0));
    }

    #[test]
    fn rain_falls_with_the_wind() {
        let fall = |wind| Fall {
            id: 1,
            particles: storm(),
            amount: 0.5,
            wind,
        };
        assert_eq!(fall((0.0, 90.0)).velocity(), Vec3::new(0.0, -675.0, 0.0));
        let east = fall((0.2, 90.0)).velocity();
        assert!((east - Vec3::new(100.0, -675.0, 0.0)).length() < 1e-3);
        assert_eq!(fall((0.0, 0.0)).layers(), 1.0);
    }

    #[test]
    fn every_entry_of_the_map_has_one_square_near_the_camera() {
        for middle in [IVec2::ZERO, IVec2::new(-137, 991)] {
            for number in 0..(ROOFS * ROOFS).unsigned_abs() as usize {
                let square = square_of(number, middle);
                assert_eq!(entry(square), number);
                let away = square - middle;
                assert!(away.min_element() >= -ROOFS / 2 && away.max_element() < ROOFS / 2);
            }
        }
    }

    #[test]
    fn there_are_as_many_squares_as_the_density_asks_for() {
        assert_eq!(squares(2.0).count_vertices(), 8000);
        assert_eq!(squares(0.0).count_vertices(), 4000);
    }
}
