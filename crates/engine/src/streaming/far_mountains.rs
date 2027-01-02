//! Real mountains out to the edge of the finest distant objects.
//!
//! Skyrim keeps the real models of big objects only a few cells out and draws rough copies beyond.
//! The copies of peaks, cliffs and ridges are pieces of their own, with the repeating texture of the
//! mountains, in the finest distant object files. Each of these pieces makes room for the real models
//! of its cell once they stand. All of them together are a dozen models, so they are drawn in groups.
//! Mountain trims and slopes share a piece with rocks and keep their rough copies.
//!
//! A cell without such a piece gets no real mountains, so the two never stand in one place: files
//! further out are not split by cell. `large_references.rs` draws the mountains of the nearer cells.

use super::{
    ActiveSpace, CellStatus, PendingAssetProfile, PendingModel, RenderOrigin, StreamingCamera,
    StreamingWorld, cell_translation,
    far_ground::distance,
    large_references::{self, LargeReferences},
    lod::{lod_data_worldspace, lod_worldspace},
    lod_objects::LodObjectCell,
    lod_trees::DrawableReplacementReady,
};
use crate::{
    config::EngineConfig,
    fade_in::{Arriving, Leaving},
    world::{
        actor_catalog::ActorCatalog,
        components::{CELL_SIZE, ExteriorCellGrid},
        database::{AssetCatalog, CellKey, ReferenceRow, WorldDatabase},
        environment::EnvironmentCatalog,
    },
};
use bevy::{
    gltf::GltfMaterialExtras,
    prelude::*,
    tasks::{IoTaskPool, Task, block_on, poll_once},
};
use shared::world_assets::classify_streamed_model_path;
use std::collections::{HashMap, HashSet};

const FOLDER: &str = "landscape\\mountains\\";
const TEXTURES: &str = "textures/landscape/mountains/";
/// The models whose rough copies are pieces of their own.
const OWN_PIECES: [&str; 4] = [
    "mountaincliff",
    "mountainpeak",
    "mountainridge",
    "mountaintrimslab",
];
/// The slope is a cliff by name, but shares its piece with rocks.
const SHARED_PIECE: &str = "mountaincliffslope";
const CELLS_PER_FRAME: usize = 4;

type Mountains = HashMap<IVec2, Vec<(ReferenceRow, String)>>;

struct Placed {
    root: Entity,
    /// Every model stands and has blended in.
    done: bool,
}

#[derive(Resource, Default)]
pub(super) struct FarMountains {
    worldspace: Option<u32>,
    reading: Option<Task<Result<Mountains, String>>>,
    mountains: Mountains,
    cells: HashMap<IVec2, Placed>,
}

/// The mesh of a rough copy, with the cell it stands in.
#[derive(Component)]
pub(super) struct RoughMountain(IVec2);

type Ready<'w, 's> = Query<'w, 's, (), With<DrawableReplacementReady>>;

type Unfinished<'w, 's> = Query<
    'w,
    's,
    (),
    Or<(
        With<Arriving>,
        With<PendingModel>,
        With<PendingAssetProfile>,
    )>,
>;

fn is_mountain_texture(extras: &str) -> bool {
    extras.to_ascii_lowercase().contains(TEXTURES)
}

fn has_own_piece(model: &str) -> bool {
    let model = model.to_ascii_lowercase().replace('/', "\\");
    model.strip_prefix(FOLDER).is_some_and(|file| {
        !file.starts_with(SHARED_PIECE) && OWN_PIECES.iter().any(|name| file.starts_with(name))
    })
}

fn by_cell(rows: Vec<ReferenceRow>) -> Mountains {
    let mut mountains = Mountains::new();
    for row in rows {
        if !row.initially_enabled || row.enable_state_unresolved || row.base_is_marker {
            continue;
        }
        let Some(model) = row.model_path.as_deref().filter(|path| has_own_piece(path)) else {
            continue;
        };
        // silent-ok: the loaded cell reports a model that cannot be drawn.
        let Ok(path) = classify_streamed_model_path(model) else {
            continue;
        };
        let cell = IVec2::new(
            (row.position[0] / CELL_SIZE).floor() as i32,
            (row.position[1] / CELL_SIZE).floor() as i32,
        );
        mountains.entry(cell).or_default().push((row, path));
    }
    mountains
}

/// Marks the rough mountains among new pieces of distant objects.
pub(super) fn tag_rough_mountains(
    mut commands: Commands,
    pieces: Query<(Entity, &LodObjectCell), Added<LodObjectCell>>,
    children: Query<&Children>,
    materials: Query<&GltfMaterialExtras>,
) {
    for (piece, cell) in &pieces {
        let CellKey::Exterior { grid_x, grid_y, .. } = cell.0 else {
            continue;
        };
        for mesh in children.iter_descendants(piece) {
            if materials
                .get(mesh)
                .is_ok_and(|extras| is_mountain_texture(&extras.value))
            {
                commands
                    .entity(mesh)
                    .insert(RoughMountain(IVec2::new(grid_x, grid_y)));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn update(
    mut commands: Commands,
    config: Res<EngineConfig>,
    (database, catalog, asset_server): (Res<WorldDatabase>, Res<AssetCatalog>, Res<AssetServer>),
    (actor_catalog, environment): (Option<Res<ActorCatalog>>, Option<Res<EnvironmentCatalog>>),
    space: Option<Res<ActiveSpace>>,
    origin: Res<RenderOrigin>,
    camera: Query<&Transform, With<StreamingCamera>>,
    children: Query<&Children>,
    (unfinished, ready): (Unfinished, Ready),
    mut rough: Query<(&RoughMountain, &mut Visibility)>,
    large: Res<LargeReferences>,
    mut streaming: ResMut<StreamingWorld>,
    mut far: ResMut<FarMountains>,
) {
    // silent-ok: without a camera nothing is drawn.
    let Ok(camera) = camera.single() else {
        return;
    };
    let far = &mut *far;
    let loaded = config.stream_radius();
    let radius = config.far_view().mountain_radius;
    let active = lod_worldspace(loaded, space.as_deref(), config.worldspace_id())
        .filter(|_| radius > loaded && !config.is_acceptance_picture());
    let worldspace = active.and_then(|active| lod_data_worldspace(active, environment.as_deref()));
    if far.worldspace != worldspace {
        for (_, cell) in far.cells.drain() {
            commands.entity(cell.root).try_despawn();
        }
        far.mountains.clear();
        far.worldspace = worldspace;
        far.reading = worldspace.map(|worldspace| {
            let read = database.placed_models_reader(worldspace, FOLDER);
            IoTaskPool::get().spawn(async move {
                let (rows, _) = read().map_err(|error| format!("{error:#}"))?;
                Ok(by_cell(rows))
            })
        });
    }
    let (Some(worldspace_id), Some(active)) = (worldspace, active) else {
        return;
    };
    if let Some(reading) = far.reading.as_mut() {
        let Some(result) = block_on(poll_once(reading)) else {
            return;
        };
        far.reading = None;
        match result {
            Ok(mountains) => far.mountains = mountains,
            Err(reason) => warn!(%reason, "distant mountains keep their rough copies"),
        }
    }
    let center = origin.0
        + IVec2::new(
            (camera.translation.x / CELL_SIZE).floor() as i32,
            (-camera.translation.z / CELL_SIZE).floor() as i32,
        );
    let key_in = |worldspace_id, cell: IVec2| CellKey::Exterior {
        worldspace_id,
        grid_x: cell.x,
        grid_y: cell.y,
    };
    let finished = |root| {
        children
            .get(root)
            .is_ok_and(|parts| !parts.iter().any(|part| unfinished.contains(part)))
    };
    // Cells whose mountains the loaded cell or the grid of big objects draws.
    let drawn_near = |cell| {
        let key = key_in(active, cell);
        large.marked_visibility(key) == Some(Visibility::Hidden)
            || matches!(streaming.cells.get(&key), Some(CellStatus::Resident { root }) if finished(*root))
    };
    // The grid's outermost cells are drawn by both, so that its edge can move without a gap.
    let inner = config.large_ref_grid_radius().max(loaded + 1);

    let split: HashSet<IVec2> = rough.iter().map(|(piece, _)| piece.0).collect();
    far.cells.retain(|&cell, placed| {
        let away = distance(cell, center);
        if away < inner && drawn_near(cell) {
            commands.entity(placed.root).try_despawn();
            return false;
        }
        if away > radius + 1 || !split.contains(&cell) {
            commands.entity(placed.root).try_insert(Leaving::default());
            return false;
        }
        // The rough copy stays where a model could not be loaded.
        placed.done |= finished(placed.root)
            && children
                .get(placed.root)
                .is_ok_and(|parts| parts.iter().all(|part| ready.contains(part)));
        true
    });
    for (piece, mut visibility) in &mut rough {
        let wanted = if far.cells.get(&piece.0).is_some_and(|placed| placed.done) {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        };
        visibility.set_if_neq(wanted);
    }

    let mut missing: Vec<IVec2> = split
        .into_iter()
        .filter(|cell| {
            (inner..=radius).contains(&distance(*cell, center))
                && !far.cells.contains_key(cell)
                && far.mountains.contains_key(cell)
        })
        .collect();
    missing.sort_by_key(|&cell| ((cell - center).length_squared(), cell.x, cell.y));
    for cell in missing.into_iter().take(CELLS_PER_FRAME) {
        let key = key_in(worldspace_id, cell);
        let root = commands
            .spawn((
                Name::new(format!("Far mountains {},{}", cell.x, cell.y)),
                ExteriorCellGrid(cell),
                Transform::from_translation(cell_translation(key, origin.0)),
                Visibility::Inherited,
            ))
            .with_children(|parent| {
                for (reference, path) in far.mountains[&cell].clone() {
                    large_references::place_model(
                        parent,
                        (&config, &asset_server, &catalog, actor_catalog.as_deref()),
                        key,
                        reference,
                        path,
                        (&mut streaming, None),
                        Name::new("Far mountain"),
                    );
                }
            })
            .id();
        far.cells.insert(cell, Placed { root, done: false });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_models_with_a_rough_piece_of_their_own_are_taken() {
        for model in [
            "Landscape\\Mountains\\MountainPeak01.nif",
            "landscape/mountains/mountaincliffsm01.nif",
            "Landscape\\Mountains\\MountainTrimSlab.nif",
            "Landscape\\Mountains\\MountainRidge02.nif",
        ] {
            assert!(has_own_piece(model), "{model}");
        }
        for model in [
            "Landscape\\Mountains\\MountainCliffSlope.nif",
            "Landscape\\Mountains\\MountainTrim01.nif",
            "Landscape\\Rocks\\RockCliff01.nif",
        ] {
            assert!(!has_own_piece(model), "{model}");
        }
    }

    #[test]
    fn a_rough_mountain_is_known_by_its_texture() {
        let extras = |path: &str| format!(r#"{{"objectNormalTexture":"{path}"}}"#);
        assert!(is_mountain_texture(&extras(
            "textures/landscape/mountains/mountainslab02_n.ktx2"
        )));
        assert!(!is_mountain_texture(&extras(
            "textures/landscape/rocks01_n.ktx2"
        )));
    }
}
