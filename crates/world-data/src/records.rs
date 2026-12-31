//! `world_records.pack`: the records of the world and what the conditions, the dialogue and the
//! scripts ask about them, for reading by a form id.
//!
//! The file holds a few tables. Each is a sorted list of keys that say where their values are, so an
//! answer is a binary search in memory. Nothing is read when the file is opened.

use crate::packed::{Stamp, array, first_not_before};
use color_eyre::{
    Result,
    eyre::{WrapErr, ensure, eyre},
};
use memmap2::Mmap;
use rkyv::{
    Archive, Deserialize, Serialize,
    api::high::{HighDeserializer, HighSerializer, HighValidator},
    bytecheck::CheckBytes,
    rancor::Error,
    ser::allocator::ArenaHandle,
    util::AlignedVec,
};
use rusqlite::{Connection, Row};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufWriter, Seek, SeekFrom, Write},
    path::Path,
};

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

/// How much [`write`] packed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packed {
    pub records: u64,
    pub bytes: u64,
    /// Why some tables are absent. A database of this converter has them all.
    pub absent: Vec<String>,
}

struct Entry {
    key: u64,
    start: u64,
    length: u32,
    tag: [u8; 4],
}

/// What the database has for a table.
enum Source {
    Rows(Vec<Entry>),
    Absent,
    Unsupported,
}

/// Writes values, and keeps the entries of the tables until the end.
struct Packer<W> {
    out: W,
    at: u64,
    tables: [Source; TABLES],
    absent: Vec<String>,
    damage: Vec<String>,
}

type Encoder<'a> = HighSerializer<AlignedVec, ArenaHandle<'a>, Error>;

impl<W: Write> Packer<W> {
    fn bytes(&mut self, key: u64, tag: [u8; 4], bytes: &[u8]) -> Result<Entry> {
        let entry = Entry {
            key,
            start: self.at,
            length: u32::try_from(bytes.len())?,
            tag,
        };
        ensure!(entry.length != NOT_HELD, "a value is too long to pack");
        self.out.write_all(bytes)?;
        let padding = bytes.len().next_multiple_of(16) - bytes.len();
        self.out.write_all(&[0; 16][..padding])?;
        self.at += (bytes.len() + padding) as u64;
        Ok(entry)
    }

    /// Keeps a table. One that the database does not have is absent, so that a question about it is
    /// an error; any other error ends the packing.
    fn keep(&mut self, table: Table, entries: Result<Vec<Entry>>) -> Result<()> {
        match entries {
            Ok(mut entries) => {
                entries.sort_by_key(|entry| entry.key);
                ensure!(
                    entries.windows(2).all(|pair| pair[0].key != pair[1].key),
                    "{table:?} has a key twice"
                );
                self.tables[table as usize] = Source::Rows(entries);
            }
            Err(error) => {
                let text = error.to_string();
                self.tables[table as usize] = if text.contains("no such table") {
                    Source::Absent
                } else if text.contains("no such column") {
                    Source::Unsupported
                } else {
                    return Err(error.wrap_err(format!("cannot pack {table:?}")));
                };
                self.absent.push(format!("{table:?}: {text}"));
            }
        }
        Ok(())
    }

    fn values<T>(&mut self, table: Table, values: Result<Vec<(u64, T)>>) -> Result<()>
    where
        T: for<'a> Serialize<Encoder<'a>>,
    {
        let entries = values.and_then(|values| {
            let values = values.into_iter();
            values
                .map(|(key, value)| {
                    let bytes = rkyv::to_bytes::<Error>(&value)?;
                    self.bytes(key, [0; 4], &bytes)
                })
                .collect()
        });
        self.keep(table, entries)
    }
}

fn rows<T>(
    connection: &Connection,
    sql: &str,
    map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let mut statement = connection.prepare(sql)?;
    let rows = statement.query_map([], map)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The rows of one key together. They must come in the order of the key.
fn grouped<T>(rows: Vec<(u64, T)>) -> Vec<(u64, Vec<T>)> {
    let mut groups: Vec<(u64, Vec<T>)> = Vec::new();
    for (key, value) in rows {
        match groups.last_mut() {
            Some((last, values)) if *last == key => values.push(value),
            _ => groups.push((key, vec![value])),
        }
    }
    groups
}

fn keyed<T>(
    connection: &Connection,
    sql: &str,
    mut map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<(u64, T)>> {
    rows(connection, sql, |row| {
        Ok((u64::from(row.get::<_, u32>(0)?), map(row)?))
    })
}

fn tag(record_type: &str) -> Result<[u8; 4]> {
    let tag = record_type.as_bytes().try_into();
    tag.wrap_err_with(|| format!("{record_type:?} is no record type"))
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

/// Packs `database` into `path`, which appears under its name only when it is complete.
pub fn write(database: &Path, path: &Path) -> Result<Packed> {
    let connection = shared::database::open_read_only(database)?;
    let stamp = Stamp::of(database)?;
    let partial = path.with_extension("partial");
    let mut file = BufWriter::with_capacity(1 << 20, File::create(&partial)?);
    let mut packed = pack(&connection, &mut file, stamp)?;
    file.into_inner()
        .map_err(std::io::IntoInnerError::into_error)?
        .sync_all()?;
    ensure!(
        Stamp::of(database)? == stamp,
        "the database changed while it was packed"
    );
    std::fs::rename(&partial, path)?;
    packed.bytes = std::fs::metadata(path)?.len();
    Ok(packed)
}

fn pack<W: Write + Seek>(connection: &Connection, out: W, stamp: Stamp) -> Result<Packed> {
    let mut packer = Packer {
        out,
        at: HEADER as u64,
        tables: [const { Source::Absent }; TABLES],
        absent: Vec::new(),
        damage: Vec::new(),
    };
    packer.out.write_all(&[0; HEADER])?;
    pack_records(connection, &mut packer)?;
    packer.values(Table::Placed, placed(connection))?;
    pack_conditions(connection, &mut packer)?;
    pack_places(connection, &mut packer)?;
    pack_scripts(connection, &mut packer)?;
    let damage = std::mem::take(&mut packer.damage);
    packer.values(Table::Damage, Ok(vec![(0, damage)]))?;

    let mut directory = Vec::with_capacity(TABLES);
    for table in &packer.tables {
        let entries = match table {
            Source::Rows(entries) => entries,
            Source::Absent => {
                directory.push((0, ABSENT));
                continue;
            }
            Source::Unsupported => {
                directory.push((0, UNSUPPORTED));
                continue;
            }
        };
        directory.push((packer.at, entries.len() as u64));
        for entry in entries {
            packer.out.write_all(&entry.key.to_le_bytes())?;
            packer.out.write_all(&entry.start.to_le_bytes())?;
            packer.out.write_all(&entry.length.to_le_bytes())?;
            packer.out.write_all(&entry.tag)?;
        }
        packer.at += (entries.len() * ENTRY) as u64;
    }
    let directory_at = packer.at;
    for (start, count) in &directory {
        packer.out.write_all(&start.to_le_bytes())?;
        packer.out.write_all(&count.to_le_bytes())?;
    }
    packer.out.seek(SeekFrom::Start(0))?;
    packer.out.write_all(&MAGIC)?;
    packer.out.write_all(&VERSION.to_le_bytes())?;
    packer.out.write_all(&stamp.changes.to_le_bytes())?;
    packer.out.write_all(&stamp.length.to_le_bytes())?;
    packer.out.write_all(&directory_at.to_le_bytes())?;
    packer.out.write_all(&stamp.sample.to_le_bytes())?;
    packer.out.flush()?;
    Ok(Packed {
        records: match &packer.tables[Table::Records as usize] {
            Source::Rows(entries) => entries.len() as u64,
            Source::Absent | Source::Unsupported => 0,
        },
        bytes: directory_at + (TABLES * DIRECTORY_ENTRY) as u64,
        absent: packer.absent,
    })
}

fn pack_records<W: Write>(connection: &Connection, packer: &mut Packer<W>) -> Result<()> {
    let mut types: BTreeMap<u64, Vec<u32>> = BTreeMap::new();
    let mut read = || -> Result<Vec<Entry>> {
        let left_out = WITHOUT_DATA.map(|name| format!("'{name}'")).join(",");
        // The data can be megabytes, so it is written row by row.
        let mut statement = connection.prepare(&format!(
            "SELECT form_id, record_type,
                CASE WHEN record_type IN ({left_out}) THEN NULL ELSE data END
             FROM records ORDER BY form_id"
        ))?;
        let mut rows = statement.query([])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            let id: u32 = row.get(0)?;
            let tag = tag(row.get_ref(1)?.as_str()?)?;
            types.entry(type_key(tag)).or_default().push(id);
            entries.push(match row.get_ref(2)?.as_blob_or_null()? {
                Some(data) => packer.bytes(u64::from(id), tag, data)?,
                None => Entry {
                    key: u64::from(id),
                    start: 0,
                    length: NOT_HELD,
                    tag,
                },
            });
        }
        Ok(entries)
    };
    let entries = read();
    let types = match &entries {
        Ok(_) => Ok(types.into_iter().collect()),
        Err(error) => Err(eyre!("{error}")),
    };
    packer.keep(Table::Records, entries)?;
    packer.values(Table::Types, types)
}

fn placed(connection: &Connection) -> Result<Vec<(u64, Placed)>> {
    let known: Vec<String> = rows(connection, "PRAGMA table_info(\"references\")", |row| {
        row.get(1)
    })?;
    // An older database has fewer columns.
    let columns = [
        "cell_id",
        "worldspace_id",
        "base_form_id",
        "is_exterior",
        "pos_x",
        "pos_y",
        "pos_z",
        "rot_x",
        "rot_y",
        "rot_z",
        "header_flags",
        "enable_parent_id",
        "enable_parent_flags",
    ]
    .map(|name| {
        let is_known = known.iter().any(|column| column == name);
        if is_known { name } else { "NULL" }
    });
    let sql = format!(
        "SELECT id,{} FROM \"references\" ORDER BY id",
        columns.join(",")
    );
    keyed(connection, &sql, |row| {
        Ok(Placed {
            cell: row.get(1)?,
            worldspace: row.get(2)?,
            base: row.get(3)?,
            is_exterior: row.get(4)?,
            position: [row.get(5)?, row.get(6)?, row.get(7)?],
            rotation: [row.get(8)?, row.get(9)?, row.get(10)?],
            header_flags: row.get(11)?,
            enable_parent: row.get(12)?,
            enable_parent_flags: row.get(13)?,
        })
    })
}

fn pack_conditions<W: Write>(connection: &Connection, packer: &mut Packer<W>) -> Result<()> {
    let lists = keyed(
        connection,
        "SELECT owner_id, owner_kind, parent_index, after_tag, after_index, complete
         FROM condition_lists ORDER BY owner_id, owner_kind, parent_index",
        |row| {
            Ok(List {
                owner_kind: row.get(1)?,
                index: row.get(2)?,
                after_tag: row.get(3)?,
                after_index: row.get(4)?,
                complete: row.get(5)?,
            })
        },
    );
    packer.values(Table::Lists, lists.map(grouped))?;
    let perks = keyed(
        connection,
        "SELECT id, conditions_complete FROM perks",
        |row| row.get::<_, bool>(1),
    );
    packer.values(Table::Perks, perks)?;
    let items = keyed(
        connection,
        "SELECT owner_id, owner_kind, parent_index, operator, flags, comparison_value,
            comparison_global_id, function_index, param1_raw, param1_form_id, param1_string,
            param2_raw, param2_form_id, param2_string, run_on, reference_id, param3
         FROM record_conditions ORDER BY owner_id, owner_kind, parent_index, position",
        |row| {
            let parameter = |column| -> rusqlite::Result<ConditionParameter> {
                Ok(ConditionParameter {
                    raw: row.get(column)?,
                    form: row.get(column + 1)?,
                    text: row.get(column + 2)?,
                })
            };
            Ok(Condition {
                owner_kind: row.get(1)?,
                list: row.get(2)?,
                operator: row.get(3)?,
                flags: row.get(4)?,
                value: row.get(5)?,
                global: row.get(6)?,
                function: row.get(7)?,
                parameters: [parameter(8)?, parameter(11)?],
                run_on: row.get(14)?,
                reference: row.get(15)?,
                run_on_argument: row.get(16)?,
            })
        },
    );
    packer.values(Table::Items, items.map(grouped))?;
    let functions = keyed(
        connection,
        "SELECT function_index, COUNT(*) FROM record_conditions GROUP BY function_index",
        |row| row.get::<_, u64>(1),
    );
    packer.values(Table::Functions, functions)?;
    let lines = keyed(
        connection,
        "SELECT topic_id, info_id FROM info_topics ORDER BY topic_id, position",
        |row| row.get::<_, u32>(1),
    );
    packer.values(Table::TopicLines, lines.map(grouped))?;
    let topics = keyed(
        connection,
        "SELECT info_id, topic_id FROM info_topics",
        |row| row.get::<_, u32>(1),
    );
    packer.values(Table::LineTopics, topics)
}

fn pack_places<W: Write>(connection: &Connection, packer: &mut Packer<W>) -> Result<()> {
    let details = keyed(
        connection,
        "SELECT reference_id, lock_level, open_by_default, map_marker, map_marker_flags
         FROM reference_details",
        |row| {
            Ok(Details {
                lock_level: row.get(1)?,
                open: row.get(2)?,
                is_marker: row.get(3)?,
                marker: row.get(4)?,
            })
        },
    );
    packer.values(Table::Details, details)?;
    let links = keyed(
        connection,
        "SELECT reference_id, keyword_id, linked_ref_id FROM reference_linked_refs
         ORDER BY reference_id, position",
        |row| {
            Ok(Link {
                keyword: row.get(1)?,
                linked: row.get(2)?,
            })
        },
    );
    packer.values(Table::Links, links.map(grouped))?;
    let cells = rows(
        connection,
        "SELECT worldspace_id, grid_x, grid_y, id, flags & 1024 FROM cells
         WHERE worldspace_id IS NOT NULL AND grid_x IS NOT NULL AND grid_y IS NOT NULL
         ORDER BY worldspace_id, grid_x, grid_y, flags & 1024, id",
        |row| {
            let cell = SquareCell {
                id: row.get(3)?,
                is_persistent: row.get::<_, u32>(4)? != 0,
            };
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, cell))
        },
    )
    .map(|cells| {
        let cells = cells.into_iter().filter_map(|(world, x, y, cell)| {
            let key = square_key(world, x, y);
            if key.is_none() {
                packer.damage.push(format!(
                    "cell {:08X} lies at {x}, {y}, where no place is; no position leads to it",
                    cell.id
                ));
            }
            Some((key?, cell))
        });
        grouped(cells.collect())
    });
    packer.values(Table::Cells, cells)?;
    let locations = keyed(
        connection,
        "SELECT cell_id, location_id FROM cell_environment WHERE location_id IS NOT NULL",
        |row| row.get::<_, u32>(1),
    );
    packer.values(Table::CellLocations, locations)?;
    let regions = keyed(
        connection,
        "SELECT cell_id, region_id FROM cell_regions ORDER BY cell_id, region_id",
        |row| row.get::<_, u32>(1),
    );
    packer.values(Table::CellRegions, regions.map(grouped))
}

fn pack_scripts<W: Write>(connection: &Connection, packer: &mut Packer<W>) -> Result<()> {
    let mut damage = Vec::new();
    // A damaged row leaves out only its own script, and the file says so.
    let scripts = rows(
        connection,
        "SELECT form_id, script_name FROM scripts ORDER BY form_id, script_name",
        |row| {
            let id = match row.get::<_, u32>(0) {
                Ok(id) => id,
                Err(error) => {
                    damage.push(format!(
                        "a scripts row has an unreadable form_id; its scripts do not attach: {error}"
                    ));
                    return Ok(None);
                }
            };
            Ok(match row.get::<_, String>(1) {
                Ok(name) => Some((u64::from(id), Ok(name))),
                Err(error) => Some((
                    u64::from(id),
                    Err(format!(
                        "a script name of {id:08X} cannot be read; that script does not attach: {error}"
                    )),
                )),
            })
        },
    );
    let scripts = scripts.map(|scripts| {
        let owners = grouped(scripts.into_iter().flatten().collect()).into_iter();
        let split = |rows: Vec<Readable<String>>| {
            let mut scripts = Scripts::default();
            for row in rows {
                match row {
                    Ok(name) => scripts.names.push(name),
                    Err(reason) => scripts.unreadable.push(reason),
                }
            }
            scripts
        };
        owners.map(|(owner, rows)| (owner, split(rows))).collect()
    });
    packer.values(Table::Scripts, scripts)?;
    let properties = script_properties(connection, &mut damage);
    packer.damage.append(&mut damage);
    packer.values(Table::ScriptProperties, properties)
}

fn script_properties(
    connection: &Connection,
    damage: &mut Vec<String>,
) -> Result<Vec<(u64, Vec<Script>)>> {
    type Owner = (u32, String);
    // A row whose owner cannot be read belongs to nothing. Without its place it still belongs to
    // the script, which then has a property that nobody can read.
    let mut key = |row: &Row<'_>| -> Option<(Owner, Readable<i64>)> {
        let owner = || -> rusqlite::Result<Owner> { Ok((row.get(0)?, row.get(1)?)) };
        let index = row.get(2).map_err(|error| error.to_string());
        owner()
            .map(|owner| (owner, index))
            .map_err(|error| {
                damage.push(format!("a script property has no readable owner: {error}"))
            })
            .ok() // silent-ok: the error is kept with the damage.
    };
    let mut scripts: BTreeMap<Owner, Vec<Readable<Property>>> = BTreeMap::new();
    let mut values: BTreeMap<(Owner, i64), Vec<Readable<PropertyValue>>> = BTreeMap::new();
    let found = rows(
        connection,
        "SELECT form_id, script_name, property_index, value_index, object_form_id, alias_id,
            string_value, integer_value, float_bits, boolean_value
         FROM script_property_values ORDER BY form_id, script_name, property_index, value_index",
        |row| {
            let value = || -> rusqlite::Result<PropertyValue> {
                Ok(PropertyValue {
                    index: row.get(3)?,
                    object: row.get(4)?,
                    alias: row.get(5)?,
                    string: row.get(6)?,
                    integer: row.get(7)?,
                    float_bits: row.get(8)?,
                    boolean: row.get(9)?,
                })
            };
            Ok(key(row).map(|key| (key, value().map_err(|error| error.to_string()))))
        },
    )?;
    let mut lost = Vec::new();
    for ((owner, index), value) in found.into_iter().flatten() {
        match index {
            Ok(index) => values.entry((owner, index)).or_default().push(value),
            Err(reason) => lost.push((owner, reason)),
        }
    }
    let properties = rows(
        connection,
        "SELECT form_id, script_name, property_index, name, property_type, status, value_count
         FROM script_properties ORDER BY form_id, script_name, property_index",
        |row| {
            let header = || -> rusqlite::Result<(String, i64, i64, i64)> {
                Ok((row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?))
            };
            Ok(key(row).map(|key| (key, header().map_err(|error| error.to_string()))))
        },
    )?;
    for ((owner, index), header) in properties.into_iter().flatten() {
        let property = match (index, header) {
            (Ok(index), Ok((name, kind, status, value_count))) => {
                let key = (owner, index);
                // silent-ok: a property without rows has no values, and its reader compares the count.
                let values = values.remove(&key).unwrap_or_default();
                let property = Property {
                    index,
                    name,
                    kind,
                    status,
                    value_count,
                    values,
                };
                scripts.entry(key.0).or_default().push(Ok(property));
                continue;
            }
            (Err(reason), _) | (_, Err(reason)) => Err(reason),
        };
        scripts.entry(owner).or_default().push(property);
    }
    for (owner, reason) in lost {
        scripts.entry(owner).or_default().push(Err(reason));
    }
    let scripts = scripts
        .into_iter()
        .map(|((owner, name), properties)| (u64::from(owner), Script { name, properties }));
    Ok(grouped(scripts.collect()))
}

#[derive(Debug)]
enum Backing {
    File(Mmap),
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
    pub fn from_connection(connection: &Connection) -> Result<Self> {
        let mut out = std::io::Cursor::new(Vec::new());
        pack(connection, &mut out, Stamp::default())?;
        let mut bytes = AlignedVec::new();
        bytes.extend_from_slice(out.get_ref());
        Self::read(Backing::Memory(bytes))
    }

    /// The packed file, or the same made in memory when it is absent or of another database. The
    /// text says why it was made.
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

#[cfg(test)]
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
