//! What the land is made of at a place, by the texture that covers it most.

use crate::world::components::CELL_SIZE;
use color_eyre::eyre::Result;
use shared::TerrainLayer;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};
use world_data::tables::WorldTables;

/// The points along one side of a quarter of a square.
const SIDE: usize = 17;
/// Squares that are kept. Nobody hears steps from farther than the squares around.
const KEPT: usize = 32;

type Square = (u32, i32, i32);
/// The material at every point of the four quarters.
type Points = Box<[[u32; SIDE * SIDE]; 4]>;

struct Open {
    tables: Arc<WorldTables>,
    read: HashMap<Square, Option<Points>>,
}

/// The materials of the land. A square is read when somebody first steps on it.
#[derive(Default)]
pub(super) struct Land {
    /// The record of each square.
    squares: HashMap<Square, u32>,
    /// The material of each texture.
    textures: HashMap<u32, u32>,
    open: Option<Mutex<Open>>,
}

impl Land {
    pub fn open(tables: Arc<WorldTables>) -> Result<Self> {
        let mut land = Self::default();
        let cells: HashMap<u32, Square> = tables
            .table("cells")?
            .read("id, worldspace_id, grid_x, grid_y", |row| {
                let (world, x, y): (Option<u32>, Option<i32>, Option<i32>) =
                    (row.get(1)?, row.get(2)?, row.get(3)?);
                let square = world.zip(x).zip(y).map(|((world, x), y)| (world, x, y));
                Ok(square.map(|square| Ok((row.get(0)?, square))))
            })?
            .into_iter()
            .flatten()
            .collect::<world_data::tables::Result<_>>()?;
        for (record, cell) in tables
            .table("inhouse_terrain_layers")?
            .read("form_id, cell_id", |row| {
                Ok((row.get(0)?, row.get::<u32>(1)?))
            })?
        {
            if let Some(&square) = cells.get(&cell) {
                land.squares.insert(square, record);
            }
        }
        for (texture, material) in tables
            .table("landscape_textures")?
            .read("id, material_type", |row| {
                Ok((row.get(0)?, row.get::<Option<u32>>(1)?))
            })?
        {
            if let Some(material) = material {
                land.textures.insert(texture, material);
            }
        }
        land.open = Some(Mutex::new(Open {
            tables,
            read: HashMap::new(),
        }));
        Ok(land)
    }

    /// The material (`MATT`) at a place of a world, in the game's units.
    pub fn material(&self, world: u32, at: [f32; 3]) -> Option<u32> {
        let (square, quarter, point) = point(world, at);
        let record = *self.squares.get(&square)?;
        // A square is put in whole, so the list is good even after a panic elsewhere.
        let mut open = self.open.as_ref()?.lock();
        let open = open.as_mut().unwrap_or_else(PoisonError::get_mut);
        if open.read.len() >= KEPT && !open.read.contains_key(&square) {
            open.read.clear();
        }
        let Open { tables, read } = &mut **open;
        let points = read.entry(square).or_insert_with(|| {
            self.read(tables, record).unwrap_or_else(|error| {
                bevy::log::warn!("the land {record:08X} has no steps of its own: {error:#}");
                None
            })
        });
        let material = points.as_ref()?[quarter][point];
        (material != 0).then_some(material)
    }

    fn read(&self, tables: &WorldTables, record: u32) -> Result<Option<Points>> {
        let layers = tables.table("inhouse_terrain_layers")?;
        let Some(row) = layers.first("form_id", record)? else {
            return Ok(None);
        };
        // The data of a column can start anywhere in the file.
        let mut layers = rkyv::util::AlignedVec::<16>::new();
        layers.extend_from_slice(row.get("layer_data")?);
        let layers = rkyv::from_bytes::<Vec<TerrainLayer>, rkyv::rancor::Error>(&layers)?;
        Ok(Some(self.points(layers)))
    }

    /// Each layer covers the ones below it by its opacity.
    fn points(&self, mut layers: Vec<TerrainLayer>) -> Points {
        layers.sort_by_key(|layer| (!layer.is_base, layer.layer));
        let mut most = Box::new([[(0_u32, 0.0_f32); SIDE * SIDE]; 4]);
        let mut left = Box::new([[1.0_f32; SIDE * SIDE]; 4]);
        for layer in layers.iter().rev() {
            let quarter = usize::from(layer.quadrant);
            let (Some(most), Some(left)) = (most.get_mut(quarter), left.get_mut(quarter)) else {
                continue;
            };
            // Zero stands for a texture without a material.
            let material = match self.textures.get(&layer.texture_form_id) {
                Some(material) => *material,
                None => 0,
            };
            let mut cover = |at: usize, opacity: f32| {
                let (Some(most), Some(left)) = (most.get_mut(at), left.get_mut(at)) else {
                    return;
                };
                let seen = *left * opacity;
                *left -= seen;
                if seen > most.1 {
                    *most = (material, seen);
                }
            };
            if layer.is_base {
                // It lies everywhere, and the files give it no numbers.
                (0..SIDE * SIDE).for_each(|at| cover(at, 1.0));
            } else {
                for weight in &layer.weights {
                    cover(usize::from(weight.vertex), weight.opacity);
                }
            }
        }
        Box::new(most.map(|quarter| quarter.map(|(material, _)| material)))
    }
}

/// The square, its quarter and the nearest point there. Quarters and points go east, then north.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a world is a few hundred squares wide, and a quarter has 17 points a side"
)]
fn point(world: u32, at: [f32; 3]) -> (Square, usize, usize) {
    let half = CELL_SIZE / 2.0;
    let [x, y] = [at[0], at[1]].map(|at| {
        let square = (at / CELL_SIZE).floor();
        let inside = at - square * CELL_SIZE;
        let far = inside >= half;
        let inside = if far { inside - half } else { inside };
        let point = (inside / half * (SIDE - 1) as f32).round() as usize;
        (square as i32, usize::from(far), point.min(SIDE - 1))
    });
    ((world, x.0, y.0), x.1 + 2 * y.1, x.2 + SIDE * y.2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::TerrainWeight;

    #[test]
    fn a_place_has_its_quarter_and_point() {
        assert_eq!(point(60, [0.0, 0.0, 0.0]), ((60, 0, 0), 0, 0));
        assert_eq!(point(60, [2048.0, 0.0, 0.0]), ((60, 0, 0), 1, 0));
        assert_eq!(point(60, [128.0, 2048.0, 0.0]), ((60, 0, 0), 2, 1));
        assert_eq!(
            point(60, [-1.0, -1.0, 0.0]),
            ((60, -1, -1), 3, SIDE * SIDE - 1)
        );
    }

    #[test]
    fn the_layer_that_is_seen_most_tells_the_material() {
        let layer = |texture, layer, is_base, weights: &[(u16, f32)]| TerrainLayer {
            texture_form_id: texture,
            quadrant: 1,
            layer,
            is_base,
            weights: weights
                .iter()
                .map(|&(vertex, opacity)| TerrainWeight { vertex, opacity })
                .collect(),
        };
        let land = Land {
            textures: HashMap::from([(1, 11), (2, 12), (3, 13)]),
            ..Land::default()
        };
        let points = land.points(vec![
            layer(3, 2, false, &[(1, 0.4), (2, 0.4)]),
            layer(1, 0, true, &[]),
            layer(2, 1, false, &[(1, 0.3), (2, 0.9)]),
        ]);
        // At point 1 they show 0.42 of the base, 0.18 and 0.4; at point 2 0.06, 0.54 and 0.4.
        assert_eq!(points[1][..3], [11, 11, 12]);
        assert_eq!(points[0][0], 0);
    }
}
