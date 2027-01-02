mod city;

use bevy::prelude::{IVec2, Resource};
use color_eyre::{Result, eyre::WrapErr};
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, unbounded};
use shared::lod::{
    ChunkAnchor, ChunkKey, LodOrigin, LodTier, chunk_payload_path, object_chunk_payload_path,
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Instant,
};
use world_data::{
    cells::Cells,
    tables::{Result as TableResult, Row, WorldTables},
};

use world_data::areas::decode_cell_land_hide_flags;
pub(crate) use world_data::areas::{NoExteriorCell, large_reference_in_bucket};
pub use world_data::{
    areas::{
        ACTOR_STARTS_DEAD, CellKey, CellPayload, DoorLinkRow, DoorLinksAccess, LargeReferenceRows,
        LightRow, ReferenceLightRow, ReferenceRow, WorldDatabaseFeatures,
    },
    assets::validate_lod_build_contract,
};

#[derive(Debug)]
pub enum DatabaseRequest {
    Load {
        generation: u64,
        key: CellKey,
        queued_at: Instant,
    },
    LoadLargeReferences {
        key: CellKey,
        omissions: usize,
        cancelled: Arc<AtomicBool>,
        reply: Sender<std::result::Result<LargeReferenceRows, String>>,
    },
    /// The plants of an outside cell, or its [details](is_detail), without the rest of it.
    LoadFlora {
        key: CellKey,
        details: bool,
        reply: Sender<std::result::Result<Vec<ReferenceRow>, String>>,
    },
    LoadLodChunks {
        generation: u64,
        query: LodChunkQuery,
        queued_at: Instant,
    },
    /// All object LOD chunks of a worldspace (the additive `lod_object_chunks` table).
    LoadLodObjectChunks {
        generation: u64,
        worldspace_id: u32,
        queued_at: Instant,
    },
    /// All tree LOD chunks of a worldspace (the additive `lod_tree_chunks` table).
    LoadLodTreeChunks {
        generation: u64,
        worldspace_id: u32,
        queued_at: Instant,
    },
    Shutdown,
}

#[derive(Debug)]
pub struct DatabaseResponse {
    pub generation: u64,
    pub key: CellKey,
    pub result: std::result::Result<CellPayload, String>,
    /// `result` failed because the database holds no `CELL` for this exterior grid square. Only
    /// this failure proves that the square has no land. After any other failure its land is unknown.
    pub no_cell_record: bool,
    pub query_micros: u64,
    pub queue_wait_micros: u64,
    pub total_request_micros: u64,
    pub row_count: usize,
}

/// World-space AABB used to discover LOD chunks. Bounds are XY Creation units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LodChunkQuery {
    pub worldspace_id: u32,
    pub tier: LodTier,
    pub bounds_min: [f64; 2],
    pub bounds_max: [f64; 2],
}

/// Validated world-space bounds stored for an LOD chunk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LodChunkBounds {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

/// Database metadata needed to validate and place one file-backed LOD chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct LodChunkMetadata {
    pub key: ChunkKey,
    /// Canonical path relative to the converted assets root.
    pub payload_path: String,
    /// Lowercase SHA-256 of the published GLB payload.
    pub content_hash: String,
    pub bounds: LodChunkBounds,
    /// Source exterior cells as absolute `(grid_x, grid_y)` coordinates.
    pub source_cells: Vec<[i32; 2]>,
    pub build_identity: String,
    pub origin: LodOrigin,
}

impl LodChunkMetadata {
    pub(crate) fn key(&self) -> ChunkKey {
        self.key
    }

    pub(crate) fn origin(&self) -> LodOrigin {
        self.origin
    }

    pub(crate) fn payload_path(&self) -> &str {
        &self.payload_path
    }

    pub(crate) fn content_hash(&self) -> &str {
        &self.content_hash
    }
}

/// Generation-tagged result of an asynchronous LOD range query.
#[derive(Debug)]
pub struct LodChunkResponse {
    pub generation: u64,
    pub query: LodChunkQuery,
    pub result: std::result::Result<Vec<LodChunkMetadata>, LodQueryFailure>,
    pub query_micros: u64,
    pub queue_wait_micros: u64,
    pub total_request_micros: u64,
    /// Number of chunks the query returned. `None` when the query failed.
    pub chunk_count: Option<usize>,
}

/// Generation-tagged result of loading a worldspace's object LOD chunks. It has its own channel,
/// so terrain LOD intake never sees an object response.
#[derive(Debug)]
pub struct LodObjectResponse {
    pub generation: u64,
    pub worldspace_id: u32,
    pub result: std::result::Result<Vec<LodChunkMetadata>, LodQueryFailure>,
    /// The worldspace's shared atlas, when its chunks reference one (format 3). `Ok(None)` for a
    /// pack whose chunks embed the atlas.
    pub atlas: std::result::Result<Option<LodObjectAtlas>, LodQueryFailure>,
}

/// The shared object or tree LOD atlas of a worldspace: a KTX2 file referenced by every chunk of
/// the worldspace (`lod_object_atlases` or `lod_tree_atlases`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LodObjectAtlas {
    pub worldspace_id: u32,
    pub payload_path: String,
    pub content_hash: String,
}

/// Shared tree LOD atlas metadata (`lod_tree_atlases`).
pub type LodTreeAtlas = LodObjectAtlas;

impl LodObjectAtlas {
    pub(crate) fn payload_path(&self) -> &str {
        &self.payload_path
    }
}

/// Generation-tagged result of loading a worldspace's tree LOD chunks on its own channel.
#[derive(Debug)]
pub struct LodTreeResponse {
    pub generation: u64,
    pub worldspace_id: u32,
    pub result: std::result::Result<Vec<LodChunkMetadata>, LodQueryFailure>,
    pub atlas: std::result::Result<Option<LodTreeAtlas>, LodQueryFailure>,
}

/// Whether an asynchronous query failed temporarily or rejected invalid metadata.
#[derive(Debug)]
pub struct LodQueryFailure {
    pub transient: bool,
    pub reason: String,
}

impl LodQueryFailure {
    fn from_error(error: color_eyre::Report) -> Self {
        Self {
            // The tables are in a file that is open and does not change, so asking again cannot help.
            transient: false,
            reason: format!("{error:#}"),
        }
    }
}

impl std::fmt::Display for LodQueryFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.reason)
    }
}

#[derive(Resource)]
pub struct WorldDatabase {
    requests: Sender<DatabaseRequest>,
    lod_requests: Sender<DatabaseRequest>,
    responses: Receiver<DatabaseResponse>,
    lod_responses: Receiver<LodChunkResponse>,
    lod_object_responses: Receiver<LodObjectResponse>,
    lod_tree_responses: Receiver<LodTreeResponse>,
    worker: Option<thread::JoinHandle<()>>,
    worker_stopped: Arc<AtomicBool>,
    lod_worker: Option<thread::JoinHandle<()>>,
    lod_worker_stopped: Arc<AtomicBool>,
    lod_tree_disconnect_warned: AtomicBool,
    source: (std::path::PathBuf, WorldDatabaseFeatures),
    real_cities: Arc<AtomicBool>,
}

/// A water's above-water fog, read from its WATR `DNAM` in the record bytes (`waters.data`), so it
/// needs no column and no reconversion: the view into the water starts to cloud
/// `near` world units behind the surface, is fully opaque at `far`, and `amount` is the exponent of
/// the curve between them (0 leaves the body clear).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaterFog {
    pub near: f32,
    pub far: f32,
    pub amount: f32,
}

impl Default for WaterFog {
    /// Skyrim's DefaultWater after Update.esm: fog near -10, far 150, amount 0.7.
    fn default() -> Self {
        Self {
            near: -10.0,
            far: 150.0,
            amount: 0.7,
        }
    }
}

impl WaterFog {
    fn is_usable(self) -> bool {
        self.near.is_finite() && self.far.is_finite() && self.amount.is_finite()
    }
}

/// Byte offsets of the above-water fog in a WATR `DNAM`, three little-endian `f32`s (see
/// `docs/research/water.md`). The amount sits at 132, so a `DNAM` shorter than 136 bytes has none.
const WATER_DNAM_FOG_NEAR: usize = 32;
const WATER_DNAM_FOG_FAR: usize = 36;
const WATER_DNAM_FOG_AMOUNT: usize = 132;

/// The parts of a `waters.data` blob the engine reads: the WATR `DNAM` bytes and the three noise
/// texture paths (`NAM2` to `NAM4`). The blob is the converter's archived list of the record's
/// subrecords. `None` when it does not decode or has no `DNAM`.
struct WaterRecord {
    dnam: Vec<u8>,
    /// `FNAM` (one byte, `TESWaterForm` +0xB9): bit 0 dangerous, bit 3 flow map, bit 4 blend
    /// normals (RF-WATER-013).
    flags: Option<u8>,
    noise_paths: [Option<String>; 3],
}

fn parse_water_record(record: &[u8]) -> Option<WaterRecord> {
    // SQLite gives no alignment guarantee, and the archive is validated before it is read.
    let mut aligned = rkyv::util::AlignedVec::<16>::with_capacity(record.len());
    aligned.extend_from_slice(record);
    let record =
        rkyv::from_bytes::<shared::records::ArchivedRecordData, rkyv::rancor::Error>(&aligned)
            .ok()?;
    let find = |tag: &[u8; 4]| {
        record
            .subrecords
            .iter()
            .find(|subrecord| &subrecord.tag == tag)
            .map(|subrecord| subrecord.data.as_slice())
    };
    let path = |tag: &[u8; 4]| {
        let bytes = find(tag)?;
        let end = bytes
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(bytes.len());
        let text = String::from_utf8_lossy(&bytes[..end]).into_owned();
        (!text.is_empty()).then_some(text)
    };
    Some(WaterRecord {
        dnam: find(b"DNAM")?.to_vec(),
        flags: find(b"FNAM").and_then(|bytes| bytes.first().copied()),
        noise_paths: [path(b"NAM2"), path(b"NAM3"), path(b"NAM4")],
    })
}

/// A little-endian `f32` at `offset` of a `DNAM`, if it is there and finite.
fn dnam_float(dnam: &[u8], offset: usize) -> Option<f32> {
    let bytes = dnam.get(offset..offset + 4)?;
    Some(f32::from_le_bytes(bytes.try_into().ok()?)).filter(|value| value.is_finite())
}

fn water_fog_from_dnam(dnam: &[u8]) -> Option<WaterFog> {
    let fog = WaterFog {
        near: dnam_float(dnam, WATER_DNAM_FOG_NEAR)?,
        far: dnam_float(dnam, WATER_DNAM_FOG_FAR)?,
        amount: dnam_float(dnam, WATER_DNAM_FOG_AMOUNT)?,
    };
    fog.is_usable().then_some(fog)
}

/// Decodes a water's fog from the `waters.data` blob. `None` when the blob does not decode, has no
/// `DNAM`, the `DNAM` is too short, or a value is not finite; the caller then uses
/// [`WaterFog::default`] and keeps the water's colours.
#[cfg(test)]
fn water_fog_from_record(record: &[u8]) -> Option<WaterFog> {
    water_fog_from_dnam(&parse_water_record(record)?.dnam)
}

/// The surface of a water, as its WATR record gives it: three noise normal maps, each with a UV
/// scale and an amplitude, and the depth property that flattens them in shallow water. Skyrim's
/// water shader blends the three maps as `normalize((0,0,1) + a0*n0 + a1*n1 + a2*n2)`
/// (Community Shaders `Water.hlsl`, `GetWaterNormal`); `docs/research/water.md` has the sources.
#[derive(Debug, Clone, PartialEq)]
pub struct WaterNoise {
    /// The converted texture of each layer (`NAM2` to `NAM4`); `None` for a layer with no path.
    pub textures: [Option<String>; 3],
    /// World units per texture tile (`DNAM` `uvScaleA`).
    pub uv_scale: [f32; 3],
    /// How much each layer tilts the normal (`DNAM` `amplitudeA`).
    pub amplitude: [f32; 3],
    /// `DNAM` depth properties: reflections, refraction, normals and specular lighting.
    pub depth_properties: [f32; 4],
    /// `DNAM` `noiseWindDirectionA`, degrees: the compass bearing the wind of each layer comes from
    /// (0 is north, 90 is east).
    pub wind_direction: [f32; 3],
    /// `DNAM` `noiseWindSpeedA`: noise-tile repeats per second.
    pub wind_speed: [f32; 3],
    /// `DNAM` `noiseFalloff` (+0x60), world units: the distance the reflection weight blends over
    /// (RF-SHADER-008).
    pub noise_falloff: f32,
    /// The sun terms of the retail water shader (RF-WATER-010): sun specular power (+0x10), sun
    /// specular magnitude (+0xCC), sparkle power (+0xE0), sparkle magnitude (+0xC8).
    pub sun: [f32; 4],
    /// `DNAM` refraction magnitude (+0x98), world units: how far the wave normal moves the point
    /// the bed is seen through (RF-WATER-049; 40 for the river records, 8 for the creek).
    pub refraction_magnitude: f32,
}

/// Byte offsets in a WATR `DNAM` (`docs/research/water.md`, section 1.2).
const WATER_DNAM_REFLECTION_MAGNITUDE: usize = 0xC4;
const WATER_DNAM_UV_SCALE: usize = 0xAC;
const WATER_DNAM_AMPLITUDE: usize = 0xB8;
const WATER_DNAM_DEPTH_PROPERTIES: usize = 0xD0;
const WATER_DNAM_WIND_DIRECTION: usize = 0x64;
const WATER_DNAM_WIND_SPEED: usize = 0x70;
const WATER_DNAM_NOISE_FALLOFF: usize = 0x60;
const WATER_DNAM_UNDERWATER_FOG_NEAR: usize = 0x90;
const WATER_DNAM_UNDERWATER_FOG_FAR: usize = 0x94;
const WATER_DNAM_SUN_SPECULAR_POWER: usize = 0x10;
const WATER_DNAM_SUN_SPECULAR_MAGNITUDE: usize = 0xCC;
const WATER_DNAM_SUN_SPARKLE_POWER: usize = 0xE0;
const WATER_DNAM_SUN_SPARKLE_MAGNITUDE: usize = 0xC8;
const WATER_DNAM_REFRACTION_MAGNITUDE: usize = 0x98;

/// Skyrim's DefaultWater reflection magnitude (`DNAM` +0xC4, 0.42 in the retail records read for
/// this PR), used when a water's record cannot be read.
pub const DEFAULT_WATER_REFLECTION_MAGNITUDE: f32 = 0.42;

fn water_noise_from_record(record: &WaterRecord) -> Option<WaterNoise> {
    let triple = |offset: usize| {
        Some([
            dnam_float(&record.dnam, offset)?,
            dnam_float(&record.dnam, offset + 4)?,
            dnam_float(&record.dnam, offset + 8)?,
        ])
    };
    let uv_scale = triple(WATER_DNAM_UV_SCALE)?;
    let amplitude = triple(WATER_DNAM_AMPLITUDE)?;
    // A scale of zero or less has no tile size; the amplitude may be zero, which silences a layer.
    if uv_scale.iter().any(|scale| *scale <= 0.0) || amplitude.iter().any(|amount| *amount < 0.0) {
        return None;
    }
    let depth = |index: usize| dnam_float(&record.dnam, WATER_DNAM_DEPTH_PROPERTIES + 4 * index);
    Some(WaterNoise {
        textures: record
            .noise_paths
            .clone()
            .map(|path| path.and_then(record_texture_path)),
        uv_scale,
        amplitude,
        depth_properties: [depth(0)?, depth(1)?, depth(2)?, depth(3)?],
        wind_direction: triple(WATER_DNAM_WIND_DIRECTION)?,
        wind_speed: triple(WATER_DNAM_WIND_SPEED)?,
        noise_falloff: dnam_float(&record.dnam, WATER_DNAM_NOISE_FALLOFF)?,
        sun: [
            dnam_float(&record.dnam, WATER_DNAM_SUN_SPECULAR_POWER)?,
            dnam_float(&record.dnam, WATER_DNAM_SUN_SPECULAR_MAGNITUDE)?,
            dnam_float(&record.dnam, WATER_DNAM_SUN_SPARKLE_POWER)?,
            dnam_float(&record.dnam, WATER_DNAM_SUN_SPARKLE_MAGNITUDE)?,
        ],
        refraction_magnitude: dnam_float(&record.dnam, WATER_DNAM_REFRACTION_MAGNITUDE)?,
    })
}

/// A water's Skyrim colours, reflectivity factors, opacity and fog. The colours and factors are
/// decoded by the converter from its WATR record's `DNAM` into `waters` columns
/// (`crates/converter/src/esm/exporter.rs`); a database converted before those columns existed
/// lacks them, so [`AssetCatalog::water_colors`] returns `None` for every water rather than
/// erroring, and callers fall back to Skyrim's DefaultWater values (see
/// `render::DEFAULT_WATER_FRESNEL`, `render::DEFAULT_WATER_REFLECTIVITY` and
/// [`WaterFog::default`]). `fog` is read from the record bytes in `waters.data`, per record: a
/// water whose `DNAM` cannot be read reads as `None` while its colours stay usable.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaterColors {
    pub shallow: [u8; 3],
    pub deep: [u8; 3],
    pub reflection: [u8; 3],
    pub fresnel: f32,
    pub reflectivity: f32,
    /// The water's `ANAM` opacity, 0-100: how much of the surface covers the bed. A water row with
    /// no opacity reads as Skyrim's DefaultWater 50.
    pub opacity: u8,
    pub fog: Option<WaterFog>,
    /// `DNAM` Reflection Magnitude: Skyrim's water shader reflects along
    /// `reflect(view, magnitude * normal + (0, 0, 1 - magnitude))`, so it is how much of the wave
    /// normal reaches the reflection. Read from the record bytes in `waters.data`.
    pub reflection_magnitude: Option<f32>,
    /// The record's `FNAM` byte, read from the record bytes: `waters.flags` holds the record header
    /// flags, not this (RF-WATER-013). Bit 3 selects retail's flow-map program, bit 4 blends the
    /// normals. `None` when the record bytes cannot be read.
    pub fnam: Option<u8>,
    /// `DNAM` underwater fog near (+0x90) and far (+0x94): the distances the underwater fog blends
    /// over (RF-WATER-031). `DNAM` +0x8C, the fog amount, is passed to the effect but no program
    /// reads it, so it is not read here.
    pub underwater_fog: Option<[f32; 2]>,
}

impl WaterColors {
    /// FNAM bit 3: retail draws this water with its flow-map program (RF-WATER-013, RF-WATER-019)
    /// in a cell that has a flow map (RF-WATER-036).
    pub fn uses_flow_map(&self) -> bool {
        self.fnam.is_some_and(|flags| flags & 0x08 != 0)
    }

    /// FNAM bit 4: blend normals (RF-WATER-013, RF-WATER-023).
    pub fn blends_normals(&self) -> bool {
        self.fnam.is_some_and(|flags| flags & 0x10 != 0)
    }
}

fn unpack_color(value: u32) -> [u8; 3] {
    let bytes = value.to_le_bytes();
    [bytes[0], bytes[1], bytes[2]]
}

#[derive(Debug, Resource, Default, PartialEq)]
pub struct AssetCatalog {
    pub(crate) large_references: LargeReferenceIndex,
    object_texture_swaps: crate::object_materials::ObjectTextureCatalog,
    landscape_diffuse: std::collections::HashMap<u32, String>,
    landscape_normal: std::collections::HashMap<u32, String>,
    default_land: (Option<String>, Option<String>),
    water_flow: std::collections::HashMap<u32, String>,
    water_colors: std::collections::HashMap<u32, WaterColors>,
    water_noise: std::collections::HashMap<u32, WaterNoise>,
    water_colors_schema_present: bool,
    partial_waters: std::collections::HashSet<u32>,
    /// The cells whose pack holds a per-cell flow map (RF-WATER-036), read from the pack's
    /// `textures/water/<plugin>/` folder when the catalog opens.
    water_flow_maps: std::collections::HashSet<(i32, i32)>,
    /// The cells at each grid square of each world, sorted.
    exterior_cells: Vec<((u32, i32, i32), u32)>,
    /// The game's own flow maps count as well as those of the pack.
    game_textures: Option<crate::game_textures::GameTextureNames>,
    startup_diagnostics: super::startup_diagnostics::StartupDiagnostics,
}

/// The plugin folder the retail game reads a cell's flow map from: it formats the cell's own
/// plugin file name (RF-WATER-036). Every one of the 641 flow maps is under `skyrim.esm`, and no
/// other archive has one, so the engine reads that folder.
pub const WATER_FLOW_MAP_PLUGIN: &str = "skyrim.esm";

/// The cells with a flow map in `<pack>/textures/water/<plugin>/`: the file names are
/// `flow.<cellX>.<cellY>.ktx2`. A pack with no such folder has none.
fn read_flow_map_cells(pack: &Path) -> std::collections::HashSet<(i32, i32)> {
    let folder = pack
        .join("textures")
        .join("water")
        .join(WATER_FLOW_MAP_PLUGIN);
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Default::default();
    };
    entries
        .filter_map(std::result::Result::ok)
        .filter_map(|entry| flow_map_cell(&entry.file_name().to_string_lossy()))
        .collect()
}

/// A cell and its place: world and grid square.
type PlacedCell = ((u32, i32, i32), u32);

/// The cells at each grid square of each world.
fn read_exterior_cells(tables: &WorldTables) -> TableResult<Vec<PlacedCell>> {
    // The small databases of some tests have no cells.
    let Some(table) = tables.optional("cells") else {
        return Ok(Vec::new());
    };
    let [world, x, y, id] = table.columns(["worldspace_id", "grid_x", "grid_y", "id"])?;
    let mut cells = Vec::new();
    for row in table.rows() {
        if let (Some(world), Some(x), Some(y)) = (row.at(world)?, row.at(x)?, row.at(y)?) {
            cells.push(((world, x, y), row.at(id)?));
        }
    }
    cells.sort_unstable();
    Ok(cells)
}

/// The cells whose record hides a part of their ground.
fn read_cut_ground(tables: &WorldTables, worldspace_id: u32) -> TableResult<HashSet<IVec2>> {
    let mut warnings = HashSet::new();
    let mut cut = HashSet::new();
    for row in tables
        .table("cells")?
        .rows_where("worldspace_id", worldspace_id)?
    {
        let (Some(x), Some(y)) = (row.get("grid_x")?, row.get("grid_y")?) else {
            continue;
        };
        if decode_cell_land_hide_flags(row.get("id")?, row.get("data")?, &mut warnings) & 0x0F != 0
        {
            cut.insert(IVec2::new(x, y));
        }
    }
    Ok(cut)
}

/// The cell a flow map file name `flow.<x>.<y>.ktx2` belongs to.
fn flow_map_cell(file_name: &str) -> Option<(i32, i32)> {
    let stem = file_name.to_ascii_lowercase();
    let stem = stem.strip_prefix("flow.")?.strip_suffix(".ktx2")?;
    let (x, y) = stem.split_once('.')?;
    Some((x.parse().ok()?, y.parse().ok()?))
}

impl AssetCatalog {
    pub fn open(path: &Path) -> Result<Self> {
        let tables = world_data::tables::open(path)?;
        let sets = tables.table("texture_sets")?;
        let sets: HashMap<u32, Row<'_>> = sets
            .rows()
            .filter_map(|set| Some((set.get("id").ok()?, set))) // silent-ok: a set without an ID belongs to nothing.
            .collect();
        // The converted path of one texture of every landscape texture that has it.
        let landscape = |column: &str| -> Result<HashMap<u32, String>> {
            let rows = tables.table("landscape_textures")?.rows();
            Ok(rows
                .filter_map(|row| {
                    let set = sets.get(&row.get::<u32>("texture_set_id").ok()?)?; // silent-ok: no set, no texture.
                    let path: String = set.get(column).ok()?; // silent-ok: this texture is absent.
                    let path = (!path.is_empty()).then_some(path)?;
                    Some((row.get("id").ok()?, converted_texture_path(path)?)) // silent-ok: as above.
                })
                .collect())
        };
        let landscape_diffuse = landscape("diffuse_path")?;
        // Each landscape texture's normal map, where its texture set has one. Without one the terrain
        // draws with the geometric normal alone.
        let landscape_normal = landscape("normal_path")?;
        let waters = tables.table("waters")?;
        let flow = waters.column("flow_normal_path")?;
        let water_flow = waters
            .rows()
            .filter_map(|row| {
                let path: String = row.at(flow).ok()?; // silent-ok: this water does not flow.
                let path = (!path.is_empty()).then_some(path)?;
                Some((row.get("id").ok()?, converted_texture_path(path)?)) // silent-ok: as above.
            })
            .collect();
        // A database converted before `fresnel`/`reflectivity` existed has no such columns. Treat that
        // the same as no water colours at all instead of refusing to open the catalog. The fog is
        // not a column: it is read from the record bytes in `data`, so a database of any age that
        // still has them yields fog, and one that does not yields the default.
        let has_column = |name: &str| waters.has_column(name);
        let has_color_columns = [
            "shallow_color",
            "deep_color",
            "reflection_color",
            "fresnel",
            "reflectivity",
        ]
        .into_iter()
        .all(&has_column);
        let has_opacity_column = has_column("opacity");
        let has_data_column = has_column("data");
        let mut startup_diagnostics = super::startup_diagnostics::StartupDiagnostics::default();
        let mut water_colors = std::collections::HashMap::new();
        let mut water_noise = std::collections::HashMap::new();
        let mut partial_waters = std::collections::HashSet::new();
        if has_color_columns {
            if !has_opacity_column {
                startup_diagnostics.warn(
                    "World database `waters` table lacks `opacity` column (legacy schema); using DefaultWater opacity",
                );
            }
            type WaterRow = (
                u32,
                [Option<u32>; 3],
                [Option<f32>; 2],
                Option<i64>,
                Option<Vec<u8>>,
            );
            let read = |row: Row<'_>| -> world_data::tables::Result<WaterRow> {
                Ok((
                    row.get("id")?,
                    [
                        row.get("shallow_color")?,
                        row.get("deep_color")?,
                        row.get("reflection_color")?,
                    ],
                    [row.get("fresnel")?, row.get("reflectivity")?],
                    if has_opacity_column {
                        row.get("opacity")?
                    } else {
                        None
                    },
                    if has_data_column {
                        row.get("data")?
                    } else {
                        None
                    },
                ))
            };
            let rows = waters.rows().map(read);
            for row_result in rows {
                let (id, [shallow, deep, reflection], [fresnel, reflectivity], opacity, record) =
                    match row_result {
                        Ok(row) => row,
                        Err(error) => {
                            startup_diagnostics.warn(format!(
                                "Skipping unreadable `waters` row in world database: {error}"
                            ));
                            continue;
                        }
                    };
                let effective_opacity = match (has_opacity_column, opacity) {
                    (true, Some(value)) => Some(value),
                    (true, None) => None,
                    // retail-default: DefaultWater (0x00000018) WATR.ANAM = 50; legacy DB pre-opacity column
                    (false, _) => Some(i64::from(crate::render::DEFAULT_WATER_OPACITY)),
                };
                let (
                    Some(shallow),
                    Some(deep),
                    Some(reflection),
                    Some(fresnel),
                    Some(reflectivity),
                    Some(opacity),
                ) = (
                    shallow,
                    deep,
                    reflection,
                    fresnel,
                    reflectivity,
                    effective_opacity,
                )
                else {
                    startup_diagnostics.warn(format!(
                        "Partial `waters` row {id:08X} is missing colour, factor, or opacity data; omitting row from `water_colors` (callers fall back to DefaultWater styling)"
                    ));
                    partial_waters.insert(id);
                    continue;
                };
                let parsed = record.as_deref().and_then(parse_water_record);
                let fog = parsed
                    .as_ref()
                    .and_then(|record| water_fog_from_dnam(&record.dnam));
                let reflection_magnitude = parsed
                    .as_ref()
                    .and_then(|record| dnam_float(&record.dnam, WATER_DNAM_REFLECTION_MAGNITUDE));
                let noise = parsed.as_ref().and_then(water_noise_from_record);
                water_colors.insert(
                    id,
                    WaterColors {
                        shallow: unpack_color(shallow),
                        deep: unpack_color(deep),
                        reflection: unpack_color(reflection),
                        fresnel,
                        reflectivity,
                        opacity: opacity.clamp(0, 100) as u8,
                        fog,
                        reflection_magnitude,
                        fnam: parsed.as_ref().and_then(|record| record.flags),
                        underwater_fog: parsed.as_ref().and_then(|record| {
                            Some([
                                dnam_float(&record.dnam, WATER_DNAM_UNDERWATER_FOG_NEAR)?,
                                dnam_float(&record.dnam, WATER_DNAM_UNDERWATER_FOG_FAR)?,
                            ])
                        }),
                    },
                );
                if let Some(noise) = noise {
                    water_noise.insert(id, noise);
                }
            }
        } else {
            startup_diagnostics.warn(
                "World database `waters` table lacks water colour columns (legacy schema); falling back to DefaultWater styling",
            );
        }
        let default_land = if let Some(table) = tables.optional("terrain_default_texture") {
            let found = table.rows().find(|row| matches!(row.get("id"), Ok(0_u32)));
            let read =
                |row: Row<'_>| -> world_data::tables::Result<(Option<String>, Option<String>)> {
                    Ok((row.get("diffuse_path")?, row.get("normal_path")?))
                };
            match found
                .ok_or_else(|| world_data::tables::Error::NoRow("terrain_default_texture".into()))
                .and_then(read)
            {
                Ok((diffuse, normal)) => {
                    let mut valid = |path: String| {
                        if !is_safe_relative_asset_path(&path)
                            || path.contains([':', '\\'])
                            || path.split('/').any(|part| matches!(part, "" | "." | ".."))
                            || path != path.to_ascii_lowercase()
                            || !path.ends_with(".ktx2")
                        {
                            startup_diagnostics
                                .warn(format!("Invalid default land path; using white: {path}"));
                            return None;
                        }
                        Some(path)
                    };
                    let diffuse = diffuse.and_then(&mut valid);
                    let normal = diffuse.as_ref().and(normal).and_then(&mut valid);
                    (diffuse, normal)
                }
                Err(error) => {
                    startup_diagnostics.warn(format!(
                        "Invalid default land metadata; using white: {error}"
                    ));
                    (None, None)
                }
            }
        } else {
            (None, None)
        };
        let large_references = large_reference_index(&tables, Some(&mut startup_diagnostics))?;
        Ok(Self {
            large_references,
            default_land,
            object_texture_swaps: crate::object_materials::ObjectTextureCatalog::read(&tables)?,
            landscape_diffuse,
            landscape_normal,
            water_flow,
            water_colors,
            water_noise,
            water_colors_schema_present: has_color_columns,
            partial_waters,
            water_flow_maps: path.parent().map(read_flow_map_cells).unwrap_or_default(),
            exterior_cells: read_exterior_cells(&tables)?,
            game_textures: None,
            startup_diagnostics,
        })
    }

    /// Finds flow maps among the textures of the game too.
    pub fn use_game_textures(&mut self, names: crate::game_textures::GameTextureNames) {
        self.game_textures = Some(names);
    }

    /// The flow map of cell (`x`, `y`) (RF-WATER-036), when the game or the pack has one.
    pub fn water_flow_map(&self, x: i32, y: i32) -> Option<String> {
        let path = format!("textures/water/{WATER_FLOW_MAP_PLUGIN}/flow.{x}.{y}.ktx2");
        let known = self.water_flow_maps.contains(&(x, y))
            || self
                .game_textures
                .as_ref()
                .is_some_and(|names| names.contains(&path));
        known.then_some(path)
    }

    /// The converted LTEX diffuse, or the pack's configured default for the zero base ID.
    pub fn landscape_diffuse(&self, form_id: u32) -> Option<&str> {
        if form_id == shared::terrain_mesh::DEFAULT_LAND_TEXTURE_FORM_ID {
            return self.default_land.0.as_deref();
        }
        self.landscape_diffuse.get(&form_id).map(String::as_str)
    }

    pub(crate) fn object_texture_swaps(
        &self,
        base: u32,
    ) -> Option<crate::object_materials::ReferenceTextureSwaps> {
        self.object_texture_swaps.get(base)
    }

    /// The converted LTEX normal, or the pack's configured default for the zero base ID.
    pub fn landscape_normal(&self, form_id: u32) -> Option<&str> {
        if form_id == shared::terrain_mesh::DEFAULT_LAND_TEXTURE_FORM_ID {
            return self.default_land.1.as_deref();
        }
        self.landscape_normal.get(&form_id).map(String::as_str)
    }

    pub fn water_flow(&self, form_id: u32) -> Option<&str> {
        self.water_flow.get(&form_id).map(String::as_str)
    }

    /// The noise normal maps and their scales of water `form_id`, when its record bytes give them.
    pub fn water_noise(&self, form_id: u32) -> Option<&WaterNoise> {
        self.water_noise.get(&form_id)
    }

    /// Whether an unknown large reference keeps the distant copies of a square.
    pub(crate) fn keeps_distant_copies(&self, key: CellKey) -> bool {
        self.large_references.omissions(key) != 0
    }

    /// The squares that change from distant copies to real models only together with this one.
    pub(crate) fn squares_changing_with(&self, key: CellKey) -> &[CellKey] {
        self.large_references
            .together
            .get(&key)
            .map_or(&[], Vec::as_slice)
    }

    /// Whether a square has large references.
    pub(crate) fn has_large_references(&self, key: CellKey) -> bool {
        self.large_references.members.contains_key(&key)
    }

    /// Counts the real buildings of the cities among the large references of the world around them,
    /// as [`WorldDatabase::show_real_cities`] sends them.
    pub(crate) fn show_real_cities(&mut self, path: &Path, features: WorldDatabaseFeatures) {
        // A world that does not promote its large references gets none from the city either.
        if self.large_references.members.is_empty() {
            return;
        }
        let opened = world_data::tables::open(path)
            .and_then(|tables| Ok((tables, Cells::open(path, features)?)));
        let (tables, mut cells) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                bevy::log::warn!("the large references of the cities are unknown: {error:#}");
                return;
            }
        };
        let cities = city::read_or_none(Ok(&tables));
        let shown = city::all_large_references(&cities, &tables, &mut cells);
        for group in city::squares_that_change_together(&shown, &cities, &mut cells) {
            for &key in &group {
                self.large_references.together.insert(key, group.clone());
            }
        }
        for (key, rows) in shown {
            let shown = rows.iter().map(|row| row.form_id).collect();
            self.large_references.show_city(key, shown);
        }
    }

    /// The cells at a grid square of a world. Some squares have a second record without land.
    pub(crate) fn exterior_cells(
        &self,
        worldspace_id: u32,
        grid: IVec2,
    ) -> impl Iterator<Item = u32> {
        let key = (worldspace_id, grid.x, grid.y);
        let first = self.exterior_cells.partition_point(|(cell, _)| *cell < key);
        self.exterior_cells[first..]
            .iter()
            .take_while(move |(cell, _)| *cell == key)
            .map(|(_, id)| *id)
    }

    pub fn water_colors(&self, form_id: u32) -> Option<WaterColors> {
        self.water_colors.get(&form_id).copied()
    }

    pub fn has_water_colors_schema(&self) -> bool {
        self.water_colors_schema_present
    }

    pub fn is_partial_water(&self, form_id: u32) -> bool {
        self.partial_waters.contains(&form_id)
    }

    pub fn take_startup_diagnostics(&mut self) -> super::startup_diagnostics::StartupDiagnostics {
        std::mem::take(&mut self.startup_diagnostics)
    }

    #[cfg(test)]
    pub(crate) fn startup_diagnostics(&self) -> &super::startup_diagnostics::StartupDiagnostics {
        &self.startup_diagnostics
    }
}

/// The converted texture of a path as a record's own subrecord spells it, for example
/// `Data\\Textures\\Water\\DefaultWater.dds`: the converter's `waters` columns hold such paths
/// already without the `Data` folder, the record bytes do not.
fn record_texture_path(path: String) -> Option<String> {
    let normalized = path.replace('\\', "/").to_ascii_lowercase();
    let without_data = normalized.strip_prefix("data/").unwrap_or(&normalized);
    converted_texture_path(without_data.to_owned())
}

/// Maps a texture path stored in the world database to the converted `.ktx2` under `textures/`.
///
/// The database is input the engine did not write, so a path that could leave `textures/` - a
/// `..` or `.` segment, an absolute or drive-prefixed path, an empty segment, or a `:` (a Windows
/// drive or stream, or an asset source such as `embedded://`) - is refused rather than loaded.
pub(crate) fn converted_texture_path(path: String) -> Option<String> {
    shared::texture_aliases::converted_record_texture_path(&path)
}

/// Rejects a database-supplied relative path that could escape the assets
/// root once re-rooted under `textures/` or `meshes/` with `PathBuf::join`.
/// A `..` segment walks back out of the base directory, and a rooted or
/// drive-prefixed path makes `PathBuf::join` replace the base entirely
/// instead of appending to it (see the `std::path::PathBuf::push` docs).
/// Every component must therefore be a plain, non-empty path segment.
fn is_safe_relative_asset_path(path: &str) -> bool {
    std::path::Path::new(path)
        .components()
        .all(|component| matches!(component, std::path::Component::Normal(_)))
}

impl WorldDatabase {
    #[cfg(test)]
    pub(crate) fn channel_fixture(
        capacity: usize,
    ) -> (Self, Receiver<DatabaseRequest>, Sender<DatabaseResponse>) {
        let (requests, request_rx) = bounded(capacity);
        let (response_tx, responses) = unbounded();
        let (_lod_tx, lod_responses) = unbounded();
        let (_lod_object_tx, lod_object_responses) = unbounded();
        let (_lod_tree_tx, lod_tree_responses) = unbounded();
        (
            Self {
                lod_requests: requests.clone(),
                requests,
                responses,
                lod_responses,
                lod_object_responses,
                lod_tree_responses,
                worker: None,
                worker_stopped: Arc::new(AtomicBool::new(true)),
                lod_worker: None,
                lod_worker_stopped: Arc::new(AtomicBool::new(true)),
                lod_tree_disconnect_warned: AtomicBool::new(false),
                source: Default::default(),
                real_cities: Arc::default(),
            },
            request_rx,
            response_tx,
        )
    }

    /// [`Self::channel_fixture`] that keeps the object LOD response sender, so a test can answer
    /// an object chunk request itself.
    #[cfg(test)]
    pub(crate) fn channel_fixture_with_lod_objects(
        capacity: usize,
    ) -> (Self, Receiver<DatabaseRequest>, Sender<LodObjectResponse>) {
        let (requests, request_rx) = bounded(capacity);
        let (_response_tx, responses) = unbounded();
        let (_lod_tx, lod_responses) = unbounded();
        let (lod_object_tx, lod_object_responses) = unbounded();
        let (_lod_tree_tx, lod_tree_responses) = unbounded();
        (
            Self {
                lod_requests: requests.clone(),
                requests,
                responses,
                lod_responses,
                lod_object_responses,
                lod_tree_responses,
                worker: None,
                worker_stopped: Arc::new(AtomicBool::new(true)),
                lod_worker: None,
                lod_worker_stopped: Arc::new(AtomicBool::new(true)),
                lod_tree_disconnect_warned: AtomicBool::new(false),
                source: Default::default(),
                real_cities: Arc::default(),
            },
            request_rx,
            lod_object_tx,
        )
    }

    /// [`Self::channel_fixture`] that keeps the tree LOD response sender, so a test can answer a
    /// tree chunk request itself.
    #[cfg(test)]
    pub(crate) fn channel_fixture_with_lod_trees(
        capacity: usize,
    ) -> (Self, Receiver<DatabaseRequest>, Sender<LodTreeResponse>) {
        let (requests, request_rx) = bounded(capacity);
        let (_response_tx, responses) = unbounded();
        let (_lod_tx, lod_responses) = unbounded();
        let (_lod_object_tx, lod_object_responses) = unbounded();
        let (lod_tree_tx, lod_tree_responses) = unbounded();
        (
            Self {
                lod_requests: requests.clone(),
                requests,
                responses,
                lod_responses,
                lod_object_responses,
                lod_tree_responses,
                worker: None,
                worker_stopped: Arc::new(AtomicBool::new(true)),
                lod_worker: None,
                lod_worker_stopped: Arc::new(AtomicBool::new(true)),
                lod_tree_disconnect_warned: AtomicBool::new(false),
                source: Default::default(),
                real_cities: Arc::default(),
            },
            request_rx,
            lod_tree_tx,
        )
    }

    /// Opens available core doors, including legacy packages with no door table.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(path, WorldDatabaseFeatures::default())
    }

    /// Opens the ordinary database with a validated door capability policy.
    pub fn open_with(path: &Path, features: WorldDatabaseFeatures) -> Result<Self> {
        validate(path)?;
        if features.door_links == DoorLinksAccess::LegacyExtension {
            require_table(path, "door_links", crate::extensions::Feature::DoorLinks)?;
            color_eyre::eyre::ensure!(
                world_data::areas::has_door_links(&*world_data::tables::open(path)?),
                "extension {} is listed but its door_links table lacks columns",
                shared::extensions::DOOR_LINKS
            );
        }
        let path = path.to_owned();
        let lod_path = path.clone();
        let source = (path.clone(), features);
        let real_cities = Arc::new(AtomicBool::new(false));
        let worker_cities = real_cities.clone();
        let (request_tx, request_rx) = bounded(128);
        let (lod_request_tx, lod_request_rx) = bounded(128);
        // Responses must not block shutdown if the main world stops polling.
        let (response_tx, response_rx) = unbounded();
        let (lod_response_tx, lod_response_rx) = unbounded();
        let (lod_object_tx, lod_object_rx) = unbounded();
        let (lod_tree_tx, lod_tree_rx) = unbounded();
        let worker_stopped = Arc::new(AtomicBool::new(false));
        let stopped = worker_stopped.clone();
        let worker_lod_response_tx = lod_response_tx.clone();
        let worker_lod_object_tx = lod_object_tx.clone();
        let worker_lod_tree_tx = lod_tree_tx.clone();
        let worker = thread::Builder::new()
            .name("mudcrab-world-db".into())
            .spawn(move || {
                worker(
                    (path, features),
                    request_rx,
                    response_tx,
                    worker_lod_response_tx,
                    worker_lod_object_tx,
                    worker_lod_tree_tx,
                    worker_cities,
                );
                stopped.store(true, Ordering::Release);
            })
            .wrap_err("failed to start world database worker")?;
        let lod_worker_stopped = Arc::new(AtomicBool::new(false));
        let lod_stopped = lod_worker_stopped.clone();
        let lod_worker = match thread::Builder::new()
            .name("mudcrab-world-lod-db".into())
            .spawn(move || {
                lod_worker(
                    lod_path,
                    lod_request_rx,
                    lod_response_tx,
                    lod_object_tx,
                    lod_tree_tx,
                );
                lod_stopped.store(true, Ordering::Release);
            })
            .wrap_err("failed to start world LOD database worker")
        {
            Ok(handle) => handle,
            Err(error) => {
                let _ = request_tx.send(DatabaseRequest::Shutdown);
                let _ = worker.join();
                return Err(error);
            }
        };
        Ok(Self {
            requests: request_tx,
            lod_requests: lod_request_tx,
            responses: response_rx,
            lod_responses: lod_response_rx,
            lod_object_responses: lod_object_rx,
            lod_tree_responses: lod_tree_rx,
            worker: Some(worker),
            worker_stopped,
            lod_worker: Some(lod_worker),
            lod_worker_stopped,
            lod_tree_disconnect_warned: AtomicBool::new(false),
            source,
            real_cities,
        })
    }

    /// Whether the cells around a walled city hold its real buildings. It starts off.
    pub(crate) fn show_real_cities(&self, show: bool) {
        self.real_cities.store(show, Ordering::Relaxed);
    }

    /// A read of every exterior placement whose model lies in `folder`, and of the finest distant
    /// land files with the cells each covers.
    /// It covers a whole worldspace, so it must run on a task and not hold up a database worker.
    pub(crate) fn placed_models_reader(
        &self,
        worldspace_id: u32,
        folder: &'static str,
    ) -> impl FnOnce() -> Result<PlacedModels> + Send + 'static {
        let (path, features) = self.source.clone();
        move || {
            let tables = world_data::tables::open(&path)?;
            let placements =
                Cells::open(&path, features)?.placed_models(&tables, worldspace_id, folder)?;
            Ok((placements, land_files(&tables, worldspace_id)?))
        }
    }

    /// A read of the cells of a worldspace that hide a part of their ground, for a task.
    pub(crate) fn cut_ground_reader(
        &self,
        worldspace_id: u32,
    ) -> impl FnOnce() -> Result<HashSet<IVec2>> + Send + 'static {
        let path = self.source.0.clone();
        move || {
            let tables = world_data::tables::open(&path)?;
            Ok(read_cut_ground(&tables, worldspace_id)?)
        }
    }

    pub fn request(&self, request: DatabaseRequest) -> Result<()> {
        self.requests
            .send(request)
            .wrap_err("world database worker stopped")
    }

    /// Ordinary streaming intake must never wait for the worker on the main thread.
    pub(crate) fn try_request(&self, request: DatabaseRequest) -> Result<()> {
        enqueue_request(&self.requests, request)
    }

    pub fn try_response(&self) -> Option<DatabaseResponse> {
        self.responses.try_recv().ok()
    }

    /// Includes returned payloads that the main world has not polled yet.
    pub(crate) fn pending_cell_responses(&self) -> usize {
        self.responses.len()
    }

    /// Queue a world-space LOD chunk range query on the dedicated read-only LOD database worker.
    pub fn request_lod_chunks(&self, generation: u64, query: LodChunkQuery) -> Result<()> {
        enqueue_lod_query(&self.lod_requests, generation, query)
    }

    /// Read the next LOD response without consuming ordinary cell responses.
    pub fn try_lod_response(&self) -> Option<LodChunkResponse> {
        self.lod_responses.try_recv().ok()
    }

    /// Queue a load of every object LOD chunk of `worldspace_id` on the dedicated LOD worker.
    pub fn request_lod_object_chunks(&self, generation: u64, worldspace_id: u32) -> Result<()> {
        enqueue_request(
            &self.lod_requests,
            DatabaseRequest::LoadLodObjectChunks {
                generation,
                worldspace_id,
                queued_at: Instant::now(),
            },
        )
    }

    /// Read the next object LOD response.
    pub fn try_lod_object_response(&self) -> Option<LodObjectResponse> {
        self.lod_object_responses.try_recv().ok()
    }

    /// Queue a load of every tree LOD chunk of `worldspace_id` on the dedicated LOD worker.
    pub fn request_lod_tree_chunks(&self, generation: u64, worldspace_id: u32) -> Result<()> {
        enqueue_request(
            &self.lod_requests,
            DatabaseRequest::LoadLodTreeChunks {
                generation,
                worldspace_id,
                queued_at: Instant::now(),
            },
        )
    }

    /// Read the next tree LOD response.
    pub fn try_lod_tree_response(&self) -> Option<LodTreeResponse> {
        match self.lod_tree_responses.try_recv() {
            Ok(response) => Some(response),
            Err(crossbeam_channel::TryRecvError::Empty) => None,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                if !self
                    .lod_tree_disconnect_warned
                    .swap(true, Ordering::Relaxed)
                {
                    bevy::log::warn!("tree LOD database worker stopped");
                }
                None
            }
        }
    }
}

fn enqueue_lod_query(
    requests: &Sender<DatabaseRequest>,
    generation: u64,
    query: LodChunkQuery,
) -> Result<()> {
    let request = DatabaseRequest::LoadLodChunks {
        generation,
        query,
        queued_at: Instant::now(),
    };
    enqueue_request(requests, request)
}

fn enqueue_request(requests: &Sender<DatabaseRequest>, request: DatabaseRequest) -> Result<()> {
    match requests.try_send(request) {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(_)) => Err(color_eyre::eyre::eyre!(
            "world database request queue is full"
        )),
        Err(TrySendError::Disconnected(_)) => {
            Err(color_eyre::eyre::eyre!("world database worker stopped"))
        }
    }
}

impl Drop for WorldDatabase {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = self.requests.send(DatabaseRequest::Shutdown);
            let _ = worker.join();
        }
        if let Some(lod_worker) = self.lod_worker.take() {
            let _ = self.lod_requests.send(DatabaseRequest::Shutdown);
            let _ = lod_worker.join();
        }
        debug_assert!(self.worker_stopped.load(Ordering::Acquire));
        debug_assert!(self.lod_worker_stopped.load(Ordering::Acquire));
    }
}

fn require_table(path: &Path, table: &str, feature: crate::extensions::Feature) -> Result<()> {
    let found = world_data::tables::open(path)?
        .table_names()
        .any(|name| name.eq_ignore_ascii_case(table));
    color_eyre::eyre::ensure!(
        found,
        "extension {} is listed but {} has no `{table}` table",
        feature.extension(),
        path.display()
    );
    Ok(())
}

fn validate(path: &Path) -> Result<()> {
    world_data::assets::validate_world_database(path).map(|_| ())
}

fn open_tables(path: &Path) -> std::result::Result<Arc<WorldTables>, String> {
    world_data::tables::open(path)
        .map_err(|error| format!("world database {} is unusable: {error:#}", path.display()))
}

fn lod_worker(
    path: std::path::PathBuf,
    requests: Receiver<DatabaseRequest>,
    lod_responses: Sender<LodChunkResponse>,
    lod_object_responses: Sender<LodObjectResponse>,
    lod_tree_responses: Sender<LodTreeResponse>,
) {
    let setup = open_tables(&path);
    while let Ok(request) = requests.recv() {
        match request {
            DatabaseRequest::Shutdown => break,
            DatabaseRequest::LoadLodChunks {
                generation,
                query,
                queued_at,
            } => {
                if !handle_lod_chunks_request(
                    setup.as_deref().map_err(String::as_str),
                    &lod_responses,
                    generation,
                    query,
                    queued_at,
                ) {
                    break;
                }
            }
            DatabaseRequest::LoadLodObjectChunks {
                generation,
                worldspace_id,
                queued_at: _,
            } => {
                if !handle_lod_object_chunks_request(
                    setup.as_deref().map_err(String::as_str),
                    &lod_object_responses,
                    generation,
                    worldspace_id,
                ) {
                    break;
                }
            }
            DatabaseRequest::LoadLodTreeChunks {
                generation,
                worldspace_id,
                queued_at: _,
            } => {
                if !handle_lod_tree_chunks_request(
                    setup.as_deref().map_err(String::as_str),
                    &lod_tree_responses,
                    generation,
                    worldspace_id,
                ) {
                    break;
                }
            }
            DatabaseRequest::Load { key, .. } => {
                debug_assert!(false, "cell request sent to LOD database worker");
                bevy::log::error!(?key, "cell load request ignored on LOD database worker");
            }
            DatabaseRequest::LoadFlora { key, .. } => {
                debug_assert!(false, "flora request sent to LOD database worker");
                bevy::log::error!(?key, "flora request ignored on LOD database worker");
            }
            DatabaseRequest::LoadLargeReferences { key, .. } => {
                debug_assert!(false, "large-reference request sent to LOD database worker");
                bevy::log::error!(
                    ?key,
                    "large-reference request ignored on LOD database worker"
                );
            }
        }
    }
}

/// The record flag of an object with a distant model (`MNAM`).
const HAS_DISTANT_MODEL: u32 = 0x8000;
/// Smaller objects are a few pixels wide beyond the loaded cells.
const DETAIL_SIZE: f32 = 280.0;

/// Whether each static object has a distant model. One without flags is left out.
fn with_distant_model(tables: &WorldTables) -> TableResult<HashMap<u32, bool>> {
    let Some(statics) = tables.optional("statics") else {
        return Ok(HashMap::new());
    };
    let [id, flags] = statics.columns(["id", "flags"])?;
    let mut distant = HashMap::new();
    for row in statics.rows() {
        if let Some(flags) = row.at::<Option<u32>>(flags)? {
            distant.insert(row.at(id)?, flags & HAS_DISTANT_MODEL != 0);
        }
    }
    Ok(distant)
}

/// Whether nothing stands for this object from afar, though it is big enough to be seen. Roads have
/// copies of their own, and the large references are left out where these are placed.
fn is_detail(row: &ReferenceRow, distant: &HashMap<u32, bool>) -> bool {
    let size = (0..3)
        .map(|axis| row.bounds_max[axis] - row.bounds_min[axis])
        .fold(0.0, f32::max);
    row.initially_enabled
        && !row.enable_state_unresolved
        && !row.base_is_marker
        && matches!(row.base_record_type.as_deref(), Some("STAT" | "MSTT"))
        && row.bounds_valid
        && size * row.scale >= DETAIL_SIZE
        && distant.get(&row.base_form_id) == Some(&false)
        && !is_flora(row)
        && row.model_path.as_deref().is_some_and(|path| {
            let path = path.to_ascii_lowercase().replace('/', "\\");
            !path.starts_with("landscape\\roads\\")
        })
}

/// Whether a placed object is a tree, a bush or another plant that stands in the open.
fn is_flora(row: &ReferenceRow) -> bool {
    row.initially_enabled
        && !row.enable_state_unresolved
        && !row.base_is_marker
        && row.model_path.as_deref().is_some_and(|path| {
            let path = path.to_ascii_lowercase().replace('/', "\\");
            row.base_record_type.as_deref() == Some("TREE")
                || ["landscape\\trees\\", "landscape\\plants\\"]
                    .iter()
                    .any(|folder| path.starts_with(folder))
        })
}

fn handle_lod_chunks_request(
    connection: std::result::Result<&WorldTables, &str>,
    lod_responses: &Sender<LodChunkResponse>,
    generation: u64,
    query: LodChunkQuery,
    queued_at: Instant,
) -> bool {
    let queue_wait_micros = elapsed_micros(queued_at);
    let started = Instant::now();
    let result = match connection {
        Ok(connection) => load_lod_chunks(connection, query).map_err(LodQueryFailure::from_error),
        Err(error) => Err(LodQueryFailure {
            transient: false,
            reason: error.to_string(),
        }),
    };
    let query_micros = elapsed_micros(started);
    // silent-ok: the error stays in `result`, which is sent in the same response.
    let chunk_count = result.as_ref().ok().map(Vec::len);
    lod_responses
        .send(LodChunkResponse {
            generation,
            query,
            result,
            query_micros,
            queue_wait_micros,
            total_request_micros: elapsed_micros(queued_at),
            chunk_count,
        })
        .is_ok()
}

fn load_world_lod_chunks_and_atlas(
    connection: std::result::Result<&WorldTables, &str>,
    worldspace_id: u32,
    load_chunks: fn(&WorldTables, u32) -> Result<Vec<LodChunkMetadata>>,
    load_atlas: fn(&WorldTables, u32) -> Result<Option<LodObjectAtlas>>,
) -> (
    std::result::Result<Vec<LodChunkMetadata>, LodQueryFailure>,
    std::result::Result<Option<LodObjectAtlas>, LodQueryFailure>,
) {
    match connection {
        Ok(connection) => (
            load_chunks(connection, worldspace_id).map_err(LodQueryFailure::from_error),
            load_atlas(connection, worldspace_id).map_err(LodQueryFailure::from_error),
        ),
        Err(error) => (
            Err(LodQueryFailure {
                transient: false,
                reason: error.to_string(),
            }),
            Err(LodQueryFailure {
                transient: false,
                reason: error.to_string(),
            }),
        ),
    }
}

fn handle_lod_object_chunks_request(
    connection: std::result::Result<&WorldTables, &str>,
    lod_object_responses: &Sender<LodObjectResponse>,
    generation: u64,
    worldspace_id: u32,
) -> bool {
    let (result, atlas) = load_world_lod_chunks_and_atlas(
        connection,
        worldspace_id,
        load_lod_object_chunks,
        load_lod_object_atlas,
    );
    lod_object_responses
        .send(LodObjectResponse {
            generation,
            worldspace_id,
            result,
            atlas,
        })
        .is_ok()
}

fn handle_lod_tree_chunks_request(
    connection: std::result::Result<&WorldTables, &str>,
    lod_tree_responses: &Sender<LodTreeResponse>,
    generation: u64,
    worldspace_id: u32,
) -> bool {
    let (result, atlas) = load_world_lod_chunks_and_atlas(
        connection,
        worldspace_id,
        load_lod_tree_chunks,
        load_lod_tree_atlas,
    );
    lod_tree_responses
        .send(LodTreeResponse {
            generation,
            worldspace_id,
            result,
            atlas,
        })
        .is_ok()
}

/// Reads cells, with the real city in those around a walled one.
struct CellReader {
    /// When the files cannot be opened, every request is still answered, with that error, so the
    /// cells fail visibly instead of waiting forever.
    cells: std::result::Result<Cells, String>,
    cities: city::Cities,
    real_cities: Arc<AtomicBool>,
}

impl CellReader {
    fn cell(&mut self, generation: u64, key: CellKey) -> Result<CellPayload> {
        let cells = opened(&mut self.cells)?;
        let mut payload = cells.cell(generation, key)?;
        if self.real_cities.load(Ordering::Relaxed) {
            city::show(&mut payload, &self.cities, cells);
        }
        Ok(payload)
    }

    fn large_references(&mut self, key: CellKey, omissions: usize) -> Result<LargeReferenceRows> {
        let cells = opened(&mut self.cells)?;
        if self.real_cities.load(Ordering::Relaxed) {
            city::large_references(key, omissions, &self.cities, cells)
        } else {
            cells.large_references(key, omissions)
        }
    }
}

fn opened(cells: &mut std::result::Result<Cells, String>) -> Result<&mut Cells> {
    cells
        .as_mut()
        .map_err(|error| color_eyre::eyre::eyre!(error.clone()))
}

fn worker(
    (path, features): (std::path::PathBuf, WorldDatabaseFeatures),
    requests: Receiver<DatabaseRequest>,
    responses: Sender<DatabaseResponse>,
    lod_responses: Sender<LodChunkResponse>,
    lod_object_responses: Sender<LodObjectResponse>,
    lod_tree_responses: Sender<LodTreeResponse>,
    real_cities: Arc<AtomicBool>,
) {
    let tables = open_tables(&path);
    let mut reader = CellReader {
        cells: Cells::open(&path, features)
            .map_err(|error| format!("world database {} is unusable: {error:#}", path.display())),
        cities: city::read_or_none(tables.as_deref().map_err(String::as_str)),
        real_cities,
    };
    let distant = match &tables {
        Ok(tables) => with_distant_model(tables).unwrap_or_else(|error| {
            bevy::log::warn!("no distant details, their records are unusable: {error}");
            HashMap::new()
        }),
        // silent-ok: every cell request reports files that do not open.
        Err(_) => HashMap::new(),
    };
    while let Ok(request) = requests.recv() {
        match request {
            DatabaseRequest::Shutdown => break,
            DatabaseRequest::Load {
                generation,
                key,
                queued_at,
            } => {
                let queue_wait_micros = elapsed_micros(queued_at);
                let started = Instant::now();
                let mut no_cell_record = false;
                let loaded = reader.cell(generation, key);
                let result = loaded.map_err(|error| {
                    no_cell_record = error.downcast_ref::<NoExteriorCell>().is_some();
                    format!("{error:#}")
                });
                let query_micros = elapsed_micros(started);
                let row_count = result
                    .as_ref()
                    .map_or(0, |payload| payload.references.len());
                if responses
                    .send(DatabaseResponse {
                        generation,
                        key,
                        result,
                        no_cell_record,
                        query_micros,
                        queue_wait_micros,
                        total_request_micros: elapsed_micros(queued_at),
                        row_count,
                    })
                    .is_err()
                {
                    break;
                }
            }
            DatabaseRequest::LoadLargeReferences {
                key,
                omissions,
                cancelled,
                reply,
            } => {
                if cancelled.load(Ordering::Relaxed) {
                    continue;
                }
                let result = reader
                    .large_references(key, omissions)
                    .map_err(|error| format!("{error:#}"));
                // A demotion can drop the receiver while SQL is running. Keep SQL failures.
                if let Err(crossbeam_channel::SendError(Err(error))) = reply.send(result) {
                    bevy::log::warn!(?key, %error, "large-reference request failed after cancellation");
                }
            }
            DatabaseRequest::LoadFlora {
                key,
                details,
                reply,
            } => {
                let result = reader.cell(0, key).map(|mut payload| {
                    let for_looks = payload.for_looks;
                    payload.references.retain(|row| {
                        if details {
                            // The walls hide what stands in the streets of a city.
                            !for_looks.contains(&row.form_id) && is_detail(row, &distant)
                        } else {
                            is_flora(row)
                        }
                    });
                    payload.references
                });
                // silent-ok: nobody waits for a cell that is out of sight again.
                let _ = reply.send(result.map_err(|error| format!("{error:#}")));
            }
            DatabaseRequest::LoadLodChunks {
                generation,
                query,
                queued_at,
            } => {
                if !handle_lod_chunks_request(
                    tables.as_deref().map_err(String::as_str),
                    &lod_responses,
                    generation,
                    query,
                    queued_at,
                ) {
                    break;
                }
            }
            DatabaseRequest::LoadLodObjectChunks {
                generation,
                worldspace_id,
                queued_at: _,
            } => {
                if !handle_lod_object_chunks_request(
                    tables.as_deref().map_err(String::as_str),
                    &lod_object_responses,
                    generation,
                    worldspace_id,
                ) {
                    break;
                }
            }
            DatabaseRequest::LoadLodTreeChunks {
                generation,
                worldspace_id,
                queued_at: _,
            } => {
                if !handle_lod_tree_chunks_request(
                    tables.as_deref().map_err(String::as_str),
                    &lod_tree_responses,
                    generation,
                    worldspace_id,
                ) {
                    break;
                }
            }
        }
    }
}

fn elapsed_micros(started: Instant) -> u64 {
    started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64
}

fn load_lod_chunks(tables: &WorldTables, query: LodChunkQuery) -> Result<Vec<LodChunkMetadata>> {
    validate_lod_query(query)?;

    let Some(chunks) = tables.optional("lod_chunks") else {
        let version: u32 = world_data::assets::schema_version(tables)?;
        color_eyre::eyre::ensure!(
            version < shared::WORLD_DATABASE_LOD_SCHEMA_VERSION,
            "world database has no LOD chunk table"
        );
        return Ok(Vec::new());
    };
    let world = query.worldspace_id.into();
    if chunks.find(&["worldspace_id"], &[world])?.len() == 0 {
        return Ok(Vec::new());
    }

    let origin = lod_worldspace_origin(tables, query.worldspace_id)?;
    let build_identity = lod_build_identity(tables)?;

    let spatial = tables.table("lod_chunks_spatial")?;
    let [tier, min_x, max_x, min_y, max_y, anchor_x, anchor_y] = spatial.columns([
        "tier", "minX", "maxX", "minY", "maxY", "anchor_x", "anchor_y",
    ])?;
    let mut anchors: BTreeSet<(i64, i64)> = BTreeSet::new();
    for row in spatial.find(&["worldspace_id"], &[world])? {
        if row.at::<i64>(tier)? == i64::from(query.tier.side_cells())
            && row.at::<f64>(min_x)? <= query.bounds_max[0]
            && row.at::<f64>(max_x)? >= query.bounds_min[0]
            && row.at::<f64>(min_y)? <= query.bounds_max[1]
            && row.at::<f64>(max_y)? >= query.bounds_min[1]
        {
            anchors.insert((row.at(anchor_x)?, row.at(anchor_y)?));
        }
    }
    let mut found = Vec::with_capacity(anchors.len());
    for (x, y) in anchors {
        let key = [world, query.tier.side_cells().into(), x.into(), y.into()];
        for row in chunks.find(&["worldspace_id", "tier", "anchor_x", "anchor_y"], &key)? {
            found.push(validate_lod_chunk(
                RawLodChunk::from_row(row)?,
                query.worldspace_id,
                origin,
                &build_identity,
                chunk_payload_path,
            )?);
        }
    }
    Ok(found)
}

/// The LOD grid origin of a worldspace, from its `worldspaces` row.
fn lod_worldspace_origin(tables: &WorldTables, worldspace_id: u32) -> Result<LodOrigin> {
    let origin = |column: &str| -> Result<Option<i32>> {
        let row = tables.table("worldspaces")?.only("id", worldspace_id)?;
        Ok(row.get(column)?)
    };
    let (origin_x, origin_y) = origin("lod_origin_x")
        .and_then(|x| Ok((x, origin("lod_origin_y")?)))
        .wrap_err_with(|| {
            format!(
                "LOD worldspace {worldspace_id} is missing from worldspaces or has invalid origin columns"
            )
        })?;
    Ok(LodOrigin::new(
        origin_x.ok_or_else(|| {
            color_eyre::eyre::eyre!("LOD worldspace {worldspace_id} has no valid X origin")
        })?,
        origin_y.ok_or_else(|| {
            color_eyre::eyre::eyre!("LOD worldspace {worldspace_id} has no valid Y origin")
        })?,
    ))
}

/// The pack's LOD build identity (`lod_build`), which every chunk row is checked against.
fn lod_build_identity(tables: &WorldTables) -> Result<String> {
    let build_identity: String = tables
        .table("lod_build")
        .and_then(|table| table.only("id", 1_u32)?.get("build_identity"))
        .wrap_err("LOD build identity is missing from lod_build")?;
    color_eyre::eyre::ensure!(
        is_canonical_sha256(&build_identity),
        "LOD build identity is not a lowercase SHA-256 digest"
    );
    Ok(build_identity)
}

fn load_named_lod_chunks(
    tables: &WorldTables,
    worldspace_id: u32,
    table: &str,
    required_tier: Option<LodTier>,
    canonical_payload_path: fn(ChunkKey) -> String,
) -> Result<Vec<LodChunkMetadata>> {
    let Some(chunks) = tables.optional(table) else {
        return Ok(Vec::new());
    };
    let rows = chunks.find(&["worldspace_id"], &[worldspace_id.into()])?;
    if rows.len() == 0 {
        return Ok(Vec::new());
    }
    let origin = lod_worldspace_origin(tables, worldspace_id)?;
    let build_identity = lod_build_identity(tables)?;
    let mut found = rows
        .map(RawLodChunk::from_row)
        .collect::<Result<Vec<_>>>()?;
    found.sort_by_key(|chunk| (chunk.tier, chunk.anchor_x, chunk.anchor_y));
    found
        .into_iter()
        .map(|raw| {
            if let Some(expected_tier) = required_tier {
                let tier = lod_tier_from_database(raw.tier)?;
                color_eyre::eyre::ensure!(
                    tier == expected_tier,
                    "LOD chunk in {table} has unexpected tier {tier:?}; expected {expected_tier:?}"
                );
            }
            validate_lod_chunk(
                raw,
                worldspace_id,
                origin,
                &build_identity,
                canonical_payload_path,
            )
        })
        .collect()
}

fn load_named_lod_atlas(
    tables: &WorldTables,
    worldspace_id: u32,
    table: &str,
    kind: &str,
    canonical_atlas_path: fn(u32) -> String,
) -> Result<Option<LodObjectAtlas>> {
    let Some(atlases) = tables.optional(table) else {
        return Ok(None);
    };
    let Some(row) = atlases.first("worldspace_id", worldspace_id)? else {
        return Ok(None);
    };
    let (payload_path, content_hash): (String, String) =
        (row.get("payload_path")?, row.get("content_hash")?);
    let canonical = canonical_atlas_path(worldspace_id);
    color_eyre::eyre::ensure!(
        is_safe_relative_asset_path(&payload_path) && payload_path == canonical,
        "{kind} LOD atlas of worldspace {worldspace_id} has unsafe or non-canonical path {payload_path:?}; expected {canonical:?}"
    );
    color_eyre::eyre::ensure!(
        is_canonical_sha256(&content_hash),
        "{kind} LOD atlas of worldspace {worldspace_id} has an invalid content hash"
    );
    Ok(Some(LodObjectAtlas {
        worldspace_id,
        payload_path,
        content_hash,
    }))
}

fn verify_named_lod_atlas(assets: &Path, atlas: &LodObjectAtlas, kind: &str) -> Result<()> {
    crate::streaming::lod::verify_payload_hash(
        assets.join(&atlas.payload_path),
        atlas.content_hash.clone(),
    )
    .map_err(|failure| {
        color_eyre::eyre::eyre!(
            "the shared {kind} LOD atlas {} failed its integrity check: {}",
            atlas.payload_path,
            failure.reason()
        )
    })
}

fn verify_named_lod_payloads(assets: &Path, chunks: &[LodChunkMetadata], kind: &str) -> Result<()> {
    for chunk in chunks {
        // The terrain loader's own check: it reads the file, hashes it and reports a missing
        // file or a different SHA-256 as an error.
        crate::streaming::lod::verify_payload_hash(
            assets.join(&chunk.payload_path),
            chunk.content_hash.clone(),
        )
        .map_err(|failure| {
            color_eyre::eyre::eyre!(
                "{kind} LOD chunk {:?} failed its integrity check: {}",
                chunk.key,
                failure.reason()
            )
        })?;
    }
    Ok(())
}

/// Object LOD chunks of a worldspace, from the additive `lod_object_chunks` table.
///
/// Returns no chunks for a pack without that table, so a pack converted before object LOD loads
/// exactly as before. A pack that has the table is held to the terrain contract: a row with a
/// non-canonical payload path, a bad hash, bad bounds or an identity that does not match
/// `lod_build` is an error, never a skipped row. Use [`verify_lod_object_payloads`] to check that
/// every listed file exists and matches its hash.
pub fn load_lod_object_chunks(
    tables: &WorldTables,
    worldspace_id: u32,
) -> Result<Vec<LodChunkMetadata>> {
    load_named_lod_chunks(
        tables,
        worldspace_id,
        "lod_object_chunks",
        None,
        object_chunk_payload_path,
    )
}

/// Tree LOD chunks of a worldspace, from the additive `lod_tree_chunks` table.
pub fn load_lod_tree_chunks(
    tables: &WorldTables,
    worldspace_id: u32,
) -> Result<Vec<LodChunkMetadata>> {
    load_named_lod_chunks(
        tables,
        worldspace_id,
        "lod_tree_chunks",
        Some(LodTier::Tier4),
        shared::lod::tree_chunk_payload_path,
    )
}

/// The shared object LOD atlas of a worldspace, from the additive `lod_object_atlases` table.
///
/// `Ok(None)` for a pack without that table or without a row for the worldspace: its chunks embed
/// the atlas. A row with a non-canonical path or hash is an error.
pub fn load_lod_object_atlas(
    tables: &WorldTables,
    worldspace_id: u32,
) -> Result<Option<LodObjectAtlas>> {
    load_named_lod_atlas(
        tables,
        worldspace_id,
        "lod_object_atlases",
        "object",
        shared::lod::object_atlas_path,
    )
}

/// The shared tree LOD atlas of a worldspace, from the additive `lod_tree_atlases` table.
pub fn load_lod_tree_atlas(
    tables: &WorldTables,
    worldspace_id: u32,
) -> Result<Option<LodTreeAtlas>> {
    load_named_lod_atlas(
        tables,
        worldspace_id,
        "lod_tree_atlases",
        "tree",
        shared::lod::tree_atlas_path,
    )
}

/// Checks that the shared atlas file exists under `assets` and matches its recorded SHA-256. A
/// missing or damaged atlas is an error that names the file.
pub fn verify_lod_object_atlas(assets: &Path, atlas: &LodObjectAtlas) -> Result<()> {
    verify_named_lod_atlas(assets, atlas, "object")
}

/// Checks that the shared tree atlas file exists under `assets` and matches its recorded SHA-256.
pub fn verify_lod_tree_atlas(assets: &Path, atlas: &LodTreeAtlas) -> Result<()> {
    verify_named_lod_atlas(assets, atlas, "tree")
}

/// Checks that every object LOD chunk's file exists under `assets` and matches its recorded
/// SHA-256. A listed chunk whose file is missing or damaged is an error that names the chunk: the
/// pack fails closed instead of drawing without it.
pub fn verify_lod_object_payloads(assets: &Path, chunks: &[LodChunkMetadata]) -> Result<()> {
    verify_named_lod_payloads(assets, chunks, "object")
}

/// Checks that every tree LOD chunk's file exists under `assets` and matches its recorded SHA-256.
pub fn verify_lod_tree_payloads(assets: &Path, chunks: &[LodChunkMetadata]) -> Result<()> {
    verify_named_lod_payloads(assets, chunks, "tree")
}

fn validate_lod_query(query: LodChunkQuery) -> Result<()> {
    for (axis, min, max) in [
        ("X", query.bounds_min[0], query.bounds_max[0]),
        ("Y", query.bounds_min[1], query.bounds_max[1]),
    ] {
        color_eyre::eyre::ensure!(
            min.is_finite() && max.is_finite() && min <= max,
            "LOD query has non-finite or unordered {axis} bounds: {min}..{max}"
        );
    }
    Ok(())
}

struct RawLodChunk {
    worldspace_id: i64,
    tier: i64,
    anchor_x: i64,
    anchor_y: i64,
    payload_path: String,
    content_hash: String,
    bounds_min: [f64; 3],
    bounds_max: [f64; 3],
    source_cells: String,
}

impl RawLodChunk {
    fn from_row(row: Row<'_>) -> Result<Self> {
        Ok(Self {
            worldspace_id: row.get("worldspace_id")?,
            tier: row.get("tier")?,
            anchor_x: row.get("anchor_x")?,
            anchor_y: row.get("anchor_y")?,
            payload_path: row.get("payload_path")?,
            content_hash: row.get("content_hash")?,
            bounds_min: [
                row.get("bounds_min_x")?,
                row.get("bounds_min_y")?,
                row.get("bounds_min_z")?,
            ],
            bounds_max: [
                row.get("bounds_max_x")?,
                row.get("bounds_max_y")?,
                row.get("bounds_max_z")?,
            ],
            source_cells: row.get("source_cells")?,
        })
    }
}

fn validate_lod_chunk(
    raw: RawLodChunk,
    requested_worldspace: u32,
    origin: LodOrigin,
    build_identity: &str,
    canonical_payload_path: fn(ChunkKey) -> String,
) -> Result<LodChunkMetadata> {
    let worldspace_id = u32::try_from(raw.worldspace_id)
        .wrap_err_with(|| format!("LOD chunk has invalid worldspace id {}", raw.worldspace_id))?;
    color_eyre::eyre::ensure!(
        worldspace_id == requested_worldspace,
        "LOD chunk worldspace {worldspace_id} does not match requested worldspace {requested_worldspace}"
    );
    let tier = lod_tier_from_database(raw.tier)?;
    let anchor_x = i32::try_from(raw.anchor_x)
        .wrap_err_with(|| format!("LOD chunk has invalid anchor X {}", raw.anchor_x))?;
    let anchor_y = i32::try_from(raw.anchor_y)
        .wrap_err_with(|| format!("LOD chunk has invalid anchor Y {}", raw.anchor_y))?;
    let key = ChunkKey::new(worldspace_id, tier, ChunkAnchor::new(anchor_x, anchor_y));

    let canonical_path = canonical_payload_path(key);
    color_eyre::eyre::ensure!(
        is_safe_relative_asset_path(&raw.payload_path) && raw.payload_path == canonical_path,
        "LOD chunk {key:?} has unsafe or non-canonical payload path {:?}; expected {canonical_path:?}",
        raw.payload_path
    );
    color_eyre::eyre::ensure!(
        is_canonical_sha256(&raw.content_hash),
        "LOD chunk {key:?} has an invalid content hash"
    );
    for axis in 0..3 {
        color_eyre::eyre::ensure!(
            raw.bounds_min[axis].is_finite()
                && raw.bounds_max[axis].is_finite()
                && raw.bounds_min[axis] <= raw.bounds_max[axis],
            "LOD chunk {key:?} has non-finite or unordered world-space bounds on axis {axis}"
        );
    }

    Ok(LodChunkMetadata {
        key,
        payload_path: raw.payload_path,
        content_hash: raw.content_hash,
        bounds: LodChunkBounds {
            min: raw.bounds_min,
            max: raw.bounds_max,
        },
        source_cells: parse_source_cells(&raw.source_cells)
            .wrap_err_with(|| format!("LOD chunk {key:?} has invalid source_cells metadata"))?,
        build_identity: build_identity.to_owned(),
        origin,
    })
}

fn lod_tier_from_database(value: i64) -> Result<LodTier> {
    let side_cells =
        i32::try_from(value).wrap_err_with(|| format!("LOD chunk has invalid tier {value}"))?;
    LodTier::from_side_cells(side_cells)
        .ok_or_else(|| color_eyre::eyre::eyre!("LOD chunk has unsupported tier {side_cells}"))
}

fn parse_source_cells(value: &str) -> Result<Vec<[i32; 2]>> {
    color_eyre::eyre::ensure!(!value.is_empty(), "source_cells is empty");
    let mut seen = BTreeSet::new();
    let mut cells = Vec::new();
    for pair in value.split(';') {
        let (x, y) = pair
            .split_once(',')
            .ok_or_else(|| color_eyre::eyre::eyre!("expected x,y cell coordinate, got {pair:?}"))?;
        let cell = [
            x.parse::<i32>()
                .wrap_err_with(|| format!("invalid source cell X coordinate {x:?}"))?,
            y.parse::<i32>()
                .wrap_err_with(|| format!("invalid source cell Y coordinate {y:?}"))?,
        ];
        color_eyre::eyre::ensure!(seen.insert(cell), "duplicate source cell {cell:?}");
        cells.push(cell);
    }
    Ok(cells)
}

fn is_canonical_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LargeReferenceIndex {
    pub(crate) members: HashMap<CellKey, HashSet<u32>>,
    /// Squares that change from distant copies to real models only together, under each of them.
    together: HashMap<CellKey, Vec<CellKey>>,
    bucket_omissions: HashMap<CellKey, usize>,
    world_omissions: HashMap<u32, usize>,
    unlocated_omissions: usize,
}

impl LargeReferenceIndex {
    pub(crate) fn omissions(&self, key: CellKey) -> usize {
        let CellKey::Exterior { worldspace_id, .. } = key else {
            return 0;
        };
        self.bucket_omissions
            .get(&key)
            .copied()
            .unwrap_or(0)
            .saturating_add(
                self.world_omissions
                    .get(&worldspace_id)
                    .copied()
                    .unwrap_or(0),
            )
            .saturating_add(self.unlocated_omissions)
    }

    /// Takes over what the real city shows in a square. An unknown member keeps the distant copies
    /// of other squares, but here those copies are the stand-ins of the city: with them in one
    /// square and real houses in the next, a building across both is cut in half.
    fn show_city(&mut self, key: CellKey, shown: HashSet<u32>) {
        // silent-ok: a square without an entry has no large references.
        let before = self.members.remove(&key).unwrap_or_default();
        if before != shown {
            self.bucket_omissions.remove(&key);
        }
        if !shown.is_empty() {
            self.members.insert(key, shown);
        }
    }

    fn omit(&mut self, worldspace_id: u32, key: Option<CellKey>, count: usize) {
        let total = match key {
            Some(cell) => self.bucket_omissions.entry(cell).or_default(),
            None => self.world_omissions.entry(worldspace_id).or_default(),
        };
        *total = total.saturating_add(count);
    }
}

fn rnam_cell(worldspace_id: u32, grid_x: i16, grid_y: i16) -> CellKey {
    CellKey::Exterior {
        worldspace_id,
        grid_x: i32::from(grid_x),
        grid_y: i32::from(grid_y),
    }
}

fn large_reference_index(
    tables: &WorldTables,
    mut diagnostics: Option<&mut super::startup_diagnostics::StartupDiagnostics>,
) -> Result<LargeReferenceIndex> {
    let mut index = LargeReferenceIndex::default();
    let members = tables.optional("large_references");
    let omissions = tables.optional("large_reference_omissions");
    let (Some(members), Some(omissions), Some(worlds)) = (
        members,
        omissions,
        tables.optional("worldspace_environment"),
    ) else {
        if members.is_some() || omissions.is_some() {
            super::startup_diagnostics::record_or_emit(
                diagnostics.as_deref_mut(),
                super::startup_diagnostics::StartupLogLevel::Warn,
                "large-reference membership has no completeness or worldspace data; keeping object LOD",
            );
        }
        return Ok(index);
    };
    let mut malformed = 0;
    let mut unknown_flags = HashSet::new();
    let flags: HashMap<u32, _> = worlds
        .rows()
        .filter_map(|world| {
            let id = world.get("worldspace_id").ok()?; // silent-ok: no reference names it then.
            Some((id, world.get::<Option<u32>>("data_flags")))
        })
        .collect();
    let [world, grid_x, grid_y, reference] =
        members.columns(["worldspace_id", "grid_x", "grid_y", "reference_id"])?;
    for row in members.rows() {
        let Ok(worldspace_id) = row.at::<u32>(world) else {
            malformed += 1;
            index.unlocated_omissions += 1;
            continue;
        };
        let (Ok(x), Ok(y)) = (row.at::<i16>(grid_x), row.at::<i16>(grid_y)) else {
            malformed += 1;
            index.omit(worldspace_id, None, 1);
            continue;
        };
        let key = rnam_cell(worldspace_id, x, y);
        match (row.at::<u32>(reference), flags.get(&worldspace_id)) {
            // skyrim_decomp#821 G02: fixed-center worldspaces skip per-cell promotion.
            (Ok(id), Some(Ok(Some(flags)))) if id != 0 => {
                if flags & 0x40 == 0 {
                    index.members.entry(key).or_default().insert(id);
                }
            }
            (_, None | Some(Ok(None))) => {
                unknown_flags.insert(worldspace_id);
            }
            _ => {
                malformed += 1;
                index.omit(worldspace_id, Some(key), 1);
            }
        }
    }
    let has_removals = omissions.has_column("confirmed_removed_count");
    for row in omissions.rows() {
        let Ok(worldspace_id) = row.get::<u32>("worldspace_id") else {
            malformed += 1;
            index.unlocated_omissions += 1;
            continue;
        };
        let key = match (
            row.get::<Option<i16>>("grid_x"),
            row.get::<Option<i16>>("grid_y"),
        ) {
            (Ok(Some(x)), Ok(Some(y))) => Some(rnam_cell(worldspace_id, x, y)),
            (Ok(None), Ok(None)) => None,
            _ => {
                malformed += 1;
                index.omit(worldspace_id, None, 1);
                continue;
            }
        };
        let removed = if has_removals {
            row.get::<usize>("confirmed_removed_count")
        } else {
            Ok(0)
        };
        match (row.get::<usize>("omitted_count"), removed) {
            (Ok(0), Ok(removed)) if removed > 0 && key.is_some() => {}
            (Ok(omitted), Ok(removed)) if omitted > 0 && (removed == 0 || key.is_some()) => {
                index.omit(worldspace_id, key, omitted);
            }
            (omitted, _) => {
                malformed += 1;
                index.omit(worldspace_id, key, omitted.unwrap_or(0).max(1));
            }
        }
    }
    for &worldspace_id in &unknown_flags {
        index.omit(worldspace_id, None, 1);
    }
    if malformed > 0
        || !unknown_flags.is_empty()
        || !index.bucket_omissions.is_empty()
        || !index.world_omissions.is_empty()
    {
        let omitted = index
            .bucket_omissions
            .values()
            .chain(index.world_omissions.values())
            .fold(index.unlocated_omissions, |sum, count| {
                sum.saturating_add(*count)
            });
        super::startup_diagnostics::record_or_emit(
            diagnostics,
            super::startup_diagnostics::StartupLogLevel::Warn,
            format!(
                "large-reference catalog has incomplete inputs (malformed={malformed}, omitted={omitted}, unknown_flags={unknown_flags:?})"
            ),
        );
    }
    Ok(index)
}

/// Placements, and distant land files with the cells each covers.
pub(crate) type PlacedModels = (Vec<ReferenceRow>, Vec<PlacedLand>);

/// A file with the finest distant land.
#[derive(Debug, PartialEq)]
pub(crate) struct PlacedLand {
    pub path: String,
    /// The south-west cell of the square the file covers, which it may have no land for.
    pub corner: IVec2,
    pub cells: Vec<IVec2>,
}

/// The tier-4 terrain chunks of a worldspace. A pack without terrain LOD has none.
fn land_files(tables: &WorldTables, worldspace_id: u32) -> Result<Vec<PlacedLand>> {
    let Some(chunks) = tables.optional("lod_chunks") else {
        return Ok(Vec::new());
    };
    let mut rows = Vec::new();
    for chunk in chunks.rows_where("worldspace_id", worldspace_id)? {
        if chunk.get::<i32>("tier")? == LodTier::Tier4.side_cells() {
            rows.push((
                chunk.get::<String>("payload_path")?,
                chunk.get::<&str>("source_cells")?,
                IVec2::new(chunk.get("anchor_x")?, chunk.get("anchor_y")?),
            ));
        }
    }
    let mut files = rows
        .into_iter()
        .map(|(path, cells, anchor)| {
            let cells = cells
                .split(';')
                .map(|cell| {
                    let (x, y) = cell
                        .split_once(',')
                        .ok_or_else(|| color_eyre::eyre::eyre!("{path}: bad cell {cell:?}"))?;
                    Ok(IVec2::new(x.parse()?, y.parse()?))
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(PlacedLand {
                path,
                corner: anchor * LodTier::Tier4.side_cells(),
                cells,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    // The squares of a worldspace share one grid. A file without land in its south-west cells
    // starts later than its square, but never earlier.
    let origin = files
        .iter()
        .filter_map(|file| Some(file.cells.iter().copied().reduce(IVec2::min)? - file.corner))
        .reduce(IVec2::min)
        // silent-ok: without files there is nothing to move.
        .unwrap_or_default();
    for file in &mut files {
        file.corner += origin;
    }
    Ok(files)
}

/// Archived WATR records for tests, shaped as the converter writes `waters.data`.
#[cfg(test)]
pub(crate) mod water_fixtures {
    use super::{
        WATER_DNAM_AMPLITUDE, WATER_DNAM_DEPTH_PROPERTIES, WATER_DNAM_FOG_AMOUNT,
        WATER_DNAM_FOG_FAR, WATER_DNAM_FOG_NEAR, WATER_DNAM_NOISE_FALLOFF,
        WATER_DNAM_REFLECTION_MAGNITUDE, WATER_DNAM_REFRACTION_MAGNITUDE,
        WATER_DNAM_SUN_SPARKLE_MAGNITUDE, WATER_DNAM_SUN_SPARKLE_POWER,
        WATER_DNAM_SUN_SPECULAR_MAGNITUDE, WATER_DNAM_SUN_SPECULAR_POWER, WATER_DNAM_UV_SCALE,
        WATER_DNAM_WIND_DIRECTION, WATER_DNAM_WIND_SPEED, WaterFog,
    };

    /// A WATR record's archived subrecords, with a `DNAM` of `len` bytes holding the given fog at
    /// the documented offsets, as the converter writes it into `waters.data`.
    pub(crate) fn water_record_with_fog(len: usize, fog: WaterFog) -> Vec<u8> {
        let mut dnam = vec![0u8; len];
        for (offset, value) in [
            (WATER_DNAM_FOG_NEAR, fog.near),
            (WATER_DNAM_FOG_FAR, fog.far),
            (WATER_DNAM_FOG_AMOUNT, fog.amount),
        ] {
            if let Some(slot) = dnam.get_mut(offset..offset + 4) {
                slot.copy_from_slice(&value.to_le_bytes());
            }
        }
        water_record(vec![(*b"EDID", b"TestWater\0".to_vec()), (*b"DNAM", dnam)])
    }

    /// What a retail water record puts in the `DNAM` of a 228-byte water: the three noise layers'
    /// UV scales and amplitudes, the depth properties and the Reflection Magnitude.
    pub(crate) struct NoiseFixture {
        pub uv_scale: [f32; 3],
        pub amplitude: [f32; 3],
        pub depth_properties: [f32; 4],
        pub reflection_magnitude: f32,
        pub wind_direction: [f32; 3],
        pub wind_speed: [f32; 3],
        pub noise_falloff: f32,
        pub sun: [f32; 4],
        pub refraction_magnitude: f32,
        pub fnam: u8,
        pub textures: [&'static str; 3],
    }

    pub(crate) fn water_record_with_noise(len: usize, noise: &NoiseFixture) -> Vec<u8> {
        let mut dnam = vec![0u8; len];
        let mut put = |offset: usize, value: f32| {
            if let Some(slot) = dnam.get_mut(offset..offset + 4) {
                slot.copy_from_slice(&value.to_le_bytes());
            }
        };
        for index in 0..3 {
            put(WATER_DNAM_UV_SCALE + 4 * index, noise.uv_scale[index]);
            put(WATER_DNAM_AMPLITUDE + 4 * index, noise.amplitude[index]);
        }
        for index in 0..4 {
            put(
                WATER_DNAM_DEPTH_PROPERTIES + 4 * index,
                noise.depth_properties[index],
            );
        }
        put(WATER_DNAM_REFLECTION_MAGNITUDE, noise.reflection_magnitude);
        put(WATER_DNAM_NOISE_FALLOFF, noise.noise_falloff);
        put(WATER_DNAM_REFRACTION_MAGNITUDE, noise.refraction_magnitude);
        for (offset, value) in [
            (WATER_DNAM_SUN_SPECULAR_POWER, noise.sun[0]),
            (WATER_DNAM_SUN_SPECULAR_MAGNITUDE, noise.sun[1]),
            (WATER_DNAM_SUN_SPARKLE_POWER, noise.sun[2]),
            (WATER_DNAM_SUN_SPARKLE_MAGNITUDE, noise.sun[3]),
        ] {
            put(offset, value);
        }
        for index in 0..3 {
            put(
                WATER_DNAM_WIND_DIRECTION + 4 * index,
                noise.wind_direction[index],
            );
            put(WATER_DNAM_WIND_SPEED + 4 * index, noise.wind_speed[index]);
        }
        let mut subrecords = vec![
            (*b"EDID", b"TestWater\0".to_vec()),
            (*b"FNAM", vec![noise.fnam]),
            (*b"DNAM", dnam),
        ];
        for (tag, path) in [b"NAM2", b"NAM3", b"NAM4"].into_iter().zip(noise.textures) {
            let mut bytes = path.as_bytes().to_vec();
            bytes.push(0);
            subrecords.push((*tag, bytes));
        }
        water_record(subrecords)
    }

    pub(super) fn water_record(subrecords: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
        let record = shared::records::ArchivedRecordData {
            subrecords: subrecords
                .into_iter()
                .map(|(tag, data)| shared::records::ArchivedSubRecord { tag, data })
                .collect(),
        };
        rkyv::to_bytes::<rkyv::rancor::Error>(&record)
            .unwrap()
            .to_vec()
    }
}

#[cfg(test)]
#[path = "inventory_tests.rs"]
mod inventory_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::water_fixtures::{
        NoiseFixture, water_record, water_record_with_fog, water_record_with_noise,
    };
    use super::*;
    use rusqlite::{Connection, OptionalExtension, params};
    use shared::initial_enable::InitialEnableInputs;
    use world_data::areas::has_door_links;
    use world_data::database::{
        self, ABSENT_DOOR_COLUMNS, ABSENT_EMITTANCE_COLUMNS, CellXclcWarning, ReferenceQuery,
        door_flags_from_record, has_emittance, has_lights, has_radius_override,
        load_large_references, map_reference,
    };
    use world_data::packed::Areas;

    // The fixtures are databases. These pack them first, as the converter does.
    fn load_lod_chunks(
        connection: &Connection,
        query: LodChunkQuery,
    ) -> Result<Vec<LodChunkMetadata>> {
        super::load_lod_chunks(&crate::test_tables(connection), query)
    }

    fn load_lod_object_chunks(
        connection: &Connection,
        world: u32,
    ) -> Result<Vec<LodChunkMetadata>> {
        super::load_lod_object_chunks(&crate::test_tables(connection), world)
    }

    fn load_lod_tree_chunks(connection: &Connection, world: u32) -> Result<Vec<LodChunkMetadata>> {
        super::load_lod_tree_chunks(&crate::test_tables(connection), world)
    }

    fn load_lod_object_atlas(
        connection: &Connection,
        world: u32,
    ) -> Result<Option<LodObjectAtlas>> {
        super::load_lod_object_atlas(&crate::test_tables(connection), world)
    }

    fn lod_worldspace_origin(connection: &Connection, world: u32) -> Result<LodOrigin> {
        super::lod_worldspace_origin(&crate::test_tables(connection), world)
    }

    fn lod_build_identity(connection: &Connection) -> Result<String> {
        super::lod_build_identity(&crate::test_tables(connection))
    }

    fn large_reference_index(
        connection: &Connection,
        diagnostics: Option<&mut super::super::startup_diagnostics::StartupDiagnostics>,
    ) -> Result<LargeReferenceIndex> {
        super::large_reference_index(&crate::test_tables(connection), diagnostics)
    }

    /// `load_cell` with the reference query built for `connection` as it is now, the way the
    /// worker builds it when it opens a database. The packed areas of the same database must give
    /// the same answer.
    pub(crate) fn load_cell(
        connection: &Connection,
        generation: u64,
        key: CellKey,
    ) -> Result<CellPayload> {
        let features = WorldDatabaseFeatures::default();
        let wanted = database::load_cell(
            connection,
            &mut ReferenceQuery::for_connection(connection, features)?,
            generation,
            key,
        );
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("skyrim_world.db");
        connection.execute("VACUUM INTO ?1", [path.to_string_lossy()])?;
        let packed =
            world_data::packed::write(&path, &path.with_file_name(world_data::packed::FILE_NAME));
        match (&wanted, packed) {
            (Ok(wanted), Ok(_)) => {
                // The database also answers for an outside cell that is asked for as an inside one.
                let outside = |cell: u32| -> bool {
                    let sql = "SELECT grid_x IS NOT NULL FROM cells WHERE id=?1";
                    let found = connection.query_row(sql, [cell], |row| row.get(0));
                    found.optional().unwrap().unwrap_or(false)
                };
                if matches!(key, CellKey::Interior(cell) if outside(cell)) {
                    return Ok(wanted.clone());
                }
                let found = Areas::open(&path)?.cell(features, generation, key)?;
                assert_eq!(found.references, wanted.references);
                assert_eq!(found.cell_id, wanted.cell_id);
                assert_eq!(found.land_hide_flags, wanted.land_hide_flags);
                assert_eq!(found.authors_land, wanted.authors_land);
            }
            // Cells that cannot be read are not packed, and neither is a square without a cell.
            (Err(error), Ok(_)) => assert!(error.downcast_ref::<NoExteriorCell>().is_some()),
            (Err(_), Err(_)) => {}
            (Ok(_), Err(error)) => panic!("cannot pack the fixture: {error:#}"),
        }
        wanted
    }

    fn fixture(connection: &Connection) {
        connection
            .execute_batch(
                r#"CREATE TABLE schema_info(version INTEGER NOT NULL);
                INSERT INTO schema_info VALUES(6);
                CREATE TABLE cells(id INTEGER PRIMARY KEY,worldspace_id INTEGER,grid_x INTEGER,grid_y INTEGER);
                CREATE TABLE land(cell_id INTEGER PRIMARY KEY);
                CREATE TABLE statics(id INTEGER PRIMARY KEY,model_path TEXT,bounds_min_x REAL,bounds_min_y REAL,bounds_min_z REAL,bounds_max_x REAL,bounds_max_y REAL,bounds_max_z REAL,bounds_valid INTEGER NOT NULL,flags INTEGER NOT NULL DEFAULT 0);
                CREATE TABLE "references"(id INTEGER PRIMARY KEY,cell_id INTEGER,base_form_id INTEGER,pos_x REAL,pos_y REAL,pos_z REAL,rot_x REAL,rot_y REAL,rot_z REAL,scale REAL);
                CREATE VIRTUAL TABLE exterior_spatial USING rtree(id,minX,maxX,minY,maxY,minZ,maxZ,+cell_id,+worldspace_id);
                INSERT INTO cells VALUES(10,60,2,-3);
                INSERT INTO statics VALUES(20,'architecture/wall.nif',-1,-2,-3,1,2,3,1,0);
                INSERT INTO "references" VALUES(30,10,20,8200,-12200,50,0,0,0,1);
                INSERT INTO exterior_spatial VALUES(30,8200,8200,-12200,-12200,50,50,10,60);
                INSERT INTO "references" VALUES(31,99,20,8250,-12150,55,0,0,0,1);
                INSERT INTO exterior_spatial VALUES(31,8250,8250,-12150,-12150,55,55,99,60);"#,
            )
            .unwrap();
    }

    /// #1210: the `land` table lacks a `LAND` record that the converter omitted. The `records`
    /// table keeps it, so the cell still reports land.
    #[test]
    fn a_cell_reports_land_that_the_converter_omitted() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        connection
            .execute_batch(
                "CREATE TABLE records(form_id INTEGER PRIMARY KEY,record_type TEXT NOT NULL,cell_id INTEGER);
                 INSERT INTO records VALUES(500,'REFR',10);",
            )
            .unwrap();
        let key = CellKey::Exterior {
            worldspace_id: 60,
            grid_x: 2,
            grid_y: -3,
        };
        let authors_land = |key| load_cell(&connection, 1, key).unwrap().authors_land;
        assert!(!authors_land(key), "a cell without LAND is land-free");
        connection
            .execute("INSERT INTO records VALUES(501,'LAND',10)", [])
            .unwrap();
        assert!(authors_land(key), "an omitted LAND still counts");
        connection
            .execute_batch("DELETE FROM records; INSERT INTO land VALUES(10);")
            .unwrap();
        assert!(authors_land(key), "a land row counts");
        assert!(!authors_land(CellKey::Interior(10)));
    }

    #[test]
    fn omitted_land_on_another_cell_row_at_same_grid_still_counts() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        connection
            .execute_batch(
                "CREATE TABLE records(form_id INTEGER PRIMARY KEY,record_type TEXT NOT NULL,cell_id INTEGER);
                 INSERT INTO cells VALUES(20,60,2,-3);
                 INSERT INTO records VALUES(501,'LAND',10);",
            )
            .unwrap();
        let key = CellKey::Exterior {
            worldspace_id: 60,
            grid_x: 2,
            grid_y: -3,
        };
        let payload = load_cell(&connection, 1, key).unwrap();
        assert_eq!(payload.cell_id, 20);
        assert!(payload.authors_land);
    }

    fn enable_columns(connection: &Connection) {
        connection
            .execute_batch(
                "ALTER TABLE \"references\" ADD COLUMN header_flags INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE \"references\" ADD COLUMN enable_parent_id INTEGER;
             ALTER TABLE \"references\" ADD COLUMN enable_parent_flags INTEGER;",
            )
            .unwrap();
    }

    fn large_reference_fixture(connection: &Connection) -> CellKey {
        fixture(connection);
        assert!(
            large_reference_index(connection, None)
                .unwrap()
                .members
                .is_empty()
        );
        connection
            .execute_batch(
                "CREATE TABLE large_references(worldspace_id,grid_x,grid_y,reference_id);
             CREATE TABLE large_reference_omissions(worldspace_id,grid_x,grid_y,omitted_count);
             CREATE TABLE worldspace_environment(worldspace_id,data_flags);
             INSERT INTO worldspace_environment VALUES(60,0),(61,64),(62,NULL),(63,0);
             INSERT INTO large_references VALUES(60,2,-3,31),(61,2,-3,31),(62,2,-3,31);",
            )
            .unwrap();
        rnam_cell(60, 2, -3)
    }

    #[test]
    fn a_land_file_without_its_first_cells_keeps_the_corner_of_its_square() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE lod_chunks(worldspace_id,tier,anchor_x,anchor_y,payload_path,source_cells);
                 INSERT INTO lod_chunks VALUES
                 (60,4,0,0,'whole','-6,-5;-5,-5;-6,-4'),
                 (60,4,1,0,'sparse','-1,-3;0,-2'),
                 (60,8,0,0,'coarse','-6,-5'),
                 (61,4,0,0,'other','9,9');",
            )
            .unwrap();
        let files = land_files(&crate::test_tables(&connection), 60).unwrap();
        let corners: Vec<_> = files
            .iter()
            .map(|file| (file.path.as_str(), file.corner))
            .collect();
        assert_eq!(
            corners,
            [
                ("whole", IVec2::new(-6, -5)),
                ("sparse", IVec2::new(-2, -5))
            ]
        );
    }

    #[test]
    fn a_detail_is_big_enough_and_has_nothing_that_stands_for_it_from_afar() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE statics(id INTEGER PRIMARY KEY,flags INTEGER);
                 INSERT INTO statics VALUES(1,0),(2,32768),(3,NULL);",
            )
            .unwrap();
        let distant = with_distant_model(&crate::test_tables(&connection)).unwrap();
        let row = |base_form_id, kind: &str, model: &str, width| ReferenceRow {
            form_id: 9,
            initially_enabled: true,
            enable_state_unresolved: false,
            has_multibound_override: false,
            named_room_target: false,
            starts_dead: false,
            cell_id: 1,
            base_form_id,
            base_record_type: Some(kind.into()),
            base_is_marker: false,
            model_path: Some(model.into()),
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: 2.0,
            bounds_min: [0.0; 3],
            bounds_max: [width, 1.0, 1.0],
            bounds_valid: true,
            light: None,
            light_radius_override: None,
            emittance: None,
            emittance_day_parts: None,
            door: None,
        };
        let detail = |row: &ReferenceRow| is_detail(row, &distant);
        let rock = row(1, "STAT", "Landscape\\Rocks\\RockL01.nif", 140.0);
        assert!(detail(&rock));
        assert!(detail(&row(1, "MSTT", "Clutter/Banner01.nif", 140.0)));
        for other in [
            row(1, "STAT", "Landscape\\Rocks\\RockL01.nif", 139.0),
            row(2, "STAT", "Landscape\\Rocks\\RockL01.nif", 140.0),
            row(3, "STAT", "Landscape\\Rocks\\RockL01.nif", 140.0),
            row(4, "STAT", "Landscape\\Rocks\\RockL01.nif", 140.0),
            row(1, "STAT", "Landscape/Roads/RoadChunkM04.nif", 140.0),
            row(1, "TREE", "Landscape\\Plants\\Shrub.nif", 140.0),
            row(1, "FURN", "Furniture\\Bed.nif", 140.0),
            ReferenceRow {
                initially_enabled: false,
                ..rock
            },
        ] {
            assert!(!detail(&other), "{other:?}");
        }
    }

    #[test]
    fn placed_models_are_found_by_folder_and_worldspace() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        connection
            .execute_batch(
                "INSERT INTO statics VALUES(21,'Landscape/Roads/Bend.nif',-1,-2,-3,1,2,3,1,0);
                 INSERT INTO \"references\" VALUES(32,10,21,8200,-12200,50,0,0,0,1);
                 INSERT INTO exterior_spatial VALUES(32,8200,8200,-12200,-12200,50,50,10,60);
                 INSERT INTO \"references\" VALUES(33,10,21,8200,-12200,50,0,0,0,1);
                 INSERT INTO exterior_spatial VALUES(33,8200,8200,-12200,-12200,50,50,10,61);",
            )
            .unwrap();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("skyrim_world.db");
        connection
            .execute("VACUUM INTO ?1", [path.to_string_lossy()])
            .unwrap();
        let tables = world_data::tables::open(&path).unwrap();
        for packed in [false, true] {
            if packed {
                let file = path.with_file_name(world_data::packed::FILE_NAME);
                world_data::packed::write(&path, &file).unwrap();
            }
            assert_eq!(Areas::open(&path).is_ok(), packed);
            let rows = Cells::open(&path, WorldDatabaseFeatures::default())
                .unwrap()
                .placed_models(&tables, 60, "landscape\\roads\\")
                .unwrap();
            assert_eq!(rows.iter().map(|row| row.form_id).collect::<Vec<_>>(), [32]);
        }
    }

    fn large_reference_rows(connection: &Connection, key: CellKey) -> LargeReferenceRows {
        let index = large_reference_index(connection, None).unwrap();
        let mut query =
            ReferenceQuery::for_connection(connection, WorldDatabaseFeatures::default()).unwrap();
        load_large_references(connection, &mut query, key, index.omissions(key)).unwrap()
    }

    #[test]
    fn large_reference_buckets_require_winning_exterior_world_not_the_parent_cell() {
        let connection = Connection::open_in_memory().unwrap();
        let key = large_reference_fixture(&connection);
        assert_eq!(
            large_reference_index(&connection, None).unwrap().members,
            HashMap::from([(key, HashSet::from([31]))])
        );
        connection
            .execute_batch(
                r#"INSERT INTO large_references VALUES(60,2,-3,32),(60,2,-3,33);
               INSERT INTO "references" VALUES(32,11,20,8250,-12150,55,0,0,0,1);
               INSERT INTO "references" VALUES(33,12,20,8250,-12150,55,0,0,0,1);
               INSERT INTO cells VALUES(11,NULL,NULL,NULL),(12,63,2,-3);
               INSERT INTO exterior_spatial VALUES(33,8250,8250,-12150,-12150,55,55,12,63);"#,
            )
            .unwrap();
        let rows = large_reference_rows(&connection, key);
        assert_eq!(rows.missing, 2);
        assert_eq!(rows.references.len(), 1);
        assert_eq!(rows.references[0].form_id, 31);
        assert_eq!(rows.references[0].cell_id, 99);
    }

    #[test]
    fn a_square_with_the_real_city_does_not_wait_for_an_unknown_large_reference() {
        let (city, hill) = (rnam_cell(60, 7, 0), rnam_cell(60, 8, 0));
        let mut index = LargeReferenceIndex::default();
        for key in [city, hill] {
            index.members.insert(key, HashSet::from([1, 2]));
            index.omit(60, Some(key), 1);
        }
        index.show_city(city, HashSet::from([1, 12]));
        index.show_city(hill, HashSet::from([1, 2]));
        assert_eq!(index.omissions(city), 0);
        assert_eq!(index.members[&city], HashSet::from([1, 12]));
        assert_eq!(index.omissions(hill), 1, "the city changes nothing here");
        index.show_city(city, HashSet::new());
        assert!(!index.members.contains_key(&city));
    }

    #[test]
    fn large_reference_catalog_counts_bad_grid_types_and_persisted_omissions() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        let key = large_reference_fixture(&connection);
        connection
            .execute_batch(
                "CREATE TABLE texture_sets(id INTEGER PRIMARY KEY,diffuse_path TEXT);
             CREATE TABLE landscape_textures(id INTEGER PRIMARY KEY,texture_set_id INTEGER);
             CREATE TABLE waters(id INTEGER PRIMARY KEY,flow_normal_path TEXT);
             INSERT INTO large_references VALUES(60,'bad',-3,30),(60,2,-3,'bad');
             INSERT INTO large_reference_omissions VALUES(60,2,-3,2),(60,NULL,NULL,3),(60,3,-3,5);",
            )
            .unwrap();
        let catalog = AssetCatalog::open(&path).unwrap();
        assert!(catalog.startup_diagnostics().entries().iter().any(|entry| {
            entry.level == super::super::startup_diagnostics::StartupLogLevel::Warn
                && entry
                    .message
                    .contains("large-reference catalog has incomplete inputs")
        }));
        let index = catalog.large_references;
        assert_eq!(index.members[&key], HashSet::from([31]));
        assert_eq!(index.omissions(key), 7);
        assert_eq!(index.omissions(rnam_cell(60, 3, -3)), 9);
        // The optional catalog remains usable and does not prevent interior loads.
        assert_eq!(
            load_cell(&connection, 1, CellKey::Interior(99))
                .unwrap()
                .references
                .len(),
            1
        );
    }

    #[test]
    fn confirmed_removals_do_not_count_as_large_reference_omissions() {
        let connection = Connection::open_in_memory().unwrap();
        let key = large_reference_fixture(&connection);
        connection
            .execute_batch(
                "ALTER TABLE large_reference_omissions ADD COLUMN confirmed_removed_count;
             INSERT INTO large_reference_omissions
             VALUES(60,2,-3,0,1),(60,3,-3,2,1),(60,4,-3,0,'bad'),(60,5,-3,0,0);",
            )
            .unwrap();
        let index = large_reference_index(&connection, None).unwrap();
        assert_eq!(index.members[&key], HashSet::from([31]));
        assert_eq!(index.omissions(key), 0);
        assert_eq!(index.omissions(rnam_cell(60, 3, -3)), 2);
        assert_eq!(index.omissions(rnam_cell(60, 4, -3)), 1);
        assert_eq!(index.omissions(rnam_cell(60, 5, -3)), 1);
        assert_eq!(
            large_reference_rows(&connection, key).references[0].form_id,
            31
        );
    }

    #[test]
    fn large_reference_query_counts_extreme_positions_and_unresolved_enable_state() {
        let connection = Connection::open_in_memory().unwrap();
        let key = large_reference_fixture(&connection);
        enable_columns(&connection);
        connection
            .execute_batch(
                r#"INSERT INTO large_references VALUES(60,2,-3,30),(60,2,-3,32),(60,2,-3,33);
               UPDATE "references" SET pos_x=-1e30 WHERE id=30;
               UPDATE "references" SET enable_parent_id=99,enable_parent_flags=0 WHERE id=31;
               INSERT INTO "references" VALUES(32,10,20,8250,-12150,55,0,0,0,1,2048,NULL,NULL);
               INSERT INTO "references" VALUES(33,10,20,8250,-12150,55,0,0,0,1,0,NULL,NULL);
               INSERT INTO exterior_spatial VALUES(32,8250,8250,-12150,-12150,55,55,10,60);
               INSERT INTO exterior_spatial VALUES(33,8250,8250,-12150,-12150,55,55,10,60);"#,
            )
            .unwrap();
        let rows = large_reference_rows(&connection, key);
        assert_eq!(rows.missing, 2);
        assert_eq!(
            rows.references
                .iter()
                .map(|row| (row.form_id, row.initially_enabled))
                .collect::<Vec<_>>(),
            [(32, false), (33, true)]
        );
        let payload = load_cell(&connection, 1, key).unwrap();
        for (id, unresolved) in [(31, true), (32, false)] {
            let row = payload
                .references
                .iter()
                .find(|row| row.form_id == id)
                .unwrap();
            assert!(!row.initially_enabled);
            assert_eq!(row.enable_state_unresolved, unresolved);
        }
    }

    #[test]
    fn disconnected_large_reference_reply_logs_sql_error() {
        use crate::bug_report::logging::{RecentLogs, report_log_layer};
        use bevy::{
            log::tracing_subscriber::{Registry, prelude::*},
            prelude::App,
        };

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        fixture(&Connection::open(&path).unwrap());
        let (requests, inbox) = unbounded();
        let (reply, receiver) = bounded(1);
        drop(receiver);
        requests
            .send(DatabaseRequest::LoadLargeReferences {
                key: rnam_cell(60, 2, -3),
                cancelled: Arc::new(AtomicBool::new(false)),
                omissions: 0,
                reply,
            })
            .unwrap();
        requests.send(DatabaseRequest::Shutdown).unwrap();
        let mut app = App::new();
        let subscriber = Registry::default().with(report_log_layer(&mut app));
        tracing::subscriber::with_default(subscriber, || {
            worker(
                (path, WorldDatabaseFeatures::default()),
                inbox,
                unbounded().0,
                unbounded().0,
                unbounded().0,
                unbounded().0,
                Arc::default(),
            );
        });
        let diagnostics = app.world().resource::<RecentLogs>().snapshot();
        assert!(
            diagnostics.contains("large-reference request failed after cancellation"),
            "{diagnostics}"
        );
        assert!(
            diagnostics.contains("no such table: large_references"),
            "{diagnostics}"
        );
    }

    #[test]
    fn disabled_legacy_doors_preserve_query_layout_without_reading_core_doors() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        add_door_links(&connection);
        let core =
            ReferenceQuery::for_connection(&connection, WorldDatabaseFeatures::default()).unwrap();
        assert!(core.joins.contains("door_links"));
        let mut denied = ReferenceQuery::for_connection(
            &connection,
            WorldDatabaseFeatures {
                door_links: DoorLinksAccess::Disabled,
            },
        )
        .unwrap();
        assert!(!denied.joins.contains("door_links"));
        assert!(denied.columns.contains(ABSENT_DOOR_COLUMNS));
        let sql = format!(
            "SELECT {} FROM \"references\" r{} WHERE r.id=30",
            denied.columns, denied.joins
        );
        connection
            .query_row(&sql, [], |row| {
                for index in 25..34 {
                    assert_eq!(row.get::<_, Option<i64>>(index)?, None);
                }
                Ok(())
            })
            .unwrap();
        let payload =
            database::load_cell(&connection, &mut denied, 1, CellKey::Interior(99)).unwrap();
        assert!(
            payload
                .references
                .iter()
                .all(|reference| reference.door.is_none())
        );
    }

    #[test]
    fn enable_metadata_does_not_decode_reserved_door_slots() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        enable_columns(&connection);
        connection
            .execute_batch(
                "UPDATE \"references\" SET header_flags=2048,enable_parent_id=20,enable_parent_flags=1 WHERE id=30;",
            )
            .unwrap();
        let mut query =
            ReferenceQuery::for_connection(&connection, WorldDatabaseFeatures::default()).unwrap();
        let sql = format!(
            "SELECT {} FROM \"references\" r{} WHERE r.id=30",
            query.columns, query.joins
        );
        connection
            .query_row(&sql, [], |row| {
                for index in 25..34 {
                    assert_eq!(row.get::<_, Option<i64>>(index)?, None);
                }
                for index in 34..37 {
                    assert_eq!(row.get::<_, Option<i64>>(index)?, None);
                }
                Ok(())
            })
            .unwrap();

        // Model #128's nine-column projection with distinct destination and
        // arrival values, without implementing or depending on its door tables.
        // Bounds COALESCE expressions contain commas, so replace the exact
        // suffix instead of treating the SQL text as a CSV list.
        query.columns = query.columns.replace(
            &format!(",{ABSENT_DOOR_COLUMNS},{ABSENT_EMITTANCE_COLUMNS},r.header_flags"),
            ",123,456,NULL,1.25,2.5,3.75,0.1,0.2,0.3,NULL,NULL,NULL,r.header_flags",
        );
        let sql = format!(
            "SELECT {} FROM \"references\" r{} WHERE r.id=30",
            query.columns, query.joins
        );
        connection
            .query_row(&sql, [], |row| {
                assert_eq!(row.get::<_, u32>(25)?, 123);
                assert_eq!(row.get::<_, u32>(26)?, 456);
                assert_eq!(row.get::<_, Option<u32>>(27)?, None);
                assert_eq!(row.get::<_, f32>(28)?, 1.25);
                let (_, inputs) = map_reference(row)?;
                assert_eq!(inputs.header_flags, 2048);
                assert_eq!(inputs.parent_id, Some(20));
                assert_eq!(inputs.parent_flags, 1);
                Ok(())
            })
            .unwrap();
        for key in [
            CellKey::Interior(10),
            CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 2,
                grid_y: -3,
            },
        ] {
            let payload = database::load_cell(&connection, &mut query, 1, key).unwrap();
            let child = payload
                .references
                .iter()
                .find(|row| row.form_id == 30)
                .unwrap();
            assert!(!child.initially_enabled);
        }
    }

    #[test]
    fn starts_dead_comes_from_the_reference_header_and_defaults_off() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        let mut legacy =
            ReferenceQuery::for_connection(&connection, WorldDatabaseFeatures::default()).unwrap();
        let payload =
            database::load_cell(&connection, &mut legacy, 1, CellKey::Interior(10)).unwrap();
        assert!(!payload.references.is_empty());
        assert!(payload.references.iter().all(|row| !row.starts_dead));
        enable_columns(&connection);
        // 0x200 Starts Dead with Persistent (0x400); 0x800 alone is Initially Disabled.
        connection
            .execute_batch(
                "UPDATE \"references\" SET header_flags=1536 WHERE id=30;
                 UPDATE \"references\" SET header_flags=2048 WHERE id<>30;",
            )
            .unwrap();
        let mut query =
            ReferenceQuery::for_connection(&connection, WorldDatabaseFeatures::default()).unwrap();
        let payload =
            database::load_cell(&connection, &mut query, 1, CellKey::Interior(10)).unwrap();
        for row in &payload.references {
            assert_eq!(row.starts_dead, row.form_id == 30, "{:08X}", row.form_id);
        }
        assert!(payload.references.iter().any(|row| row.form_id == 30));
    }

    #[test]
    fn initial_enable_state_uses_parents_outside_the_loaded_cell_without_models() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        enable_columns(&connection);
        connection.execute_batch(
            "INSERT INTO \"references\"(id,cell_id,base_form_id,header_flags) VALUES(100,500,9999,2048);
             INSERT INTO \"references\"(id,cell_id,base_form_id,header_flags,enable_parent_id,enable_parent_flags)
                 VALUES(200,600,9998,0,100,1);
             UPDATE \"references\" SET header_flags=2048,enable_parent_id=200,enable_parent_flags=952044802 WHERE id=30;
             UPDATE \"references\" SET enable_parent_id=30,enable_parent_flags=1 WHERE id=31;"
        ).unwrap();
        let mut query =
            ReferenceQuery::for_connection(&connection, WorldDatabaseFeatures::default()).unwrap();
        for _ in 0..2 {
            let interior =
                database::load_cell(&connection, &mut query, 1, CellKey::Interior(99)).unwrap();
            assert_eq!(interior.references.len(), 1);
            assert!(!interior.references[0].initially_enabled);
            let exterior = database::load_cell(
                &connection,
                &mut query,
                2,
                CellKey::Exterior {
                    worldspace_id: 60,
                    grid_x: 2,
                    grid_y: -3,
                },
            )
            .unwrap();
            assert_eq!(
                exterior.references.len(),
                2,
                "hidden rows remain in the payload"
            );
            assert!(
                exterior
                    .references
                    .iter()
                    .find(|row| row.form_id == 30)
                    .unwrap()
                    .initially_enabled
            );
            assert!(
                !exterior
                    .references
                    .iter()
                    .find(|row| row.form_id == 31)
                    .unwrap()
                    .initially_enabled
            );
        }
        assert!(query.enable_errors.is_empty());
    }

    #[test]
    fn missing_and_cyclic_enable_parents_remain_hidden_and_are_diagnosed_once() {
        for parent in [99, 31] {
            let connection = Connection::open_in_memory().unwrap();
            fixture(&connection);
            enable_columns(&connection);
            connection.execute(
                "UPDATE \"references\" SET enable_parent_id=?1,enable_parent_flags=1 WHERE id=30",
                [parent],
            ).unwrap();
            connection.execute_batch(
                "UPDATE \"references\" SET enable_parent_id=30,enable_parent_flags=1 WHERE id=31;"
            ).unwrap();
            let mut query =
                ReferenceQuery::for_connection(&connection, WorldDatabaseFeatures::default())
                    .unwrap();
            for _ in 0..2 {
                let payload = database::load_cell(
                    &connection,
                    &mut query,
                    1,
                    CellKey::Exterior {
                        worldspace_id: 60,
                        grid_x: 2,
                        grid_y: -3,
                    },
                )
                .unwrap();
                assert_eq!(payload.references.len(), 2);
                assert!(payload.references.iter().all(|row| !row.initially_enabled));
                assert_eq!(query.enable_errors.len(), 1);
            }
        }
    }

    #[test]
    /// Pin the shared resolver's literal initial-state rules through real database loading.
    fn shared_initial_enable_rules_preserve_database_loading_states() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        enable_columns(&connection);
        type FixtureRow = (u32, u32, Option<u32>, Option<u32>, bool);
        let rows: &[FixtureRow] = &[
            (100, 2048, None, None, false),
            (101, 0, None, None, true),
            (102, 16384, None, None, true),
            (103, 2048, Some(0), Some(1), false),
            (104, 0, Some(0), None, true),
            (110, 2048, Some(101), Some(0), true),
            (111, 0, Some(100), Some(0), false),
            (112, 0, Some(100), Some(1), true),
            (113, 0, Some(100), Some(952044802), false),
            (114, 2048, Some(112), Some(1), false),
            (115, 0, Some(999), Some(1), false),
            (116, 0, Some(117), Some(1), false),
            (117, 0, Some(116), Some(0), false),
            (118, 0, Some(118), Some(1), false),
            (119, 2048, Some(20), Some(0), true),
            (120, 0, Some(20), Some(1), false),
        ];
        for &(id, flags, parent, parent_flags, _) in rows {
            connection.execute(
                "INSERT INTO \"references\"(id,cell_id,base_form_id,pos_x,pos_y,pos_z,rot_x,rot_y,rot_z,scale,header_flags,enable_parent_id,enable_parent_flags)
                 VALUES(?1,600,20,0,0,0,0,0,0,1,?2,?3,?4)",
                params![id, flags, parent, parent_flags],
            ).unwrap();
        }
        let mut query =
            ReferenceQuery::for_connection(&connection, WorldDatabaseFeatures::default()).unwrap();
        for _ in 0..2 {
            let payload =
                database::load_cell(&connection, &mut query, 1, CellKey::Interior(600)).unwrap();
            assert_eq!(payload.references.len(), 16);
            for &(id, _, _, _, enabled) in rows {
                let reference = payload
                    .references
                    .iter()
                    .find(|row| row.form_id == id)
                    .unwrap();
                assert_eq!(reference.initially_enabled, enabled, "reference {id}");
            }
            assert_eq!(query.enable_errors.len(), 3);
        }
        assert_eq!(
            query.enable_states.decision_inputs(114),
            Some(vec![
                shared::initial_enable::EnableDecisionInput::Reference {
                    form_id: 114,
                    inputs: InitialEnableInputs {
                        header_flags: 2048,
                        parent_id: Some(112),
                        parent_flags: 1
                    },
                },
                shared::initial_enable::EnableDecisionInput::Reference {
                    form_id: 112,
                    inputs: InitialEnableInputs {
                        header_flags: 0,
                        parent_id: Some(100),
                        parent_flags: 1
                    },
                },
                shared::initial_enable::EnableDecisionInput::Reference {
                    form_id: 100,
                    inputs: InitialEnableInputs {
                        header_flags: 2048,
                        parent_id: None,
                        parent_flags: 0
                    },
                },
            ])
        );
    }

    #[test]
    fn authored_multibound_override_survives_the_existing_database_projection() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        enable_columns(&connection);
        connection
            .execute(
                "UPDATE \"references\" SET header_flags=?1 WHERE id=31",
                [shared::records::MULTIBOUND_REFERENCE_FLAG],
            )
            .unwrap();
        let unrestricted = load_cell(&connection, 1, CellKey::Interior(99)).unwrap();
        assert!(unrestricted.references[0].has_multibound_override);
        let automatic = load_cell(&connection, 1, CellKey::Interior(10)).unwrap();
        assert!(!automatic.references[0].has_multibound_override);
    }

    #[test]
    fn versioned_named_room_targets_are_identified_before_streaming() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        connection.execute_batch(
            "CREATE TABLE room_graph_stats(name TEXT PRIMARY KEY, value INTEGER);
             INSERT INTO room_graph_stats VALUES('visibility_version',2),('assignment_version',1);
             CREATE TABLE room_reference_rules(reference_id INTEGER PRIMARY KEY,cell_id INTEGER,assignment TEXT,target_ref INTEGER);
             INSERT INTO room_reference_rules VALUES(30,10,'target',1),(31,99,'target',1);
             INSERT INTO \"references\" VALUES(32,99,20,0,0,0,0,0,0,1),(33,99,20,0,0,0,0,0,0,1);
             INSERT INTO room_reference_rules VALUES(32,99,'none',NULL),(33,99,'auto',NULL);",
        ).unwrap();
        let interior = load_cell(&connection, 1, CellKey::Interior(99)).unwrap();
        let targets: Vec<_> = interior
            .references
            .iter()
            .filter(|row| row.named_room_target)
            .map(|row| row.form_id)
            .collect();
        assert_eq!(targets, [31]);
        assert!(
            exterior_payload(&connection)
                .references
                .iter()
                .all(|row| !row.named_room_target)
        );

        connection
            .execute(
                "DELETE FROM room_graph_stats WHERE name='assignment_version'",
                [],
            )
            .unwrap();
        let legacy = load_cell(&connection, 1, CellKey::Interior(99)).unwrap();
        assert!(legacy.references.iter().all(|row| !row.named_room_target));
    }

    #[test]
    fn legacy_reference_columns_default_enabled_but_partial_columns_fail() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        let payload = load_cell(&connection, 1, CellKey::Interior(99)).unwrap();
        assert!(payload.references.iter().all(|row| row.initially_enabled));
        assert!(
            payload
                .references
                .iter()
                .all(|row| !row.has_multibound_override)
        );
        connection
            .execute_batch(
                "ALTER TABLE \"references\" ADD COLUMN header_flags INTEGER NOT NULL DEFAULT 0;",
            )
            .unwrap();
        let error = load_cell(&connection, 1, CellKey::Interior(99)).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("incomplete reference enable-state columns")
        );
    }

    #[test]
    fn corrupt_parent_flags_fail_the_cell_instead_of_inventing_enabled_state() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        enable_columns(&connection);
        connection.execute_batch(
            "INSERT INTO \"references\"(id,cell_id,base_form_id,header_flags) VALUES(100,500,9999,-1);
             UPDATE \"references\" SET enable_parent_id=100,enable_parent_flags=1 WHERE id=31;"
        ).unwrap();
        let error = load_cell(&connection, 1, CellKey::Interior(99)).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("enable state of reference 0000001F")
        );
    }

    #[test]
    fn nonzero_enable_parent_requires_flags_in_the_database() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        enable_columns(&connection);
        connection
            .execute_batch("UPDATE \"references\" SET enable_parent_id=30 WHERE id=31;")
            .unwrap();
        let error = load_cell(&connection, 1, CellKey::Interior(99)).unwrap_err();
        assert!(format!("{error:#}").contains("enable parent has no XESP flags"));
    }

    fn lod_fixture(connection: &Connection) {
        connection
            .execute_batch(
                "CREATE TABLE worldspaces(id INTEGER PRIMARY KEY,lod_origin_x INTEGER,lod_origin_y INTEGER);
                 CREATE TABLE lod_build(id INTEGER PRIMARY KEY,build_identity TEXT NOT NULL);
                 CREATE TABLE lod_chunks(
                    worldspace_id INTEGER NOT NULL,tier INTEGER NOT NULL,anchor_x INTEGER NOT NULL,anchor_y INTEGER NOT NULL,
                    payload_path TEXT NOT NULL,content_hash TEXT NOT NULL,
                    bounds_min_x REAL NOT NULL,bounds_min_y REAL NOT NULL,bounds_min_z REAL NOT NULL,
                    bounds_max_x REAL NOT NULL,bounds_max_y REAL NOT NULL,bounds_max_z REAL NOT NULL,
                    source_cells TEXT NOT NULL,PRIMARY KEY(worldspace_id,tier,anchor_x,anchor_y));
                 CREATE VIRTUAL TABLE lod_chunks_spatial USING rtree(
                    id,minX,maxX,minY,maxY,+worldspace_id,+tier,+anchor_x,+anchor_y);
                 INSERT INTO worldspaces VALUES(60,-8,12);",
            )
            .unwrap();
        connection
            .execute("INSERT INTO lod_build VALUES(1,?1)", ["a".repeat(64)])
            .unwrap();
        connection
            .execute(
                "INSERT INTO lod_chunks VALUES(60,4,-1,2,'lod/0000003c/4/cell_-1_2.glb',?1,\
                 -50000.0,50000.0,0.0,-40000.0,60000.0,100.0,'-12,20;-11,20')",
                ["b".repeat(64)],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO lod_chunks_spatial VALUES(1,-50000.0,-40000.0,50000.0,60000.0,60,4,-1,2)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO lod_chunks VALUES(60,8,-1,2,'lod/0000003c/8/cell_-1_2.glb',?1,\
                 -50000.0,50000.0,0.0,-40000.0,60000.0,100.0,'-12,20')",
                ["c".repeat(64)],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO lod_chunks_spatial VALUES(2,-50000.0,-40000.0,50000.0,60000.0,60,8,-1,2)",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO lod_chunks VALUES(61,4,-1,2,'lod/0000003d/4/cell_-1_2.glb',?1,\
                 -50000.0,50000.0,0.0,-40000.0,60000.0,100.0,'-12,20')",
                ["d".repeat(64)],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO lod_chunks_spatial VALUES(3,-50000.0,-40000.0,50000.0,60000.0,61,4,-1,2)",
                [],
            )
            .unwrap();
    }

    fn lod_query(min: [f64; 2], max: [f64; 2]) -> LodChunkQuery {
        LodChunkQuery {
            worldspace_id: 60,
            tier: LodTier::Tier4,
            bounds_min: min,
            bounds_max: max,
        }
    }

    /// Builds a database and conversion manifest with the current combined LOD identities.
    fn lod_build_contract_fixture(path: &Path, chunks: u32, identity: &str) {
        std::fs::write(
            path.parent().unwrap().join("conversion-manifest.json"),
            serde_json::to_vec(
                &serde_json::json!({"schema_version": shared::LOD_CONVERTER_SCHEMA_VERSION}),
            )
            .unwrap(),
        )
        .unwrap();
        let connection = Connection::open(path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE schema_info(version INTEGER NOT NULL);
                 CREATE TABLE lod_chunks(id INTEGER PRIMARY KEY);
                 CREATE TABLE lod_build(id INTEGER PRIMARY KEY,build_identity TEXT NOT NULL);",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO schema_info VALUES(?1)",
                [shared::WORLD_DATABASE_SCHEMA_VERSION],
            )
            .unwrap();
        for id in 0..chunks {
            connection
                .execute("INSERT INTO lod_chunks(id) VALUES(?1)", [id])
                .unwrap();
        }
        connection
            .execute(
                "INSERT INTO lod_build(id,build_identity) VALUES(1,?1)",
                [identity],
            )
            .unwrap();
    }

    const OBJECT_PATH: &str = "lod/0000003c/16/objects_0_0.glb";

    /// The additive object LOD table, with one level-16 chunk for worldspace 60 whose file is
    /// the bytes `payload` (its hash is computed from them).
    fn object_chunk_fixture(connection: &Connection, path: &str, payload: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        connection
            .execute_batch(
                "CREATE TABLE lod_object_chunks(
                    worldspace_id INTEGER NOT NULL,tier INTEGER NOT NULL,anchor_x INTEGER NOT NULL,anchor_y INTEGER NOT NULL,
                    payload_path TEXT NOT NULL,content_hash TEXT NOT NULL,
                    bounds_min_x REAL NOT NULL,bounds_min_y REAL NOT NULL,bounds_min_z REAL NOT NULL,
                    bounds_max_x REAL NOT NULL,bounds_max_y REAL NOT NULL,bounds_max_z REAL NOT NULL,
                    source_cells TEXT NOT NULL,PRIMARY KEY(worldspace_id,tier,anchor_x,anchor_y));",
            )
            .unwrap();
        let hash: String = Sha256::digest(payload)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        connection
            .execute(
                "INSERT INTO lod_object_chunks VALUES(60,16,0,0,?1,?2,\
                 0.0,0.0,0.0,65536.0,65536.0,500.0,'-8,12;-7,12')",
                [path, hash.as_str()],
            )
            .unwrap();
        hash
    }

    #[test]
    fn a_pack_without_the_object_lod_table_loads_no_object_chunks() {
        let connection = Connection::open_in_memory().unwrap();
        lod_fixture(&connection);
        assert!(load_lod_object_chunks(&connection, 60).unwrap().is_empty());
        // The terrain loader is unaffected by the object table's absence.
        assert_eq!(
            load_lod_chunks(
                &connection,
                lod_query([-50_000.0, 0.0], [50_000.0, 60_000.0])
            )
            .unwrap()
            .len(),
            1
        );
    }

    #[test]
    fn object_chunks_load_under_the_terrain_contract_and_leave_terrain_alone() {
        let connection = Connection::open_in_memory().unwrap();
        lod_fixture(&connection);
        let hash = object_chunk_fixture(&connection, OBJECT_PATH, b"glb");
        let chunks = load_lod_object_chunks(&connection, 60).unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].key.tier, LodTier::Tier16);
        assert_eq!(chunks[0].payload_path, OBJECT_PATH);
        assert_eq!(chunks[0].content_hash, hash);
        assert_eq!(chunks[0].build_identity, "a".repeat(64));
        assert_eq!(chunks[0].origin, LodOrigin::new(-8, 12));
        // Another worldspace has none, and the terrain rows are the same as without the table.
        assert!(load_lod_object_chunks(&connection, 61).unwrap().is_empty());
        assert_eq!(
            load_lod_chunks(
                &connection,
                lod_query([-50_000.0, 0.0], [50_000.0, 60_000.0])
            )
            .unwrap()
            .len(),
            1
        );
    }

    #[test]
    fn a_damaged_object_row_fails_closed_instead_of_being_skipped() {
        // A terrain-style path, a bad hash and an unsafe path are errors, not skipped rows.
        for (path, hash_sql) in [
            ("lod/0000003c/16/cell_0_0.glb", None),
            (
                OBJECT_PATH,
                Some("UPDATE lod_object_chunks SET content_hash='xyz'"),
            ),
            ("../objects_0_0.glb", None),
        ] {
            let connection = Connection::open_in_memory().unwrap();
            lod_fixture(&connection);
            object_chunk_fixture(&connection, path, b"glb");
            if let Some(sql) = hash_sql {
                connection.execute_batch(sql).unwrap();
            }
            assert!(
                load_lod_object_chunks(&connection, 60).is_err(),
                "{path} {hash_sql:?}"
            );
        }
        // An identity that is not a SHA-256 digest fails the whole load.
        let connection = Connection::open_in_memory().unwrap();
        lod_fixture(&connection);
        object_chunk_fixture(&connection, OBJECT_PATH, b"glb");
        connection
            .execute_batch("UPDATE lod_build SET build_identity='bad'")
            .unwrap();
        assert!(load_lod_object_chunks(&connection, 60).is_err());
    }

    #[test]
    fn a_missing_or_damaged_object_payload_fails_closed() {
        let connection = Connection::open_in_memory().unwrap();
        lod_fixture(&connection);
        object_chunk_fixture(&connection, OBJECT_PATH, b"glb");
        let chunks = load_lod_object_chunks(&connection, 60).unwrap();
        let assets = tempfile::tempdir().unwrap();

        let missing = verify_lod_object_payloads(assets.path(), &chunks).unwrap_err();
        assert!(
            format!("{missing:#}").contains("failed to read LOD payload"),
            "{missing:#}"
        );

        let file = assets.path().join(OBJECT_PATH);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"damaged").unwrap();
        let damaged = verify_lod_object_payloads(assets.path(), &chunks).unwrap_err();
        assert!(format!("{damaged:#}").contains("expected"), "{damaged:#}");

        std::fs::write(&file, b"glb").unwrap();
        verify_lod_object_payloads(assets.path(), &chunks).unwrap();
    }

    #[test]
    fn legacy_databases_render_without_lod_but_cannot_advertise_lod() {
        for version in [3, 4, 5] {
            let directory = tempfile::tempdir().unwrap();
            let connection = Connection::open(directory.path().join("skyrim_world.db")).unwrap();
            connection.execute_batch(&format!(
                "CREATE TABLE schema_info(version INTEGER NOT NULL); INSERT INTO schema_info VALUES({version});"
            )).unwrap();
            if version == 5 {
                connection.execute_batch("CREATE TABLE grass_types(id INTEGER PRIMARY KEY); CREATE TABLE landscape_texture_grasses(ltex_id INTEGER,gras_id INTEGER); INSERT INTO grass_types VALUES(1); INSERT INTO landscape_texture_grasses VALUES(2,1);").unwrap();
            }
            assert!(
                load_lod_chunks(&connection, lod_query([0.0, 0.0], [1.0, 1.0]))
                    .unwrap()
                    .is_empty()
            );
            validate_lod_build_contract(directory.path(), 20).unwrap();
            std::fs::write(directory.path().join("lod-manifest.json"), b"{}").unwrap();
            assert!(validate_lod_build_contract(directory.path(), 20).is_err());
        }
    }

    /// Current database schemas require LOD tables even when no LOD manifest is present.
    #[test]
    fn current_database_requires_lod_tables_even_without_manifest() {
        let directory = tempfile::tempdir().unwrap();
        let connection = Connection::open(directory.path().join("skyrim_world.db")).unwrap();
        connection
            .execute_batch("CREATE TABLE schema_info(version INTEGER NOT NULL);")
            .unwrap();
        connection
            .execute(
                "INSERT INTO schema_info VALUES(?1)",
                [shared::WORLD_DATABASE_SCHEMA_VERSION],
            )
            .unwrap();
        assert!(load_lod_chunks(&connection, lod_query([0.0, 0.0], [1.0, 1.0])).is_err());
        assert!(validate_lod_build_contract(directory.path(), 20).is_err());
    }

    #[test]
    fn combined_lod_requires_exact_latest_producer_and_database() {
        let directory = tempfile::tempdir().unwrap();
        let identity = "a".repeat(64);
        let database = directory.path().join("skyrim_world.db");
        lod_build_contract_fixture(&database, 1, &identity);
        for (producer, world, accepted) in [
            (
                shared::LOD_CONVERTER_SCHEMA_VERSION,
                shared::WORLD_DATABASE_SCHEMA_VERSION,
                true,
            ),
            (25, shared::WORLD_DATABASE_SCHEMA_VERSION, false),
            (shared::LOD_CONVERTER_SCHEMA_VERSION, 8, false),
            (25, 8, false),
            (24, shared::WORLD_DATABASE_SCHEMA_VERSION, false),
            (shared::LOD_CONVERTER_SCHEMA_VERSION, 7, false),
            (24, 7, false),
            (24, 6, false),
            (23, 7, false),
            (22, 7, false),
            (21, 7, false),
            (20, 6, false),
            (19, 7, false),
            (16, 7, false),
        ] {
            std::fs::write(
                directory.path().join("conversion-manifest.json"),
                serde_json::to_vec(&serde_json::json!({"schema_version": producer})).unwrap(),
            )
            .unwrap();
            Connection::open(&database)
                .unwrap()
                .execute("UPDATE schema_info SET version=?1", [world])
                .unwrap();
            std::fs::write(
                directory.path().join("lod-manifest.json"),
                serde_json::to_vec(&serde_json::json!({
                    "build_identity": identity, "converter_schema": producer,
                    "world_database_schema": world, "chunks": 1,
                    "land_texture_repeats_per_cell": shared::LAND_TEXTURE_REPEATS_PER_CELL,
                }))
                .unwrap(),
            )
            .unwrap();
            assert_eq!(
                validate_lod_build_contract(directory.path(), producer).is_ok(),
                accepted,
                "producer={producer} world={world}"
            );
        }
        Connection::open(&database)
            .unwrap()
            .execute(
                "UPDATE schema_info SET version=?1",
                [shared::WORLD_DATABASE_SCHEMA_VERSION],
            )
            .unwrap();
        std::fs::write(
            directory.path().join("lod-manifest.json"),
            serde_json::to_vec(&serde_json::json!({
                "build_identity": identity, "converter_schema": 24,
                "world_database_schema": shared::WORLD_DATABASE_SCHEMA_VERSION,
                "chunks": 1, "land_texture_repeats_per_cell": shared::LAND_TEXTURE_REPEATS_PER_CELL,
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            directory.path().join("conversion-manifest.json"),
            br#"{"schema_version":20}"#,
        )
        .unwrap();
        assert!(validate_lod_build_contract(directory.path(), 21).is_err());
    }

    #[test]
    fn worlds_without_compiled_chunks_do_not_require_lod_origins() {
        let connection = Connection::open_in_memory().unwrap();
        lod_fixture(&connection);
        let mut query = lod_query([0.0, 0.0], [1.0, 1.0]);
        query.worldspace_id = 99;
        assert!(load_lod_chunks(&connection, query).unwrap().is_empty());
    }

    #[test]
    fn full_database_queue_rejects_lod_queries_without_blocking() {
        let (requests, _receiver) = bounded(1);
        requests.send(DatabaseRequest::Shutdown).unwrap();
        let error = enqueue_lod_query(&requests, 1, lod_query([0.0, 0.0], [1.0, 1.0]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("queue is full"), "{error}");
    }

    #[test]
    fn full_database_queue_rejects_cell_intake_without_blocking() {
        let (database, requests, _responses) = WorldDatabase::channel_fixture(1);
        let request = || DatabaseRequest::Load {
            generation: 1,
            key: CellKey::Interior(1),
            queued_at: Instant::now(),
        };
        database.try_request(request()).unwrap();
        let error = database.try_request(request()).unwrap_err().to_string();
        assert!(error.contains("queue is full"), "{error}");
        assert_eq!(requests.len(), 1);
    }

    #[test]
    fn runtime_lod_contract_rejects_missing_mixed_and_incomplete_manifests() {
        let directory = tempfile::tempdir().unwrap();
        let identity = "a".repeat(64);
        let database = directory.path().join("skyrim_world.db");
        lod_build_contract_fixture(&database, 1, &identity);
        let manifest_path = directory.path().join("lod-manifest.json");
        std::fs::write(
            &manifest_path,
            serde_json::to_vec(&serde_json::json!({
                "build_identity": identity,
                "converter_schema": shared::LOD_CONVERTER_SCHEMA_VERSION,
                "land_texture_repeats_per_cell": shared::LAND_TEXTURE_REPEATS_PER_CELL,
                "world_database_schema": shared::WORLD_DATABASE_SCHEMA_VERSION,
                "chunks": 1,
            }))
            .unwrap(),
        )
        .unwrap();
        validate_lod_build_contract(directory.path(), shared::LOD_CONVERTER_SCHEMA_VERSION)
            .unwrap();
        let current: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        let mut stale = current.clone();
        stale["land_texture_repeats_per_cell"] = serde_json::json!(8.0);
        std::fs::write(&manifest_path, serde_json::to_vec(&stale).unwrap()).unwrap();
        assert!(
            validate_lod_build_contract(directory.path(), shared::LOD_CONVERTER_SCHEMA_VERSION)
                .unwrap_err()
                .to_string()
                .contains("texture scale is stale")
        );
        std::fs::write(&manifest_path, serde_json::to_vec(&current).unwrap()).unwrap();

        let connection = Connection::open(&database).unwrap();
        connection
            .execute(
                "UPDATE lod_build SET build_identity=?1 WHERE id=1",
                ["b".repeat(64)],
            )
            .unwrap();
        drop(connection);
        let error =
            validate_lod_build_contract(directory.path(), shared::LOD_CONVERTER_SCHEMA_VERSION)
                .unwrap_err()
                .to_string();
        assert!(error.contains("identities do not match"), "{error}");

        std::fs::remove_file(&manifest_path).unwrap();
        let error =
            validate_lod_build_contract(directory.path(), shared::LOD_CONVERTER_SCHEMA_VERSION)
                .unwrap_err()
                .to_string();
        assert!(error.contains("lod-manifest.json is missing"), "{error}");
    }

    #[test]
    fn runtime_lod_contract_allows_a_world_with_no_compiled_chunks() {
        let directory = tempfile::tempdir().unwrap();
        lod_build_contract_fixture(
            &directory.path().join("skyrim_world.db"),
            0,
            &"a".repeat(64),
        );
        validate_lod_build_contract(directory.path(), 16).unwrap();
    }

    #[test]
    fn loads_exterior_cell_through_spatial_index() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        let payload = load_cell(
            &connection,
            9,
            CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 2,
                grid_y: -3,
            },
        )
        .unwrap();
        assert_eq!(payload.generation, 9);
        assert_eq!(payload.cell_id, 10);
        assert_eq!(payload.references.len(), 2);
        assert!(
            payload
                .references
                .iter()
                .any(|reference| reference.cell_id == 99)
        );
        assert_eq!(
            payload.references[0].model_path.as_deref(),
            Some("architecture/wall.nif")
        );
        assert_eq!(payload.references[0].bounds_max, [1.0, 2.0, 3.0]);
    }

    #[test]
    fn legacy_world6_lod_metadata_remains_queryable() {
        let connection = Connection::open_in_memory().unwrap();
        connection.execute_batch("CREATE TABLE schema_info(version INTEGER NOT NULL); INSERT INTO schema_info VALUES(6);").unwrap();
        lod_fixture(&connection);
        let chunks = load_lod_chunks(
            &connection,
            lod_query([-46000.0, 54000.0], [-45000.0, 55000.0]),
        )
        .unwrap();
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].origin, LodOrigin::new(-8, 12));
        assert_eq!(chunks[0].source_cells, vec![[-12, 20], [-11, 20]]);
    }

    #[test]
    fn lod_query_uses_world_space_overlap_and_returns_validated_metadata() {
        let connection = Connection::open_in_memory().unwrap();
        lod_fixture(&connection);

        let chunks = load_lod_chunks(
            &connection,
            lod_query([-46000.0, 54000.0], [-45000.0, 55000.0]),
        )
        .unwrap();
        assert_eq!(chunks.len(), 1);
        let chunk = &chunks[0];
        assert_eq!(
            chunk.key,
            ChunkKey::new(60, LodTier::Tier4, ChunkAnchor::new(-1, 2))
        );
        assert_eq!(chunk.payload_path, "lod/0000003c/4/cell_-1_2.glb");
        assert_eq!(chunk.content_hash, "b".repeat(64));
        assert_eq!(chunk.build_identity, "a".repeat(64));
        assert_eq!(chunk.origin, LodOrigin::new(-8, 12));
        assert_eq!(chunk.bounds.min, [-50000.0, 50000.0, 0.0]);
        assert_eq!(chunk.bounds.max, [-40000.0, 60000.0, 100.0]);
        assert_eq!(chunk.source_cells, vec![[-12, 20], [-11, 20]]);

        let misses = load_lod_chunks(&connection, lod_query([0.0, 0.0], [10.0, 10.0])).unwrap();
        assert!(misses.is_empty());
    }

    #[test]
    fn lod_query_rejects_malformed_tier_path_bounds_and_query_aabb() {
        assert!(lod_tier_from_database(3).is_err());

        let connection = Connection::open_in_memory().unwrap();
        lod_fixture(&connection);
        connection
            .execute(
                "UPDATE lod_chunks SET payload_path='../outside.glb' WHERE worldspace_id=60",
                [],
            )
            .unwrap();
        let error = load_lod_chunks(
            &connection,
            lod_query([-46000.0, 54000.0], [-45000.0, 55000.0]),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("unsafe or non-canonical payload path"),
            "{error}"
        );

        connection
            .execute(
                "UPDATE lod_chunks SET payload_path='lod/0000003c/4/cell_-1_2.glb',bounds_max_x=-60000.0 \
                 WHERE worldspace_id=60",
                [],
            )
            .unwrap();
        let error = load_lod_chunks(
            &connection,
            lod_query([-46000.0, 54000.0], [-45000.0, 55000.0]),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("unordered world-space bounds"), "{error}");

        let error = load_lod_chunks(&connection, lod_query([f64::NAN, 0.0], [1.0, 1.0]))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("non-finite or unordered X bounds"),
            "{error}"
        );
    }

    #[test]
    fn lod_query_rejects_missing_origin_and_invalid_source_cells() {
        let connection = Connection::open_in_memory().unwrap();
        lod_fixture(&connection);
        connection
            .execute("UPDATE worldspaces SET lod_origin_x=NULL WHERE id=60", [])
            .unwrap();
        let error = load_lod_chunks(
            &connection,
            lod_query([-46000.0, 54000.0], [-45000.0, 55000.0]),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("no valid X origin"), "{error}");

        connection
            .execute("UPDATE worldspaces SET lod_origin_x=-8 WHERE id=60", [])
            .unwrap();
        connection
            .execute(
                "UPDATE lod_chunks SET source_cells='not-a-cell' WHERE worldspace_id=60",
                [],
            )
            .unwrap();
        let error = load_lod_chunks(
            &connection,
            lod_query([-46000.0, 54000.0], [-45000.0, 55000.0]),
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("invalid source_cells metadata"), "{error}");
    }

    #[test]
    fn rejects_traversal_and_rooted_texture_paths() {
        assert_eq!(
            converted_texture_path("textures/../../secrets.dds".to_owned()),
            None
        );
        assert_eq!(
            converted_texture_path("textures//etc/passwd".to_owned()),
            None
        );
        assert_eq!(
            converted_texture_path(r"textures\..\..\secrets.dds".to_owned()),
            None
        );
        // Windows treats a drive-prefixed path as absolute (and `PathBuf::join`
        // would let it replace the base path entirely); Rust's path parsing is
        // OS-native, so this case only bites on the Windows target this engine
        // ships for.
        #[cfg(windows)]
        assert_eq!(
            converted_texture_path("textures/C:/Windows/evil.dds".to_owned()),
            None
        );
        // A plain relative path is unaffected.
        assert_eq!(
            converted_texture_path("textures/land/grass.dds".to_owned()),
            Some("textures/land/grass.ktx2".to_owned())
        );
    }

    #[test]
    fn base_record_type_distinguishes_fixed_static_from_movable_model() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        connection
            .execute_batch(
                "CREATE TABLE records(form_id INTEGER PRIMARY KEY,record_type TEXT NOT NULL);
                 INSERT INTO records VALUES(20,'STAT');
                 INSERT INTO statics VALUES(22,'clutter/barrel.nif',-1,-1,-1,1,1,1,1,0);
                 INSERT INTO records VALUES(22,'MISC');
                 INSERT INTO \"references\" VALUES(40,10,22,8250,-12150,55,0,0,0,1);
                 INSERT INTO exterior_spatial VALUES(40,8250,8250,-12150,-12150,55,55,10,60);",
            )
            .unwrap();
        let payload = load_cell(
            &connection,
            1,
            CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 2,
                grid_y: -3,
            },
        )
        .unwrap();
        let fixed = payload.references.iter().find(|r| r.form_id == 30).unwrap();
        let movable = payload.references.iter().find(|r| r.form_id == 40).unwrap();
        assert_eq!(fixed.base_record_type.as_deref(), Some("STAT"));
        assert_eq!(movable.base_record_type.as_deref(), Some("MISC"));
    }

    #[test]
    fn base_is_marker_reads_the_records_marker_flag_not_its_model_name() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        let exterior = CellKey::Exterior {
            worldspace_id: 60,
            grid_x: 2,
            grid_y: -3,
        };
        // The map marker carries the flag; the Civil War map flag has "marker" in its filename
        // but no flag. A marker flag on a model without "marker" in its path is still authoritative.
        connection
            .execute_batch(
                "INSERT INTO statics VALUES(23,'marker_map.nif',-1,-1,-1,1,1,1,1,8388608);
                 INSERT INTO statics VALUES(24,'clutter/civilwar/cwmapmarkers01.nif',-1,-1,-1,1,1,1,1,0);
                 INSERT INTO \"references\" VALUES(41,10,23,8250,-12150,55,0,0,0,1);
                 INSERT INTO exterior_spatial VALUES(41,8250,8250,-12150,-12150,55,55,10,60);
                 INSERT INTO \"references\" VALUES(42,10,24,8250,-12150,55,0,0,0,1);
                 INSERT INTO exterior_spatial VALUES(42,8250,8250,-12150,-12150,55,55,10,60);
                 INSERT INTO statics VALUES(25,'architecture/wall.nif',-1,-1,-1,1,1,1,1,8388608);
                 INSERT INTO \"references\" VALUES(43,10,25,8250,-12150,55,0,0,0,1);
                 INSERT INTO exterior_spatial VALUES(43,8250,8250,-12150,-12150,55,55,10,60);
                 INSERT INTO \"references\" VALUES(44,10,999,8250,-12150,55,0,0,0,1);
                 INSERT INTO exterior_spatial VALUES(44,8250,8250,-12150,-12150,55,55,10,60);",
            )
            .unwrap();
        let payload = load_cell(&connection, 1, exterior).unwrap();
        let marker = |form_id| {
            payload
                .references
                .iter()
                .find(|r| r.form_id == form_id)
                .unwrap()
                .base_is_marker
        };
        assert!(marker(41));
        assert!(!marker(42));
        assert!(!marker(30));
        assert!(marker(43));
        assert!(!marker(44));
    }

    #[test]
    fn catalog_rewrites_landscape_texture_paths() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE texture_sets(id INTEGER PRIMARY KEY,diffuse_path TEXT); CREATE TABLE landscape_textures(id INTEGER PRIMARY KEY,texture_set_id INTEGER); CREATE TABLE waters(id INTEGER PRIMARY KEY,flow_normal_path TEXT); INSERT INTO texture_sets VALUES(2,'Textures\\Landscape\\Tundra02.DDS'); INSERT INTO landscape_textures VALUES(1,2); INSERT INTO waters VALUES(9,'textures/water/flow.dds');",
            )
            .unwrap();
        drop(connection);
        let catalog = AssetCatalog::open(&path).unwrap();
        assert_eq!(
            catalog.landscape_diffuse(1),
            Some("textures/landscape/tundra02.ktx2")
        );
        assert_eq!(catalog.water_flow(9), Some("textures/water/flow.ktx2"));
        // This fixture's `waters` table predates the fresnel/reflectivity columns entirely, the
        // same shape a database converted before this change has; the catalog must tolerate it
        // rather than fail to open.
        assert_eq!(catalog.water_colors(9), None);
        assert!(!catalog.has_water_colors_schema());
        assert!(!catalog.is_partial_water(9));
    }

    #[test]
    fn catalog_returns_water_colors_and_factors() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE texture_sets(id INTEGER PRIMARY KEY,diffuse_path TEXT); \
                 CREATE TABLE landscape_textures(id INTEGER PRIMARY KEY,texture_set_id INTEGER); \
                 CREATE TABLE waters(id INTEGER PRIMARY KEY,opacity INTEGER,shallow_color INTEGER,deep_color INTEGER,reflection_color INTEGER,fresnel REAL,reflectivity REAL,flow_normal_path TEXT);",
            )
            .unwrap();
        let shallow = u32::from_le_bytes([38, 39, 24, 0]);
        let deep = u32::from_le_bytes([5, 14, 18, 0]);
        let reflection = u32::from_le_bytes([119, 140, 157, 0]);
        connection
            .execute(
                "INSERT INTO waters(id,opacity,shallow_color,deep_color,reflection_color,fresnel,reflectivity,flow_normal_path) VALUES (?1,?2,?3,?4,?5,?6,?7,NULL)",
                params![18u32, 35u32, shallow, deep, reflection, 0.10f32, 0.8f32],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO waters(id,opacity,shallow_color,deep_color,reflection_color,fresnel,reflectivity,flow_normal_path) VALUES (?1,NULL,?2,?3,?4,?5,?6,NULL)",
                params![19u32, shallow, deep, reflection, 0.10f32, 0.8f32],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO waters(id,opacity,shallow_color,deep_color,reflection_color,fresnel,reflectivity,flow_normal_path) VALUES (?1,140,?2,?3,?4,?5,?6,NULL)",
                params![20u32, shallow, deep, reflection, 0.10f32, 0.8f32],
            )
            .unwrap();
        drop(connection);
        let catalog = AssetCatalog::open(&path).unwrap();
        assert_eq!(
            catalog.water_colors(18),
            Some(WaterColors {
                shallow: [38, 39, 24],
                deep: [5, 14, 18],
                reflection: [119, 140, 157],
                fresnel: 0.10,
                reflectivity: 0.8,
                opacity: 35,
                fog: None,
                reflection_magnitude: None,
                fnam: None,
                underwater_fog: None,
            })
        );
        // A row missing opacity when the `opacity` column exists is a partial/broken `WATR` row
        // rather than silently taking `50`. An out-of-range opacity still clamps.
        assert!(catalog.has_water_colors_schema());
        assert_eq!(catalog.water_colors(19), None);
        assert!(catalog.is_partial_water(19));
        assert_eq!(
            catalog.water_colors(20).map(|colors| colors.opacity),
            Some(100)
        );
    }

    #[test]
    fn load_cell_leaves_null_statics_bounds_invalid() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE cells (id INTEGER PRIMARY KEY, worldspace_id INTEGER, grid_x INTEGER, grid_y INTEGER);
                 CREATE TABLE statics(id INTEGER PRIMARY KEY,editor_id TEXT,model_path TEXT,flags INTEGER NOT NULL,full_name TEXT,bounds_min_x REAL,bounds_min_y REAL,bounds_min_z REAL,bounds_max_x REAL,bounds_max_y REAL,bounds_max_z REAL,bounds_valid INTEGER NOT NULL DEFAULT 0);
                 CREATE TABLE \"references\"(id INTEGER PRIMARY KEY,cell_id INTEGER NOT NULL,base_form_id INTEGER NOT NULL,is_exterior INTEGER NOT NULL DEFAULT 0,pos_x REAL NOT NULL,pos_y REAL NOT NULL,pos_z REAL NOT NULL,rot_x REAL NOT NULL,rot_y REAL NOT NULL,rot_z REAL NOT NULL,scale REAL NOT NULL);
                 INSERT INTO statics(id,model_path,flags,bounds_valid) VALUES (10,'meshes/rock.nif',0,0);
                 INSERT INTO \"references\"(id,cell_id,base_form_id,is_exterior,pos_x,pos_y,pos_z,rot_x,rot_y,rot_z,scale) VALUES (100,1,10,0,0,0,0,0,0,0,1);",
            )
            .unwrap();
        let payload = load_cell(&connection, 1, CellKey::Interior(1)).unwrap();
        assert_eq!(payload.references.len(), 1);
        assert!(!payload.references[0].bounds_valid);
        assert_eq!(payload.references[0].bounds_min, [0.0; 3]);
        assert_eq!(payload.references[0].bounds_max, [0.0; 3]);
    }

    #[test]
    fn a_water_record_yields_its_fog_from_the_dnam() {
        let default = WaterFog::default();
        // Skyrim LE writes a 228-byte DNAM and SE 232; both hold the fog at the same offsets.
        for len in [228, 232] {
            assert_eq!(
                water_fog_from_record(&water_record_with_fog(len, default)),
                Some(default),
                "{len}-byte DNAM"
            );
        }
        // A puddle: near 0, far 10, amount 0 (a clear body with a ten-unit colour mix).
        let puddle = WaterFog {
            near: 0.0,
            far: 10.0,
            amount: 0.0,
        };
        assert_eq!(
            water_fog_from_record(&water_record_with_fog(228, puddle)),
            Some(puddle)
        );
        // A DNAM that ends before the amount at +132 has no fog; so does one with a NaN or an
        // infinity, a record with no DNAM, and bytes that are not an archive at all.
        assert_eq!(
            water_fog_from_record(&water_record_with_fog(100, default)),
            None
        );
        assert_eq!(
            water_fog_from_record(&water_record_with_fog(135, default)),
            None
        );
        for bad in [f32::NAN, f32::INFINITY] {
            let fog = WaterFog {
                amount: bad,
                ..default
            };
            assert_eq!(
                water_fog_from_record(&water_record_with_fog(228, fog)),
                None
            );
        }
        assert_eq!(
            water_fog_from_record(&water_record(vec![(*b"EDID", b"NoDnam\0".to_vec())])),
            None
        );
        assert_eq!(water_fog_from_record(b"not an archive"), None);
        assert_eq!(water_fog_from_record(&[]), None);
    }

    #[test]
    fn catalog_returns_each_waters_fog_from_its_record() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        // The columns a registered pack's `waters` table has today: colours, factors and the
        // record bytes, and no fog columns.
        connection
            .execute_batch(
                "CREATE TABLE texture_sets(id INTEGER PRIMARY KEY,diffuse_path TEXT); \
                 CREATE TABLE landscape_textures(id INTEGER PRIMARY KEY,texture_set_id INTEGER); \
                 CREATE TABLE waters(id INTEGER PRIMARY KEY,editor_id TEXT,opacity INTEGER,flags INTEGER NOT NULL,shallow_color INTEGER,deep_color INTEGER,reflection_color INTEGER,fresnel REAL,reflectivity REAL,flow_normal_path TEXT,data BLOB NOT NULL);",
            )
            .unwrap();
        let shallow = u32::from_le_bytes([38, 39, 24, 0]);
        let deep = u32::from_le_bytes([5, 14, 18, 0]);
        let reflection = u32::from_le_bytes([119, 140, 157, 0]);
        let insert = |id: u32, record: Vec<u8>| {
            connection
                .execute(
                    "INSERT INTO waters(id,opacity,flags,shallow_color,deep_color,reflection_color,fresnel,reflectivity,flow_normal_path,data) VALUES (?1,50,0,?2,?3,?4,0.10,0.8,NULL,?5)",
                    params![id, shallow, deep, reflection, record],
                )
                .unwrap();
        };
        let creek = WaterFog {
            near: 10.0,
            far: 90.0,
            amount: 0.71,
        };
        let puddle = WaterFog {
            near: 0.0,
            far: 10.0,
            amount: 0.0,
        };
        insert(87079, water_record_with_fog(228, creek));
        insert(1013293, water_record_with_fog(228, puddle));
        // Records the fog cannot be read from keep their colours and read as no fog.
        insert(7, water_record_with_fog(100, creek));
        insert(8, b"garbage".to_vec());
        drop(connection);

        let catalog = AssetCatalog::open(&path).unwrap();
        let fog = |id| catalog.water_colors(id).map(|colors| colors.fog);
        assert_eq!(fog(87079), Some(Some(creek)));
        // A puddle's fog amount is zero: the body stays clear while the colour mix still uses its
        // ten-unit far distance.
        assert_eq!(fog(1013293), Some(Some(puddle)));
        assert_eq!(fog(7), Some(None));
        assert_eq!(fog(8), Some(None));
        assert_eq!(
            catalog.water_colors(7).map(|colors| colors.shallow),
            Some([38, 39, 24])
        );
    }

    #[test]
    fn flow_maps_are_found_by_their_file_names() {
        // RF-WATER-036: flow.<cellX>.<cellY>.ktx2, negative coordinates included.
        assert_eq!(flow_map_cell("flow.-1.-14.ktx2"), Some((-1, -14)));
        assert_eq!(flow_map_cell("Flow.27.1.KTX2"), Some((27, 1)));
        assert_eq!(flow_map_cell("flow.27.ktx2"), None);
        assert_eq!(flow_map_cell("riverflow.ktx2"), None);
        assert_eq!(flow_map_cell("flow.a.b.ktx2"), None);
        let directory = tempfile::tempdir().unwrap();
        let folder = directory.path().join("textures/water/skyrim.esm");
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["flow.-1.-14.ktx2", "flow.27.1.ktx2", "notes.txt"] {
            std::fs::write(folder.join(name), b"x").unwrap();
        }
        let cells = read_flow_map_cells(directory.path());
        assert_eq!(cells.len(), 2);
        assert!(cells.contains(&(-1, -14)) && cells.contains(&(27, 1)));
        // A pack with no such folder has none, and the catalog then names no flow map.
        assert!(read_flow_map_cells(&directory.path().join("missing")).is_empty());
    }

    const DEFAULT_WATER_NOISE: NoiseFixture = NoiseFixture {
        // DefaultWater (0x18) as the retail Skyrim.esm and Update.esm write it.
        uv_scale: [1920.0, 6703.0, 488.0],
        amplitude: [0.6957, 0.6304, 0.4746],
        depth_properties: [0.3, 0.95, 0.1, 0.9],
        reflection_magnitude: 0.42,
        wind_direction: [270.0, 210.0, 225.0],
        wind_speed: [0.019, 0.013, 0.096],
        noise_falloff: 4007.0,
        // DefaultWater: sun specular 1021 x 4.65, sparkle 3521 x 2.89 (RF-WATER-010).
        sun: [1021.0, 4.65, 3521.0, 2.89],
        // DefaultWater (Update.esm): DNAM +0x98 = 40 (RF-WATER-056).
        refraction_magnitude: 40.0,
        fnam: 0,
        textures: [
            "Data\\Textures\\Water\\DefaultWater.dds",
            "Data\\Textures\\Water\\DefaultWater.dds",
            "Data\\Textures\\Water\\DefaultWater.dds",
        ],
    };

    #[test]
    fn a_water_record_yields_its_noise_layers() {
        let record = parse_water_record(&water_record_with_noise(228, &DEFAULT_WATER_NOISE))
            .expect("a record");
        let noise = water_noise_from_record(&record).expect("noise layers");
        assert_eq!(noise.uv_scale, [1920.0, 6703.0, 488.0]);
        assert_eq!(noise.amplitude, [0.6957, 0.6304, 0.4746]);
        assert_eq!(noise.depth_properties, [0.3, 0.95, 0.1, 0.9]);
        assert_eq!(noise.wind_direction, [270.0, 210.0, 225.0]);
        assert_eq!(noise.wind_speed, [0.019, 0.013, 0.096]);
        assert_eq!(noise.noise_falloff, 4007.0);
        assert_eq!(noise.sun, [1021.0, 4.65, 3521.0, 2.89]);
        assert_eq!(noise.refraction_magnitude, 40.0);
        // The record's own Windows path becomes the converted texture.
        let expected = Some("textures/water/defaultwater.ktx2".to_owned());
        assert_eq!(
            noise.textures,
            [expected.clone(), expected.clone(), expected]
        );
        assert_eq!(
            dnam_float(&record.dnam, WATER_DNAM_REFLECTION_MAGNITUDE),
            Some(0.42)
        );
        // A layer with no path has no texture; a `DNAM` that stops before the depth properties,
        // a zero scale and a non-finite amplitude give no noise at all.
        let mut no_path = DEFAULT_WATER_NOISE;
        no_path.textures = ["", "Data\\Textures\\Water\\DefaultWater.dds", ""];
        let record = parse_water_record(&water_record_with_noise(228, &no_path)).unwrap();
        let noise = water_noise_from_record(&record).unwrap();
        assert_eq!(noise.textures[0], None);
        assert!(noise.textures[1].is_some());
        let short =
            parse_water_record(&water_record_with_noise(200, &DEFAULT_WATER_NOISE)).unwrap();
        assert_eq!(water_noise_from_record(&short), None);
        let mut zero_scale = DEFAULT_WATER_NOISE;
        zero_scale.uv_scale[1] = 0.0;
        let record = parse_water_record(&water_record_with_noise(228, &zero_scale)).unwrap();
        assert_eq!(water_noise_from_record(&record), None);
        let mut broken = DEFAULT_WATER_NOISE;
        broken.amplitude[2] = f32::NAN;
        let record = parse_water_record(&water_record_with_noise(228, &broken)).unwrap();
        assert_eq!(water_noise_from_record(&record), None);
    }

    #[test]
    fn the_fnam_flags_come_from_the_record_bytes() {
        // RF-WATER-013: RiverWaterFlow and DefaultWaterFlow 0x08, the Blend records 0x18,
        // DLC2ApocryphaWater 0x01, every other WATR 0.
        let colors = |fnam: u8| {
            let mut fixture = DEFAULT_WATER_NOISE;
            fixture.fnam = fnam;
            let record = parse_water_record(&water_record_with_noise(228, &fixture)).unwrap();
            assert_eq!(record.flags, Some(fnam));
            WaterColors {
                shallow: [0; 3],
                deep: [0; 3],
                reflection: [0; 3],
                fresnel: 0.1,
                reflectivity: 0.8,
                opacity: 50,
                fog: None,
                reflection_magnitude: None,
                fnam: record.flags,
                underwater_fog: None,
            }
        };
        assert!(colors(0x08).uses_flow_map() && !colors(0x08).blends_normals());
        assert!(colors(0x18).uses_flow_map() && colors(0x18).blends_normals());
        assert!(!colors(0x01).uses_flow_map() && !colors(0x01).blends_normals());
        assert!(!colors(0x00).uses_flow_map());
        // A record with no FNAM has no flags, and an unreadable record neither.
        let none = parse_water_record(&water_record(vec![(*b"DNAM", vec![0u8; 228])])).unwrap();
        assert_eq!(none.flags, None);
    }

    #[test]
    fn the_catalog_serves_each_waters_noise_and_reflection_magnitude() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE texture_sets(id INTEGER PRIMARY KEY,diffuse_path TEXT); \
                 CREATE TABLE landscape_textures(id INTEGER PRIMARY KEY,texture_set_id INTEGER); \
                 CREATE TABLE waters(id INTEGER PRIMARY KEY,opacity INTEGER,shallow_color INTEGER,deep_color INTEGER,reflection_color INTEGER,fresnel REAL,reflectivity REAL,flow_normal_path TEXT,data BLOB NOT NULL);",
            )
            .unwrap();
        let insert = |id: u32, record: Vec<u8>| {
            connection
                .execute(
                    "INSERT INTO waters VALUES (?1,50,1,2,3,0.1,0.8,NULL,?2)",
                    params![id, record],
                )
                .unwrap();
        };
        insert(24, water_record_with_noise(232, &DEFAULT_WATER_NOISE));
        insert(7, water_record_with_fog(100, WaterFog::default()));
        drop(connection);
        let catalog = AssetCatalog::open(&path).unwrap();
        let noise = catalog.water_noise(24).expect("DefaultWater's noise");
        assert_eq!(noise.uv_scale, [1920.0, 6703.0, 488.0]);
        assert_eq!(
            catalog
                .water_colors(24)
                .and_then(|colors| colors.reflection_magnitude),
            Some(0.42)
        );
        // A record that stops short of the noise fields still has its colours, no noise and no
        // magnitude; the caller then keeps the surface flat and uses DefaultWater's magnitude.
        assert!(catalog.water_noise(7).is_none());
        assert_eq!(
            catalog
                .water_colors(7)
                .and_then(|colors| colors.reflection_magnitude),
            None
        );
        assert!(catalog.water_colors(7).is_some());
    }

    #[test]
    fn a_waters_table_without_opacity_or_record_bytes_still_yields_colours() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE texture_sets(id INTEGER PRIMARY KEY,diffuse_path TEXT); \
                 CREATE TABLE landscape_textures(id INTEGER PRIMARY KEY,texture_set_id INTEGER); \
                 CREATE TABLE waters(id INTEGER PRIMARY KEY,shallow_color INTEGER,deep_color INTEGER,reflection_color INTEGER,fresnel REAL,reflectivity REAL,flow_normal_path TEXT); \
                 INSERT INTO waters VALUES (24,1,2,3,0.1,0.8,NULL);",
            )
            .unwrap();
        drop(connection);
        let colors = AssetCatalog::open(&path).unwrap().water_colors(24).unwrap();
        assert_eq!(colors.opacity, 50);
        assert_eq!(colors.fog, None);
    }

    #[test]
    fn texture_paths_that_could_leave_the_textures_folder_are_refused() {
        for path in [
            "textures/../../secret.dds",
            "..\\..\\secret.dds",
            "textures/land/../../../secret.dds",
            "/etc/secret.dds",
            "C:/Windows/secret.dds",
            "C:secret.dds",
            "textures//grass.dds",
            "textures/./grass.dds",
            "embedded://grass.dds",
            "textures/grass.dds:stream",
            "",
            "textures/",
        ] {
            assert_eq!(converted_texture_path(path.to_owned()), None, "{path}");
        }
        assert_eq!(
            converted_texture_path("Textures\\Land\\Grass01.dds".to_owned()).as_deref(),
            Some("textures/land/grass01.ktx2")
        );
        assert_eq!(
            converted_texture_path("land/grass..old.dds".to_owned()).as_deref(),
            Some("textures/land/grass..old.ktx2")
        );
    }

    #[test]
    fn catalog_finds_landscape_normal_maps_and_tolerates_their_absence() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE texture_sets(id INTEGER PRIMARY KEY,diffuse_path TEXT,normal_path TEXT); CREATE TABLE landscape_textures(id INTEGER PRIMARY KEY,texture_set_id INTEGER); CREATE TABLE waters(id INTEGER PRIMARY KEY,flow_normal_path TEXT); INSERT INTO texture_sets VALUES(2,'textures/land/snow.dds','textures/land/snow_n.dds'); INSERT INTO texture_sets VALUES(3,'textures/land/dirt.dds',''); INSERT INTO landscape_textures VALUES(1,2); INSERT INTO landscape_textures VALUES(4,3);",
            )
            .unwrap();
        drop(connection);
        let catalog = AssetCatalog::open(&path).unwrap();
        assert_eq!(
            catalog.landscape_normal(1),
            Some("textures/land/snow_n.ktx2")
        );
        assert_eq!(
            catalog.landscape_normal(4),
            None,
            "an empty normal path is no normal map"
        );

        // A database whose texture sets have no normal_path column at all still opens; the
        // terrain then draws with its geometric normal.
        let older = directory.path().join("older.db");
        let connection = Connection::open(&older).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE texture_sets(id INTEGER PRIMARY KEY,diffuse_path TEXT); CREATE TABLE landscape_textures(id INTEGER PRIMARY KEY,texture_set_id INTEGER); CREATE TABLE waters(id INTEGER PRIMARY KEY,flow_normal_path TEXT); INSERT INTO texture_sets VALUES(2,'textures/land/grass.dds'); INSERT INTO landscape_textures VALUES(1,2);",
            )
            .unwrap();
        drop(connection);
        let catalog = AssetCatalog::open(&older).unwrap();
        assert_eq!(
            catalog.landscape_diffuse(1),
            Some("textures/land/grass.ktx2")
        );
        assert_eq!(catalog.landscape_normal(1), None);
    }

    #[test]
    fn rejects_previous_database_schema() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("old.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE schema_info(version INTEGER); INSERT INTO schema_info VALUES(2);",
            )
            .unwrap();
        drop(connection);
        assert!(validate(&path).is_err());
    }

    /// Schema-4 and schema-5 databases validate and load; a schema newer than the current one does not.
    #[test]
    fn accepts_schema_four_and_five_databases_with_legacy_query_columns() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        fixture(&connection);
        drop(connection);
        for version in [4, 5] {
            let connection = Connection::open(&path).unwrap();
            connection
                .execute("UPDATE schema_info SET version=?1", [version])
                .unwrap();
            drop(connection);
            validate(&path).unwrap();
            let connection = Connection::open(&path).unwrap();
            let payload = load_cell(
                &connection,
                1,
                CellKey::Exterior {
                    worldspace_id: 60,
                    grid_x: 2,
                    grid_y: -3,
                },
            )
            .unwrap();
            assert_eq!(payload.references.len(), 2);
        }
        let connection = Connection::open(&path).unwrap();
        connection
            .execute(
                "UPDATE schema_info SET version=?1",
                [shared::WORLD_DATABASE_SCHEMA_VERSION + 1],
            )
            .unwrap();
        drop(connection);
        assert!(validate(&path).is_err());
    }

    #[test]
    fn prefers_exterior_cell_with_land_over_persistent_cell_at_same_grid() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        connection
            .execute_batch("INSERT INTO cells VALUES(9,60,2,-3); INSERT INTO land VALUES(10);")
            .unwrap();

        let payload = load_cell(
            &connection,
            1,
            CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 2,
                grid_y: -3,
            },
        )
        .unwrap();

        assert_eq!(payload.cell_id, 10);
        assert_eq!(payload.references.len(), 2);
    }

    #[test]
    fn rejects_truncated_database() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("truncated.db");
        std::fs::write(&path, b"SQLite format 3\0truncated").unwrap();
        assert!(WorldDatabase::open(&path).is_err());
    }

    #[test]
    fn an_unusable_database_answers_every_request_with_an_error() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("missing.db");
        let (request_tx, request_rx) = bounded(4);
        let (response_tx, response_rx) = unbounded();
        let (lod_response_tx, _lod_response_rx) = unbounded();
        let key = CellKey::Interior(99);
        for generation in 0..2 {
            request_tx
                .send(DatabaseRequest::Load {
                    generation,
                    key,
                    queued_at: Instant::now(),
                })
                .unwrap();
        }
        request_tx.send(DatabaseRequest::Shutdown).unwrap();

        worker(
            (path, WorldDatabaseFeatures::default()),
            request_rx,
            response_tx,
            lod_response_tx,
            unbounded().0,
            unbounded().0,
            Arc::default(),
        );

        let responses: Vec<DatabaseResponse> = response_rx.try_iter().collect();
        assert_eq!(responses.len(), 2, "every request is answered");
        for response in responses {
            assert!(!response.no_cell_record);
            let error = response
                .result
                .expect_err("the cell fails instead of loading");
            assert!(error.contains("is unusable"), "{error}");
        }
    }

    /// #1208: only a grid square without a `CELL` row is proven to hold no land. A load that fails
    /// for a cell the database does hold proves nothing.
    #[test]
    fn only_a_missing_cell_record_proves_a_failed_exterior_cell_has_no_land() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        fixture(&connection);
        // The reference at (2, -3) cannot be read, so the load of that cell fails.
        connection
            .execute(
                "UPDATE \"references\" SET base_form_id='broken' WHERE id=30",
                [],
            )
            .unwrap();
        drop(connection);
        let (request_tx, request_rx) = bounded(4);
        let (response_tx, response_rx) = unbounded();
        for grid_x in [2, 9] {
            request_tx
                .send(DatabaseRequest::Load {
                    generation: 1,
                    key: CellKey::Exterior {
                        worldspace_id: 60,
                        grid_x,
                        grid_y: -3,
                    },
                    queued_at: Instant::now(),
                })
                .unwrap();
        }
        request_tx.send(DatabaseRequest::Shutdown).unwrap();

        worker(
            (path, WorldDatabaseFeatures::default()),
            request_rx,
            response_tx,
            unbounded().0,
            unbounded().0,
            unbounded().0,
            Arc::default(),
        );

        let responses: Vec<DatabaseResponse> = response_rx.try_iter().collect();
        assert_eq!(responses.len(), 2);
        assert!(responses[0].result.is_err());
        assert!(!responses[0].no_cell_record);
        let error = responses[1].result.as_ref().unwrap_err();
        assert!(error.contains("no CELL record"), "{error}");
        assert!(responses[1].no_cell_record);
    }

    #[test]
    fn lod_worker_preserves_generation_on_its_distinct_response_channel() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        lod_fixture(&connection);
        drop(connection);

        let (request_tx, request_rx) = bounded(2);
        let (cell_response_tx, cell_response_rx) = unbounded();
        let (lod_response_tx, lod_response_rx) = unbounded();
        request_tx
            .send(DatabaseRequest::LoadLodChunks {
                generation: 7,
                query: lod_query([-46000.0, 54000.0], [-45000.0, 55000.0]),
                queued_at: Instant::now(),
            })
            .unwrap();
        request_tx.send(DatabaseRequest::Shutdown).unwrap();

        worker(
            (path, WorldDatabaseFeatures::default()),
            request_rx,
            cell_response_tx,
            lod_response_tx,
            unbounded().0,
            unbounded().0,
            Arc::default(),
        );

        let response = lod_response_rx.try_recv().unwrap();
        assert_eq!(response.generation, 7);
        assert_eq!(response.chunk_count, Some(1));
        assert_eq!(response.result.unwrap().len(), 1);
        assert!(cell_response_rx.try_recv().is_err());
    }

    #[test]
    fn the_worker_answers_object_chunk_requests_on_their_own_channel() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        lod_fixture(&connection);
        object_chunk_fixture(&connection, OBJECT_PATH, b"glb");
        drop(connection);

        let (request_tx, request_rx) = bounded(3);
        let (cell_response_tx, cell_response_rx) = unbounded();
        let (lod_response_tx, lod_response_rx) = unbounded();
        let (object_tx, object_rx) = unbounded();
        for worldspace_id in [60, 61] {
            request_tx
                .send(DatabaseRequest::LoadLodObjectChunks {
                    generation: 9,
                    worldspace_id,
                    queued_at: Instant::now(),
                })
                .unwrap();
        }
        request_tx.send(DatabaseRequest::Shutdown).unwrap();

        worker(
            (path, WorldDatabaseFeatures::default()),
            request_rx,
            cell_response_tx,
            lod_response_tx,
            object_tx,
            unbounded().0,
            Arc::default(),
        );

        let with_chunks = object_rx.try_recv().unwrap();
        assert_eq!((with_chunks.generation, with_chunks.worldspace_id), (9, 60));
        assert_eq!(with_chunks.result.unwrap().len(), 1);
        let empty = object_rx.try_recv().unwrap();
        assert_eq!(empty.worldspace_id, 61);
        assert!(empty.result.unwrap().is_empty());
        // Terrain intake never sees an object response.
        assert!(lod_response_rx.try_recv().is_err());
        assert!(cell_response_rx.try_recv().is_err());
    }

    #[test]
    fn the_worker_answers_tree_chunk_requests_on_their_own_channel_and_verifies_payloads() {
        use sha2::{Digest, Sha256};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        lod_fixture(&connection);
        let key = ChunkKey::new(60, LodTier::Tier4, ChunkAnchor::new(0, 0));
        let payload_path = shared::lod::tree_chunk_payload_path(key);
        let payload_bytes = b"MCTREE1";
        let payload_hash = format!("{:x}", Sha256::digest(payload_bytes));
        let full_payload = directory.path().join(&payload_path);
        std::fs::create_dir_all(full_payload.parent().unwrap()).unwrap();
        std::fs::write(&full_payload, payload_bytes).unwrap();
        let atlas_path = shared::lod::tree_atlas_path(60);
        let atlas_bytes = b"ktx2";
        let atlas_hash = format!("{:x}", Sha256::digest(atlas_bytes));
        std::fs::write(directory.path().join(&atlas_path), atlas_bytes).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE lod_tree_chunks (
                    worldspace_id INTEGER NOT NULL,
                    tier INTEGER NOT NULL,
                    anchor_x INTEGER NOT NULL,
                    anchor_y INTEGER NOT NULL,
                    payload_path TEXT NOT NULL,
                    content_hash TEXT NOT NULL,
                    bounds_min_x REAL NOT NULL,
                    bounds_min_y REAL NOT NULL,
                    bounds_min_z REAL NOT NULL,
                    bounds_max_x REAL NOT NULL,
                    bounds_max_y REAL NOT NULL,
                    bounds_max_z REAL NOT NULL,
                    source_cells TEXT NOT NULL,
                    PRIMARY KEY (worldspace_id, tier, anchor_x, anchor_y)
                );
                CREATE TABLE lod_tree_atlases (
                    worldspace_id INTEGER PRIMARY KEY,
                    payload_path TEXT NOT NULL,
                    content_hash TEXT NOT NULL
                );",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO lod_tree_chunks VALUES (60, 4, 0, 0, ?1, ?2, 0, 0, 0, 10, 10, 10, '-12,20')",
                rusqlite::params![payload_path, payload_hash],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO lod_tree_atlases VALUES (60, ?1, ?2)",
                rusqlite::params![atlas_path, atlas_hash],
            )
            .unwrap();
        drop(connection);

        let (request_tx, request_rx) = bounded(3);
        let (cell_response_tx, cell_response_rx) = unbounded();
        let (lod_response_tx, lod_response_rx) = unbounded();
        let (object_tx, object_rx) = unbounded();
        let (tree_tx, tree_rx) = unbounded();
        for worldspace_id in [60, 61] {
            request_tx
                .send(DatabaseRequest::LoadLodTreeChunks {
                    generation: 5,
                    worldspace_id,
                    queued_at: Instant::now(),
                })
                .unwrap();
        }
        request_tx.send(DatabaseRequest::Shutdown).unwrap();

        worker(
            (path, WorldDatabaseFeatures::default()),
            request_rx,
            cell_response_tx,
            lod_response_tx,
            object_tx,
            tree_tx,
            Arc::default(),
        );

        let with_chunks = tree_rx.try_recv().unwrap();
        assert_eq!((with_chunks.generation, with_chunks.worldspace_id), (5, 60));
        let chunks = with_chunks.result.unwrap();
        assert_eq!(chunks.len(), 1);
        let atlas = with_chunks.atlas.unwrap().unwrap();
        verify_lod_tree_atlas(directory.path(), &atlas).unwrap();
        verify_lod_tree_payloads(directory.path(), &chunks).unwrap();

        let empty = tree_rx.try_recv().unwrap();
        assert_eq!(empty.worldspace_id, 61);
        assert!(empty.result.unwrap().is_empty());
        assert!(empty.atlas.unwrap().is_none());
        assert!(object_rx.try_recv().is_err());
        assert!(lod_response_rx.try_recv().is_err());
        assert!(cell_response_rx.try_recv().is_err());

        std::fs::write(&full_payload, b"tampered").unwrap();
        assert!(verify_lod_tree_payloads(directory.path(), &chunks).is_err());
    }

    #[test]
    fn load_lod_tree_chunks_rejects_non_tier4_rows_with_canonical_tier_path() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        lod_fixture(&connection);
        connection
            .execute_batch(
                "CREATE TABLE lod_tree_chunks (
                     worldspace_id INTEGER NOT NULL,
                     tier INTEGER NOT NULL,
                     anchor_x INTEGER NOT NULL,
                     anchor_y INTEGER NOT NULL,
                     payload_path TEXT NOT NULL,
                     content_hash TEXT NOT NULL,
                     bounds_min_x REAL NOT NULL,
                     bounds_min_y REAL NOT NULL,
                     bounds_min_z REAL NOT NULL,
                     bounds_max_x REAL NOT NULL,
                     bounds_max_y REAL NOT NULL,
                     bounds_max_z REAL NOT NULL,
                     source_cells TEXT NOT NULL,
                     PRIMARY KEY (worldspace_id, tier, anchor_x, anchor_y)
                 );",
            )
            .unwrap();
        let tier8_path = shared::lod::tree_chunk_payload_path(ChunkKey::new(
            60,
            LodTier::Tier8,
            ChunkAnchor::new(0, 0),
        ));
        connection
            .execute(
                "INSERT INTO lod_tree_chunks VALUES (60, 8, 0, 0, ?1, '0000000000000000000000000000000000000000000000000000000000000000', 0, 0, 0, 10, 10, 10, '-12,20')",
                rusqlite::params![tier8_path],
            )
            .unwrap();
        assert!(load_lod_tree_chunks(&connection, 60).is_err());
    }

    #[test]
    fn drop_drains_a_full_request_queue_and_joins_worker() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        fixture(&connection);
        drop(connection);

        let database = WorldDatabase::open(&path).unwrap();
        let stopped = database.worker_stopped.clone();
        for generation in 0..256 {
            database
                .request(DatabaseRequest::Load {
                    generation,
                    key: CellKey::Exterior {
                        worldspace_id: 60,
                        grid_x: 2,
                        grid_y: -3,
                    },
                    queued_at: Instant::now(),
                })
                .unwrap();
        }
        drop(database);
        assert!(stopped.load(Ordering::Acquire));
    }

    #[test]
    fn loads_interior_cell_without_spatial_lookup() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        let payload = load_cell(&connection, 4, CellKey::Interior(99)).unwrap();
        assert_eq!(payload.cell_id, 99);
        assert_eq!(payload.references.len(), 1);
        assert_eq!(payload.references[0].form_id, 31);
    }

    /// A `lights` table and an `XRDS` override, with the columns the runtime reads (the converter's
    /// table carries more, all of them unread). Reference 30 is lit - its base 20 has a `lights` row
    /// and it carries an override - and reference 40 is not, because its base 22 has no row.
    fn light_fixture(connection: &Connection) {
        connection
            .execute_batch(
                r#"CREATE TABLE lights(id INTEGER PRIMARY KEY,
                    radius REAL NOT NULL,color_r INTEGER NOT NULL,color_g INTEGER NOT NULL,
                    color_b INTEGER NOT NULL,flags INTEGER NOT NULL);
                INSERT INTO lights VALUES(20,256.0,255,150,80,8);
                INSERT INTO statics(id,model_path,bounds_min_x,bounds_min_y,bounds_min_z,bounds_max_x,bounds_max_y,bounds_max_z,bounds_valid) VALUES(22,'clutter/barrel.nif',-2,-3,-4,2,3,4,1);
                INSERT INTO "references" VALUES(40,10,22,8250,-12150,55,0,0,0,1);
                INSERT INTO exterior_spatial VALUES(40,8250,8250,-12150,-12150,55,55,10,60);
                ALTER TABLE "references" ADD COLUMN radius_override REAL;
                UPDATE "references" SET radius_override=850.8 WHERE id=30;"#,
            )
            .unwrap();
    }

    #[test]
    fn returns_the_light_row_of_a_lit_reference_and_its_radius_override() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        light_fixture(&connection);
        assert!(has_lights(&connection).unwrap());
        assert!(has_radius_override(&connection).unwrap());

        let payload = load_cell(
            &connection,
            1,
            CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 2,
                grid_y: -3,
            },
        )
        .unwrap();

        let lit = payload
            .references
            .iter()
            .find(|reference| reference.form_id == 30)
            .expect("reference 30 is in the cell");
        assert_eq!(
            lit.light,
            Some(LightRow {
                radius: 256.0,
                color: [255, 150, 80],
                flags: 8,
                fade: None,
                fade_status: None,
                falloff: None,
                reference_data: None,
                radius_status: None,
                flicker_period: None,
                flicker_intensity_amplitude: None,
                flicker_movement_amplitude: None,
                reference_never_fades: false,
            })
        );
        assert_eq!(
            lit.light_radius_override,
            Some(850.8),
            "the reference's own XRDS radius comes back with it"
        );

        let unlit = payload
            .references
            .iter()
            .find(|reference| reference.form_id == 40)
            .expect("reference 40 is in the cell");
        assert_eq!(
            unlit.light, None,
            "a reference whose base has no lights row is not a light"
        );
        assert_eq!(unlit.light_radius_override, None);
        assert_eq!(
            unlit.model_path.as_deref(),
            Some("clutter/barrel.nif"),
            "and it still joins its base object"
        );
    }

    /// A reference's light and its override are separate columns of separate tables, so a database
    /// converted between the two still loads.
    #[test]
    fn loads_lights_from_a_database_without_the_radius_override_column() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        connection
            .execute_batch(
                r#"CREATE TABLE lights(id INTEGER PRIMARY KEY,
                    radius REAL NOT NULL,color_r INTEGER NOT NULL,color_g INTEGER NOT NULL,
                    color_b INTEGER NOT NULL,flags INTEGER NOT NULL);
                INSERT INTO lights VALUES(20,512.0,255,200,120,0);"#,
            )
            .unwrap();
        assert!(!has_radius_override(&connection).unwrap());

        let payload = load_cell(
            &connection,
            1,
            CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 2,
                grid_y: -3,
            },
        )
        .unwrap();

        let lit = payload
            .references
            .iter()
            .find(|reference| reference.form_id == 30)
            .expect("reference 30 is in the cell");
        assert_eq!(
            lit.light.as_ref().map(|light| light.radius),
            Some(512.0),
            "the light still loads without the override column"
        );
        assert_eq!(lit.light_radius_override, None);
    }

    /// Reference 30 names a region the converter resolved; reference 40 names one it could not.
    fn emittance_fixture(connection: &Connection) {
        connection
            .execute_batch(
                r#"INSERT INTO statics(id,model_path,bounds_min_x,bounds_min_y,bounds_min_z,bounds_max_x,bounds_max_y,bounds_max_z,bounds_valid) VALUES(22,'clutter/barrel.nif',-2,-3,-4,2,3,4,1);
                INSERT INTO "references" VALUES(40,10,22,8250,-12150,55,0,0,0,1);
                INSERT INTO exterior_spatial VALUES(40,8250,8250,-12150,-12150,55,55,10,60);
                ALTER TABLE "references" ADD COLUMN emittance_id INTEGER;
                UPDATE "references" SET emittance_id=535419 WHERE id=30;
                UPDATE "references" SET emittance_id=535420 WHERE id=40;
                CREATE TABLE emittance(id INTEGER PRIMARY KEY,source_type TEXT NOT NULL,weather_id INTEGER,
                    sunrise_r INTEGER NOT NULL,sunrise_g INTEGER NOT NULL,sunrise_b INTEGER NOT NULL,
                    day_r INTEGER NOT NULL,day_g INTEGER NOT NULL,day_b INTEGER NOT NULL,
                    sunset_r INTEGER NOT NULL,sunset_g INTEGER NOT NULL,sunset_b INTEGER NOT NULL,
                    night_r INTEGER NOT NULL,night_g INTEGER NOT NULL,night_b INTEGER NOT NULL);
                INSERT INTO emittance VALUES(535419,'REGN',535418,124,70,16,12,34,56,243,118,54,242,176,55);"#,
            )
            .unwrap();
    }

    #[test]
    fn returns_the_day_colour_of_a_reference_emittance_source() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        emittance_fixture(&connection);
        assert!(has_emittance(&connection).unwrap());

        let payload = load_cell(
            &connection,
            1,
            CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 2,
                grid_y: -3,
            },
        )
        .unwrap();
        let emittance = |form_id: u32| {
            payload
                .references
                .iter()
                .find(|reference| reference.form_id == form_id)
                .expect("the reference is in the cell")
                .emittance
        };
        assert_eq!(emittance(30), Some([12, 34, 56]), "the day column only");
        assert_eq!(
            payload
                .references
                .iter()
                .find(|reference| reference.form_id == 30)
                .and_then(|reference| reference.emittance_day_parts),
            Some([[124, 70, 16], [12, 34, 56], [243, 118, 54], [242, 176, 55]])
        );
        assert_eq!(
            emittance(40),
            None,
            "a source without an emittance row lends nothing"
        );
    }

    /// The column alone, without the table it names, does not make the query join it.
    #[test]
    fn needs_both_the_emittance_column_and_table() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        connection
            .execute_batch(r#"ALTER TABLE "references" ADD COLUMN emittance_id INTEGER;"#)
            .unwrap();
        assert!(!has_emittance(&connection).unwrap());
        let payload = load_cell(&connection, 1, CellKey::Interior(99)).unwrap();
        assert_eq!(payload.references[0].emittance, None);
    }

    #[test]
    fn loads_a_database_whose_references_are_all_unlit() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);

        assert!(!has_lights(&connection).unwrap());
        assert!(!has_radius_override(&connection).unwrap());
        let payload = load_cell(
            &connection,
            1,
            CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 2,
                grid_y: -3,
            },
        )
        .unwrap();
        assert_eq!(payload.references.len(), 2);
        assert!(payload.references.iter().all(
            |reference| reference.light.is_none() && reference.light_radius_override.is_none()
        ));
        assert!(!has_emittance(&connection).unwrap());
        assert!(
            payload
                .references
                .iter()
                .all(|reference| reference.emittance.is_none()),
            "a database without the emittance table lends no emittance"
        );
        assert_eq!(
            payload.references[0].model_path.as_deref(),
            Some("architecture/wall.nif"),
            "the plain query still joins the base object"
        );
    }

    /// A `door_links` table and its rows: reference 30 (exterior cell 10) leads into interior cell
    /// 500, reference 31 leads out to worldspace 60 and reference 32 is a link whose destination
    /// the converter could not resolve.
    fn add_door_links(connection: &Connection) {
        connection
            .execute_batch(
                r#"CREATE TABLE door_links(ref_id INTEGER PRIMARY KEY,destination_ref_id INTEGER NOT NULL,
                    pos_x REAL NOT NULL,pos_y REAL NOT NULL,pos_z REAL NOT NULL,
                    rot_x REAL NOT NULL,rot_y REAL NOT NULL,rot_z REAL NOT NULL,
                    destination_cell_id INTEGER,destination_worldspace_id INTEGER);
                INSERT INTO "references" VALUES(32,10,20,8260,-12100,50,0,0,0,1);
                INSERT INTO exterior_spatial VALUES(32,8260,8260,-12100,-12100,50,50,10,60);
                INSERT INTO door_links VALUES(30,700,10.5,-20.25,30,0,0,1.5,500,NULL);
                INSERT INTO door_links VALUES(31,701,8200,-12200,50,0,0,3.0,10,60);
                INSERT INTO door_links VALUES(32,702,1,2,3,0,0,0,NULL,NULL);"#,
            )
            .unwrap();
    }

    fn exterior_payload(connection: &Connection) -> CellPayload {
        load_cell(
            connection,
            1,
            CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 2,
                grid_y: -3,
            },
        )
        .unwrap()
    }

    #[test]
    fn door_links_and_emittance_load_independently_and_together() {
        for doors in [false, true] {
            for emittance in [false, true] {
                let connection = Connection::open_in_memory().unwrap();
                fixture(&connection);
                if doors {
                    add_door_links(&connection);
                }
                if emittance {
                    emittance_fixture(&connection);
                }
                let payload = exterior_payload(&connection);
                let reference = payload
                    .references
                    .iter()
                    .find(|reference| reference.form_id == 30)
                    .unwrap();
                assert_eq!(
                    reference.door,
                    doors.then_some(DoorLinkRow {
                        destination_ref_id: 700,
                        destination_cell_id: Some(500),
                        destination_worldspace_id: None,
                        arrival_position: [10.5, -20.25, 30.0],
                        arrival_rotation: [0.0, 0.0, 1.5],
                        // The fixture has neither reference header flags nor a records table.
                        reference_flags: None,
                        base_flags: None,
                        destination_name: None,
                    }),
                    "doors={doors}, emittance={emittance}"
                );
                assert_eq!(
                    reference.emittance,
                    emittance.then_some([12, 34, 56]),
                    "doors={doors}, emittance={emittance}"
                );
            }
        }
    }

    #[test]
    fn a_door_links_row_rides_on_the_reference_row() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        add_door_links(&connection);

        assert!(has_door_links(&crate::test_tables(&connection)));
        let payload = exterior_payload(&connection);
        let door = |form_id: u32| {
            payload
                .references
                .iter()
                .find(|reference| reference.form_id == form_id)
                .unwrap()
                .door
                .clone()
        };
        assert_eq!(
            door(30),
            Some(DoorLinkRow {
                destination_ref_id: 700,
                destination_cell_id: Some(500),
                destination_worldspace_id: None,
                arrival_position: [10.5, -20.25, 30.0],
                arrival_rotation: [0.0, 0.0, 1.5],
                reference_flags: None,
                base_flags: None,
                destination_name: None,
            })
        );
        assert_eq!(door(31).unwrap().destination_worldspace_id, Some(60));
        assert_eq!(door(32).unwrap().destination_cell_id, None);
        assert_eq!(payload.references.len(), 3);
    }

    #[test]
    fn a_door_link_names_its_destination() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        add_door_links(&connection);
        connection
            .execute_batch(
                "ALTER TABLE door_links ADD COLUMN destination_name TEXT;
                 UPDATE door_links SET destination_name='Riverwood Trader' WHERE ref_id=30;
                 UPDATE door_links SET destination_name='Tamriel' WHERE ref_id=31;
                 CREATE TABLE worldspaces(id INTEGER PRIMARY KEY,full_name TEXT);
                 INSERT INTO worldspaces VALUES(60,'Skyrim');",
            )
            .unwrap();
        let payload = exterior_payload(&connection);
        assert_eq!(
            door_of(&payload, 30).destination_name.as_deref(),
            Some("Riverwood Trader")
        );
        assert_eq!(
            door_of(&payload, 31).destination_name.as_deref(),
            Some("Skyrim")
        );
        assert_eq!(door_of(&payload, 32).destination_name, None);
    }

    #[test]
    fn a_door_link_takes_the_worldspace_name_without_a_link_name_column() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        add_door_links(&connection);
        connection
            .execute_batch(
                "CREATE TABLE worldspaces(id INTEGER PRIMARY KEY,full_name TEXT);
                 INSERT INTO worldspaces VALUES(60,'Skyrim');",
            )
            .unwrap();
        let payload = exterior_payload(&connection);
        assert_eq!(door_of(&payload, 30).destination_name, None);
        assert_eq!(
            door_of(&payload, 31).destination_name.as_deref(),
            Some("Skyrim")
        );
    }

    /// A `records` table with archived `DOOR` data for base 20, the base of references 30 and 31.
    fn add_door_records(connection: &Connection, fnam: Option<u8>) {
        connection
            .execute_batch(
                "CREATE TABLE records(form_id INTEGER PRIMARY KEY,record_type TEXT NOT NULL,data BLOB);",
            )
            .unwrap();
        let mut subrecords = vec![(*b"EDID", b"TestDoor\0".to_vec())];
        subrecords.extend(fnam.map(|flags| (*b"FNAM", vec![flags])));
        connection
            .execute(
                "INSERT INTO records VALUES(20,'DOOR',?1)",
                [water_record(subrecords)],
            )
            .unwrap();
    }

    fn door_of(payload: &CellPayload, form_id: u32) -> DoorLinkRow {
        payload
            .references
            .iter()
            .find(|reference| reference.form_id == form_id)
            .and_then(|reference| reference.door.clone())
            .unwrap()
    }

    #[test]
    fn a_door_row_carries_the_reference_header_flags_and_the_base_door_flags() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        add_door_links(&connection);
        enable_columns(&connection);
        add_door_records(&connection, Some(0x0E));
        connection
            .execute_batch(
                "UPDATE \"references\" SET header_flags=0x500 WHERE id=30;
                 UPDATE \"references\" SET header_flags=0x400 WHERE id=31;",
            )
            .unwrap();

        let payload = exterior_payload(&connection);
        let inaccessible = door_of(&payload, 30);
        assert_eq!(inaccessible.reference_flags, Some(0x500));
        assert_eq!(inaccessible.base_flags, Some(0x0E));
        assert!(
            crate::doors::load_door(30, Some(&inaccessible)).is_none(),
            "the 0x100 bit makes the reference no load door"
        );
        let usable = door_of(&payload, 31);
        assert_eq!(usable.reference_flags, Some(0x400));
        let door = crate::doors::load_door(31, Some(&usable)).unwrap();
        assert!(door.is_automatic() && door.is_hidden());
    }

    #[test]
    fn an_old_database_omits_the_door_flags_instead_of_inventing_them() {
        // No header_flags column, no records table: both fields unknown, the door still loads.
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        add_door_links(&connection);
        let payload = exterior_payload(&connection);
        let row = door_of(&payload, 31);
        assert_eq!((row.reference_flags, row.base_flags), (None, None));
        let door = crate::doors::load_door(31, Some(&row)).unwrap();
        assert_eq!(door.flags, None);

        // A records table without its data column reads the same way, with the reference flags known.
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        add_door_links(&connection);
        enable_columns(&connection);
        connection
            .execute_batch(
                "CREATE TABLE records(form_id INTEGER PRIMARY KEY,record_type TEXT NOT NULL);
                 INSERT INTO records VALUES(20,'DOOR');",
            )
            .unwrap();
        let row = door_of(&exterior_payload(&connection), 31);
        assert_eq!((row.reference_flags, row.base_flags), (Some(0), None));
    }

    #[test]
    fn a_base_door_record_without_fnam_or_with_a_corrupt_blob_has_no_base_flags() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        add_door_links(&connection);
        add_door_records(&connection, None);
        assert_eq!(door_of(&exterior_payload(&connection), 31).base_flags, None);
        connection
            .execute(
                "UPDATE records SET data=?1 WHERE form_id=20",
                [vec![1u8, 2, 3]],
            )
            .unwrap();
        assert_eq!(door_of(&exterior_payload(&connection), 31).base_flags, None);
        // A base that is not a DOOR is not read.
        connection
            .execute(
                "UPDATE records SET record_type='STAT', data=?1 WHERE form_id=20",
                [water_record(vec![(*b"FNAM", vec![0x02])])],
            )
            .unwrap();
        assert_eq!(door_of(&exterior_payload(&connection), 31).base_flags, None);
    }

    #[test]
    fn a_door_flags_byte_is_read_only_from_the_door_fnam() {
        let record = water_record(vec![
            (*b"EDID", b"AutoLoadDoor01\0".to_vec()),
            (*b"FNAM", vec![0x02]),
        ]);
        assert_eq!(door_flags_from_record(&record), Some(0x02));
        assert_eq!(door_flags_from_record(&[]), None);
        assert_eq!(door_flags_from_record(&water_record(vec![])), None);
        assert_eq!(
            door_flags_from_record(&water_record(vec![(*b"FNAM", vec![])])),
            None
        );
        assert_eq!(
            door_flags_from_record(&water_record(vec![(*b"FNAM", vec![0x02, 0x00])])),
            None
        );
    }

    #[test]
    fn a_door_links_row_with_null_arrival_columns_is_no_link_and_does_not_fail_the_cell() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        connection
            .execute_batch(
                r#"CREATE TABLE door_links(ref_id INTEGER PRIMARY KEY,destination_ref_id INTEGER NOT NULL,
                    pos_x REAL,pos_y REAL,pos_z REAL,rot_x REAL,rot_y REAL,rot_z REAL,
                    destination_cell_id INTEGER,destination_worldspace_id INTEGER);
                INSERT INTO door_links VALUES(30,700,NULL,NULL,NULL,NULL,NULL,NULL,500,NULL);
                INSERT INTO door_links VALUES(31,701,8200,-12200,50,0,0,NULL,10,60);"#,
            )
            .unwrap();

        let payload = exterior_payload(&connection);
        assert_eq!(payload.references.len(), 2);
        assert!(
            payload
                .references
                .iter()
                .all(|reference| reference.door.is_none())
        );
    }

    #[test]
    fn a_door_links_table_of_another_shape_is_ignored_and_does_not_fail_the_cell() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        connection
            .execute_batch(
                r#"CREATE TABLE door_links(ref_id INTEGER PRIMARY KEY,destination_ref_id INTEGER NOT NULL,
                    pos_x REAL,pos_y REAL,pos_z REAL,rot_x REAL,rot_y REAL,rot_z REAL);
                INSERT INTO door_links VALUES(30,700,1,2,3,0,0,0);"#,
            )
            .unwrap();

        assert!(!has_door_links(&crate::test_tables(&connection)));
        let payload = exterior_payload(&connection);
        assert_eq!(payload.references.len(), 2);
        assert!(
            payload
                .references
                .iter()
                .all(|reference| reference.door.is_none())
        );
    }

    #[test]
    fn a_database_without_door_links_yields_no_links() {
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);

        assert!(!has_door_links(&crate::test_tables(&connection)));
        let payload = exterior_payload(&connection);
        assert_eq!(payload.references.len(), 2);
        assert!(
            payload
                .references
                .iter()
                .all(|reference| reference.door.is_none())
        );
    }

    #[test]
    fn the_shared_object_atlas_row_is_read_validated_and_hash_checked() {
        let connection = Connection::open_in_memory().unwrap();
        // A pack without the table: its chunks embed the atlas.
        assert_eq!(load_lod_object_atlas(&connection, 60).unwrap(), None);
        connection
            .execute_batch(
                "CREATE TABLE lod_object_atlases(worldspace_id INTEGER PRIMARY KEY, payload_path TEXT NOT NULL, content_hash TEXT NOT NULL);",
            )
            .unwrap();
        assert_eq!(load_lod_object_atlas(&connection, 60).unwrap(), None);
        let hash = "ab".repeat(32);
        connection
            .execute(
                "INSERT INTO lod_object_atlases VALUES (60, 'lod/0000003c/objects_atlas.opensky-srgb.ktx2', ?1)",
                [&hash],
            )
            .unwrap();
        let atlas = load_lod_object_atlas(&connection, 60).unwrap().unwrap();
        assert_eq!(
            atlas.payload_path,
            "lod/0000003c/objects_atlas.opensky-srgb.ktx2"
        );
        // A missing file is an error that names the atlas, not a silent skip.
        let assets = tempfile::tempdir().unwrap();
        let message = format!(
            "{:#}",
            verify_lod_object_atlas(assets.path(), &atlas).unwrap_err()
        );
        assert!(message.contains("shared object LOD atlas"), "{message}");
        // A non-canonical path or a bad hash is refused.
        connection
            .execute("UPDATE lod_object_atlases SET payload_path='../x.ktx2'", [])
            .unwrap();
        assert!(load_lod_object_atlas(&connection, 60).is_err());
        connection
            .execute(
                "UPDATE lod_object_atlases SET payload_path='lod/0000003c/objects_atlas.opensky-srgb.ktx2', content_hash='nope'",
                [],
            )
            .unwrap();
        assert!(load_lod_object_atlas(&connection, 60).is_err());
    }

    #[test]
    fn load_cell_reads_xclc_land_hide_flags_from_cells_data() {
        let xclc_record = |grid_x: i32, grid_y: i32, flags: Option<u8>, len: usize| {
            let mut xclc = vec![0u8; len];
            if len >= 8 {
                xclc[0..4].copy_from_slice(&grid_x.to_le_bytes());
                xclc[4..8].copy_from_slice(&grid_y.to_le_bytes());
            }
            if let Some(flags) = flags
                && len >= 9
            {
                xclc[8] = flags;
            }
            water_record(vec![(*b"XCLC", xclc)])
        };
        let connection = Connection::open_in_memory().unwrap();
        fixture(&connection);
        // `fixture` has no `cells.data` column: legacy databases hide nothing.
        let legacy = load_cell(
            &connection,
            1,
            CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 2,
                grid_y: -3,
            },
        )
        .unwrap();
        assert_eq!(legacy.land_hide_flags, 0);

        connection
            .execute_batch("ALTER TABLE cells ADD COLUMN data BLOB;")
            .unwrap();
        connection
            .execute(
                "INSERT INTO cells(id, worldspace_id, grid_x, grid_y, data) VALUES
                 (100, 107119, 6, -3, ?1),
                 (101, 107119, 6, -1, ?2),
                 (102, 107119, 5, -3, ?3),
                 (103, 107119, 4, -3, ?4)",
                params![
                    xclc_record(6, -3, Some(0x04), 12),
                    xclc_record(6, -1, Some(0x0F), 12),
                    xclc_record(5, -3, None, 8),
                    water_record(vec![(*b"EDID", b"NoXclc\0".to_vec())]),
                ],
            )
            .unwrap();

        let q2_hidden = load_cell(
            &connection,
            1,
            CellKey::Exterior {
                worldspace_id: 107119,
                grid_x: 6,
                grid_y: -3,
            },
        )
        .unwrap();
        assert_eq!(q2_hidden.land_hide_flags, 0x04);
        assert_ne!(
            q2_hidden.land_hide_flags & (1 << 2),
            0,
            "12-byte XCLC 0x04 hides quadrant 2"
        );

        let all_hidden = load_cell(
            &connection,
            1,
            CellKey::Exterior {
                worldspace_id: 107119,
                grid_x: 6,
                grid_y: -1,
            },
        )
        .unwrap();
        assert_eq!(all_hidden.land_hide_flags, 0x0F);

        let eight_byte = load_cell(
            &connection,
            1,
            CellKey::Exterior {
                worldspace_id: 107119,
                grid_x: 5,
                grid_y: -3,
            },
        )
        .unwrap();
        assert_eq!(eight_byte.land_hide_flags, 0);

        let no_xclc = load_cell(
            &connection,
            1,
            CellKey::Exterior {
                worldspace_id: 107119,
                grid_x: 4,
                grid_y: -3,
            },
        )
        .unwrap();
        assert_eq!(no_xclc.land_hide_flags, 0);

        let interior = load_cell(&connection, 1, CellKey::Interior(99)).unwrap();
        assert_eq!(interior.land_hide_flags, 0);

        let wrong_len = xclc_record(7, -3, Some(0xF4), 10);
        let mut warnings = HashSet::new();
        assert_eq!(
            decode_cell_land_hide_flags(104, Some(&wrong_len), &mut warnings),
            0
        );
        assert!(warnings.contains(&CellXclcWarning::UnexpectedXclcLength));
        assert!(warnings.contains(&CellXclcWarning::UpperNibbleBits));
    }

    #[test]
    fn load_lod_chunks_matches_unconstrained_join_for_tiers_4_8_16() {
        let connection = Connection::open_in_memory().unwrap();
        lod_fixture(&connection);
        for (id, tier, anchor_x, anchor_y, min_x, min_y) in [
            (4i64, 4i32, 0i32, 2i32, -30000.0f64, 50000.0f64),
            (5, 4, 9, 9, 200000.0, 200000.0),
            (6, 8, 0, 2, -20000.0, 50000.0),
            (7, 8, 9, 9, 200000.0, 200000.0),
            (8, 16, -1, 2, -50000.0, 50000.0),
            (9, 16, 0, 2, 0.0, 50000.0),
            (10, 16, 9, 9, 200000.0, 200000.0),
        ] {
            let max_x = min_x + 10000.0;
            let max_y = min_y + 10000.0;
            let payload = format!("lod/0000003c/{tier}/cell_{anchor_x}_{anchor_y}.glb");
            let hash = format!("{id:064x}");
            connection
                .execute(
                    "INSERT INTO lod_chunks VALUES(60,?1,?2,?3,?4,?5,?6,?7,0.0,?8,?9,100.0,'-12,20')",
                    params![tier, anchor_x, anchor_y, payload, hash, min_x, min_y, max_x, max_y],
                )
                .unwrap();
            connection
                .execute(
                    "INSERT INTO lod_chunks_spatial VALUES(?1,?2,?3,?4,?5,60,?6,?7,?8)",
                    params![id, min_x, max_x, min_y, max_y, tier, anchor_x, anchor_y],
                )
                .unwrap();
        }

        let origin = lod_worldspace_origin(&connection, 60).unwrap();
        let build_identity = lod_build_identity(&connection).unwrap();
        let legacy_sql = "SELECT DISTINCT c.worldspace_id,c.tier,c.anchor_x,c.anchor_y,\
             c.payload_path,c.content_hash,c.bounds_min_x,c.bounds_min_y,c.bounds_min_z,\
             c.bounds_max_x,c.bounds_max_y,c.bounds_max_z,c.source_cells \
             FROM lod_chunks_spatial r \
             JOIN lod_chunks c ON c.worldspace_id=r.worldspace_id AND c.tier=r.tier \
             AND c.anchor_x=r.anchor_x AND c.anchor_y=r.anchor_y \
             WHERE r.worldspace_id=?1 AND r.tier=?2 \
             AND r.minX<=?4 AND r.maxX>=?3 AND r.minY<=?6 AND r.maxY>=?5";
        let mut legacy_statement = connection.prepare(legacy_sql).unwrap();

        for tier in [LodTier::Tier4, LodTier::Tier8, LodTier::Tier16] {
            let query = LodChunkQuery {
                worldspace_id: 60,
                tier,
                bounds_min: [-60000.0, 40000.0],
                bounds_max: [20000.0, 70000.0],
            };
            let actual = load_lod_chunks(&connection, query).unwrap();
            let expected: Vec<LodChunkMetadata> = legacy_statement
                .query_map(
                    params![
                        query.worldspace_id,
                        query.tier.side_cells(),
                        query.bounds_min[0],
                        query.bounds_max[0],
                        query.bounds_min[1],
                        query.bounds_max[1],
                    ],
                    |row| {
                        Ok(RawLodChunk {
                            worldspace_id: row.get(0)?,
                            tier: row.get(1)?,
                            anchor_x: row.get(2)?,
                            anchor_y: row.get(3)?,
                            payload_path: row.get(4)?,
                            content_hash: row.get(5)?,
                            bounds_min: [row.get(6)?, row.get(7)?, row.get(8)?],
                            bounds_max: [row.get(9)?, row.get(10)?, row.get(11)?],
                            source_cells: row.get(12)?,
                        })
                    },
                )
                .unwrap()
                .map(|row| {
                    validate_lod_chunk(
                        row.unwrap(),
                        query.worldspace_id,
                        origin,
                        &build_identity,
                        chunk_payload_path,
                    )
                    .unwrap()
                })
                .collect();
            assert!(!actual.is_empty(), "expected matching rows for {tier:?}");
            assert_eq!(actual, expected, "row mismatch for {tier:?}");
        }
    }

    #[test]
    fn cell_loads_do_not_queue_behind_lod_queries_on_separate_worker() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("world.db");
        let connection = Connection::open(&path).unwrap();
        fixture(&connection);
        lod_fixture(&connection);
        drop(connection);

        let database = WorldDatabase::open(&path).unwrap();
        let worker_stopped = database.worker_stopped.clone();
        let lod_worker_stopped = database.lod_worker_stopped.clone();
        database
            .request_lod_chunks(1, lod_query([-46000.0, 54000.0], [-45000.0, 55000.0]))
            .unwrap();
        database
            .try_request(DatabaseRequest::Load {
                generation: 2,
                key: CellKey::Interior(99),
                queued_at: Instant::now(),
            })
            .unwrap();

        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        let mut cell_response = None;
        let mut lod_response = None;
        while (cell_response.is_none() || lod_response.is_none()) && Instant::now() < deadline {
            if cell_response.is_none() {
                cell_response = database.try_response();
            }
            if lod_response.is_none() {
                lod_response = database.try_lod_response();
            }
            thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(cell_response.unwrap().row_count, 1);
        assert_eq!(lod_response.unwrap().chunk_count, Some(1));
        drop(database);
        assert!(worker_stopped.load(Ordering::Acquire));
        assert!(lod_worker_stopped.load(Ordering::Acquire));

        let (request_tx, request_rx) = bounded(4);
        let (lod_request_tx, _held_lod_rx) = bounded(1);
        let (response_tx, response_rx) = unbounded();
        let (lod_tx, lod_responses) = unbounded();
        let (lod_obj_tx, lod_object_responses) = unbounded();
        let (lod_tree_tx, lod_tree_responses) = unbounded();
        let cell_worker_stopped = Arc::new(AtomicBool::new(false));
        let cell_stopped_flag = cell_worker_stopped.clone();
        let worker = thread::Builder::new()
            .spawn(move || {
                worker(
                    (path, WorldDatabaseFeatures::default()),
                    request_rx,
                    response_tx,
                    lod_tx,
                    lod_obj_tx,
                    lod_tree_tx,
                    Arc::default(),
                );
                cell_stopped_flag.store(true, Ordering::Release);
            })
            .unwrap();
        let isolated = WorldDatabase {
            requests: request_tx,
            lod_requests: lod_request_tx,
            responses: response_rx,
            lod_responses,
            lod_object_responses,
            lod_tree_responses,
            worker: Some(worker),
            worker_stopped: cell_worker_stopped,
            lod_worker: None,
            lod_worker_stopped: Arc::new(AtomicBool::new(true)),
            lod_tree_disconnect_warned: AtomicBool::new(false),
            source: Default::default(),
            real_cities: Arc::default(),
        };

        isolated
            .request_lod_chunks(1, lod_query([0.0, 0.0], [1.0, 1.0]))
            .unwrap();
        let error = isolated
            .request_lod_chunks(2, lod_query([0.0, 0.0], [1.0, 1.0]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("queue is full"), "{error}");

        isolated
            .try_request(DatabaseRequest::Load {
                generation: 3,
                key: CellKey::Interior(99),
                queued_at: Instant::now(),
            })
            .unwrap();
        let reply_deadline = Instant::now() + std::time::Duration::from_secs(2);
        let response = loop {
            if let Some(reply) = isolated.try_response() {
                break reply;
            }
            assert!(
                Instant::now() < reply_deadline,
                "timed out waiting for cell response while LOD queue was full"
            );
            thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(response.generation, 3);
        assert_eq!(response.row_count, 1);
    }
}
