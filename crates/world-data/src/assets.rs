//! Whether the converted data fits this program, asked from the packed tables.

use crate::tables::{self, WorldTables};
use color_eyre::eyre::{Result, WrapErr};
use shared::world_assets::{LodFacts, check_lod_package, check_schema};
use std::path::Path;

pub fn schema_version(tables: &WorldTables) -> Result<u32> {
    let schema = tables.table("schema_info");
    let row = schema.and_then(|table| {
        let row = table.rows().next();
        row.ok_or_else(|| tables::Error::NoRow("schema_info".into()))
    });
    row.and_then(|row| row.get("version"))
        .wrap_err("world database has no schema version")
}

pub fn validate_world_database(path: &Path) -> Result<u32> {
    let tables =
        tables::open(path).wrap_err_with(|| format!("failed to open {}", path.display()))?;
    check_schema(schema_version(&tables)?)
}

/// The mark of the build that the distant land and the tables belong to.
pub fn build_identity(tables: &WorldTables) -> Result<Option<String>> {
    let Some(builds) = tables.optional("lod_build") else {
        return Ok(None);
    };
    color_eyre::eyre::ensure!(
        builds.len() <= 1,
        "lod_build has multiple core build identities"
    );
    let identity = builds.column("build_identity").and_then(|column| {
        let row = builds.rows().next();
        row.map(|row| row.at(column)).transpose()
    });
    identity.wrap_err("reading core build identity from lod_build")
}

pub fn validate_lod_build_contract(assets_dir: &Path, converter_schema: u32) -> Result<u32> {
    let path = assets_dir.join("skyrim_world.db");
    let schema_version = validate_world_database(&path)?;
    let tables = tables::open(&path)?;
    let facts = LodFacts {
        schema_version,
        chunks: tables
            .optional("lod_chunks")
            .map(|table| table.len() as u64),
        build_identity: build_identity(&tables)?,
    };
    check_lod_package(assets_dir, converter_schema, &facts)
}

/// The plugins that the data was made of, in their load order.
pub fn load_order(tables: &WorldTables) -> Result<Vec<String>> {
    let plugins = tables.table("plugins")?;
    let rows = plugins.rows_by(&["priority"])?;
    Ok(rows
        .iter()
        .map(|row| row.get("name"))
        .collect::<tables::Result<_>>()?)
}

/// The names of the plugins at a place of the load order. There is one, unless the data is damaged.
pub fn plugins_with_priority(tables: &WorldTables, priority: u32) -> tables::Result<Vec<String>> {
    let plugins = tables.table("plugins")?;
    plugins
        .rows_where("priority", priority)?
        .map(|row| row.get("name"))
        .collect()
}
