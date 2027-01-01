//! Writes the tables of an SQLite database as a world table file.

use crate::{
    Error, Result, Source, Value, WorldTables,
    format::{
        Column, Contents, HEADER, KIND_BLOB, KIND_INTEGER, KIND_REAL, KIND_TEXT, MAGIC, RowOrder,
        SOURCE, Store, TableEntry, VERSION,
    },
};
use rusqlite::{Connection, types::ValueRef};
use std::{
    fs::File,
    io::{BufWriter, Cursor, Seek, SeekFrom, Write},
    path::Path,
};

/// Large tables that only the converter reads. The rest of the database goes into the file.
const CONVERTER_ONLY: [&str; 5] = [
    "inhouse_source_records",
    "inhouse_localized_fields",
    "inhouse_terrain_source_order",
    "record_overrides",
    "record_diagnostics",
];

/// Orders beside the keys of the database. An R*Tree has none of its own.
const EXTRA_ORDERS: [(&str, &[&str]); 2] = [
    ("exterior_spatial", &["worldspace_id", "minX"]),
    ("lod_chunks_spatial", &["worldspace_id"]),
];

fn failed(error: rusqlite::Error) -> Error {
    Error::Format(format!("cannot read the database: {error}"))
}

/// Writes `path`. The file appears under its name only when it is complete.
pub fn export(connection: &Connection, path: &Path, source: Source) -> Result<()> {
    let partial = path.with_extension("partial");
    let mut file = BufWriter::with_capacity(1 << 20, File::create(&partial)?);
    write(connection, &mut file, source)?;
    file.into_inner()
        .map_err(|error| Error::Io(error.into_error()))?
        .sync_all()?;
    std::fs::rename(&partial, path)?;
    Ok(())
}

/// The tables of a database without a file between them.
pub fn in_memory(connection: &Connection) -> Result<WorldTables> {
    let mut bytes = Cursor::new(Vec::new());
    write(connection, &mut bytes, Source::default())?;
    WorldTables::from_bytes(bytes.into_inner())
}

struct Output<'w, W> {
    to: &'w mut W,
    at: usize,
}

impl<W: Write> Output<'_, W> {
    fn put(&mut self, bytes: &[u8]) -> Result<()> {
        self.to.write_all(bytes)?;
        self.at += bytes.len();
        Ok(())
    }

    /// Starts a part of the file on a multiple of eight.
    fn part(&mut self) -> Result<usize> {
        let padding = self.at.next_multiple_of(8) - self.at;
        self.put(&[0; 8][..padding])?;
        Ok(self.at)
    }
}

fn write(connection: &Connection, to: &mut (impl Write + Seek), source: Source) -> Result<()> {
    let mut out = Output { to, at: 0 };
    out.put(&[0; HEADER])?;
    let mut tables = Vec::new();
    for name in table_names(connection)? {
        tables.push(write_table(connection, &name, &mut out)?);
    }
    let start = out.part()?;
    let contents = serde_json::to_vec(&Contents { tables })
        .map_err(|error| Error::Format(error.to_string()))?;
    out.put(&contents)?;
    let mut header = [0; HEADER];
    header[..8].copy_from_slice(&MAGIC);
    header[8..12].copy_from_slice(&VERSION.to_le_bytes());
    header[16..24].copy_from_slice(&(start as u64).to_le_bytes());
    header[24..32].copy_from_slice(&(contents.len() as u64).to_le_bytes());
    header[SOURCE..HEADER].copy_from_slice(&source);
    out.to.seek(SeekFrom::Start(0))?;
    out.to.write_all(&header)?;
    out.to.flush()?;
    Ok(())
}

fn strings(connection: &Connection, sql: &str) -> Result<Vec<String>> {
    connection
        .prepare(sql)
        .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
        .map_err(failed)
}

fn table_names(connection: &Connection) -> Result<Vec<String>> {
    // `shadow` tables are how an R*Tree stores itself.
    let names = strings(
        connection,
        "SELECT name FROM pragma_table_list
         WHERE schema = 'main' AND type IN ('table', 'virtual') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'
         ORDER BY name",
    )?;
    Ok(names
        .into_iter()
        .filter(|name| !CONVERTER_ONLY.contains(&name.as_str()))
        .collect())
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn write_table<W: Write>(
    connection: &Connection,
    name: &str,
    out: &mut Output<'_, W>,
) -> Result<TableEntry> {
    let info: Vec<(String, String, u32)> = connection
        .prepare("SELECT name, type, pk FROM pragma_table_info(?1) ORDER BY cid")
        .and_then(|mut statement| {
            statement
                .query_map([name], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect()
        })
        .map_err(failed)?;
    let has_rowid = connection
        .prepare(&format!("SELECT rowid FROM {}", quoted(name)))
        .is_ok();
    let mut key: Vec<_> = (0..info.len()).filter(|&at| info[at].2 > 0).collect();
    key.sort_by_key(|&at| info[at].2);
    let stored_by = if has_rowid {
        "rowid".to_owned()
    } else {
        let names: Vec<_> = key.iter().map(|&at| quoted(&info[at].0)).collect();
        names.join(", ")
    };
    let select = |column: &str| {
        format!(
            "SELECT {} FROM {} ORDER BY {stored_by}",
            quoted(column),
            quoted(name)
        )
    };

    let mut columns = Vec::with_capacity(info.len());
    let mut rows = None;
    for (column, ..) in &info {
        let (written, count) = write_column(connection, &select(column), column, out)?;
        if *rows.get_or_insert(count) != count {
            return Err(Error::Format(format!("{name} changed while it was read")));
        }
        columns.push(written);
    }
    let rows = rows.unwrap_or(0); // silent-ok: a table always has a column

    let mut wanted = Vec::new();
    if !key.is_empty() {
        wanted.push(key);
    }
    wanted.extend(index_columns(connection, name)?);
    for (table, extra) in EXTRA_ORDERS {
        if table == name {
            let places = extra
                .iter()
                .filter_map(|name| info.iter().position(|(column, ..)| column == name));
            wanted.push(places.collect());
        }
    }
    let mut orders: Vec<RowOrder> = Vec::new();
    for places in wanted {
        if orders
            .iter()
            .any(|order| order.columns.starts_with(&places))
        {
            continue;
        }
        let keys = places
            .iter()
            .map(|&at| read_values(connection, &select(&info[at].0)))
            .collect::<Result<Vec<_>>>()?;
        orders.push(write_order(places, &keys, rows, out)?);
    }
    Ok(TableEntry {
        name: name.to_owned(),
        rows,
        columns,
        orders,
    })
}

/// The columns of each index that sorts whole rows by plain columns.
fn index_columns(connection: &Connection, table: &str) -> Result<Vec<Vec<usize>>> {
    let indexes: Vec<String> = connection
        .prepare("SELECT name FROM pragma_index_list(?1) WHERE partial = 0 ORDER BY seq DESC")
        .and_then(|mut statement| statement.query_map([table], |row| row.get(0))?.collect())
        .map_err(failed)?;
    let mut found = Vec::new();
    for index in indexes {
        let parts: Vec<(i64, String)> = connection
            .prepare("SELECT cid, coll FROM pragma_index_xinfo(?1) WHERE key = 1 ORDER BY seqno")
            .and_then(|mut statement| {
                statement
                    .query_map([index], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect()
            })
            .map_err(failed)?;
        let places: Option<Vec<usize>> = parts
            .iter()
            .map(|(place, collation)| {
                usize::try_from(*place)
                    .ok() // silent-ok: an index over an expression is left out
                    .filter(|_| collation == "BINARY")
            })
            .collect();
        found.extend(places);
    }
    Ok(found)
}

#[derive(Debug)]
enum Owned {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl Owned {
    fn value(&self) -> Value<'_> {
        match self {
            Self::Null => Value::Null,
            Self::Integer(value) => Value::Integer(*value),
            Self::Real(value) => Value::Real(*value),
            Self::Text(value) => Value::Text(value),
            Self::Blob(value) => Value::Blob(value),
        }
    }
}

fn read_values(connection: &Connection, sql: &str) -> Result<Vec<Owned>> {
    let mut values = Vec::new();
    each_value(connection, sql, |value| {
        values.push(match value {
            Value::Null => Owned::Null,
            Value::Integer(value) => Owned::Integer(value),
            Value::Real(value) => Owned::Real(value),
            Value::Text(value) => Owned::Text(value.to_owned()),
            Value::Blob(value) => Owned::Blob(value.to_vec()),
        });
        Ok(())
    })?;
    Ok(values)
}

fn write_order<W: Write>(
    columns: Vec<usize>,
    keys: &[Vec<Owned>],
    rows: usize,
    out: &mut Output<'_, W>,
) -> Result<RowOrder> {
    let count = u32::try_from(rows).map_err(|_| Error::Format("a table is too long".into()))?;
    let mut order: Vec<u32> = (0..count).collect();
    order.sort_by(|&a, &b| {
        keys.iter()
            .map(|key| key[a as usize].value().compare(&key[b as usize].value()))
            .find(|order| order.is_ne())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if order.iter().copied().eq(0..count) {
        return Ok(RowOrder {
            columns,
            rows: None,
        });
    }
    let at = out.part()?;
    for row in order {
        out.put(&row.to_le_bytes())?;
    }
    Ok(RowOrder {
        columns,
        rows: Some(at),
    })
}

fn each_value(
    connection: &Connection,
    sql: &str,
    mut each: impl FnMut(Value<'_>) -> Result<()>,
) -> Result<()> {
    let mut statement = connection.prepare(sql).map_err(failed)?;
    let mut rows = statement.query([]).map_err(failed)?;
    while let Some(row) = rows.next().map_err(failed)? {
        each(match row.get_ref(0).map_err(failed)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(value) => Value::Integer(value),
            ValueRef::Real(value) => Value::Real(value),
            ValueRef::Text(bytes) => Value::Text(std::str::from_utf8(bytes).map_err(|error| {
                Error::Format(format!("{sql} gives text that is not UTF-8: {error}"))
            })?),
            ValueRef::Blob(bytes) => Value::Blob(bytes),
        })?;
    }
    Ok(())
}

/// What a column holds, without its text and data.
#[derive(Default)]
struct Survey {
    /// The kind of each row, zero for a missing value.
    kinds: Vec<u8>,
    /// The number of each row, or the length of its text or data.
    numbers: Vec<u64>,
    seen: [bool; 5],
}

impl Survey {
    fn add(&mut self, value: Value<'_>) {
        let (kind, number) = match value {
            Value::Null => (0, 0),
            Value::Integer(value) => (KIND_INTEGER, value.cast_unsigned()),
            Value::Real(value) => (KIND_REAL, value.to_bits()),
            Value::Text(value) => (KIND_TEXT, value.len() as u64),
            Value::Blob(value) => (KIND_BLOB, value.len() as u64),
        };
        self.kinds.push(kind);
        self.numbers.push(number);
        self.seen[usize::from(kind)] = true;
    }

    /// The one kind of all values, if they have one.
    fn only_kind(&self) -> Option<u8> {
        let mut kinds = (1..=KIND_BLOB).filter(|&kind| self.seen[usize::from(kind)]);
        kinds.next().filter(|_| kinds.next().is_none())
    }
}

fn write_column<W: Write>(
    connection: &Connection,
    sql: &str,
    name: &str,
    out: &mut Output<'_, W>,
) -> Result<(Column, usize)> {
    let mut survey = Survey::default();
    // Text and data go into the file during this one pass. For numbers nothing is written.
    let heap = out.part()?;
    each_value(connection, sql, |value| {
        survey.add(value);
        match value {
            Value::Text(value) => out.put(value.as_bytes()),
            Value::Blob(value) => out.put(value),
            _ => Ok(()),
        }
    })?;
    let rows = survey.kinds.len();
    let present = if survey.seen[0] && survey.seen[1..].contains(&true) {
        let at = out.part()?;
        for eight in survey.kinds.chunks(8) {
            let bits = (0..eight.len()).filter(|&bit| eight[bit] != 0);
            out.put(&[bits.fold(0, |byte, bit| byte | 1 << bit)])?;
        }
        Some(at)
    } else {
        None
    };
    let store = match survey.only_kind() {
        None if survey.seen[1..].contains(&true) => write_mixed(&survey, heap, out)?,
        None => Store::Empty,
        Some(KIND_INTEGER) => write_integers(&survey, out)?,
        Some(KIND_REAL) => write_reals(&survey, out)?,
        Some(kind) => {
            let ends = out.part()?;
            let mut end = 0;
            for length in &survey.numbers {
                end += length;
                out.put(&end.to_le_bytes())?;
            }
            match kind {
                KIND_TEXT => Store::Text { ends, heap },
                _ => Store::Blob { ends, heap },
            }
        }
    };
    let column = Column {
        name: name.to_owned(),
        present,
        store,
    };
    Ok((column, rows))
}

fn write_mixed<W: Write>(survey: &Survey, heap: usize, out: &mut Output<'_, W>) -> Result<Store> {
    let kinds = out.part()?;
    out.put(&survey.kinds)?;
    let at = out.part()?;
    let mut start = 0;
    for (&kind, &number) in survey.kinds.iter().zip(&survey.numbers) {
        let (first, length) = if kind >= KIND_TEXT {
            (start, number)
        } else {
            (number, 0)
        };
        start += length;
        out.put(&first.to_le_bytes())?;
        out.put(&length.to_le_bytes())?;
    }
    Ok(Store::Mixed { kinds, at, heap })
}

fn write_integers<W: Write>(survey: &Survey, out: &mut Output<'_, W>) -> Result<Store> {
    let present = || {
        let pairs = survey.kinds.iter().zip(&survey.numbers);
        pairs.filter_map(|(&kind, &number)| (kind != 0).then_some(number.cast_signed()))
    };
    let base = present().min().unwrap_or(0); // silent-ok: this kind was seen, so there is one
    let span = present()
        .map(|value| value.wrapping_sub(base).cast_unsigned())
        .max()
        .unwrap_or(0); // silent-ok: as above
    let width: u8 = match span {
        0 => 0,
        1..=0xFF => 1,
        0x100..=0xFFFF => 2,
        0x1_0000..=0xFFFF_FFFF => 4,
        _ => 8,
    };
    let at = out.part()?;
    for (&kind, &number) in survey.kinds.iter().zip(&survey.numbers) {
        let above = match kind {
            0 => 0,
            _ => number.wrapping_sub(base.cast_unsigned()),
        };
        out.put(&above.to_le_bytes()[..usize::from(width)])?;
    }
    Ok(Store::Integers { at, width, base })
}

fn write_reals<W: Write>(survey: &Survey, out: &mut Output<'_, W>) -> Result<Store> {
    let values = || survey.numbers.iter().map(|&bits| f64::from_bits(bits));
    let exact = values().all(|value| f64::from(value as f32).to_bits() == value.to_bits());
    let at = out.part()?;
    for value in values() {
        if exact {
            out.put(&(value as f32).to_le_bytes())?;
        } else {
            out.put(&value.to_le_bytes())?;
        }
    }
    Ok(if exact {
        Store::Singles { at }
    } else {
        Store::Doubles { at }
    })
}
