//! The layout of the file: a fixed header, the columns, and at the end a table of contents.
//!
//! All numbers are little-endian. The contents are checked once when the file is opened, so that
//! reading a value cannot leave the file afterwards.

use crate::{Error, Result, Value};
use serde::{Deserialize, Serialize};

pub(crate) const MAGIC: [u8; 8] = *b"MCWORLD\0";
/// Raise this with every change of the layout.
pub(crate) const VERSION: u32 = 2;
/// The magic, the version, four unused bytes, the start and length of the contents, and the mark of
/// the source.
pub(crate) const HEADER: usize = 56;
/// Where the mark of the source is.
pub(crate) const SOURCE: usize = 32;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Contents {
    pub tables: Vec<TableEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TableEntry {
    pub name: String,
    pub rows: usize,
    pub columns: Vec<Column>,
    pub orders: Vec<RowOrder>,
}

/// The rows sorted by some columns, equal ones in the order in which they are stored.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RowOrder {
    pub columns: Vec<usize>,
    /// Where the row numbers are, or `None` when the rows are stored in this order.
    pub rows: Option<usize>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Column {
    pub name: String,
    /// One bit for each row that has a value. `None` when all have one.
    pub present: Option<usize>,
    pub store: Store,
}

/// Where the values of a column are.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Store {
    /// No row has a value.
    Empty,
    /// Whole numbers of `width` bytes, each `base` lower than its value.
    Integers {
        at: usize,
        width: u8,
        base: i64,
    },
    /// Numbers that fit an `f32` exactly.
    Singles {
        at: usize,
    },
    Doubles {
        at: usize,
    },
    /// Text: the ends of all rows as `u64`, relative to `heap`.
    Text {
        ends: usize,
        heap: usize,
    },
    Blob {
        ends: usize,
        heap: usize,
    },
    /// Rows of different kinds: a byte for the kind of each row, and eight for the number, or for
    /// the start and the length of the text or data.
    Mixed {
        kinds: usize,
        at: usize,
        heap: usize,
    },
}

pub(crate) const KIND_INTEGER: u8 = 1;
pub(crate) const KIND_REAL: u8 = 2;
pub(crate) const KIND_TEXT: u8 = 3;
pub(crate) const KIND_BLOB: u8 = 4;

fn array<const N: usize>(bytes: &[u8], at: usize) -> [u8; N] {
    let mut value = [0; N];
    value.copy_from_slice(&bytes[at..at + N]);
    value
}

pub(crate) fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(array(bytes, at))
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(array(bytes, at))
}

fn slice(bytes: &[u8], ends: usize, heap: usize, row: usize) -> &[u8] {
    let end = u64_at(bytes, ends + row * 8) as usize;
    let start = match row {
        0 => 0,
        _ => u64_at(bytes, ends + (row - 1) * 8) as usize,
    };
    &bytes[heap + start..heap + end]
}

/// The file is checked when it is opened, and the converter writes only valid text.
fn text(bytes: &[u8]) -> Value<'_> {
    std::str::from_utf8(bytes).map_or(Value::Blob(bytes), Value::Text)
}

pub(crate) fn value<'a>(bytes: &'a [u8], column: &Column, rows: usize, row: usize) -> Value<'a> {
    assert!(row < rows, "row {row} of {rows}");
    if let Some(present) = column.present
        && bytes[present + row / 8] & (1 << (row % 8)) == 0
    {
        return Value::Null;
    }
    match column.store {
        Store::Empty => Value::Null,
        Store::Integers { at, width, base } => {
            let above = match width {
                0 => 0,
                1 => u64::from(bytes[at + row]),
                2 => u64::from(u16::from_le_bytes(array(bytes, at + row * 2))),
                4 => u64::from(u32_at(bytes, at + row * 4)),
                _ => u64_at(bytes, at + row * 8),
            };
            Value::Integer(base.wrapping_add_unsigned(above))
        }
        Store::Singles { at } => Value::Real(f32::from_le_bytes(array(bytes, at + row * 4)).into()),
        Store::Doubles { at } => Value::Real(f64::from_le_bytes(array(bytes, at + row * 8))),
        Store::Text { ends, heap } => text(slice(bytes, ends, heap, row)),
        Store::Blob { ends, heap } => Value::Blob(slice(bytes, ends, heap, row)),
        Store::Mixed { kinds, at, heap } => {
            let at = at + row * 16;
            let (first, length) = (u64_at(bytes, at), u64_at(bytes, at + 8) as usize);
            let data = || &bytes[heap + first as usize..heap + first as usize + length];
            match bytes[kinds + row] {
                KIND_INTEGER => Value::Integer(first.cast_signed()),
                KIND_REAL => Value::Real(f64::from_bits(first)),
                KIND_TEXT => text(data()),
                _ => Value::Blob(data()),
            }
        }
    }
}

pub(crate) fn read_contents(bytes: &[u8]) -> Result<Contents> {
    let fail = |reason: String| Err(Error::Format(reason));
    if bytes.len() < HEADER || bytes[..8] != MAGIC {
        return fail("this is not a world table file".into());
    }
    let version = u32_at(bytes, 8);
    if version != VERSION {
        return fail(format!(
            "version {version}, and this program reads {VERSION}"
        ));
    }
    let start = u64_at(bytes, 16) as usize;
    let contents = start
        .checked_add(u64_at(bytes, 24) as usize)
        .and_then(|end| bytes.get(start..end))
        .ok_or_else(|| {
            Error::Format("the contents are missing, so the file is cut short".into())
        })?;
    let contents: Contents =
        serde_json::from_slice(contents).map_err(|error| Error::Format(error.to_string()))?;
    for table in &contents.tables {
        check(bytes, start, table)
            .ok_or_else(|| Error::Format(format!("{} reaches outside the file", table.name)))?;
    }
    Ok(contents)
}

/// Whether every value of the table is inside the first `end` bytes.
fn check(bytes: &[u8], end: usize, table: &TableEntry) -> Option<()> {
    let rows = table.rows;
    let fits = |at: usize, count: usize, size: usize| {
        (at.checked_add(count.checked_mul(size)?)? <= end).then_some(())
    };
    for column in &table.columns {
        if let Some(present) = column.present {
            fits(present, rows.div_ceil(8), 1)?;
        }
        match column.store {
            Store::Empty => {}
            Store::Integers { at, width, .. } => {
                matches!(width, 0 | 1 | 2 | 4 | 8).then_some(())?;
                fits(at, rows, width.into())?;
            }
            Store::Singles { at } => fits(at, rows, 4)?,
            Store::Doubles { at } => fits(at, rows, 8)?,
            Store::Text { ends, heap } | Store::Blob { ends, heap } => {
                fits(ends, rows, 8)?;
                let mut last = 0;
                for row in 0..rows {
                    let next = u64_at(bytes, ends + row * 8);
                    (next >= last).then_some(())?;
                    last = next;
                }
                fits(heap, usize::try_from(last).ok()?, 1)?;
            }
            Store::Mixed { kinds, at, heap } => {
                fits(kinds, rows, 1)?;
                fits(at, rows, 16)?;
                let is_present = |row: usize| {
                    let mark = |present: usize| bytes[present + row / 8] & (1 << (row % 8)) != 0;
                    column.present.is_none_or(mark)
                };
                for row in (0..rows).filter(|row| is_present(*row)) {
                    match bytes[kinds + row] {
                        KIND_INTEGER | KIND_REAL => continue,
                        KIND_TEXT | KIND_BLOB => {}
                        _ => return None,
                    }
                    let start = usize::try_from(u64_at(bytes, at + row * 16)).ok()?;
                    let length = usize::try_from(u64_at(bytes, at + row * 16 + 8)).ok()?;
                    fits(heap.checked_add(start)?, length, 1)?;
                }
            }
        }
    }
    for order in &table.orders {
        order
            .columns
            .iter()
            .all(|&column| column < table.columns.len())
            .then_some(())?;
        if let Some(at) = order.rows {
            fits(at, rows, 4)?;
            (0..rows)
                .all(|row| (u32_at(bytes, at + row * 4) as usize) < rows)
                .then_some(())?;
        }
    }
    Some(())
}
