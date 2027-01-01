//! The real ground of cells beyond the loaded ones.
//!
//! The distant land has one blurry picture for 4 x 4 cells, and a coarser shape. This draws the
//! ground the near cells draw, without their objects, for [`crate::config::FarView::detailed_ground_radius`]
//! cells. Each cell blends in over the distant land, which then makes room for it the way it does
//! below a loaded cell. When the cell itself is loaded and solid, this copy goes: the two are the
//! same surface.

use super::{
    ActiveSpace, RenderOrigin, StreamingCamera, SurfaceDependencyState, SurfaceImageKind,
    build_terrain_quadrant_mesh, cell_translation,
    lod::{LodChunkGridOrigin, LodStreaming, lod_worldspace},
    validate_surface_dependencies, validate_terrain_snapshot,
};
use crate::{
    config::EngineConfig,
    fade_in::{GroundArriving, Leaving, ground_arriving},
    grass::GrassTerrain,
    render::{TerrainExtension, TerrainMaterial},
    swap_bridge::{SwapPrepared, SwapSurface, SwapWaiting},
    visual_profile::VisualProfile,
    world::{
        cache::{CellCache, TerrainSnapshot},
        components::CELL_SIZE,
        database::{AssetCatalog, CellKey, WorldDatabase},
    },
};
use bevy::{
    light::NotShadowCaster,
    prelude::*,
    tasks::{AsyncComputeTaskPool, IoTaskPool, Task, block_on, poll_once},
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// Cells built at the same time, and cells handed to the renderer per frame.
const BUILDS_AT_ONCE: usize = 8;
const CELLS_PER_FRAME: usize = 1;

/// One quarter of a cell's ground.
#[derive(Component)]
pub(crate) struct FarGroundPart;

/// The normal maps a quarter of ground still waits for.
#[derive(Component)]
pub(super) struct FarGroundNormals {
    color: Vec<Handle<Image>>,
    normal: Vec<Handle<Image>>,
}

/// Draws ground without normal maps when one of them cannot be loaded, as the near ground does.
/// It would wait for the map forever, and its cell would keep the distant land and get no grass.
pub(super) fn drop_failed_normals(
    mut commands: Commands,
    (asset_server, images): (Res<AssetServer>, Res<Assets<Image>>),
    profile: Res<VisualProfile>,
    mut materials: ResMut<Assets<TerrainMaterial>>,
    parts: Query<(
        Entity,
        &FarGroundNormals,
        &MeshMaterial3d<TerrainMaterial>,
        Has<SwapPrepared>,
    )>,
) {
    for (part, waiting, material, prepared) in &parts {
        let state = validate_surface_dependencies(
            &asset_server,
            &images,
            &waiting.normal,
            SurfaceImageKind::TerrainNormal,
            profile.decodes_colour_srgb(),
        );
        if let SurfaceDependencyState::Failed(reason) = state {
            debug!(%reason, "distant ground keeps its geometric normal");
            if let Some(mut material) = materials.get_mut(&material.0) {
                material.extension.drop_normal_maps();
            }
            let bound: Vec<_> = waiting.color.iter().map(Handle::id).collect();
            commands
                .entity(part)
                .entry::<SwapSurface>()
                .and_modify(move |mut surface| surface.set_images(bound));
        } else if !prepared {
            continue;
        }
        commands.entity(part).try_remove::<FarGroundNormals>();
    }
}

/// A cell that draws its real ground without being loaded.
#[derive(Component, Clone, Copy)]
pub struct FarGroundCell {
    pub id: u32,
    pub grid: IVec2,
}

enum Cell {
    Building(u32, Arc<TerrainSnapshot>, Task<Built>),
    /// The surface waits here for grass until the ground below it is solid.
    Drawn(Entity, Option<GrassTerrain>),
    /// It has no ground, or ground that cannot be drawn alone. The distant land stays.
    Without,
}

#[derive(Resource, Default)]
pub(crate) struct FarGround {
    worldspace: Option<u32>,
    /// Cells that leave out part of their ground for a building. Only their objects fill the gap.
    reading: Option<Task<Result<HashSet<IVec2>, String>>>,
    cut: HashSet<IVec2>,
    cells: HashMap<IVec2, Cell>,
    /// The cells that blend out, until their ground is gone.
    leaving: HashMap<IVec2, Entity>,
    /// The cells whose ground is fully drawn, so the distant land below can go.
    solid: HashSet<IVec2>,
}

impl FarGround {
    pub(super) fn solid(&self) -> &HashSet<IVec2> {
        &self.solid
    }

    /// Whether cells beyond the loaded ones draw their real ground in this world.
    pub(super) fn is_on(&self) -> bool {
        self.worldspace.is_some()
    }

    #[cfg(test)]
    pub(super) fn on_for_test() -> Self {
        Self {
            worldspace: Some(60),
            ..Self::default()
        }
    }

    /// The cells whose ground is drawn, but still blends in or already blends out. The distant
    /// land shows through the pixels left out, and must not cover the others.
    pub(super) fn arriving(&self) -> impl Iterator<Item = IVec2> {
        self.cells
            .iter()
            .filter(|(cell, state)| matches!(state, Cell::Drawn(..)) && !self.solid.contains(*cell))
            .map(|(&cell, _)| cell)
            .chain(self.leaving.keys().copied())
    }

    fn reset(&mut self, commands: &mut Commands, worldspace: Option<u32>) {
        for (_, cell) in self.cells.drain() {
            if let Cell::Drawn(root, _) = cell {
                commands.entity(root).try_despawn();
            }
        }
        for root in self.leaving.values() {
            commands.entity(*root).try_despawn();
        }
        *self = Self {
            worldspace,
            ..Self::default()
        };
    }
}

type Built = Result<([Mesh; 4], Option<GrassTerrain>), String>;

pub(super) fn distance(cell: IVec2, center: IVec2) -> i32 {
    (cell - center).abs().max_element()
}

/// The cells from just outside the loaded ones out to `radius`, nearest first.
pub(super) fn ring(center: IVec2, loaded: i32, radius: i32) -> Vec<IVec2> {
    let mut cells: Vec<IVec2> = (-radius..=radius)
        .flat_map(|y| (-radius..=radius).map(move |x| center + IVec2::new(x, y)))
        .filter(|&cell| distance(cell, center) > loaded)
        .collect();
    cells.sort_by_key(|&cell| ((cell - center).length_squared(), cell.x, cell.y));
    cells
}

fn build(terrain: &TerrainSnapshot, grass: bool) -> Built {
    let quarters = [
        build_terrain_quadrant_mesh(terrain, 0)?,
        build_terrain_quadrant_mesh(terrain, 1)?,
        build_terrain_quadrant_mesh(terrain, 2)?,
        build_terrain_quadrant_mesh(terrain, 3)?,
    ];
    Ok((
        quarters,
        grass.then(|| GrassTerrain::from_snapshot(terrain)),
    ))
}

type Parts<'w, 's> = Query<
    'w,
    's,
    (
        &'static ChildOf,
        Has<GroundArriving>,
        Has<SwapWaiting>,
        Has<SwapPrepared>,
    ),
    With<FarGroundPart>,
>;

#[allow(clippy::too_many_arguments)]
pub(super) fn update(
    mut commands: Commands,
    (config, profile): (Res<EngineConfig>, Res<VisualProfile>),
    space: Option<Res<ActiveSpace>>,
    (database, catalog, cache): (Res<WorldDatabase>, Res<AssetCatalog>, Res<CellCache>),
    asset_server: Res<AssetServer>,
    origin: Res<RenderOrigin>,
    camera: Query<&Transform, With<StreamingCamera>>,
    lod: Res<LodStreaming>,
    parts: Parts,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<TerrainMaterial>>,
    mut ground: ResMut<FarGround>,
) {
    let Ok(camera) = camera.single() else {
        return;
    };
    let ground = &mut *ground;
    let loaded = config.stream_radius();
    let radius = config.far_view().detailed_ground_radius;
    let worldspace = lod_worldspace(loaded, space.as_deref(), config.worldspace_id())
        .filter(|_| radius > loaded && config.acceptance_screenshot.is_none());
    if ground.worldspace != worldspace {
        ground.reset(&mut commands, worldspace);
        if let Some(worldspace) = worldspace {
            let read = database.cut_ground_reader(worldspace);
            ground.reading = Some(
                IoTaskPool::get()
                    .spawn(async move { read().map_err(|error| format!("{error:#}")) }),
            );
        }
    }
    let Some(worldspace_id) = worldspace else {
        return;
    };
    if let Some(reading) = ground.reading.as_mut() {
        let Some(result) = block_on(poll_once(reading)) else {
            return;
        };
        ground.reading = None;
        match result {
            Ok(cut) => ground.cut = cut,
            Err(reason) => warn!(%reason, "cells with cut ground are not known"),
        }
    }
    let center = origin.0
        + IVec2::new(
            (camera.translation.x / CELL_SIZE).floor() as i32,
            (-camera.translation.z / CELL_SIZE).floor() as i32,
        );

    let standing: HashSet<Entity> = parts.iter().map(|(parent, ..)| parent.parent()).collect();
    ground.leaving.retain(|_, root| standing.contains(root));
    let leaving = &mut ground.leaving;
    ground.cells.retain(|&cell, state| {
        let away = distance(cell, center);
        let replaced = away <= loaded && lod.near_land_is_solid(cell);
        let keep = away <= radius + 1 && !replaced;
        if !keep && let Cell::Drawn(root, _) = state {
            if replaced {
                commands.entity(*root).try_despawn();
            } else {
                commands.entity(*root).try_insert(Leaving::default());
                leaving.insert(cell, *root);
            }
        }
        keep
    });

    let mut unfinished = HashSet::new();
    for (parent, arriving, waiting, prepared) in &parts {
        if arriving || (waiting && !prepared) {
            unfinished.insert(parent.parent());
        }
    }
    ground.solid.clear();
    for (&cell, state) in &mut ground.cells {
        if let Cell::Drawn(root, grass) = state
            && !unfinished.contains(root)
        {
            if let Some(grass) = grass.take() {
                commands.entity(*root).try_insert(grass);
            }
            ground.solid.insert(cell);
        }
    }

    let mut finished: Vec<_> = ground
        .cells
        .iter()
        .filter_map(|(&cell, state)| match state {
            Cell::Building(_, _, task) if task.is_finished() => Some(cell),
            _ => None,
        })
        .collect();
    finished.sort_by_key(|&cell| ((cell - center).length_squared(), cell.x, cell.y));
    for cell in finished.into_iter().take(CELLS_PER_FRAME) {
        let Some(Cell::Building(id, terrain, task)) = ground.cells.remove(&cell) else {
            continue;
        };
        let drawn = block_on(task).and_then(|(built, grass)| {
            let root = spawn(
                &mut commands,
                (&catalog, &asset_server),
                (&mut meshes, &mut materials),
                profile.decodes_colour_srgb(),
                cell_translation(
                    CellKey::Exterior {
                        worldspace_id,
                        grid_x: cell.x,
                        grid_y: cell.y,
                    },
                    origin.0,
                ),
                FarGroundCell { id, grid: cell },
                &terrain,
                built,
            )?;
            Ok((root, grass))
        });
        let state = match drawn {
            // Its parts are not seen by the query above until the next frame.
            Ok((root, grass)) => Cell::Drawn(root, grass),
            Err(reason) => {
                debug!(%cell, %reason, "distant land stays");
                Cell::Without
            }
        };
        ground.solid.remove(&cell);
        ground.cells.insert(cell, state);
    }

    let mut building = ground
        .cells
        .values()
        .filter(|cell| matches!(cell, Cell::Building(..)))
        .count();
    for cell in ring(center, loaded, radius) {
        if building >= BUILDS_AT_ONCE {
            break;
        }
        if ground.cells.contains_key(&cell) {
            continue;
        }
        let terrain = (!ground.cut.contains(&cell))
            .then(|| {
                catalog
                    .exterior_cells(worldspace_id, cell)
                    .find_map(|id| Some((id, cache.terrain(id)?)))
            })
            .flatten()
            .filter(|(_, terrain)| validate_terrain_snapshot(terrain, &catalog).is_ok());
        let state = match terrain {
            Some((id, terrain)) => {
                building += 1;
                let grass = config.grass;
                let terrain = Arc::new(terrain);
                let source = terrain.clone();
                Cell::Building(
                    id,
                    terrain,
                    AsyncComputeTaskPool::get().spawn(async move { build(&source, grass) }),
                )
            }
            None => Cell::Without,
        };
        ground.cells.insert(cell, state);
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn(
    commands: &mut Commands,
    (catalog, asset_server): (&AssetCatalog, &AssetServer),
    (meshes, materials): (&mut Assets<Mesh>, &mut Assets<TerrainMaterial>),
    colour_srgb: bool,
    translation: Vec3,
    cell: FarGroundCell,
    terrain: &TerrainSnapshot,
    built: [Mesh; 4],
) -> Result<Entity, String> {
    let mut quarters = Vec::with_capacity(4);
    for (quadrant, mesh) in (0..4u8).zip(built) {
        quarters.push((
            mesh,
            TerrainExtension::from_quadrant(terrain, quadrant, catalog, asset_server, colour_srgb)?,
        ));
    }
    let root = commands
        .spawn((
            Name::new(format!("Far ground {},{}", cell.grid.x, cell.grid.y)),
            cell,
            LodChunkGridOrigin {
                grid_x: i64::from(cell.grid.x),
                grid_y: i64::from(cell.grid.y),
            },
            Transform::from_translation(translation),
            Visibility::Inherited,
        ))
        .id();
    for (mesh, (extension, images)) in quarters {
        let material = materials.add(super::terrain_material(extension, colour_srgb));
        let surface = SwapSurface::new(
            material.id().untyped(),
            images
                .color
                .iter()
                .chain(images.normal.iter())
                .map(|handle| handle.id()),
        );
        commands.spawn((
            Name::new("Far ground quarter"),
            FarGroundPart,
            FarGroundNormals {
                color: images.color,
                normal: images.normal,
            },
            Mesh3d(meshes.add(mesh)),
            MeshMaterial3d(material),
            Transform::IDENTITY,
            NotShadowCaster,
            SwapWaiting,
            surface,
            ground_arriving(),
            ChildOf(root),
        ));
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_starts_outside_the_loaded_cells_and_comes_nearest_first() {
        let center = IVec2::new(5, -3);
        let cells = ring(center, 2, 4);
        assert_eq!(cells.len(), 9 * 9 - 5 * 5);
        assert_eq!(distance(cells[0], center), 3);
        assert!(
            cells
                .iter()
                .all(|&cell| (3..=4).contains(&distance(cell, center)))
        );
        assert!(ring(center, 4, 4).is_empty());
    }
}
