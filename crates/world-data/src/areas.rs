//! The placed references of one cell, with everything the game needs to spawn them.

use rusqlite::{Connection, params};

pub const EXTERIOR_CELL_ID_SQL: &str = "SELECT c.id FROM cells c
     LEFT JOIN land l ON l.cell_id=c.id
     WHERE c.worldspace_id=?1 AND c.grid_x=?2 AND c.grid_y=?3
     ORDER BY (l.cell_id IS NOT NULL) DESC, c.id DESC
     LIMIT 1";

/// Resolves the winning exterior `CELL` FormID for `(worldspace_id, grid_x, grid_y)` on an open
/// read-only connection, preferring rows with terrain when multiple `CELL` records share a grid.
pub fn exterior_cell_id_at(
    connection: &Connection,
    worldspace_id: u32,
    grid_x: i32,
    grid_y: i32,
) -> rusqlite::Result<Option<u32>> {
    use rusqlite::OptionalExtension as _;
    connection
        .query_row(
            EXTERIOR_CELL_ID_SQL,
            params![worldspace_id, grid_x, grid_y],
            |row| row.get::<_, u32>(0),
        )
        .optional()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CellKey {
    Exterior {
        worldspace_id: u32,
        grid_x: i32,
        grid_y: i32,
    },
    Interior(u32),
}

#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct ReferenceRow {
    pub form_id: u32,
    /// New-game enable-state snapshot, including parent chains. All rows remain available;
    /// this bootstrap value does not represent subsequent script/quest/save state.
    pub initially_enabled: bool,
    /// The enable chain could not be resolved. The ordinary spawn path skips this row.
    pub enable_state_unresolved: bool,
    /// The placed reference carries the Multibound flag. Its authored policy, including `NONE`,
    /// must not be replaced with geometric room membership from an older conversion.
    pub has_multibound_override: bool,
    /// A versioned interior room rule initially attaches this reference to a named room.
    pub named_room_target: bool,
    /// The winning `ACHR` header's `Starts Dead` flag (`0x200`). Only actor references read it;
    /// other record types assign that bit another meaning. `actor_rest_pose` lays a
    /// human-shaped corpse down; another corpse keeps its bind pose or its idle clip.
    pub starts_dead: bool,
    pub cell_id: u32,
    pub base_form_id: u32,
    /// Authoritative base record type; `statics` also contains movable clutter.
    pub base_record_type: Option<String>,
    /// Whether the base record carries the `Is Marker` header flag: an editor-only object, such as
    /// a map or furniture marker, that the game never draws.
    pub base_is_marker: bool,
    pub model_path: Option<String>,
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: f32,
    pub bounds_min: [f32; 3],
    pub bounds_max: [f32; 3],
    pub bounds_valid: bool,
    /// The `lights` row of the reference's base record, when the database has one and the record is
    /// a `LIGH`. `None` for every other reference, and for every reference in a database converted
    /// before lights were exported.
    pub light: Option<LightRow>,
    /// The reference's signed light-radius offset (`XRDS`), added to [`LightRow::radius`]. `None` when
    /// the reference carries no override, and in a database converted before the column existed.
    pub light_radius_override: Option<f32>,
    /// The 8-bit sRGB colour the reference's `XEMI` light or region lends its model's
    /// `External_Emittance` surfaces by day, the engine's one time of day (see `sky.rs`). `None`
    /// when the reference names no source the converter could resolve, and in a database
    /// converted before the `emittance` table existed.
    pub emittance: Option<[u8; 3]>,
    /// The same source's colour in all four day parts (sunrise, day, sunset, night), which the
    /// `skyrim` profile mixes by the game hour (`engine::emittance`).
    pub emittance_day_parts: Option<[[u8; 3]; 4]>,
    /// The reference's `door_links` row, when the database has the table and the reference is a
    /// load door. `None` for every other reference, and for every reference in a database
    /// converted before door links were exported.
    pub door: Option<DoorLinkRow>,
}

/// A `door_links` row as the world database stores it: where a load door leads, from the door's
/// `XTEL` subrecord.
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct DoorLinkRow {
    /// The destination door reference (`XTEL` bytes 0..4, after plugin FormID remapping).
    pub destination_ref_id: u32,
    /// The destination reference's cell, `None` when the converter could not resolve it.
    pub destination_cell_id: Option<u32>,
    /// The destination reference's worldspace; `None` means the destination is an interior.
    pub destination_worldspace_id: Option<u32>,
    /// Arrival position in Creation units (`XTEL` bytes 4..16). Not the destination door's own
    /// position.
    pub arrival_position: [f32; 3],
    /// Arrival rotation in Creation-engine radians (`XTEL` bytes 16..28).
    pub arrival_rotation: [f32; 3],
    /// The door reference's record header flags (`references.header_flags`). `None` when the
    /// database has no such column: the flags are then unknown, never read as zero.
    pub reference_flags: Option<u32>,
    /// The base `DOOR` record's `FNAM` flags byte, read from `records.data`. `None` when the
    /// database has no `records.data`, the base record is absent, or it does not decode.
    pub base_flags: Option<u8>,
    /// The destination's name for the door prompt: the worldspace's full name outside, else
    /// `door_links.destination_name`. `None` when the database has neither.
    pub destination_name: Option<String>,
}

impl DoorLinkRow {
    /// [`Self::destination_name`], for the door component built from this row.
    pub fn destination_name(&self) -> Option<String> {
        self.destination_name.clone()
    }
}

/// A `lights` row as the converted database stores it
/// (`docs/specs/converters/db-schema.md`, §12): one row per `LIGH` record, with or without a model.
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct LightRow {
    /// Radius in Creation units, from `DATA`'s radius.
    pub radius: f32,
    /// `DATA`'s colour bytes, red first.
    pub color: [u8; 3],
    /// `DATA`'s flags, uninterpreted; see the flag bits in `engine::lights`.
    pub flags: u32,
    /// Authored FNAM; absent/invalid values use a labelled compatibility fallback.
    pub fade: Option<f32>,
    /// 0 absent, 1 valid (including zero), 2 invalid; None for older projections.
    pub fade_status: Option<u8>,
    /// Authored DATA falloff, retained even where the backend cannot evaluate it.
    pub falloff: Option<f32>,
    /// The placing reference's XLIG projection, absent in older packages.
    pub reference_data: Option<ReferenceLightRow>,
    /// Placing reference's XRDS state: 0 absent, 1 valid signed offset, 2 malformed.
    pub radius_status: Option<u8>,
    /// `DATA` flicker period, raw (`flicker_period`); `None` in an older package.
    pub flicker_period: Option<f32>,
    /// `DATA` flicker/pulse intensity amplitude, raw; `None` in an older package.
    pub flicker_intensity_amplitude: Option<f32>,
    /// `DATA` flicker/pulse movement amplitude in Creation units, raw; `None` in an older package.
    pub flicker_movement_amplitude: Option<f32>,
    /// The placing reference carries the `Never Fades` header flag (`0x10000`). Retail then sets
    /// the light's distance-fade flag off (`RF-LIGHT-CPU-007`, [retail registry](../../../../docs/research/retail/registry.md)). `false` for an older package
    /// without reference header flags.
    pub reference_never_fades: bool,
}

/// Raw XLIG inputs, not effective multipliers. NULL fields retain malformed/non-finite status.
#[derive(Debug, Clone, PartialEq, rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)]
pub struct ReferenceLightRow {
    pub data_size: u32,
    pub fov_offset: Option<f32>,
    pub fade_offset: Option<f32>,
    pub end_distance_cap: Option<f32>,
    pub shadow_depth_bias: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct CellPayload {
    pub generation: u64,
    pub key: CellKey,
    pub cell_id: u32,
    pub references: Vec<ReferenceRow>,
    /// Low nibble of the exterior `CELL` `XCLC` land-hide flags (`bit q` hides quadrant `q`).
    pub land_hide_flags: u8,
    /// The database holds a `LAND` record or a `land` row for this exterior cell. A cell with one
    /// and no terrain snapshot has land that the pack omitted (#1210).
    pub authors_land: bool,
    /// References that are only seen here: copies of objects of another worldspace.
    pub for_looks: std::collections::HashSet<u32>,
}

#[derive(Debug)]
pub struct LargeReferenceRows {
    pub references: Vec<ReferenceRow>,
    pub missing: usize,
}

/// The database was read and holds no `CELL` for an exterior grid square, such as past the edge of
/// a worldspace.
#[derive(Debug)]
pub struct NoExteriorCell {
    pub worldspace_id: u32,
    pub grid_x: i32,
    pub grid_y: i32,
}

impl std::fmt::Display for NoExteriorCell {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "no CELL record in worldspace {:08X} at grid ({}, {})",
            self.worldspace_id, self.grid_x, self.grid_y
        )
    }
}

impl std::error::Error for NoExteriorCell {}
