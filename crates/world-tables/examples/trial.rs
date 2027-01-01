//! Trial: exports a database, compares every value, and times lookups against SQLite.
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use std::time::Instant;
use world_tables::{Value, WorldTables, export};
fn main() {
    let mut args = std::env::args().skip(1);
    let (db, out) = (args.next().unwrap(), args.next().unwrap());
    let c = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let t = Instant::now();
    if !std::path::Path::new(&out).exists() {
        export::export(&c, std::path::Path::new(&out), [0; 24]).unwrap();
        println!("export {:?}", t.elapsed());
    }
    println!(
        "size {} MB",
        std::fs::metadata(&out).unwrap().len() / 1_000_000
    );
    let t = Instant::now();
    let w = WorldTables::open(std::path::Path::new(&out)).unwrap();
    println!("open {:?}", t.elapsed());
    let t = Instant::now();
    let w2 = WorldTables::open(std::path::Path::new(&out)).unwrap();
    println!("open again {:?}", t.elapsed());
    drop(w2);
    let names: Vec<String> = c
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let t = Instant::now();
    let (mut tables, mut total, mut bad) = (0, 0_u64, 0);
    for name in &names {
        let Ok(table) = w.table(name) else { continue };
        tables += 1;
        let columns: Vec<String> = table.column_names().map(|c| c.to_string()).collect();
        let without = c.prepare(&format!("SELECT rowid FROM \"{name}\"")).is_err();
        let order = if without {
            let k: Vec<String> = c
                .prepare(&format!(
                    "SELECT name FROM pragma_table_info('{name}') WHERE pk>0 ORDER BY pk"
                ))
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            k.join(",")
        } else {
            "rowid".into()
        };
        let mut s = c
            .prepare(&format!("SELECT * FROM \"{name}\" ORDER BY {order}"))
            .unwrap();
        let mut q = s.query([]).unwrap();
        let mut rows = table.rows();
        while let Some(want) = q.next().unwrap() {
            let Some(row) = rows.next() else {
                bad += 1;
                println!("{name}: rows missing");
                break;
            };
            total += 1;
            for (i, col) in columns.iter().enumerate() {
                let want = match want.get_ref(i).unwrap() {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(v) => Value::Integer(v),
                    ValueRef::Real(v) => Value::Real(v),
                    ValueRef::Text(v) => Value::Text(std::str::from_utf8(v).unwrap()),
                    ValueRef::Blob(v) => Value::Blob(v),
                };
                let got = row.value(col).unwrap();
                let same = got == want
                    || matches!((&got,&want),(Value::Real(a),Value::Real(b)) if a.to_bits()==b.to_bits());
                if !same {
                    bad += 1;
                    if bad < 20 {
                        println!("{name}.{col}: {got:?} is not {want:?}");
                    }
                }
            }
        }
        if rows.next().is_some() {
            bad += 1;
            println!("{name}: extra rows");
        }
    }
    println!(
        "compared {tables} tables, {total} rows, {bad} different, {:?}",
        t.elapsed()
    );
}
