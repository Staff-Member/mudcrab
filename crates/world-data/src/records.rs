//! `world_records.pack`: the records of the world and what the conditions, the dialogue and the
//! scripts ask about them, for reading by a form id.
//!
//! The file holds a few tables. Each is a sorted list of keys that say where their values are, so an
//! answer is a binary search in memory. Nothing is read when the file is opened.

use crate::packed::{Stamp, array, first_not_before};
use color_eyre::{
    Result,
    eyre::{WrapErr, ensure},
};
use memmap2::Mmap;
use rkyv::{
    Archive, Deserialize, Serialize,
    api::high::{HighDeserializer, HighValidator},
    bytecheck::CheckBytes,
    rancor::Error,
    util::AlignedVec,
};
#[cfg(feature = "sqlite")]
use rusqlite::Connection;
use std::{fs::File, path::Path};

#[cfg(feature = "sqlite")]
mod write;
#[cfg(feature = "sqlite")]
pub use write::{Packed, write};

/// The name of the file beside the database.
pub const FILE_NAME: &str = "world_records.pack";

const MAGIC: [u8; 8] = *b"MCRECOR\0";
/// Raise this with every change of the layout, of a value, or of how one is made.
const VERSION: u32 = 3;
/// Magic, version, the source stamp with its sample at the end, and where the directory of the tables
/// starts. A multiple of 16, so that the first value is aligned.
const HEADER: usize = 48;
/// Key, start, length and tag.
const ENTRY: usize = 24;
/// Start and count.
const DIRECTORY_ENTRY: usize = 16;
/// Stands for the count of a table that the database does not have.
const ABSENT: u64 = u64::MAX;
/// Stands for the count of a table that lacks columns.
const UNSUPPORTED: u64 = u64::MAX - 1;
/// Stands for the length of a record whose data is left out.
const NOT_HELD: u32 = u32::MAX;

/// Records that nothing reads by their id. They are most of the data: the ground and the paths have
/// their own files.
#[cfg(feature = "sqlite")]
const WITHOUT_DATA: [&str; 2] = ["LAND", "NAVM"];

/// The tables of the file, in their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Table {
    Records,
    Types,
    Placed,
    Lists,
    Perks,
    Items,
    Functions,
    TopicLines,
    LineTopics,
    Details,
    Links,
    Cells,
    CellLocations,
    CellRegions,
    Scripts,
    ScriptProperties,
    Damage,
}

const TABLES: usize = Table::Damage as usize + 1;

/// Where and how a reference was placed. A value that the database does not have is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Archive, Serialize, Deserialize)]
pub struct Placed {
    pub cell: Option<u32>,
    pub worldspace: Option<u32>,
    pub base: Option<u32>,
    pub is_exterior: Option<bool>,
    pub position: [Option<f32>; 3],
    pub rotation: [Option<f32>; 3],
    pub header_flags: Option<u32>,
    pub enable_parent: Option<u32>,
    pub enable_parent_flags: Option<u32>,
}

/// A row of `condition_lists`.
#[derive(Debug, Clone, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub struct List {
    pub owner_kind: String,
    pub index: u32,
    pub after_tag: Option<String>,
    pub after_index: Option<u32>,
    pub complete: bool,
}

/// A row of `record_conditions`.
#[derive(Debug, Clone, PartialEq, Archive, Serialize, Deserialize)]
pub struct Condition {
    pub owner_kind: String,
    pub list: u32,
    pub operator: u8,
    pub flags: u8,
    pub value: Option<f32>,
    pub global: Option<u32>,
    pub function: u16,
    pub parameters: [ConditionParameter; 2],
    pub run_on: u32,
    pub reference: Option<u32>,
    pub run_on_argument: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub struct ConditionParameter {
    pub raw: Option<u32>,
    pub form: Option<u32>,
    pub text: Option<String>,
}

/// Parts of a row of `reference_details`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub struct Details {
    pub lock_level: Option<i64>,
    pub open: bool,
    pub is_marker: bool,
    pub marker: Option<u32>,
}

/// A row of `reference_linked_refs`. `linked` is `None` when the converter could not keep it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub struct Link {
    pub keyword: Option<u32>,
    pub linked: Option<u32>,
}

/// A cell of one exterior square.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Archive, Serialize, Deserialize)]
struct SquareCell {
    id: u32,
    is_persistent: bool,
}

/// The scripts of a record.
#[derive(Debug, Clone, Default, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub struct Scripts {
    /// Sorted.
    pub names: Vec<String>,
    /// Why others cannot be read. The names are not all of them then.
    pub unreadable: Vec<String>,
}

/// A row that cannot be read keeps the reason in its place.
type Readable<T> = Result<T, String>;

/// The properties that a record gives one of its scripts.
#[derive(Debug, Clone, PartialEq, Eq, Archive, Serialize, Deserialize)]
struct Script {
    name: String,
    properties: Vec<Readable<Property>>,
}

/// A row of `script_properties` with its values.
#[derive(Debug, Clone, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub struct Property {
    pub index: i64,
    pub name: String,
    pub kind: i64,
    pub status: i64,
    pub value_count: i64,
    pub values: Vec<Result<PropertyValue, String>>,
}

/// One `script_property_values` row exactly as stored. A NULL column stays `None`: no column is ever
/// replaced by `0`, an empty string or `false`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Archive, Serialize, Deserialize)]
pub struct PropertyValue {
    /// The place of the element in the property.
    pub index: i64,
    pub object: Option<i64>,
    pub alias: Option<i64>,
    pub string: Option<String>,
    pub integer: Option<i64>,
    pub float_bits: Option<i64>,
    pub boolean: Option<i64>,
}

struct Entry {
    #[cfg_attr(
        not(feature = "sqlite"),
        expect(dead_code, reason = "only the writer sorts")
    )]
    key: u64,
    start: u64,
    length: u32,
    tag: [u8; 4],
}

fn type_key(tag: [u8; 4]) -> u64 {
    u64::from(u32::from_be_bytes(tag))
}

/// One number for a square of a worldspace. `None` for one that is too far out for any world.
fn square_key(worldspace: u32, x: i32, y: i32) -> Option<u64> {
    let (Ok(x), Ok(y)) = (i16::try_from(x), i16::try_from(y)) else {
        return None;
    };
    let square = u64::from(x.cast_unsigned()) << 16 | u64::from(y.cast_unsigned());
    Some(u64::from(worldspace) << 32 | square)
}

#[derive(Debug)]
enum Backing {
    File(Mmap),
    #[cfg_attr(
        not(feature = "sqlite"),
        expect(dead_code, reason = "the game only maps files")
    )]
    Memory(AlignedVec<16>),
}

/// The opened tables.
#[derive(Debug)]
pub struct Records {
    backing: Backing,
    tables: [(usize, Option<usize>); TABLES],
    /// The tables that lack columns. They have no count.
    unsupported: [bool; TABLES],
}

/// A question that could not be answered, in words for the log.
pub type Answer<T> = Result<T, String>;

impl Records {
    /// Maps the file beside `database`. Fails when it was packed from another database.
    pub fn open(database: &Path) -> Result<Self> {
        let path = database.with_file_name(FILE_NAME);
        let file = File::open(&path).wrap_err_with(|| format!("cannot open {}", path.display()))?;
        // SAFETY: the converter moves the finished file into place and never writes to it again.
        let map = unsafe { Mmap::map(&file) }?;
        ensure!(
            stamp(&map)? == Stamp::of(database)?,
            "the records were packed from another database"
        );
        Self::read(Backing::File(map))
    }

    /// Packs a database in memory. This takes seconds for a whole game.
    #[cfg(feature = "sqlite")]
    pub fn from_connection(connection: &Connection) -> Result<Self> {
        let mut out = std::io::Cursor::new(Vec::new());
        write::pack(connection, &mut out, Stamp::default())?;
        let mut bytes = AlignedVec::new();
        bytes.extend_from_slice(out.get_ref());
        Self::read(Backing::Memory(bytes))
    }

    /// The packed file, or the same made in memory when it is absent or of another database. The
    /// text says why it was made.
    #[cfg(feature = "sqlite")]
    pub fn open_or_pack(database: &Path) -> Result<(Self, Option<String>)> {
        match Self::open(database) {
            Ok(records) => Ok((records, None)),
            Err(reason) => {
                let connection = shared::database::open_read_only(database)?;
                Ok((
                    Self::from_connection(&connection)?,
                    Some(format!("{reason:#}")),
                ))
            }
        }
    }

    fn read(backing: Backing) -> Result<Self> {
        let mut records = Self {
            backing,
            tables: [(0, None); TABLES],
            unsupported: [false; TABLES],
        };
        let bytes = records.data();
        stamp(bytes)?;
        let number = |at: usize| -> Result<usize> {
            ensure!(at + 8 <= bytes.len(), "the packed records are cut short");
            Ok(u64::from_le_bytes(array(bytes, at)).try_into()?)
        };
        let directory = number(24)?;
        ensure!(directory <= bytes.len(), "the packed records are cut short");
        let mut tables = [(0, None); TABLES];
        let mut unsupported = [false; TABLES];
        for (place, table) in tables.iter_mut().enumerate() {
            let at = directory + place * DIRECTORY_ENTRY;
            let (start, count) = (number(at)?, number(at + 8)?);
            if count as u64 == ABSENT || count as u64 == UNSUPPORTED {
                unsupported[place] = count as u64 == UNSUPPORTED;
                continue;
            }
            let end = count
                .checked_mul(ENTRY)
                .and_then(|length| length.checked_add(start));
            ensure!(
                end.is_some_and(|end| end <= bytes.len()),
                "the packed records are cut short"
            );
            *table = (start, Some(count));
        }
        records.tables = tables;
        records.unsupported = unsupported;
        Ok(records)
    }

    fn data(&self) -> &[u8] {
        match &self.backing {
            Backing::File(map) => map,
            Backing::Memory(bytes) => bytes,
        }
    }

    /// Whether the database had this table. One that lacks columns counts, and every question about
    /// it is an error.
    pub fn has(&self, table: Table) -> bool {
        self.tables[table as usize].1.is_some() || self.unsupported[table as usize]
    }

    fn find(&self, table: Table, key: u64) -> Answer<Option<Entry>> {
        let (start, Some(count)) = self.tables[table as usize] else {
            return Err(format!(
                "the converted data has no {table:?}; it is from an older converter"
            ));
        };
        let bytes = self.data();
        let key_at = |place: usize| u64::from_le_bytes(array(bytes, start + place * ENTRY));
        let place = first_not_before(count, |place| key_at(place) < key);
        if place == count || key_at(place) != key {
            return Ok(None);
        }
        let at = start + place * ENTRY;
        Ok(Some(Entry {
            key,
            start: u64::from_le_bytes(array(bytes, at + 8)),
            length: u32::from_le_bytes(array(bytes, at + 16)),
            tag: array(bytes, at + 20),
        }))
    }

    /// The ids that a table has a value for.
    pub fn ids(&self, table: Table) -> Vec<u32> {
        let (start, count) = self.tables[table as usize];
        // The high half of a key is empty where the key is an id.
        let id = |place: usize| u32::from_le_bytes(array(self.data(), start + place * ENTRY));
        (0..count.unwrap_or(0)).map(id).collect() // silent-ok: an absent table has no ids.
    }

    fn slice(&self, entry: &Entry) -> Answer<&[u8]> {
        let start = usize::try_from(entry.start).ok(); // silent-ok: the error is made below.
        start
            .and_then(|start| {
                let end = start.checked_add(entry.length as usize)?;
                self.data().get(start..end)
            })
            .ok_or_else(|| "a packed value reaches outside the file".to_owned())
    }

    fn value<T>(&self, table: Table, key: u64) -> Answer<Option<T>>
    where
        T: Archive,
        T::Archived:
            for<'a> CheckBytes<HighValidator<'a, Error>> + Deserialize<T, HighDeserializer<Error>>,
    {
        let Some(entry) = self.find(table, key)? else {
            return Ok(None);
        };
        decode(self.slice(&entry)?)
            .map(Some)
            .map_err(|error| format!("{table:?} {key:08X} cannot be decoded: {error}"))
    }

    /// The type of a record.
    pub fn record_type(&self, id: u32) -> Answer<Option<[u8; 4]>> {
        let entry = self.find(Table::Records, u64::from(id))?;
        Ok(entry.map(|entry| entry.tag))
    }

    /// The type and the subrecords of a record.
    pub fn record(
        &self,
        id: u32,
    ) -> Answer<Option<([u8; 4], shared::records::ArchivedRecordData)>> {
        let Some(entry) = self.find(Table::Records, u64::from(id))? else {
            return Ok(None);
        };
        let name = String::from_utf8_lossy(&entry.tag).into_owned();
        if entry.length == NOT_HELD {
            return Err(format!("the data of {name} {id:08X} is not packed"));
        }
        let data = decode(self.slice(&entry)?);
        let data = data.map_err(|error| format!("{name} {id:08X} cannot be decoded: {error}"))?;
        Ok(Some((entry.tag, data)))
    }

    /// Every record of a type, by its id.
    pub fn of_type(&self, tag: [u8; 4]) -> Answer<Vec<u32>> {
        // silent-ok: a type without records has no row.
        Ok(self.value(Table::Types, type_key(tag))?.unwrap_or_default())
    }

    /// The records of a type whose data holds these bytes anywhere.
    pub fn of_type_with(&self, tag: [u8; 4], bytes: [u8; 4]) -> Answer<Vec<u32>> {
        let mut found = Vec::new();
        for id in self.of_type(tag)? {
            let entry = self.find(Table::Records, u64::from(id))?;
            if let Some(entry) = entry.filter(|entry| entry.length != NOT_HELD)
                && self.slice(&entry)?.windows(4).any(|part| part == bytes)
            {
                found.push(id);
            }
        }
        Ok(found)
    }

    pub fn placed(&self, id: u32) -> Answer<Option<Placed>> {
        self.value(Table::Placed, u64::from(id))
    }

    /// The condition lists of a record, by kind and number. Those of a perk are not among them.
    pub fn lists(&self, owner: u32) -> Answer<Vec<List>> {
        // silent-ok: a record without lists has no row.
        Ok(self
            .value(Table::Lists, u64::from(owner))?
            .unwrap_or_default())
    }

    /// Whether the conditions of a perk are complete. `None` for a record that is no perk.
    pub fn perk(&self, id: u32) -> Answer<Option<bool>> {
        self.value(Table::Perks, u64::from(id))
    }

    /// The conditions of all lists of a record, list by list and in their order.
    pub fn conditions(&self, owner: u32) -> Answer<Vec<Condition>> {
        // silent-ok: a record without conditions has no row.
        Ok(self
            .value(Table::Items, u64::from(owner))?
            .unwrap_or_default())
    }

    /// How many conditions call each function.
    pub fn functions(&self) -> Answer<Vec<(u16, u64)>> {
        let (start, count) = self.tables[Table::Functions as usize];
        let Some(count) = count else {
            return Err("the converted data has no conditions".to_owned());
        };
        (0..count)
            .map(|place| {
                let key = u64::from_le_bytes(array(self.data(), start + place * ENTRY));
                let uses = self.value(Table::Functions, key)?;
                let function = u16::try_from(key).map_err(|error| error.to_string())?;
                Ok((function, uses.ok_or("a function without a count")?))
            })
            .collect()
    }

    /// The lines of a topic in their order.
    pub fn topic_lines(&self, topic: u32) -> Answer<Vec<u32>> {
        // silent-ok: a topic without lines has no row.
        Ok(self
            .value(Table::TopicLines, u64::from(topic))?
            .unwrap_or_default())
    }

    /// The topic of a line.
    pub fn line_topic(&self, line: u32) -> Answer<Option<u32>> {
        self.value(Table::LineTopics, u64::from(line))
    }

    pub fn details(&self, reference: u32) -> Answer<Option<Details>> {
        self.value(Table::Details, u64::from(reference))
    }

    /// The first link of a reference with this keyword, or without one.
    pub fn link(&self, reference: u32, keyword: Option<u32>) -> Answer<Option<Link>> {
        let links: Option<Vec<Link>> = self.value(Table::Links, u64::from(reference))?;
        let mut links = links.into_iter().flatten();
        Ok(links.find(|link| link.keyword == keyword))
    }

    /// The exterior cell of a square. A `stored` cell wins over others there. The persistent cell of
    /// the worldspace claims the place 0, 0 as well, but it is the last choice.
    pub fn exterior_cell(
        &self,
        worldspace: u32,
        (x, y): (i32, i32),
        stored: Option<u32>,
    ) -> Answer<Option<u32>> {
        let Some(key) = square_key(worldspace, x, y) else {
            return Ok(None);
        };
        let cells: Option<Vec<SquareCell>> = self.value(Table::Cells, key)?;
        let cells = cells.into_iter().flatten();
        let best = cells.min_by_key(|cell| (cell.is_persistent, Some(cell.id) != stored, cell.id));
        Ok(best.map(|cell| cell.id))
    }

    /// The location of a cell.
    pub fn cell_location(&self, cell: u32) -> Answer<Option<u32>> {
        self.value(Table::CellLocations, u64::from(cell))
    }

    pub fn is_cell_in_region(&self, cell: u32, region: u32) -> Answer<bool> {
        let regions: Option<Vec<u32>> = self.value(Table::CellRegions, u64::from(cell))?;
        Ok(regions.is_some_and(|regions| regions.contains(&region)))
    }

    pub fn scripts(&self, id: u32) -> Answer<Scripts> {
        // silent-ok: a record without scripts has no row.
        Ok(self
            .value(Table::Scripts, u64::from(id))?
            .unwrap_or_default())
    }

    /// The properties that a record gives one of its scripts.
    /// One that cannot be read gives the reason.
    pub fn script_properties(
        &self,
        id: u32,
        script: &str,
    ) -> Answer<Vec<Result<Property, String>>> {
        let scripts: Option<Vec<Script>> = self.value(Table::ScriptProperties, u64::from(id))?;
        let mut scripts = scripts.into_iter().flatten();
        let script = scripts.find(|found| found.name == script);
        // silent-ok: a script without properties has no row.
        Ok(script.map(|script| script.properties).unwrap_or_default())
    }

    /// What is wrong with rows of the database that were left out.
    pub fn damage(&self) -> Answer<Vec<String>> {
        // silent-ok: a file without damaged rows has none to tell.
        Ok(self.value(Table::Damage, 0)?.unwrap_or_default())
    }
}

/// Checks that this is a file of this version, and reads which database it was packed from.
fn stamp(bytes: &[u8]) -> Result<Stamp> {
    ensure!(
        bytes.len() >= HEADER && bytes[..8] == MAGIC,
        "no packed records"
    );
    let version = u32::from_le_bytes(array(bytes, 8));
    ensure!(
        version == VERSION,
        "packed records of version {version}, and this program reads {VERSION}"
    );
    Ok(Stamp {
        changes: u32::from_le_bytes(array(bytes, 12)),
        length: u64::from_le_bytes(array(bytes, 16)),
        sample: u64::from_le_bytes(array(bytes, 32)),
    })
}

fn decode<T>(bytes: &[u8]) -> Result<T, Error>
where
    T: Archive,
    T::Archived:
        for<'a> CheckBytes<HighValidator<'a, Error>> + Deserialize<T, HighDeserializer<Error>>,
{
    // The file keeps every value on a multiple of 16, and a mapping starts on a page.
    if bytes.as_ptr().align_offset(16) == 0 {
        return rkyv::from_bytes(bytes);
    }
    let mut aligned = AlignedVec::<16>::with_capacity(bytes.len());
    aligned.extend_from_slice(bytes);
    rkyv::from_bytes(&aligned)
}

/// The packed file. A game without the converter cannot make one.
#[cfg(not(feature = "sqlite"))]
impl Records {
    pub fn open_or_pack(database: &Path) -> Result<(Self, Option<String>)> {
        Self::open(database).map(|records| (records, None))
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;

    fn database(folder: &Path) -> std::path::PathBuf {
        let path = folder.join("skyrim_world.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE records (form_id INTEGER PRIMARY KEY, record_type TEXT, data BLOB);
                 INSERT INTO records VALUES (7, 'QUST', x'00'), (4000000000, 'ACHR', x'01'),
                    (9, 'LAND', x'02');
                 CREATE TABLE \"references\" (id INTEGER PRIMARY KEY, cell_id INTEGER,
                    base_form_id INTEGER, pos_x REAL);
                 INSERT INTO \"references\" VALUES (4000000000, 10, 5, 1.5);
                 CREATE TABLE cells (id INTEGER PRIMARY KEY, worldspace_id INTEGER, grid_x INTEGER,
                    grid_y INTEGER, flags INTEGER);
                 INSERT INTO cells VALUES (10, 60, 0, 0, 1024), (12, 60, 0, 0, 0), (11, 60, 0, 0, 0),
                    (13, 60, -1, 2, 0), (14, 60, 900000, 0, 0), (99, NULL, NULL, NULL, 1);
                 CREATE TABLE reference_linked_refs (reference_id INTEGER, position INTEGER,
                    keyword_id INTEGER, linked_ref_id INTEGER);
                 INSERT INTO reference_linked_refs VALUES (30, 1, NULL, 32), (30, 0, NULL, NULL),
                    (30, 2, 5, 33);
                 CREATE TABLE scripts (form_id INTEGER, script_name TEXT);
                 INSERT INTO scripts VALUES (30, 'b'), (30, 'A'), (31, x'00ff');",
            )
            .unwrap();
        path
    }

    #[test]
    fn answers_are_found_by_their_ids() {
        let folder = tempfile::tempdir().unwrap();
        let path = database(folder.path());
        let packed = write(&path, &folder.path().join(FILE_NAME)).unwrap();
        assert_eq!(packed.records, 3);
        let records = Records::open(&path).unwrap();
        assert_eq!(records.record_type(4_000_000_000), Ok(Some(*b"ACHR")));
        assert_eq!(records.record_type(8), Ok(None));
        assert_eq!(records.of_type(*b"QUST"), Ok(vec![7]));
        assert_eq!(records.of_type(*b"DIAL"), Ok(vec![]));
        assert!(records.record(9).unwrap_err().contains("not packed"));
        let placed = records.placed(4_000_000_000).unwrap().unwrap();
        assert_eq!((placed.cell, placed.base), (Some(10), Some(5)));
        // The database has only one of the three numbers.
        assert_eq!(placed.position, [Some(1.5), None, None]);
        // The cell of the whole worldspace comes last, a stored one first.
        assert_eq!(records.exterior_cell(60, (0, 0), None), Ok(Some(11)));
        assert_eq!(records.exterior_cell(60, (0, 0), Some(12)), Ok(Some(12)));
        assert_eq!(records.exterior_cell(60, (0, 0), Some(10)), Ok(Some(11)));
        assert_eq!(records.exterior_cell(60, (-1, 2), None), Ok(Some(13)));
        assert_eq!(records.exterior_cell(60, (i32::MAX, 0), None), Ok(None));
        let linked = |keyword| records.link(30, keyword).unwrap().map(|link| link.linked);
        assert_eq!(linked(None), Some(None));
        assert_eq!(linked(Some(5)), Some(Some(33)));
        assert_eq!(linked(Some(6)), None);
        assert_eq!(records.scripts(30).unwrap().names, ["A", "b"]);
        let damaged = records.scripts(31).unwrap();
        assert!(damaged.names.is_empty());
        assert!(damaged.unreadable[0].contains("a script name of 0000001F"));
        let damage = records.damage().unwrap();
        assert_eq!(damage.len(), 1);
        assert!(damage[0].contains("0000000E"));
    }

    #[test]
    fn a_table_that_the_database_lacks_is_an_error_and_not_an_empty_answer() {
        let records = Records::from_connection(&Connection::open_in_memory().unwrap()).unwrap();
        assert!(!records.has(Table::Lists));
        assert!(records.lists(1).unwrap_err().contains("older converter"));
        assert!(records.placed(1).is_err());
        assert_eq!(records.damage(), Ok(vec![]));
    }

    #[test]
    fn a_table_without_a_needed_column_is_there_but_answers_nothing() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch("CREATE TABLE condition_lists (owner_id INTEGER, owner_kind TEXT);")
            .unwrap();
        let records = Records::from_connection(&connection).unwrap();
        assert!(records.has(Table::Lists));
        assert!(records.lists(1).is_err());
    }

    #[test]
    fn a_damaged_property_spoils_only_itself() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE script_properties (form_id INTEGER, script_name TEXT,
                    property_index INTEGER, name TEXT, property_type INTEGER, status INTEGER,
                    value_count INTEGER);
                 CREATE TABLE script_property_values (form_id INTEGER, script_name TEXT,
                    property_index INTEGER, value_index INTEGER, object_form_id INTEGER,
                    alias_id INTEGER, string_value TEXT, integer_value INTEGER, float_bits INTEGER,
                    boolean_value INTEGER);
                 INSERT INTO script_properties VALUES (30, 'S', 0, 'Good', 3, 1, 1),
                    (30, 'S', 1, 'Bad', 3, 1, 1), (30, 'S', 2, x'00ff', 3, 1, 1),
                    (30, 'S', 'bad', 'Placeless', 3, 1, 1), (31, 'S', 0, 'Good', 3, 1, 1),
                    ('nobody', 'S', 0, 'Lost', 3, 1, 1);
                 INSERT INTO script_property_values VALUES
                    (30, 'S', 0, 0, NULL, NULL, NULL, 7, NULL, NULL),
                    (30, 'S', 1, 0, NULL, NULL, NULL, 'bad', NULL, NULL),
                    (31, 'S', 'bad', 0, NULL, NULL, NULL, 7, NULL, NULL);",
            )
            .unwrap();
        let records = Records::from_connection(&connection).unwrap();
        let properties = records.script_properties(30, "S").unwrap();
        let value = |place: usize| properties[place].as_ref().unwrap().values[0].clone();
        assert_eq!(value(0).unwrap().integer, Some(7));
        assert!(value(1).is_err());
        assert!(properties[2].is_err() && properties[3].is_err());
        assert_eq!(properties.len(), 4);
        let placeless_value = records.script_properties(31, "S").unwrap();
        assert!(placeless_value[0].is_ok() && placeless_value[1].is_err());
        assert_eq!(records.damage().unwrap().len(), 1);
    }

    #[test]
    fn a_database_of_the_same_size_and_age_with_other_contents_is_another_one() {
        let folder = tempfile::tempdir().unwrap();
        let path = database(folder.path());
        write(&path, &folder.path().join(FILE_NAME)).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        let place = bytes.windows(4).position(|part| part == b"QUST").unwrap();
        bytes[place..place + 4].copy_from_slice(b"GLOB");
        std::fs::write(&path, bytes).unwrap();
        assert!(Records::open(&path).is_err());
    }

    #[test]
    fn a_file_of_another_database_is_refused_and_made_again_in_memory() {
        let folder = tempfile::tempdir().unwrap();
        let path = database(folder.path());
        write(&path, &folder.path().join(FILE_NAME)).unwrap();
        Connection::open(&path)
            .unwrap()
            .execute("DELETE FROM records WHERE form_id = 7", [])
            .unwrap();
        assert!(Records::open(&path).is_err());
        let (records, made) = Records::open_or_pack(&path).unwrap();
        assert!(made.unwrap().contains("another database"));
        assert_eq!(records.record_type(7), Ok(None));
    }

    #[test]
    fn a_damaged_file_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = database(folder.path());
        let file = folder.path().join(FILE_NAME);
        write(&path, &file).unwrap();
        let whole = std::fs::read(&file).unwrap();
        std::fs::write(&file, &whole[..whole.len() - 40]).unwrap();
        assert!(Records::open(&path).is_err());
        std::fs::write(&file, b"short").unwrap();
        assert!(Records::open(&path).is_err());
    }
}
