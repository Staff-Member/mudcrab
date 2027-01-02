//! Lists of the interface. They have a fixed number of rows, and the chosen line always stands in
//! the same one. The others move past it.

use crate::Layer;

/// The rows of a list, which the movies call `Entry0`, `Entry1` and so on.
#[derive(Debug, Clone, Copy)]
pub struct Rows {
    /// The list in the movie.
    pub list: &'static str,
    pub count: usize,
    /// The row of the chosen line.
    pub chosen: usize,
}

impl Rows {
    pub fn path(&self, row: usize) -> String {
        format!("{}.Entry{row}", self.list)
    }

    /// The line in a row while `marked` is chosen out of `lines`.
    pub fn line(&self, row: usize, marked: usize, lines: usize) -> Option<usize> {
        let line = (marked + row).checked_sub(self.chosen)?;
        (line < lines).then_some(line)
    }

    /// Whether there are more lines above and below than the rows show.
    pub fn hides(&self, marked: usize, lines: usize) -> [bool; 2] {
        let below = self.count - self.chosen;
        [marked > self.chosen, marked + below < lines]
    }

    /// Shows the lines. Rows without one are not seen.
    pub fn fill(&self, layer: &mut Layer, marked: usize, lines: &[String]) {
        for row in 0..self.count {
            let line = self.line(row, marked, lines.len());
            let path = self.path(row);
            layer.set_visible(&path, line.is_some());
            if let Some(words) = line.and_then(|line| lines.get(line)) {
                layer.say(&format!("{path}.textField"), words);
            }
        }
        // A line that takes more than one row of text pushes away those above and below.
        let drops = (0..self.count).map(|row| {
            let is_shown = self.line(row, marked, lines.len()).is_some();
            let text = format!("{}.textField", self.path(row));
            let entry = layer.player().find(&self.path(row));
            let text = layer.player().find(&text).filter(|_| is_shown);
            let drop = text.and_then(|text| text.text_drop(layer.player().library()));
            // silent-ok: a row without text needs no more room.
            drop.zip(entry)
                .map_or(0.0, |(drop, entry)| drop * entry.matrix.0[3])
        });
        let drops = drops.collect::<Vec<_>>();
        for (row, by) in self.pushed(&drops).into_iter().enumerate() {
            layer.move_down(&self.path(row), by);
        }
    }

    /// How far each row moves down when some need more room. The chosen one keeps its place.
    fn pushed(&self, drops: &[f32]) -> Vec<f32> {
        let sum = |rows: &[f32]| rows.iter().sum::<f32>();
        let rows = 0..drops.len();
        rows.map(|row| {
            if row < self.chosen {
                -sum(&drops[row..self.chosen])
            } else {
                sum(&drops[self.chosen..row])
            }
        })
        .collect()
    }

    /// The row at a place on the stage. Each reaches down to the next one.
    pub fn at(&self, layer: &Layer, [x, y]: [f32; 2]) -> Option<usize> {
        let player = layer.player();
        let places = (0..self.count).map(|row| player.place(&self.path(row)));
        let places = places.collect::<Option<Vec<_>>>()?;
        let row = places.iter().rposition(|place| place[1] <= y)?;
        let end = match places.get(row + 1) {
            Some(next) => next[1],
            // The last one is as high as the first.
            None => places[row][1] + places.get(1)?[1] - places.first()?[1],
        };
        let is_seen = player.find(&self.path(row))?.is_visible;
        (is_seen && x >= places[row][0] && y < end).then_some(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: Rows = Rows {
        list: "List",
        count: 8,
        chosen: 4,
    };

    #[test]
    fn the_chosen_line_stays_in_its_row() {
        let rows = |marked, lines| -> Vec<Option<usize>> {
            (0..8).map(|row| ROWS.line(row, marked, lines)).collect()
        };
        let none = None;
        assert_eq!(
            rows(0, 3),
            [none, none, none, none, Some(0), Some(1), Some(2), none]
        );
        assert_eq!(
            rows(11, 12),
            [
                Some(7),
                Some(8),
                Some(9),
                Some(10),
                Some(11),
                none,
                none,
                none
            ]
        );
    }

    #[test]
    fn a_tall_line_pushes_the_others_away() {
        let mut drops = [0.0; 8];
        drops[3] = 10.0;
        drops[5] = 20.0;
        assert_eq!(
            ROWS.pushed(&drops),
            [-10.0, -10.0, -10.0, -10.0, 0.0, 0.0, 20.0, 20.0]
        );
    }

    #[test]
    fn the_arrows_show_what_the_rows_hide() {
        assert_eq!(ROWS.hides(0, 4), [false, false]);
        assert_eq!(ROWS.hides(0, 5), [false, true]);
        assert_eq!(ROWS.hides(5, 9), [true, false]);
    }
}
