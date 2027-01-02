//! Splits what is to be drawn into small pictures. Each is painted once. After that it is only put
//! somewhere, tinted and laid over the others, so a menu in which nothing changes costs nearly
//! nothing.

use crate::{
    Draw, Field, Library, Matrix, Part, Point,
    library::Found,
    raster::{Canvas, Painter},
    shape::{Layer, Shape},
    text,
    timeline::{Filter, Tint},
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};
use swf::BlendMode;

/// Steps in a pixel at which something is painted anew, so that slow movements stay smooth.
const STEPS: f32 = 4.0;
/// Letters can reach over the edges of their field.
const AROUND: f32 = 4.0;

/// One small picture and how it goes on the screen.
#[derive(Debug, Clone)]
pub struct Piece<'a> {
    /// The same number means the same picture.
    pub key: u64,
    /// Its upper left corner on the screen, in pixels.
    pub at: [i32; 2],
    pub size: [usize; 2],
    pub tint: Tint,
    pub blend: BlendMode,
    /// The number of the cut in [`Pieces::cuts`] that says what of it is seen.
    pub cut: Option<usize>,
    draws: Vec<Draw<'a>>,
    view: Matrix,
}

impl Piece<'_> {
    pub fn paint(&self, library: &Library) -> Canvas {
        let Matrix([a, b, c, d, x, y]) = self.view;
        #[allow(clippy::cast_precision_loss, reason = "a place on a screen")]
        let [left, top] = self.at.map(|at| at as f32);
        let view = Matrix([a, b, c, d, x - left, y - top]);
        Painter::with_view(library, view, self.size).paint(&self.draws)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Pieces<'a> {
    /// From the lowest to the highest.
    pub shown: Vec<Piece<'a>>,
    /// Only their alpha counts.
    pub cuts: Vec<Piece<'a>>,
}

/// Where something is on the screen.
#[derive(Debug, Clone, Copy)]
struct Extent {
    min: Point,
    max: Point,
}

impl Extent {
    const NONE: Self = Self {
        min: [f32::MAX; 2],
        max: [f32::MIN; 2],
    };

    fn add(&mut self, at: Point) {
        for (axis, at) in at.into_iter().enumerate() {
            self.min[axis] = self.min[axis].min(at);
            self.max[axis] = self.max[axis].max(at);
        }
    }

    fn join(&mut self, other: &Self) {
        if other.min[0] <= other.max[0] {
            self.add(other.min);
            self.add(other.max);
        }
    }

    fn grow(&mut self, by: Point) {
        if self.min[0] <= self.max[0] {
            for (axis, by) in by.into_iter().enumerate() {
                self.min[axis] -= by;
                self.max[axis] += by;
            }
        }
    }
}

fn scale(matrix: &Matrix) -> f32 {
    let [a, b, c, d, ..] = matrix.0;
    a.hypot(b).max(c.hypot(d))
}

fn of_shape(shape: &Shape, matrix: &Matrix, extent: &mut Extent) {
    for layer in &shape.layers {
        let (paths, wide) = match layer {
            Layer::Fill { outlines, .. } => (outlines, 0.0),
            Layer::Stroke { paths, width, .. } => (paths, (width * scale(matrix)).max(1.0)),
        };
        let mut own = Extent::NONE;
        for path in paths {
            own.add(matrix.apply(path.from));
            for edge in &path.edges {
                own.add(matrix.apply(edge.to));
                if let Some(bend) = edge.bend {
                    own.add(matrix.apply(bend));
                }
            }
        }
        own.grow([wide; 2]);
        extent.join(&own);
    }
}

/// The corners around a letter, in parts of its height.
const CORNERS: [Point; 4] = [[-0.3, -1.3], [1.3, -1.3], [-0.3, 0.5], [1.3, 0.5]];

fn of_field(
    library: &Library,
    what: &Found,
    field: &Field,
    words: &str,
    matrix: &Matrix,
    extent: &mut Extent,
) {
    for letter in text::lay_out(library, &what.movie, field, words) {
        let (height, [x, y]) = (letter.height.max(letter.width), letter.at);
        let mut own = Extent::NONE;
        for corner in CORNERS {
            own.add(matrix.apply([x + corner[0] * height, y + corner[1] * height]));
        }
        extent.join(&own);
    }
}

fn of_part(library: &Library, what: &Found, matrix: &Matrix, extent: &mut Extent) {
    match what.part() {
        Some(Part::Shape(shape)) => of_shape(shape, matrix, extent),
        Some(Part::Morph(both)) => both
            .iter()
            .for_each(|shape| of_shape(shape, matrix, extent)),
        Some(Part::Lines {
            matrix: inner,
            lines,
        }) => {
            let matrix = matrix.after(inner);
            for letter in text::letters_of(library, &what.movie, lines) {
                let (height, [x, y]) = (letter.height.max(letter.width), letter.at);
                for [right, down] in CORNERS {
                    extent.add(matrix.apply([x + right * height, y + down * height]));
                }
            }
        }
        Some(Part::Button(button)) => {
            for (states, place) in &button.shows {
                let found = place.part.and_then(|id| library.part(&what.movie, id));
                if let (true, Some(found)) = (states[0], found) {
                    let inner = place.matrix.unwrap_or(Matrix::ONE);
                    of_part(library, &found, &matrix.after(&inner), extent);
                }
            }
        }
        _ => {}
    }
}

/// How far filters reach out, in pixels of the stage.
fn reach(filters: &[Filter]) -> Point {
    let mut most = [0.0_f32; 2];
    for filter in filters {
        let (blur, passes, away) = match filter {
            Filter::Blur { size, passes } => (*size, *passes, 0.0),
            Filter::Shadow {
                blur,
                passes,
                distance,
                ..
            } => (*blur, *passes, distance.abs()),
            Filter::Glow { blur, passes, .. } => (*blur, *passes, 0.0),
            Filter::Other => continue,
        };
        for axis in 0..2 {
            most[axis] += blur[axis] * 0.5 * f32::from(passes) + away;
        }
    }
    most
}

fn extent(library: &Library, draws: &[Draw<'_>], view: &Matrix) -> Extent {
    let mut whole = Extent::NONE;
    let mut open: Vec<(Extent, Point)> = Vec::new();
    for draw in draws {
        let top = match open.last_mut() {
            Some((top, _)) => top,
            None => &mut whole,
        };
        match draw {
            Draw::Part { what, matrix, .. } => {
                of_part(library, what, &view.after(matrix), top);
            }
            Draw::Field {
                what,
                field,
                text,
                matrix,
                ..
            } => {
                let words = text.unwrap_or(&field.text);
                of_field(library, what, field, words, &view.after(matrix), top);
            }
            Draw::Group { filters, .. } => {
                let scale = scale(view);
                let by = reach(filters).map(|by| by * scale);
                open.push((Extent::NONE, by));
            }
            Draw::GroupEnds => {
                if let Some((mut done, by)) = open.pop() {
                    done.grow(by);
                    match open.last_mut() {
                        Some((under, _)) => under.join(&done),
                        None => whole.join(&done),
                    }
                }
            }
            Draw::Mask | Draw::MaskEnds | Draw::CutEnds => {}
        }
    }
    whole
}

/// Mixes numbers into a key, close ones as the same.
struct Key(DefaultHasher);

impl Key {
    #[allow(clippy::cast_possible_truncation, reason = "rounded on purpose")]
    fn numbers(&mut self, numbers: &[f32], finer: f32) {
        for number in numbers {
            ((number * finer).round() as i64).hash(&mut self.0);
        }
    }

    fn found(&mut self, what: &Found) {
        (Arc::as_ptr(&what.movie) as usize, what.id).hash(&mut self.0);
    }

    fn matrix(&mut self, matrix: &Matrix, from: Point) {
        let [a, b, c, d, x, y] = matrix.0;
        self.numbers(&[a, b, c, d], 2048.0);
        self.numbers(&[x - from[0], y - from[1]], 16.0);
    }

    fn tint(&mut self, tint: &Tint) {
        self.numbers(&tint.times, 255.0);
        self.numbers(&tint.plus, 255.0);
    }

    fn draw(&mut self, draw: &Draw<'_>, view: &Matrix, from: Point) {
        std::mem::discriminant(draw).hash(&mut self.0);
        match draw {
            Draw::Part {
                what,
                matrix,
                tint,
                turned,
            } => {
                self.found(what);
                self.matrix(&view.after(matrix), from);
                self.tint(tint);
                self.numbers(&[*turned], 64.0);
            }
            Draw::Field {
                what,
                text,
                matrix,
                tint,
                ..
            } => {
                self.found(what);
                text.hash(&mut self.0);
                self.matrix(&view.after(matrix), from);
                self.tint(tint);
            }
            Draw::Group {
                filters,
                blend,
                tint,
            } => {
                format!("{filters:?}").hash(&mut self.0);
                (*blend as u8).hash(&mut self.0);
                self.tint(tint);
            }
            Draw::Mask | Draw::MaskEnds | Draw::CutEnds | Draw::GroupEnds => {}
        }
    }
}

/// How one piece goes over the others.
struct Look {
    tint: Tint,
    blend: BlendMode,
    cut: Option<usize>,
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "places on a screen, held inside of it"
)]
fn piece<'a>(
    library: &Library,
    mut draws: Vec<Draw<'a>>,
    view: &Matrix,
    screen: [usize; 2],
    look: Look,
) -> Option<Piece<'a>> {
    // What moves by less than a step stays the same picture.
    let snap = |matrix: &mut Matrix| {
        let place = view.after(matrix);
        let back = Matrix([view.0[0], view.0[1], view.0[2], view.0[3], 0.0, 0.0]).back();
        let [x, y] = [place.0[4], place.0[5]];
        let moved = [x, y].map(|at| (at * STEPS).round() / STEPS - at);
        if let Some(back) = back {
            let [x, y] = back.apply(moved);
            matrix.0[4] += x;
            matrix.0[5] += y;
        }
    };
    if let [Draw::Part { matrix, .. } | Draw::Field { matrix, .. }] = &mut draws[..] {
        snap(matrix);
    }
    let extent = extent(library, &draws, view);
    let low: [f32; 2] = extent.min.map(|at| (at - AROUND).floor());
    // Nothing is painted that is far outside of the screen.
    let at = [0, 1].map(|axis| {
        let nearest = -(screen[axis] as i32);
        (low[axis].clamp(-1e6, 1e6) as i32).max(nearest)
    });
    let far: [f32; 2] = extent.max.map(|at| (at + AROUND).ceil());
    let far = far.map(|at| at.clamp(-1e6, 1e6) as i32);
    let seen =
        (0..2).all(|axis| at[axis] < far[axis] && far[axis] > 0 && at[axis] < screen[axis] as i32);
    if !seen {
        return None;
    }
    let size = [0, 1].map(|axis| {
        let most = 2 * screen[axis];
        ((far[axis] - at[axis]) as usize).min(most)
    });
    let mut key = Key(DefaultHasher::new());
    size.hash(&mut key.0);
    for draw in &draws {
        key.draw(draw, view, at.map(|at| at as f32));
    }
    Some(Piece {
        key: key.0.finish(),
        at,
        size,
        tint: look.tint,
        blend: look.blend,
        cut: look.cut,
        draws,
        view: *view,
    })
}

/// The place of what ends the thing that begins at `from`.
fn end(draws: &[Draw<'_>], from: usize) -> usize {
    let is_group = matches!(draws[from], Draw::Group { .. });
    let mut open = 0;
    for (index, draw) in draws.iter().enumerate().skip(from) {
        match draw {
            Draw::Group { .. } if is_group => open += 1,
            Draw::Mask if !is_group => open += 1,
            Draw::GroupEnds if is_group => open -= 1,
            Draw::CutEnds if !is_group => open -= 1,
            _ => {}
        }
        if open == 0 {
            return index;
        }
    }
    draws.len() - 1
}

/// Where the mask ends that begins with the first of these. There can be masks in it.
fn mask_end(draws: &[Draw<'_>]) -> usize {
    let mut open = 0;
    let end = draws.iter().position(|draw| {
        match draw {
            Draw::Mask => open += 1,
            Draw::MaskEnds => open -= 1,
            _ => {}
        }
        open == 0
    });
    // silent-ok: a mask without an end is empty.
    end.unwrap_or(0)
}

/// Splits the draws of a movie that is shown through `view` on a screen of this size.
pub fn split<'a>(
    library: &Library,
    draws: &[Draw<'a>],
    view: &Matrix,
    screen: [usize; 2],
) -> Pieces<'a> {
    let mut pieces = Pieces::default();
    let mut cut: Option<usize> = None;
    // Everything up to here is cut away whole.
    let mut hidden = false;
    let mut index = 0;
    while index < draws.len() {
        let plain = |tint, blend| Look { tint, blend, cut };
        let (found, next) = match &draws[index] {
            Draw::Mask if cut.is_none() && !hidden => {
                let last = index + mask_end(&draws[index..]);
                let mask = draws[index + 1..last.max(index + 1)].to_vec();
                let look = Look {
                    tint: Tint::NONE,
                    blend: BlendMode::Normal,
                    cut: None,
                };
                match piece(library, mask, view, screen, look) {
                    Some(mask) => {
                        pieces.cuts.push(mask);
                        cut = Some(pieces.cuts.len() - 1);
                    }
                    None => hidden = true,
                }
                index = last + 1;
                continue;
            }
            // A cut in a cut is painted into the picture.
            Draw::Mask => {
                let last = end(draws, index);
                let inner = draws[index..=last].to_vec();
                let look = plain(Tint::NONE, BlendMode::Normal);
                (piece(library, inner, view, screen, look), last + 1)
            }
            Draw::CutEnds => {
                (cut, hidden) = (None, false);
                index += 1;
                continue;
            }
            Draw::MaskEnds | Draw::GroupEnds => {
                index += 1;
                continue;
            }
            Draw::Group {
                filters,
                blend,
                tint,
            } => {
                let last = end(draws, index);
                let mut inner = draws[index..=last].to_vec();
                // The picture is laid and tinted as a whole.
                inner[0] = Draw::Group {
                    filters,
                    blend: BlendMode::Normal,
                    tint: Tint::NONE,
                };
                let look = plain(*tint, *blend);
                (piece(library, inner, view, screen, look), last + 1)
            }
            Draw::Part {
                what,
                matrix,
                tint,
                turned,
            } => {
                let draw = Draw::Part {
                    what,
                    matrix: *matrix,
                    tint: Tint::NONE,
                    turned: *turned,
                };
                let look = plain(*tint, BlendMode::Normal);
                (piece(library, vec![draw], view, screen, look), index + 1)
            }
            Draw::Field {
                what,
                field,
                text,
                matrix,
                tint,
            } => {
                let draw = Draw::Field {
                    what,
                    field,
                    text: *text,
                    matrix: *matrix,
                    tint: Tint::NONE,
                };
                let look = plain(*tint, BlendMode::Normal);
                (piece(library, vec![draw], view, screen, look), index + 1)
            }
        };
        if !hidden {
            pieces.shown.extend(found);
        }
        index = next;
    }
    pieces
}
