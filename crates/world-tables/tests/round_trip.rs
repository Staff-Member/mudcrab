use rusqlite::{Connection, types::ValueRef};
use world_tables::{Error, Value, WorldTables, export};

fn database() -> Connection {
    let connection = Connection::open_in_memory().unwrap();
    connection
        .execute_batch(
            "CREATE TABLE things (id INTEGER PRIMARY KEY, kind TEXT, cell INTEGER, x REAL, odd, data BLOB);
             CREATE INDEX by_cell ON things(cell, kind);
             INSERT INTO things VALUES
                (30, 'DOOR', 5, 1.5, 'text', x'0102'),
                (10, 'NPC_', 5, 0.1, 7, NULL),
                (20, 'DOOR', NULL, -2.0, NULL, x''),
                (4000000000, 'ACHR', 4, 3.0, 2.5, x'FF');
             CREATE TABLE pairs (a INTEGER, b INTEGER, PRIMARY KEY (a, b)) WITHOUT ROWID;
             INSERT INTO pairs VALUES (2, 1), (1, 9), (1, 3);
             CREATE TABLE no_rows (id INTEGER PRIMARY KEY, name TEXT);
             CREATE VIRTUAL TABLE exterior_spatial USING rtree(id, minX, maxX, minY, maxY, +worldspace_id);
             INSERT INTO exterior_spatial VALUES (1, 10, 11, 0, 1, 60), (2, 5, 6, 0, 1, 60),
                (3, 7, 8, 0, 1, 61), (4, 20, 21, 0, 1, 60);
             CREATE TABLE record_overrides (id INTEGER);",
        )
        .unwrap();
    connection
}

fn ids(rows: world_tables::Rows<'_>) -> Vec<u32> {
    rows.map(|row| row.get("id").unwrap()).collect()
}

#[test]
fn every_value_comes_back_as_sqlite_has_it() {
    let connection = database();
    let tables = export::in_memory(&connection).unwrap();
    assert!(!tables.has_table("record_overrides") && !tables.has_table("exterior_spatial_node"));
    for name in ["things", "pairs", "no_rows", "exterior_spatial"] {
        let table = tables.table(name).unwrap();
        let order = if name == "pairs" { "a, b" } else { "rowid" };
        let mut statement = connection
            .prepare(&format!("SELECT * FROM {name} ORDER BY {order}"))
            .unwrap();
        let columns: Vec<_> = statement.column_names().map(str::to_owned).collect();
        assert!(table.column_names().eq(columns.iter()));
        let mut expected = statement.query([]).unwrap();
        let mut rows = table.rows();
        while let Some(wanted) = expected.next().unwrap() {
            let row = rows.next().unwrap();
            for (at, column) in columns.iter().enumerate() {
                let wanted = match wanted.get_ref(at).unwrap() {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(value) => Value::Integer(value),
                    ValueRef::Real(value) => Value::Real(value),
                    ValueRef::Text(value) => Value::Text(std::str::from_utf8(value).unwrap()),
                    ValueRef::Blob(value) => Value::Blob(value),
                };
                assert_eq!(row.value(column).unwrap(), wanted, "{name}.{column}");
            }
        }
        assert!(rows.next().is_none());
    }
}

#[test]
fn keys_find_their_rows_in_order() {
    let tables = export::in_memory(&database()).unwrap();
    let things = tables.table("things").unwrap();
    assert_eq!(ids(things.rows()), [10, 20, 30, 4_000_000_000]);
    let row = things.only("id", 4_000_000_000_u32).unwrap();
    assert_eq!(row.get::<&str>("kind").unwrap(), "ACHR");
    assert!(things.first("id", 11_u32).unwrap().is_none());
    assert!(matches!(things.only("id", 11_u32), Err(Error::NoRow(_))));
    // By cell, then by kind.
    let cell = things.find(&["cell"], &[5.into()]).unwrap();
    assert_eq!(cell.len(), 2);
    assert_eq!(ids(cell), [30, 10]);
    let both = things.find(&["cell", "kind"], &[5.into(), "NPC_".into()]);
    assert_eq!(ids(both.unwrap()), [10]);
    assert_eq!(ids(things.find(&["cell"], &[Value::Null]).unwrap()), [20]);
    // A lookup without an order would read everything, so it is refused.
    assert!(things.find(&["kind"], &["DOOR".into()]).is_err());
    let pairs = tables.table("pairs").unwrap();
    let of_one: Vec<u32> = pairs
        .find(&["a"], &[1.into()])
        .unwrap()
        .map(|row| row.get("b").unwrap())
        .collect();
    assert_eq!(of_one, [3, 9]);
}

#[test]
fn a_range_starts_inside_and_ends_before_its_limit() {
    let tables = export::in_memory(&database()).unwrap();
    let spatial = tables.table("exterior_spatial").unwrap();
    let found = spatial.find_range(
        &["worldspace_id", "minX"],
        &[60.into()],
        Value::Real(5.0),
        Value::Real(20.0),
    );
    assert_eq!(ids(found.unwrap()), [2, 1]);
}

#[test]
fn a_value_that_does_not_fit_is_an_error_that_names_it() {
    let tables = export::in_memory(&database()).unwrap();
    let row = tables.table("things").unwrap().only("id", 30).unwrap();
    assert!(row.get::<i32>("kind").is_err());
    assert_eq!(row.get::<Option<u8>>("cell").unwrap(), Some(5));
    let error = row.get::<u32>("odd").unwrap_err().to_string();
    assert!(error.contains("things.odd"), "{error}");
    let large = tables
        .table("things")
        .unwrap()
        .only("id", 4_000_000_000_u32)
        .unwrap();
    assert!(large.get::<i32>("id").is_err());
}

#[test]
fn a_damaged_file_is_refused_when_it_is_opened() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("world.tables");
    export::export(&database(), &path, [7; 24]).unwrap();
    assert!(WorldTables::open(&path).unwrap().has_column("things", "x"));
    assert!(!directory.path().join("world.partial").exists());
    let bytes = std::fs::read(&path).unwrap();
    assert!(WorldTables::from_bytes(bytes[..bytes.len() - 1].to_vec()).is_err());
    assert!(WorldTables::from_bytes(bytes[..20].to_vec()).is_err());
    let mut other = bytes;
    other[8] = 99;
    let error = WorldTables::from_bytes(other).unwrap_err().to_string();
    assert!(error.contains("version 99"), "{error}");
}

#[test]
fn columns_are_read_by_their_place_and_rows_come_sorted() {
    let tables = export::in_memory(&database()).unwrap();
    let things = tables.table("things").unwrap();
    let rows = things.rows_by(&["cell", "id"]).unwrap();
    let read = things
        .read_rows(rows, "cell, NULL, id", |row| {
            Ok((
                row.get::<Option<u32>>(0)?,
                row.get::<Option<u32>>(1)?,
                row.get::<u32>(2)?,
            ))
        })
        .unwrap();
    assert_eq!(
        read,
        [
            (None, None, 20),
            (Some(4), None, 4_000_000_000),
            (Some(5), None, 10),
            (Some(5), None, 30)
        ]
    );
    assert!(things.read("id, missing", |row| row.get::<u32>(0)).is_err());
    // `kind` is no key of its own.
    assert!(things.find(&["kind"], &["DOOR".into()]).is_err());
    assert_eq!(things.rows_where("kind", "DOOR").unwrap().count(), 2);
}

#[test]
fn a_table_is_found_with_any_capitals() {
    let connection = Connection::open_in_memory().unwrap();
    connection
        .execute_batch(
            "CREATE TABLE DOOR_LINKS (id INTEGER PRIMARY KEY); INSERT INTO DOOR_LINKS VALUES (7)",
        )
        .unwrap();
    let tables = export::in_memory(&connection).unwrap();
    assert!(tables.has_table("door_links") && tables.has_column("door_links", "id"));
    assert_eq!(ids(tables.table("door_links").unwrap().rows()), [7]);
    assert!(!tables.has_table("door_link"));
}

/// A kind that nobody writes is found when the file is opened, not when its value is read.
#[test]
fn a_value_of_an_unknown_kind_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("world.tables");
    let connection = Connection::open_in_memory().unwrap();
    connection
        .execute_batch("CREATE TABLE odd (x); INSERT INTO odd VALUES (7), (1.5), (8), (2.5)")
        .unwrap();
    export::export(&connection, &path, [7; 24]).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let kinds = bytes
        .windows(4)
        .position(|four| four == [1, 2, 1, 2])
        .unwrap();
    for wrong in [0, 9] {
        let mut bytes = bytes.clone();
        bytes[kinds + 1] = wrong;
        assert!(WorldTables::from_bytes(bytes).is_err(), "{wrong}");
    }
}
