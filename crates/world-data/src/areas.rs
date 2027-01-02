//! The placed references of one cell, with everything the game needs to spawn them.

use crate::tables::{Result as TableResult, Row, WorldTables};
use std::collections::HashSet;

/// The edge of an exterior cell in Creation units.
pub(crate) const CELL_SIZE: f32 = 4096.0;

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
    pub for_looks: HashSet<u32>,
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

/// Which door-link contract the worker may read. Core packs discover the optional table;
/// legacy extension packs require a valid declaration and may explicitly disable the reader.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DoorLinksAccess {
    /// Upstream core output; older core packs may have no door table.
    #[default]
    Core,
    /// A validated legacy extension declaration requires a complete door table.
    LegacyExtension,
    /// A stale or unsupported legacy declaration must not be read as core data.
    Disabled,
}

/// Dataset capabilities used by the world database worker (`crate::extensions`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorldDatabaseFeatures {
    /// Ownership and validation policy for the promoted `door_links` table.
    pub door_links: DoorLinksAccess,
}

impl WorldDatabaseFeatures {
    /// Whether a reference may read its `door_links` row.
    pub fn reads_doors(self) -> bool {
        self.door_links != DoorLinksAccess::Disabled
    }
}

/// `ACHR` record header flag: the actor is placed as a corpse.
pub const ACTOR_STARTS_DEAD: u32 = 0x200;

/// The columns of a load door.
pub(crate) const DOOR_LINK_COLUMN_NAMES: [&str; 10] = [
    "ref_id",
    "destination_ref_id",
    "destination_cell_id",
    "destination_worldspace_id",
    "pos_x",
    "pos_y",
    "pos_z",
    "rot_x",
    "rot_y",
    "rot_z",
];

/// Check the winning placement before converting to grid coordinates or doing cell arithmetic.
pub fn large_reference_in_bucket(reference: &ReferenceRow, x: i32, y: i32) -> bool {
    reference
        .position
        .iter()
        .chain(&reference.rotation)
        .all(|value| value.is_finite())
        && reference.scale.is_finite()
        && [(x, reference.position[0]), (y, reference.position[1])]
            .into_iter()
            .all(|(grid, position)| {
                let min = f64::from(grid) * f64::from(CELL_SIZE);
                (min..min + f64::from(CELL_SIZE)).contains(&f64::from(position))
            })
}

/// Whether the tables hold load doors with every column that the game reads.
pub fn has_door_links(tables: &WorldTables) -> bool {
    tables.optional("door_links").is_some_and(|links| {
        DOOR_LINK_COLUMN_NAMES
            .iter()
            .all(|name| links.has_column(name))
    })
}

/// The cell of a square of a worldspace. Of several the one with land wins, then the highest ID.
pub fn exterior_cell_id_at(
    tables: &WorldTables,
    worldspace_id: u32,
    grid_x: i32,
    grid_y: i32,
) -> TableResult<Option<u32>> {
    let land = tables.optional("land");
    let is_here = |row: &Row<'_>| -> TableResult<bool> {
        Ok(
            row.get::<Option<u32>>("worldspace_id")? == Some(worldspace_id)
                && row.get::<Option<i32>>("grid_x")? == Some(grid_x)
                && row.get::<Option<i32>>("grid_y")? == Some(grid_y),
        )
    };
    let cells = tables.table("cells")?;
    let key = [worldspace_id.into(), grid_x.into(), grid_y.into()];
    let columns = ["worldspace_id", "grid_x", "grid_y"];
    let rows: Vec<Row<'_>> = match cells.find(&columns, &key) {
        Ok(rows) => rows.collect(),
        // A small table without that order.
        Err(_) => {
            cells.columns(columns)?;
            let here = cells.rows().map(|row| Ok(is_here(&row)?.then_some(row)));
            let here = here.collect::<TableResult<Vec<_>>>()?;
            here.into_iter().flatten().collect()
        }
    };
    let mut best = None;
    for row in rows {
        let id: u32 = row.get("id")?;
        let has_land = match &land {
            Some(land) => land.rows_where("cell_id", id)?.next().is_some(),
            None => false,
        };
        best = best.max(Some((has_land, id)));
    }
    Ok(best.map(|(_, id)| id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CellXclcWarning {
    MissingDataColumn,
    NullData,
    CorruptRecord,
    MissingXclc,
    TruncatedXclc,
    LegacyEightByteXclc,
    UnexpectedXclcLength,
    UpperNibbleBits,
}

pub fn decode_cell_land_hide_flags(
    cell_id: u32,
    record: Option<&[u8]>,
    warnings: &mut HashSet<CellXclcWarning>,
) -> u8 {
    let Some(bytes) = record else {
        if warnings.insert(CellXclcWarning::NullData) {
            tracing::warn!(
                cell = format_args!("{cell_id:08X}"),
                "exterior CELL has NULL data; hiding no terrain quadrants"
            );
        }
        return 0;
    };
    let mut aligned = rkyv::util::AlignedVec::<16>::with_capacity(bytes.len());
    aligned.extend_from_slice(bytes);
    let Ok(record) =
        rkyv::from_bytes::<shared::records::ArchivedRecordData, rkyv::rancor::Error>(&aligned)
    else {
        if warnings.insert(CellXclcWarning::CorruptRecord) {
            tracing::warn!(
                cell = format_args!("{cell_id:08X}"),
                "failed to decode exterior CELL record data; hiding no terrain quadrants"
            );
        }
        return 0;
    };
    let Some(xclc) = record
        .subrecords
        .iter()
        .find(|subrecord| &subrecord.tag == b"XCLC")
        .map(|subrecord| subrecord.data.as_slice())
    else {
        if warnings.insert(CellXclcWarning::MissingXclc) {
            tracing::warn!(
                cell = format_args!("{cell_id:08X}"),
                "exterior CELL has no XCLC subrecord; hiding no terrain quadrants"
            );
        }
        return 0;
    };
    let parsed = shared::xclc_land_hide_flags(xclc);
    match parsed.issue {
        Some(shared::XclcIssue::Truncated(len))
            if warnings.insert(CellXclcWarning::TruncatedXclc) =>
        {
            tracing::warn!(
                cell = format_args!("{cell_id:08X}"),
                len,
                "exterior CELL XCLC is shorter than 8 bytes; hiding no terrain quadrants"
            );
        }
        Some(shared::XclcIssue::LegacyNoFlags)
            if warnings.insert(CellXclcWarning::LegacyEightByteXclc) =>
        {
            tracing::info!(
                cell = format_args!("{cell_id:08X}"),
                "exterior CELL has 8-byte XCLC without land-hide flags; hiding no terrain quadrants"
            );
        }
        Some(shared::XclcIssue::UnexpectedLength(len))
            if warnings.insert(CellXclcWarning::UnexpectedXclcLength) =>
        {
            tracing::warn!(
                cell = format_args!("{cell_id:08X}"),
                len,
                "exterior CELL XCLC has unexpected length"
            );
        }
        Some(shared::XclcIssue::UpperNibbleBits(bits))
            if warnings.insert(CellXclcWarning::UpperNibbleBits) =>
        {
            tracing::warn!(
                cell = format_args!("{cell_id:08X}"),
                bits = format_args!("{bits:#04x}"),
                "exterior CELL XCLC has non-zero upper land-flag bits; ignoring them"
            );
        }
        None | Some(_) => {}
    }
    if parsed.upper_nibble_bits != 0
        && !matches!(parsed.issue, Some(shared::XclcIssue::UpperNibbleBits(_)))
        && warnings.insert(CellXclcWarning::UpperNibbleBits)
    {
        tracing::warn!(
            cell = format_args!("{cell_id:08X}"),
            bits = format_args!("{:#04x}", parsed.upper_nibble_bits),
            "exterior CELL XCLC has non-zero upper land-flag bits; ignoring them"
        );
    }
    parsed.flags
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;

    #[test]
    fn cells_without_their_square_are_an_error_and_not_an_empty_answer() {
        let tables = |sql: &str| {
            let connection = rusqlite::Connection::open_in_memory().unwrap();
            connection.execute_batch(sql).unwrap();
            world_tables::export::in_memory(&connection).unwrap()
        };
        let whole = tables(
            "CREATE TABLE cells (id INTEGER PRIMARY KEY, worldspace_id INTEGER, grid_x INTEGER,
                grid_y INTEGER);
             INSERT INTO cells VALUES (5, 60, 1, 2), (6, 60, NULL, NULL)",
        );
        assert_eq!(exterior_cell_id_at(&whole, 60, 1, 2).unwrap(), Some(5));
        assert_eq!(exterior_cell_id_at(&whole, 60, 2, 2).unwrap(), None);
        let cut = tables(
            "CREATE TABLE cells (id INTEGER PRIMARY KEY, worldspace_id INTEGER, grid_x INTEGER);
             INSERT INTO cells VALUES (5, 60, 1)",
        );
        assert!(exterior_cell_id_at(&cut, 60, 1, 2).is_err());
    }
}
