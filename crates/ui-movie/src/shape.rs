//! Shapes: closed outlines with a paint, and lines.
//!
//! The file lists edges. Each has up to two paints, one on its left and one on its right, and up to
//! one line. Here every paint gets its own closed outlines.

use crate::{Box2, Colour, Matrix, PartId, Point, bounds, colour, matrix, point};
use std::collections::HashMap;
use swf::{FillStyle, ShapeRecord, ShapeStyles, Twips};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edge {
    /// The point that pulls a curved edge.
    pub bend: Option<Point>,
    pub to: Point,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub from: Point,
    pub edges: Vec<Edge>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spread {
    Hold,
    Mirror,
    Repeat,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Paint {
    Colour(Colour),
    /// Colours along the square from -819.2 to 819.2 that the matrix moves into the shape.
    Gradient {
        matrix: Matrix,
        /// Each colour with its place from 0 to 1.
        colours: Vec<(f32, Colour)>,
        /// From the middle outwards, with the place of the middle from -1 to 1.
        round: Option<f32>,
        spread: Spread,
    },
    Picture {
        part: PartId,
        matrix: Matrix,
        is_smooth: bool,
        repeats: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Layer {
    /// A point is inside when a line from it crosses the outlines an odd number of times.
    Fill { paint: Paint, outlines: Vec<Path> },
    Stroke {
        paint: Paint,
        /// 0 is the thinnest line that the screen can show.
        width: f32,
        paths: Vec<Path>,
    },
}

/// Layers from the lowest to the highest.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shape {
    pub bounds: Box2,
    pub layers: Vec<Layer>,
}

type At = (i32, i32);

/// An edge in the units of the file, so that ends meet exactly.
#[derive(Debug, Clone, Copy)]
struct Raw {
    from: At,
    bend: Option<At>,
    to: At,
}

impl Raw {
    fn back(self) -> Self {
        Self {
            from: self.to,
            to: self.from,
            ..self
        }
    }
}

fn place((x, y): At) -> Point {
    point(swf::Point::new(Twips::new(x), Twips::new(y)))
}

/// Joins edges to lines that go on for as long as an end meets a beginning.
fn join(edges: &[Raw]) -> Vec<Path> {
    let mut starts: HashMap<At, Vec<usize>> = HashMap::new();
    // The last one is taken first, and the edges of the file should follow each other.
    for (index, edge) in edges.iter().enumerate().rev() {
        starts.entry(edge.from).or_default().push(index);
    }
    let mut used = vec![false; edges.len()];
    let mut paths = Vec::new();
    for first in 0..edges.len() {
        if used[first] {
            continue;
        }
        let begin = edges[first].from;
        let mut path = Path {
            from: place(begin),
            edges: Vec::new(),
        };
        let mut next = Some(first);
        while let Some(index) = next {
            used[index] = true;
            let edge = edges[index];
            path.edges.push(Edge {
                bend: edge.bend.map(place),
                to: place(edge.to),
            });
            if edge.to == begin {
                break;
            }
            next = starts.get_mut(&edge.to).and_then(|waiting| {
                while let Some(index) = waiting.pop() {
                    if !used[index] {
                        return Some(index);
                    }
                }
                None
            });
        }
        paths.push(path);
    }
    paths
}

fn paint(style: &FillStyle) -> Paint {
    let (gradient, round) = match style {
        FillStyle::Color(from) => return Paint::Colour(colour(*from)),
        FillStyle::Bitmap {
            id,
            matrix: from,
            is_smoothed,
            is_repeating,
        } => {
            // One pixel of a picture is a pixel of the stage at a scale of 20 twips.
            let mut matrix = matrix(from);
            for scale in &mut matrix.0[..4] {
                *scale /= 20.0;
            }
            return Paint::Picture {
                part: *id,
                matrix,
                is_smooth: *is_smoothed,
                repeats: *is_repeating,
            };
        }
        FillStyle::LinearGradient(gradient) => (gradient, None),
        FillStyle::RadialGradient(gradient) => (gradient, Some(0.0)),
        FillStyle::FocalGradient {
            gradient,
            focal_point,
        } => (gradient, Some(focal_point.to_f32())),
    };
    let stops = gradient.records.iter();
    Paint::Gradient {
        matrix: matrix(&gradient.matrix),
        colours: stops
            .map(|stop| (f32::from(stop.ratio) / 255.0, colour(stop.color)))
            .collect(),
        round,
        spread: match gradient.spread {
            swf::GradientSpread::Pad => Spread::Hold,
            swf::GradientSpread::Reflect => Spread::Mirror,
            swf::GradientSpread::Repeat => Spread::Repeat,
        },
    }
}

impl Edge {
    /// The farthest place of a curve on each axis, where it lies beyond both ends. Otherwise its end.
    fn turn(&self, from: Point) -> Point {
        let Some(bend) = self.bend else {
            return self.to;
        };
        [0, 1].map(|axis| {
            let (a, b, c) = (from[axis], bend[axis], self.to[axis]);
            let along = (a - b) / (a - 2.0 * b + c);
            if !(along > 0.0 && along < 1.0) {
                return c;
            }
            let rest = 1.0 - along;
            rest * rest * a + 2.0 * rest * along * b + along * along * c
        })
    }
}

impl Shape {
    /// The lowest and the highest corner of each filled outline.
    pub fn extents(&self) -> Vec<[Point; 2]> {
        let fills = self.layers.iter().filter_map(|layer| match layer {
            Layer::Fill { outlines, .. } => Some(outlines),
            Layer::Stroke { .. } => None,
        });
        let extents = fills.flatten().map(|path| {
            let mut from = path.from;
            let reached = path.edges.iter().flat_map(|edge| {
                let begins = std::mem::replace(&mut from, edge.to);
                [edge.to, edge.turn(begins)]
            });
            reached.fold([path.from; 2], |[low, high], at| {
                [
                    [low[0].min(at[0]), low[1].min(at[1])],
                    [high[0].max(at[0]), high[1].max(at[1])],
                ]
            })
        });
        extents.collect()
    }
}

/// The edges of one set of paints.
#[derive(Default)]
struct Edges {
    fills: Vec<Vec<Raw>>,
    lines: Vec<Vec<Raw>>,
}

impl Edges {
    fn new(styles: &ShapeStyles) -> Self {
        Self {
            fills: vec![Vec::new(); styles.fill_styles.len()],
            lines: vec![Vec::new(); styles.line_styles.len()],
        }
    }

    /// Lines lie over the fills of their set.
    fn finish(self, styles: &ShapeStyles, layers: &mut Vec<Layer>) {
        for (edges, style) in self.fills.iter().zip(&styles.fill_styles) {
            if !edges.is_empty() {
                layers.push(Layer::Fill {
                    paint: paint(style),
                    outlines: join(edges),
                });
            }
        }
        for (edges, style) in self.lines.iter().zip(&styles.line_styles) {
            if !edges.is_empty() {
                layers.push(Layer::Stroke {
                    paint: paint(style.fill_style()),
                    width: crate::pixels(style.width()),
                    paths: join(edges),
                });
            }
        }
    }
}

/// The layers of a list of edges. Styles count from 1, and 0 is none.
pub(crate) fn layers(styles: &ShapeStyles, records: &[ShapeRecord]) -> Vec<Layer> {
    let mut styles = styles.clone();
    let mut edges = Edges::new(&styles);
    let mut layers = Vec::new();
    let (mut left, mut right, mut line) = (0, 0, 0);
    let mut at: At = (0, 0);
    for record in records {
        let raw = match record {
            ShapeRecord::StyleChange(change) => {
                if let Some(new) = &change.new_styles {
                    std::mem::replace(&mut edges, Edges::new(new)).finish(&styles, &mut layers);
                    styles = new.clone();
                    (left, right, line) = (0, 0, 0);
                }
                if let Some(to) = change.move_to {
                    at = (to.x.get(), to.y.get());
                }
                left = change.fill_style_0.unwrap_or(left);
                right = change.fill_style_1.unwrap_or(right);
                line = change.line_style.unwrap_or(line);
                continue;
            }
            ShapeRecord::StraightEdge { delta } => Raw {
                from: at,
                bend: None,
                to: (at.0 + delta.dx.get(), at.1 + delta.dy.get()),
            },
            ShapeRecord::CurvedEdge {
                control_delta: control,
                anchor_delta: anchor,
            } => {
                let bend = (at.0 + control.dx.get(), at.1 + control.dy.get());
                Raw {
                    from: at,
                    bend: Some(bend),
                    to: (bend.0 + anchor.dx.get(), bend.1 + anchor.dy.get()),
                }
            }
        };
        at = raw.to;
        let add = |list: &mut Vec<Vec<Raw>>, style: u32, edge: Raw| {
            let index = (style as usize).checked_sub(1);
            if let Some(edges) = index.and_then(|index| list.get_mut(index)) {
                edges.push(edge);
            }
        };
        // The same paint on both sides has no border here.
        if left != right {
            add(&mut edges.fills, right, raw);
            add(&mut edges.fills, left, raw.back());
        }
        add(&mut edges.lines, line, raw);
    }
    edges.finish(&styles, &mut layers);
    layers
}

pub(crate) fn read(from: &swf::Shape) -> Shape {
    Shape {
        bounds: bounds(&from.shape_bounds),
        layers: layers(&from.styles, &from.shape),
    }
}

pub(crate) fn read_morph(from: &swf::MorphShape) -> Shape {
    let styles = ShapeStyles {
        fill_styles: from.fill_styles.clone(),
        line_styles: from.line_styles.clone(),
    };
    Shape {
        bounds: bounds(&from.shape_bounds),
        layers: layers(&styles, &from.shape),
    }
}
