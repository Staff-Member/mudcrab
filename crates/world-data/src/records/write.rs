//! Writes `world_records.pack` from the converted database.

use super::*;
use color_eyre::eyre::eyre;
use rkyv::{api::high::HighSerializer, ser::allocator::ArenaHandle};
use rusqlite::Row;
use std::{
    collections::BTreeMap,
    io::{BufWriter, Seek, SeekFrom, Write},
};

/// How much [`write`] packed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packed {
    pub records: u64,
    pub bytes: u64,
    /// Why some tables are absent. A database of this converter has them all.
    pub absent: Vec<String>,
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

pub(super) fn pack<W: Write + Seek>(
    connection: &Connection,
    out: W,
    stamp: Stamp,
) -> Result<Packed> {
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
