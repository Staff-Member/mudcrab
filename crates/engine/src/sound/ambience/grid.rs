//! Each outdoor source belongs to one grid whose squares are at least as wide
//! as its audible range. Only the listener's square and its eight neighbours
//! can contain an audible source. Rooms are separate even at identical positions.
use super::{Cell, Placed};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Index {
    rooms: HashMap<u32, Vec<Placed>>,
    worlds: HashMap<u32, Vec<Band>>,
    count: usize,
}

struct Band {
    width: f32,
    buckets: HashMap<(i32, i32), Vec<Source>>,
}

struct Source {
    placed: Placed,
    far: f32,
    order: (i32, i32, usize),
}

fn bucket(at: [f32; 3], width: f32) -> (i32, i32) {
    let axis = |value: f32| (value / width).floor() as i32;
    (axis(at[0]), axis(at[1]))
}

impl Index {
    pub(super) fn len(&self) -> usize {
        self.count
    }

    pub(super) fn insert(&mut self, cell: Cell, far: f32, placed: Placed) {
        if far <= 0.0 || !far.is_finite() {
            return;
        }
        self.count += 1;
        match cell {
            Cell::Building(room) => self.rooms.entry(room).or_default().push(placed),
            Cell::Square(world, x, y) => {
                let mut width = 512.0;
                while width < far {
                    width *= 2.0;
                }
                let bands = self.worlds.entry(world).or_default();
                let at = bands
                    .iter()
                    .position(|band| band.width == width)
                    .unwrap_or_else(|| {
                        bands.push(Band {
                            width,
                            buckets: HashMap::new(),
                        });
                        bands.len() - 1
                    });
                let key = bucket(placed.at, width);
                bands[at].buckets.entry(key).or_default().push(Source {
                    placed,
                    far,
                    order: (x, y, self.count),
                });
            }
        }
    }

    pub(super) fn near(&self, cell: Cell, here: [f32; 3]) -> Vec<&Placed> {
        let world = match cell {
            Cell::Building(room) => return self.rooms.get(&room).into_iter().flatten().collect(),
            Cell::Square(world, ..) => world,
        };
        let mut found = Vec::new();
        for band in self.worlds.get(&world).into_iter().flatten() {
            let (x, y) = bucket(here, band.width);
            for i in x.saturating_sub(1)..=x.saturating_add(1) {
                for j in y.saturating_sub(1)..=y.saturating_add(1) {
                    let Some(bucket) = band.buckets.get(&(i, j)) else {
                        continue;
                    };
                    found.extend(bucket.iter().filter(|source| {
                        (0..3).all(|axis| (source.placed.at[axis] - here[axis]).abs() <= source.far)
                    }));
                }
            }
        }
        // Keep the former cell traversal and record order across different ranges.
        found.sort_unstable_by_key(|source| source.order);
        found.into_iter().map(|source| &source.placed).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::square;
    use super::*;

    fn source(reference: u32, at: [f32; 3]) -> Placed {
        Placed {
            reference,
            sound: reference,
            at,
        }
    }

    #[test]
    fn different_worlds_and_rooms_never_mix() {
        let mut index = Index::default();
        for (id, cell) in [
            (1, Cell::Building(2)),
            (2, Cell::Building(1)),
            (3, square(1, [0.0; 3])),
            (4, square(2, [0.0; 3])),
        ] {
            index.insert(cell, 4096.0, source(id, [0.0; 3]));
        }
        assert_eq!(index.len(), 4);
        assert_eq!(
            index.near(Cell::Building(2), [0.0; 3]),
            vec![&source(1, [0.0; 3])]
        );
        assert_eq!(
            index.near(square(1, [0.0; 3]), [0.0; 3]),
            vec![&source(3, [0.0; 3])]
        );
    }

    #[test]
    fn audible_sources_match_a_full_scan_across_boundaries_and_ranges() {
        let mut index = Index::default();
        let mut all = Vec::new();
        for i in -32..=32 {
            for far in [200.0, 512.0, 513.0, 4096.0, 18000.0] {
                let at = [i as f32 * 512.0, -1.0, 20.0];
                let placed = source(index.len() as u32, at);
                index.insert(square(7, at), far, placed);
                all.push((placed, far));
            }
        }
        for x in [-4096.5, -512.0, -0.1, 0.0, 511.99, 4096.0] {
            let here = [x, 0.0, 0.0];
            let audible = |placed: &Placed, far: f32| {
                let distance = (0..3)
                    .map(|i| (placed.at[i] - here[i]).powi(2))
                    .sum::<f32>()
                    .sqrt();
                distance < far
            };
            let expected: Vec<_> = all
                .iter()
                .filter(|(placed, far)| audible(placed, *far))
                .map(|(placed, _)| placed.reference)
                .collect();
            let near = index.near(square(7, here), here);
            assert!(near.len() < all.len() / 2);
            let actual: Vec<_> = near
                .into_iter()
                .filter(|placed| audible(placed, all[placed.reference as usize].1))
                .map(|placed| placed.reference)
                .collect();
            assert_eq!(actual, expected);
        }
    }
}
