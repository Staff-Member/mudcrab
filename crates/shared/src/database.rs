//! Opening the converted world database for reading.

use rusqlite::{Connection, OpenFlags, Result};
use std::path::Path;

/// Opens `path` for a program that only reads it.
///
/// With SQLite's defaults every statement takes and drops the file lock, looks for a journal and
/// checks whether another program changed the file. On Windows that costs far more than a lookup by
/// key itself. So the shared lock is kept from the first read on, and pages are read from a mapping
/// of the file instead of being copied. Other readers are not affected; a writer has to wait until
/// the connection is closed.
pub fn open_read_only(path: impl AsRef<Path>) -> Result<Connection> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.execute_batch("PRAGMA locking_mode=EXCLUSIVE; PRAGMA mmap_size=0x7fff0000;")?;
    Ok(connection)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers_share_the_file_and_keep_it_mapped() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t VALUES (7)")
            .unwrap();
        let read = |connection: &Connection| -> i64 {
            connection
                .query_row("SELECT id FROM t", [], |row| row.get(0))
                .unwrap()
        };
        let (first, second) = (
            open_read_only(&path).unwrap(),
            open_read_only(&path).unwrap(),
        );
        assert_eq!((read(&first), read(&second)), (7, 7));
        let mapped: i64 = first
            .query_row("PRAGMA mmap_size", [], |row| row.get(0))
            .unwrap();
        assert!(mapped > 0);
        assert!(first.execute("INSERT INTO t VALUES (8)", []).is_err());
        assert!(open_read_only(directory.path().join("none.db")).is_err());
    }
}
