//! A few wide clumps of grass on the distant land.
//!
//! Skyrim's hills turn bare where its grass ends. Beyond the grass on real ground
//! ([`EngineConfig::grass_reach`]) this places the tufts that the steep fade keeps
//! ([`GrassFade::steep`]): the same tufts at the same places, so nothing moves when real ground with
//! its own grass takes over. Blocks of cells share one batch per kind of grass, for few draws.

use super::{
    GrassBatch, GrassFade, GrassInstance, GrassMetrics, GrassTerrain, drawn_slots, generation,
    grass_task_pool,
};
use crate::{
    config::EngineConfig,
    streaming::{ActiveSpace, RenderOrigin},
    world::{
        components::{CELL_SIZE, ExteriorCellGrid, StreamingCamera},
        environment::EnvironmentCatalog,
        grass_cache::GrassCache,
    },
};
use bevy::{
    ecs::system::SystemParam,
    prelude::*,
    tasks::{Task, block_on, poll_once},
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

/// Cells per side of a block.
const SIDE: i32 = 4;
/// Blocks made at the same time. The pool also makes the grass nearby.
const BLOCKS_AT_ONCE: usize = 2;

/// Marks a batch of clumps.
#[derive(Component, Clone, Copy)]
pub struct GrassClumps {
    /// Cells per side of the batch.
    pub side: f32,
    /// No tuft is drawn nearer than this.
    pub nearest: f32,
}

enum Block {
    Growing(Task<Vec<GrassBatch>>),
    Placed(Entity),
}

#[derive(Resource, Default)]
pub(super) struct FarClumps {
    worldspace: Option<u32>,
    /// Where the grass nearby ends, and the fade. Blocks made for other values have gaps.
    made_for: Option<(i32, (f32, f32))>,
    blocks: HashMap<IVec2, Block>,
}

/// Distance in cells from `center` to the nearest and to the farthest cell of a block.
pub(super) fn reach(block: IVec2, center: IVec2) -> (i32, i32) {
    let low = block * SIDE - center;
    let high = low + IVec2::splat(SIDE - 1);
    let nearest = low.max(-high).max(IVec2::ZERO).max_element();
    (nearest, low.abs().max(high.abs()).max_element())
}

/// The tufts of a block that stand at `nearest` or further out, as one batch per kind of grass.
pub(super) fn grow(
    cache: &GrassCache,
    worldspace: u32,
    block: IVec2,
    config: &EngineConfig,
    nearest: f32,
) -> Vec<GrassBatch> {
    let share = GrassFade::of(config).share(nearest);
    let mut kinds: BTreeMap<u32, (GrassBatch, Vec<(f32, GrassInstance)>)> = BTreeMap::new();
    for x in 0..SIDE {
        for y in 0..SIDE {
            let grid = block * SIDE + IVec2::new(x, y);
            let Some(id) = cache.cell_at(worldspace, grid.x, grid.y) else {
                continue;
            };
            let Some(cell) = cache.cell(id) else {
                continue;
            };
            let terrain = GrassTerrain::from_cache(cell);
            for batch in generation::generate_on_terrain(cache, id, config, &terrain).batches {
                let limit = drawn_slots(share, batch.slot_count).ceil() as u32;
                let (_, tufts) = kinds
                    .entry(batch.grass_id)
                    .or_insert_with(|| (batch.clone(), Vec::new()));
                for tuft in batch.instances.iter() {
                    if tuft.candidate_slot() >= limit {
                        break;
                    }
                    let height = batch.height_min
                        + f32::from(tuft.position[2]) * batch.height_span / f32::from(u16::MAX);
                    let mut tuft = *tuft;
                    for (axis, cell) in [x, y].into_iter().enumerate() {
                        let cells = f32::from(tuft.position[axis]) / f32::from(u16::MAX);
                        tuft.position[axis] = packed((cells + cell as f32) / SIDE as f32);
                    }
                    tufts.push((height, tuft));
                }
            }
        }
    }
    kinds
        .into_values()
        .filter(|(_, tufts)| !tufts.is_empty())
        .map(|(mut batch, tufts)| {
            let heights = || tufts.iter().map(|(height, _)| *height);
            batch.height_min = heights().fold(f32::INFINITY, f32::min);
            let highest = heights().fold(f32::NEG_INFINITY, f32::max);
            batch.height_span = (highest - batch.height_min).max(1.0);
            batch.grid = (block * SIDE).to_array();
            let mut instances: Vec<_> = tufts
                .iter()
                .map(|(height, tuft)| {
                    let mut tuft = *tuft;
                    tuft.position[2] = packed((height - batch.height_min) / batch.height_span);
                    tuft
                })
                .collect();
            instances.sort_by_key(GrassInstance::candidate_slot);
            batch.instances = Arc::new(instances);
            batch
        })
        .collect()
}

/// A share from 0 to 1 as the instances hold it.
fn packed(share: f32) -> u16 {
    (share * f32::from(u16::MAX)).round() as u16
}

/// Where the distant grass belongs.
#[derive(SystemParam)]
pub(super) struct FarGrassPlace<'w, 's> {
    environment: Option<Res<'w, EnvironmentCatalog>>,
    space: Option<Res<'w, ActiveSpace>>,
    origin: Res<'w, RenderOrigin>,
    camera: Query<'w, 's, &'static Transform, With<StreamingCamera>>,
}

impl FarGrassPlace<'_, '_> {
    /// The worldspace whose distant land has grass, the cell of the camera, and the cell of the
    /// render origin. `None` without a camera.
    pub(super) fn find(&self, config: &EngineConfig) -> Option<(Option<u32>, IVec2, IVec2)> {
        // silent-ok: without a camera nothing is drawn.
        let camera = self.camera.single().ok()?;
        let worldspace = match self.space.as_deref() {
            Some(space) if space.interior.is_some() => None,
            Some(space) => Some(space.exterior_worldspace(config.worldspace_id())),
            None => Some(config.worldspace_id()),
        };
        let worldspace = worldspace.filter(|&world| {
            !self
                .environment
                .as_deref()
                .is_some_and(|catalog| catalog.worldspace_no_grass(world))
        });
        let center = self.origin.0
            + IVec2::new(
                (camera.translation.x / CELL_SIZE).floor() as i32,
                (-camera.translation.z / CELL_SIZE).floor() as i32,
            );
        Some((worldspace, center, self.origin.0))
    }
}

pub(super) fn stream_clumps(
    mut commands: Commands,
    config: Res<EngineConfig>,
    cache: Res<GrassCache>,
    place: FarGrassPlace,
    mut far: ResMut<FarClumps>,
    mut metrics: ResMut<GrassMetrics>,
) {
    let Some((worldspace, center, origin)) = place.find(&config) else {
        return;
    };
    let radius = config.grass_clump_reach();
    let worldspace = worldspace.filter(|_| radius.is_some());
    let made_for = Some((config.grass_reach(), config.grass_reach_fade()));
    if far.worldspace != worldspace || far.made_for != made_for {
        debug!(?worldspace, ?radius, "grass clumps start over");
        for (_, block) in far.blocks.drain() {
            if let Block::Placed(root) = block {
                commands.entity(root).try_despawn();
            }
        }
        far.worldspace = worldspace;
        far.made_for = made_for;
    }
    let (Some(worldspace), Some(radius)) = (worldspace, radius) else {
        return;
    };
    // Real ground has its grass out to here in every direction.
    let inner = config.grass_reach();
    let wanted = |block: IVec2, slack: i32| {
        let (nearest, farthest) = reach(block, center);
        nearest <= radius + slack && farthest >= inner - slack
    };
    far.blocks.retain(|&block, state| {
        let keep = wanted(block, 1);
        if !keep && let Block::Placed(root) = state {
            commands.entity(*root).try_despawn();
        }
        keep
    });
    let clumps = GrassClumps {
        side: SIDE as f32,
        nearest: inner as f32 * CELL_SIZE,
    };
    let mut growing = 0;
    for (&block, state) in &mut far.blocks {
        let Block::Growing(task) = state else {
            continue;
        };
        let Some(batches) = block_on(poll_once(task)) else {
            growing += 1;
            continue;
        };
        let tufts: usize = batches.iter().map(|batch| batch.instances.len()).sum();
        debug!(%block, kinds = batches.len(), tufts, "grass clumps placed");
        let grid = block * SIDE;
        let from_origin = (grid - origin).as_vec2() * CELL_SIZE;
        let root = commands
            .spawn((
                Name::new(format!("Grass clumps {},{}", grid.x, grid.y)),
                ExteriorCellGrid(grid),
                Transform::from_xyz(from_origin.x, 0.0, -from_origin.y),
                Visibility::default(),
            ))
            .with_children(|parent| {
                for batch in batches {
                    parent.spawn((batch, clumps, Transform::default(), Visibility::default()));
                }
            })
            .id();
        *state = Block::Placed(root);
    }
    let low = (center - radius).div_euclid(IVec2::splat(SIDE));
    let high = (center + radius).div_euclid(IVec2::splat(SIDE));
    let mut missing: Vec<IVec2> = (low.x..=high.x)
        .flat_map(|x| (low.y..=high.y).map(move |y| IVec2::new(x, y)))
        .filter(|block| wanted(*block, 0) && !far.blocks.contains_key(block))
        .collect();
    // A picture waits for these blocks as it does for the grass nearby.
    metrics.ready &= growing == 0 && missing.is_empty();
    missing.sort_by_key(|&block| (reach(block, center).0, block.x, block.y));
    for block in missing
        .into_iter()
        .take(BLOCKS_AT_ONCE.saturating_sub(growing))
    {
        let (cache, config) = (cache.clone(), config.clone());
        let task = grass_task_pool()
            .spawn(async move { grow(&cache, worldspace, block, &config, clumps.nearest) });
        far.blocks.insert(block, Block::Growing(task));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_knows_how_near_and_how_far_its_cells_are() {
        assert_eq!(reach(IVec2::ZERO, IVec2::new(1, 2)), (0, 2));
        assert_eq!(reach(IVec2::new(2, 0), IVec2::ZERO), (8, 11));
        assert_eq!(reach(IVec2::new(-2, -1), IVec2::ZERO), (5, 8));
    }

    #[test]
    fn the_places_of_a_cell_keep_their_order_within_a_block() {
        assert_eq!(packed(0.0), 0);
        assert_eq!(packed(1.0), u16::MAX);
        assert!(packed((1.0 + 0.0) / 4.0) < packed((1.0 + 0.5) / 4.0));
    }
}
