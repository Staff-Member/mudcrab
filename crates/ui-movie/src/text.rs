//! Fonts and text.

use crate::{
    Box2, Colour, Library, Movie, Part, PartId, Point, bounds, colour, library::Found, pixels,
    shape,
};
use std::sync::Arc;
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

/// A letter in its place. `at` is where it begins on the base line.
#[derive(Debug, Clone)]
pub struct Letter {
    /// A font, or a picture that stands between letters.
    pub face: Found,
    pub glyph: usize,
    pub height: f32,
    /// For a picture only.
    pub width: f32,
    pub at: Point,
    pub colour: Colour,
}

/// Fixed text as letters.
pub fn letters_of(library: &Library, movie: &Arc<Movie>, lines: &[Line]) -> Vec<Letter> {
    let mut letters = Vec::new();
    for line in lines {
        let Some(face) = library.face(movie, line.face) else {
            continue;
        };
        let mut at = line.from;
        for (glyph, advance) in &line.glyphs {
            letters.push(Letter {
                face: face.clone(),
                glyph: *glyph as usize,
                height: line.height,
                width: 0.0,
                at,
                colour: line.colour,
            });
            at[0] += advance;
        }
    }
    letters
}

/// How a part of a text looks.
#[derive(Debug, Clone)]
struct Style {
    face: Option<Found>,
    height: f32,
    colour: Colour,
    align: Align,
    /// What is added after each letter, in pixels.
    spacing: f32,
    /// Whether pairs of letters move closer.
    has_pairs: bool,
    picture: Option<Shown>,
}

/// A picture between letters.
#[derive(Debug, Clone)]
struct Shown {
    what: Found,
    size: [f32; 2],
    /// How far it reaches below the base line.
    down: f32,
}

/// The free border around the text of a field, in pixels.
const BORDER: f32 = 2.0;

/// The letters of a field that says `words`, in the space of the field.
pub fn lay_out(library: &Library, movie: &Arc<Movie>, field: &Field, words: &str) -> Vec<Letter> {
    let by_name = || library.face_named(movie, field.face_name.as_deref()?);
    let face = field.face.and_then(|face| library.face(movie, face));
    let style = Style {
        face: face.or_else(by_name),
        height: field.height,
        colour: field.colour,
        align: field.align,
        spacing: 0.0,
        has_pairs: true,
        picture: None,
    };
    let spans = match field.is_html {
        true => marked(library, movie, words, &style),
        false => vec![(words.to_owned(), style)],
    };
    let width = field.bounds.max[0] - field.bounds.min[0];
    let room = width - 2.0 * BORDER - field.left - field.right;
    let mut page = Page {
        room,
        top: field.bounds.min[1] + BORDER,
        from: field.bounds.min[0] + BORDER + field.left,
        leading: field.leading,
        indent: field.indent,
        wraps: field.wraps && field.has_lines,
        row: Row::default(),
        letters: Vec::new(),
        is_first: true,
    };
    page.row.x = field.indent;
    for (words, style) in &spans {
        if let Some(picture) = &style.picture {
            page.picture(picture, style);
            continue;
        }
        for letter in library.words(words).chars() {
            match letter {
                '\r' | '\n' if !field.has_lines && !field.is_html => {}
                '\r' | '\n' => page.end(style, true),
                letter => page.letter(letter, style),
            }
        }
    }
    if let Some((_, style)) = spans.last()
        && !page.row.letters.is_empty()
    {
        page.end(style, true);
    }
    page.letters
}

#[derive(Default)]
struct Row {
    letters: Vec<Letter>,
    x: f32,
    /// Where the last blank was: how many letters came before it, and where it ended.
    blank: Option<(usize, f32, f32)>,
    align: Option<Align>,
    last: Option<u16>,
}

/// Fills rows from the top.
struct Page {
    room: f32,
    top: f32,
    from: f32,
    leading: f32,
    indent: f32,
    wraps: bool,
    row: Row,
    letters: Vec<Letter>,
    is_first: bool,
}

impl Page {
    fn picture(&mut self, picture: &Shown, style: &Style) {
        self.row.align.get_or_insert(style.align);
        self.row.last = None;
        let [width, height] = picture.size;
        self.row.letters.push(Letter {
            face: picture.what.clone(),
            glyph: 0,
            height,
            width,
            at: [self.row.x, picture.down],
            colour: [1.0; 4],
        });
        self.row.x += width;
    }

    fn letter(&mut self, letter: char, style: &Style) {
        let Some(found) = &style.face else { return };
        let Some(Part::Face(face)) = found.part() else {
            return;
        };
        let Ok(code) = u16::try_from(u32::from(letter)) else {
            return;
        };
        let Some(index) = face.glyphs.iter().position(|glyph| glyph.code == code) else {
            return;
        };
        self.row.align.get_or_insert(style.align);
        let last = self.row.last.filter(|_| style.has_pairs);
        let pair = last.map(|last| [last, code]);
        let pull = pair.and_then(|pair| face.kerning.iter().find(|(codes, _)| *codes == pair));
        self.row.x += pull.map_or(0.0, |(_, pull)| pull * style.height);
        let before = self.row.x;
        let advance = face.glyphs[index].advance * style.height + style.spacing;
        self.row.x += advance;
        self.row.last = Some(code);
        if letter == ' ' {
            self.row.blank = Some((self.row.letters.len(), before, self.row.x));
        }
        self.row.letters.push(Letter {
            face: found.clone(),
            glyph: index,
            height: style.height,
            width: 0.0,
            at: [before, 0.0],
            colour: style.colour,
        });
        if self.wraps && letter != ' ' && self.row.x > self.room {
            self.wrap(style);
        }
    }

    /// Takes the last word into the next row.
    fn wrap(&mut self, style: &Style) {
        let Some((count, width, next)) = self.row.blank.take() else {
            return;
        };
        let rest = self.row.letters.split_off(count);
        let (x, align, last) = (self.row.x, self.row.align, self.row.last);
        self.row.x = width;
        self.end(style, false);
        // The blank itself is at the end of the row and not seen.
        let mut rest: Vec<_> = rest.into_iter().skip(1).collect();
        for letter in &mut rest {
            letter.at[0] -= next;
        }
        self.row = Row {
            letters: rest,
            x: x - next,
            blank: None,
            align,
            last,
        };
    }

    /// Puts the row in its place.
    fn end(&mut self, style: &Style, is_paragraph: bool) {
        let row = std::mem::take(&mut self.row);
        let tallest = |of: fn(&Face) -> f32| {
            let each = row.letters.iter().filter_map(|letter| {
                let Some(Part::Face(face)) = letter.face.part() else {
                    return None;
                };
                Some(of(face) * letter.height)
            });
            let own = style.face.as_ref().and_then(Found::part);
            let own = match own {
                Some(Part::Face(face)) if row.letters.is_empty() => of(face) * style.height,
                _ => 0.0,
            };
            each.fold(own, f32::max)
        };
        let pictures = row.letters.iter().filter(|letter| letter.width > 0.0);
        let reach = pictures.fold([0.0_f32; 2], |[up, down], picture| {
            let low = picture.at[1];
            [up.max(picture.height - low), down.max(low)]
        });
        let ascent = tallest(|face| face.ascent).max(reach[0]);
        let descent = tallest(|face| face.descent).max(reach[1]);
        let free = (self.room - row.x).max(0.0);
        let shift = match row.align.unwrap_or(style.align) {
            Align::Left | Align::Justify => 0.0,
            Align::Center => free * 0.5,
            Align::Right => free,
        };
        if !self.is_first {
            self.top += self.leading;
        }
        self.is_first = false;
        let base = self.top + ascent;
        self.letters
            .extend(row.letters.into_iter().map(|letter| Letter {
                at: [self.from + shift + letter.at[0], base + letter.at[1]],
                ..letter
            }));
        self.top += ascent + descent;
        self.row.x = if is_paragraph { self.indent } else { 0.0 };
    }
}

fn say(spans: &mut Vec<(String, Style)>, words: &str, style: &Style) {
    if !words.is_empty() {
        spans.push((plain(words), style.clone()));
    }
}

/// Text with marks for its looks, as `<font face='$Bold' size='20' color='#FFFFFF'>` and
/// `<p align='center'>`. Other marks are left out.
fn marked(
    library: &Library,
    movie: &Arc<Movie>,
    words: &str,
    first: &Style,
) -> Vec<(String, Style)> {
    let mut spans: Vec<(String, Style)> = Vec::new();
    let mut styles = vec![(String::new(), first.clone())];
    let mut rest = words;
    while let Some(begin) = rest.find('<') {
        let Some(end) = rest[begin..].find('>') else {
            break;
        };
        let now = styles.last().map_or(first, |(_, style)| style).clone();
        say(&mut spans, &rest[..begin], &now);
        let mark = rest[begin + 1..begin + end].trim();
        rest = &rest[begin + end + 1..];
        let name = mark.split(|letter: char| letter.is_whitespace() || letter == '/');
        let name = name.clone().next().unwrap_or("").to_ascii_lowercase();
        if let Some(ended) = mark.strip_prefix('/') {
            let ended = ended.trim().to_ascii_lowercase();
            if ended == "p" && !rest.is_empty() {
                say(&mut spans, "\n", &now);
            }
            if let Some(at) = styles.iter().rposition(|(name, _)| *name == ended)
                && at > 0
            {
                styles.truncate(at);
            }
            continue;
        }
        if name == "img" {
            let picture = shown(library, movie, &mark[name.len()..]);
            spans.extend(picture.map(|picture| {
                let style = Style {
                    picture: Some(picture),
                    ..now
                };
                (String::new(), style)
            }));
            continue;
        }
        if name == "br" {
            say(&mut spans, "\n", &now);
            continue;
        }
        let mut style = now;
        for (key, value) in values(&mark[name.len()..]) {
            match key.as_str() {
                "face" => style.face = library.face_named(movie, value).or(style.face),
                "size" => style.height = value.parse().unwrap_or(style.height),
                "color" => {
                    let number = u32::from_str_radix(value.trim_start_matches('#'), 16);
                    if let Ok(number) = number {
                        let [_, r, g, b] = number.to_be_bytes().map(|part| f32::from(part) / 255.0);
                        style.colour = [r, g, b, style.colour[3]];
                    }
                }
                "letterspacing" => style.spacing = value.parse().unwrap_or(style.spacing),
                "kerning" => style.has_pairs = value != "0",
                "align" => {
                    style.align = match value.to_ascii_lowercase().as_str() {
                        "center" => Align::Center,
                        "right" => Align::Right,
                        "justify" => Align::Justify,
                        _ => Align::Left,
                    };
                }
                _ => {}
            }
        }
        if !mark.ends_with('/') {
            styles.push((name, style));
        }
    }
    let now = styles.last().map_or(first, |(_, style)| style).clone();
    say(&mut spans, rest, &now);
    spans
}

/// A picture as `<img src='E.png' width='32' height='32' vspace='-5'>` names it.
fn shown(library: &Library, movie: &Arc<Movie>, mark: &str) -> Option<Shown> {
    let values = values(mark);
    let value = |wanted: &str| {
        let found = values.iter().find(|(key, _)| key == wanted);
        found.map(|(_, value)| *value)
    };
    let number = |wanted: &str| value(wanted).and_then(|value| value.parse::<f32>().ok());
    let what = library.named(movie, value("src")?)?;
    let Some(Part::Picture(picture)) = what.part() else {
        return None;
    };
    let own = picture.size()?.map(f32::from);
    let width = number("width");
    let height = number("height");
    let size = [
        width.or(height.map(|height| height * own[0] / own[1])),
        height.or(width.map(|width| width * own[1] / own[0])),
    ];
    Some(Shown {
        what,
        size: [size[0].unwrap_or(own[0]), size[1].unwrap_or(own[1])],
        down: number("vspace").map_or(0.0, |space| -space),
    })
}

/// The pairs of a mark, as in `a='1' b="2"`.
fn values(mark: &str) -> Vec<(String, &str)> {
    let mut values = Vec::new();
    let mut rest = mark;
    while let Some((key, after)) = rest.split_once('=') {
        let after = after.trim_start();
        let Some(quote) = after
            .chars()
            .next()
            .filter(|first| matches!(first, '"' | '\''))
        else {
            break;
        };
        let Some((value, next)) = after[1..].split_once(quote) else {
            break;
        };
        values.push((key.trim().to_ascii_lowercase(), value));
        rest = next;
    }
    values
}

fn plain(words: &str) -> String {
    let marks = [
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&apos;", "'"),
    ];
    let mut words = words.replace("&nbsp;", "\u{a0}");
    for (mark, letter) in marks {
        words = words.replace(mark, letter);
    }
    words.replace("&amp;", "&")
}

impl Field {
    /// Words with the look that the movie gave its example text. What is in the words stays as
    /// it is, also where it looks like a mark.
    pub fn dressed(&self, words: &str) -> String {
        if !self.is_html {
            return words.to_owned();
        }
        let mut begin = self.text.as_str();
        let mut names = Vec::new();
        while let Some(mark) = begin.strip_prefix('<') {
            let Some((mark, rest)) = mark.split_once('>') else {
                break;
            };
            if mark.starts_with('/') {
                break;
            }
            names.push(mark.split_whitespace().next().unwrap_or(mark));
            begin = rest;
        }
        let begin = &self.text[..self.text.len() - begin.len()];
        let lines = words.lines().map(|line| {
            let line = line.replace('&', "&amp;").replace('<', "&lt;");
            let ends: String = (names.iter().rev())
                .map(|name| format!("</{name}>"))
                .collect();
            format!("{begin}{line}{ends}")
        });
        let lines: Vec<String> = lines.collect();
        // A paragraph ends its line by itself.
        let between = if names.contains(&"p") { "" } else { "<br>" };
        lines.join(between)
    }
}
