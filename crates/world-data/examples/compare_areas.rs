//! Packs the areas of a converted database into a folder, and compares every one with the database.
//! Usage: compare_areas <skyrim_world.db> <folder>
use color_eyre::{Result, eyre::ensure};
use std::{path::PathBuf, time::Instant};
use world_data::{
    areas::{CellKey, WorldDatabaseFeatures},
    cells::Cells,
    database::{ReferenceQuery, load_cell, load_large_references, load_placed_models},
    packed,
};

fn main() -> Result<()> {
    let mut arguments = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(database), Some(folder)) = (arguments.next(), arguments.next()) else {
        color_eyre::eyre::bail!("usage: compare_areas <skyrim_world.db> <folder>");
    };
    let started = Instant::now();
    let file = folder.join(packed::FILE_NAME);
    println!(
        "{:?} in {:?}",
        packed::write(&database, &file)?,
        started.elapsed()
    );
    let started = Instant::now();
    let areas = packed::Areas::open_file(&file, &database)?;
    println!("opened in {:?}", started.elapsed());

    let connection = shared::database::open_read_only(&database)?;
    let features = WorldDatabaseFeatures::default();
    let mut query = ReferenceQuery::for_connection(&connection, features)?;
    let (mut from_database, mut from_file) = (0.0, 0.0);
    let (mut cells, mut rows) = (0_u32, 0);
    for key in packed::cell_keys(&connection)? {
        let started = Instant::now();
        let wanted = load_cell(&connection, &mut query, 1, key)?;
        from_database += started.elapsed().as_secs_f64();
        let started = Instant::now();
        let found = areas.cell(features, 1, key)?;
        from_file += started.elapsed().as_secs_f64();
        ensure!(
            found.references == wanted.references
                && (found.cell_id, found.land_hide_flags, found.authors_land)
                    == (wanted.cell_id, wanted.land_hide_flags, wanted.authors_land),
            "{key:?} differs"
        );
        if let Some(first) = wanted.references.first() {
            ensure!(
                areas.reference(first.form_id)?.is_some(),
                "a reference is missing"
            );
        }
        cells += 1;
        rows += wanted.references.len();
    }
    let per_cell = |seconds: f64| seconds * 1e6 / f64::from(cells);
    println!(
        "{cells} cells with {rows} references are equal; one takes {:.1} us from the database and {:.1} us from the file",
        per_cell(from_database),
        per_cell(from_file)
    );
    let (mut from_database, mut from_file) = (0.0, 0.0);
    let mut squares = 0_u32;
    for (worldspace_id, grid_x, grid_y) in packed::large_buckets(&connection)? {
        let key = CellKey::Exterior {
            worldspace_id,
            grid_x,
            grid_y,
        };
        let started = Instant::now();
        let wanted = load_large_references(&connection, &mut query, key, 3)?;
        from_database += started.elapsed().as_secs_f64();
        let started = Instant::now();
        let found = areas.large_references(features, key, 3)?;
        from_file += started.elapsed().as_secs_f64();
        ensure!(
            found.references == wanted.references && found.missing == wanted.missing,
            "large references of {key:?} differ"
        );
        squares += 1;
    }
    println!(
        "{squares} squares of large references are equal: {:.1} us and {:.1} us",
        from_database * 1e6 / f64::from(squares.max(1)),
        from_file * 1e6 / f64::from(squares.max(1))
    );

    let tables = world_data::tables::open(&database)?;
    let mut packed = Cells::open(&database, features)?;
    for folder in ["landscape\\roads\\", "landscape\\mountains\\"] {
        let started = Instant::now();
        let mut wanted = load_placed_models(&connection, &mut query, 60, folder)?;
        let from_database = started.elapsed();
        let started = Instant::now();
        let mut found = packed.placed_models(&tables, 60, folder)?;
        let from_file = started.elapsed();
        wanted.sort_by_key(|row| row.form_id);
        found.sort_by_key(|row| row.form_id);
        ensure!(found == wanted, "the placements of {folder} differ");
        println!(
            "{} placements of {folder} are equal: {from_database:?} and {from_file:?}",
            found.len()
        );
    }
    Ok(())
}
