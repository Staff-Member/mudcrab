//! The chairs, beds and other furniture of the world, and how people take their places there.

use super::planner::Stand;
use ai_rules::idle::{Idles, Test};
use bevy::log::warn;
use color_eyre::eyre::Result;
use game_files::{
    bsa::{BsaEntry, read_entries},
    furniture::{Posture, Seat, Sides, seats},
    plugin::{Record, fields},
    source::ArchiveSource,
};
use std::{collections::HashMap, fs::File, path::Path, sync::Arc};
use world_data::areas::CellKey;

const PERSON: u32 = 0x1_3794;
/// A model of the base game is in one of these.
const ARCHIVES: [&str; 2] = ["Skyrim - Meshes0.bsa", "Skyrim - Meshes1.bsa"];
/// Furniture that only a special scene or the player uses.
const SPECIAL: [&str; 2] = ["FurnitureSpecial", "isCartTravelPlayer"];

/// What an actor does to take a place, and to leave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Use {
    /// The furniture, and the number of the seat.
    pub place: (u32, u8),
    /// To be there at once, for somebody who appears.
    pub at_once: Arc<str>,
    pub enter: Arc<str>,
    pub leave: Arc<str>,
    /// It is a bed.
    pub is_bed: bool,
}

/// One place at one piece of furniture.
#[derive(Debug, Clone, PartialEq)]
pub struct Taken {
    /// Where the body is, with its feet on the floor.
    pub stand: Stand,
    pub how: Use,
}

#[derive(Default)]
pub struct Base {
    seats: Vec<(u8, Seat)>,
    keywords: Vec<u32>,
    special: bool,
}

/// What kind of body an actor has.
#[derive(Debug, Clone, Copy, Default)]
pub struct Folk {
    pub person: bool,
    pub child: bool,
}

/// Collects the records, which come in any order.
#[derive(Default)]
pub struct Reading {
    idles: Idles,
    furniture: Vec<(u32, String, u32, Vec<u32>)>,
    keywords: HashMap<u32, String>,
}

pub struct Furniture {
    idles: Idles,
    people: Option<u32>,
    bases: HashMap<u32, Base>,
    /// The references by their cell.
    placed: HashMap<CellKey, Vec<(u32, u32, Stand)>>,
}

impl Reading {
    pub const KINDS: [[u8; 4]; 3] = [*b"FURN", *b"IDLE", *b"KYWD"];

    pub fn read(&mut self, id: u32, record: &Record) -> Result<()> {
        let body = record.body()?;
        if record.kind == *b"IDLE" {
            return (self.idles).read(id, fields(&body), &|id| record.form(id));
        }
        let (mut model, mut marks, mut keywords) = (String::new(), 0, Vec::new());
        for field in fields(&body) {
            let (kind, value) = field?;
            let text = || {
                String::from_utf8_lossy(value)
                    .trim_end_matches('\0')
                    .to_owned()
            };
            match &kind {
                b"EDID" if record.kind == *b"KYWD" => {
                    self.keywords.insert(id, text());
                }
                b"MODL" => model = text(),
                b"MNAM" => {
                    let number = value.first_chunk().copied();
                    marks = u32::from_le_bytes(number.unwrap_or_default()); // silent-ok: none
                }
                b"KWDA" => keywords = keywords_of(record, value),
                _ => {}
            }
        }
        if record.kind == *b"FURN" {
            self.furniture.push((id, model, marks, keywords));
        }
        Ok(())
    }

    /// Reads the seats from the models.
    pub fn finish(mut self, data: &Path) -> Furniture {
        self.idles.arrange();
        let mut models: HashMap<String, Option<Vec<Seat>>> = HashMap::new();
        for (_, model, ..) in &self.furniture {
            models.insert(path_of(model), None);
        }
        for archive in ARCHIVES {
            if let Err(error) = read_models(&data.join(archive), &mut models) {
                warn!("nobody uses the furniture of {archive}: {error:#}");
            }
        }
        let special = |keyword: &u32| {
            let name = self.keywords.get(keyword);
            name.is_some_and(|name| SPECIAL.contains(&name.as_str()))
        };
        let bases = self
            .furniture
            .iter()
            .filter_map(|(id, model, marks, keywords)| {
                let seats = models.get(&path_of(model))?.as_ref()?;
                // The record says which seats of the model are in use.
                let seats = (0u8..).zip(seats.iter().copied());
                let seats: Vec<_> = seats
                    .filter(|(at, _)| *at < 24 && marks & (1 << at) != 0)
                    .collect();
                (!seats.is_empty()).then(|| {
                    let special = keywords.iter().any(special);
                    (
                        *id,
                        Base {
                            seats,
                            keywords: keywords.clone(),
                            special,
                        },
                    )
                })
            });
        let bases = bases.collect();
        Furniture {
            people: self.idles.by_name("ActivateRootChar"),
            idles: self.idles,
            bases,
            placed: HashMap::new(),
        }
    }
}

fn keywords_of(record: &Record, value: &[u8]) -> Vec<u32> {
    let ids = value.as_chunks::<4>().0.iter();
    ids.map(|id| record.form(u32::from_le_bytes(*id))).collect()
}

/// Whether the actors of a race are people, and children.
pub fn folk(record: &Record) -> Result<Folk> {
    let mut folk = Folk::default();
    for field in fields(&record.body()?) {
        let (kind, value) = field?;
        match &kind {
            b"KWDA" => folk.person |= keywords_of(record, value).contains(&PERSON),
            b"DATA" => folk.child = value.get(32).is_some_and(|flags| flags & 4 != 0),
            _ => {}
        }
    }
    Ok(folk)
}

fn path_of(model: &str) -> String {
    format!("meshes\\{}", model.to_lowercase().replace('/', "\\"))
}

fn read_models(path: &Path, models: &mut HashMap<String, Option<Vec<Seat>>>) -> Result<()> {
    let file = File::open(path)?;
    let entries: Vec<BsaEntry> = read_entries(&ArchiveSource::from_file(file.try_clone()?)?)?;
    for entry in entries {
        let name = entry.name.to_lowercase().replace('/', "\\");
        let Some(found) = models.get_mut(&name) else {
            continue;
        };
        match entry.read_from(&file).and_then(|model| seats(&model)) {
            Ok(seats) => *found = Some(seats),
            Err(error) => warn!("nobody uses {name}: {error:#}"),
        }
    }
    Ok(())
}

impl Furniture {
    pub fn is_base(&self, id: u32) -> bool {
        self.bases.contains_key(&id)
    }

    pub fn place(&mut self, reference: u32, base: u32, stand: Stand) {
        let cell = self.placed.entry(stand.cell()).or_default();
        cell.push((reference, base, stand));
    }

    /// Whether the furniture was made for sleeping.
    fn is_bed(&self, base: u32) -> bool {
        let seats = self.bases.get(&base).map(|base| &base.seats);
        seats.is_some_and(|seats| seats.iter().all(|(_, seat)| seat.posture == Posture::Lie))
    }

    /// Chairs and the like around a place, or beds.
    pub fn near(&self, middle: &Stand, radius: f32, beds: bool) -> Vec<(u32, u32, Stand)> {
        let cells: Vec<CellKey> = match middle.cell() {
            inside @ CellKey::Interior(_) => vec![inside],
            CellKey::Exterior {
                worldspace_id,
                grid_x,
                grid_y,
            } => {
                let beside = (-1..=1).flat_map(|east| (-1..=1).map(move |north| (east, north)));
                let cell = |(east, north)| CellKey::Exterior {
                    worldspace_id,
                    grid_x: grid_x + east,
                    grid_y: grid_y + north,
                };
                beside.map(cell).collect()
            }
        };
        let placed = cells
            .iter()
            .filter_map(|cell| self.placed.get(cell))
            .flatten();
        let fits = placed.filter(|(_, base, stand)| {
            let way = [0, 1, 2].map(|axis| stand.at[axis] - middle.at[axis]);
            let rests = self.bases.get(base).is_some_and(|base| {
                // Nobody works at somebody else's anvil to pass the time.
                let rests = |seat: &Seat| seat.posture == Posture::Lean || seat.at[2] > 20.0;
                !base.special && base.seats.iter().any(|(_, seat)| rests(seat))
            });
            rests
                && self.is_bed(*base) == beds
                && way[0].hypot(way[1]) <= radius
                && way[2].abs() < 400.0
        });
        fits.copied().collect()
    }

    pub fn find(&self, reference: u32, cell: CellKey) -> Option<(u32, u32, Stand)> {
        let mut cell = self.placed.get(&cell)?.iter();
        cell.find(|(id, ..)| *id == reference).copied()
    }

    /// The first free seat there. `None` if this body cannot use it.
    pub fn seat(
        &self,
        (furniture, base, stand): (u32, u32, Stand),
        folk: Folk,
        free: impl Fn(u32, u8) -> bool,
    ) -> Option<Taken> {
        let known = self.bases.get(&base)?;
        let (number, seat) = known
            .seats
            .iter()
            .find(|(seat, _)| free(furniture, *seat))?;
        let how = self.how(base, known, seat, folk, (furniture, *number))?;
        let turn = stand.heading.unwrap_or(0.0); // silent-ok: furniture that nobody turned
        // Angles of the game go clockwise, seen from above.
        let (sin, cos) = turn.sin_cos();
        let [x, y, _] = seat.at;
        Some(Taken {
            stand: Stand {
                at: [
                    stand.at[0] + x * cos + y * sin,
                    stand.at[1] - x * sin + y * cos,
                    stand.at[2],
                ],
                heading: Some(turn + seat.heading),
                ..stand
            },
            how,
        })
    }

    fn how(
        &self,
        base: u32,
        known: &Base,
        seat: &Seat,
        folk: Folk,
        place: (u32, u8),
    ) -> Option<Use> {
        let root = self.people.filter(|_| folk.person)?;
        let side = [Sides::FRONT, Sides::LEFT, Sides::RIGHT, Sides::BEHIND];
        let side = side
            .into_iter()
            .find(|side| seat.sides.has(*side))
            .unwrap_or(Sides::UP);
        let kind = match seat.posture {
            Posture::Lie => 2,
            Posture::Lean => 4,
            Posture::Sit | Posture::Stand => 1,
        };
        // What the game counts while somebody sits down (2) and sits (3).
        let event = |sits: f32, at_once: bool| -> Option<Arc<str>> {
            let yes = |is: bool| f32::from(u8::from(is));
            let answer = |test: &Test| match test.function {
                49 if kind == 2 => sits,
                159 if kind != 2 => sits,
                72 => yes(test.argument == base),
                365 => yes(folk.child),
                560 => yes(known.keywords.contains(&test.argument)),
                613 => yes(test.argument == kind),
                614 => yes(test.argument == u32::from(side.0) << 16),
                631 => yes(at_once),
                _ => 0.0,
            };
            self.idles.event(root, &answer).map(Arc::from)
        };
        Some(Use {
            place,
            at_once: event(0.0, true)?,
            enter: event(2.0, false)?,
            leave: event(3.0, false)?,
            is_bed: seat.posture == Posture::Lie,
        })
    }
}
