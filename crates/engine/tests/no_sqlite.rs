//! Guard: the game contains no SQLite. The converter works in a database and packs at its end what the
//! game reads (`docs/specs/converters/packed-world.md`).
//!
//! Without the crate no query can be written, so the dependencies are all there is to check. Tests
//! still make small worlds as databases, which is why `rusqlite` is a development dependency.
//!
//! This is about the engine that is built on its own, as players get it. A build of the whole workspace
//! shares features, so there the converter brings its SQLite into the engine as well.
//!
//! Only the packages of the system that runs this are listed. Those of others need not be downloaded.

use std::process::Command;

fn packages(extra: &[&str]) -> Vec<String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["tree", "-p", "engine", "-e", "normal,build"])
        .args([
            "--prefix",
            "none",
            "--format",
            "{p}",
            "--offline",
            "--locked",
        ])
        .args(extra)
        .output()
        .expect("cargo runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).expect("package names are UTF-8");
    text.lines()
        .filter_map(|line| line.split(' ').next())
        .map(str::to_owned)
        .collect()
}

fn of_sqlite(packages: &[String]) -> Vec<&String> {
    let named = |name: &&String| name.contains("sqlite");
    packages.iter().filter(named).collect()
}

#[test]
fn the_game_has_no_sqlite() {
    let packages = packages(&[]);
    assert!(
        packages.iter().any(|name| name == "world-tables"),
        "the dependencies were not listed"
    );
    assert!(
        of_sqlite(&packages).is_empty(),
        "SQLite is back in the game. Read the packed tables (`world_data::tables`) instead, and \
         depend on `shared`, `world-data` and `world-tables` without their `sqlite` feature."
    );
}

/// The check above would notice it.
#[test]
fn the_list_shows_sqlite_where_it_is() {
    assert!(!of_sqlite(&packages(&["--features", "streaming-fixture"])).is_empty());
}
