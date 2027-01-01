//! The tables of the converted world that the game searches by more than one key, or reads whole at
//! the start. [`crate::packed`] and [`crate::records`] hold what the game looks up all the time.

use crate::packed::Stamp;
use color_eyre::eyre::WrapErr;
#[cfg(feature = "sqlite")]
use color_eyre::eyre::ensure;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};
use world_tables::Source;
#[cfg(feature = "sqlite")]
use world_tables::export;
pub use world_tables::{
    ColumnIndex, Error, FromValue, Picked, Result, Row, Rows, Table, Value, WorldTables,
};

/// The name of the file beside the database.
pub const FILE_NAME: &str = "world_tables.pack";

fn source(stamp: Stamp) -> Source {
    let mut source = Source::default();
    source[..8].copy_from_slice(&stamp.length.to_le_bytes());
    source[8..12].copy_from_slice(&stamp.changes.to_le_bytes());
    source[16..].copy_from_slice(&stamp.sample.to_le_bytes());
    source
}

/// Packs the tables of `database` into `path`. Gives the length of the file.
#[cfg(feature = "sqlite")]
pub fn write(database: &Path, path: &Path) -> color_eyre::Result<u64> {
    let connection = shared::database::open_read_only(database)?;
    let stamp = Stamp::of(database)?;
    export::export(&connection, path, source(stamp))?;
    ensure!(
        Stamp::of(database)? == stamp,
        "the database changed while its tables were packed"
    );
    Ok(path.metadata()?.len())
}

/// The tables that were opened last. Checking the file takes a while, and every system of the game
/// wants the same one.
type Opened = Option<(PathBuf, Source, Arc<WorldTables>)>;
static OPENED: Mutex<Opened> = Mutex::new(None);

/// The tables beside `database`. Where the converter is part of the program, they are made in memory
/// when the file is absent or of another database, which takes long for a whole game.
pub fn open(database: &Path) -> color_eyre::Result<Arc<WorldTables>> {
    let wanted = source(Stamp::of(database)?);
    let mut opened = OPENED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((path, source, tables)) = &*opened
        && path == database
        && *source == wanted
    {
        return Ok(tables.clone());
    }
    let path = database.with_file_name(FILE_NAME);
    let found = match WorldTables::open(&path) {
        Ok(tables) if tables.source() == wanted => Ok(tables),
        Ok(_) => Err("it was packed from another database".to_owned()),
        Err(error) => Err(error.to_string()),
    };
    let tables = match found {
        Ok(tables) => tables,
        Err(reason) => in_memory(database)
            .wrap_err_with(|| format!("{} is unusable: {reason}", path.display()))?,
    };
    let tables = Arc::new(tables);
    *opened = Some((database.to_owned(), wanted, tables.clone()));
    Ok(tables)
}

#[cfg(feature = "sqlite")]
fn in_memory(database: &Path) -> color_eyre::Result<WorldTables> {
    tracing::info!("packing the world tables now: {}", database.display());
    let connection = shared::database::open_read_only(database)?;
    Ok(export::in_memory(&connection)?)
}

#[cfg(not(feature = "sqlite"))]
fn in_memory(_database: &Path) -> color_eyre::Result<WorldTables> {
    color_eyre::eyre::bail!("`converter pack` makes this file")
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn the_file_is_used_until_the_database_changes() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("world.db");
        let change = |sql: &str| Connection::open(&database).unwrap().execute_batch(sql);
        let names = |tables: &WorldTables| -> Vec<String> {
            let rows = tables.table("plugins").unwrap().rows();
            rows.map(|row| row.get("name").unwrap()).collect()
        };
        change(
            "CREATE TABLE plugins (priority INTEGER PRIMARY KEY, name TEXT);
             INSERT INTO plugins VALUES (0, 'Skyrim.esm')",
        )
        .unwrap();
        let path = directory.path().join(FILE_NAME);
        assert_eq!(names(&open(&database).unwrap()), ["Skyrim.esm"]);
        assert!(!path.exists());
        assert_eq!(
            write(&database, &path).unwrap(),
            path.metadata().unwrap().len()
        );
        // The tables made in memory are still there. From now on only the file can answer.
        *OPENED.lock().unwrap() = None;
        let packed = WorldTables::open(&path).unwrap();
        assert_eq!(packed.source(), source(Stamp::of(&database).unwrap()));
        let first = open(&database).unwrap();
        assert!(first.is_mapped());
        assert_eq!(names(&first), ["Skyrim.esm"]);
        assert!(Arc::ptr_eq(&first, &open(&database).unwrap()));
        change("INSERT INTO plugins VALUES (1, 'Update.esm')").unwrap();
        assert_eq!(
            names(&open(&database).unwrap()),
            ["Skyrim.esm", "Update.esm"]
        );
    }
}
