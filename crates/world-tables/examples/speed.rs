use rusqlite::{Connection, OpenFlags};
use std::time::{Duration, Instant};
use world_tables::{Value, WorldTables};
fn us(d: Duration, n: usize) -> f64 {
    d.as_secs_f64() * 1e6 / n as f64
}
fn main() {
    let mut a = std::env::args().skip(1);
    let db = a.next().unwrap();
    let w = WorldTables::open(std::path::Path::new(&a.next().unwrap())).unwrap();
    for (mode, sql) in [
        ("as the game does", ""),
        ("mapped only", "PRAGMA mmap_size=4000000000"),
        ("lock held only", "PRAGMA locking_mode=EXCLUSIVE"),
        (
            "lock held + mapped",
            "PRAGMA locking_mode=EXCLUSIVE; PRAGMA mmap_size=4000000000",
        ),
    ] {
        println!("== {mode}");
        let c = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        c.execute_batch(sql).unwrap();
        for (table, key, n) in [
            ("references", "id", 4_000),
            ("records", "form_id", 4_000),
            ("references", "cell_id", 150),
        ] {
            let t = w.table(table).unwrap();
            let col = t.column(key).unwrap();
            let ids: Vec<i64> = (0..n)
                .filter_map(|i: usize| {
                    t.rows()
                        .nth((i * 7919) % t.len())
                        .unwrap()
                        .at::<Option<i64>>(col)
                        .unwrap()
                })
                .collect();
            let names: Vec<_> = t.column_names().map(|n| t.column(n).unwrap()).collect();
            let (mut old, mut new) = (Duration::ZERO, Duration::ZERO);
            let (mut s1, mut s2) = (0, 0);
            for _ in 0..2 {
                s1 = 0;
                s2 = 0;
                let s = Instant::now();
                let mut q = c
                    .prepare(&format!("SELECT * FROM \"{table}\" WHERE {key}=?1"))
                    .unwrap();
                for id in &ids {
                    let mut r = q.query([id]).unwrap();
                    while let Some(r) = r.next().unwrap() {
                        for i in 0..names.len() {
                            s1 += usize::from(
                                r.get_ref(i).unwrap().data_type() != rusqlite::types::Type::Null,
                            );
                        }
                    }
                }
                old = s.elapsed();
                let s = Instant::now();
                for id in &ids {
                    for r in t.find(&[key], &[Value::Integer(*id)]).unwrap() {
                        for &x in &names {
                            s2 += usize::from(!matches!(r.at::<Value>(x).unwrap(), Value::Null));
                        }
                    }
                }
                new = s.elapsed();
            }
            println!(
                "{table} by {key}: sqlite {:.2} us, file {:.2} us, {:.1}x, same {}",
                us(old, ids.len()),
                us(new, ids.len()),
                old.as_secs_f64() / new.as_secs_f64(),
                s1 == s2
            );
        }
        let (x, r) = (
            w.table("exterior_spatial").unwrap(),
            w.table("references").unwrap(),
        );
        let refs = r
            .columns([
                "base_form_id",
                "pos_x",
                "pos_y",
                "pos_z",
                "rot_x",
                "rot_y",
                "rot_z",
                "scale",
            ])
            .unwrap();
        let min_y = x.column("minY").unwrap();
        let id = x.column("id").unwrap();
        let cells: Vec<(f64, f64)> = (-20..20)
            .flat_map(|a| (-15..15).map(move |b| (f64::from(a) * 4096.0, f64::from(b) * 4096.0)))
            .collect();
        let (mut old, mut new) = (Duration::ZERO, Duration::ZERO);
        let (mut s1, mut s2) = (0_usize, 0_usize);
        for _ in 0..2 {
            s1 = 0;
            s2 = 0;
            let s = Instant::now();
            let mut q = c.prepare("SELECT r.base_form_id,r.pos_x,r.pos_y,r.pos_z,r.rot_x,r.rot_y,r.rot_z,r.scale FROM exterior_spatial x JOIN \"references\" r ON r.id=x.id WHERE x.worldspace_id=?1 AND x.minX>=?2 AND x.minX<?3 AND x.minY>=?4 AND x.minY<?5").unwrap();
            for &(cx, cy) in &cells {
                let mut z = q
                    .query(rusqlite::params![60, cx, cx + 4096.0, cy, cy + 4096.0])
                    .unwrap();
                while let Some(v) = z.next().unwrap() {
                    for i in 0..8 {
                        std::hint::black_box(v.get_ref(i).unwrap());
                    }
                    s1 += 1;
                }
            }
            old = s.elapsed();
            let s = Instant::now();
            for &(cx, cy) in &cells {
                for p in x
                    .find_range(
                        &["worldspace_id", "minX"],
                        &[60.into()],
                        Value::Real(cx),
                        Value::Real(cx + 4096.0),
                    )
                    .unwrap()
                {
                    let y: f64 = p.at(min_y).unwrap();
                    if y < cy || y >= cy + 4096.0 {
                        continue;
                    }
                    let row = r.only("id", p.at::<i64>(id).unwrap()).unwrap();
                    for c in refs {
                        std::hint::black_box(row.at::<Value>(c).unwrap());
                    }
                    s2 += 1;
                }
            }
            new = s.elapsed();
        }
        println!(
            "one map square: sqlite {:.0} us, file {:.0} us, {:.1}x, rows {s1} {s2}",
            us(old, cells.len()),
            us(new, cells.len()),
            old.as_secs_f64() / new.as_secs_f64()
        );
    }
}
