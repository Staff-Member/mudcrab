//! Smoke, sparks, mist and drips that come out of things.
//!
//! The game's models say what comes out of them ([`game_files::particles`]). The graphics card works
//! out each particle from its number and the time, so a fire costs the processor nothing, and all
//! fires of one kind share their look.
//!
//! STAND-IN(#1321): particles fall through the ground, the fog does not cover them, and blasts,
//! tails and a strength that changes with the time are left out. Of several places that pull, only
//! one does.

use crate::{
    clouds::cloud_texture, streaming::PendingAssetProfile, texture_binding::TextureSlotExpectation,
};
use bevy::{
    asset::{RenderAssetUsages, embedded_asset},
    camera::{
        primitives::Aabb,
        visibility::{NoAutoAabb, VisibilityRange},
    },
    light::NotShadowCaster,
    math::Vec3A,
    mesh::{Indices, MeshTag, MeshVertexBufferLayoutRef, PrimitiveTopology},
    pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin},
    platform::collections::HashMap,
    prelude::*,
    render::render_resource::{
        AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};
use game_files::{
    motion::Own,
    particles::{Emitter, Shape},
};
use std::{f32::consts::FRAC_PI_2, sync::Arc};

const SHADER: &str = "embedded://engine/shaders/particles.wgsl";
/// Farther away nothing is drawn.
const SEEN: f32 = 12_000.0;
/// The most pictures on a texture, and the steps of the size, in the shader.
const CELLS: usize = 64;
const SIZES: usize = 16;
/// The most particles of one place.
const MOST: f32 = 512.0;

/// A thing out of which particles come.
#[derive(Component)]
pub struct Gives(pub Arc<Own>);

/// The fields are explained in the shader.
#[derive(ShaderType, Debug, Clone, Copy, PartialEq)]
struct EmitterUniform {
    x: Vec4,
    y: Vec4,
    z: Vec4,
    at: Vec4,
    shape: Vec4,
    speed_away: Vec4,
    around_radius: Vec4,
    seconds_spin: Vec4,
    angle: Vec4,
    pull: Vec4,
    center: Vec4,
    color: Vec4,
    fade: Vec4,
    steps: Vec4,
    colors: [Vec4; 3],
    pictures: Vec4,
    sizes: [Vec4; SIZES / 4],
    cells: [Vec4; CELLS],
    period: Vec4,
    gradient: Vec4,
}

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct ParticleMaterial {
    #[uniform(0)]
    emitter: EmitterUniform,
    #[texture(1)]
    #[sampler(2)]
    texture: Option<Handle<Image>>,
    #[texture(3)]
    #[sampler(4)]
    gradient: Option<Handle<Image>>,
}

impl ParticleMaterial {
    pub(crate) fn sanitize_textures(
        &mut self,
        mut keep: impl FnMut(&mut Option<Handle<Image>>, TextureSlotExpectation) -> bool,
    ) -> usize {
        let kept = keep(&mut self.texture, TextureSlotExpectation::FLAT_2D_LINEAR);
        if !kept {
            // Without a picture they would be white squares.
            self.emitter.pull.w = 0.0;
        }
        let has_gradient = keep(&mut self.gradient, TextureSlotExpectation::FLAT_2D_LINEAR);
        if !has_gradient {
            (self.emitter.gradient.x, self.emitter.gradient.y) = (0.0, 0.0);
        }
        usize::from(!kept) + usize::from(!has_gradient)
    }
}

impl Material for ParticleMaterial {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Premultiplied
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
        Ok(())
    }
}

pub struct ParticlesPlugin;

impl Plugin for ParticlesPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "shaders/particles.wgsl");
        app.add_plugins(MaterialPlugin::<ParticleMaterial>::default())
            .add_systems(
                Update,
                begin
                    .run_if(resource_exists::<AssetServer>)
                    .run_if(any_with_component::<Gives>),
            );
    }
}

/// What the things of one model share, for each place that gives off particles.
type Shared = (Handle<Mesh>, Handle<ParticleMaterial>, Aabb);

/// What each model shows, with the model itself.
type Looks = HashMap<usize, (Arc<Own>, Vec<Shared>)>;

fn begin(
    // The size of a model is checked first, and particles are no part of it.
    new: Query<(Entity, &Gives), Without<PendingAssetProfile>>,
    server: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<ParticleMaterial>>,
    mut looks: Local<Looks>,
    mut commands: Commands,
) {
    for (thing, gives) in &new {
        commands.entity(thing).remove::<Gives>();
        // The model is kept with its looks, so that its address stays its own.
        let key = Arc::as_ptr(&gives.0).addr();
        let (_, shared) = looks.entry(key).or_insert_with(|| {
            let shared = gives.0.emitters.iter().filter_map(|emitter| {
                let texture = |path: &str| {
                    let safe = shared::texture_aliases::converted_record_texture_path(path);
                    if safe.is_none() {
                        warn!("particles are not drawn: the path {path} is not safe");
                    }
                    safe.map(|path| cloud_texture(&server, &path))
                };
                let picture = texture(&emitter.look.texture)?;
                let gradient = emitter.look.gradient.as_ref();
                let gradient = match gradient.map(|gradient| texture(&gradient.texture)) {
                    Some(None) => return None,
                    gradient => gradient.flatten(),
                };
                let count = count(emitter);
                let material = ParticleMaterial {
                    emitter: uniform(emitter, count),
                    texture: Some(picture),
                    gradient,
                };
                let mesh = meshes.add(squares(count));
                Some((mesh, materials.add(material), bounds(emitter)))
            });
            (gives.0.clone(), shared.collect())
        });
        // The models have their heights along z.
        let upright = Transform::from_rotation(Quat::from_rotation_x(-FRAC_PI_2));
        for (mesh, material, bounds) in shared.iter() {
            commands.spawn((
                Name::new("Particles"),
                ChildOf(thing),
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material.clone()),
                // Any number that differs between things.
                MeshTag(thing.index_u32()),
                upright,
                *bounds,
                NoAutoAabb,
                VisibilityRange::abrupt(0.0, seen_from(bounds)),
                NotShadowCaster,
            ));
        }
    }
}

/// How far away they are still drawn. The flame of a candle is a dot long before that of a house.
fn seen_from(bounds: &Aabb) -> f32 {
    (bounds.half_extents.length() * 150.0).clamp(3_000.0, SEEN)
}

/// The longest that one of them lives.
fn longest(emitter: &Emitter) -> f32 {
    emitter.seconds[0] + emitter.seconds[1].abs() / 2.0
}

/// How many there are at once.
fn count(emitter: &Emitter) -> f32 {
    let needed = (emitter.rate * longest(emitter)).ceil();
    needed.clamp(1.0, f32::from(emitter.most.max(1)).min(MOST))
}

/// Squares that carry their number and their corner. The shader finds their places.
fn squares(count: f32) -> Mesh {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "from 1 to MOST"
    )]
    let count = count as u16;
    let corners = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
    let places: Vec<[f32; 3]> = (0..count)
        .flat_map(|number| corners.map(|[x, y]| [x, y, f32::from(number)]))
        .collect();
    let indices = (0..count).flat_map(|number| [0, 1, 2, 2, 3, 0].map(|at| number * 4 + at));
    Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, places)
    .with_inserted_indices(Indices::U16(indices.collect()))
}

fn uniform(emitter: &Emitter, count: f32) -> EmitterUniform {
    let pair = |a: [f32; 2], b: [f32; 2]| Vec4::new(a[0], a[1], b[0], b[1]);
    let turn = emitter.from.turn;
    let axis = |at: usize| Vec4::new(turn[0][at], turn[1][at], turn[2][at], 0.0);
    let even = emitter.pulls.iter().filter(|pull| pull.to.is_none());
    let pull: Vec3 = even
        .map(|pull| Vec3::from(pull.way).normalize_or_zero() * pull.strength)
        .sum();
    let center = emitter
        .pulls
        .iter()
        .find_map(|pull| Some(Vec3::from(pull.to?).extend(pull.strength)));
    let look = &emitter.look;
    let [red, green, blue, alpha] = look.color;
    let mut made = EmitterUniform {
        x: axis(0),
        y: axis(1),
        z: axis(2),
        at: Vec3::from(emitter.from.at).extend(emitter.from.size),
        shape: match emitter.shape {
            Shape::Box([x, y, z]) => Vec4::new(x, y, z, 0.0),
            Shape::Cylinder(radius, height) => Vec4::new(radius, height, 0.0, 1.0),
            Shape::Ball(radius) => Vec4::new(radius, 0.0, 0.0, 2.0),
        },
        speed_away: pair(emitter.speed, emitter.away),
        around_radius: pair(emitter.around, emitter.radius),
        seconds_spin: pair(emitter.seconds, emitter.spin),
        angle: pair(
            emitter.angle,
            [f32::from(u8::from(emitter.both_ways)), emitter.drag],
        ),
        pull: pull.extend(count),
        // silent-ok: most particles are pulled to no place.
        center: center.unwrap_or_default(),
        color: Vec4::new(red, green, blue, f32::from(u8::from(look.adds))),
        fade: Vec4::new(0.0, 1.0, 0.0, 0.0),
        steps: Vec4::new(0.0, 1.0, 1.0, 1.0),
        colors: [Vec4::new(1.0, 1.0, 1.0, alpha); 3],
        pictures: Vec4::new(0.0, 0.0, 0.0, -1.0),
        sizes: [Vec4::ONE; SIZES / 4],
        cells: [Vec4::ZERO; CELLS],
        // A number is used again once its particle is gone, so none vanishes early.
        period: Vec4::splat((count / emitter.rate).max(longest(emitter))),
        gradient: look
            .gradient
            .as_ref()
            .map_or(Vec2::ZERO, |gradient| {
                let [color, clear] = gradient.gives.map(|gives| f32::from(u8::from(gives)));
                Vec2::new(color, clear)
            })
            .extend(look.strength)
            .extend(0.0),
    };
    if let Some(colors) = &emitter.colors {
        made.fade = Vec4::new(colors.fade[0], colors.fade[1], 0.0, 0.0);
        made.steps = colors.steps.into();
        made.colors = colors.colors.map(|color| {
            let color = Vec4::from(color);
            color.truncate().extend(color.w * alpha)
        });
    }
    if let Some(last) = emitter.sizes.len().checked_sub(1) {
        for step in 0..SIZES {
            // The nearest of the steps of the model.
            let at = (step * last + (SIZES - 1) / 2) / (SIZES - 1);
            made.sizes[step / 4][step % 4] = emitter.sizes[at];
        }
    }
    let mut cells = 0.0;
    for (cell, picture) in made.cells.iter_mut().zip(&emitter.pictures) {
        *cell = (*picture).into();
        cells += 1.0;
    }
    made.pictures.x = cells;
    if let Some(plays) = &emitter.plays {
        made.pictures = Vec4::new(cells, plays.first[0], plays.first[1], plays.last.max(0.0));
    }
    made
}

/// A box that holds all of them in their whole life.
fn bounds(emitter: &Emitter) -> Aabb {
    let seconds = longest(emitter);
    let shape = match emitter.shape {
        Shape::Box(half) => Vec3::from(half).length(),
        Shape::Cylinder(radius, height) => radius.hypot(height),
        Shape::Ball(radius) => radius,
    };
    let speed = emitter.speed[0].abs() + emitter.speed[1].abs() / 2.0;
    let pulls: f32 = emitter.pulls.iter().map(|pull| pull.strength.abs()).sum();
    // Drag holds both back.
    let slowed = if emitter.drag > 0.01 {
        seconds.min(1.0 / emitter.drag)
    } else {
        seconds
    };
    let size = emitter.sizes.iter().copied().fold(1.0, f32::max);
    let radius = (emitter.radius[0] + emitter.radius[1].abs() / 2.0) * size;
    let reach = shape * emitter.from.size
        + speed * slowed
        + pulls * seconds * slowed.min(seconds / 2.0)
        // The corner of a square is farther away than its side.
        + radius * 1.5;
    Aabb {
        center: Vec3A::from(emitter.from.at),
        half_extents: Vec3A::splat(reach),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use game_files::particles::{Look, Place};

    fn fire() -> Emitter {
        Emitter {
            most: 100,
            rate: 15.0,
            from: Place {
                at: [1.0, 2.0, 3.0],
                turn: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                size: 1.0,
            },
            shape: Shape::Ball(5.0),
            speed: [10.0, 4.0],
            away: [0.0; 2],
            around: [0.0; 2],
            radius: [2.0, 0.0],
            seconds: [2.0, 1.0],
            pulls: Vec::new(),
            drag: 0.0,
            spin: [0.0; 2],
            angle: [0.0; 2],
            both_ways: false,
            colors: None,
            sizes: vec![1.0, 2.0],
            pictures: Vec::new(),
            plays: None,
            look: Look::default(),
        }
    }

    #[test]
    fn there_are_as_many_as_live_at_once() {
        let mut fire = fire();
        assert_eq!(count(&fire), 38.0);
        fire.most = 20;
        assert_eq!(count(&fire), 20.0);
        // No particle goes before its time.
        assert_eq!(uniform(&fire, 20.0).period.x, 2.5);
    }

    #[test]
    fn the_size_keeps_its_ends() {
        let sizes = uniform(&fire(), 1.0).sizes;
        assert_eq!((sizes[0].x, sizes[3].w), (1.0, 2.0));
    }

    #[test]
    fn the_box_holds_the_fastest_of_them() {
        let bounds = bounds(&fire());
        assert_eq!(bounds.center, Vec3A::new(1.0, 2.0, 3.0));
        assert!(bounds.half_extents.x >= 5.0 + 12.0 * 2.5 + 4.0);
    }
}
