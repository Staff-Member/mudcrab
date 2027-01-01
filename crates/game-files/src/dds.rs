//! Hands a DDS texture to the engine's image loader.
//!
//! Skyrim's compressed blocks are what the graphics card reads, so they are copied as they are.
//! Only the layout around them changes: DDS stores one cube face's whole mip chain after another,
//! while the loader takes a KTX2 container, which stores each mip level with all its faces. The
//! container exists in memory only. Uncompressed pixels are written out as RGBA8, which every
//! graphics card reads; their values do not change.

use color_eyre::{
    Result,
    eyre::{bail, ensure, eyre},
};

/// The first four bytes of every DDS file.
pub const MAGIC: &[u8; 4] = b"DDS ";
const HEADER_LEN: usize = 128;
const DX10_HEADER_LEN: usize = 20;
/// The largest side Direct3D 11 accepts.
const MAX_SIDE: u32 = 16_384;

const PIXEL_ALPHA: u32 = 0x1;
const PIXEL_ALPHA_ONLY: u32 = 0x2;
const PIXEL_FOURCC: u32 = 0x4;
const PIXEL_RGB: u32 = 0x40;
const PIXEL_LUMINANCE: u32 = 0x2_0000;
const CAPS2_CUBEMAP: u32 = 0x200;
const CAPS2_ALL_FACES: u32 = 0xfc00;
const CAPS2_VOLUME: u32 = 0x20_0000;
const DX10_CUBE: u32 = 0x4;

/// The layout of one DDS file's pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pixels {
    /// Four-by-four blocks that the graphics card reads.
    Blocks(Block),
    /// Whole pixels of `bytes` bytes with one bit mask for each of red, green, blue and alpha.
    /// An empty alpha mask is opaque. `luminance` repeats the red channel in green and blue.
    Packed {
        bytes: usize,
        masks: [u32; 4],
        luminance: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    Bc1,
    Bc2,
    Bc3,
    Bc4,
    Bc4Signed,
    Bc5,
    Bc5Signed,
    Bc6Unsigned,
    Bc6Signed,
    Bc7,
}

impl Block {
    /// Bytes of four by four pixels.
    pub const fn bytes(self) -> usize {
        match self {
            Self::Bc1 | Self::Bc4 | Self::Bc4Signed => 8,
            _ => 16,
        }
    }

    /// Whether a color in these blocks can be read as sRGB. The other formats without an sRGB form
    /// hold signed or high-range values, which are not sRGB colors.
    const fn has_srgb_form(self) -> bool {
        !matches!(self, Self::Bc4 | Self::Bc5)
    }

    /// The Vulkan number of the linear format. The engine picks the sRGB view itself.
    const fn vulkan(self) -> u32 {
        match self {
            Self::Bc1 => 133,
            Self::Bc2 => 135,
            Self::Bc3 => 137,
            Self::Bc4 => 139,
            Self::Bc4Signed => 140,
            Self::Bc5 => 141,
            Self::Bc5Signed => 142,
            Self::Bc6Unsigned => 143,
            Self::Bc6Signed => 144,
            Self::Bc7 => 145,
        }
    }
}

const VULKAN_RGBA8: u32 = 37;

/// The size, layout and pixel format in a DDS header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub width: u32,
    pub height: u32,
    /// 1 for everything but a volume.
    pub depth: u32,
    pub mips: u32,
    /// 6 for a cube map, otherwise 1.
    pub faces: u32,
    pub pixels: Pixels,
    /// Bytes per row of the top level as the file states them, which many files get wrong.
    pitch: usize,
    data_start: usize,
}

impl Header {
    /// Reads the header alone; `bytes` may stop after it.
    pub fn read(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.starts_with(MAGIC), "not a DDS file");
        ensure!(bytes.len() >= HEADER_LEN, "DDS header is truncated");
        let word = |offset| u32_at(bytes, offset);
        let (height, width) = (word(12)?, word(16)?);
        let caps2 = word(112)?;
        let mut cube = caps2 & CAPS2_CUBEMAP != 0;
        let mut data_start = HEADER_LEN;
        let flags = word(80)?;
        let pixels = if flags & PIXEL_FOURCC != 0 && &bytes[84..88] == b"DX10" {
            data_start += DX10_HEADER_LEN;
            ensure!(bytes.len() >= data_start, "DDS DX10 header is truncated");
            let dx10_cube = word(136)? & DX10_CUBE != 0;
            ensure!(word(140)? <= 1, "DDS texture arrays are not supported");
            ensure!(
                dx10_cube || !cube || caps2 & CAPS2_ALL_FACES == CAPS2_ALL_FACES,
                "DDS cube map does not hold six faces"
            );
            cube |= dx10_cube;
            dxgi_pixels(word(128)?)?
        } else {
            ensure!(
                !cube || caps2 & CAPS2_ALL_FACES == CAPS2_ALL_FACES,
                "DDS cube map does not hold six faces"
            );
            header_pixels(bytes, flags)?
        };
        let depth = if caps2 & CAPS2_VOLUME != 0 {
            word(24)?.max(1)
        } else {
            1
        };
        ensure!(
            [width, height, depth]
                .iter()
                .all(|side| (1..=MAX_SIDE).contains(side)),
            "DDS size {width}x{height}x{depth} is outside 1 to {MAX_SIDE}"
        );
        ensure!(
            !cube || (depth == 1 && width == height),
            "DDS cube map faces are not square"
        );
        let mips = word(28)?.max(1);
        let most = u32::BITS - width.max(height).max(depth).leading_zeros();
        ensure!(
            mips <= most,
            "DDS declares {mips} mip levels; {width}x{height}x{depth} has at most {most}"
        );
        Ok(Self {
            width,
            height,
            depth,
            mips,
            faces: if cube { 6 } else { 1 },
            pixels,
            pitch: word(20)? as usize,
            data_start,
        })
    }

    /// The width, height and depth of a mip level.
    fn level(&self, mip: u32) -> (usize, usize, usize) {
        let side = |side: u32| (side >> mip).max(1) as usize;
        (side(self.width), side(self.height), side(self.depth))
    }

    /// The stored size of one face of a mip level.
    fn stored_bytes(&self, mip: u32, rows: Rows) -> usize {
        let (width, height, depth) = self.level(mip);
        depth
            * match self.pixels {
                Pixels::Blocks(block) => width.div_ceil(4) * height.div_ceil(4) * block.bytes(),
                Pixels::Packed { bytes, .. } => height * rows.stored(mip, width * bytes),
            }
    }

    /// The stored size of one face with all its mip levels.
    fn face_bytes(&self, rows: Rows) -> usize {
        (0..self.mips).map(|mip| self.stored_bytes(mip, rows)).sum()
    }

    /// How the rows of `stored` bytes of packed pixels are laid out.
    ///
    /// Most files have no space between rows. Some fill each row up to a multiple of four bytes,
    /// and some 32-bit files have a longer top level only. The stated pitch decides where it fits
    /// just one layout; otherwise the length of the data does. A pitch the data cannot fill is a
    /// wrong header, not a damaged picture.
    fn rows(&self, stored: usize) -> Rows {
        let Pixels::Packed { bytes, .. } = self.pixels else {
            return Rows::Tight;
        };
        let tight = self.width as usize * bytes;
        let aligned = tight.next_multiple_of(4);
        let fits = |rows| stored >= self.face_bytes(rows) * self.faces as usize;
        let longer = Rows::LongTop(self.pitch);
        if self.pitch > aligned && self.pitch.is_multiple_of(4) && bytes == 4 {
            // The size is multiplied only where it cannot exceed the data.
            let extra =
                (self.pitch - tight).checked_mul(self.height as usize * self.depth as usize);
            if extra.is_some_and(|extra| extra <= stored) && fits(longer) {
                return longer;
            }
        }
        if tight != aligned && self.pitch == tight {
            return Rows::Tight;
        }
        let exact = stored == self.face_bytes(Rows::Aligned) * self.faces as usize;
        if exact || (tight != aligned && self.pitch == aligned && fits(Rows::Aligned)) {
            return Rows::Aligned;
        }
        Rows::Tight
    }

    /// Whether the graphics card takes the stored blocks. It needs whole blocks at the top level.
    fn copies_blocks(&self) -> Option<Block> {
        match self.pixels {
            Pixels::Blocks(block)
                if self.width.is_multiple_of(4) && self.height.is_multiple_of(4) =>
            {
                Some(block)
            }
            _ => None,
        }
    }

    /// Bytes this texture takes on the graphics card.
    pub fn gpu_bytes(&self) -> u64 {
        (0..self.mips)
            .map(|mip| {
                let (width, height, depth) = self.level(mip);
                let face = match self.copies_blocks() {
                    Some(_) => self.stored_bytes(mip, Rows::Tight),
                    None => width * height * depth * 4,
                };
                face as u64 * u64::from(self.faces)
            })
            .sum()
    }
}

/// The space between the rows of packed pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rows {
    Tight,
    /// Every row fills a multiple of four bytes.
    Aligned,
    /// Rows of the top level take this many bytes; the others are tight.
    LongTop(usize),
}

impl Rows {
    /// The stored length of a row that holds `tight` bytes of pixels.
    fn stored(self, mip: u32, tight: usize) -> usize {
        match self {
            Self::Aligned => tight.next_multiple_of(4),
            Self::LongTop(pitch) if mip == 0 => pitch,
            _ => tight,
        }
    }
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32> {
    bytes
        .get(offset..offset + 4)
        // silent-ok: the range above always has four bytes.
        .and_then(|word| word.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| eyre!("DDS header is truncated"))
}

const RGBA_MASKS: [u32; 4] = [0xff, 0xff00, 0xff_0000, 0xff00_0000];
const BGRA_MASKS: [u32; 4] = [0xff_0000, 0xff00, 0xff, 0xff00_0000];

fn dxgi_pixels(format: u32) -> Result<Pixels> {
    let packed = |bytes, masks| Pixels::Packed {
        bytes,
        masks,
        luminance: false,
    };
    Ok(match format {
        27..=29 => packed(4, RGBA_MASKS),
        49 => packed(2, [0xff, 0xff00, 0, 0]),
        61 => packed(1, [0xff, 0, 0, 0]),
        65 => packed(1, [0, 0, 0, 0xff]),
        70..=72 => Pixels::Blocks(Block::Bc1),
        73..=75 => Pixels::Blocks(Block::Bc2),
        76..=78 => Pixels::Blocks(Block::Bc3),
        79 | 80 => Pixels::Blocks(Block::Bc4),
        81 => Pixels::Blocks(Block::Bc4Signed),
        82 | 83 => Pixels::Blocks(Block::Bc5),
        84 => Pixels::Blocks(Block::Bc5Signed),
        85 => packed(2, [0xf800, 0x7e0, 0x1f, 0]),
        86 => packed(2, [0x7c00, 0x3e0, 0x1f, 0x8000]),
        87 | 90 | 91 => packed(4, BGRA_MASKS),
        88 | 92 | 93 => packed(4, [0xff_0000, 0xff00, 0xff, 0]),
        94 | 95 => Pixels::Blocks(Block::Bc6Unsigned),
        96 => Pixels::Blocks(Block::Bc6Signed),
        97..=99 => Pixels::Blocks(Block::Bc7),
        115 => packed(2, [0xf00, 0xf0, 0xf, 0xf000]),
        _ => bail!("DDS pixel format {format} (DXGI) is not supported"),
    })
}

fn header_pixels(bytes: &[u8], flags: u32) -> Result<Pixels> {
    if flags & PIXEL_FOURCC != 0 {
        let code = &bytes[84..88];
        return Ok(Pixels::Blocks(match code {
            b"DXT1" => Block::Bc1,
            b"DXT2" | b"DXT3" => Block::Bc2,
            b"DXT4" | b"DXT5" => Block::Bc3,
            b"ATI1" | b"BC4U" => Block::Bc4,
            b"BC4S" => Block::Bc4Signed,
            b"ATI2" | b"BC5U" => Block::Bc5,
            b"BC5S" => Block::Bc5Signed,
            _ => bail!(
                "DDS pixel format {:?} is not supported",
                String::from_utf8_lossy(code)
            ),
        }));
    }
    let bits = u32_at(bytes, 88)?;
    ensure!(
        matches!(bits, 8 | 16 | 24 | 32),
        "DDS pixels of {bits} bits are not supported"
    );
    let mut masks = [0; 4];
    for (channel, mask) in masks.iter_mut().enumerate() {
        *mask = u32_at(bytes, 92 + channel * 4)?;
    }
    if flags & (PIXEL_ALPHA | PIXEL_ALPHA_ONLY) == 0 {
        masks[3] = 0;
    }
    let luminance = flags & PIXEL_LUMINANCE != 0;
    if flags & PIXEL_ALPHA_ONLY != 0 {
        masks = [0, 0, 0, if masks[3] == 0 { 0xff } else { masks[3] }];
    } else if luminance {
        (masks[1], masks[2]) = (0, 0);
        masks[0] = if masks[0] == 0 { 0xff } else { masks[0] };
    }
    ensure!(
        luminance || flags & (PIXEL_RGB | PIXEL_ALPHA_ONLY) != 0,
        "DDS pixel flags {flags:#x} are not supported"
    );
    Ok(Pixels::Packed {
        bytes: bits as usize / 8,
        masks,
        luminance,
    })
}

/// Lays the pixels of a DDS file out as a KTX2 container for the engine's image loader.
pub fn to_ktx2(bytes: &[u8]) -> Result<Vec<u8>> {
    lay_out(bytes, false)
}

/// Like [`to_ktx2`], for an image that a material uses as an sRGB color. BC4 and BC5 have no sRGB
/// form on the graphics card, so those images are unpacked.
pub fn to_color_ktx2(bytes: &[u8]) -> Result<Vec<u8>> {
    lay_out(bytes, true)
}

/// Whether [`to_color_ktx2`] unpacks blocks that [`to_ktx2`] copies.
pub fn unpacks_as_color(bytes: &[u8]) -> bool {
    Header::read(bytes)
        .is_ok_and(|header| matches!(header.copies_blocks(), Some(block) if !block.has_srgb_form()))
}

fn lay_out(bytes: &[u8], color: bool) -> Result<Vec<u8>> {
    let header = Header::read(bytes)?;
    let data = &bytes[header.data_start..];
    let rows = header.rows(data.len());
    let stride = header.face_bytes(rows);
    let needed = stride * header.faces as usize;
    ensure!(
        data.len() >= needed,
        "DDS pixels are truncated: {} of {needed} bytes",
        data.len()
    );
    let copies = header
        .copies_blocks()
        .filter(|block| !color || block.has_srgb_form());
    // The loader reads an uncompressed image one pixel tall as a one-dimensional texture, which no
    // material can use. Such an image gets a second, equal row, and a cube face, which has to stay
    // square, a second column too.
    let doubled = copies.is_none() && header.height == 1 && header.depth == 1;
    let wide = doubled && header.faces == 6;
    let height = if doubled { 2 } else { header.height };

    let pixels: usize = (0..header.mips)
        .map(|mip| {
            let (width, height, depth) = header.level(mip);
            width * height * depth
        })
        .sum();
    let gpu_bytes = match copies {
        Some(_) => needed,
        None => pixels * header.faces as usize * 4 * if doubled { 4 } else { 1 },
    };
    let mut out = Vec::with_capacity(1024 + gpu_bytes);
    out.extend_from_slice(b"\xABKTX 20\xBB\r\n\x1A\n");
    let index_start = 80;
    let descriptor_start = index_start + header.mips as usize * 24;
    let words = [
        copies.map_or(VULKAN_RGBA8, Block::vulkan),
        1,
        if wide { 2 } else { header.width },
        height,
        if header.depth > 1 { header.depth } else { 0 },
        0,
        header.faces,
        header.mips,
        0,
        // The descriptor says nothing the format above does not, so it holds only its own size.
        u32::try_from(descriptor_start)?,
        4,
    ];
    out.extend(words.iter().flat_map(|word| word.to_le_bytes()));
    out.resize(descriptor_start, 0);
    out.extend_from_slice(&4u32.to_le_bytes());
    out.resize(out.len().next_multiple_of(16), 0);

    let mut mip_start = 0;
    for mip in 0..header.mips {
        let stored = header.stored_bytes(mip, rows);
        let start = out.len();
        for face in 0..header.faces as usize {
            let from = face * stride + mip_start;
            let level = &data[from..from + stored];
            let written = out.len();
            match (copies, header.pixels) {
                (Some(_), _) => out.extend_from_slice(level),
                (None, Pixels::Blocks(block)) => {
                    let (width, height, depth) = header.level(mip);
                    for slice in level.chunks_exact(stored / depth) {
                        unpack_blocks(slice, block, width, height, &mut out)?;
                    }
                }
                (None, Pixels::Packed { bytes, .. }) => {
                    let tight = header.level(mip).0 * bytes;
                    let row = rows.stored(mip, tight);
                    if row == tight {
                        unpack_pixels(level, header.pixels, &mut out);
                    } else {
                        for row in level.chunks_exact(row) {
                            unpack_pixels(&row[..tight], header.pixels, &mut out);
                        }
                    }
                }
            }
            if wide {
                out.extend_from_within(written..);
            }
            if doubled && mip == 0 {
                out.extend_from_within(written..);
            }
        }
        let entry = index_start + mip as usize * 24;
        let len = (out.len() - start) as u64;
        out[entry..entry + 8].copy_from_slice(&(start as u64).to_le_bytes());
        out[entry + 8..entry + 16].copy_from_slice(&len.to_le_bytes());
        out[entry + 16..entry + 24].copy_from_slice(&len.to_le_bytes());
        mip_start += stored;
    }
    Ok(out)
}

fn unpack_pixels(level: &[u8], pixels: Pixels, out: &mut Vec<u8>) {
    let Pixels::Packed {
        bytes,
        masks,
        luminance,
    } = pixels
    else {
        return;
    };
    let opaque = masks[3] == 0;
    // The two layouts nearly every uncompressed Skyrim texture has.
    if masks[..3] == BGRA_MASKS[..3] && (opaque || masks[3] == BGRA_MASKS[3]) && !luminance {
        if bytes == 3 {
            out.extend(
                level
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .flat_map(|p| [p[2], p[1], p[0], 255]),
            );
            return;
        }
        if bytes == 4 {
            let floor = if opaque { 255 } else { 0 };
            out.extend(
                level
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[2], p[1], p[0], p[3] | floor]),
            );
            return;
        }
    }
    if bytes == 4 && masks == RGBA_MASKS && !luminance {
        out.extend_from_slice(level);
        return;
    }
    for pixel in level.chunks_exact(bytes) {
        let mut word = [0; 4];
        word[..bytes].copy_from_slice(pixel);
        let word = u32::from_le_bytes(word);
        let mut rgba = masks.map(|mask| channel(word, mask));
        if luminance {
            (rgba[1], rgba[2]) = (rgba[0], rgba[0]);
        }
        if opaque {
            rgba[3] = 255;
        }
        out.extend_from_slice(&rgba);
    }
}

/// One channel of a packed pixel, scaled to eight bits. An absent channel is zero.
fn channel(word: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let most = u64::from(mask >> shift);
    let value = u64::from((word & mask) >> shift);
    ((value * 255 + most / 2) / most) as u8
}

/// The pixels of one image that is stored in blocks, as four bytes each.
pub fn read_blocks(stored: &[u8], block: Block, width: usize, height: usize) -> Result<Vec<u8>> {
    let mut pixels = Vec::new();
    unpack_blocks(stored, block, width, height, &mut pixels)?;
    Ok(pixels)
}

/// Reads blocks into pixels, for the images whose sides the graphics card refuses as blocks.
fn unpack_blocks(
    slice: &[u8],
    block: Block,
    width: usize,
    height: usize,
    out: &mut Vec<u8>,
) -> Result<()> {
    let start = out.len();
    out.resize(start + width * height * 4, 255);
    let image = &mut out[start..];
    let columns = width.div_ceil(4);
    for (index, stored) in slice.chunks_exact(block.bytes()).enumerate() {
        let mut pixels = [255u8; 64];
        match block {
            Block::Bc1 => bcdec_rs::bc1(stored, &mut pixels, 16),
            Block::Bc2 => bcdec_rs::bc2(stored, &mut pixels, 16),
            Block::Bc3 => bcdec_rs::bc3(stored, &mut pixels, 16),
            Block::Bc7 => bcdec_rs::bc7(stored, &mut pixels, 16),
            Block::Bc4 => {
                let mut red = [0u8; 16];
                bcdec_rs::bc4(stored, &mut red, 4, false);
                for (pixel, red) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(red) {
                    pixel[..3].copy_from_slice(&[red, 0, 0]);
                }
            }
            Block::Bc5 => {
                let mut both = [0u8; 32];
                bcdec_rs::bc5(stored, &mut both, 8, false);
                for (pixel, both) in pixels
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(both.as_chunks::<2>().0.iter())
                {
                    pixel[..3].copy_from_slice(&[both[0], both[1], 0]);
                }
            }
            _ => bail!("{block:?} DDS image has sides that are not a multiple of four"),
        }
        let (left, top) = (index % columns * 4, index / columns * 4);
        for (row, pixels) in pixels.as_chunks::<16>().0.iter().enumerate() {
            let y = top + row;
            if y >= height {
                break;
            }
            let wide = (width - left).min(4) * 4;
            let at = (y * width + left) * 4;
            image[at..at + wide].copy_from_slice(&pixels[..wide]);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_strategies::{arbitrary_bytes, config, corrupted};
    use proptest::prelude::*;

    struct Fixture {
        size: [u32; 3],
        mips: u32,
        flags: u32,
        code: [u8; 4],
        bits: u32,
        masks: [u32; 4],
        caps2: u32,
    }

    impl Fixture {
        fn blocks(width: u32, height: u32, mips: u32, code: &[u8; 4]) -> Self {
            Self {
                size: [width, height, 0],
                mips,
                flags: PIXEL_FOURCC,
                code: *code,
                bits: 0,
                masks: [0; 4],
                caps2: 0,
            }
        }

        fn packed(width: u32, height: u32, bits: u32, flags: u32, masks: [u32; 4]) -> Self {
            Self {
                size: [width, height, 0],
                mips: 0,
                flags,
                code: [0; 4],
                bits,
                masks,
                caps2: 0,
            }
        }

        fn with(&self, data: &[u8]) -> Vec<u8> {
            let mut bytes = vec![0; HEADER_LEN];
            bytes[..4].copy_from_slice(MAGIC);
            let mut put = |offset: usize, value: u32| {
                bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            };
            put(4, 124);
            put(12, self.size[1]);
            put(16, self.size[0]);
            put(24, self.size[2]);
            put(28, self.mips);
            put(76, 32);
            put(80, self.flags);
            put(84, u32::from_le_bytes(self.code));
            put(88, self.bits);
            for (channel, mask) in self.masks.iter().enumerate() {
                put(92 + channel * 4, *mask);
            }
            put(112, self.caps2);
            bytes.extend_from_slice(data);
            bytes
        }
    }

    fn levels(ktx2: &[u8]) -> (ktx2::Header, Vec<Vec<u8>>) {
        let reader = ktx2::Reader::new(ktx2).unwrap();
        let levels = reader.levels().map(|level| level.data.to_vec()).collect();
        (reader.header(), levels)
    }

    fn numbered(len: usize) -> Vec<u8> {
        (0..len).map(|index| (index * 7 % 251) as u8).collect()
    }

    #[test]
    fn compressed_blocks_are_copied_level_by_level() {
        let data = numbered(32 + 8 + 8 + 8);
        let bytes = Fixture::blocks(8, 8, 4, b"DXT1").with(&data);
        let (header, levels) = levels(&to_ktx2(&bytes).unwrap());
        assert_eq!(header.format, Some(ktx2::Format::BC1_RGBA_UNORM_BLOCK));
        assert_eq!((header.pixel_width, header.pixel_height), (8, 8));
        assert_eq!(
            levels,
            [&data[..32], &data[32..40], &data[40..48], &data[48..]]
        );
        assert_eq!(Header::read(&bytes).unwrap().gpu_bytes(), 56);
    }

    /// DDS stores a face's whole chain at a time; the container stores a level's six faces.
    #[test]
    fn cube_faces_are_regrouped_by_level() {
        let mut fixture = Fixture::blocks(8, 8, 2, b"DXT1");
        fixture.caps2 = CAPS2_CUBEMAP | CAPS2_ALL_FACES;
        let data: Vec<u8> = (0..6u8)
            .flat_map(|face| [vec![face; 32], vec![face + 10; 8]].concat())
            .collect();
        let (header, levels) = levels(&to_ktx2(&fixture.with(&data)).unwrap());
        assert_eq!(header.face_count, 6);
        let expected = |len: usize, add: u8| -> Vec<u8> {
            (0..6u8).flat_map(|face| vec![face + add; len]).collect()
        };
        assert_eq!(levels, [expected(32, 0), expected(8, 10)]);

        fixture.caps2 = CAPS2_CUBEMAP | 0x400;
        assert!(to_ktx2(&fixture.with(&data)).is_err());
    }

    #[test]
    fn packed_pixels_become_rgba_without_changing_value() {
        let rgb = PIXEL_RGB;
        for (name, bits, flags, masks, stored, rgba) in [
            (
                "BGR",
                24,
                rgb,
                [0xff_0000, 0xff00, 0xff, 0],
                &[3u8, 2, 1, 6, 5, 4][..],
                [1u8, 2, 3, 255, 4, 5, 6, 255],
            ),
            (
                "BGRA",
                32,
                rgb | PIXEL_ALPHA,
                BGRA_MASKS,
                &[3, 2, 1, 9, 6, 5, 4, 8],
                [1, 2, 3, 9, 4, 5, 6, 8],
            ),
            (
                "BGRX",
                32,
                rgb,
                BGRA_MASKS,
                &[3, 2, 1, 0, 6, 5, 4, 0],
                [1, 2, 3, 255, 4, 5, 6, 255],
            ),
            (
                "RGBA",
                32,
                rgb | PIXEL_ALPHA,
                RGBA_MASKS,
                &[1, 2, 3, 9, 4, 5, 6, 8],
                [1, 2, 3, 9, 4, 5, 6, 8],
            ),
            (
                "RGBX",
                32,
                rgb,
                [0xff, 0xff00, 0xff_0000, 0],
                &[1, 2, 3, 0, 4, 5, 6, 0],
                [1, 2, 3, 255, 4, 5, 6, 255],
            ),
            (
                "565",
                16,
                rgb,
                [0xf800, 0x7e0, 0x1f, 0],
                &[0, 0xf8, 0x1f, 0],
                [255, 0, 0, 255, 0, 0, 255, 255],
            ),
            (
                "L8",
                8,
                PIXEL_LUMINANCE,
                [0xff, 0, 0, 0],
                &[7, 200],
                [7, 7, 7, 255, 200, 200, 200, 255],
            ),
            (
                "A8",
                8,
                PIXEL_ALPHA_ONLY,
                [0, 0, 0, 0xff],
                &[7, 200],
                [0, 0, 0, 7, 0, 0, 0, 200],
            ),
        ] {
            let stored = [stored, stored].concat();
            let bytes = Fixture::packed(2, 2, bits, flags, masks).with(&stored);
            let (header, levels) = levels(&to_ktx2(&bytes).unwrap());
            assert_eq!(header.format, Some(ktx2::Format::R8G8B8A8_UNORM), "{name}");
            assert_eq!(levels, [[rgba, rgba].concat()], "{name}");
        }
    }

    /// The graphics card refuses blocks for a 6x6 image, so its pixels are unpacked instead.
    #[test]
    fn sides_that_are_not_whole_blocks_are_unpacked() {
        // One solid red BC1 block, four times.
        let block = [0x00, 0xf8, 0, 0, 0, 0, 0, 0];
        let bytes = Fixture::blocks(6, 6, 1, b"DXT1").with(&block.repeat(4));
        let (header, levels) = levels(&to_ktx2(&bytes).unwrap());
        assert_eq!(header.format, Some(ktx2::Format::R8G8B8A8_UNORM));
        assert_eq!(levels, [[255, 0, 0, 255].repeat(36)]);
    }

    #[test]
    fn a_single_row_of_pixels_gets_a_second_row() {
        let bytes = Fixture::packed(2, 1, 8, PIXEL_LUMINANCE, [0xff, 0, 0, 0]).with(&[1, 2]);
        let (header, levels) = levels(&to_ktx2(&bytes).unwrap());
        assert_eq!(header.pixel_height, 2);
        assert_eq!(levels, [[1, 1, 1, 255, 2, 2, 2, 255].repeat(2)]);
    }

    #[test]
    fn missing_pixels_and_impossible_headers_are_errors() {
        let good = Fixture::blocks(8, 8, 1, b"DXT5");
        let data = numbered(64);
        assert!(to_ktx2(&good.with(&data)).is_ok());
        assert!(to_ktx2(&good.with(&[&data[..], b"tail"].concat())).is_ok());
        assert!(to_ktx2(&good.with(&data[..63])).is_err());
        assert!(to_ktx2(&Fixture::blocks(0, 8, 1, b"DXT5").with(&data)).is_err());
        assert!(to_ktx2(&Fixture::blocks(8, 8, 5, b"DXT5").with(&numbered(256))).is_err());
        assert!(to_ktx2(&Fixture::blocks(8, 8, 1, b"NOPE").with(&data)).is_err());
    }

    proptest! {
        #![proptest_config(config(512))]

        #[test]
        fn arbitrary_bytes_never_panic(bytes in arbitrary_bytes(512)) {
            let _ = to_ktx2(&[&MAGIC[..], &bytes].concat());
        }

        #[test]
        fn corrupted_files_never_panic(
            bytes in corrupted(Fixture::blocks(8, 8, 2, b"DXT5").with(&numbered(80)))
        ) {
            let _ = to_ktx2(&bytes);
        }
    }

    /// Three 24-bit pixels of a 2x2 image with a 1x1 level: rows of six bytes, stored tight or
    /// filled up to eight.
    #[test]
    fn the_space_between_rows_is_not_read_as_pixels() {
        let (tight, padded) = (
            [
                &[1u8, 2, 3, 4, 5, 6][..],
                &[7, 8, 9, 10, 11, 12],
                &[13, 14, 15],
            ]
            .concat(),
            [
                &[1u8, 2, 3, 4, 5, 6, 99, 99][..],
                &[7, 8, 9, 10, 11, 12, 99, 99],
                &[13, 14, 15, 99],
            ]
            .concat(),
        );
        let mut fixture = Fixture::packed(2, 2, 24, PIXEL_RGB, [0xff_0000, 0xff00, 0xff, 0]);
        fixture.mips = 2;
        let expected = [
            vec![3, 2, 1, 255, 6, 5, 4, 255, 9, 8, 7, 255, 12, 11, 10, 255],
            vec![15, 14, 13, 255],
        ];
        for (name, pitch, data) in [
            ("tight", 6u32, &tight),
            ("tight, pitch not stated", 0, &tight),
            ("tight, wrong pitch", 8, &tight),
            ("padded", 8, &padded),
            ("padded, pitch not stated", 0, &padded),
        ] {
            let mut bytes = fixture.with(data);
            bytes[20..24].copy_from_slice(&pitch.to_le_bytes());
            assert_eq!(levels(&to_ktx2(&bytes).unwrap()).1, expected, "{name}");
        }

        // 32-bit rows need no filling, but the top level may still have longer rows.
        let mut fixture = Fixture::packed(2, 2, 32, PIXEL_RGB | PIXEL_ALPHA, RGBA_MASKS);
        fixture.mips = 2;
        let data = [&[1u8; 8][..], &[99; 4], &[2; 8], &[99; 4], &[3; 4]].concat();
        let mut bytes = fixture.with(&data);
        bytes[20..24].copy_from_slice(&12u32.to_le_bytes());
        let long = levels(&to_ktx2(&bytes).unwrap()).1;
        assert_eq!(long, [[[1u8; 8], [2; 8]].concat(), vec![3; 4]]);
        bytes[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(to_ktx2(&bytes).is_ok());
    }

    #[test]
    fn a_cube_of_single_pixels_keeps_square_faces() {
        let mut fixture = Fixture::packed(1, 1, 32, PIXEL_RGB | PIXEL_ALPHA, RGBA_MASKS);
        fixture.caps2 = CAPS2_CUBEMAP | CAPS2_ALL_FACES;
        let data = numbered(24);
        let (header, levels) = levels(&to_ktx2(&fixture.with(&data)).unwrap());
        assert_eq!((header.pixel_width, header.pixel_height), (2, 2));
        assert_eq!(header.face_count, 6);
        let faces: Vec<u8> = data
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| p.repeat(4))
            .collect();
        assert_eq!(levels, [faces]);
    }

    #[test]
    fn single_channel_blocks_are_unpacked_for_a_color() {
        let bytes = Fixture::blocks(4, 4, 1, b"ATI1").with(&[200, 100, 0, 0, 0, 0, 0, 0]);
        let format = |image: Vec<u8>| levels(&image).0.format;
        assert_eq!(
            format(to_ktx2(&bytes).unwrap()),
            Some(ktx2::Format::BC4_UNORM_BLOCK)
        );
        let color = to_color_ktx2(&bytes).unwrap();
        assert_eq!(levels(&color).1, [[200, 0, 0, 255].repeat(16)]);
        assert_eq!(format(color), Some(ktx2::Format::R8G8B8A8_UNORM));
    }
}
