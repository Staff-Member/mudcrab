//! What sounds by itself: rain and wind, the birds of a region, the hum of a room, and the sounds
//! that the makers of a place put there.
//!
//! STAND-IN(#891): how often a region plays its sounds and from where is not known. Each has its
//! chance once a second, from some side of the player.

use super::{Hear, Lasting, Source, Wanted, ground::Land, roll, steps::Steps, swing};
use crate::{
    capture_frame::absolute_creation_position,
    config::EngineConfig,
    door_crossing::DoorCrossing,
    streaming::{ActiveSpace, RenderOrigin},
    sun::GameClock,
    weather::Airing,
    world::{
        components::{CELL_SIZE, StreamingCamera},
        environment::EnvironmentCatalog,
    },
};
use bevy::{ecs::system::SystemParam, prelude::*};
use color_eyre::eyre::{Result, eyre};
use game_files::{
    files::GameFiles,
    music::Music,
    plugin::{Plugins, Record, fields},
    sounds::{Sounds, sound_key},
};
use shared::coordinates::creation_to_runtime_vector;
use std::{
    collections::{HashMap, HashSet},
    fmt::{self, Display},
};
use world_data::tables::{Result as TableResult, WorldTables};

/// Seconds between two looks at what should sound.
const LOOK: f32 = 0.25;
/// Seconds between two chances of a region's sounds.
const CHANCE: f32 = 1.0;
/// The kinds of a weather's sounds.
const RAIN: u32 = 1;
const THUNDER: u32 = 3;
/// The block of a region that holds its sounds.
const REGION_SOUND: u32 = 7;
/// The reference is not there until something lets it be (`REFR` flag).
const DISABLED: u32 = 0x800;
/// How many cells away a placed sound may still be heard.
const WINDOW: i32 = 3;
/// Conditions of sounds: the hour, whether it rains, and whether the place is a building.
const HOUR: u16 = 18;
const RAINS: u16 = 62;
const INSIDE: u16 = 300;

/// A sound of a region.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RegionSound {
    sound: u32,
    /// In which weathers, as the weather's own flags name them.
    weathers: u32,
    chance: f32,
}

/// The sounds of a region, and how much they count against those of another one.
#[derive(Debug, Default, PartialEq)]
struct Region {
    rank: (bool, u8),
    music: Option<u32>,
    sounds: Vec<RegionSound>,
}

/// The sound of a room (`ASPC`): its own, or that of a region.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Room {
    hum: Option<u32>,
    region: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Placed {
    reference: u32,
    sound: u32,
    at: [f32; 3],
}

/// The cell that a thing is in: a building, or a square of a world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Cell {
    Building(u32),
    Square(u32, i32, i32),
}

/// What the game's files say about sounds.
#[derive(Resource, Default)]
pub(super) struct Library {
    /// The values that the globals start with.
    globals: HashMap<u32, f32>,
    pub sounds: Sounds,
    /// The plugins in their order.
    pub plugins: Vec<String>,
    /// The sounds of a weather with their kinds.
    weathers: HashMap<u32, Vec<(u32, u32)>>,
    regions: HashMap<u32, Region>,
    rooms: HashMap<u32, Room>,
    /// The room and the regions of a cell.
    cells: HashMap<Cell, (Option<u32>, Vec<u32>)>,
    placed: HashMap<Cell, Vec<Placed>>,
    /// What a door sounds like when it opens and when it closes, by its base record.
    doors: HashMap<u32, [Option<u32>; 2]>,
    /// The base records of the doors that lead elsewhere.
    gates: HashMap<u32, u32>,
    pub steps: Steps,
    pub land: Land,
    pub music: Music,
    /// The music of cells and of worlds.
    cell_music: HashMap<Cell, u32>,
    world_music: HashMap<u32, u32>,
}

impl Display for Library {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "sound: {} sounds, {} regions, {} rooms, {} placed",
            self.sounds.len(),
            self.regions.len(),
            self.rooms.len(),
            self.placed.values().map(Vec::len).sum::<usize>()
        )
    }
}

impl Library {
    pub fn read(config: &EngineConfig) -> Result<(Self, GameFiles)> {
        let sources = crate::game_textures::sources(config)?;
        let sources = sources.ok_or_else(|| eyre!("the game is not found"))?;
        let data = sources.data.clone();
        let data = data.ok_or_else(|| eyre!("the game's folder is not known"))?;
        let files = GameFiles::open(&sources, &["sound", "music"], sound_key)?;
        for problem in files.unreadable() {
            warn!("sounds are missing: {problem}");
        }
        let database = config.assets_dir().join("skyrim_world.db");
        let order = crate::routines::load_order(&database)?;
        let plugins = Plugins::open(&data, &order)?;
        let mut library = Self {
            plugins: order,
            ..Self::default()
        };
        let mut kinds = Sounds::KINDS.to_vec();
        kinds.extend([*b"WTHR", *b"REGN", *b"ASPC", *b"DOOR", *b"GLOB"]);
        kinds.extend(Steps::KINDS);
        kinds.extend(Music::KINDS);
        for (id, record) in plugins.records(&kinds)? {
            if let Err(error) = library.take(id, &record) {
                warn!("the sound record {id:08X} is not understood: {error:#}");
            }
        }
        library.sounds.settle(&library.globals);
        library.music.settle(&library.globals);
        let tables = world_data::tables::open(&database)?;
        library.read_places(&tables)?;
        match Land::open(tables) {
            Ok(land) => library.land = land,
            Err(error) => warn!("all land sounds like dirt: {error:#}"),
        }
        Ok((library, files))
    }

    fn take(&mut self, id: u32, record: &Record<'_>) -> Result<()> {
        let word = |data: &[u8], at: usize| {
            let bytes = data.get(at..)?.first_chunk()?;
            Some(u32::from_le_bytes(*bytes))
        };
        let body = record.body()?;
        match &record.kind {
            b"WTHR" => {
                let mut sounds = Vec::new();
                for field in fields(&body) {
                    let (kind, data) = field?;
                    if kind == *b"SNAM"
                        && let Some((sound, kind)) = word(data, 0).zip(word(data, 4))
                    {
                        sounds.push((record.form(sound), kind));
                    }
                }
                self.weathers.insert(id, sounds);
            }
            b"REGN" => {
                let (mut region, mut block) = (Region::default(), None);
                for field in fields(&body) {
                    let (kind, data) = field?;
                    match &kind {
                        b"RDAT" => {
                            block = word(data, 0);
                            if let (Some(REGION_SOUND), [flags, rank, ..]) =
                                (block, data.get(4..).unwrap_or(&[]))
                            {
                                region.rank = (flags & 1 != 0, *rank);
                            }
                        }
                        b"RDMO" if block == Some(REGION_SOUND) => {
                            let music = word(data, 0).filter(|id| *id != 0);
                            region.music = music.map(|id| record.form(id));
                        }
                        b"RDSA" if block == Some(REGION_SOUND) => {
                            for [sound, weathers, chance] in words(data) {
                                region.sounds.push(RegionSound {
                                    sound: record.form(sound),
                                    weathers,
                                    chance: f32::from_bits(chance),
                                });
                            }
                        }
                        _ => {}
                    }
                }
                if !region.sounds.is_empty() || region.music.is_some() {
                    self.regions.insert(id, region);
                }
            }
            b"ASPC" => {
                let mut room = Room::default();
                for field in fields(&body) {
                    let (kind, data) = field?;
                    let named = word(data, 0).filter(|id| *id != 0);
                    let named = named.map(|id| record.form(id));
                    match &kind {
                        b"SNAM" => room.hum = named,
                        b"RDAT" => room.region = named,
                        _ => {}
                    }
                }
                self.rooms.insert(id, room);
            }
            b"DOOR" => {
                let mut sounds = [None; 2];
                for field in fields(&body) {
                    let (kind, data) = field?;
                    let named = word(data, 0).filter(|id| *id != 0);
                    let named = named.map(|id| record.form(id));
                    match &kind {
                        b"SNAM" => sounds[0] = named,
                        b"ANAM" => sounds[1] = named,
                        _ => {}
                    }
                }
                self.doors.insert(id, sounds);
            }
            b"GLOB" => {
                for field in fields(&body) {
                    if let (kind, data) = field?
                        && kind == *b"FLTV"
                        && let Some(value) = word(data, 0)
                    {
                        self.globals.insert(id, f32::from_bits(value));
                    }
                }
            }
            kind if Steps::KINDS.contains(kind) => self.steps.read(id, record)?,
            kind if Music::KINDS.contains(kind) => self.music.read(id, record)?,
            _ => self.sounds.read(id, record)?,
        }
        Ok(())
    }

    fn read_places(&mut self, tables: &WorldTables) -> TableResult<()> {
        // A cell of a world without a square is nowhere.
        let cells: HashMap<u32, Cell> = tables
            .table("cells")?
            .read("id, worldspace_id, grid_x, grid_y", |row| {
                let id: u32 = row.get(0)?;
                let world: Option<u32> = row.get(1)?;
                let (x, y): (Option<i32>, Option<i32>) = (row.get(2)?, row.get(3)?);
                Ok(match world {
                    Some(world) => x.zip(y).map(|(x, y)| (id, Cell::Square(world, x, y))),
                    None => Some((id, Cell::Building(id))),
                })
            })?
            .into_iter()
            .flatten()
            .collect();
        for (id, room, music) in tables.table("cell_environment")?.read(
            "cell_id, acoustic_space_id, music_id",
            |row| {
                let music: Option<u32> = row.get(2)?;
                Ok((
                    row.get::<u32>(0)?,
                    row.get::<Option<u32>>(1)?,
                    music.filter(|id| *id != 0),
                ))
            },
        )? {
            let Some(&cell) = cells.get(&id) else {
                continue;
            };
            if room.is_some() {
                self.cells.entry(cell).or_default().0 = room;
            }
            if let Some(music) = music {
                self.cell_music.insert(cell, music);
            }
        }
        for (id, region) in tables
            .table("cell_regions")?
            .read("cell_id, region_id", |row| {
                Ok((row.get::<u32>(0)?, row.get::<u32>(1)?))
            })?
        {
            if self.regions.contains_key(&region)
                && let Some(&cell) = cells.get(&id)
            {
                self.cells.entry(cell).or_default().1.push(region);
            }
        }
        for (world, music) in tables
            .table("worldspace_environment")?
            .read("worldspace_id, music_id", |row| {
                Ok((row.get(0)?, row.get::<Option<u32>>(1)?))
            })?
        {
            if let Some(music) = music.filter(|id| *id != 0) {
                self.world_music.insert(world, music);
            }
        }
        // STAND-IN(#891): a reference that scripts let appear or that hangs on another one is
        // taken as its record has it.
        let markers: HashSet<u32> = tables
            .table("records")?
            .rows_where("record_type", "SOUN")?
            .map(|row| row.get("form_id"))
            .collect::<TableResult<_>>()?;
        let references = tables.table("references")?;
        let columns = [
            "id",
            "base_form_id",
            "header_flags",
            "worldspace_id",
            "cell_id",
            "pos_x",
            "pos_y",
            "pos_z",
        ];
        let [id, base, flags, world, cell, x, y, z] = references.columns(columns)?;
        for row in references.rows() {
            let Some(sound) = row
                .at::<Option<u32>>(base)?
                .filter(|base| markers.contains(base))
            else {
                continue;
            };
            if row
                .at::<Option<u32>>(flags)?
                .is_none_or(|flags| flags & DISABLED != 0)
            {
                continue;
            }
            let at: [f32; 3] = [row.at(x)?, row.at(y)?, row.at(z)?];
            let cell = match row.at(world)? {
                Some(world) => square(world, at),
                None => Cell::Building(row.at(cell)?),
            };
            self.placed.entry(cell).or_default().push(Placed {
                reference: row.at(id)?,
                sound,
                at,
            });
        }
        for door in tables
            .table("door_links")?
            .read("ref_id", |row| row.get::<u32>(0))?
        {
            if let Some(row) = references.first("id", door)? {
                self.gates.insert(door, row.at(base)?);
            }
        }
        Ok(())
    }

    /// The sound of a door that leads elsewhere, as it opens or closes.
    fn gate(&self, reference: u32, closes: bool) -> Option<u32> {
        let sounds = self.doors.get(self.gates.get(&reference)?)?;
        sounds[usize::from(closes)]
    }

    /// The sounds of the region that counts most in a cell.
    fn region(&self, cell: Cell) -> Option<&Region> {
        let (room, regions) = self.cells.get(&cell)?;
        let room = room.and_then(|room| self.rooms.get(&room)?.region);
        let regions = regions.iter().chain(room.as_ref());
        regions
            .filter_map(|id| self.regions.get(id))
            .filter(|region| !region.sounds.is_empty())
            .max_by_key(|region| region.rank)
    }

    /// The list of music (`MUSC`) of a building, or of a place of a world.
    pub fn music_at(&self, building: Option<u32>, world: u32, at: [f32; 3]) -> Option<u32> {
        let cell = building.map_or_else(|| square(world, at), Cell::Building);
        let own = self.cell_music.get(&cell).copied();
        let of_region = || {
            let (_, regions) = self.cells.get(&cell)?;
            let regions = regions.iter().filter_map(|id| self.regions.get(id));
            let named = regions.filter(|region| region.music.is_some());
            named.max_by_key(|region| region.rank)?.music
        };
        let of_world = || {
            let world = building.is_none().then_some(world)?;
            self.world_music.get(&world).copied()
        };
        own.or_else(of_region).or_else(of_world)
    }
}

fn words(data: &[u8]) -> impl Iterator<Item = [u32; 3]> + '_ {
    data.as_chunks::<12>().0.iter().map(|entry| {
        let [a, b, c] =
            [0, 4, 8].map(|at| [entry[at], entry[at + 1], entry[at + 2], entry[at + 3]]);
        [a, b, c].map(u32::from_le_bytes)
    })
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "a world is a few hundred squares wide"
)]
fn square(world: u32, at: [f32; 3]) -> Cell {
    let [x, y] = [at[0], at[1]].map(|at| (at / CELL_SIZE).floor() as i32);
    Cell::Square(world, x, y)
}

/// When to look again.
#[derive(Resource, Default)]
pub(super) struct Ambience {
    look: f32,
    chance: f32,
}

/// The value of a function of a condition, as far as sounds need it.
pub(super) fn value_of(
    function: u16,
    hour: Option<f64>,
    airing: Option<&Airing>,
    outside: bool,
) -> Option<f32> {
    match function {
        #[allow(clippy::cast_possible_truncation, reason = "an hour is below 24")]
        HOUR => hour.map(|hour| hour as f32),
        RAINS => {
            let rains = outside && airing.is_some_and(Airing::falls);
            Some(f32::from(u8::from(rains)))
        }
        INSIDE => Some(f32::from(u8::from(!outside))),
        _ => None,
    }
}

/// What the conditions of sounds ask about.
#[derive(SystemParam)]
pub(super) struct Surroundings<'w> {
    clock: Option<Res<'w, GameClock>>,
    airing: Option<Res<'w, Airing>>,
    space: Option<Res<'w, ActiveSpace>>,
}

impl Surroundings<'_> {
    pub fn value(&self, function: u16) -> Option<f32> {
        let hour = self.clock.as_ref().map(|clock| clock.hour());
        let space = self.space.as_ref();
        let outside = space.is_some_and(|space| space.interior_cell().is_none());
        value_of(function, hour, self.airing.as_deref(), outside)
    }
}

/// Lets the doors be heard that the player goes through.
pub(super) fn listen_to_doors(
    crossing: Option<Res<DoorCrossing>>,
    library: Res<Library>,
    mut before: Local<Option<(u32, u32)>>,
    mut hear: MessageWriter<Hear>,
) {
    let now = crossing.and_then(|crossing| crossing.doors());
    let sound = match (*before, now) {
        (None, Some((behind, _))) => library.gate(behind, false),
        // The one ahead closes behind the player. A door without a sound is taken for the other.
        (Some((behind, ahead)), None) => {
            (library.gate(ahead, true)).or_else(|| library.gate(behind, true))
        }
        _ => None,
    };
    *before = now;
    if let Some(sound) = sound {
        hear.write(Hear {
            sound,
            at: None,
            loudness: 1.0,
        });
    }
}

/// Works out what should sound here and now.
#[expect(
    clippy::too_many_arguments,
    reason = "a Bevy system: each argument is a resource or query it reads"
)]
pub(super) fn listen(
    mut ambience: ResMut<Ambience>,
    mut wanted: ResMut<Wanted>,
    mut hear: MessageWriter<Hear>,
    library: Res<Library>,
    airing: Option<Res<Airing>>,
    time: Res<Time>,
    clock: Option<Res<GameClock>>,
    catalog: Option<Res<EnvironmentCatalog>>,
    space: Option<Res<ActiveSpace>>,
    origin: Option<Res<RenderOrigin>>,
    config: Res<EngineConfig>,
    ears: Query<&GlobalTransform, With<StreamingCamera>>,
) {
    let (Some(clock), Some(space), Some(origin), Ok(ears)) = (
        clock,
        space,
        origin,
        ears.single().map(GlobalTransform::translation),
    ) else {
        return;
    };
    let seconds = time.delta_secs();
    ambience.look += seconds;
    ambience.chance += seconds;
    let airing = airing.as_deref();
    let outside = space.interior_cell().is_none();
    let weathers = airing
        .filter(|_| outside)
        .map_or(&[][..], |air| &air.weathers);
    let value = |function| value_of(function, Some(clock.hour()), airing, outside);
    let plays = |sound: u32| {
        let sound = library.sounds.sound(sound)?;
        sound.may_play(value).then_some(sound.loops)
    };
    if airing.is_some_and(|air| air.struck) {
        let sounds = weathers
            .first()
            .and_then(|air| library.weathers.get(&air.id));
        let thunder = sounds.into_iter().flatten();
        for (sound, _) in thunder.filter(|(_, kind)| *kind == THUNDER) {
            if plays(*sound).is_some() {
                hear.write(Hear {
                    sound: *sound,
                    at: None,
                    loudness: 1.0,
                });
            }
        }
    }
    if ambience.look < LOOK {
        return;
    }
    ambience.look = 0.0;
    let chance = ambience.chance >= CHANCE;
    if chance {
        ambience.chance = 0.0;
    }

    let mut lasting = Vec::new();
    let mut add = |source, sound, at, loudness| {
        lasting.push(Lasting {
            source,
            sound,
            at,
            loudness,
        });
    };
    // Something that plays now and then, from some side.
    let mut now_and_then = |sound: u32, odds: f32| {
        if !chance || roll() >= odds {
            return;
        }
        let (sin, cos) = (std::f32::consts::PI * swing()).sin_cos();
        let away = 600.0 + 900.0 * roll();
        hear.write(Hear {
            sound,
            at: Some(ears + Vec3::new(sin, 0.2, cos) * away),
            loudness: 1.0,
        });
    };
    for air in weathers {
        for (sound, kind) in library.weathers.get(&air.id).into_iter().flatten() {
            let loudness = if *kind == RAIN {
                air.falling
            } else {
                air.share
            };
            match plays(*sound) {
                Some(true) => add(Source::Weather(air.id), *sound, None, loudness),
                // STAND-IN(#891): gusts of a weather have no chance of their own.
                Some(false) if *kind != THUNDER => now_and_then(*sound, 0.06 * loudness),
                _ => {}
            }
        }
    }

    // Buildings are not moved with the middle of the world.
    let middle = if outside { origin.0 } else { IVec2::ZERO };
    let here = absolute_creation_position(ears, middle);
    let world = space.exterior_worldspace(config.worldspace_id());
    let cell = match space.interior_cell() {
        Some(cell) => Cell::Building(cell),
        None => square(world, here),
    };
    // What the weather is called decides which sounds a region has. Without a name it has all.
    let flags = catalog
        .as_ref()
        .and_then(|catalog| catalog.weather(catalog.shown_weather_id())?.kinds())
        .filter(|_| outside)
        .map_or(u32::MAX, u32::from);
    for (number, entry) in (0..).zip(
        library
            .region(cell)
            .into_iter()
            .flat_map(|region| &region.sounds),
    ) {
        if flags != 0 && entry.weathers & flags == 0 {
            continue;
        }
        match plays(entry.sound) {
            Some(true) => add(Source::Region(number), entry.sound, None, 1.0),
            Some(false) => now_and_then(entry.sound, entry.chance),
            None => {}
        }
    }
    let room = library.cells.get(&cell).and_then(|(room, _)| *room);
    if let Some(hum) = room.and_then(|room| library.rooms.get(&room)?.hum)
        && plays(hum) == Some(true)
    {
        add(Source::Room(hum), hum, None, 1.0);
    }

    let near: Vec<Cell> = match cell {
        Cell::Building(_) => vec![cell],
        Cell::Square(world, x, y) => (-WINDOW..=WINDOW)
            .flat_map(|dx| (-WINDOW..=WINDOW).map(move |dy| Cell::Square(world, x + dx, y + dy)))
            .collect(),
    };
    for placed in near
        .iter()
        .filter_map(|cell| library.placed.get(cell))
        .flatten()
    {
        let away = [0, 1, 2].map(|axis| placed.at[axis] - here[axis]);
        let away = Vec3::from(creation_to_runtime_vector(away));
        let Some(sound) = library.sounds.sound(placed.sound) else {
            continue;
        };
        // One that can be heard everywhere would be heard from every place in the world.
        let output = library.sounds.output(sound);
        if output.reach.is_some()
            && output.loudness(away.length()) > 0.0
            && plays(placed.sound) == Some(true)
        {
            let at = Some(ears + away);
            add(Source::Placed(placed.reference), placed.sound, at, 1.0);
        }
    }
    wanted.0 = lasting;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_region_that_overrides_is_heard() {
        let region = |overrides, rank, sound| Region {
            rank: (overrides, rank),
            music: None,
            sounds: vec![RegionSound {
                sound,
                weathers: 15,
                chance: 1.0,
            }],
        };
        let mut library = Library::default();
        library.regions.insert(1, region(false, 90, 10));
        library.regions.insert(2, region(true, 10, 20));
        library.regions.insert(3, region(false, 50, 30));
        let here = Cell::Square(60, 1, 2);
        library.cells.insert(here, (None, vec![1, 2, 3]));
        assert_eq!(library.region(here).unwrap().sounds[0].sound, 20);
        assert!(library.region(Cell::Square(60, 1, 3)).is_none());
        // A room has the sounds of its region.
        library.rooms.insert(
            5,
            Room {
                hum: None,
                region: Some(3),
            },
        );
        library
            .cells
            .insert(Cell::Building(7), (Some(5), Vec::new()));
        let room = library.region(Cell::Building(7)).unwrap();
        assert_eq!(room.sounds[0].sound, 30);
    }

    #[test]
    fn the_nearest_thing_names_the_music() {
        let mut library = Library::default();
        let region = |music, rank| Region {
            rank: (false, rank),
            music,
            ..Region::default()
        };
        library.regions.insert(1, region(Some(11), 10));
        library.regions.insert(2, region(None, 90));
        library
            .cells
            .insert(Cell::Square(60, 0, 0), (None, vec![1, 2]));
        library
            .cells
            .insert(Cell::Square(60, 1, 0), (None, vec![1]));
        library.cell_music.insert(Cell::Square(60, 1, 0), 21);
        library.cell_music.insert(Cell::Building(5), 22);
        library.world_music.insert(60, 31);
        let at = |x: f32| library.music_at(None, 60, [x * 4096.0 + 1.0, 1.0, 0.0]);
        assert_eq!(at(0.0), Some(11));
        assert_eq!(at(1.0), Some(21));
        assert_eq!(at(2.0), Some(31));
        assert_eq!(library.music_at(Some(5), 60, [1.0; 3]), Some(22));
        assert_eq!(library.music_at(Some(6), 60, [1.0; 3]), None);
    }

    #[test]
    fn a_door_sounds_as_its_base_says() {
        let mut library = Library::default();
        library.doors.insert(1, [Some(11), Some(12)]);
        library.gates.insert(100, 1);
        assert_eq!(library.gate(100, false), Some(11));
        assert_eq!(library.gate(100, true), Some(12));
        assert_eq!(library.gate(101, true), None);
    }

    #[test]
    fn a_place_is_in_its_square() {
        assert_eq!(square(60, [1.0, -1.0, 0.0]), Cell::Square(60, 0, -1));
        assert_eq!(square(60, [8192.0, -4096.0, 0.0]), Cell::Square(60, 2, -1));
    }
}
