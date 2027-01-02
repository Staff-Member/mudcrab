//! The land of the world map: the pieces of distant land and of distant buildings that the game's
//! data has for the whole world, on a layer of their own that only the camera of the map sees.
//!
//! The coarse land comes first, as it is there at once. The finer one takes its place when all of it
//! is loaded.

use crate::streaming::requests::load_model_scene;
use bevy::{
    asset::embedded_asset,
    camera::visibility::{NoFrustumCulling, RenderLayers},
    light::{NotShadowCaster, NotShadowReceiver},
    mesh::MeshVertexBufferLayoutRef,
    pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin},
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
                if is_seen && (piece.side == FINE || piece.side == COARSE && is_land) {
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
}

/// A point of the world on the map, which has its zero where the world has it.
pub fn place([east, north, up]: [f32; 3]) -> Vec3 {
    Vec3::new(east, up, -north)
}

/// A piece that was asked for. It is hidden until all of its surfaces are ready.
#[derive(Component, Debug)]
pub struct Loads {
    side: u32,
    is_ready: bool,
}

/// The land that the open map shows.
#[derive(Resource, Debug, Default)]
pub struct Land {
    /// What is asked for after the coarse land is there.
    waits: Vec<Piece>,
    asked: Option<std::time::Instant>,
}

impl Land {
    /// Asks for the coarse land, and keeps the rest for later.
    pub fn open(&mut self, commands: &mut Commands, server: &AssetServer, pieces: &[Piece]) {
        let (first, later): (Vec<_>, Vec<_>) = pieces
            .iter()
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
            side: piece.side,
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
        if loads.side == COARSE {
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
    let has_finer = pieces.iter().any(|(_, loads, _)| loads.side != COARSE);
    for (entity, loads, mut visibility) in &mut pieces {
        if loads.side != COARSE {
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

pub(super) struct LandPlugin;

impl Plugin for LandPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "../shaders/world_map.wgsl");
        app.init_resource::<Land>()
            .add_plugins(MaterialPlugin::<MapMaterial>::default())
            .add_systems(
                Update,
                (dress, refine)
                    .chain()
                    .run_if(|land: Res<Land>| land.asked.is_some()),
            );
    }
}

#[cfg(test)]
pub(super) fn start_systems(world: &mut World) {
    IntoSystem::into_system(dress).initialize(world);
    IntoSystem::into_system(refine).initialize(world);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn north_is_ahead_and_east_is_right() {
        assert_eq!(place([1.0, 2.0, 3.0]), Vec3::new(1.0, 3.0, -2.0));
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
