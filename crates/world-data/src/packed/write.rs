//! Writes `world_areas.pack` from the converted database.

use super::*;
use crate::database::{ReferenceQuery, load_cell, load_large_references};
use rusqlite::Connection;
use std::{
    collections::BTreeMap,
    io::{BufWriter, Write},
};

/// How much [`write`] packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packed {
    pub cells: usize,
    pub references: usize,
    pub bytes: u64,
}

/// Packs `database` into `path`, which appears under its name only when it is complete.
pub fn write(database: &Path, path: &Path) -> Result<Packed> {
    let connection = shared::database::open_read_only(database)?;
    let stamp = Stamp::of(database)?;
    let mut query = ReferenceQuery::for_connection(&connection, WorldDatabaseFeatures::default())?;
    let partial = path.with_extension("partial");
    let mut file = BufWriter::with_capacity(1 << 20, File::create(&partial)?);
    file.write_all(&[0; HEADER])?;
    let mut at = HEADER as u64;
    let mut areas: Vec<(Key, u64, u64)> = Vec::new();
    let mut places: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    let mut put = |key: Key, area: &Area| -> Result<()> {
        let bytes = rkyv::to_bytes::<Error>(area)?;
        file.write_all(&bytes)?;
        let padding = bytes.len().next_multiple_of(16) - bytes.len();
        file.write_all(&[0; 16][..padding])?;
        areas.push((key, at, bytes.len() as u64));
        at += (bytes.len() + padding) as u64;
        Ok(())
    };
    let cells = cell_keys(&connection)?;
    for (number, &key) in cells.iter().enumerate() {
        let payload = load_cell(&connection, &mut query, 0, key)
            .wrap_err_with(|| format!("cannot pack {key:?}"))?;
        for (row, reference) in payload.references.iter().enumerate() {
            places
                .entry(reference.form_id)
                .or_insert((u32::try_from(number)?, u32::try_from(row)?));
        }
        put(
            key_of(key),
            &Area {
                cell_id: payload.cell_id,
                land_hide_flags: payload.land_hide_flags,
                authors_land: payload.authors_land,
                missing: 0,
                references: payload.references,
            },
        )?;
    }
    for (worldspace_id, grid_x, grid_y) in large_buckets(&connection)? {
        let key = CellKey::Exterior {
            worldspace_id,
            grid_x,
            grid_y,
        };
        let rows = load_large_references(&connection, &mut query, key, 0)?;
        put(
            (LARGE, worldspace_id, grid_x, grid_y),
            &Area {
                cell_id: 0,
                land_hide_flags: 0,
                authors_land: false,
                missing: u32::try_from(rows.missing)?,
                references: rows.references,
            },
        )?;
    }
    // The references name cells by their place in the sorted list.
    let mut order: Vec<usize> = (0..areas.len()).collect();
    order.sort_by_key(|&number| areas[number].0);
    let mut sorted_place = vec![0_u32; areas.len()];
    for (place, &number) in order.iter().enumerate() {
        sorted_place[number] = u32::try_from(place)?;
    }
    let areas_at = at;
    let mut lists = Vec::with_capacity(areas.len() * AREA_ENTRY + places.len() * REFERENCE_ENTRY);
    for number in order {
        let ((kind, id, x, y), start, length) = areas[number];
        for value in [kind, id, x.cast_unsigned(), y.cast_unsigned()] {
            lists.extend(value.to_le_bytes());
        }
        lists.extend(start.to_le_bytes());
        lists.extend(length.to_le_bytes());
    }
    let references_at = areas_at + (areas.len() * AREA_ENTRY) as u64;
    for (id, (number, row)) in &places {
        for value in [*id, sorted_place[*number as usize], *row] {
            lists.extend(value.to_le_bytes());
        }
    }
    file.write_all(&lists)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&MAGIC)?;
    file.write_all(&VERSION.to_le_bytes())?;
    file.write_all(&stamp.changes.to_le_bytes())?;
    for value in [
        stamp.length,
        areas_at,
        areas.len() as u64,
        references_at,
        places.len() as u64,
        stamp.sample,
        sum(&lists),
    ] {
        file.write_all(&value.to_le_bytes())?;
    }
    file.into_inner()
        .map_err(std::io::IntoInnerError::into_error)?
        .sync_all()?;
    ensure!(
        Stamp::of(database)? == stamp,
        "the database changed while it was packed"
    );
    std::fs::rename(&partial, path)?;
    Ok(Packed {
        cells: cells.len(),
        references: places.len(),
        bytes: std::fs::metadata(path)?.len(),
    })
}

/// Every key that the game can ask for: one for each exterior square, and every other cell, also one
/// that only its references name.
pub fn cell_keys(connection: &Connection) -> Result<Vec<CellKey>> {
    let mut statement = connection.prepare(
        "SELECT DISTINCT worldspace_id,grid_x,grid_y,NULL FROM cells
         WHERE worldspace_id IS NOT NULL AND grid_x IS NOT NULL AND grid_y IS NOT NULL
         UNION ALL SELECT NULL,NULL,NULL,id FROM cells
         WHERE worldspace_id IS NULL OR grid_x IS NULL OR grid_y IS NULL
         UNION ALL SELECT DISTINCT NULL,NULL,NULL,r.cell_id FROM \"references\" r
         WHERE r.cell_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM cells c WHERE c.id=r.cell_id)",
    )?;
    let keys = statement
        .query_map([], |row| {
            Ok(match row.get::<_, Option<u32>>(3)? {
                Some(cell) => CellKey::Interior(cell),
                None => CellKey::Exterior {
                    worldspace_id: row.get(0)?,
                    grid_x: row.get(1)?,
                    grid_y: row.get(2)?,
                },
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(keys)
}

/// The squares that have large references. A database from before them has none.
pub fn large_buckets(connection: &Connection) -> Result<Vec<(u32, i32, i32)>> {
    let present: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='large_references')",
        [],
        |row| row.get(0),
    )?;
    if !present {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare(
        "SELECT DISTINCT worldspace_id,grid_x,grid_y FROM large_references
         WHERE typeof(worldspace_id)='integer' AND typeof(grid_x)='integer' AND typeof(grid_y)='integer'",
    )?;
    let buckets = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(buckets)
}
