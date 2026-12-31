//! A map from terrain quadrants to values, stored as a grid.
//!
//! The distant ground of a worldspace fills a rectangle of cells almost completely (147,456
//! quadrants for Tamriel), and each refresh of its selection visits every one. A hash map spends
//! most of that time on hashing and cache misses.

use bevy::{math::IVec2, platform::collections::HashMap};

/// A cell and one of its four quadrants.
pub(super) type QuadrantKey = (IVec2, u8);

/// The grid grows by whole blocks of this many cells.
const STEP: i32 = 32;
/// Cells further than this from the centre go to a hash map, so that one stray position cannot
/// make the grid huge. Tamriel's distant ground lies within 128.
const REACH: i32 = 512;
const PER_CELL: usize = 4;

pub(super) struct QuadrantMap<T> {
    min: IVec2,
    size: IVec2,
    slots: Vec<Option<T>>,
    /// How many values each row of cells holds, so that a nearly empty grid is walked quickly.
    rows: Vec<u32>,
    far: HashMap<QuadrantKey, T>,
    len: usize,
}

impl<T> Default for QuadrantMap<T> {
    fn default() -> Self {
        Self {
            min: IVec2::ZERO,
            size: IVec2::ZERO,
            slots: Vec::new(),
            rows: Vec::new(),
            far: HashMap::default(),
            len: 0,
        }
    }
}

impl<T> QuadrantMap<T> {
    pub(super) fn len(&self) -> usize {
        self.len
    }

    /// Removes every value and keeps the grid's memory.
    pub(super) fn clear(&mut self) {
        if self.len > 0 {
            self.slots.fill_with(|| None);
            self.rows.fill(0);
            self.far.clear();
            self.len = 0;
        }
    }

    /// The place of a key in the grid, when the grid reaches it.
    fn slot(&self, (cell, quadrant): QuadrantKey) -> Option<usize> {
        // A cell below the corner wraps to a large number, so one comparison covers both sides.
        let x = cell.x.wrapping_sub(self.min.x).cast_unsigned();
        let y = cell.y.wrapping_sub(self.min.y).cast_unsigned();
        let (width, height) = (self.size.x.cast_unsigned(), self.size.y.cast_unsigned());
        (x < width && y < height && usize::from(quadrant) < PER_CELL)
            .then(|| (y as usize * width as usize + x as usize) * PER_CELL + usize::from(quadrant))
    }

    fn row_len(&self) -> usize {
        self.size.x.unsigned_abs() as usize * PER_CELL
    }

    fn row(&self, slot: usize) -> usize {
        slot / self.row_len()
    }

    pub(super) fn get(&self, key: &QuadrantKey) -> Option<&T> {
        match self.slot(*key) {
            Some(slot) => self.slots[slot].as_ref(),
            None if self.far.is_empty() => None,
            None => self.far.get(key),
        }
    }

    pub(super) fn get_mut(&mut self, key: &QuadrantKey) -> Option<&mut T> {
        match self.slot(*key) {
            Some(slot) => self.slots[slot].as_mut(),
            None => self.far.get_mut(key),
        }
    }

    pub(super) fn insert(&mut self, key: QuadrantKey, value: T) -> Option<T> {
        let near = |side: i32| (-REACH..REACH).contains(&side);
        let before = if near(key.0.x) && near(key.0.y) && usize::from(key.1) < PER_CELL {
            let slot = match self.slot(key) {
                Some(slot) => slot,
                None => self.grow(key),
            };
            let before = self.slots[slot].replace(value);
            let row = self.row(slot);
            self.rows[row] += u32::from(before.is_none());
            before
        } else {
            self.far.insert(key, value)
        };
        self.len += usize::from(before.is_none());
        before
    }

    /// Extends the grid to `key`, which lies within [`REACH`], and returns its place.
    fn grow(&mut self, key: QuadrantKey) -> usize {
        let block = key.0.div_euclid(IVec2::splat(STEP)) * STEP;
        let (mut min, mut max) = (block, block + STEP);
        if !self.slots.is_empty() {
            min = min.min(self.min);
            max = max.max(self.min + self.size);
        }
        let mut wider = Self {
            min,
            size: max - min,
            ..Self::default()
        };
        let cells = wider.size.as_usizevec2();
        wider
            .slots
            .resize_with(cells.x * cells.y * PER_CELL, || None);
        wider.rows.resize(cells.y, 0);
        let row = self.row_len();
        for (index, value) in std::mem::take(&mut self.slots).into_iter().enumerate() {
            if value.is_some() {
                let y = self.min.y + i32::try_from(index / row).unwrap_or(0);
                let rest = index % row;
                let x = self.min.x + i32::try_from(rest / PER_CELL).unwrap_or(0);
                let quadrant = (rest % PER_CELL) as u8;
                if let Some(slot) = wider.slot((IVec2::new(x, y), quadrant)) {
                    let row = wider.row(slot);
                    wider.rows[row] += 1;
                    wider.slots[slot] = value;
                }
            }
        }
        (self.min, self.size) = (wider.min, wider.size);
        (self.slots, self.rows) = (wider.slots, wider.rows);
        self.slot(key).unwrap_or(0)
    }

    pub(super) fn remove(&mut self, key: &QuadrantKey) -> Option<T> {
        let removed = match self.slot(*key) {
            Some(slot) => {
                let removed = self.slots[slot].take();
                let row = self.row(slot);
                self.rows[row] -= u32::from(removed.is_some());
                removed
            }
            None => self.far.remove(key),
        };
        self.len -= usize::from(removed.is_some());
        removed
    }

    /// Visits the values row by row and drops those for which `keep` returns false.
    pub(super) fn retain(&mut self, mut keep: impl FnMut(&QuadrantKey, &mut T) -> bool) {
        let row_len = self.row_len();
        for (index, (y, count)) in (self.min.y..).zip(&mut self.rows).enumerate() {
            if *count == 0 {
                continue;
            }
            let row = &mut self.slots[index * row_len..(index + 1) * row_len];
            for (x, cell) in (self.min.x..).zip(row.as_chunks_mut::<PER_CELL>().0) {
                for (quadrant, slot) in (0u8..).zip(cell) {
                    if let Some(value) = slot
                        && !keep(&(IVec2::new(x, y), quadrant), value)
                    {
                        *slot = None;
                        *count -= 1;
                        self.len -= 1;
                    }
                }
            }
        }
        let before = self.far.len();
        self.far.retain(&mut keep);
        self.len -= before - self.far.len();
    }

    /// Visits every value, row by row. The values of one cell follow each other.
    pub(super) fn for_each(&self, mut visit: impl FnMut(QuadrantKey, &T)) {
        let row_len = self.row_len();
        for (index, (y, count)) in (self.min.y..).zip(&self.rows).enumerate() {
            if *count == 0 {
                continue;
            }
            let row = &self.slots[index * row_len..(index + 1) * row_len];
            for (x, cell) in (self.min.x..).zip(row.as_chunks::<PER_CELL>().0) {
                for (quadrant, slot) in (0u8..).zip(cell) {
                    if let Some(value) = slot {
                        visit((IVec2::new(x, y), quadrant), value);
                    }
                }
            }
        }
        for (key, value) in &self.far {
            visit(*key, value);
        }
    }
}

#[cfg(test)]
impl<T, const N: usize> From<[(QuadrantKey, T); N]> for QuadrantMap<T> {
    fn from(values: [(QuadrantKey, T); N]) -> Self {
        let mut map = Self::default();
        for (key, value) in values {
            map.insert(key, value);
        }
        map
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// The same operations on a plain map give the same contents, with keys on both sides of the
    /// grid's edge and of its reach.
    #[test]
    fn it_holds_what_a_plain_map_holds() {
        let mut map = QuadrantMap::default();
        let mut plain = BTreeMap::new();
        let order = |(cell, quadrant): QuadrantKey| (cell.x, cell.y, quadrant);
        let mut state = 7u32;
        let mut random = |below: u32| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) % below
        };
        for step in 0..20_000u32 {
            let side = if random(50) == 0 { 3_000 } else { 90 };
            let mut coordinate = || random(side).cast_signed() - (side / 2).cast_signed();
            let cell = IVec2::new(coordinate(), coordinate());
            let key = (cell, random(4) as u8);
            match random(5) {
                0 => assert_eq!(map.remove(&key), plain.remove(&order(key))),
                1 => assert_eq!(map.get(&key), plain.get(&order(key))),
                _ => assert_eq!(map.insert(key, step), plain.insert(order(key), step)),
            }
            assert_eq!(map.len(), plain.len());
        }
        let contents = |map: &QuadrantMap<u32>| -> BTreeMap<_, _> {
            let mut contents = BTreeMap::new();
            map.for_each(|key, value| {
                contents.insert(order(key), *value);
            });
            contents
        };
        assert!(!map.far.is_empty());
        assert_eq!(contents(&map), plain);
        map.retain(|_, value| *value % 3 == 0);
        plain.retain(|_, value| *value % 3 == 0);
        assert_eq!(contents(&map), plain);
        assert_eq!(map.len(), plain.len());
        map.clear();
        assert_eq!((map.len(), contents(&map).len()), (0, 0));
        // The extreme cells of the number range are stored, not computed with.
        for cell in [IVec2::MIN, IVec2::MAX] {
            assert_eq!(map.insert((cell, 3), 1), None);
            assert_eq!(map.get(&(cell, 3)), Some(&1));
        }
    }
}
