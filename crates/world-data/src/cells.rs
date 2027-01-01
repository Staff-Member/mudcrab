//! The cells of the world for the game: the packed file.
//!
//! Where the converter is part of the program, as in tests, a world that is not packed is read from
//! its database.

#[cfg(feature = "sqlite")]
use crate::database::{ReferenceQuery, load_cell, load_large_references, load_placed_models};
use crate::{
    areas::{CellKey, CellPayload, LargeReferenceRows, ReferenceRow, WorldDatabaseFeatures},
    packed::Areas,
    tables::{Result as TableResult, WorldTables},
};
use color_eyre::eyre::Result;
use std::{collections::HashSet, path::Path};

enum From {
    Packed(Areas),
    #[cfg(feature = "sqlite")]
    Database(rusqlite::Connection, Box<ReferenceQuery>),
}

/// Answers what stands in a cell.
pub struct Cells {
    from: From,
    features: WorldDatabaseFeatures,
}

impl Cells {
    pub fn open(database: &Path, features: WorldDatabaseFeatures) -> Result<Self> {
        let from = match Areas::open(database) {
            Ok(areas) => From::Packed(areas),
            Err(error) => unpacked(database, features, error)?,
        };
        Ok(Self { from, features })
    }

    pub fn cell(&mut self, generation: u64, key: CellKey) -> Result<CellPayload> {
        match &mut self.from {
            From::Packed(areas) => areas.cell(self.features, generation, key),
            #[cfg(feature = "sqlite")]
            From::Database(connection, query) => load_cell(connection, query, generation, key),
        }
    }

    pub fn large_references(
        &mut self,
        key: CellKey,
        omissions: usize,
    ) -> Result<LargeReferenceRows> {
        match &mut self.from {
            From::Packed(areas) => areas.large_references(self.features, key, omissions),
            #[cfg(feature = "sqlite")]
            From::Database(connection, query) => {
                load_large_references(connection, query, key, omissions)
            }
        }
    }

    /// The placements in the exterior cells of a worldspace whose model lies in `folder`, which is
    /// in lower case with a `\\` at its end.
    pub fn placed_models(
        &mut self,
        tables: &WorldTables,
        worldspace_id: u32,
        folder: &str,
    ) -> Result<Vec<ReferenceRow>> {
        match &mut self.from {
            From::Packed(areas) => {
                let placed = placed_from(tables, folder)?;
                areas.exterior_references(self.features, worldspace_id, placed)
            }
            #[cfg(feature = "sqlite")]
            From::Database(connection, query) => {
                load_placed_models(connection, query, worldspace_id, folder)
            }
        }
    }
}

/// The references in any world whose base record has a model in `folder`.
pub fn placed_from(tables: &WorldTables, folder: &str) -> TableResult<Vec<u32>> {
    let statics = tables.table("statics")?;
    let [id, model] = statics.columns(["id", "model_path"])?;
    let mut bases = HashSet::new();
    for row in statics.rows() {
        let path: Option<&str> = row.at(model)?;
        if path.is_some_and(|path| is_in(path, folder)) {
            bases.insert(row.at::<u32>(id)?);
        }
    }
    let references = tables.table("references")?;
    let [id, base] = references.columns(["id", "base_form_id"])?;
    let mut placed = Vec::new();
    for row in references.rows() {
        let of: Option<u32> = row.at(base)?;
        if of.is_some_and(|of| bases.contains(&of)) {
            placed.push(row.at(id)?);
        }
    }
    Ok(placed)
}

fn is_in(path: &str, folder: &str) -> bool {
    path.len() >= folder.len()
        && path.bytes().zip(folder.bytes()).all(|(a, b)| {
            let a = if a == b'/' { b'\\' } else { a };
            a.to_ascii_lowercase() == b
        })
}

#[cfg(feature = "sqlite")]
fn unpacked(
    database: &Path,
    features: WorldDatabaseFeatures,
    reason: color_eyre::Report,
) -> Result<From> {
    tracing::info!("no packed areas ({reason:#}); reading the database");
    let connection = shared::database::open_read_only(database)?;
    let query = ReferenceQuery::for_connection(&connection, features)?;
    Ok(From::Database(connection, Box::new(query)))
}

#[cfg(not(feature = "sqlite"))]
fn unpacked(_: &Path, _: WorldDatabaseFeatures, reason: color_eyre::Report) -> Result<From> {
    Err(reason.wrap_err("no usable packed areas; `converter pack` writes them"))
}
