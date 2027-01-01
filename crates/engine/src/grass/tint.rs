//! The colour of the grass on the distant land.
//!
//! Beyond the real ground stand only a few tufts, and further out none, so the land between them
//! would show bare. This spreads the mean colour of the tufts that belong there over the distant
//! land (`grass_tint` in `terrain_lod_noise.wgsl`).

use super::{GrassMetrics, GrassTerrain, clumps::FarGrassPlace, generation, grass_task_pool};
use crate::{
    config::EngineConfig,
    grass_render::GrassColours,
    world::{components::CELL_SIZE, grass_cache::GrassCache},
};
use bevy::{
    asset::RenderAssetUsages,
    ecs::system::SystemParam,
    prelude::*,
    render::storage::ShaderBuffer,
    tasks::{Task, block_on, poll_once},
};
use std::collections::{BTreeMap, HashMap};

/// Cells per side of a block.
const SIDE: i32 = 4;
/// Points of the colour map per side of a cell.
const PER_CELL: i32 = 8;
const PER_BLOCK: i32 = SIDE * PER_CELL;
/// Cells to the end of the colour. The map repeats every 64 cells, and the blocks around the player
/// must span less than that.
const FARTHEST: i32 = 27;
/// Blocks made at the same time.
const BLOCKS_AT_ONCE: usize = 2;
/// Square units of ground that one tuft of scale one hides from a low eye.
const TUFT_AREA: f32 = 5000.0;

/// Points per side of the map with the colour of the grass. It repeats beyond its edge.
pub const GRASS_TINT_SIDE: i32 = 512;
/// Bytes before the points: `GrassTint::place` in `terrain_lod_noise.wgsl`.
const GRASS_TINT_HEAD: usize = 16;

/// The buffer with the colour of the grass on the distant land (`GrassTint` in
/// `terrain_lod_noise.wgsl`), shared by every LOD land material and written as a whole.
#[derive(Resource, Clone)]
pub struct GrassTintBuffer {
    pub handle: Handle<ShaderBuffer>,
    /// Without the colour the buffer has no room for the map.
    has_map: bool,
}

/// Writes [`GrassTintBuffer`].
#[derive(SystemParam)]
pub struct GrassTintUpload<'w> {
    tint: Option<Res<'w, GrassTintBuffer>>,
    buffers: Option<ResMut<'w, Assets<ShaderBuffer>>>,
}

impl GrassTintUpload<'_> {
    pub fn ready(&self) -> bool {
        self.buffers.is_some() && self.tint.as_deref().is_some_and(|tint| tint.has_map)
    }

    /// `offset` is the point of the map at the render origin, and the colour ends at `reach` units.
    pub fn write(&mut self, offset: IVec2, points_per_unit: f32, reach: f32, texels: &[u32]) {
        let (Some(tint), Some(buffers)) = (&self.tint, self.buffers.as_deref_mut()) else {
            return;
        };
        let Some(mut buffer) = buffers.get_mut(&tint.handle) else {
            return;
        };
        let place = [offset.x as f32, offset.y as f32, points_per_unit, reach];
        let mut data = Vec::with_capacity(GRASS_TINT_HEAD + size_of_val(texels));
        data.extend_from_slice(bytemuck::cast_slice(&place));
        data.extend_from_slice(bytemuck::cast_slice(texels));
        buffer.data = Some(data);
    }
}

/// The materials need the buffer even without grass.
pub fn create_tint_buffer(
    mut commands: Commands,
    config: Res<EngineConfig>,
    mut buffers: ResMut<Assets<ShaderBuffer>>,
) {
    let has_map = config.colours_distant_land();
    let points = if has_map {
        (GRASS_TINT_SIDE * GRASS_TINT_SIDE) as usize
    } else {
        // The graphics card wants room for the head and one point, in steps of 16 bytes.
        4
    };
    let empty = vec![0; GRASS_TINT_HEAD + points * size_of::<u32>()];
    commands.insert_resource(GrassTintBuffer {
        handle: buffers.add(ShaderBuffer::new(&empty, RenderAssetUsages::default())),
        has_map,
    });
}

/// What one kind of grass covers in each point of a block.
pub(super) struct Kind {
    model_path: String,
    /// Covered square units, and the same times the brightness of the tufts.
    points: Vec<[f32; 2]>,
}

enum Block {
    Growing(Task<Vec<Kind>>),
    /// Waits for the colours of its kinds.
    Grown(Vec<Kind>),
    Painted,
}

#[derive(Resource, Default)]
pub(crate) struct FarTint {
    worldspace: Option<u32>,
    blocks: HashMap<IVec2, Block>,
    /// Mean colour of each kind; `None` for one whose model cannot be read.
    colours: HashMap<String, Option<Vec3>>,
    texels: Vec<u32>,
}

impl FarTint {
    /// The models whose colour is still to be read.
    pub(crate) fn models_wanted(&self) -> impl Iterator<Item = &str> {
        self.blocks
            .values()
            .filter_map(|block| match block {
                Block::Grown(kinds) => Some(kinds),
                Block::Growing(_) | Block::Painted => None,
            })
            .flatten()
            .map(|kind| kind.model_path.as_str())
            .filter(|path| !self.colours.contains_key(*path))
    }

    fn fill(&mut self, block: IVec2, colour_at: impl Fn(usize) -> u32) {
        let low = block * PER_BLOCK;
        for y in 0..PER_BLOCK {
            for x in 0..PER_BLOCK {
                let at = (low + IVec2::new(x, y)).rem_euclid(IVec2::splat(GRASS_TINT_SIDE));
                self.texels[(at.y * GRASS_TINT_SIDE + at.x) as usize] =
                    colour_at((y * PER_BLOCK + x) as usize);
            }
        }
    }
}

/// What the grass of a block covers.
pub(super) fn cover(
    cache: &GrassCache,
    worldspace: u32,
    block: IVec2,
    config: &EngineConfig,
) -> Vec<Kind> {
    let mut kinds: BTreeMap<u32, Kind> = BTreeMap::new();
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
                let kind = kinds.entry(batch.grass_id).or_insert_with(|| Kind {
                    model_path: batch.model_path.clone(),
                    points: vec![[0.0; 2]; (PER_BLOCK * PER_BLOCK) as usize],
                });
                for tuft in batch.instances.iter() {
                    let [column, row] =
                        [(tuft.position[0], x), (tuft.position[1], y)].map(|(position, cell)| {
                            let point = i32::from(position) * PER_CELL / (i32::from(u16::MAX) + 1);
                            cell * PER_CELL + point
                        });
                    let scale = f32::from(tuft.scale) / 127.5;
                    let area = TUFT_AREA * scale * scale;
                    let point = &mut kind.points[(row * PER_BLOCK + column) as usize];
                    point[0] += area;
                    point[1] += area * f32::from(tuft.color) / 255.0;
                }
            }
        }
    }
    kinds.into_values().collect()
}

/// The colour of one point, times how much of the ground it covers, and that share.
fn mixed(parts: impl Iterator<Item = ([f32; 2], Vec3)>) -> Vec4 {
    let (mut area, mut colour) = (0.0, Vec3::ZERO);
    for ([covered, lit], mean) in parts {
        area += covered;
        colour += lit * mean;
    }
    if area <= 0.0 {
        return Vec4::ZERO;
    }
    let point = CELL_SIZE / PER_CELL as f32;
    // Tufts overlap, so twice as many do not cover twice as much.
    let share = 1.0 - (-area / (point * point)).exp();
    (colour / area * share).extend(share)
}

fn packed(colour: Vec4) -> u32 {
    let bytes = (colour.clamp(Vec4::ZERO, Vec4::ONE) * 255.0).round();
    u32::from_le_bytes(bytes.to_array().map(|value| value as u8))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn stream_tint(
    config: Res<EngineConfig>,
    cache: Res<GrassCache>,
    place: FarGrassPlace,
    colours: GrassColours,
    mut upload: GrassTintUpload,
    mut tint: ResMut<FarTint>,
    mut metrics: ResMut<GrassMetrics>,
    mut origin_written: Local<Option<IVec2>>,
) {
    if !config.colours_distant_land() {
        return;
    }
    let radius = FARTHEST;
    // silent-ok: without the renderer's buffer there is no distant land to colour.
    if !upload.ready() {
        return;
    }
    let Some((worldspace, center, origin)) = place.find(&config) else {
        return;
    };
    let tint = &mut *tint;
    let mut changed = false;
    if tint.worldspace != worldspace || tint.texels.is_empty() {
        tint.blocks.clear();
        tint.texels = vec![0; (GRASS_TINT_SIDE * GRASS_TINT_SIDE) as usize];
        tint.worldspace = worldspace;
        changed = true;
    }
    if let Some(worldspace) = worldspace {
        let wanted =
            |block: IVec2, slack: i32| super::clumps::reach(block, center).0 <= radius + slack;
        let gone: Vec<IVec2> = tint
            .blocks
            .keys()
            .copied()
            .filter(|&block| !wanted(block, 1))
            .collect();
        for block in gone {
            if let Some(Block::Painted) = tint.blocks.remove(&block) {
                tint.fill(block, |_| 0);
                changed = true;
            }
        }
        let mut growing = 0;
        for state in tint.blocks.values_mut() {
            if let Block::Growing(task) = state {
                match block_on(poll_once(task)) {
                    Some(kinds) => *state = Block::Grown(kinds),
                    None => growing += 1,
                }
            }
        }
        let wanted_models: Vec<String> = tint.models_wanted().map(str::to_owned).collect();
        for path in wanted_models {
            if let Some(colour) = colours.mean(&path) {
                tint.colours.insert(path, colour);
            }
        }
        let paintable: Vec<IVec2> = tint
            .blocks
            .iter()
            .filter(|(_, state)| {
                matches!(state, Block::Grown(kinds)
                    if kinds.iter().all(|kind| tint.colours.contains_key(&kind.model_path)))
            })
            .map(|(&block, _)| block)
            .collect();
        for block in paintable {
            let Some(Block::Grown(kinds)) = tint.blocks.insert(block, Block::Painted) else {
                continue;
            };
            let kinds: Vec<(Vec3, &Kind)> = kinds
                .iter()
                .filter_map(|kind| {
                    let colour = tint.colours.get(&kind.model_path).copied().flatten()?;
                    Some((colour, kind))
                })
                .collect();
            tint.fill(block, |point| {
                packed(mixed(
                    kinds
                        .iter()
                        .map(|(colour, kind)| (kind.points[point], *colour)),
                ))
            });
            changed = true;
        }
        let low = (center - radius).div_euclid(IVec2::splat(SIDE));
        let high = (center + radius).div_euclid(IVec2::splat(SIDE));
        let mut missing: Vec<IVec2> = (low.x..=high.x)
            .flat_map(|x| (low.y..=high.y).map(move |y| IVec2::new(x, y)))
            .filter(|block| wanted(*block, 0) && !tint.blocks.contains_key(block))
            .collect();
        missing.sort_by_key(|&block| (super::clumps::reach(block, center).0, block.x, block.y));
        // The tufts themselves come first.
        if metrics.ready {
            for &block in missing.iter().take(BLOCKS_AT_ONCE.saturating_sub(growing)) {
                let (cache, config) = (cache.clone(), config.clone());
                let task = grass_task_pool()
                    .spawn(async move { cover(&cache, worldspace, block, &config) });
                tint.blocks.insert(block, Block::Growing(task));
            }
        }
        metrics.ready &= missing.is_empty()
            && tint
                .blocks
                .values()
                .all(|block| matches!(block, Block::Painted));
    }
    if changed || *origin_written != Some(origin) {
        let offset = (origin * PER_CELL).rem_euclid(IVec2::splat(GRASS_TINT_SIDE));
        let reach = radius as f32 * CELL_SIZE;
        upload.write(offset, PER_CELL as f32 / CELL_SIZE, reach, &tint.texels);
        *origin_written = Some(origin);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_blocks_around_the_player_never_share_a_point_of_the_map() {
        // A block stays until it is one cell too far away.
        let span = 2 * (FARTHEST + 1 + SIDE - 1) + 1;
        assert!(span * PER_CELL <= GRASS_TINT_SIDE, "{span}");
    }

    #[test]
    fn a_point_takes_the_colour_of_the_grass_that_covers_most_of_it() {
        let (red, green) = (Vec3::X, Vec3::Y);
        assert_eq!(mixed(std::iter::empty()), Vec4::ZERO);
        let point = (CELL_SIZE / PER_CELL as f32).powi(2);
        let mix = mixed(
            [
                ([point * 3.0, point * 3.0], red),
                ([point, point * 0.5], green),
            ]
            .into_iter(),
        );
        assert!(mix.w > 0.95 && mix.w < 1.0);
        assert!((mix.x / mix.w - 0.75).abs() < 1e-5);
        assert!(
            (mix.y / mix.w - 0.125).abs() < 1e-5,
            "dark tufts colour less"
        );
        let thin = mixed([([point * 0.1, point * 0.1], red)].into_iter());
        assert!((thin.w - 0.095).abs() < 1e-3);
    }

    #[test]
    fn the_buffer_is_never_smaller_than_the_shader_asks_for() {
        for (colour, size) in [(false, 32), (true, 16 + 4 * 512 * 512)] {
            let mut config = EngineConfig {
                grass: true,
                ..default()
            };
            config.far_view.grass_colour = colour;
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, AssetPlugin::default()))
                .init_asset::<ShaderBuffer>()
                .insert_resource(config)
                .add_systems(Startup, create_tint_buffer);
            app.update();
            let tint = app.world().resource::<GrassTintBuffer>();
            assert_eq!(tint.has_map, colour);
            let buffers = app.world().resource::<Assets<ShaderBuffer>>();
            let data = buffers.get(&tint.handle).unwrap().data.as_ref().unwrap();
            assert_eq!(data.len(), size);
        }
    }

    #[test]
    fn a_block_is_written_where_the_shader_looks_for_it() {
        let mut tint = FarTint {
            texels: vec![0; (GRASS_TINT_SIDE * GRASS_TINT_SIDE) as usize],
            ..default()
        };
        tint.fill(IVec2::new(-1, 17), |point| point as u32 + 1);
        // 17 blocks wrap to block one.
        let row = PER_BLOCK * GRASS_TINT_SIDE;
        let first = (row + GRASS_TINT_SIDE - PER_BLOCK) as usize;
        assert_eq!(tint.texels[first], 1);
        assert_eq!(
            tint.texels[first + GRASS_TINT_SIDE as usize],
            PER_BLOCK as u32 + 1
        );
        assert_eq!(packed(Vec4::new(1.0, 0.0, 0.5, 1.0)), 0xff80_00ff);
    }
}
