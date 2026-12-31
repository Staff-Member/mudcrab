//! Turns a font of the game's interface movies into a TrueType file.
//!
//! The interface draws text with outlines stored in `DefineFont3` tags of SWF movies such as
//! `interface/fonts_en.swf`; `interface/fontconfig.txt` says which font an interface name such as
//! `$EverywhereMediumFont` stands for. Both formats use quadratic curves, so the outlines carry
//! over exactly, apart from a halving of the unit that TrueType's limits ask for.
//!
//! Format: the public SWF File Format Specification, version 19 (chapters "Fonts and Text" and
//! "Shapes"), and the OpenType specification for the tables written here.

use color_eyre::{
    Result,
    eyre::{ensure, eyre},
};
use std::{collections::BTreeMap, io::Read};

/// Units per em written to the TrueType file. `DefineFont3` outlines have 20,480.
const UNITS_PER_EM: u16 = 10_240;
/// SWF outline units per written unit.
const SWF_UNITS: i32 = 2;
/// The largest movie read: the game's own font movies stay under 16 MiB.
const MAX_MOVIE_BYTES: u64 = 64 * 1024 * 1024;

const DEFINE_FONT_3: u16 = 75;

/// Which font of the font movies an interface name stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FontChoice {
    pub family: String,
    pub bold: bool,
}

/// Finds `map "<alias>" = "<family>" <style>` in `fontconfig.txt`.
pub(crate) fn font_choice(fontconfig: &str, alias: &str) -> Option<FontChoice> {
    fontconfig.lines().find_map(|line| {
        let mut parts = line.trim().strip_prefix("map")?.split('"');
        let (_, name, _, family, style) = (
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
        );
        (name == alias).then(|| FontChoice {
            family: family.to_owned(),
            bold: style.trim().eq_ignore_ascii_case("bold"),
        })
    })
}

/// Reads `choice` from a font movie and writes it as a TrueType font.
pub(crate) fn true_type_from_movie(movie: &[u8], choice: &FontChoice) -> Result<Vec<u8>> {
    let body = movie_body(movie)?;
    let mut reader = Reader::new(&body);
    // The frame rectangle, the frame rate and the frame count.
    let bits = reader.bits(5)?;
    reader.skip_bits(4 * bits as usize)?;
    reader.align();
    reader.take(4)?;
    loop {
        let header = reader.u16()?;
        let length = match header & 0x3f {
            0x3f => reader.u32()?,
            short => u32::from(short),
        };
        let tag = reader.take(usize::try_from(length)?)?;
        match header >> 6 {
            0 => break,
            DEFINE_FONT_3 => {
                if let Some(font) = Font::read(tag, choice)? {
                    return font.write();
                }
            }
            _ => {}
        }
    }
    Err(eyre!(
        "the movie has no {} font \"{}\"",
        if choice.bold { "bold" } else { "regular" },
        choice.family
    ))
}

fn movie_body(movie: &[u8]) -> Result<Vec<u8>> {
    let (header, body) = movie
        .split_at_checked(8)
        .ok_or_else(|| eyre!("truncated movie header"))?;
    match &header[..3] {
        b"FWS" | b"GFX" => Ok(body.to_vec()),
        b"CWS" | b"CFX" => {
            let mut bytes = Vec::new();
            flate2::read::ZlibDecoder::new(body)
                .take(MAX_MOVIE_BYTES)
                .read_to_end(&mut bytes)?;
            Ok(bytes)
        }
        other => Err(eyre!("unsupported movie signature {other:?}")),
    }
}

/// Little-endian bytes and big-endian bit fields, as SWF mixes them.
struct Reader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    fn at(data: &'a [u8], byte: usize) -> Self {
        Self {
            data,
            bit: byte * 8,
        }
    }

    fn align(&mut self) {
        self.bit = self.bit.next_multiple_of(8);
    }

    fn skip_bits(&mut self, count: usize) -> Result<()> {
        self.bit += count;
        ensure!(self.bit <= self.data.len() * 8, "truncated movie");
        Ok(())
    }

    fn bits(&mut self, count: u32) -> Result<u32> {
        let mut value = 0;
        for _ in 0..count {
            let byte = self
                .data
                .get(self.bit / 8)
                .ok_or_else(|| eyre!("truncated movie"))?;
            value = value << 1 | u32::from(byte >> (7 - self.bit % 8) & 1);
            self.bit += 1;
        }
        Ok(value)
    }

    fn signed_bits(&mut self, count: u32) -> Result<i32> {
        let value = i64::from(self.bits(count)?);
        let negative = count > 0 && value >> (count - 1) & 1 == 1;
        Ok(i32::try_from(if negative {
            value - (1 << count)
        } else {
            value
        })?)
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        self.align();
        let start = self.bit / 8;
        let bytes = start
            .checked_add(count)
            .and_then(|end| self.data.get(start..end))
            .ok_or_else(|| eyre!("truncated movie"))?;
        self.bit += count * 8;
        Ok(bytes)
    }

    fn u16(&mut self) -> Result<u16> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn i16(&mut self) -> Result<i16> {
        Ok(self.u16()?.cast_signed())
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from(self.u16()?) | u32::from(self.u16()?) << 16)
    }
}

/// One outline point in written units, y up. A point off the curve controls it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Point {
    x: i16,
    y: i16,
    on_curve: bool,
}

type Contour = Vec<Point>;

struct Glyph {
    advance: u16,
    contours: Vec<Contour>,
}

struct Font {
    family: String,
    bold: bool,
    ascent: i16,
    descent: i16,
    line_gap: i16,
    glyphs: BTreeMap<u16, Glyph>,
}

impl Font {
    /// `None` when the tag holds another font than `choice`.
    fn read(tag: &[u8], choice: &FontChoice) -> Result<Option<Self>> {
        let mut reader = Reader::new(tag);
        reader.take(2)?; // character id
        let flags = reader.take(1)?[0];
        reader.take(1)?; // language
        let name_length = usize::from(reader.take(1)?[0]);
        let name = reader.take(name_length)?;
        let name = String::from_utf8_lossy(name.strip_suffix(b"\0").unwrap_or(name)).into_owned();
        let bold = flags & 1 != 0;
        if name != choice.family || bold != choice.bold {
            return Ok(None);
        }
        ensure!(flags & 0x80 != 0, "font \"{name}\" has no layout");
        let wide_offsets = flags & 0x08 != 0;
        let count = usize::from(reader.u16()?);
        // Offsets count from the start of the offset table. The last one is the code table's.
        let table = reader.bit / 8;
        let mut offsets = Vec::with_capacity(count + 1);
        for _ in 0..=count {
            offsets.push(if wide_offsets {
                usize::try_from(reader.u32()?)?
            } else {
                usize::from(reader.u16()?)
            });
        }
        let codes_at = offsets.pop().ok_or_else(|| eyre!("no code table"))?;
        let mut reader = Reader::at(tag, table + codes_at);
        let codes = (0..count)
            .map(|_| reader.u16())
            .collect::<Result<Vec<_>>>()?;
        let ascent = unit(i32::from(reader.u16()?))?;
        let descent = unit(i32::from(reader.u16()?))?;
        let line_gap = unit(i32::from(reader.i16()?))?;
        let mut glyphs = BTreeMap::new();
        for (code, offset) in codes.into_iter().zip(offsets) {
            let advance = u16::try_from(unit(i32::from(reader.i16()?))?.max(0))?;
            let contours = contours(&mut Reader::at(tag, table + offset))?;
            // 0xFFFF ends a TrueType character map.
            if code != u16::MAX {
                glyphs.insert(code, Glyph { advance, contours });
            }
        }
        Ok(Some(Self {
            family: name,
            bold,
            ascent,
            descent,
            line_gap,
            glyphs,
        }))
    }

    fn write(&self) -> Result<Vec<u8>> {
        // Glyph 0 stands for a missing character; it is empty, as wide as a space.
        let missing = Glyph {
            advance: self
                .glyphs
                .get(&u16::from(b' '))
                .map_or(UNITS_PER_EM / 4, |space| space.advance),
            contours: Vec::new(),
        };
        let glyphs: Vec<&Glyph> = std::iter::once(&missing)
            .chain(self.glyphs.values())
            .collect();
        let count = u16::try_from(glyphs.len())?;

        let mut glyf = Vec::new();
        let mut loca = Vec::new();
        let mut hmtx = Vec::new();
        let mut font_box: Option<[i16; 4]> = None;
        let (mut most_points, mut most_contours, mut widest) = (0, 0, 0);
        for glyph in &glyphs {
            push(&mut loca, u32::try_from(glyf.len())?.to_be_bytes());
            let glyph_box = bounds(glyph.contours.iter().flatten());
            push(&mut hmtx, glyph.advance.to_be_bytes());
            push(&mut hmtx, glyph_box.map_or(0, |b| b[0]).to_be_bytes());
            widest = widest.max(glyph.advance);
            if let Some(glyph_box) = glyph_box {
                write_outline(&mut glyf, &glyph.contours, glyph_box)?;
                most_points = most_points.max(glyph.contours.iter().map(Vec::len).sum());
                most_contours = most_contours.max(glyph.contours.len());
                font_box = Some(font_box.map_or(glyph_box, |all| {
                    [
                        all[0].min(glyph_box[0]),
                        all[1].min(glyph_box[1]),
                        all[2].max(glyph_box[2]),
                        all[3].max(glyph_box[3]),
                    ]
                }));
            }
        }
        push(&mut loca, u32::try_from(glyf.len())?.to_be_bytes());
        let font_box = font_box.ok_or_else(|| eyre!("font \"{}\" has no outlines", self.family))?;
        let descent = self
            .descent
            .checked_neg()
            .ok_or_else(|| eyre!("bad descent"))?;
        let mac_style = u16::from(self.bold);

        let mut head = Vec::new();
        push(&mut head, 0x0001_0000_u32.to_be_bytes()); // version
        push(&mut head, 0x0001_0000_u32.to_be_bytes()); // revision
        push(&mut head, 0_u32.to_be_bytes()); // checksum adjustment, set below
        push(&mut head, 0x5F0F_3CF5_u32.to_be_bytes()); // magic
        push(&mut head, 3_u16.to_be_bytes()); // baseline at y=0, left bearing at x=0
        push(&mut head, UNITS_PER_EM.to_be_bytes());
        push(&mut head, [0; 16]); // no dates, so the output depends on the input only
        for edge in font_box {
            push(&mut head, edge.to_be_bytes());
        }
        push(&mut head, mac_style.to_be_bytes());
        push(&mut head, 8_u16.to_be_bytes()); // smallest readable size
        push(&mut head, 2_i16.to_be_bytes()); // left to right
        push(&mut head, 1_i16.to_be_bytes()); // long `loca` offsets
        push(&mut head, 0_i16.to_be_bytes());

        let mut hhea = Vec::new();
        push(&mut hhea, 0x0001_0000_u32.to_be_bytes());
        push(&mut hhea, self.ascent.to_be_bytes());
        push(&mut hhea, descent.to_be_bytes());
        push(&mut hhea, self.line_gap.to_be_bytes());
        push(&mut hhea, widest.to_be_bytes());
        push(&mut hhea, [0; 6]); // smallest bearings and largest extent: informative only
        push(&mut hhea, 1_i16.to_be_bytes()); // upright caret
        push(&mut hhea, [0; 14]);
        push(&mut hhea, count.to_be_bytes());

        let mut maxp = Vec::new();
        push(&mut maxp, 0x0001_0000_u32.to_be_bytes());
        push(&mut maxp, count.to_be_bytes());
        push(&mut maxp, u16::try_from(most_points)?.to_be_bytes());
        push(&mut maxp, u16::try_from(most_contours)?.to_be_bytes());
        push(&mut maxp, [0; 4]); // no composite glyphs
        push(&mut maxp, 2_u16.to_be_bytes()); // zones
        push(&mut maxp, [0; 16]); // no instructions

        let mut tables = [
            (*b"OS/2", self.os2(&glyphs, descent)?),
            (*b"cmap", self.character_map()?),
            (*b"glyf", glyf),
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"hmtx", hmtx),
            (*b"loca", loca),
            (*b"maxp", maxp),
            (*b"name", self.names()?),
            (*b"post", post()),
        ];
        assemble(&mut tables)
    }

    fn os2(&self, glyphs: &[&Glyph], descent: i16) -> Result<Vec<u8>> {
        let total: u64 = glyphs.iter().map(|glyph| u64::from(glyph.advance)).sum();
        let average = i16::try_from(total / u64::try_from(glyphs.len())?)?;
        let first = self.glyphs.keys().next().copied().unwrap_or(0);
        let last = self.glyphs.keys().next_back().copied().unwrap_or(0);
        let mut table = Vec::new();
        push(&mut table, 4_u16.to_be_bytes());
        push(&mut table, average.to_be_bytes());
        push(
            &mut table,
            if self.bold { 700_u16 } else { 400 }.to_be_bytes(),
        );
        push(&mut table, 5_u16.to_be_bytes()); // width class
        push(&mut table, [0; 2]); // embedding
        push(&mut table, [0; 22]); // sub- and superscript, strikeout, family class
        push(&mut table, [0; 10]); // classification
        push(&mut table, [0; 16]); // Unicode ranges
        push(&mut table, *b"    ");
        push(
            &mut table,
            if self.bold { 0x20_u16 } else { 0x40 }.to_be_bytes(),
        );
        push(&mut table, first.to_be_bytes());
        push(&mut table, last.to_be_bytes());
        push(&mut table, self.ascent.to_be_bytes());
        push(&mut table, descent.to_be_bytes());
        push(&mut table, self.line_gap.to_be_bytes());
        push(&mut table, self.ascent.unsigned_abs().to_be_bytes());
        push(&mut table, self.descent.unsigned_abs().to_be_bytes());
        push(&mut table, [0; 8]); // code pages
        push(&mut table, [0; 4]); // x and capital height
        push(&mut table, [0; 6]); // default and break characters, context
        Ok(table)
    }

    /// One segment for each run of consecutive characters: glyph numbers follow the character order.
    fn character_map(&self) -> Result<Vec<u8>> {
        // The first and last character of each run, and what turns a character into its glyph.
        let mut runs: Vec<(u16, u16, u16)> = Vec::new();
        for (glyph, &code) in (1_u16..).zip(self.glyphs.keys()) {
            let delta = glyph.wrapping_sub(code);
            match runs.last_mut() {
                // Glyph numbers have no gaps, so an equal delta means the next character.
                Some((_, last, of_run)) if *of_run == delta => *last = code,
                _ => runs.push((code, code, delta)),
            }
        }
        runs.push((u16::MAX, u16::MAX, 1));
        let segments = u16::try_from(runs.len())?;
        let power = segments.ilog2();
        let search = 2 << power;
        let mut starts = Vec::new();
        let mut ends = Vec::new();
        let mut deltas = Vec::new();
        for (first, last, delta) in runs {
            push(&mut starts, first.to_be_bytes());
            push(&mut ends, last.to_be_bytes());
            push(&mut deltas, delta.to_be_bytes());
        }

        let mut table = Vec::new();
        push(&mut table, [0, 0, 0, 1]); // version, one encoding
        push(&mut table, [0, 3, 0, 1]); // Windows, Unicode BMP
        push(&mut table, 12_u32.to_be_bytes());
        push(&mut table, 4_u16.to_be_bytes());
        let length = 16 + 8 * u32::from(segments);
        push(&mut table, u16::try_from(length)?.to_be_bytes());
        push(&mut table, [0; 2]);
        push(&mut table, (2 * segments).to_be_bytes());
        push(&mut table, u16::try_from(search)?.to_be_bytes());
        push(&mut table, u16::try_from(power)?.to_be_bytes());
        push(
            &mut table,
            (2 * segments - u16::try_from(search)?).to_be_bytes(),
        );
        table.extend_from_slice(&ends);
        push(&mut table, [0; 2]);
        table.extend_from_slice(&starts);
        table.extend_from_slice(&deltas);
        table.resize(table.len() + 2 * usize::from(segments), 0); // no glyph index array
        Ok(table)
    }

    fn names(&self) -> Result<Vec<u8>> {
        let style = if self.bold { "Bold" } else { "Regular" };
        let full = format!("{} {style}", self.family);
        let post_script = full.replace(' ', "-");
        let mut records = Vec::new();
        let mut text = Vec::new();
        let names = [
            (1, &*self.family),
            (2, style),
            (4, &full),
            (6, &post_script),
        ];
        for (id, value) in names {
            let start = text.len();
            for unit in value.encode_utf16() {
                push(&mut text, unit.to_be_bytes());
            }
            for field in [3, 1, 0x409, id] {
                push(&mut records, u16::to_be_bytes(field));
            }
            push(
                &mut records,
                u16::try_from(text.len() - start)?.to_be_bytes(),
            );
            push(&mut records, u16::try_from(start)?.to_be_bytes());
        }
        let mut table = Vec::new();
        push(&mut table, [0; 2]);
        push(&mut table, u16::try_from(names.len())?.to_be_bytes());
        push(&mut table, u16::try_from(6 + records.len())?.to_be_bytes());
        table.extend_from_slice(&records);
        table.extend_from_slice(&text);
        Ok(table)
    }
}

fn post() -> Vec<u8> {
    let mut table = Vec::new();
    push(&mut table, 0x0003_0000_u32.to_be_bytes()); // no glyph names
    push(&mut table, [0; 28]);
    table
}

fn push<const N: usize>(table: &mut Vec<u8>, bytes: [u8; N]) {
    table.extend_from_slice(&bytes);
}

/// SWF outline units to written units.
fn unit(value: i32) -> Result<i16> {
    Ok(i16::try_from(value / SWF_UNITS)?)
}

/// Reads one `SHAPE`: a pen that jumps, draws lines, or draws quadratic curves.
fn contours(reader: &mut Reader) -> Result<Vec<Contour>> {
    let fill_bits = reader.bits(4)?;
    let line_bits = reader.bits(4)?;
    let mut contours: Vec<Contour> = Vec::new();
    let (mut x, mut y) = (0_i32, 0_i32);
    // SWF's y axis points down.
    let point = |x: i32, y: i32, on_curve: bool| -> Result<Point> {
        Ok(Point {
            x: unit(x)?,
            y: unit(-y)?,
            on_curve,
        })
    };
    loop {
        if reader.bits(1)? == 0 {
            let flags = reader.bits(5)?;
            if flags == 0 {
                break;
            }
            ensure!(flags & 0x10 == 0, "a glyph outline has its own styles");
            if flags & 1 != 0 {
                let bits = reader.bits(5)?;
                x = reader.signed_bits(bits)?;
                y = reader.signed_bits(bits)?;
                contours.push(vec![point(x, y, true)?]);
            }
            for (flag, bits) in [(2, fill_bits), (4, fill_bits), (8, line_bits)] {
                if flags & flag != 0 {
                    reader.bits(bits)?;
                }
            }
            continue;
        }
        let straight = reader.bits(1)? == 1;
        let bits = reader.bits(4)? + 2;
        if contours.is_empty() {
            contours.push(vec![point(x, y, true)?]);
        }
        let contour = contours
            .last_mut()
            .ok_or_else(|| eyre!("an outline without a start"))?;
        if straight {
            if reader.bits(1)? == 1 {
                x += reader.signed_bits(bits)?;
                y += reader.signed_bits(bits)?;
            } else if reader.bits(1)? == 1 {
                y += reader.signed_bits(bits)?;
            } else {
                x += reader.signed_bits(bits)?;
            }
        } else {
            x += reader.signed_bits(bits)?;
            y += reader.signed_bits(bits)?;
            contour.push(point(x, y, false)?);
            x += reader.signed_bits(bits)?;
            y += reader.signed_bits(bits)?;
        }
        contour.push(point(x, y, true)?);
    }
    for contour in &mut contours {
        // TrueType closes a contour by itself.
        if contour.len() > 1 && contour.first() == contour.last() {
            contour.pop();
        }
    }
    contours.retain(|contour| contour.len() > 2);
    Ok(contours)
}

/// The smallest x and y and the largest x and y, control points included.
fn bounds<'a>(points: impl Iterator<Item = &'a Point>) -> Option<[i16; 4]> {
    points.fold(None, |all, point| {
        let [left, bottom, right, top] = all.unwrap_or([point.x, point.y, point.x, point.y]);
        Some([
            left.min(point.x),
            bottom.min(point.y),
            right.max(point.x),
            top.max(point.y),
        ])
    })
}

fn write_outline(glyf: &mut Vec<u8>, contours: &[Contour], glyph_box: [i16; 4]) -> Result<()> {
    push(glyf, i16::try_from(contours.len())?.to_be_bytes());
    for edge in glyph_box {
        push(glyf, edge.to_be_bytes());
    }
    let mut end = 0;
    for contour in contours {
        end += contour.len();
        push(glyf, u16::try_from(end - 1)?.to_be_bytes());
    }
    push(glyf, [0; 2]); // no instructions
    let points = || contours.iter().flatten();
    glyf.extend(points().map(|point| u8::from(point.on_curve)));
    for axis in [|point: &Point| point.x, |point: &Point| point.y] {
        let mut last = 0;
        for value in points().map(axis) {
            let step = value
                .checked_sub(last)
                .ok_or_else(|| eyre!("an outline step is too long"))?;
            push(glyf, step.to_be_bytes());
            last = value;
        }
    }
    glyf.resize(glyf.len().next_multiple_of(4), 0);
    Ok(())
}

fn checksum(bytes: &[u8]) -> u32 {
    bytes.chunks(4).fold(0, |sum: u32, chunk| {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

/// Joins the tables, which are in tag order, and sets the checksum of the whole file.
fn assemble(tables: &mut [([u8; 4], Vec<u8>)]) -> Result<Vec<u8>> {
    let count = u16::try_from(tables.len())?;
    let power = count.ilog2();
    let search = u16::try_from(16 << power)?;
    let mut file = Vec::new();
    push(&mut file, 0x0001_0000_u32.to_be_bytes());
    push(&mut file, count.to_be_bytes());
    push(&mut file, search.to_be_bytes());
    push(&mut file, u16::try_from(power)?.to_be_bytes());
    push(&mut file, (16 * count - search).to_be_bytes());
    let mut offset = 12 + 16 * tables.len();
    let mut head_at = None;
    for (tag, table) in tables.iter() {
        if tag == b"head" {
            head_at = Some(offset);
        }
        push(&mut file, *tag);
        push(&mut file, checksum(table).to_be_bytes());
        push(&mut file, u32::try_from(offset)?.to_be_bytes());
        push(&mut file, u32::try_from(table.len())?.to_be_bytes());
        offset += table.len().next_multiple_of(4);
    }
    for (_, table) in tables.iter() {
        file.extend_from_slice(table);
        file.resize(file.len().next_multiple_of(4), 0);
    }
    let adjustment = 0xB1B0_AFBA_u32.wrapping_sub(checksum(&file)).to_be_bytes();
    let head_at = head_at.ok_or_else(|| eyre!("no head table"))?;
    file[head_at + 8..head_at + 12].copy_from_slice(&adjustment);
    Ok(file)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Writes big-endian bit fields.
    #[derive(Default)]
    struct Bits(Vec<bool>);

    impl Bits {
        fn put(mut self, count: u32, value: i32) -> Self {
            self.0
                .extend((0..count).rev().map(|bit| value >> bit & 1 == 1));
            self
        }

        fn bytes(self) -> Vec<u8> {
            self.0
                .chunks(8)
                .map(|bits| {
                    bits.iter()
                        .enumerate()
                        .fold(0, |byte, (at, bit)| byte | u8::from(*bit) << (7 - at))
                })
                .collect()
        }
    }

    /// A glyph 2,000 wide and 1,000 high, whose right side is one curve.
    fn outline() -> Vec<u8> {
        Bits::default()
            .put(4, 1)
            .put(4, 0)
            // Move to the baseline's origin and choose a fill.
            .put(6, 0b0_0_0_0_1_1)
            .put(5, 1)
            .put(1, 0)
            .put(1, 0)
            .put(1, 1)
            // Up: straight, 14 bits, vertical.
            .put(2, 0b11)
            .put(4, 12)
            .put(2, 0b01)
            .put(14, -1000)
            // Curve to the right end of the baseline.
            .put(2, 0b10)
            .put(4, 12)
            .put(14, 2000)
            .put(14, 0)
            .put(14, 0)
            .put(14, 1000)
            // Back along the baseline: straight, horizontal.
            .put(2, 0b11)
            .put(4, 12)
            .put(2, 0b00)
            .put(14, -2000)
            .put(6, 0)
            .bytes()
    }

    fn font_tag(name: &str, bold: bool) -> Vec<u8> {
        let empty = Bits::default().put(4, 1).put(4, 0).put(6, 0).bytes();
        let outline = outline();
        let mut tag = vec![7, 0, 0x84 | u8::from(bold), 1];
        tag.push(u8::try_from(name.len()).unwrap());
        tag.extend(name.as_bytes());
        tag.extend(2_u16.to_le_bytes());
        let first = 6;
        let second = first + empty.len();
        let codes = second + outline.len();
        for offset in [first, second, codes] {
            tag.extend(u16::try_from(offset).unwrap().to_le_bytes());
        }
        tag.extend(empty);
        tag.extend(outline);
        for value in *b" A" {
            tag.extend(u16::from(value).to_le_bytes());
        }
        for value in [16_000_u16, 4_000, 200, 3_000, 5_000] {
            tag.extend(value.to_le_bytes());
        }
        tag
    }

    /// An uncompressed movie with one regular and one bold font of the family `name`.
    pub(crate) fn movie(name: &str) -> Vec<u8> {
        let mut movie = b"FWS\x0f\0\0\0\0".to_vec();
        movie.extend([0, 0, 0, 1, 0]); // an empty frame rectangle, rate and count
        for bold in [true, false] {
            let tag = font_tag(name, bold);
            movie.extend((DEFINE_FONT_3 << 6 | 0x3f).to_le_bytes());
            movie.extend(u32::try_from(tag.len()).unwrap().to_le_bytes());
            movie.extend(tag);
        }
        movie.extend([0, 0]);
        movie
    }

    fn regular(family: &str) -> FontChoice {
        FontChoice {
            family: family.to_owned(),
            bold: false,
        }
    }

    fn table<'a>(font: &'a [u8], tag: &[u8; 4]) -> &'a [u8] {
        let long = |at: usize| {
            usize::try_from(u32::from_be_bytes(font[at..at + 4].try_into().unwrap())).unwrap()
        };
        let entry = (12..)
            .step_by(16)
            .take(10)
            .find(|at| &font[*at..at + 4] == tag)
            .unwrap();
        &font[long(entry + 8)..][..long(entry + 12)]
    }

    fn shorts(bytes: &[u8]) -> Vec<i16> {
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_be_bytes(*pair))
            .collect()
    }

    #[test]
    fn the_font_map_names_family_and_weight() {
        let config = "fontlib \"Interface\\fonts_en.swf\"\r\n\
            map \"$ConsoleFont\" = \"Arial\" Normal\r\n\
            map \"$EverywhereBoldFont\" = \"Futura Condensed\" Bold\r\n";
        assert_eq!(font_choice(config, "$ConsoleFont"), Some(regular("Arial")));
        assert!(font_choice(config, "$EverywhereBoldFont").unwrap().bold);
        assert_eq!(font_choice(config, "$Other"), None);
    }

    #[test]
    fn an_outline_keeps_its_points_with_y_up_at_half_the_units() {
        let contours = contours(&mut Reader::new(&outline())).unwrap();
        let point = |x, y, on_curve| Point { x, y, on_curve };
        assert_eq!(
            contours,
            [[
                point(0, 0, true),
                point(0, 500, true),
                point(1000, 500, false),
                point(1000, 0, true),
            ]]
        );
    }

    #[test]
    fn a_movie_font_becomes_a_true_type_font() {
        let font = true_type_from_movie(&movie("Narrow"), &regular("Narrow")).unwrap();
        assert_eq!(checksum(&font), 0xB1B0_AFBA, "the file's checksum is set");
        // Three glyphs: missing, space and A, with their widths and left bearings.
        assert_eq!(shorts(table(&font, b"hmtx")), [1500, 0, 1500, 0, 2500, 0]);
        assert_eq!(shorts(table(&font, b"maxp"))[2], 3);
        assert_eq!(shorts(&table(&font, b"hhea")[4..10]), [8000, -2000, 100]);
        // One contour, its box, its last point, no instructions.
        let glyf = table(&font, b"glyf");
        assert_eq!(shorts(&glyf[..14]), [1, 0, 0, 1000, 500, 3, 0]);
        assert_eq!(glyf[14..18], [1, 1, 0, 1]);
        assert_eq!(shorts(&glyf[18..34]), [0, 0, 1000, 0, 0, 500, 0, -500]);
        // The character map: 3 segments that lead to glyphs 1 and 2.
        let map = shorts(&table(&font, b"cmap")[12..]);
        assert_eq!(map[3], 6);
        assert_eq!(map[7..10], [32, 65, -1]);
        assert_eq!(map[14..17], [1 - 32, 2 - 65, 1]);
    }

    #[test]
    fn a_missing_font_and_a_broken_movie_are_errors() {
        let other = true_type_from_movie(&movie("Narrow"), &regular("Wide"));
        assert!(other.unwrap_err().to_string().contains("Wide"));
        let movie = movie("Narrow");
        for length in [0, 7, 12, 40, movie.len() / 2] {
            assert!(true_type_from_movie(&movie[..length], &regular("Narrow")).is_err());
        }
        assert!(true_type_from_movie(b"PNG\0\0\0\0\0", &regular("Narrow")).is_err());
    }
}
