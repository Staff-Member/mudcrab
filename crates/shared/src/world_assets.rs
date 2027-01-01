//! Database and LOD package startup contracts shared by the runtime and launcher.
use color_eyre::{Result, eyre::WrapErr};
#[cfg(feature = "sqlite")]
use rusqlite::Connection;
use serde::Deserialize;
use std::path::Path;

/// The font of the game's HUD, in the asset folder. Packs converted before this file existed, and
/// games without the font movie, do not have it.
pub const HUD_FONT: &str = "interface/fonts/hud.ttf";

/// The models under `effects/` that are drawn: a cobweb, and the fires of hearths and fire pits.
/// The fires are cards whose converted shapes and materials the engine draws; their particles,
/// where they have some, are not converted.
const DRAWN_EFFECTS: [&str; 5] = [
    "effects/fxcobwebroundwall01.nif",
    "effects/fxfirewithembers01.nif",
    "effects/fxfirewithembers02.nif",
    "effects/fxfirewithembers03.nif",
    "effects/fxfirewithemberslogs01.nif",
];

/// Whether a converted model is the fire of a hearth, a fire pit or a campfire. `path` is its
/// place in the asset folder, with forward slashes.
#[must_use]
pub fn is_fire_model(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    [
        "meshes/clutter/woodfires/",
        "meshes/effects/fxfirewithembers",
    ]
    .iter()
    .any(|start| path.starts_with(start))
}

/// Converts a stored model path to the GLB requested by world streaming.
pub fn streamed_model_path(path: &str) -> Option<String> {
    // silent-ok: ordinary streaming uses the presence of a drawable path.
    classify_streamed_model_path(path).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamedModelExclusion {
    Effects,
    Sky,
    Other,
}

/// Reports the path exclusions that large-reference promotion can identify.
pub fn classify_streamed_model_path(path: &str) -> Result<String, StreamedModelExclusion> {
    // Converted assets are published with lowercase canonical paths, so the
    // lookup must lowercase too (matching world-inspect's resolver).
    // The filename is no marker signal: forges and the Civil War map flags carry
    // "marker" and must draw. Editor markers are excluded by the base record's
    // `Is Marker` flag (`spawned_model_path`) and, inside a mesh, by the converter's
    // `EditorMarker` shape rule; the folder rules below stay as path-convention guards.
    let normalized = path.replace('\\', "/").to_ascii_lowercase();
    let normalized = normalized.trim_start_matches("./");
    let without_prefix = normalized
        .strip_prefix("meshes/")
        .unwrap_or(normalized)
        .trim_start_matches("./");
    if !is_safe_relative_asset_path(without_prefix) {
        return Err(StreamedModelExclusion::Other);
    }
    let relative = without_prefix
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/");
    let relative = std::path::Path::new(&relative);
    if relative.as_os_str().is_empty() || relative.starts_with("markers") {
        return Err(StreamedModelExclusion::Other);
    }
    // STAND-IN(#916): The ordinary streamer skips these models. Promotion uses the same filter.
    if relative.starts_with("sky") {
        return Err(StreamedModelExclusion::Sky);
    }
    if relative.starts_with("effects")
        && !DRAWN_EFFECTS
            .iter()
            .any(|drawn| relative == std::path::Path::new(drawn))
    {
        return Err(StreamedModelExclusion::Effects);
    }
    let mut converted = std::path::PathBuf::from("meshes").join(relative);
    converted.set_extension("glb");
    Ok(converted.to_string_lossy().replace('\\', "/"))
}

/// Rejects a database-supplied relative path that could escape the assets
/// root once re-rooted under `meshes/` with `PathBuf::join`. A `..` segment
/// walks back out of the base directory, and a rooted or drive-prefixed path
/// makes `PathBuf::join` replace the base entirely instead of appending to it
/// (see the `std::path::PathBuf::push` docs). Every component must therefore
/// be a plain, non-empty path segment.
fn is_safe_relative_asset_path(path: &str) -> bool {
    std::path::Path::new(path)
        .components()
        .all(|component| matches!(component, std::path::Component::Normal(_)))
}

#[cfg(feature = "sqlite")]
pub fn validate_world_database(path: &Path) -> Result<u32> {
    let connection = crate::database::open_read_only(path)
        .wrap_err_with(|| format!("failed to open {}", path.display()))?;
    let version: u32 = connection
        .query_row("SELECT version FROM schema_info LIMIT 1", [], |row| {
            row.get(0)
        })
        .wrap_err("world database has no schema version")?;
    check_schema(version)
}

/// Gives the version back when this program reads it.
pub fn check_schema(version: u32) -> Result<u32> {
    color_eyre::eyre::ensure!(
        crate::supports_runtime_world_database_schema(version),
        "world database schema {version} is unsupported; supported versions are {} through {}",
        crate::MIN_RUNTIME_WORLD_DATABASE_SCHEMA_VERSION,
        crate::WORLD_DATABASE_SCHEMA_VERSION
    );
    Ok(version)
}

/// What the converted world says of its distant land.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LodFacts {
    pub schema_version: u32,
    /// How many chunks are listed, or `None` without a list.
    pub chunks: Option<u64>,
    pub build_identity: Option<String>,
}

#[cfg(feature = "sqlite")]
fn lod_facts(connection: &Connection) -> Result<LodFacts> {
    use rusqlite::OptionalExtension as _;
    let has_table = |name: &str| -> Result<bool> {
        Ok(connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [name],
            |row| row.get(0),
        )?)
    };
    let chunks = if has_table("lod_chunks")? {
        Some(connection.query_row("SELECT count(*) FROM lod_chunks", [], |row| row.get(0))?)
    } else {
        None
    };
    let build_identity = if has_table("lod_build")? {
        let sql = "SELECT build_identity FROM lod_build WHERE id=1";
        connection.query_row(sql, [], |row| row.get(0)).optional()?
    } else {
        None
    };
    Ok(LodFacts {
        schema_version: connection
            .query_row("SELECT version FROM schema_info", [], |row| row.get(0))?,
        chunks,
        build_identity,
    })
}

#[cfg(feature = "sqlite")]
pub fn validate_lod_build_contract(assets_dir: &Path, converter_schema: u32) -> Result<u32> {
    let database_path = assets_dir.join("skyrim_world.db");
    validate_world_database(&database_path)?;
    let connection = crate::database::open_read_only(&database_path)
        .wrap_err_with(|| format!("failed to open {}", database_path.display()))?;
    check_lod_package(assets_dir, converter_schema, &lod_facts(&connection)?)
}

/// Checks the files of the distant land against what the world says of them.
pub fn check_lod_package(
    assets_dir: &Path,
    converter_schema: u32,
    facts: &LodFacts,
) -> Result<u32> {
    let version = facts.schema_version;
    let manifest_path = assets_dir.join("lod-manifest.json");
    let Some(chunk_count) = facts.chunks else {
        color_eyre::eyre::ensure!(
            version < crate::WORLD_DATABASE_LOD_SCHEMA_VERSION && !manifest_path.exists(),
            "world database has no LOD chunk table"
        );
        return Ok(version);
    };
    if !manifest_path.is_file() {
        color_eyre::eyre::ensure!(
            chunk_count == 0,
            "world database contains {chunk_count} LOD chunks but {} is missing",
            manifest_path.display()
        );
        return Ok(version);
    }

    let conversion: LodProducerManifest = serde_json::from_slice(
        &std::fs::read(assets_dir.join("conversion-manifest.json"))
            .wrap_err("LOD package has no conversion producer manifest")?,
    )
    .wrap_err("invalid LOD conversion producer manifest")?;
    color_eyre::eyre::ensure!(
        conversion.schema_version == crate::LOD_CONVERTER_SCHEMA_VERSION,
        "LOD conversion producer is stale; reconvert assets with converter schema {}",
        crate::LOD_CONVERTER_SCHEMA_VERSION
    );

    let bytes = std::fs::read(&manifest_path)
        .wrap_err_with(|| format!("failed to read {}", manifest_path.display()))?;
    check_lod_manifest(facts, &bytes, converter_schema)?;
    Ok(version)
}

/// Checks the manifest against database rows, including rows in an uncommitted generation.
/// The caller checks the conversion producer manifest separately.
#[cfg(feature = "sqlite")]
pub fn validate_lod_manifest(
    connection: &Connection,
    bytes: &[u8],
    converter_schema: u32,
) -> Result<()> {
    check_lod_manifest(&lod_facts(connection)?, bytes, converter_schema)
}

fn check_lod_manifest(facts: &LodFacts, bytes: &[u8], converter_schema: u32) -> Result<()> {
    let chunk_count = facts
        .chunks
        .ok_or_else(|| color_eyre::eyre::eyre!("world database has no LOD chunk table"))?;
    let manifest: LodBuildManifest =
        serde_json::from_slice(bytes).wrap_err("invalid LOD build manifest")?;
    color_eyre::eyre::ensure!(
        manifest.land_texture_repeats_per_cell == crate::LAND_TEXTURE_REPEATS_PER_CELL,
        "LOD terrain texture scale is stale; rebuild LOD metadata for {} repeats per cell",
        crate::LAND_TEXTURE_REPEATS_PER_CELL
    );
    color_eyre::eyre::ensure!(
        converter_schema == crate::LOD_CONVERTER_SCHEMA_VERSION
            && manifest.converter_schema == converter_schema
            && manifest.world_database_schema == crate::WORLD_DATABASE_SCHEMA_VERSION
            && facts.schema_version == crate::WORLD_DATABASE_SCHEMA_VERSION,
        "LOD manifest schema is stale; reconvert assets with converter schema {converter_schema} and world database schema {}",
        crate::WORLD_DATABASE_SCHEMA_VERSION
    );
    color_eyre::eyre::ensure!(
        is_canonical_sha256(&manifest.build_identity),
        "LOD manifest build identity is not a lowercase SHA-256 digest"
    );
    let database_identity = facts
        .build_identity
        .as_ref()
        .ok_or_else(|| color_eyre::eyre::eyre!("world database has no LOD build identity"))?;
    color_eyre::eyre::ensure!(
        *database_identity == manifest.build_identity,
        "LOD database and manifest build identities do not match"
    );
    color_eyre::eyre::ensure!(
        chunk_count == manifest.chunks,
        "LOD manifest declares {} chunks but the world database contains {chunk_count}",
        manifest.chunks
    );
    Ok(())
}

#[derive(Deserialize)]
struct LodProducerManifest {
    schema_version: u32,
}

#[derive(Deserialize)]
struct LodBuildManifest {
    build_identity: String,
    converter_schema: u32,
    world_database_schema: u32,
    chunks: u64,
    #[serde(default)]
    land_texture_repeats_per_cell: f32,
}

fn is_canonical_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_wood_fires_and_ember_fires_are_fire_models() {
        assert!(is_fire_model(
            "meshes/clutter/woodfires/campfire01burning.glb"
        ));
        assert!(is_fire_model("meshes/Effects/FXfireWithEmbers02.glb"));
        assert!(!is_fire_model("meshes/effects/fxmist01.glb"));
        assert!(!is_fire_model("meshes/clutter/bucket01.glb"));
    }

    #[test]
    fn fires_are_drawn_and_other_effects_are_not() {
        for fire in ["01", "02", "03", "Logs01"] {
            let name = format!("FXfireWithEmbers{fire}");
            assert_eq!(
                streamed_model_path(&format!("Effects\\{name}.nif")),
                Some(format!("meshes/effects/{}.glb", name.to_ascii_lowercase()))
            );
        }
        for path in ["Effects/FXRapids.nif", "Effects/Ambient/FXMistLow01.nif"] {
            assert_eq!(
                classify_streamed_model_path(path),
                Err(StreamedModelExclusion::Effects)
            );
        }
    }
}
