//! The cells of the world for the game: the packed file.
//!
//! Where the converter is part of the program, as in tests, a world that is not packed is read from
//! its database.

#[cfg(feature = "sqlite")]
use crate::database::{ReferenceQuery, load_cell, load_large_references};
use crate::{
    areas::{CellKey, CellPayload, LargeReferenceRows, WorldDatabaseFeatures},
    packed::Areas,
};
use color_eyre::eyre::Result;
use std::path::Path;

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
