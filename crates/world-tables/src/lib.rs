//! The tables of the converted world, read from one file without a database.
//!
//! The file holds each table column by column, and for each key the order of the rows under that
//! key. A lookup is a binary search in the mapped file: nothing is parsed or copied at the start,
//! and any number of threads can read at once. The converter writes the file, see [`export`].
//!
//! A row keeps the meaning it had in SQLite, where a column can hold a value of any type: a
//! [`Value`] is read, and turned into the type that the caller asks for.

#[cfg(feature = "sqlite")]
pub mod export;
mod format;
mod value;

use format::{Contents, TableEntry};
use std::{cmp::Ordering, collections::HashMap, fmt, fs::File, io, ops::Range, path::Path};

pub use value::{FromValue, Value};

/// Why the file or a value in it cannot be used.
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// The file is not one of ours, is of another version, or is cut short.
    Format(String),
    NoTable(String),
    NoColumn {
        table: String,
        column: String,
    },
    /// A value that does not fit the type the caller asked for.
    Value {
        table: String,
        column: String,
        found: String,
    },
    /// A lookup of exactly one row found none.
    NoRow(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Format(reason) => write!(f, "unusable world tables: {reason}"),
            Self::NoTable(table) => write!(f, "no such table: {table}"),
            Self::NoColumn { table, column } => write!(f, "no such column: {table}.{column}"),
            Self::Value {
                table,
                column,
                found,
            } => write!(f, "{table}.{column} holds {found}, which does not fit here"),
            Self::NoRow(table) => write!(f, "no matching row in {table}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

enum Bytes {
    Mapped(memmap2::Mmap),
    Owned(Vec<u8>),
}

impl std::ops::Deref for Bytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        match self {
            Self::Mapped(map) => map,
            Self::Owned(bytes) => bytes,
        }
    }
}

/// All tables of a converted world.
pub struct WorldTables {
    bytes: Bytes,
    tables: HashMap<String, TableEntry>,
}

impl fmt::Debug for WorldTables {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WorldTables({} tables)", self.tables.len())
    }
}

impl WorldTables {
    /// Maps the file at `path`.
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        // SAFETY: the converter writes the file under another name and moves it into place when it is
        // complete, so nothing changes a file that is in use.
        let map = unsafe { memmap2::Mmap::map(&file) }?;
        Self::new(Bytes::Mapped(map))
    }

    /// Reads tables that are already in memory.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        Self::new(Bytes::Owned(bytes))
    }

    fn new(bytes: Bytes) -> Result<Self> {
        let Contents { tables } = format::read_contents(&bytes)?;
        let tables = tables
            .into_iter()
            .map(|table| (table.name.clone(), table))
            .collect();
        Ok(Self { bytes, tables })
    }

    pub fn has_table(&self, name: &str) -> bool {
        self.tables.contains_key(name)
    }

    pub fn has_column(&self, table: &str, column: &str) -> bool {
        self.tables
            .get(table)
            .is_some_and(|table| table.columns.iter().any(|entry| entry.name == column))
    }

    pub fn table_names(&self) -> impl Iterator<Item = &str> {
        self.tables.keys().map(String::as_str)
    }

    pub fn table(&self, name: &str) -> Result<Table<'_>> {
        let entry = self
            .tables
            .get(name)
            .ok_or_else(|| Error::NoTable(name.to_owned()))?;
        Ok(Table {
            bytes: &self.bytes,
            entry,
        })
    }
}

/// One table. Rows without a key come in the order in which the converter wrote them.
#[derive(Clone, Copy)]
pub struct Table<'a> {
    bytes: &'a [u8],
    entry: &'a TableEntry,
}

/// The place of a column in its table, for loops that read many rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColumnIndex(usize);

impl<'a> Table<'a> {
    pub fn len(&self) -> usize {
        self.entry.rows
    }

    pub fn is_empty(&self) -> bool {
        self.entry.rows == 0
    }

    pub fn column_names(&self) -> impl Iterator<Item = &'a str> {
        self.entry.columns.iter().map(|column| column.name.as_str())
    }

    pub fn column(&self, name: &str) -> Result<ColumnIndex> {
        self.entry
            .columns
            .iter()
            .position(|column| column.name == name)
            .map(ColumnIndex)
            .ok_or_else(|| Error::NoColumn {
                table: self.entry.name.clone(),
                column: name.to_owned(),
            })
    }

    pub fn columns<const N: usize>(&self, names: [&str; N]) -> Result<[ColumnIndex; N]> {
        let mut found = [ColumnIndex(0); N];
        for (slot, name) in found.iter_mut().zip(names) {
            *slot = self.column(name)?;
        }
        Ok(found)
    }

    pub fn rows(&self) -> Rows<'a> {
        Rows {
            table: *self,
            order: Order::Stored,
            range: 0..self.entry.rows,
        }
    }

    /// The rows whose `columns` equal `key`. A key whose columns are the first ones of a written
    /// order is searched, and the rows come in that order. Anything else is an error, so that no
    /// lookup reads a whole table unnoticed; use [`Self::rows`] with a filter for that.
    pub fn find(&self, columns: &[&str], key: &[Value<'_>]) -> Result<Rows<'a>> {
        let (order, places) = self.order_for(columns)?;
        Ok(self.search(order, &places[..key.len()], key, |_| Ordering::Equal))
    }

    /// The rows whose first `columns` equal `key`, and whose next one is in `from..to`.
    pub fn find_range(
        &self,
        columns: &[&str],
        key: &[Value<'_>],
        from: Value<'_>,
        to: Value<'_>,
    ) -> Result<Rows<'a>> {
        let (order, places) = self.order_for(columns)?;
        let ranged = places[key.len()];
        Ok(self.search(order, &places[..key.len()], key, |row| {
            let value = self.value(row, ColumnIndex(ranged));
            if value.compare(&from) == Ordering::Less {
                Ordering::Less
            } else if value.compare(&to) == Ordering::Less {
                Ordering::Equal
            } else {
                Ordering::Greater
            }
        }))
    }

    /// The first row whose `column` equals `key`.
    pub fn first(&self, column: &str, key: impl Into<Value<'a>>) -> Result<Option<Row<'a>>> {
        Ok(self.find(&[column], &[key.into()])?.next())
    }

    /// The one row that must be there.
    pub fn only(&self, column: &str, key: impl Into<Value<'a>>) -> Result<Row<'a>> {
        self.first(column, key)?
            .ok_or_else(|| Error::NoRow(self.entry.name.clone()))
    }

    fn order_for(&self, columns: &[&str]) -> Result<(Order, Vec<usize>)> {
        let mut places = Vec::with_capacity(columns.len());
        for name in columns {
            places.push(self.column(name)?.0);
        }
        let order = self
            .entry
            .orders
            .iter()
            .find(|order| order.columns.starts_with(&places))
            .ok_or_else(|| {
                Error::Format(format!(
                    "{} has no order by {}",
                    self.entry.name,
                    columns.join(", ")
                ))
            })?;
        Ok((order.rows.map_or(Order::Stored, Order::Listed), places))
    }

    fn search(
        &self,
        order: Order,
        places: &[usize],
        key: &[Value<'_>],
        then: impl Fn(usize) -> Ordering,
    ) -> Rows<'a> {
        // SQL's `=` never matches a missing value, but the callers ask for one with this too, where
        // they said `IS`.
        let compare = |position: usize| {
            let row = self.stored_row(order, position);
            places
                .iter()
                .zip(key)
                .map(|(&place, key)| self.value(row, ColumnIndex(place)).compare(key))
                .find(|order| order.is_ne())
                .unwrap_or_else(|| then(row))
        };
        let start = partition(0..self.entry.rows, |at| compare(at) == Ordering::Less);
        let end = partition(start..self.entry.rows, |at| compare(at) == Ordering::Equal);
        Rows {
            table: *self,
            order,
            range: start..end,
        }
    }

    fn stored_row(&self, order: Order, position: usize) -> usize {
        match order {
            Order::Stored => position,
            Order::Listed(at) => format::u32_at(self.bytes, at + position * 4) as usize,
        }
    }

    fn value(&self, row: usize, column: ColumnIndex) -> Value<'a> {
        format::value(
            self.bytes,
            &self.entry.columns[column.0],
            self.entry.rows,
            row,
        )
    }
}

/// The first position in `range` that does not pass `before`.
fn partition(range: Range<usize>, before: impl Fn(usize) -> bool) -> usize {
    let (mut low, mut high) = (range.start, range.end);
    while low < high {
        let middle = low + (high - low) / 2;
        if before(middle) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

#[derive(Clone, Copy)]
enum Order {
    Stored,
    /// Where the list of row numbers starts.
    Listed(usize),
}

/// Rows of a table, in one of its orders.
#[derive(Clone)]
pub struct Rows<'a> {
    table: Table<'a>,
    order: Order,
    range: Range<usize>,
}

impl<'a> Rows<'a> {
    fn row(&self, position: usize) -> Row<'a> {
        Row {
            table: self.table,
            row: self.table.stored_row(self.order, position),
        }
    }
}

impl<'a> Iterator for Rows<'a> {
    type Item = Row<'a>;

    fn next(&mut self) -> Option<Row<'a>> {
        let position = self.range.next()?;
        Some(self.row(position))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.range.size_hint()
    }
}

impl DoubleEndedIterator for Rows<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let position = self.range.next_back()?;
        Some(self.row(position))
    }
}

impl ExactSizeIterator for Rows<'_> {}

/// One row of a table.
#[derive(Clone, Copy)]
pub struct Row<'a> {
    table: Table<'a>,
    row: usize,
}

impl<'a> Row<'a> {
    pub fn get<T: FromValue<'a>>(&self, column: &str) -> Result<T> {
        self.at(self.table.column(column)?)
    }

    pub fn at<T: FromValue<'a>>(&self, column: ColumnIndex) -> Result<T> {
        let value = self.table.value(self.row, column);
        T::from_value(value).ok_or_else(|| Error::Value {
            table: self.table.entry.name.clone(),
            column: self.table.entry.columns[column.0].name.clone(),
            found: value.describe(),
        })
    }

    pub fn value(&self, column: &str) -> Result<Value<'a>> {
        Ok(self.table.value(self.row, self.table.column(column)?))
    }
}
