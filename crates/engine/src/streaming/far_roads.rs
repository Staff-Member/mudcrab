//! Roads beyond the loaded cells.
//!
//! The game's data has no distant version of any road piece, so a road used to start at the edge of
//! the loaded cells. Here the real pieces of each cell are merged into one mesh per surface, which
//! keeps a road at two draws per cell. Every road model is loaded once, hidden, through the normal
//! model path. The merged meshes borrow its materials, so a far road looks like the near one, also
//! with a road mod or a snow variant. The meshes carry [`LodObjectCell`]: the object LOD hand-over
//! hides them once the cell's own models are drawn, and shows them again when the cell unloads.
//!
//! The distant land is coarser than the land the roads were laid on and covers them in places, so
//! the merged meshes are laid on top of it ([`lay_on_top`]).

use super::{
    ActiveSpace, PendingAssetProfile, PendingModel, RenderOrigin, StreamingCamera, StreamingWorld,
    cell_translation,
    lod::{LodChunkGridOrigin, lod_data_worldspace, lod_worldspace},
    lod_objects::LodObjectCell,
    lod_trees::DrawableReplacementReady,
    reference_placement, requests,
};
use crate::{
    config::EngineConfig,
    fade_in::FadesIn,
    object_materials::ObjectTextureSwapState,
    render::PLACED_OBJECT_RENDER_LAYERS,
    world::{
        components::{CELL_SIZE, ExpectedModelBounds, MeshHandle, WorldTransform},
        database::{AssetCatalog, CellKey, ReferenceRow, WorldDatabase},
        environment::EnvironmentCatalog,
    },
};
use bevy::{
    app::Propagate,
    camera::primitives::Aabb,
    gltf::GltfAssetLabel,
    light::NotShadowCaster,
    math::{Affine2, DVec3},
    mesh::{Indices, VertexAttributeValues},
    prelude::*,
    tasks::{AsyncComputeTaskPool, IoTaskPool, Task, block_on, poll_once},
};
use shared::world_assets::classify_streamed_model_path;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

/// How far roads reach, in cells around the camera's cell.
const REACH: i32 = 16;
/// How far a road lies above the distant land, and how far around each of its points the land is
/// checked, in game units.
const LAND_GAP: f32 = 8.0;
const LAND_LOOK: f32 = 96.0;
/// The side of the squares that sort the land triangles.
const LAND_SQUARE: f32 = 256.0;
/// Cells merged at the same time, and merged cells handed to the renderer per frame.
const MERGES_AT_ONCE: usize = 4;
const CELLS_PER_FRAME: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Piece {
    base: u32,
    /// From the model to the cell's south-west corner.
    transform: Transform,
}

/// What it takes to load the model of one base record.
#[derive(Debug, Clone)]
struct RoadModel {
    path: String,
    record_type: Option<String>,
    bounds: Option<ExpectedModelBounds>,
}

/// The file with the finest distant land of a cell, and the south-west cell of that file.
#[derive(Debug, Clone, PartialEq)]
struct LandFile {
    path: PathBuf,
    corner: IVec2,
}

#[derive(Debug, Default)]
struct RoadMap {
    land: HashMap<IVec2, LandFile>,
    pieces: HashMap<IVec2, Vec<Piece>>,
    /// By base record.
    models: HashMap<u32, RoadModel>,
}

/// One mesh of a road model, in the model's space, and the surface it is drawn with.
#[derive(Clone)]
struct Part {
    mesh: Arc<Mesh>,
    surface: usize,
}

enum Model {
    Loading(Entity),
    Ready(Arc<[Part]>),
    Failed,
}

enum Cell {
    Merging(Task<Vec<(usize, Mesh)>>),
    Drawn(Entity),
}

/// What makes two surfaces look the same.
#[derive(Debug, Clone, PartialEq)]
struct Look {
    textures: [Option<AssetId<Image>>; 2],
    uv_transform: Affine2,
    color: Color,
    alpha: AlphaMode,
    roughness: f32,
}

impl Look {
    fn of(material: &StandardMaterial) -> Self {
        Self {
            textures: [
                material.base_color_texture.as_ref().map(Handle::id),
                material.normal_map_texture.as_ref().map(Handle::id),
            ],
            uv_transform: material.uv_transform,
            color: material.base_color,
            alpha: material.alpha_mode,
            roughness: material.perceptual_roughness,
        }
    }
}

#[derive(Resource, Default)]
pub(super) struct FarRoads {
    worldspace: Option<u32>,
    reading: Option<Task<Result<RoadMap, String>>>,
    map: RoadMap,
    models: HashMap<u32, Model>,
    /// The hidden mesh entities whose materials the merged meshes borrow.
    surfaces: Vec<(Look, Entity)>,
    cells: HashMap<IVec2, Cell>,
    templates: Vec<Entity>,
}

impl FarRoads {
    fn reset(&mut self, commands: &mut Commands, worldspace: Option<u32>) {
        for entity in self.templates.drain(..) {
            commands.entity(entity).try_despawn();
        }
        for cell in self.cells.values() {
            if let Cell::Drawn(root) = cell {
                commands.entity(*root).try_despawn();
            }
        }
        *self = Self {
            worldspace,
            ..default()
        };
    }

    fn surface(&mut self, look: Look, entity: Entity) -> usize {
        if let Some(found) = self.surfaces.iter().position(|(known, _)| *known == look) {
            return found;
        }
        self.surfaces.push((look, entity));
        self.surfaces.len() - 1
    }
}

/// Sorts road placements by cell. Disabled ones and ones without a drawable model are left out.
fn road_map(worldspace_id: u32, rows: &[ReferenceRow]) -> RoadMap {
    let mut map = RoadMap::default();
    for row in rows {
        if !row.initially_enabled || row.enable_state_unresolved || row.base_is_marker {
            continue;
        }
        let Some(Ok(path)) = row.model_path.as_deref().map(classify_streamed_model_path) else {
            continue;
        };
        let cell = IVec2::new(
            (row.position[0] / CELL_SIZE).floor() as i32,
            (row.position[1] / CELL_SIZE).floor() as i32,
        );
        let key = CellKey::Exterior {
            worldspace_id,
            grid_x: cell.x,
            grid_y: cell.y,
        };
        let (_, transform, bounds, _) = reference_placement(key, row, None);
        map.pieces.entry(cell).or_default().push(Piece {
            base: row.base_form_id,
            transform,
        });
        map.models
            .entry(row.base_form_id)
            .or_insert_with(|| RoadModel {
                path,
                record_type: row.base_record_type.clone(),
                bounds,
            });
    }
    map
}

/// The land files of a cell and its eight neighbours, each once.
fn land_files(land: &HashMap<IVec2, LandFile>, cell: IVec2) -> Vec<LandFile> {
    let mut files: Vec<LandFile> = Vec::new();
    for x in -1..=1 {
        for y in -1..=1 {
            if let Some(file) = land.get(&(cell + IVec2::new(x, y)))
                && !files.contains(file)
            {
                files.push(file.clone());
            }
        }
    }
    files
}

/// The road cells within reach that satisfy `wanted`, nearest first.
fn cells_in_reach(
    pieces: &HashMap<IVec2, Vec<Piece>>,
    center: IVec2,
    wanted: impl Fn(IVec2) -> bool,
) -> Vec<IVec2> {
    let mut cells: Vec<IVec2> = pieces
        .keys()
        .copied()
        .filter(|&cell| in_reach(cell, center) && wanted(cell))
        .collect();
    cells.sort_by_key(|cell| (cell.distance_squared(center), cell.x, cell.y));
    cells
}

fn in_reach(cell: IVec2, center: IVec2) -> bool {
    cell.chebyshev_distance(center) <= REACH.unsigned_abs()
}

/// Triangles around one cell, for looking up how high they reach: distant land or roads.
#[derive(Default)]
struct Heights {
    /// Triangles by the grid square their box touches, relative to the cell's corner in Bevy axes.
    squares: HashMap<IVec2, Vec<[Vec3; 3]>>,
}

impl Heights {
    /// Reads the land files of the cell and its neighbours, whose land road ends reach.
    fn read(cell: IVec2, files: &[LandFile]) -> Self {
        let mut land = Self::default();
        for file in files {
            let offset = (file.corner - cell).as_vec2() * CELL_SIZE;
            match read_triangles(&file.path) {
                Ok(triangles) => {
                    for triangle in triangles {
                        land.add(
                            triangle.map(|[x, y, z]| Vec3::new(x + offset.x, z, -(y + offset.y))),
                        );
                    }
                }
                Err(reason) => {
                    warn!(file = %file.path.display(), %reason, "distant land may cover a road");
                }
            }
        }
        land
    }

    /// The road pieces of a cell and its neighbours, relative to the cell's corner.
    fn of_roads(pieces: &[(Transform, Arc<[Part]>)]) -> Self {
        let mut roads = Self::default();
        for (transform, parts) in pieces {
            for part in parts.iter() {
                match part.mesh.triangles() {
                    Ok(triangles) => {
                        for triangle in triangles {
                            roads.add(
                                triangle
                                    .vertices
                                    .map(|point| transform.transform_point(point)),
                            );
                        }
                    }
                    Err(error) => warn!(%error, "distant road pieces may cover each other"),
                }
            }
        }
        roads
    }

    fn add(&mut self, triangle: [Vec3; 3]) {
        let [a, b, c] = triangle;
        let (min, max) = (a.min(b).min(c), a.max(b).max(c));
        let reach = CELL_SIZE * 1.5;
        let middle = CELL_SIZE * 0.5;
        if min.x > middle + reach
            || max.x < middle - reach
            || min.z > -middle + reach
            || max.z < -middle - reach
        {
            return;
        }
        let (first, last) = (Self::square(min.x, min.z), Self::square(max.x, max.z));
        for x in first.x..=last.x {
            for y in first.y..=last.y {
                self.squares
                    .entry(IVec2::new(x, y))
                    .or_default()
                    .push(triangle);
            }
        }
    }

    fn square(x: f32, z: f32) -> IVec2 {
        (Vec2::new(x, z) / LAND_SQUARE).floor().as_ivec2()
    }

    fn height(&self, x: f32, z: f32) -> Option<f32> {
        let point = Vec2::new(x, z);
        self.squares
            .get(&Self::square(x, z))?
            .iter()
            .filter_map(|&[a, b, c]| {
                let (ab, ac, ap) = (b.xz() - a.xz(), c.xz() - a.xz(), point - a.xz());
                let area = ab.perp_dot(ac);
                if area.abs() < 1.0 {
                    return None;
                }
                let (v, w) = (ap.perp_dot(ac) / area, ab.perp_dot(ap) / area);
                (v >= -1e-4 && w >= -1e-4 && v + w <= 1.0 + 1e-4)
                    .then_some(a.y + v * (b.y - a.y) + w * (c.y - a.y))
            })
            .reduce(f32::max)
    }
}

/// Raises a road where the distant land would cover it.
///
/// Pieces overlap where they meet, also across cells: the dirt edge of one lies just below the
/// stones of the next. Raising each point to the land would put both at one height, where they
/// flicker. So everything at one place rises by the same amount, by what the topmost of all `roads`
/// there needs, and the layers keep their order.
fn lay_on_top(road: &mut Mesh, land: &Heights, roads: &Heights) {
    let Some(VertexAttributeValues::Float32x3(points)) =
        road.attribute_mut(Mesh::ATTRIBUTE_POSITION)
    else {
        return;
    };
    for [x, y, z] in points {
        // A crest between two points of the road would still show, so look around the point.
        let highest = [(0.0, 0.0), (1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)]
            .into_iter()
            .filter_map(|(dx, dz)| land.height(*x + dx * LAND_LOOK, *z + dz * LAND_LOOK))
            .reduce(f32::max);
        if let Some(height) = highest {
            let top = roads.height(*x, *z).map_or(*y, |top| top.max(*y));
            *y += (height + LAND_GAP - top).max(0.0);
        }
    }
}

/// The land triangles of a distant land file, in game units from its south-west corner.
fn read_triangles(path: &Path) -> Result<Vec<[[f32; 3]; 3]>, String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let file = ::gltf::Gltf::from_slice(&bytes).map_err(|error| error.to_string())?;
    let blob = file.blob.as_deref();
    let mut triangles = Vec::new();
    for node in file.nodes() {
        let Some(mesh) = node.mesh().filter(|_| {
            node.name()
                .is_some_and(|name| name.starts_with("terrain_quadrant"))
        }) else {
            continue;
        };
        for primitive in mesh.primitives() {
            let reader = primitive.reader(|buffer| (buffer.index() == 0).then_some(blob).flatten());
            let (Some(points), Some(indices)) = (reader.read_positions(), reader.read_indices())
            else {
                return Err("a land mesh has no positions or no indices".into());
            };
            let points: Vec<[f32; 3]> = points.collect();
            let indices: Vec<u32> = indices.into_u32().collect();
            for &[a, b, c] in indices.as_chunks::<3>().0 {
                let point = |index: u32| points.get(index as usize).copied();
                let (Some(a), Some(b), Some(c)) = (point(a), point(b), point(c)) else {
                    return Err("a land mesh names a missing point".into());
                };
                triangles.push([a, b, c]);
            }
        }
    }
    Ok(triangles)
}

/// Joins the pieces of a cell into one mesh per surface, relative to the cell's corner.
fn merge_cell(pieces: Vec<(Transform, Arc<[Part]>)>) -> Vec<(usize, Mesh)> {
    let mut merged: Vec<(usize, Mesh)> = Vec::new();
    for (transform, parts) in pieces {
        for part in parts.iter() {
            let mesh = (*part.mesh).clone().transformed_by(transform);
            let Some((_, whole)) = merged
                .iter_mut()
                .find(|(surface, _)| *surface == part.surface)
            else {
                merged.push((part.surface, mesh));
                continue;
            };
            if let Err(error) = whole.merge(&mesh) {
                warn!(%error, "a road piece is missing from the distance");
            }
        }
    }
    merged
}

/// A copy of a model's mesh in the model's space, ready to be merged.
fn part_mesh(mesh: &Mesh, to_model: Transform) -> Mesh {
    let mut mesh = mesh.clone().transformed_by(to_model);
    // A cell holds more vertices than 16-bit indices can name.
    if let Some(Indices::U16(short)) = mesh.indices() {
        let long = short.iter().copied().map(u32::from).collect();
        mesh.insert_indices(Indices::U32(long));
    }
    mesh
}

type Templates<'w, 's> = Query<
    'w,
    's,
    (
        Has<DrawableReplacementReady>,
        Has<PendingAssetProfile>,
        Option<&'static ObjectTextureSwapState>,
    ),
>;

type Surfaces<'w, 's> = Query<
    'w,
    's,
    (
        &'static Mesh3d,
        &'static MeshMaterial3d<StandardMaterial>,
        &'static GlobalTransform,
        &'static Visibility,
    ),
>;

#[allow(clippy::too_many_arguments)]
pub(super) fn update(
    mut commands: Commands,
    config: Res<EngineConfig>,
    space: Option<Res<ActiveSpace>>,
    environment: Option<Res<EnvironmentCatalog>>,
    (database, catalog, asset_server): (Res<WorldDatabase>, Res<AssetCatalog>, Res<AssetServer>),
    origin: Res<RenderOrigin>,
    camera: Query<&Transform, With<StreamingCamera>>,
    children: Query<&Children>,
    (templates, surfaces): (Templates, Surfaces),
    materials: Res<Assets<StandardMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut streaming: ResMut<StreamingWorld>,
    mut roads: ResMut<FarRoads>,
) {
    let Ok(camera) = camera.single() else {
        return;
    };
    let roads = &mut *roads;
    let worldspace = lod_worldspace(
        config.stream_radius(),
        space.as_deref(),
        config.worldspace_id(),
    )
    .and_then(|active| lod_data_worldspace(active, environment.as_deref()));
    if roads.worldspace != worldspace {
        roads.reset(&mut commands, worldspace);
        if let Some(worldspace) = worldspace {
            let assets = config.assets_dir().to_path_buf();
            let read = database.placed_models_reader(worldspace, "landscape\\roads\\");
            roads.reading = Some(IoTaskPool::get().spawn(async move {
                let (rows, land) = read().map_err(|error| format!("{error:#}"))?;
                let mut map = road_map(worldspace, &rows);
                for file in land {
                    let (path, corner) = (assets.join(file.path), file.corner);
                    map.land.extend(file.cells.into_iter().map(|cell| {
                        let path = path.clone();
                        (cell, LandFile { path, corner })
                    }));
                }
                Ok(map)
            }));
        }
    }
    let Some(worldspace_id) = worldspace else {
        return;
    };
    if let Some(reading) = roads.reading.as_mut() {
        let Some(result) = block_on(poll_once(reading)) else {
            return;
        };
        roads.reading = None;
        match result {
            Ok(map) => roads.map = map,
            Err(reason) => warn!(%reason, "roads end at the loaded cells"),
        }
    }
    let center = origin.0
        + IVec2::new(
            (camera.translation.x / CELL_SIZE).floor() as i32,
            (-camera.translation.z / CELL_SIZE).floor() as i32,
        );

    roads.cells.retain(|&cell, state| {
        let keep = in_reach(cell, center);
        if !keep && let Cell::Drawn(root) = state {
            commands.entity(*root).try_despawn();
        }
        keep
    });
    collect_models(roads, &templates, &children, &surfaces, &materials, &meshes);

    let missing = cells_in_reach(&roads.map.pieces, center, |cell| {
        !roads.cells.contains_key(&cell)
    });
    for cell in missing {
        let merging = roads
            .cells
            .values()
            .filter(|cell| matches!(cell, Cell::Merging(_)))
            .count();
        if merging >= MERGES_AT_ONCE {
            break;
        }
        // The pieces of the neighbours too: they reach over the border.
        let pieces: Vec<(bool, Piece)> = (-1..=1)
            .flat_map(|x| (-1..=1).map(move |y| IVec2::new(x, y)))
            .flat_map(|step| {
                let offset = Vec3::new(step.x as f32, 0.0, -step.y as f32) * CELL_SIZE;
                roads
                    .map
                    .pieces
                    .get(&(cell + step))
                    .into_iter()
                    .flatten()
                    .map(move |piece| {
                        let mut piece = *piece;
                        piece.transform.translation += offset;
                        (step == IVec2::ZERO, piece)
                    })
            })
            .collect();
        for base in pieces.iter().map(|(_, piece)| piece.base) {
            if !roads.models.contains_key(&base) {
                let template = spawn_template(
                    &mut commands,
                    (&config, cell),
                    &asset_server,
                    &catalog,
                    &mut streaming,
                    base,
                    &roads.map.models[&base],
                );
                roads.templates.push(template);
                roads.models.insert(base, Model::Loading(template));
            }
        }
        let ready: Option<Vec<_>> = pieces
            .iter()
            .filter_map(|(own, piece)| match &roads.models[&piece.base] {
                Model::Loading(_) => Some(None),
                Model::Ready(parts) => Some(Some((*own, (piece.transform, parts.clone())))),
                Model::Failed => None,
            })
            .collect();
        if let Some(ready) = ready {
            let land = land_files(&roads.map.land, cell);
            let task = AsyncComputeTaskPool::get().spawn(async move {
                let own = ready
                    .iter()
                    .filter(|(own, _)| *own)
                    .map(|(_, piece)| piece.clone())
                    .collect();
                let around: Vec<_> = ready.into_iter().map(|(_, piece)| piece).collect();
                let mut merged = merge_cell(own);
                let (land, around) = (Heights::read(cell, &land), Heights::of_roads(&around));
                for (_, road) in &mut merged {
                    lay_on_top(road, &land, &around);
                }
                merged
            });
            roads.cells.insert(cell, Cell::Merging(task));
        }
    }

    let mut finished: Vec<IVec2> = roads
        .cells
        .iter()
        .filter(|(_, state)| matches!(state, Cell::Merging(task) if task.is_finished()))
        .map(|(cell, _)| *cell)
        .collect();
    finished.sort_by_key(|cell| (cell.distance_squared(center), cell.x, cell.y));
    for cell in finished.into_iter().take(CELLS_PER_FRAME) {
        let Some(Cell::Merging(task)) = roads.cells.remove(&cell) else {
            continue;
        };
        let key = CellKey::Exterior {
            worldspace_id,
            grid_x: cell.x,
            grid_y: cell.y,
        };
        let root = commands
            .spawn((
                Name::new(format!("Far road {},{}", cell.x, cell.y)),
                LodObjectCell(key),
                LodChunkGridOrigin {
                    grid_x: i64::from(cell.x),
                    grid_y: i64::from(cell.y),
                },
                Transform::from_translation(cell_translation(key, origin.0)),
                Visibility::Inherited,
                FadesIn,
                Propagate(PLACED_OBJECT_RENDER_LAYERS),
            ))
            .id();
        for (surface, mesh) in block_on(task) {
            let drawn = commands.spawn_empty().id();
            // The copy keeps every component that decides how the near road is shaded.
            commands
                .entity(roads.surfaces[surface].1)
                .clone_with_opt_out(drawn, |cloner| {
                    cloner.deny::<(ChildOf, Children, Aabb, Mesh3d, Name)>();
                });
            commands.entity(drawn).insert((
                Name::new("Far road surface"),
                Mesh3d(meshes.add(mesh)),
                Transform::IDENTITY,
                NotShadowCaster,
                ChildOf(root),
            ));
        }
        roads.cells.insert(cell, Cell::Drawn(root));
    }
}

/// Loads one road model out of sight, the way a placed reference loads.
fn spawn_template(
    commands: &mut Commands,
    (config, cell): (&EngineConfig, IVec2),
    asset_server: &AssetServer,
    catalog: &AssetCatalog,
    streaming: &mut StreamingWorld,
    base: u32,
    model: &RoadModel,
) -> Entity {
    let path = &model.path;
    let sequence = streaming.next_model_sequence;
    streaming.next_model_sequence = sequence.saturating_add(1);
    let mut template = commands.spawn((
        Name::new(format!("Far road model {base:08X}")),
        Transform::IDENTITY,
        WorldTransform(Mat4::IDENTITY),
        Visibility::Hidden,
        MeshHandle(path.clone()),
        PendingAssetProfile {
            started: Instant::now(),
            scene_spawned: false,
            path: path.clone(),
            form_id: 0,
            base_form_id: base,
            base_record_type: model.record_type.clone(),
            static_physics: false,
            cell_id: 0,
            actor_scene: false,
        },
    ));
    if requests::enabled(config) {
        template.insert(requests::SceneRequest {
            path: path.clone(),
            cell: None,
            coarse_terrain: false,
            retry_cleanup: None,
            content_identity: None,
            sequence,
            center: DVec3::new(
                (f64::from(cell.x) + 0.5) * f64::from(CELL_SIZE),
                0.0,
                -(f64::from(cell.y) + 0.5) * f64::from(CELL_SIZE),
            ),
            radius: None,
            collision_candidate: false,
            handle: None,
            started: Instant::now(),
            allow_retry: false,
        });
    } else {
        template.insert(PendingModel {
            handle: asset_server.load(GltfAssetLabel::Scene(0).from_asset(path.clone())),
            sequence,
        });
    }
    if let Some(bounds) = model.bounds {
        template.insert(bounds);
    }
    if let Some(swaps) = catalog.object_texture_swaps(base) {
        template.insert(swaps.with_state());
    }
    template.id()
}

/// Takes the meshes of every road model that finished loading.
fn collect_models(
    roads: &mut FarRoads,
    templates: &Templates,
    children: &Query<&Children>,
    surfaces: &Surfaces,
    materials: &Assets<StandardMaterial>,
    meshes: &Assets<Mesh>,
) {
    let loading: Vec<(u32, Entity)> = roads
        .models
        .iter()
        .filter_map(|(base, model)| match model {
            Model::Loading(template) => Some((*base, *template)),
            _ => None,
        })
        .collect();
    for (base, template) in loading {
        let Ok((ready, pending, swapped)) = templates.get(template) else {
            continue;
        };
        // A model that could not be loaded never gets its texture swap.
        if pending || (ready && matches!(swapped, Some(ObjectTextureSwapState::Pending))) {
            continue;
        }
        let mut parts = Vec::new();
        for entity in children.iter_descendants(template).filter(|_| ready) {
            let Ok((mesh, material, to_model, visibility)) = surfaces.get(entity) else {
                continue;
            };
            // A texture swap can hide a shape. The template itself is always hidden.
            if *visibility == Visibility::Hidden {
                continue;
            }
            let (Some(mesh), Some(material)) = (meshes.get(mesh), materials.get(material)) else {
                continue;
            };
            let look = Look::of(material);
            parts.push(Part {
                mesh: Arc::new(part_mesh(mesh, to_model.compute_transform())),
                surface: roads.surface(look, entity),
            });
        }
        let model = if parts.is_empty() {
            warn!(
                base = format_args!("{base:08X}"),
                "this road model is missing from the distance"
            );
            Model::Failed
        } else {
            Model::Ready(parts.into())
        };
        roads.models.insert(base, model);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{asset::RenderAssetUsages, mesh::PrimitiveTopology};

    fn triangle(surface: usize) -> Arc<[Part]> {
        let mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_POSITION,
            vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
        )
        .with_inserted_indices(Indices::U16(vec![0, 1, 2]));
        Arc::from([Part {
            mesh: Arc::new(part_mesh(&mesh, Transform::IDENTITY)),
            surface,
        }])
    }

    #[test]
    fn pieces_of_one_surface_share_a_mesh_at_their_own_places() {
        let merged = merge_cell(vec![
            (Transform::from_xyz(10.0, 0.0, 0.0), triangle(0)),
            (Transform::from_xyz(20.0, 0.0, 0.0), triangle(0)),
            (Transform::IDENTITY, triangle(1)),
        ]);
        assert_eq!(merged.len(), 2);
        let (surface, mesh) = &merged[0];
        assert_eq!(*surface, 0);
        assert_eq!(mesh.count_vertices(), 6);
        assert_eq!(
            mesh.indices().unwrap().iter().collect::<Vec<_>>(),
            [0, 1, 2, 3, 4, 5]
        );
        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .unwrap()
            .as_float3()
            .unwrap();
        assert_eq!((positions[0][0], positions[3][0]), (10.0, 20.0));
    }

    #[test]
    fn a_road_lies_on_top_of_the_distant_land() {
        let mut land = Heights::default();
        // Flat land at height 50 under the south-west half of the cell.
        land.add([
            Vec3::new(0.0, 50.0, 0.0),
            Vec3::new(CELL_SIZE, 50.0, 0.0),
            Vec3::new(0.0, 50.0, -CELL_SIZE),
        ]);
        let mut road = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(
            Mesh::ATTRIBUTE_POSITION,
            vec![
                [500.0, 0.0, -500.0],
                [600.0, 90.0, -500.0],
                [4000.0, 0.0, -4000.0],
            ],
        );
        lay_on_top(&mut road, &land, &Heights::default());
        let heights: Vec<f32> = road
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .unwrap()
            .as_float3()
            .unwrap()
            .iter()
            .map(|point| point[1])
            .collect();
        assert_eq!(heights, [50.0 + LAND_GAP, 90.0, 0.0]);
    }

    #[test]
    fn road_pieces_that_overlap_keep_their_order_on_the_distant_land() {
        let mut land = Heights::default();
        land.add([
            Vec3::new(0.0, 50.0, 0.0),
            Vec3::new(CELL_SIZE, 80.0, 0.0),
            Vec3::new(0.0, 60.0, -CELL_SIZE),
        ]);
        // The stones of one cell, and below them the dirt edge that reaches over from the next.
        let piece = |height| {
            let mesh = Mesh::new(
                PrimitiveTopology::TriangleList,
                RenderAssetUsages::default(),
            )
            .with_inserted_attribute(
                Mesh::ATTRIBUTE_POSITION,
                vec![
                    [500.0, height, -500.0],
                    [700.0, height, -500.0],
                    [500.0, height, -700.0],
                ],
            )
            .with_inserted_indices(Indices::U32(vec![0, 1, 2]));
            let parts: Arc<[Part]> = Arc::from([Part {
                mesh: Arc::new(mesh),
                surface: 0,
            }]);
            (Transform::IDENTITY, parts)
        };
        let (stones, dirt) = (piece(20.0), piece(0.0));
        let roads = Heights::of_roads(&[stones.clone(), dirt.clone()]);
        let laid = |piece| {
            let mut road = merge_cell(vec![piece]).remove(0).1;
            lay_on_top(&mut road, &land, &roads);
            let points = road.attribute(Mesh::ATTRIBUTE_POSITION).unwrap();
            points.as_float3().unwrap().to_vec()
        };
        for (stone, dirt) in laid(stones).into_iter().zip(laid(dirt)) {
            assert!((stone[1] - dirt[1] - 20.0).abs() < 0.01);
            assert!(stone[1] >= land.height(stone[0], stone[2]).unwrap() + LAND_GAP);
        }
    }

    #[test]
    fn neighbours_that_share_a_land_file_read_it_once() {
        let file = |name: &str, corner| LandFile {
            path: name.into(),
            corner,
        };
        let (west, east) = (file("w", IVec2::ZERO), file("e", IVec2::new(4, 0)));
        let land = (0..8)
            .map(|x| {
                let file = if x < 4 { &west } else { &east };
                (IVec2::new(x, 0), file.clone())
            })
            .collect();
        assert_eq!(
            land_files(&land, IVec2::new(1, 0)),
            std::slice::from_ref(&west)
        );
        assert_eq!(land_files(&land, IVec2::new(3, 0)), [west, east]);
    }

    #[test]
    fn cells_in_reach_come_nearest_first() {
        let pieces = [
            IVec2::new(3, 0),
            IVec2::new(-1, 0),
            IVec2::new(REACH, 0),
            IVec2::new(REACH + 1, 0),
        ]
        .into_iter()
        .map(|cell| (cell, Vec::new()))
        .collect();
        assert_eq!(
            cells_in_reach(&pieces, IVec2::ZERO, |cell| cell.x != 3),
            [IVec2::new(-1, 0), IVec2::new(REACH, 0)]
        );
    }

    #[test]
    fn only_surfaces_that_look_the_same_are_shared() {
        let mut roads = FarRoads::default();
        let mut world = World::new();
        let (first, second) = (world.spawn_empty().id(), world.spawn_empty().id());
        let plain = Look::of(&StandardMaterial::default());
        let snow = Look {
            textures: [Some(AssetId::invalid()), None],
            ..plain
        };
        let wider = Look {
            uv_transform: Affine2::from_scale(Vec2::splat(2.0)),
            ..plain
        };
        assert_eq!(roads.surface(plain.clone(), first), 0);
        assert_eq!(roads.surface(snow, second), 1);
        assert_eq!(roads.surface(wider, second), 2);
        assert_eq!(roads.surface(plain, second), 0);
        assert_eq!(roads.surfaces[0].1, first);
    }
}
