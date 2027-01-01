//! Reading a list of columns by their place in the list.

use crate::{ColumnIndex, Error, FromValue, Result, Row, Table, Value};
use std::cmp::Ordering;

/// One row with the chosen columns of a table.
#[derive(Clone, Copy)]
pub struct Picked<'a, 'c> {
    row: Row<'a>,
    columns: &'c [Option<ColumnIndex>],
}

impl<'a> Picked<'a, '_> {
    /// The value at a place of the list.
    pub fn get<T: FromValue<'a>>(&self, place: usize) -> Result<T> {
        match self.columns[place] {
            Some(column) => self.row.at(column),
            None => T::from_value(Value::Null).ok_or_else(|| {
                Error::Format(format!("column {place} of the list has no value here"))
            }),
        }
    }
}

impl<'a> Table<'a> {
    /// The places of `names`, a list with commas. `NULL` in it stands for a column without values.
    fn places(&self, names: &str) -> Result<Vec<Option<ColumnIndex>>> {
        names
            .split(',')
            .map(str::trim)
            .map(|name| match name {
                "NULL" => Ok(None),
                name => self.column(name).map(Some),
            })
            .collect()
    }

    /// Every row of the table with the columns of `names`. The first error ends it.
    pub fn read<T>(
        &self,
        names: &str,
        map: impl FnMut(&Picked<'a, '_>) -> Result<T>,
    ) -> Result<Vec<T>> {
        self.read_rows(self.rows(), names, map)
    }

    /// The same for some rows of this table.
    pub fn read_rows<T>(
        &self,
        rows: impl IntoIterator<Item = Row<'a>>,
        names: &str,
        mut map: impl FnMut(&Picked<'a, '_>) -> Result<T>,
    ) -> Result<Vec<T>> {
        let columns = self.places(names)?;
        rows.into_iter()
            .map(|row| {
                map(&Picked {
                    row,
                    columns: &columns,
                })
            })
            .collect()
    }

    /// Every row, sorted by some columns. Equal ones stay as they are stored.
    pub fn rows_by(&self, columns: &[&str]) -> Result<Vec<Row<'a>>> {
        let columns: Vec<_> = columns
            .iter()
            .map(|name| self.column(name))
            .collect::<Result<_>>()?;
        let mut rows: Vec<_> = self.rows().collect();
        rows.sort_by(|a, b| {
            columns
                .iter()
                .map(|&column| a.value_at(column).compare(&b.value_at(column)))
                .find(|order| order.is_ne())
                .unwrap_or(Ordering::Equal)
        });
        Ok(rows)
    }
}
