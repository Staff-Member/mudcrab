//! Reads the movies of the game's interface.
//!
//! A movie is a set of numbered parts (shapes, pictures, fonts, text and clips) and timelines that
//! place them. This crate turns the file into plain data: positions in pixels, colours from 0 to 1,
//! outlines of closed lines. It runs no scripts. Of those it keeps the few commands that only move
//! a timeline, and says where there was more; what the menus do is written in Rust.
//!
//! The format: SWF File Format Specification, version 19, and the source of the `swf` crate.

pub mod library;
pub mod pieces;
pub mod player;
pub mod raster;
pub mod script;
pub mod shape;
pub mod text;
pub mod timeline;

pub use library::Library;
pub use player::{Draw, Player};
pub use script::Command;
pub use shape::{Paint, Shape};
pub use swf::BlendMode;
pub use text::{Face, Field, Line};
pub use timeline::{Change, Frame, Place, Timeline};

use std::{collections::BTreeMap, fmt};

/// Number of a part in its movie.
pub type PartId = u16;
pub type Point = [f32; 2];

/// `[x, y]` becomes `[a * x + c * y + x0, b * x + d * y + y0]`, in the order a, b, c, d, x0, y0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix(pub [f32; 6]);

impl Matrix {
    pub const ONE: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub fn apply(&self, [x, y]: Point) -> Point {
        let [a, b, c, d, x0, y0] = self.0;
        [a * x + c * y + x0, b * x + d * y + y0]
    }

    /// First `inner`, then this one.
    #[must_use]
    pub fn after(&self, inner: &Self) -> Self {
        let [a, b, c, d, ..] = self.0;
        let [e, f, g, h, x, y] = inner.0;
        let [x0, y0] = self.apply([x, y]);
        Self([
            a * e + c * f,
            b * e + d * f,
            a * g + c * h,
            b * g + d * h,
            x0,
            y0,
        ])
    }
}

/// Red, green, blue and alpha from 0 to 1, as they are on the screen and not multiplied by alpha.
pub type Colour = [f32; 4];

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Box2 {
    pub min: Point,
    pub max: Point,
}

#[derive(Debug)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for Error {}

impl From<swf::error::Error> for Error {
    fn from(error: swf::error::Error) -> Self {
        Self(error.to_string())
    }
}

/// A picture as the movie holds it.
#[derive(Debug, Clone, PartialEq)]
pub enum Picture {
    /// A whole file, mostly JPEG, and a compressed byte of alpha for each pixel, if there is one.
    File { bytes: Vec<u8>, alpha: Vec<u8> },
    /// Compressed rows of pixels.
    Pixels {
        size: [u16; 2],
        format: swf::BitmapFormat,
        has_alpha: bool,
        bytes: Vec<u8>,
    },
}

impl Picture {
    /// Width and height in pixels. `None` for a file of a kind that is not read.
    pub fn size(&self) -> Option<[u16; 2]> {
        match self {
            Self::File { bytes, .. } => {
                let bytes = raster::swf_jpeg(bytes);
                let reader = image::ImageReader::new(std::io::Cursor::new(bytes));
                let (width, height) = reader.with_guessed_format().ok()?.into_dimensions().ok()?;
                Some([u16::try_from(width).ok()?, u16::try_from(height).ok()?])
            }
            Self::Pixels { size, .. } => Some(*size),
        }
    }
}

/// What a button shows in each of its states.
#[derive(Debug, Clone, PartialEq)]
pub struct Button {
    /// The states of each thing: up, under the cursor, pressed, and the area that counts as it.
    pub shows: Vec<([bool; 4], Place)>,
    pub has_script: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Shape(Shape),
    /// A shape that turns into another one.
    Morph(Box<[Shape; 2]>),
    Picture(Picture),
    Face(Face),
    /// Text that never changes.
    Lines {
        matrix: Matrix,
        lines: Vec<Line>,
    },
    Field(Field),
    Button(Button),
    Clip(Timeline),
}

/// Parts that come from another movie, by their numbers here and their names there.
#[derive(Debug, Clone, PartialEq)]
pub struct Import {
    pub movie: String,
    pub parts: Vec<(PartId, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Movie {
    pub stage: Box2,
    pub frames_per_second: f32,
    pub background: Option<Colour>,
    pub parts: BTreeMap<PartId, Part>,
    /// The parts that other movies and scripts know by name.
    pub names: BTreeMap<String, PartId>,
    pub imports: Vec<Import>,
    /// How a clip stretches: the middle of it grows and the borders do not.
    pub middles: BTreeMap<PartId, Box2>,
    pub main: Timeline,
    /// Kinds of data that are not read, with how often they came.
    pub unread: BTreeMap<String, usize>,
}

impl Movie {
    pub fn read(bytes: &[u8]) -> Result<Self, Error> {
        let data = swf::decompress_swf(bytes)?;
        let swf = swf::parse_swf(&data)?;
        let words = swf::SwfStr::encoding_for_version(swf.header.version());
        let mut movie = Self {
            stage: bounds(swf.header.stage_size()),
            frames_per_second: swf.header.frame_rate().to_f32(),
            background: swf.header.background_color().map(colour),
            parts: BTreeMap::new(),
            names: BTreeMap::new(),
            imports: Vec::new(),
            middles: BTreeMap::new(),
            main: Timeline::default(),
            unread: BTreeMap::new(),
        };
        // All pictures of the oldest kind share the first part of their files.
        let mut tables: &[u8] = &[];
        for tag in &swf.tags {
            movie.define(tag, words, &mut tables);
        }
        movie.main = timeline::read(&swf.tags, swf.header.version(), words, &mut movie.unread);
        Ok(movie)
    }

    fn define<'a>(
        &mut self,
        tag: &swf::Tag<'a>,
        words: &'static swf::Encoding,
        tables: &mut &'a [u8],
    ) {
        use swf::Tag;
        let text = |text: &swf::SwfStr| text.to_str_lossy(words).into_owned();
        let (id, part) = match tag {
            Tag::DefineShape(from) => (from.id, Part::Shape(shape::read(from))),
            Tag::DefineMorphShape(from) => {
                let both = [&from.start, &from.end].map(shape::read_morph);
                (from.id, Part::Morph(Box::new(both)))
            }
            Tag::JpegTables(shared) => {
                *tables = shared;
                return;
            }
            Tag::DefineBits { id, jpeg_data } => {
                let bytes = [*tables, *jpeg_data].concat();
                let alpha = Vec::new();
                (*id, Part::Picture(Picture::File { bytes, alpha }))
            }
            Tag::DefineBitsJpeg2 { id, jpeg_data } => {
                let (bytes, alpha) = (jpeg_data.to_vec(), Vec::new());
                (*id, Part::Picture(Picture::File { bytes, alpha }))
            }
            Tag::DefineBitsJpeg3(from) => {
                let (bytes, alpha) = (from.data.to_vec(), from.alpha_data.to_vec());
                (from.id, Part::Picture(Picture::File { bytes, alpha }))
            }
            Tag::DefineBitsLossless(from) => {
                let pixels = Picture::Pixels {
                    size: [from.width, from.height],
                    format: from.format,
                    has_alpha: from.version > 1,
                    bytes: from.data.to_vec(),
                };
                (from.id, Part::Picture(pixels))
            }
            Tag::DefineFont2(from) => (from.id, Part::Face(text::face(from, words))),
            Tag::DefineText(from) | Tag::DefineText2(from) => {
                let lines = Part::Lines {
                    matrix: matrix(&from.matrix),
                    lines: text::lines(from),
                };
                (from.id, lines)
            }
            Tag::DefineEditText(from) => (from.id(), Part::Field(text::field(from, words))),
            Tag::DefineButton(from) | Tag::DefineButton2(from) => {
                (from.id, Part::Button(timeline::button(from)))
            }
            Tag::DefineSprite(from) => {
                // The version only decides how scripts are read, and the same rules hold for all.
                let clip = timeline::read(&from.tags, 8, words, &mut self.unread);
                (from.id, Part::Clip(clip))
            }
            Tag::ExportAssets(list) => {
                let names = list.iter().map(|asset| (text(asset.name), asset.id));
                self.names.extend(names);
                return;
            }
            Tag::ImportAssets { url, imports } => {
                let parts = imports.iter().map(|asset| (asset.id, text(asset.name)));
                self.imports.push(Import {
                    movie: text(url),
                    parts: parts.collect(),
                });
                return;
            }
            Tag::DefineScalingGrid { id, splitter_rect } => {
                self.middles.insert(*id, bounds(splitter_rect));
                return;
            }
            // The timeline reads these.
            Tag::ShowFrame
            | Tag::End
            | Tag::PlaceObject(_)
            | Tag::RemoveObject(_)
            | Tag::FrameLabel(_)
            | Tag::DoAction(_) => return,
            // Hints for small letters, a colour that the header has already, and words for people.
            Tag::DefineFontAlignZones { .. }
            | Tag::CsmTextSettings(_)
            | Tag::DefineFontName { .. }
            | Tag::SetBackgroundColor(_)
            | Tag::FileAttributes(_)
            | Tag::Metadata(_)
            | Tag::ProductInfo(_)
            | Tag::Protect(_) => return,
            other => {
                *self.unread.entry(kind(other)).or_default() += 1;
                return;
            }
        };
        self.parts.insert(id, part);
    }
}

/// What a kind of data is called.
fn kind(tag: &swf::Tag<'_>) -> String {
    if let swf::Tag::Unknown { tag_code, .. } = tag {
        return format!("number {tag_code}");
    }
    let all = format!("{tag:?}");
    let end = all.find(|letter: char| !letter.is_alphanumeric());
    all[..end.unwrap_or(all.len())].to_owned()
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "a stage is a few thousand pixels wide"
)]
fn pixels(twips: swf::Twips) -> f32 {
    twips.to_pixels() as f32
}

fn point(point: swf::Point<swf::Twips>) -> Point {
    [pixels(point.x), pixels(point.y)]
}

fn bounds(from: &swf::Rectangle<swf::Twips>) -> Box2 {
    if !from.is_valid() {
        return Box2::default();
    }
    Box2 {
        min: [pixels(from.x_min), pixels(from.y_min)],
        max: [pixels(from.x_max), pixels(from.y_max)],
    }
}

fn matrix(from: &swf::Matrix) -> Matrix {
    let [a, b, c, d] = [from.a, from.b, from.c, from.d].map(swf::Fixed16::to_f32);
    Matrix([a, b, c, d, pixels(from.tx), pixels(from.ty)])
}

fn colour(from: swf::Color) -> Colour {
    [from.r, from.g, from.b, from.a].map(|value| f32::from(value) / 255.0)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod player_tests;

#[cfg(test)]
mod raster_tests;
