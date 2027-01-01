//! Keeps the small pictures of the interface on a few large ones, and says how they are laid.

use bevy::{platform::collections::HashMap, prelude::*, tasks::ComputeTaskPool};
use ui_movie::{
    BlendMode, Library,
    pieces::{Piece, Pieces},
    raster::Canvas,
    timeline::Tint,
};

/// Side of a page, in pixels.
pub const PAGE: u32 = 2048;
/// The most pages. At four bytes a pixel each takes 16 MB.
pub const MOST_PAGES: u32 = 4;
/// Larger pictures are taken apart. So the empty parts of them take no space.
const TILE: u32 = 256;

/// One rectangle to lay on the screen:
/// where (left, top, width, height), where from (left, top, page, unused), what its colours are
/// multiplied by, what is added, and the cut (from a place on the screen to one on the page, and
/// the page or -1).
pub type Quad = [f32; 20];

/// A part of a picture on a page.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Tile {
    /// From the corner of its picture.
    at: IVec2,
    size: UVec2,
    page: u32,
    from: UVec2,
}

/// Pixels that go on a page.
#[derive(Debug, Clone)]
pub struct Upload {
    pub page: u32,
    pub at: UVec2,
    pub size: UVec2,
    /// Red, green, blue and alpha, the colours multiplied by their alpha.
    pub bytes: Vec<u8>,
}

/// A row of pictures with the same height at most.
#[derive(Debug, Clone, Copy)]
struct Shelf {
    page: u32,
    top: u32,
    height: u32,
    used: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Blend {
    Normal,
    Add,
    Multiply,
    Screen,
}

impl From<BlendMode> for Blend {
    fn from(mode: BlendMode) -> Self {
        match mode {
            BlendMode::Add => Self::Add,
            BlendMode::Multiply => Self::Multiply,
            BlendMode::Screen => Self::Screen,
            _ => Self::Normal,
        }
    }
}

/// What the graphics card needs for the next picture of the interface.
#[derive(Debug, Clone, Default)]
pub struct Work {
    pub size: UVec2,
    pub uploads: Vec<Upload>,
    pub quads: Vec<Quad>,
    /// How many of the quads in a row have the same blend.
    pub runs: Vec<(Blend, u32)>,
    /// Whether nothing is seen of the world behind it.
    pub covers: bool,
}

#[derive(Resource, Default)]
pub struct Pages {
    size: UVec2,
    kept: HashMap<u64, Vec<Tile>>,
    shelves: Vec<Shelf>,
    /// How many pages have shelves, and how much of each is taken.
    taken: Vec<u32>,
    work: Work,
    is_ready: bool,
    is_full: bool,
}

/// The common part of two rectangles, as corner and size.
fn common(a: (IVec2, UVec2), b: (IVec2, UVec2)) -> Option<(IVec2, UVec2)> {
    let min = a.0.max(b.0);
    let max = (a.0 + a.1.as_ivec2()).min(b.0 + b.1.as_ivec2());
    (min.x < max.x && min.y < max.y).then(|| (min, (max - min).as_uvec2()))
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "held between 0 and 255"
)]
fn bytes(canvas: &Canvas, at: UVec2, size: UVec2) -> Option<Vec<u8>> {
    let rows = (at.y..at.y + size.y).map(|y| {
        let begin = y as usize * canvas.size[0] + at.x as usize;
        &canvas.pixels[begin..begin + size.x as usize]
    });
    let bytes: Vec<u8> = rows
        .flatten()
        .flat_map(|pixel| pixel.map(|part| (part.clamp(0.0, 1.0) * 255.0).round() as u8))
        .collect();
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| *pixel != [0; 4])
        .then_some(bytes)
}

impl Pages {
    pub fn size(&self) -> UVec2 {
        self.size
    }

    /// The next picture, if it is another than the last one.
    pub fn take(&mut self) -> Option<Work> {
        let is_ready = std::mem::take(&mut self.is_ready);
        is_ready.then(|| std::mem::take(&mut self.work))
    }

    pub fn begin(&mut self, size: UVec2, covers: bool) {
        self.size = size;
        self.work.size = size;
        self.work.covers = covers;
        self.work.quads.clear();
        self.work.runs.clear();
    }

    /// Whether something found no room since the last [`Self::forget`].
    pub fn is_full(&self) -> bool {
        self.is_full
    }

    /// Takes everything off the pages. Much of it is from menus that have long been closed.
    pub fn forget(&mut self) {
        self.kept.clear();
        self.shelves.clear();
        self.taken.clear();
        self.work.uploads.clear();
        self.is_full = false;
    }

    pub fn end(&mut self) {
        self.is_ready = true;
    }

    fn room(&mut self, size: UVec2) -> Option<(u32, UVec2)> {
        let fits = |shelf: &&mut Shelf| {
            shelf.height >= size.y
                && shelf.height <= size.y + size.y / 2 + 8
                && shelf.used + size.x <= PAGE
        };
        let shelf = self.shelves.iter_mut().filter(fits);
        if let Some(shelf) = shelf.min_by_key(|shelf| shelf.height) {
            let at = UVec2::new(shelf.used, shelf.top);
            shelf.used += size.x;
            return Some((shelf.page, at));
        }
        let page = self.taken.iter().position(|taken| taken + size.y <= PAGE);
        let page = match page {
            Some(page) => page,
            None if (self.taken.len() as u32) < MOST_PAGES => {
                self.taken.push(0);
                self.taken.len() - 1
            }
            None => return None,
        };
        let top = self.taken[page];
        self.taken[page] += size.y;
        self.shelves.push(Shelf {
            page: page as u32,
            top,
            height: size.y,
            used: size.x,
        });
        Some((page as u32, UVec2::new(0, top)))
    }

    /// Puts a painted picture on the pages.
    fn keep(&mut self, key: u64, canvas: &Canvas) {
        let whole = UVec2::new(canvas.size[0] as u32, canvas.size[1] as u32);
        let mut tiles = Vec::new();
        for y in (0..whole.y).step_by(TILE as usize) {
            for x in (0..whole.x).step_by(TILE as usize) {
                let at = UVec2::new(x, y);
                let size = (whole - at).min(UVec2::splat(TILE));
                let Some(bytes) = bytes(canvas, at, size) else {
                    continue;
                };
                let Some((page, from)) = self.room(size) else {
                    self.is_full = true;
                    continue;
                };
                self.work.uploads.push(Upload {
                    page,
                    at: from,
                    size,
                    bytes,
                });
                tiles.push(Tile {
                    at: at.as_ivec2(),
                    size,
                    page,
                    from,
                });
            }
        }
        self.kept.insert(key, tiles);
    }

    /// Paints what is not there yet, and lays everything over what came before.
    pub fn add(&mut self, library: &Library, pieces: &Pieces<'_>) {
        let mut new: Vec<&Piece<'_>> = Vec::new();
        for piece in pieces.cuts.iter().chain(&pieces.shown) {
            let is_known = self.kept.contains_key(&piece.key);
            if !is_known && !new.iter().any(|other| other.key == piece.key) {
                new.push(piece);
            }
        }
        let painted: Vec<Canvas> = match new.len() {
            0 => Vec::new(),
            1 => vec![new[0].paint(library)],
            _ => ComputeTaskPool::get_or_init(Default::default).scope(|scope| {
                for piece in &new {
                    scope.spawn(async { piece.paint(library) });
                }
            }),
        };
        for (piece, canvas) in new.iter().zip(&painted) {
            self.keep(piece.key, canvas);
        }
        for piece in &pieces.shown {
            self.lay(piece, piece.cut.map(|cut| &pieces.cuts[cut]));
        }
    }

    fn lay(&mut self, piece: &Piece<'_>, cut: Option<&Piece<'_>>) {
        let blend = Blend::from(piece.blend);
        let corner = IVec2::from_array(piece.at);
        let tiles = self.kept.get(&piece.key).map_or(&[][..], Vec::as_slice);
        let mut quads = Vec::with_capacity(tiles.len());
        for tile in tiles {
            let place = (corner + tile.at, tile.size);
            let Some(cut) = cut else {
                quads.push(quad(tile, place, place.0, &piece.tint, None));
                continue;
            };
            // Each quad is cut by one tile, so it is split where two of them meet.
            let cuts = self.kept.get(&cut.key).map_or(&[][..], Vec::as_slice);
            for by in cuts {
                let begin = IVec2::from_array(cut.at) + by.at;
                if let Some(place) = common(place, (begin, by.size)) {
                    let origin = corner + tile.at;
                    quads.push(quad(tile, place, origin, &piece.tint, Some((by, begin))));
                }
            }
        }
        if quads.is_empty() {
            return;
        }
        match self.work.runs.last_mut() {
            Some((last, count)) if *last == blend => *count += quads.len() as u32,
            _ => self.work.runs.push((blend, quads.len() as u32)),
        }
        self.work.quads.extend(quads);
    }
}

fn quad(
    tile: &Tile,
    (at, size): (IVec2, UVec2),
    origin: IVec2,
    tint: &Tint,
    cut: Option<(&Tile, IVec2)>,
) -> Quad {
    let size = size.as_vec2();
    let from = (tile.from.as_ivec2() + at - origin).as_vec2();
    let at = at.as_vec2();
    let [r, g, b, a] = tint.times;
    let [pr, pg, pb, pa] = tint.plus;
    let (away, page) = cut.map_or((Vec2::ZERO, -1.0), |(by, begin)| {
        let away = by.from.as_ivec2() - begin;
        (away.as_vec2(), by.page as f32)
    });
    [
        at.x,
        at.y,
        size.x,
        size.y, //
        from.x,
        from.y,
        tile.page as f32,
        0.0, //
        r,
        g,
        b,
        a, //
        pr,
        pg,
        pb,
        pa, //
        away.x,
        away.y,
        page,
        0.0,
    ]
}
