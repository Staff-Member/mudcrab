//! Real trees, plants and other objects without a distant model beyond the loaded cells.
//!
//! Skyrim draws plants only in the loaded cells, two away from the camera, and trees further out as
//! flat pictures. This places the real models, trees for [`crate::config::FarView::distant_tree_radius`]
//! cells and other plants for [`crate::config::FarView::distant_flora_radius`]. Rocks, banners and ruins
//! that have no distant model follow [`crate::config::FarView::distant_detail_radius`]. They are for
//! looks only. The picture of a tree leaves by itself when a tree with its FormID stands
//! (`lod_trees.rs`), and a copy here goes when its loaded cell has blended in.

use super::{
    ActiveSpace, CellStatus, PendingAssetProfile, PendingModel, RenderOrigin, StreamingCamera,
    StreamingWorld, cell_translation, far_ground::distance, far_ground::ring, large_references,
    lod::lod_worldspace,
};
use crate::{
    config::EngineConfig,
    fade_in::{Arriving, Leaving},
    world::{
        actor_catalog::ActorCatalog,
        components::{CELL_SIZE, ExteriorCellGrid},
        database::{AssetCatalog, CellKey, DatabaseRequest, ReferenceRow, WorldDatabase},
    },
};
use bevy::prelude::*;
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use shared::world_assets::classify_streamed_model_path;
use std::collections::HashMap;

/// Cells read at the same time, and cells placed per frame.
const READS_AT_ONCE: usize = 4;
const CELLS_PER_FRAME: usize = 1;

type Response = Result<Vec<ReferenceRow>, String>;

enum Cell {
    Reading(Receiver<Response>),
    Placed(Entity),
    /// Nothing grows here, or it could not be read.
    Without,
}

pub(super) const TREES: u8 = 0;
pub(super) const PLANTS: u8 = 1;
pub(super) const DETAILS: u8 = 2;

/// The cells with trees, with all other plants, or with the details.
#[derive(Resource, Default)]
pub(super) struct FarFlora<const KIND: u8> {
    worldspace: Option<u32>,
    cells: HashMap<IVec2, Cell>,
}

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

#[allow(clippy::too_many_arguments)]
pub(super) fn update<const KIND: u8>(
    mut commands: Commands,
    config: Res<EngineConfig>,
    (database, catalog): (Res<WorldDatabase>, Res<AssetCatalog>),
    actor_catalog: Option<Res<ActorCatalog>>,
    space: Option<Res<ActiveSpace>>,
    asset_server: Res<AssetServer>,
    origin: Res<RenderOrigin>,
    camera: Query<&Transform, With<StreamingCamera>>,
    children: Query<&Children>,
    unfinished: Unfinished,
    mut streaming: ResMut<StreamingWorld>,
    mut flora: ResMut<FarFlora<KIND>>,
) {
    // silent-ok: without a camera nothing is drawn.
    let Ok(camera) = camera.single() else {
        return;
    };
    let loaded = config.stream_radius();
    let radius = match KIND {
        TREES => config.far_view().distant_tree_radius,
        PLANTS => config.far_view().distant_flora_radius,
        _ => config.far_view().distant_detail_radius,
    };
    let worldspace = lod_worldspace(loaded, space.as_deref(), config.worldspace_id())
        .filter(|_| radius > loaded && !config.is_acceptance_picture());
    if flora.worldspace != worldspace {
        for (_, cell) in flora.cells.drain() {
            if let Cell::Placed(root) = cell {
                commands.entity(root).try_despawn();
            }
        }
        flora.worldspace = worldspace;
    }
    let Some(worldspace_id) = worldspace else {
        return;
    };
    let key = |cell: IVec2| CellKey::Exterior {
        worldspace_id,
        grid_x: cell.x,
        grid_y: cell.y,
    };
    let center = origin.0
        + IVec2::new(
            (camera.translation.x / CELL_SIZE).floor() as i32,
            (-camera.translation.z / CELL_SIZE).floor() as i32,
        );

    flora.cells.retain(|&cell, state| {
        let away = distance(cell, center);
        // The loaded cell has the same plants at the same places.
        let replaced = away <= loaded
            && matches!(streaming.cells.get(&key(cell)), Some(CellStatus::Resident { root })
                if children
                    .get(*root)
                    .is_ok_and(|parts| !parts.iter().any(|part| unfinished.contains(part))));
        let keep = away <= radius + 1 && !replaced;
        if !keep && let Cell::Placed(root) = state {
            if replaced {
                commands.entity(*root).try_despawn();
            } else {
                commands.entity(*root).try_insert(Leaving::default());
            }
        }
        keep
    });

    let mut waiting: Vec<_> = flora
        .cells
        .iter()
        .filter(|(_, state)| matches!(state, Cell::Reading(_)))
        .map(|(&cell, _)| cell)
        .collect();
    waiting.sort_by_key(|&cell| ((cell - center).length_squared(), cell.x, cell.y));
    let mut reading = waiting.len();
    let mut placed = 0;
    for cell in waiting {
        if placed == CELLS_PER_FRAME {
            break;
        }
        let Some(Cell::Reading(reply)) = flora.cells.get(&cell) else {
            continue;
        };
        let rows = match reply.try_recv() {
            Err(TryRecvError::Empty) => continue,
            Ok(Ok(mut rows)) => {
                rows.retain(|row| {
                    let tree = is_tree(row.base_record_type.as_deref(), row.model_path.as_deref());
                    KIND == DETAILS || tree == (KIND == TREES)
                });
                rows
            }
            Ok(Err(reason)) => {
                debug!(%cell, %reason, "no distant plants");
                Vec::new()
            }
            // silent-ok: the reader stops only with the game.
            Err(TryRecvError::Disconnected) => Vec::new(),
        };
        reading -= 1;
        let key = key(cell);
        // A square with an unknown large reference keeps its distant copies and draws none of the
        // large ones itself. Those without a distant copy would be missing until the cell loads.
        let blocked = KIND == DETAILS && catalog.keeps_distant_copies(key);
        let large = catalog.large_references.members.get(&key);
        let models = drawn_here(rows, large.filter(|_| !blocked));
        if models.is_empty() {
            flora.cells.insert(cell, Cell::Without);
            continue;
        }
        placed += 1;
        let root = commands
            .spawn((
                Name::new(format!("Far flora {},{}", cell.x, cell.y)),
                ExteriorCellGrid(cell),
                Transform::from_translation(cell_translation(key, origin.0)),
                Visibility::Inherited,
            ))
            .with_children(|parent| {
                for (reference, path) in models {
                    large_references::place_model(
                        parent,
                        (&config, &asset_server, &catalog, actor_catalog.as_deref()),
                        key,
                        reference,
                        path,
                        (&mut streaming, None),
                        Name::new("Far plant"),
                    );
                }
            })
            .id();
        flora.cells.insert(cell, Cell::Placed(root));
    }

    for cell in ring(center, loaded, radius) {
        if reading >= READS_AT_ONCE {
            break;
        }
        if flora.cells.contains_key(&cell) {
            continue;
        }
        let (reply, response) = bounded(1);
        let request = DatabaseRequest::LoadFlora {
            key: key(cell),
            details: KIND == DETAILS,
            reply,
        };
        if let Err(reason) = database.try_request(request) {
            // The queue is full of nearer things. The cell gets its turn later.
            debug!(%cell, %reason, "distant plants wait");
            break;
        }
        flora.cells.insert(cell, Cell::Reading(response));
        reading += 1;
    }
}

/// Whether this is a tree that Skyrim draws as a flat picture from afar. Stumps and driftwood have none.
fn is_tree(record: Option<&str>, model: Option<&str>) -> bool {
    record == Some("TREE")
        && model.is_some_and(|path| {
            let path = path.to_ascii_lowercase().replace('/', "\\");
            path.contains("landscape\\trees\\")
                && !["driftwood", "stump"]
                    .iter()
                    .any(|dead| path.contains(dead))
        })
}

/// The models to place. The big trees among the large references are drawn by
/// `large_references.rs`.
fn drawn_here(
    rows: Vec<ReferenceRow>,
    large: Option<&std::collections::HashSet<u32>>,
) -> Vec<(ReferenceRow, String)> {
    rows.into_iter()
        .filter(|row| !large.is_some_and(|large| large.contains(&row.form_id)))
        .filter_map(|row| {
            // silent-ok: the loaded cell reports a model that cannot be drawn.
            let path = classify_streamed_model_path(row.model_path.as_deref()?).ok()?;
            Some((row, path))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_trees_with_a_flat_picture_count_as_trees() {
        let tree = |record, model| is_tree(Some(record), Some(model));
        assert!(tree("TREE", "Landscape\\Trees\\TreePineForest05.nif"));
        assert!(tree(
            "TREE",
            "DLC02/Landscape/Trees/TreePineForestAsh01.nif"
        ));
        assert!(!tree("TREE", "Landscape\\Trees\\TundraDriftwood01.nif"));
        assert!(!tree("TREE", "Landscape\\Trees\\ReachTreeStump01.nif"));
        assert!(!tree("TREE", "Landscape\\Plants\\TundraShrub01.nif"));
        assert!(!tree("STAT", "Landscape\\Trees\\ReachBranchPile01.nif"));
        assert!(!is_tree(None, None));
    }
}
