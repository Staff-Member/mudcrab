//! Fonts and text.

use crate::{Box2, Colour, PartId, Point, bounds, colour, pixels, shape};
use swf::{Encoding, FontFlag, ShapeStyles};

/// A letter. Its outlines are in units of the font, from the base line up is negative.
#[derive(Debug, Clone, PartialEq)]
pub struct Glyph {
    pub code: u16,
    pub advance: f32,
    pub outlines: Vec<shape::Path>,
}

/// A font. All its lengths are parts of the height of the text.
#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    pub name: String,
    pub is_bold: bool,
    pub is_italic: bool,
    pub ascent: f32,
    pub descent: f32,
    pub leading: f32,
    pub glyphs: Vec<Glyph>,
    /// By the codes of two letters that follow each other.
    pub kerning: Vec<([u16; 2], f32)>,
}

/// Units of the font in the height of a text. Newer fonts have 20 times finer ones.
fn units(version: u8) -> f32 {
    if version >= 3 { 1024.0 * 20.0 } else { 1024.0 }
}

pub(crate) fn face(from: &swf::Font<'_>, words: &'static Encoding) -> Face {
    let height = units(from.version);
    let layout = from.layout.as_ref();
    // The outlines are in the same units as the other lengths, but were read as shapes in pixels.
    let scale = 20.0 / height;
    let moved = |[x, y]: Point| [x * scale, y * scale];
    // The one paint of a letter is never used.
    let ink = ShapeStyles {
        fill_styles: vec![swf::FillStyle::Color(swf::Color::BLACK)],
        line_styles: Vec::new(),
    };
    let glyphs = from.glyphs.iter().map(|glyph| {
        let mut outlines = Vec::new();
        for layer in shape::layers(&ink, &glyph.shape_records) {
            if let shape::Layer::Fill { outlines: some, .. } = layer {
                outlines.extend(some);
            }
        }
        for path in &mut outlines {
            path.from = moved(path.from);
            for edge in &mut path.edges {
                edge.to = moved(edge.to);
                edge.bend = edge.bend.map(moved);
            }
        }
        Glyph {
            code: glyph.code,
            advance: f32::from(glyph.advance) / height,
            outlines,
        }
    });
    Face {
        name: from.name.to_str_lossy(words).into_owned(),
        is_bold: from.flags.contains(FontFlag::IS_BOLD),
        is_italic: from.flags.contains(FontFlag::IS_ITALIC),
        ascent: layout.map_or(0.0, |layout| f32::from(layout.ascent) / height),
        descent: layout.map_or(0.0, |layout| f32::from(layout.descent) / height),
        leading: layout.map_or(0.0, |layout| f32::from(layout.leading) / height),
        glyphs: glyphs.collect(),
        kerning: layout.map_or_else(Vec::new, |layout| {
            let pairs = layout.kerning.iter();
            pairs
                .map(|pair| {
                    let codes = [pair.left_code, pair.right_code];
                    (codes, pixels(pair.adjustment) * scale)
                })
                .collect()
        }),
    }
}

/// Letters of one font and colour in a row.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub face: PartId,
    pub colour: Colour,
    pub height: f32,
    /// Where the base line begins.
    pub from: Point,
    /// Places in the list of glyphs, with the way to the next one.
    pub glyphs: Vec<(u32, f32)>,
}

pub(crate) fn lines(from: &swf::Text) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let (mut face, mut ink, mut height) = (0, [0.0, 0.0, 0.0, 1.0], 0.0);
    let mut at = [0.0; 2];
    for record in &from.records {
        face = record.font_id.unwrap_or(face);
        ink = record.color.map_or(ink, colour);
        height = record.height.map_or(height, pixels);
        at[0] = record.x_offset.map_or(at[0], pixels);
        at[1] = record.y_offset.map_or(at[1], pixels);
        let glyphs = record.glyphs.iter();
        let glyphs: Vec<_> = glyphs
            .map(|glyph| (glyph.index, pixels(swf::Twips::new(glyph.advance))))
            .collect();
        let width: f32 = glyphs.iter().map(|(_, advance)| advance).sum();
        lines.push(Line {
            face,
            colour: ink,
            height,
            from: at,
            glyphs,
        });
        at[0] += width;
    }
    lines
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
    Center,
    Justify,
}

/// Text that the game fills in.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub bounds: Box2,
    /// The font by its part, or by the name of a part of another movie.
    pub face: Option<PartId>,
    pub face_name: Option<String>,
    pub height: f32,
    pub colour: Colour,
    pub align: Align,
    pub left: f32,
    pub right: f32,
    pub indent: f32,
    pub leading: f32,
    /// What it says before the game says something, with its marks if `is_html`.
    pub text: String,
    pub is_html: bool,
    pub wraps: bool,
    pub has_lines: bool,
    pub grows: bool,
    pub is_read_only: bool,
    pub longest: Option<u16>,
}

pub(crate) fn field(from: &swf::EditText<'_>, words: &'static Encoding) -> Field {
    let layout = from.layout().cloned().unwrap_or_default();
    let text = |text: &swf::SwfStr| text.to_str_lossy(words).into_owned();
    Field {
        bounds: bounds(from.bounds()),
        face: from.font_id(),
        face_name: from.font_class().map(text),
        // A text without a height has that of the program that made the movies.
        height: from.height().map_or(12.0, pixels),
        colour: from.color().map_or([0.0, 0.0, 0.0, 1.0], colour),
        align: match layout.align {
            swf::TextAlign::Left => Align::Left,
            swf::TextAlign::Right => Align::Right,
            swf::TextAlign::Center => Align::Center,
            swf::TextAlign::Justify => Align::Justify,
        },
        left: pixels(layout.left_margin),
        right: pixels(layout.right_margin),
        indent: pixels(layout.indent),
        leading: pixels(layout.leading),
        text: from.initial_text().map(text).unwrap_or_default(),
        is_html: from.is_html(),
        wraps: from.is_word_wrap(),
        has_lines: from.is_multiline(),
        grows: from.is_auto_size(),
        is_read_only: from.is_read_only(),
        longest: from.max_length(),
    }
}
