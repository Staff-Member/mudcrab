//! The land of the world map: the pieces of distant land and of distant buildings that the game's
//! data has for the whole world, on a layer of their own that only the camera of the map sees.
//!
//! The coarse land comes first, as it is there at once. The finer one takes its place when all of it
//! is loaded. Near the camera still sharper land is loaded, and goes away with the camera.

use super::MapCamera;
use crate::streaming::load_model_scene;
use bevy::{
    camera::visibility::{NoFrustumCulling, RenderLayers},
    light::{NotShadowCaster, NotShadowReceiver},
    mesh::MeshVertexBufferLayoutRef,
    pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin},
    platform::collections::{HashMap, HashSet},
    prelude::*,
    render::render_resource::{
        AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
    world_serialization::WorldAssetRoot,
};
use color_eyre::Result;
use map_rules::Chart;
use world_data::tables::{Row, WorldTables};

const SHADER: &str = "embedded://engine/shaders/world_map.wgsl";
/// Only the map has things on it.
pub const LAYER: usize = 7;
const CELL: f32 = crate::world::components::CELL_SIZE;
/// The pieces that come first, and those that take their place.
const COARSE: u32 = 32;
const FINE: u32 = 16;
/// A piece gives way to four sharper ones when the camera is nearer than so many of its sides. With
/// this, a point of the texture is about as large as one of the screen.
const SHARP: f32 = 2.4;
/// Sharper land stays until the camera is this much farther away than where it came.
const STAYS: f32 = 1.2;
/// So many sharper pieces are on their way at a time.
const AT_ONCE: usize = 12;
/// So many cells beside the map can still be seen.
const MARGIN: f32 = 32.0;
/// The background. The land goes over into it.
pub const FAR: [f32; 3] = [0.36, 0.40, 0.44];
const WATER: [f32; 3] = [0.20, 0.27, 0.32];

/// A file with a square of land, or with the buildings and rocks on it.
#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    path: String,
    /// The corner in the south-west.
    at: [f32; 2],
    side: u32,
    is_land: bool,
}

impl Piece {
    /// The pieces that the map of a world shows.
    pub fn read(tables: &WorldTables, world: u32, chart: &Chart) -> Result<Vec<Self>> {
        let worlds = tables.table("worldspaces")?;
        let origin = worlds.only("id", world)?;
        let origin = [
            origin.get::<Option<i32>>("lod_origin_x")?,
            origin.get::<Option<i32>>("lod_origin_y")?,
        ];
        let [Some(west), Some(south)] = origin else {
            return Ok(Vec::new());
        };
        let mut pieces = Vec::new();
        for (name, is_land) in [("lod_chunks", true), ("lod_object_chunks", false)] {
            // A pack without distant buildings has no such table.
            let Some(table) = tables.optional(name) else {
                continue;
            };
            for row in table.rows_where("worldspace_id", world)? {
                let piece = Self::of(&row, [west, south], is_land)?;
                let corner = piece.at.map(|along| along / CELL);
                let is_seen = chart.shows(corner, piece.side as f32, MARGIN);
                if is_seen && (piece.side == FINE || is_land) {
                    pieces.push(piece);
                }
            }
        }
        Ok(pieces)
    }

    fn of(row: &Row<'_>, [west, south]: [i32; 2], is_land: bool) -> Result<Self> {
        let side = row.get::<u32>("tier")?;
        let along = |first: i32, anchor: i32| (first as f32 + anchor as f32 * side as f32) * CELL;
        Ok(Self {
            path: row.get("payload_path")?,
            at: [
                along(west, row.get("anchor_x")?),
                along(south, row.get("anchor_y")?),
            ],
            side,
            is_land,
        })
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "the corners are whole cells"
    )]
    fn square(&self) -> Square {
        Square {
            side: self.side,
            corner: self.at.map(|along| (along / CELL).round() as i32),
        }
    }
}

/// A square of land: its side and its corner in the south-west, in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Square {
    side: u32,
    corner: [i32; 2],
}

impl Square {
    /// The four squares of the next sharper land.
    fn parts(self) -> [Self; 4] {
        let side = self.side / 2;
        let [west, south] = self.corner;
        let half = side.cast_signed();
        [[0, 0], [half, 0], [0, half], [half, half]].map(|[east, north]| Self {
            side,
            corner: [west + east, south + north],
        })
    }

    /// How far the camera is from it, in sides of it.
    fn distance(self, eye: Vec3) -> f32 {
        let side = self.side as f32 * CELL;
        let [west, south] = self.corner.map(|along| along as f32 * CELL);
        let nearest = Vec3::new(
            eye.x.clamp(west, west + side),
            0.0,
            eye.z.clamp(-south - side, -south),
        );
        eye.distance(nearest) / side
    }

    /// Adds the squares that are shown in place of this one: its parts when all four are there.
    fn show(self, is_there: &impl Fn(Self) -> bool, shown: &mut HashSet<Self>) {
        let parts = self.parts();
        if parts.iter().all(|part| is_there(*part)) {
            for part in parts {
                part.show(is_there, shown);
            }
        } else {
            shown.insert(self);
        }
    }
}

/// A point of the world on the map, which has its zero where the world has it.
pub fn place([east, north, up]: [f32; 3]) -> Vec3 {
    Vec3::new(east, up, -north)
}

/// A piece that was asked for. It is hidden until all of its surfaces are ready.
#[derive(Component, Debug)]
pub struct Loads {
    square: Square,
    is_land: bool,
    is_ready: bool,
}

/// The land that the open map shows.
#[derive(Resource, Debug, Default)]
pub struct Land {
    /// What is asked for after the coarse land is there.
    waits: Vec<Piece>,
    /// Where there is sharper land, each with the square that it is a part of.
    sharper: Vec<(Square, Piece)>,
    asked: Option<std::time::Instant>,
}

impl Land {
    /// Asks for the coarse land, and keeps the rest for later.
    pub fn open(&mut self, commands: &mut Commands, server: &AssetServer, pieces: &[Piece]) {
        let (first, later): (Vec<_>, Vec<_>) = pieces
            .iter()
            .filter(|piece| piece.side >= FINE)
            .cloned()
            .partition(|piece| piece.side == COARSE);
        self.asked = Some(std::time::Instant::now());
        // A small world has only the finer land.
        let (first, later) = if first.is_empty() {
            (later, first)
        } else {
            (first, later)
        };
        for piece in &first {
            spawn(commands, server, piece);
        }
        self.waits = later;
        let by_square: HashMap<_, _> = pieces
            .iter()
            .filter(|piece| piece.is_land)
            .map(|piece| (piece.square(), piece))
            .collect();
        self.sharper.clear();
        for whole in by_square.keys().filter(|whole| whole.side <= FINE) {
            let parts = whole.parts();
            let parts: Option<Vec<_>> = parts.iter().map(|part| by_square.get(part)).collect();
            let parts = parts.into_iter().flatten();
            self.sharper
                .extend(parts.map(|part| (*whole, (*part).clone())));
        }
    }

    /// Takes everything away, and with it the memory that it had.
    pub fn close(&mut self, commands: &mut Commands, pieces: &Query<(Entity, &Loads)>) {
        for (entity, _) in pieces {
            commands.entity(entity).despawn();
        }
        *self = Self::default();
    }
}

fn spawn(commands: &mut Commands, server: &AssetServer, piece: &Piece) {
    let [east, north] = piece.at;
    commands.spawn((
        WorldAssetRoot(load_model_scene(server, piece.path.clone())),
        Transform::from_translation(place([east, north, 0.0])),
        Visibility::Hidden,
        Loads {
            square: piece.square(),
            is_land: piece.is_land,
            is_ready: false,
        },
    ));
}

#[derive(ShaderType, Debug, Clone, PartialEq)]
struct LandUniform {
    plain: Vec4,
    far: Vec4,
    flags: Vec4,
}

/// The surface of the land on the map. It has its light in itself, so that no weather and no sun of
/// the world changes the map.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct MapMaterial {
    #[uniform(0)]
    land: LandUniform,
    #[texture(1)]
    #[sampler(2)]
    colours: Option<Handle<Image>>,
    #[texture(3)]
    normals: Option<Handle<Image>>,
}

impl MapMaterial {
    /// `None` while a texture is still on its way.
    fn of(surface: &StandardMaterial, images: &Assets<Image>) -> Option<Self> {
        let colours = surface.base_color_texture.clone();
        let normals = surface.normal_map_texture.clone();
        let is_raw = match &colours {
            Some(colours) => !images.get(colours)?.texture_descriptor.format.is_srgb(),
            None => false,
        };
        if let Some(normals) = &normals {
            images.get(normals)?;
        }
        let flag = |is_set: bool| f32::from(u8::from(is_set));
        let colour = |[red, green, blue]: [f32; 3]| Vec4::new(red, green, blue, 1.0);
        Some(Self {
            land: LandUniform {
                plain: colour(WATER),
                far: colour(FAR),
                flags: Vec4::new(
                    flag(is_raw),
                    flag(matches!(surface.alpha_mode, AlphaMode::Mask(_))),
                    flag(normals.is_some()),
                    flag(colours.is_none()),
                ),
            },
            colours,
            normals,
        })
    }
}

impl Material for MapMaterial {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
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
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

/// Gives the pieces that have arrived the surface and the layer of the map.
fn dress(
    mut commands: Commands,
    mut pieces: Query<(Entity, &mut Loads, &mut Visibility)>,
    children: Query<&Children>,
    surfaces: Query<&MeshMaterial3d<StandardMaterial>>,
    (standard, images): (Res<Assets<StandardMaterial>>, Res<Assets<Image>>),
    mut materials: ResMut<Assets<MapMaterial>>,
) {
    for (root, mut loads, mut visibility) in &mut pieces {
        if loads.is_ready {
            continue;
        }
        let found: Vec<_> = children
            .iter_descendants(root)
            // silent-ok: most parts of a model have no surface.
            .filter_map(|entity| Some((entity, surfaces.get(entity).ok()?)))
            .collect();
        let ready: Option<Vec<_>> = found
            .iter()
            .map(|(entity, surface)| {
                let surface = standard.get(&surface.0)?;
                Some((*entity, MapMaterial::of(surface, &images)?))
            })
            .collect();
        let Some(ready) = ready.filter(|ready| !ready.is_empty()) else {
            continue;
        };
        for (entity, material) in ready {
            commands
                .entity(entity)
                .remove::<MeshMaterial3d<StandardMaterial>>()
                .insert((
                    MeshMaterial3d(materials.add(material)),
                    RenderLayers::layer(LAYER),
                    NoFrustumCulling,
                    NotShadowCaster,
                    NotShadowReceiver,
                ));
        }
        loads.is_ready = true;
        // The finer land waits until it can take the place of the coarse one.
        if loads.square.side == COARSE {
            *visibility = Visibility::Inherited;
        }
    }
}

/// Asks for the finer land, and shows it when all of it is there.
fn refine(
    mut commands: Commands,
    server: Res<AssetServer>,
    mut land: ResMut<Land>,
    mut pieces: Query<(Entity, &Loads, &mut Visibility)>,
) {
    let Some(asked) = land.asked else { return };
    if pieces.is_empty() || pieces.iter().any(|(_, loads, _)| !loads.is_ready) {
        return;
    }
    if !land.waits.is_empty() {
        info!("the land of the map is there after {:?}", asked.elapsed());
        for piece in std::mem::take(&mut land.waits) {
            spawn(&mut commands, &server, &piece);
        }
        return;
    }
    let has_finer = pieces
        .iter()
        .any(|(_, loads, _)| loads.square.side != COARSE);
    for (entity, loads, mut visibility) in &mut pieces {
        if loads.square.side != COARSE {
            *visibility = Visibility::Inherited;
        } else if has_finer {
            commands.entity(entity).despawn();
        }
    }
    info!(
        "the finer land of the map is there after {:?}",
        asked.elapsed()
    );
    land.asked = None;
}

/// Loads the sharper land that the camera is near to, and shows of each place the sharpest land that
/// is there.
fn sharpen(
    mut commands: Commands,
    server: Res<AssetServer>,
    land: Res<Land>,
    cameras: Query<&Transform, With<MapCamera>>,
    mut pieces: Query<(Entity, &Loads, &mut Visibility)>,
) {
    let Ok(camera) = cameras.single() else { return };
    if land.asked.is_some() || land.sharper.is_empty() {
        return;
    }
    let eye = camera.translation;
    let there: HashMap<_, _> = pieces
        .iter()
        .filter(|(_, loads, _)| loads.is_land)
        .map(|(entity, loads, _)| (loads.square, (entity, loads.is_ready)))
        .collect();
    let mut wanted = HashSet::new();
    let mut missing = Vec::new();
    for (whole, piece) in &land.sharper {
        let square = piece.square();
        let away = whole.distance(eye);
        match there.get(&square) {
            Some(_) if away < SHARP * STAYS => {
                wanted.insert(square);
            }
            Some((entity, _)) => commands.entity(*entity).despawn(),
            None if away < SHARP => missing.push((away, piece)),
            None => {}
        }
    }
    let on_their_way = there.values().filter(|(_, is_ready)| !is_ready).count();
    missing.sort_by(|(one, _), (other, _)| one.total_cmp(other));
    for (_, piece) in missing.iter().take(AT_ONCE.saturating_sub(on_their_way)) {
        spawn(&mut commands, &server, piece);
    }
    let is_there = |square: Square| {
        wanted.contains(&square) && there.get(&square).is_some_and(|(_, is_ready)| *is_ready)
    };
    let mut shown = HashSet::new();
    for square in there.keys().filter(|square| square.side == FINE) {
        square.show(&is_there, &mut shown);
    }
    for (_, loads, mut visibility) in &mut pieces {
        if loads.is_land && loads.square.side <= FINE {
            visibility.set_if_neq(if shown.contains(&loads.square) {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            });
        }
    }
}

pub(super) struct LandPlugin;

impl Plugin for LandPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Land>()
            .add_plugins(MaterialPlugin::<MapMaterial>::default())
            .add_systems(
                Update,
                (dress, refine, sharpen)
                    .chain()
                    .run_if(any_with_component::<Loads>),
            );
    }
}

#[cfg(test)]
pub(super) fn start_systems(world: &mut World) {
    IntoSystem::into_system(dress).initialize(world);
    IntoSystem::into_system(refine).initialize(world);
    IntoSystem::into_system(sharpen).initialize(world);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn north_is_ahead_and_east_is_right() {
        assert_eq!(place([1.0, 2.0, 3.0]), Vec3::new(1.0, 3.0, -2.0));
    }

    #[test]
    fn sharper_land_comes_only_when_all_of_it_is_there() {
        let whole = Square {
            side: FINE,
            corner: [-16, 0],
        };
        let parts = whole.parts();
        assert_eq!(parts[3].corner, [-8, 8]);
        let shown = |there: &[Square]| {
            let mut shown = HashSet::new();
            whole.show(&|square| there.contains(&square), &mut shown);
            shown
        };
        assert_eq!(shown(&parts[..3]), HashSet::from_iter([whole]));
        assert_eq!(shown(&parts), HashSet::from_iter(parts));
        let mut all = parts.to_vec();
        all.extend(parts[0].parts());
        let sharpest = shown(&all);
        assert_eq!(sharpest.len(), 7);
        assert!(!sharpest.contains(&parts[0]));
    }

    #[test]
    fn the_distance_to_land_counts_in_its_sides() {
        let square = Square {
            side: 8,
            corner: [0, 8],
        };
        let side = 8.0 * CELL;
        let above = Vec3::new(side * 0.5, side, -side * 1.5);
        assert!((square.distance(above) - 1.0).abs() < 1e-4);
        let east = Vec3::new(side * 3.0, 0.0, -side * 1.5);
        assert!((square.distance(east) - 2.0).abs() < 1e-4);
    }

    #[test]
    fn a_surface_waits_for_its_texture() {
        let images = Assets::<Image>::default();
        let missing = StandardMaterial {
            base_color_texture: Some(images.reserve_handle()),
            ..default()
        };
        assert!(MapMaterial::of(&missing, &images).is_none());
        let water = MapMaterial::of(&StandardMaterial::default(), &images).unwrap();
        assert_eq!(water.land.flags, Vec4::new(0.0, 0.0, 0.0, 1.0));
    }
}
