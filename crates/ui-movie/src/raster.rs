//! Paints on the processor: letters for the screen, and pictures of whole menus to look at.
//!
//! Each outline has its paint on the right of its edges, so the signed area that the edges cover in
//! a pixel is how much of it the shape fills.

use crate::{
    Box2, Colour, Draw, Library, Matrix, Movie, Paint, Part, Picture, Point,
    library::Found,
    shape::{Edge, Layer, Path, Spread},
    text::{self, Letter},
    timeline::{Filter, Tint},
};
use std::sync::Arc;
use swf::BlendMode;

/// How far a straight piece may lie from the curve, in pixels.
const FLAT: f32 = 0.1;
/// Half of the square that gradients are made for.
const GRADIENT: f32 = 819.2;

/// How much of each pixel something covers, from 0 to 1.
#[derive(Debug, Clone, PartialEq)]
pub struct Cover {
    pub size: [usize; 2],
    pub parts: Vec<f32>,
}

/// Collects edges, and then tells how much they cover.
struct Areas {
    size: [usize; 2],
    /// What changes at each pixel, from left to right. A row has one more than it has pixels.
    steps: Vec<f32>,
}

impl Areas {
    fn new(size: [usize; 2]) -> Self {
        Self {
            size,
            steps: vec![0.0; (size[0] + 2) * size[1]],
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "pixels of a picture, held inside of it"
    )]
    fn line(&mut self, from: Point, to: Point) {
        if from[1] == to[1] {
            return;
        }
        let (sign, top, bottom) = match from[1] < to[1] {
            true => (1.0, from, to),
            false => (-1.0, to, from),
        };
        let [width, height] = self.size;
        let slope = (bottom[0] - top[0]) / (bottom[1] - top[1]);
        let begin = top[1].max(0.0);
        let end = bottom[1].min(height as f32);
        let mut y = begin;
        while y < end {
            let row = y as usize;
            let next = ((row + 1) as f32).min(end);
            let high = next - y;
            let at = |y: f32| (top[0] + (y - top[1]) * slope).clamp(0.0, width as f32);
            let (a, b) = (at(y), at(next));
            let (left, right) = (a.min(b), a.max(b));
            let steps = &mut self.steps[row * (width + 2)..][..width + 2];
            let first = left as usize;
            let last = right as usize;
            let area = sign * high;
            if first == last {
                // The edge stays in one pixel and covers what is right of it there.
                let middle = (left + right) * 0.5 - first as f32;
                steps[first] += area * (1.0 - middle);
                steps[first + 1] += area * middle;
            } else {
                let per = 1.0 / (right - left);
                let mut before = 0.0;
                for (pixel, step) in steps.iter_mut().enumerate().take(last + 1).skip(first) {
                    let (from, to) = (left.max(pixel as f32), right.min((pixel + 1) as f32));
                    // What lies left of the far side of this pixel: full behind the edge, and a
                    // slope where the edge is.
                    let passed = (to - left) * per;
                    let mean = ((from - left) * per + passed) * 0.5;
                    let covered = passed * ((pixel + 1) as f32 - to) + mean * (to - from);
                    *step += area * (covered - before);
                    before = covered;
                }
                steps[last + 1] += area * (1.0 - before);
            }
            y = next;
        }
    }

    fn curve(&mut self, from: Point, bend: Point, to: Point) {
        let away = [
            from[0] - 2.0 * bend[0] + to[0],
            from[1] - 2.0 * bend[1] + to[1],
        ];
        let pieces = ((away[0].hypot(away[1]) / (4.0 * FLAT)).sqrt().ceil()).clamp(1.0, 64.0);
        let mut last = from;
        let mut piece = 1.0;
        while piece <= pieces {
            let share = piece / pieces;
            let rest = 1.0 - share;
            let next = std::array::from_fn(|axis| {
                rest * rest * from[axis]
                    + 2.0 * rest * share * bend[axis]
                    + share * share * to[axis]
            });
            self.line(last, next);
            last = next;
            piece += 1.0;
        }
    }

    fn path(&mut self, path: &Path, matrix: &Matrix) {
        let mut at = matrix.apply(path.from);
        let begin = at;
        for edge in &path.edges {
            let to = matrix.apply(edge.to);
            match edge.bend {
                Some(bend) => self.curve(at, matrix.apply(bend), to),
                None => self.line(at, to),
            }
            at = to;
        }
        self.line(at, begin);
    }

    fn finish(self) -> Cover {
        let [width, height] = self.size;
        let mut parts = Vec::with_capacity(width * height);
        for row in self.steps.chunks_exact(width + 2) {
            let mut sum = 0.0;
            parts.extend(row[..width].iter().map(|step| {
                sum += step;
                sum.abs().min(1.0)
            }));
        }
        Cover {
            size: self.size,
            parts,
        }
    }
}

/// What outlines cover in a picture of this size.
pub fn cover(outlines: &[Path], matrix: &Matrix, size: [usize; 2]) -> Cover {
    let mut areas = Areas::new(size);
    for path in outlines {
        areas.path(path, matrix);
    }
    areas.finish()
}

/// What lines of this width cover. Their ends and corners are round.
fn cover_lines(paths: &[Path], width: f32, matrix: &Matrix, size: [usize; 2]) -> Cover {
    let [a, b, c, d, ..] = matrix.0;
    let scale = (a * d - b * c).abs().sqrt();
    // The thinnest line is one pixel wide.
    let half = (width * scale).max(1.0) * 0.5;
    let mut whole = Cover {
        size,
        parts: vec![0.0; size[0] * size[1]],
    };
    let mut piece = |from: Point, to: Point| stroke(&mut whole, from, to, half);
    for path in paths {
        let mut at = matrix.apply(path.from);
        for edge in &path.edges {
            let to = matrix.apply(edge.to);
            let Some(bend) = edge.bend.map(|bend| matrix.apply(bend)) else {
                piece(at, to);
                at = to;
                continue;
            };
            let from = at;
            for part in 1..=12_u8 {
                let share = f32::from(part) / 12.0;
                let rest = 1.0 - share;
                let next = std::array::from_fn(|axis| {
                    rest * rest * from[axis]
                        + 2.0 * rest * share * bend[axis]
                        + share * share * to[axis]
                });
                piece(at, next);
                at = next;
            }
        }
    }
    whole
}

/// A straight piece of a line, by how far each pixel is from it.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "pixels of a picture, held inside of it"
)]
fn stroke(whole: &mut Cover, from: Point, to: Point, half: f32) {
    let [width, height] = whole.size;
    let reach = half + 1.0;
    let range = |axis: usize, most: usize| {
        let low = (from[axis].min(to[axis]) - reach).max(0.0) as usize;
        let high = (from[axis].max(to[axis]) + reach).clamp(0.0, most as f32) as usize;
        low..high
    };
    let way = [to[0] - from[0], to[1] - from[1]];
    let length = (way[0] * way[0] + way[1] * way[1]).max(1e-6);
    for y in range(1, height) {
        for x in range(0, width) {
            let at = [x as f32 + 0.5 - from[0], y as f32 + 0.5 - from[1]];
            let share = ((at[0] * way[0] + at[1] * way[1]) / length).clamp(0.0, 1.0);
            let away = (at[0] - way[0] * share).hypot(at[1] - way[1] * share);
            let part = &mut whole.parts[y * width + x];
            *part = part.max((half + 0.5 - away).clamp(0.0, 1.0));
        }
    }
}

/// A picture, its colours multiplied by their alpha.
#[derive(Debug, Clone, PartialEq)]
pub struct Canvas {
    pub size: [usize; 2],
    pub pixels: Vec<Colour>,
}

impl Canvas {
    pub fn new(size: [usize; 2]) -> Self {
        Self {
            size,
            pixels: vec![[0.0; 4]; size[0] * size[1]],
        }
    }

    /// Rows of red, green, blue and alpha, not multiplied.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "held between 0 and 255"
    )]
    pub fn bytes(&self) -> Vec<u8> {
        let pixels = self.pixels.iter().flat_map(|[r, g, b, a]| {
            let whole = a.max(1e-6);
            [r / whole, g / whole, b / whole, *a]
                .map(|value| (value.clamp(0.0, 1.0) * 255.0).round() as u8)
        });
        pixels.collect()
    }

    /// Adds light to whatever is behind the picture, and covers nothing of it.
    fn brighten(&mut self, index: usize, [r, g, b, _]: Colour) {
        let under = &mut self.pixels[index];
        for (under, more) in under.iter_mut().zip([r, g, b]) {
            *under = (*under + more).min(1.0);
        }
    }

    fn lay(&mut self, index: usize, over: Colour, blend: BlendMode) {
        let under = &mut self.pixels[index];
        let rest = 1.0 - over[3];
        *under = match blend {
            BlendMode::Add => std::array::from_fn(|part| (under[part] + over[part]).min(1.0)),
            BlendMode::Multiply => std::array::from_fn(|part| match part {
                3 => over[3] + under[3] * rest,
                _ => over[part] * under[part] + under[part] * rest + over[part] * (1.0 - under[3]),
            }),
            BlendMode::Screen => {
                std::array::from_fn(|part| over[part] + under[part] - over[part] * under[part])
            }
            _ => std::array::from_fn(|part| over[part] + under[part] * rest),
        };
    }
}

/// Decoded pixels of a picture in a movie, not multiplied by their alpha.
#[derive(Debug, Clone, PartialEq)]
pub struct Pixels {
    pub size: [usize; 2],
    pub pixels: Vec<Colour>,
}

fn unpack(bytes: &[u8]) -> Vec<u8> {
    let mut whole = Vec::new();
    let mut reader = flate2::read::ZlibDecoder::new(bytes);
    // silent-ok: what came before the fault is shown, and the rest stays clear.
    let _ = std::io::Read::read_to_end(&mut reader, &mut whole);
    whole
}

/// The pixels of a picture. `None` for a file of a kind that is not read.
pub fn decode(picture: &Picture) -> Option<Pixels> {
    let byte = |value: u8| f32::from(value) / 255.0;
    match picture {
        Picture::File { bytes, alpha } => {
            // Old files begin with an end and a beginning that belong to nothing.
            let clean = swf_jpeg(bytes);
            let image = image::load_from_memory(&clean).ok()?.to_rgba8();
            let alpha = unpack(alpha);
            let size = [image.width() as usize, image.height() as usize];
            let pixels = image.pixels().enumerate().map(|(index, pixel)| {
                let [r, g, b, a] = pixel.0.map(byte);
                match alpha.get(index) {
                    // These are multiplied by their alpha in the file.
                    Some(alpha) => {
                        let alpha = byte(*alpha);
                        let whole = alpha.max(1.0 / 255.0);
                        let [r, g, b] = [r, g, b].map(|value| (value / whole).min(1.0));
                        [r, g, b, alpha]
                    }
                    None => [r, g, b, a],
                }
            });
            Some(Pixels {
                size,
                pixels: pixels.collect(),
            })
        }
        Picture::Pixels {
            size,
            format,
            has_alpha,
            bytes,
        } => {
            let [width, height] = size.map(usize::from);
            let bytes = unpack(bytes);
            let mut pixels = Vec::with_capacity(width * height);
            let divided = |[r, g, b, a]: [f32; 4]| {
                let whole = a.max(1.0 / 255.0);
                [
                    (r / whole).min(1.0),
                    (g / whole).min(1.0),
                    (b / whole).min(1.0),
                    a,
                ]
            };
            match format {
                swf::BitmapFormat::Rgb32 => {
                    for pixel in bytes.as_chunks::<4>().0.iter().take(width * height) {
                        let [a, r, g, b] = pixel.map(byte);
                        pixels.push(if *has_alpha {
                            divided([r, g, b, a])
                        } else {
                            [r, g, b, 1.0]
                        });
                    }
                }
                swf::BitmapFormat::ColorMap8 { num_colors } => {
                    let each = if *has_alpha { 4 } else { 3 };
                    let count = (usize::from(*num_colors) + 1) * each;
                    let (colours, rows) = bytes.split_at_checked(count)?;
                    for row in rows.chunks(width.next_multiple_of(4)).take(height) {
                        for index in row.iter().take(width) {
                            let at = usize::from(*index) * each;
                            let colour = colours.get(at..at + each);
                            pixels.push(match colour {
                                Some([r, g, b, a]) => divided([*r, *g, *b, *a].map(byte)),
                                Some([r, g, b]) => [byte(*r), byte(*g), byte(*b), 1.0],
                                _ => [0.0; 4],
                            });
                        }
                    }
                }
                swf::BitmapFormat::Rgb15 => return None,
            }
            pixels.resize(width * height, [0.0; 4]);
            Some(Pixels {
                size: [width, height],
                pixels,
            })
        }
    }
}

/// A file without the needless marks in front.
pub(crate) fn swf_jpeg(bytes: &[u8]) -> Vec<u8> {
    const ENDS: [u8; 4] = [0xFF, 0xD9, 0xFF, 0xD8];
    if !bytes.starts_with(&[0xFF, 0xD8]) && !bytes.starts_with(&ENDS) {
        return bytes.to_vec();
    }
    let mut clean = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while let Some(at) = rest.windows(4).position(|four| four == ENDS) {
        clean.extend_from_slice(&rest[..at]);
        rest = &rest[at + 4..];
    }
    clean.extend_from_slice(rest);
    if !clean.starts_with(&[0xFF, 0xD8]) {
        clean.splice(0..0, [0xFF, 0xD8]);
    }
    clean
}

impl Matrix {
    /// Undoes this one. `None` if it makes everything flat.
    pub fn back(&self) -> Option<Self> {
        let [a, b, c, d, x, y] = self.0;
        let area = a * d - b * c;
        (area.abs() > 1e-12).then(|| {
            Self([
                d / area,
                -b / area,
                -c / area,
                a / area,
                (c * y - d * x) / area,
                (b * x - a * y) / area,
            ])
        })
    }
}

fn tinted([r, g, b, a]: Colour, tint: &Tint) -> Colour {
    let each = [r, g, b, a];
    let [r, g, b, a] = std::array::from_fn(|part| {
        (each[part] * tint.times[part] + tint.plus[part]).clamp(0.0, 1.0)
    });
    [r * a, g * a, b * a, a]
}

fn between(colours: &[(f32, Colour)], at: f32) -> Colour {
    let Some(next) = colours.iter().position(|(place, _)| *place >= at) else {
        return colours.last().map_or([0.0; 4], |(_, colour)| *colour);
    };
    let (high, after) = colours[next];
    let Some((low, before)) = next.checked_sub(1).map(|before| colours[before]) else {
        return after;
    };
    let share = ((at - low) / (high - low).max(1e-6)).clamp(0.0, 1.0);
    std::array::from_fn(|part| before[part] + (after[part] - before[part]) * share)
}

/// From the corner at zero, with its inside on the right of its edges.
fn rectangle([width, height]: Point) -> Path {
    let corners = [[width, 0.0], [width, height], [0.0, height], [0.0, 0.0]];
    Path {
        from: [0.0; 2],
        edges: corners.map(|to| Edge { bend: None, to }).to_vec(),
    }
}

/// How a stage is shown on a screen of this size: as large as it can be, and in the middle.
#[allow(
    clippy::cast_precision_loss,
    reason = "a picture is a few thousand pixels wide"
)]
pub fn view(stage: Box2, size: [usize; 2]) -> Matrix {
    let wide = (stage.max[0] - stage.min[0]).max(1.0);
    let high = (stage.max[1] - stage.min[1]).max(1.0);
    let scale = (size[0] as f32 / wide).min(size[1] as f32 / high);
    let edge = |axis: usize, length: f32| {
        (size[axis] as f32 - length * scale) * 0.5 - stage.min[axis] * scale
    };
    Matrix([scale, 0.0, 0.0, scale, edge(0, wide), edge(1, high)])
}

/// Paints everything that is to be drawn into a picture.
pub struct Painter<'a> {
    library: &'a Library,
    /// From the stage to the picture.
    view: Matrix,
    size: [usize; 2],
}

/// A picture in the making.
struct Sheet<'a> {
    canvas: Canvas,
    /// Each cut is the part of this picture that is still seen. The cuts around it count once, when
    /// it is put together with the picture below.
    cuts: Vec<Vec<f32>>,
    group: Option<(&'a [Filter], BlendMode, Tint)>,
}

impl<'a> Painter<'a> {
    /// The stage fills the picture, and keeps its shape.
    pub fn new(library: &'a Library, stage: Box2, size: [usize; 2]) -> Self {
        let view = view(stage, size);
        Self {
            library,
            view,
            size,
        }
    }

    /// Paints through any view.
    pub fn with_view(library: &'a Library, view: Matrix, size: [usize; 2]) -> Self {
        Self {
            library,
            view,
            size,
        }
    }

    pub fn paint(&self, draws: &[Draw<'a>]) -> Canvas {
        let sheet = |group| Sheet {
            canvas: Canvas::new(self.size),
            cuts: Vec::new(),
            group,
        };
        let mut sheets = vec![sheet(None)];
        for draw in draws {
            match draw {
                Draw::Mask => sheets.push(sheet(None)),
                Draw::MaskEnds => {
                    let mask = sheets.pop().map_or_else(Vec::new, |sheet| {
                        let pixels = sheet.canvas.pixels.iter();
                        pixels.map(|pixel| pixel[3]).collect::<Vec<_>>()
                    });
                    let Some(under) = sheets.last_mut() else {
                        continue;
                    };
                    let whole = match under.cuts.last() {
                        Some(last) => (last.iter().zip(&mask)).map(|(a, b)| a * b).collect(),
                        None => mask,
                    };
                    under.cuts.push(whole);
                }
                Draw::CutEnds => {
                    if let Some(top) = sheets.last_mut() {
                        top.cuts.pop();
                    }
                }
                Draw::Group {
                    filters,
                    blend,
                    tint,
                } => sheets.push(sheet(Some((filters, *blend, *tint)))),
                Draw::GroupEnds => {
                    let Some(done) = sheets.pop() else { continue };
                    let none: (&[Filter], _, _) = (&[], BlendMode::Normal, Tint::NONE);
                    let (filters, blend, tint) = done.group.unwrap_or(none);
                    let picture = self.filtered(done.canvas, filters);
                    let is_lowest = sheets.len() == 1;
                    let Some(under) = sheets.last_mut() else {
                        continue;
                    };
                    let cut = under.cuts.last();
                    for (index, pixel) in picture.pixels.iter().enumerate() {
                        let [r, g, b, a] = *pixel;
                        if a <= 0.0 && tint.plus[3] <= 0.0 {
                            continue;
                        }
                        let whole = a.max(1e-6);
                        let part = cut.map_or(1.0, |cut| cut[index]);
                        let pixel = tinted([r / whole, g / whole, b / whole, a], &tint);
                        let pixel = pixel.map(|value| value * part);
                        if is_lowest && blend == BlendMode::Add {
                            under.canvas.brighten(index, pixel);
                        } else {
                            under.canvas.lay(index, pixel, blend);
                        }
                    }
                }
                Draw::Part {
                    what,
                    matrix,
                    tint,
                    turned,
                } => {
                    let Some(top) = sheets.last_mut() else {
                        continue;
                    };
                    let cut = top.cuts.last().map(Vec::as_slice);
                    self.part(&mut top.canvas, cut, what, matrix, tint, *turned);
                }
                Draw::Field {
                    what,
                    field,
                    text,
                    matrix,
                    tint,
                } => {
                    let Some(top) = sheets.last_mut() else {
                        continue;
                    };
                    let cut = top.cuts.last().map(Vec::as_slice);
                    let words = text.unwrap_or(&field.text);
                    let letters = text::lay_out(self.library, &what.movie, field, words);
                    self.letters(&mut top.canvas, cut, &letters, matrix, tint);
                }
            }
        }
        sheets.swap_remove(0).canvas
    }

    fn letters(
        &self,
        canvas: &mut Canvas,
        cut: Option<&[f32]>,
        letters: &[Letter],
        matrix: &Matrix,
        tint: &Tint,
    ) {
        let matrix = self.view.after(matrix);
        for letter in letters {
            if let Some(Part::Picture(picture)) = letter.face.part() {
                let Some(size) = picture.size().map(|size| size.map(f32::from)) else {
                    continue;
                };
                let layer = Layer::Fill {
                    paint: Paint::Picture {
                        part: letter.face.id,
                        matrix: Matrix::ONE,
                        is_smooth: true,
                        repeats: false,
                    },
                    outlines: vec![rectangle(size)],
                };
                let scale = [letter.width / size[0], letter.height / size[1]];
                let [x, y] = letter.at;
                let place = Matrix([scale[0], 0.0, 0.0, scale[1], x, y - letter.height]);
                self.layer(
                    canvas,
                    cut,
                    &letter.face,
                    &layer,
                    &matrix.after(&place),
                    tint,
                );
                continue;
            }
            let Some(Part::Face(face)) = letter.face.part() else {
                continue;
            };
            let Some(glyph) = face.glyphs.get(letter.glyph) else {
                continue;
            };
            let height = letter.height;
            let place = Matrix([height, 0.0, 0.0, height, letter.at[0], letter.at[1]]);
            let paint = Paint::Colour(letter.colour);
            let layer = Layer::Fill {
                paint,
                outlines: glyph.outlines.clone(),
            };
            self.layer(
                canvas,
                cut,
                &letter.face,
                &layer,
                &matrix.after(&place),
                tint,
            );
        }
    }

    fn part(
        &self,
        canvas: &mut Canvas,
        cut: Option<&[f32]>,
        what: &Found,
        matrix: &Matrix,
        tint: &Tint,
        turned: f32,
    ) {
        let whole = self.view.after(matrix);
        match what.part() {
            Some(Part::Shape(shape)) => {
                for layer in &shape.layers {
                    self.layer(canvas, cut, what, layer, &whole, tint);
                }
            }
            Some(Part::Morph(both)) => {
                // Between the two shapes the nearer one is shown.
                let shape = &both[usize::from(turned >= 0.5)];
                for layer in &shape.layers {
                    self.layer(canvas, cut, what, layer, &whole, tint);
                }
            }
            Some(Part::Lines {
                matrix: inner,
                lines,
            }) => {
                let letters = text::letters_of(self.library, &what.movie, lines);
                self.letters(canvas, cut, &letters, &matrix.after(inner), tint);
            }
            Some(Part::Button(button)) => {
                for (states, place) in &button.shows {
                    let found = place.part.and_then(|id| self.library.part(&what.movie, id));
                    if let (true, Some(found)) = (states[0], found) {
                        let inner = place.matrix.unwrap_or(Matrix::ONE);
                        let tint = tint.after(&place.tint.unwrap_or(Tint::NONE));
                        self.part(canvas, cut, &found, &matrix.after(&inner), &tint, 0.0);
                    }
                }
            }
            _ => {}
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "pixels of a picture, held inside of it"
    )]
    fn layer(
        &self,
        canvas: &mut Canvas,
        cut: Option<&[f32]>,
        what: &Found,
        layer: &Layer,
        matrix: &Matrix,
        tint: &Tint,
    ) {
        let (paint, paths, line) = match layer {
            Layer::Fill { paint, outlines } => (paint, outlines, None),
            Layer::Stroke {
                paint,
                width,
                paths,
            } => (paint, paths, Some(*width)),
        };
        // Only the part of the picture where it is.
        let [a, b, c, d, ..] = matrix.0;
        let wide = line.map_or(0.0, |line| {
            (line * (a.hypot(b)).max(c.hypot(d))).max(1.0) * 0.5
        });
        let mut low = [f32::MAX; 2];
        let mut high = [f32::MIN; 2];
        for path in paths {
            let edges = path
                .edges
                .iter()
                .flat_map(|edge| [Some(edge.to), edge.bend]);
            for at in edges.flatten().chain([path.from]) {
                let at = matrix.apply(at);
                for axis in 0..2 {
                    low[axis] = low[axis].min(at[axis] - wide);
                    high[axis] = high[axis].max(at[axis] + wide);
                }
            }
        }
        let begin: [usize; 2] = std::array::from_fn(|axis| (low[axis] - 1.0).max(0.0) as usize);
        let end: [usize; 2] =
            std::array::from_fn(|axis| ((high[axis] + 2.0).max(0.0) as usize).min(self.size[axis]));
        if begin[0] >= end[0] || begin[1] >= end[1] {
            return;
        }
        let size = [end[0] - begin[0], end[1] - begin[1]];
        let moved = Matrix([1.0, 0.0, 0.0, 1.0, -(begin[0] as f32), -(begin[1] as f32)]);
        let here = moved.after(matrix);
        let cover = match line {
            None => cover(paths, &here, size),
            Some(width) => cover_lines(paths, width, &here, size),
        };
        let Some(source) = Source::new(self.library, what, paint, matrix) else {
            return;
        };
        for (index, part) in cover.parts.iter().enumerate() {
            if *part <= 0.0 {
                continue;
            }
            let (x, y) = (begin[0] + index % size[0], begin[1] + index / size[0]);
            let at = y * canvas.size[0] + x;
            let part = part * cut.map_or(1.0, |cut| cut[at]);
            let colour = source.at([x as f32 + 0.5, y as f32 + 0.5]);
            let colour = tinted(colour, tint).map(|value| value * part);
            canvas.lay(at, colour, BlendMode::Normal);
        }
    }

    /// Shadows and blurs are in pixels of the stage.
    fn filtered(&self, mut picture: Canvas, filters: &[Filter]) -> Canvas {
        let scale = self.view.0[0];
        for filter in filters {
            picture = match filter {
                Filter::Blur { size, passes } => {
                    blurred(&picture, size.map(|size| size * scale), *passes)
                }
                Filter::Shadow {
                    colour,
                    blur,
                    angle,
                    distance,
                    strength,
                    passes,
                    is_inner: false,
                } => {
                    let away = [angle.cos(), angle.sin()].map(|part| part * distance * scale);
                    self.under(
                        &picture,
                        *colour,
                        blur.map(|size| size * scale),
                        away,
                        *strength,
                        *passes,
                    )
                }
                Filter::Glow {
                    colour,
                    blur,
                    strength,
                    passes,
                    is_inner: false,
                } => {
                    let blur = blur.map(|size| size * scale);
                    self.under(&picture, *colour, blur, [0.0; 2], *strength, *passes)
                }
                _ => picture,
            };
        }
        picture
    }

    /// The picture over a soft copy of itself in one colour.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "pixels of a picture, held inside of it"
    )]
    fn under(
        &self,
        picture: &Canvas,
        colour: Colour,
        blur: [f32; 2],
        away: [f32; 2],
        strength: f32,
        passes: u8,
    ) -> Canvas {
        let soft = blurred(picture, blur, passes);
        let [width, height] = picture.size;
        let mut whole = Canvas::new(picture.size);
        let moved = away.map(|away| away.round() as isize);
        for y in 0..height {
            for x in 0..width {
                let from = (
                    (x as isize - moved[0]) as usize,
                    (y as isize - moved[1]) as usize,
                );
                let index = y * width + x;
                if from.0 < width && from.1 < height {
                    let alpha = soft.pixels[from.1 * width + from.0][3];
                    let alpha = (alpha * strength).min(1.0) * colour[3];
                    let [r, g, b, _] = colour;
                    whole.pixels[index] = [r * alpha, g * alpha, b * alpha, alpha];
                }
                whole.lay(index, picture.pixels[index], BlendMode::Normal);
            }
        }
        whole
    }
}

/// Takes the mean of a square around each pixel, as often as it is told to.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "pixels of a picture, held inside of it"
)]
fn blurred(picture: &Canvas, blur: [f32; 2], passes: u8) -> Canvas {
    let [width, height] = picture.size;
    let mut whole = picture.clone();
    for _ in 0..passes {
        for (axis, size) in blur.into_iter().enumerate() {
            let reach = ((size.max(1.0) - 1.0) * 0.5).round() as usize;
            if reach == 0 {
                continue;
            }
            let (count, lines, step, skip) = match axis {
                0 => (width, height, 1, width),
                _ => (height, width, width, 1),
            };
            let share = 1.0 / (2 * reach + 1) as f32;
            for line in 0..lines {
                let at = |index: usize| line * skip + index * step;
                let old: Vec<Colour> = (0..count).map(|index| whole.pixels[at(index)]).collect();
                let mut sum = [0.0_f32; 4];
                let add = |sum: &mut Colour, index: usize, sign: f32| {
                    if let Some(pixel) = old.get(index) {
                        for (sum, part) in sum.iter_mut().zip(pixel) {
                            *sum += part * sign;
                        }
                    }
                };
                for index in 0..reach {
                    add(&mut sum, index, 1.0);
                }
                for index in 0..count {
                    add(&mut sum, index + reach, 1.0);
                    if let Some(gone) = index.checked_sub(reach + 1) {
                        add(&mut sum, gone, -1.0);
                    }
                    whole.pixels[at(index)] = sum.map(|part| (part * share).max(0.0));
                }
            }
        }
    }
    whole
}

/// Where the colours of a paint come from.
enum Source<'a> {
    Colour(Colour),
    Gradient {
        back: Matrix,
        colours: &'a [(f32, Colour)],
        round: Option<f32>,
        spread: Spread,
    },
    Picture {
        back: Matrix,
        pixels: Arc<Pixels>,
        is_smooth: bool,
        repeats: bool,
    },
}

impl<'a> Source<'a> {
    fn new(library: &Library, what: &Found, paint: &'a Paint, matrix: &Matrix) -> Option<Self> {
        Some(match paint {
            Paint::Colour(colour) => Self::Colour(*colour),
            Paint::Gradient {
                matrix: inner,
                colours,
                round,
                spread,
            } => Self::Gradient {
                back: matrix.after(inner).back()?,
                colours,
                round: *round,
                spread: *spread,
            },
            Paint::Picture {
                part,
                matrix: inner,
                is_smooth,
                repeats,
            } => {
                let found = library.part(&what.movie, *part)?;
                let Some(Part::Picture(picture)) = found.part() else {
                    return None;
                };
                Self::Picture {
                    back: matrix.after(inner).back()?,
                    pixels: Arc::new(decode(picture)?),
                    is_smooth: *is_smooth,
                    repeats: *repeats,
                }
            }
        })
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss,
        reason = "places in a picture, held inside of it"
    )]
    fn at(&self, at: Point) -> Colour {
        match self {
            Self::Colour(colour) => *colour,
            Self::Gradient {
                back,
                colours,
                round,
                spread,
            } => {
                let [x, y] = back.apply(at).map(|part| part / GRADIENT);
                let place = match round {
                    None => (x + 1.0) * 0.5,
                    Some(middle) => from_middle([x, y], *middle),
                };
                let place = match spread {
                    Spread::Hold => place.clamp(0.0, 1.0),
                    Spread::Repeat => place.rem_euclid(1.0),
                    Spread::Mirror => 1.0 - (place.rem_euclid(2.0) - 1.0).abs(),
                };
                between(colours, place)
            }
            Self::Picture {
                back,
                pixels,
                is_smooth,
                repeats,
            } => {
                // A picture counts in twentieths of a pixel.
                let [x, y] = back.apply(at);
                let [width, height] = pixels.size.map(|size| size as isize);
                let pick = |x: isize, y: isize| {
                    let (x, y) = match repeats {
                        true => (x.rem_euclid(width), y.rem_euclid(height)),
                        false => (x.clamp(0, width - 1), y.clamp(0, height - 1)),
                    };
                    let [r, g, b, a] = pixels.pixels[(y * width + x) as usize];
                    [r * a, g * a, b * a, a]
                };
                if width == 0 || height == 0 {
                    return [0.0; 4];
                }
                let [r, g, b, a] = if *is_smooth {
                    let (x, y) = (x - 0.5, y - 0.5);
                    let (left, top) = (x.floor(), y.floor());
                    let (right, down) = (x - left, y - top);
                    let (left, top) = (left as isize, top as isize);
                    let four = [
                        (pick(left, top), (1.0 - right) * (1.0 - down)),
                        (pick(left + 1, top), right * (1.0 - down)),
                        (pick(left, top + 1), (1.0 - right) * down),
                        (pick(left + 1, top + 1), right * down),
                    ];
                    let all = four.iter();
                    all.fold([0.0; 4], |sum: Colour, (pixel, share)| {
                        std::array::from_fn(|part| sum[part] + pixel[part] * share)
                    })
                } else {
                    pick(x.floor() as isize, y.floor() as isize)
                };
                let whole = a.max(1e-6);
                [r / whole, g / whole, b / whole, a]
            }
        }
    }
}

/// How far a place lies between the middle of a round gradient and its rim.
fn from_middle([x, y]: Point, middle: f32) -> f32 {
    if middle == 0.0 {
        return x.hypot(y);
    }
    let away = [x - middle, y];
    let (a, b) = (
        away[0] * away[0] + away[1] * away[1],
        2.0 * middle * away[0],
    );
    let c = middle * middle - 1.0;
    let root = (b * b - 4.0 * a * c).max(0.0).sqrt();
    // The way from the middle through the place to the rim.
    let rim = (root - b) / (2.0 * a).max(1e-9);
    1.0 / rim.max(1e-6)
}

/// A whole movie as it is now.
pub fn picture(library: &Library, movie: &Movie, draws: &[Draw<'_>], size: [usize; 2]) -> Canvas {
    Painter::new(library, movie.stage, size).paint(draws)
}
