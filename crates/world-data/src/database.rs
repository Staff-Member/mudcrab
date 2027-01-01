//! Reads the references of a cell from the converted database. The converter packs the answers, see
//! [`crate::packed`].

use crate::areas::{
    CellKey, CellPayload, DoorLinkRow, EXTERIOR_CELL_ID_SQL, LargeReferenceRows, LightRow,
    NoExteriorCell, ReferenceLightRow, ReferenceRow,
};
use color_eyre::{Result, eyre::WrapErr};
use rusqlite::{Connection, OptionalExtension, params};
use shared::initial_enable::{EnableStateError, EnableStateResolver, InitialEnableInputs};
use std::collections::{BTreeSet, HashSet};

/// The edge of an exterior cell in Creation units.
const CELL_SIZE: f32 = 4096.0;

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

/// The reference columns [`map_reference`] reads, in order: the placement itself and the base
/// object's model and bounds. Every table this query can be missing is joined on after them, so the
/// indices below are the same whichever tables a database has.
const REFERENCE_COLUMNS: &str = "r.id,r.cell_id,r.base_form_id,s.model_path,r.pos_x,r.pos_y,r.pos_z,\
     r.rot_x,r.rot_y,r.rot_z,r.scale,\
     s.bounds_min_x,s.bounds_min_y,s.bounds_min_z,\
     s.bounds_max_x,s.bounds_max_y,s.bounds_max_z,\
     s.bounds_valid";

const REFERENCE_JOIN: &str = " LEFT JOIN statics s ON s.id=r.base_form_id";

/// The `door_links` row of the reference, in the order [`map_reference`] reads them.
const DOOR_COLUMNS: &str = "d.destination_ref_id,d.destination_cell_id,d.destination_worldspace_id,\
     d.pos_x,d.pos_y,d.pos_z,d.rot_x,d.rot_y,d.rot_z";

/// Stand-in for [`DOOR_COLUMNS`] in a database without the `door_links` table: every reference
/// reads as a non-door, with the column order unchanged.
pub const ABSENT_DOOR_COLUMNS: &str = "NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL";

const DOOR_JOIN: &str = " LEFT JOIN door_links d ON d.ref_id=r.id";

/// The door reference's own header flags and its base `DOOR` record's raw subrecords, read by name
/// after every positional column. The blob is selected only for a row that has a `door_links` row
/// and a `DOOR` base, so no other reference pays for it. Each is `NULL` where the database lacks
/// the source column or table; see [`DoorLinkRow::reference_flags`] and
/// [`DoorLinkRow::base_flags`].
const DOOR_REFERENCE_FLAGS_ALIAS: &str = "door_reference_flags";
const DOOR_BASE_DATA_ALIAS: &str = "door_base_data";
const DOOR_DESTINATION_NAME_ALIAS: &str = "door_destination_name";
const DOOR_BASE_DATA_COLUMN: &str =
    "CASE WHEN d.ref_id IS NOT NULL AND b.record_type='DOOR' THEN b.data END";
/// `DOOR.FNAM` is one flags byte (xEdit `wbDefinitionsTES5.pas`, DOOR; CommonLibSSE-NG
/// `TESObjectDOOR::Flag`), kept in the converter's archived subrecord list of the record.
const DOOR_FNAM_TAG: [u8; 4] = *b"FNAM";

/// The `FNAM` flags byte of an archived base `DOOR` record, or `None` when the blob does not decode
/// or carries no `FNAM`. SQLite gives no alignment guarantee, so the blob is copied first.
pub fn door_flags_from_record(record: &[u8]) -> Option<u8> {
    let mut aligned = rkyv::util::AlignedVec::<16>::with_capacity(record.len());
    aligned.extend_from_slice(record);
    let record = match rkyv::from_bytes::<shared::records::ArchivedRecordData, rkyv::rancor::Error>(
        &aligned,
    ) {
        Ok(record) => record,
        Err(error) => {
            tracing::debug!(
                error = %error,
                "archived DOOR record failed to decode; door flags omitted"
            );
            return None;
        }
    };
    let fnam = record
        .subrecords
        .iter()
        .find(|subrecord| subrecord.tag == DOOR_FNAM_TAG)?;
    if fnam.data.len() != 1 {
        tracing::warn!(
            len = fnam.data.len(),
            "DOOR.FNAM subrecord has unexpected byte length (expected 1); door flags omitted"
        );
        return None;
    }
    Some(fnam.data[0])
}

/// The `lights` row of the reference's base record, in the order [`map_reference`] reads them.
const LIGHT_COLUMNS: &str = "l.radius,l.color_r,l.color_g,l.color_b,l.flags";

/// Stand-in for [`LIGHT_COLUMNS`] in a database that predates the `lights` table: every reference
/// reads as unlit, with the column order unchanged.
const ABSENT_LIGHT_COLUMNS: &str = "NULL,NULL,NULL,NULL,NULL";

/// The reference's signed XRDS radius offset, added to the base radius. The column arrived with
/// the `lights` table in conversion schema 4; a database from before it has no such column.
const RADIUS_OVERRIDE_COLUMN: &str = "r.radius_override";
const ABSENT_RADIUS_OVERRIDE_COLUMN: &str = "NULL";

// PR #128 owns door decoding at 25..=33 and emittance at 34..=36. Enable state follows that
// reserved suffix so combining the optional door/emittance projections with enable state cannot
// reinterpret either feature.
const REFERENCE_ENABLE_START: usize = 37;
/// `REFR` record header flag `0x10000`, "Never Fades": the light keeps full strength at any
/// distance (`RF-LIGHT-CPU-007`).
const REFERENCE_NEVER_FADES: u32 = 0x0001_0000;
/// `ACHR` record header flag: the actor is placed as a corpse.
pub const ACTOR_STARTS_DEAD: u32 = 0x200;

/// The `lights` row of the reference's base record: one `LIGH` record can be placed many times,
/// each reference lighting the space at its own radius.
const LIGHT_JOIN: &str = " LEFT JOIN lights l ON l.id=r.base_form_id";

/// The day colour of the reference's `XEMI` source (`docs/specs/converters/db-schema.md`). The
/// `emittance` table and `references.emittance_id` are optional: an older database has neither.
const EMITTANCE_COLUMNS: &str = "e.day_r,e.day_g,e.day_b";
pub const ABSENT_EMITTANCE_COLUMNS: &str = "NULL,NULL,NULL";
const EMITTANCE_JOIN: &str = " LEFT JOIN emittance e ON e.id=r.emittance_id";
/// The twelve colour columns of the four day parts, in the order sunrise, day, sunset, night.
/// They are read by name, so they sit after every positional column.
const EMITTANCE_DAY_PART_COLUMNS: [&str; 12] = [
    "sunrise_r",
    "sunrise_g",
    "sunrise_b",
    "day_r",
    "day_g",
    "day_b",
    "sunset_r",
    "sunset_g",
    "sunset_b",
    "night_r",
    "night_g",
    "night_b",
];

/// The select list of [`EMITTANCE_DAY_PART_COLUMNS`], each under an `emit_` alias, or `NULL`s for a
/// database without the table.
fn emittance_day_part_columns(present: bool) -> String {
    EMITTANCE_DAY_PART_COLUMNS
        .map(|column| {
            if present {
                format!("e.{column} AS emit_{column}")
            } else {
                format!("NULL AS emit_{column}")
            }
        })
        .join(",")
}

/// The four day-part colours of a row, `None` when the reference has no emittance row.
fn map_emittance_day_parts(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<[[u8; 3]; 4]>> {
    let mut parts = [[0_u8; 3]; 4];
    for (index, column) in EMITTANCE_DAY_PART_COLUMNS.iter().enumerate() {
        match row.get::<_, Option<u8>>(format!("emit_{column}").as_str())? {
            Some(value) => parts[index / 3][index % 3] = value,
            None => return Ok(None),
        }
    }
    Ok(Some(parts))
}

/// The base record's header flags, which [`map_reference`] reads for [`MARKER_RECORD_FLAG`].
/// `NULL` for a reference whose base has no `statics` row.
const STATIC_FLAGS_COLUMN: &str = "s.flags";
/// Appended after the three enable-state columns so it never shifts their positions.
const STATIC_FLAGS_INDEX: usize = REFERENCE_ENABLE_START + 3;

/// The record header flag Skyrim sets on editor-only base records (`0x00800000`, "Is Marker").
const MARKER_RECORD_FLAG: u32 = 0x0080_0000;

/// Whether `records` carries the archived `data` column the base `DOOR` flags are read from.
fn has_record_data(connection: &Connection) -> Result<bool> {
    let count: i64 = connection
        .prepare_cached("SELECT COUNT(*) FROM pragma_table_info('records') WHERE name='data'")?
        .query_row([], |row| row.get(0))?;
    Ok(count > 0)
}

pub fn has_records(connection: &Connection) -> Result<bool> {
    let count: i64 = connection
        .prepare_cached("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='records'")?
        .query_row([], |row| row.get(0))?;
    Ok(count > 0)
}

/// The column expression for [`DoorLinkRow::destination_name`]. An exterior link stores the
/// worldspace's editor id (`Tamriel`), so the worldspace's full name wins where the database has
/// one.
fn door_destination_name_column(connection: &Connection) -> Result<&'static str> {
    let has_column = |table: &str, column: &str| -> Result<bool> {
        Ok(connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
            [table, column],
            |row| row.get(0),
        )?)
    };
    Ok(
        match (
            has_column("door_links", "destination_name")?,
            has_column("worldspaces", "full_name")?,
        ) {
            (true, true) => {
                "COALESCE((SELECT NULLIF(full_name,'') FROM worldspaces \
                 WHERE id=d.destination_worldspace_id),d.destination_name)"
            }
            (true, false) => "d.destination_name",
            (false, true) => {
                "(SELECT NULLIF(full_name,'') FROM worldspaces \
                 WHERE id=d.destination_worldspace_id)"
            }
            (false, false) => "NULL",
        },
    )
}

/// Whether the database carries the `lights` table. A database converted before lights were
/// exported still loads; every reference then reads as unlit.
pub fn has_lights(connection: &Connection) -> Result<bool> {
    let count: i64 = connection
        .prepare_cached("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='lights'")?
        .query_row([], |row| row.get(0))?;
    Ok(count > 0)
}

/// Every `door_links` column [`DOOR_COLUMNS`] and [`DOOR_JOIN`] read.
const DOOR_LINK_COLUMN_NAMES: [&str; 10] = [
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

/// Whether the database carries a `door_links` table with every column the reference query reads.
/// It is optional: a database converted before doors were exported still loads, and no reference
/// in it is a load door. A table of another shape is treated the same way (and logged) rather than
/// failing every cell's query, like [`has_radius_override`] checks its column.
pub fn has_door_links(connection: &Connection) -> Result<bool> {
    let mut statement =
        connection.prepare_cached("SELECT name FROM pragma_table_info('door_links')")?;
    let columns: BTreeSet<String> = statement
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if columns.is_empty() {
        return Ok(false);
    }
    let missing: Vec<&str> = DOOR_LINK_COLUMN_NAMES
        .into_iter()
        .filter(|name| !columns.contains(*name))
        .collect();
    if !missing.is_empty() {
        tracing::warn!(
            ?missing,
            "world database door_links table lacks columns; no reference is a load door"
        );
        return Ok(false);
    }
    Ok(true)
}

/// Whether `"references"` carries the `XRDS` light radius override. It arrived with the `lights`
/// table, but the two are detected separately: the override is a reference column, and a database
/// with the table and without the column must still load.
pub fn has_radius_override(connection: &Connection) -> Result<bool> {
    let count: i64 = connection
        .prepare_cached(
            "SELECT COUNT(*) FROM pragma_table_info('references') WHERE name='radius_override'",
        )?
        .query_row([], |row| row.get(0))?;
    Ok(count > 0)
}

/// Whether the database carries both `references.emittance_id` and the `emittance` table it names.
pub fn has_emittance(connection: &Connection) -> Result<bool> {
    let count: i64 = connection
        .prepare_cached(
            "SELECT (SELECT COUNT(*) FROM pragma_table_info('references') WHERE name='emittance_id')
                  * (SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='emittance')",
        )?
        .query_row([], |row| row.get(0))?;
    Ok(count > 0)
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

/// The reference query's column list and joins for one database: optional `records`, `lights`,
/// `door_links`, and `emittance` data read as `NULL` when absent, keeping [`map_reference`]'s
/// column indices stable across database versions. Enable-state metadata is optional for legacy
/// packages; the resolver survives cell unloads on this worker.
pub struct ReferenceQuery {
    pub columns: String,
    pub joins: String,
    pub parent_sql: String,
    has_named_room_targets: bool,
    has_cell_data: bool,
    /// Whether a cell holds land; `None` for a database that cannot say.
    land_presence_sql: Option<&'static str>,
    pub enable_states: EnableStateResolver,
    pub enable_errors: HashSet<EnableStateError>,
    cell_xclc_warnings: HashSet<CellXclcWarning>,
}

impl ReferenceQuery {
    pub fn exterior_sql(&self) -> String {
        let columns = &self.columns;
        let joins = &self.joins;
        format!(
            "SELECT {columns} FROM exterior_spatial x JOIN \"references\" r ON r.id=x.id{joins} \
             WHERE x.worldspace_id=?1 AND x.minX>=?2 AND x.minX<?3 AND x.minY>=?4 AND x.minY<?5"
        )
    }

    pub fn interior_sql(&self) -> String {
        let columns = &self.columns;
        let joins = &self.joins;
        format!("SELECT {columns} FROM \"references\" r{joins} WHERE r.cell_id=?1")
    }

    pub fn for_connection(
        connection: &Connection,
        features: WorldDatabaseFeatures,
    ) -> Result<Self> {
        let has_records = has_records(connection)?;
        let record_column = if has_records { "b.record_type" } else { "NULL" };
        let has_lights = has_lights(connection)?;
        let light_columns = if has_lights {
            LIGHT_COLUMNS
        } else {
            ABSENT_LIGHT_COLUMNS
        };
        let override_column = if has_radius_override(connection)? {
            RADIUS_OVERRIDE_COLUMN
        } else {
            ABSENT_RADIUS_OVERRIDE_COLUMN
        };
        let has_door_links = features.reads_doors() && has_door_links(connection)?;
        let door_columns = if has_door_links {
            DOOR_COLUMNS
        } else {
            tracing::info!("world database has no door_links table; no reference is a load door");
            ABSENT_DOOR_COLUMNS
        };
        let has_emittance = has_emittance(connection)?;
        let emittance_columns = if has_emittance {
            EMITTANCE_COLUMNS
        } else {
            ABSENT_EMITTANCE_COLUMNS
        };
        let mut joins = String::from(REFERENCE_JOIN);
        if has_records {
            joins.push_str(" LEFT JOIN records b ON b.form_id=r.base_form_id");
        }
        if has_lights {
            joins.push_str(LIGHT_JOIN);
        }
        if has_door_links {
            joins.push_str(DOOR_JOIN);
        }
        if has_emittance {
            joins.push_str(EMITTANCE_JOIN);
        }
        let enable_column_count: usize = connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('references') \
             WHERE name IN ('header_flags','enable_parent_id','enable_parent_flags')",
            [],
            |row| row.get(0),
        )?;
        let enable_columns = match enable_column_count {
            0 => {
                tracing::warn!(
                    "world database has no reference enable-state metadata; references default to enabled; reconvert assets to filter initially disabled references"
                );
                "0,NULL,0"
            }
            3 => "header_flags,enable_parent_id,enable_parent_flags",
            _ => color_eyre::eyre::bail!(
                "incomplete reference enable-state columns: expected header_flags, enable_parent_id and enable_parent_flags"
            ),
        };
        let reference_enable_columns = match enable_column_count {
            0 => "0,NULL,0",
            _ => "r.header_flags,r.enable_parent_id,r.enable_parent_flags",
        };
        let optional_light_column = |name: &str| -> Result<String> {
            let present: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('lights') WHERE name=?1)",
                [name],
                |row| row.get(0),
            )?;
            Ok(if present {
                format!("l.{name}")
            } else {
                "NULL".into()
            })
        };
        let has_radius_status: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('references') WHERE name='radius_status')",
            [], |row| row.get(0),
        )?;
        let radius_status_column = if has_radius_status {
            "r.radius_status"
        } else {
            "NULL"
        };
        let fade_column = optional_light_column("fade")?;
        let falloff_column = optional_light_column("falloff")?;
        let fade_status_column = optional_light_column("fade_status")?;
        let flicker_columns = format!(
            "{},{},{}",
            optional_light_column("flicker_period")?,
            optional_light_column("flicker_intensity_amplitude")?,
            optional_light_column("flicker_movement_amplitude")?
        );
        let light_data_count: usize = connection.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('reference_light_data') WHERE name IN \
             ('reference_id','data_size','fov_offset','fade_offset','end_distance_cap','shadow_depth_bias')",
            [], |row| row.get(0),
        )?;
        let reference_light_columns = if light_data_count == 6 {
            joins.push_str(" LEFT JOIN reference_light_data rl ON rl.reference_id=r.id");
            "rl.data_size,rl.fov_offset,rl.fade_offset,rl.end_distance_cap,rl.shadow_depth_bias"
        } else {
            "NULL,NULL,NULL,NULL,NULL"
        };
        let has_assignment_columns: bool = connection.query_row(
            "SELECT (SELECT count(*) FROM pragma_table_info('room_graph_stats')
                         WHERE name IN ('name','value'))=2
                AND (SELECT count(*) FROM pragma_table_info('room_reference_rules')
                         WHERE name IN ('reference_id','cell_id','assignment','target_ref'))=4",
            [],
            |row| row.get(0),
        )?;
        let has_named_room_targets = has_assignment_columns
            && connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM room_graph_stats WHERE name='visibility_version' AND value=2)
                    AND EXISTS(SELECT 1 FROM room_graph_stats WHERE name='assignment_version' AND value=1)",
                [],
                |row| row.get(0),
            )?;
        let has_cell_data: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('cells') WHERE name='data')",
            [],
            |row| row.get(0),
        )?;
        let day_part_columns = emittance_day_part_columns(has_emittance);
        let door_reference_flags = match (has_door_links, enable_column_count) {
            (true, 3) => "r.header_flags",
            _ => "NULL",
        };
        let door_base_data = if has_door_links && has_records && has_record_data(connection)? {
            DOOR_BASE_DATA_COLUMN
        } else {
            "NULL"
        };
        let door_destination_name = if has_door_links {
            door_destination_name_column(connection)?
        } else {
            "NULL"
        };
        Ok(Self {
            columns: format!(
                "{REFERENCE_COLUMNS},{record_column},{light_columns},{override_column},\
                 {door_columns},{emittance_columns},{reference_enable_columns},\
                 {STATIC_FLAGS_COLUMN},{fade_column},{falloff_column},{reference_light_columns},{fade_status_column},{radius_status_column},{flicker_columns},{day_part_columns},\
                 {door_reference_flags} AS {DOOR_REFERENCE_FLAGS_ALIAS},{door_base_data} AS {DOOR_BASE_DATA_ALIAS},\
                 {door_destination_name} AS {DOOR_DESTINATION_NAME_ALIAS}"
            ),
            joins,
            parent_sql: format!("SELECT {enable_columns} FROM \"references\" WHERE id=?1"),
            has_named_room_targets,
            has_cell_data,
            land_presence_sql: land_presence_sql(connection)?,
            enable_states: EnableStateResolver::default(),
            enable_errors: HashSet::new(),
            cell_xclc_warnings: HashSet::new(),
        })
    }
}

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

pub fn load_large_references(
    connection: &Connection,
    query: &mut ReferenceQuery,
    key: CellKey,
    mut missing: usize,
) -> Result<LargeReferenceRows> {
    let CellKey::Exterior {
        worldspace_id,
        grid_x,
        grid_y,
    } = key
    else {
        color_eyre::eyre::bail!("large-reference request for interior {key:?}");
    };
    let args = params![worldspace_id, grid_x, grid_y];
    // The exterior index follows the winning placement, including persistent references.
    // STAND-IN(#913): Keep LOD when an override moves a member out of its WRLD.RNAM bucket.
    let count: usize = connection.prepare_cached(
        "SELECT count(*) FROM large_references WHERE worldspace_id=?1 AND grid_x=?2 AND grid_y=?3",
    )?.query_row(args, |row| row.get(0))?;
    let sql = format!(
        "SELECT {} FROM large_references lr JOIN \"references\" r ON r.id=lr.reference_id
         JOIN exterior_spatial x ON x.id=r.id AND x.worldspace_id=lr.worldspace_id{} \
         WHERE lr.worldspace_id=?1 AND lr.grid_x=?2 AND lr.grid_y=?3 ORDER BY lr.reference_id",
        query.columns, query.joins,
    );
    let mut references = Vec::new();
    let mut statement = connection.prepare_cached(&sql)?;
    let rows = statement.query_map(args, map_reference)?;
    for row in rows {
        let (mut reference, inputs) = match row {
            Ok(pair) => pair,
            Err(error @ rusqlite::Error::SqliteFailure(..)) => return Err(error.into()),
            Err(error) => {
                tracing::warn!(?key, %error, "malformed large-reference placement omitted");
                continue;
            }
        };
        if !large_reference_in_bucket(&reference, grid_x, grid_y) {
            continue;
        }
        match resolve_reference_enable(connection, query, reference.form_id, inputs) {
            Ok(Some(enabled)) => {
                reference.initially_enabled = enabled;
                references.push(reference);
            }
            Ok(None) => {}
            Err(error)
                if matches!(
                    error.downcast_ref::<rusqlite::Error>(),
                    Some(rusqlite::Error::SqliteFailure(..))
                ) =>
            {
                return Err(error);
            }
            Err(error) => {
                tracing::warn!(?key, %error, "malformed large-reference enable state omitted");
            }
        }
    }
    missing = missing.saturating_add(count.saturating_sub(references.len()));
    Ok(LargeReferenceRows {
        references,
        missing,
    })
}

/// The exterior placements of a worldspace whose base record's model lies in `folder`.
pub fn load_placed_models(
    connection: &Connection,
    query: &mut ReferenceQuery,
    worldspace_id: u32,
    folder: &str,
) -> Result<Vec<ReferenceRow>> {
    // The cross join fixes the order: few references pass the folder, so few look up their world.
    let sql = format!(
        "SELECT {} FROM \"references\" r CROSS JOIN exterior_spatial x ON x.id=r.id{} \
         WHERE x.worldspace_id=?1 AND r.base_form_id IN (SELECT id FROM statics \
         WHERE instr(lower(replace(model_path,'/','\\')),?2)=1)",
        query.columns, query.joins,
    );
    let rows = connection
        .prepare(&sql)?
        .query_map(params![worldspace_id, folder], map_reference)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut references = Vec::with_capacity(rows.len());
    for (mut reference, inputs) in rows {
        if let Some(enabled) =
            resolve_reference_enable(connection, query, reference.form_id, inputs)?
        {
            reference.initially_enabled = enabled;
            references.push(reference);
        }
    }
    Ok(references)
}

pub fn load_cell(
    connection: &Connection,
    query: &mut ReferenceQuery,
    generation: u64,
    key: CellKey,
) -> Result<CellPayload> {
    let cell_id: u32 = match key {
        CellKey::Exterior {
            worldspace_id,
            grid_x,
            grid_y,
        } => connection
            .query_row(
                EXTERIOR_CELL_ID_SQL,
                params![worldspace_id, grid_x, grid_y],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(NoExteriorCell {
                worldspace_id,
                grid_x,
                grid_y,
            })?,
        CellKey::Interior(cell_id) => cell_id,
    };
    let rows = match key {
        CellKey::Exterior {
            worldspace_id,
            grid_x,
            grid_y,
        } => {
            let sql = query.exterior_sql();
            let min_x = grid_x as f32 * 4096.0;
            let min_y = grid_y as f32 * 4096.0;
            connection
                .prepare_cached(&sql)?
                .query_map(
                    params![worldspace_id, min_x, min_x + 4096.0, min_y, min_y + 4096.0],
                    map_reference,
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?
        }
        CellKey::Interior(_) => {
            let sql = query.interior_sql();
            connection
                .prepare_cached(&sql)?
                .query_map([cell_id], map_reference)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        }
    };
    let named_room_targets = if matches!(key, CellKey::Interior(_)) && query.has_named_room_targets
    {
        connection
            .prepare_cached(
                "SELECT r.id FROM room_reference_rules p
                 JOIN \"references\" r ON r.id=p.reference_id AND r.cell_id=p.cell_id
                 WHERE p.cell_id=?1 AND p.assignment='target' AND p.target_ref IS NOT NULL",
            )?
            .query_map([cell_id], |row| row.get(0))?
            .collect::<rusqlite::Result<HashSet<u32>>>()?
    } else {
        HashSet::new()
    };
    let land_hide_flags = if matches!(key, CellKey::Exterior { .. }) {
        if query.has_cell_data {
            let data: Option<Vec<u8>> = connection
                .prepare_cached("SELECT data FROM cells WHERE id=?1")?
                .query_row([cell_id], |row| row.get(0))?;
            decode_cell_land_hide_flags(cell_id, data.as_deref(), &mut query.cell_xclc_warnings)
        } else {
            if query
                .cell_xclc_warnings
                .insert(CellXclcWarning::MissingDataColumn)
            {
                tracing::warn!(
                    "world database cells table has no data column; XCLC land-hide flags unavailable and hiding no terrain quadrants"
                );
            }
            0
        }
    } else {
        0
    };
    let authors_land = match (key, query.land_presence_sql) {
        (
            CellKey::Exterior {
                worldspace_id,
                grid_x,
                grid_y,
            },
            Some(sql),
        ) => connection
            .prepare_cached(sql)?
            .query_row(params![worldspace_id, grid_x, grid_y], |row| row.get(0))?,
        _ => false,
    };
    let references = resolve_reference_rows(connection, query, rows, &named_room_targets)?;
    Ok(CellPayload {
        generation,
        key,
        cell_id,
        references,
        land_hide_flags,
        authors_land,
        for_looks: Default::default(),
    })
}

/// The query that says whether a cell holds land. The `land` table has a row only for a `LAND`
/// record with heights; the `records` table also keeps the records the converter omitted (#1210).
/// The unary `+` keeps `SQLite` on the cell index.
fn land_presence_sql(connection: &Connection) -> Result<Option<&'static str>> {
    let has_both: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('land') WHERE name='cell_id')
            AND (SELECT COUNT(*) FROM pragma_table_info('records')
                 WHERE name IN ('cell_id','record_type'))=2",
        [],
        |row| row.get(0),
    )?;
    if !has_both {
        tracing::warn!(
            "world database cannot say which cells hold LAND (land.cell_id, records.cell_id or records.record_type is missing); a cell whose LAND the converter omitted counts as land-free"
        );
        return Ok(None);
    }
    Ok(Some(
        "SELECT EXISTS(
             SELECT 1 FROM cells c
             JOIN land l ON l.cell_id=c.id
             WHERE c.worldspace_id=?1 AND c.grid_x=?2 AND c.grid_y=?3
         ) OR EXISTS(
             SELECT 1 FROM cells c
             JOIN records r ON r.cell_id=c.id
             WHERE c.worldspace_id=?1 AND c.grid_x=?2 AND c.grid_y=?3 AND +r.record_type='LAND'
         )",
    ))
}

fn resolve_reference_rows(
    connection: &Connection,
    query: &mut ReferenceQuery,
    rows: Vec<(ReferenceRow, InitialEnableInputs)>,
    named_room_targets: &HashSet<u32>,
) -> Result<Vec<ReferenceRow>> {
    let mut references = Vec::with_capacity(rows.len());
    for (mut reference, inputs) in rows {
        reference.named_room_target = named_room_targets.contains(&reference.form_id);
        let enabled = resolve_reference_enable(connection, query, reference.form_id, inputs)?;
        reference.initially_enabled = enabled == Some(true);
        reference.enable_state_unresolved = enabled.is_none();
        references.push(reference);
    }
    Ok(references)
}

/// Missing or ambiguous parent data is distinct from an authored disabled state.
fn resolve_reference_enable(
    connection: &Connection,
    query: &mut ReferenceQuery,
    form_id: u32,
    inputs: InitialEnableInputs,
) -> Result<Option<bool>> {
    let state = query
        .enable_states
        .resolve(form_id, inputs, |parent| {
            connection
                .prepare_cached(&query.parent_sql)?
                .query_row([parent], |row| map_enable_inputs(row, 0))
                .optional()
        })
        .wrap_err_with(|| format!("enable state of reference {form_id:08X}"))?;
    match state {
        Ok(enabled) => Ok(Some(enabled)),
        Err(error) => {
            if query.enable_errors.insert(error) {
                tracing::warn!(
                    "reference {form_id:08X}: {error}; unresolved references will not spawn"
                );
            }
            Ok(None)
        }
    }
}

fn map_enable_inputs(
    row: &rusqlite::Row<'_>,
    start: usize,
) -> rusqlite::Result<InitialEnableInputs> {
    let parent_id: Option<u32> = row.get(start + 1)?;
    let parent_flags: Option<u32> = row.get(start + 2)?;
    if parent_id.is_some_and(|id| id != 0) && parent_flags.is_none() {
        return Err(rusqlite::Error::FromSqlConversionFailure(
            start + 2,
            rusqlite::types::Type::Null,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "enable parent has no XESP flags",
            )),
        ));
    }
    Ok(InitialEnableInputs {
        header_flags: row.get(start)?,
        parent_id,
        parent_flags: parent_flags.unwrap_or(0),
    })
}

pub fn map_reference(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(ReferenceRow, InitialEnableInputs)> {
    let base_record_type: Option<String> = row.get(18)?;
    let radius: Option<f32> = row.get(19)?;
    let light = match radius {
        Some(radius) => Some(LightRow {
            radius,
            color: [row.get(20)?, row.get(21)?, row.get(22)?],
            flags: row.get(23)?,
            radius_status: row.get(STATIC_FLAGS_INDEX + 9)?,
            flicker_period: row.get(STATIC_FLAGS_INDEX + 10)?,
            flicker_intensity_amplitude: row.get(STATIC_FLAGS_INDEX + 11)?,
            flicker_movement_amplitude: row.get(STATIC_FLAGS_INDEX + 12)?,
            reference_never_fades: row.get::<_, u32>(REFERENCE_ENABLE_START)?
                & REFERENCE_NEVER_FADES
                != 0,
            fade: row.get(STATIC_FLAGS_INDEX + 1)?,
            fade_status: row.get(STATIC_FLAGS_INDEX + 8)?,
            falloff: row.get(STATIC_FLAGS_INDEX + 2)?,
            reference_data: row
                .get::<_, Option<u32>>(STATIC_FLAGS_INDEX + 3)?
                .map(|data_size| {
                    Ok::<_, rusqlite::Error>(ReferenceLightRow {
                        data_size,
                        fov_offset: row.get(STATIC_FLAGS_INDEX + 4)?,
                        fade_offset: row.get(STATIC_FLAGS_INDEX + 5)?,
                        end_distance_cap: row.get(STATIC_FLAGS_INDEX + 6)?,
                        shadow_depth_bias: row.get(STATIC_FLAGS_INDEX + 7)?,
                    })
                })
                .transpose()?,
        }),
        None => None,
    };
    let destination_ref_id: Option<u32> = row.get(25)?;
    let door = match destination_ref_id {
        Some(destination_ref_id) => {
            // A row whose arrival point is NULL (a link the converter could not finish) is no
            // link; it must not fail the cell.
            let mut arrival = [None::<f32>; 6];
            for (slot, column) in arrival.iter_mut().zip(28..34) {
                *slot = row.get(column)?;
            }
            if arrival.iter().all(Option::is_some) {
                let value = |index: usize| arrival[index].unwrap_or_default();
                Some(DoorLinkRow {
                    destination_ref_id,
                    destination_cell_id: row.get(26)?,
                    destination_worldspace_id: row.get(27)?,
                    arrival_position: [value(0), value(1), value(2)],
                    arrival_rotation: [value(3), value(4), value(5)],
                    reference_flags: row.get(DOOR_REFERENCE_FLAGS_ALIAS)?,
                    base_flags: row
                        .get::<_, Option<Vec<u8>>>(DOOR_BASE_DATA_ALIAS)?
                        .and_then(|record| door_flags_from_record(&record)),
                    destination_name: row.get(DOOR_DESTINATION_NAME_ALIAS)?,
                })
            } else {
                tracing::debug!(
                    reference = format_args!("{:08X}", row.get::<_, u32>(0)?),
                    "door_links row has a NULL arrival position or rotation; the reference is no load door"
                );
                None
            }
        }
        None => None,
    };
    let emittance = match row.get::<_, Option<u8>>(34)? {
        Some(red) => Some([red, row.get(35)?, row.get(36)?]),
        None => None,
    };
    let emittance_day_parts = map_emittance_day_parts(row)?;
    let base_flags: Option<u32> = row.get(STATIC_FLAGS_INDEX)?;
    let enable_inputs = map_enable_inputs(row, REFERENCE_ENABLE_START)?;
    let valid_flag: Option<i32> = row.get(17)?;
    let raw_bounds = (
        row.get::<_, Option<f32>>(11)?,
        row.get::<_, Option<f32>>(12)?,
        row.get::<_, Option<f32>>(13)?,
        row.get::<_, Option<f32>>(14)?,
        row.get::<_, Option<f32>>(15)?,
        row.get::<_, Option<f32>>(16)?,
    );
    let bounds = match (valid_flag == Some(1), raw_bounds) {
        (true, (Some(min_x), Some(min_y), Some(min_z), Some(max_x), Some(max_y), Some(max_z))) => {
            Some(([min_x, min_y, min_z], [max_x, max_y, max_z]))
        }
        _ => None,
    };
    let (bounds_min, bounds_max) = bounds.unwrap_or_default();
    Ok((
        ReferenceRow {
            form_id: row.get(0)?,
            initially_enabled: true,
            enable_state_unresolved: false,
            has_multibound_override: enable_inputs.header_flags
                & shared::records::MULTIBOUND_REFERENCE_FLAG
                != 0,
            named_room_target: false,
            starts_dead: enable_inputs.header_flags & ACTOR_STARTS_DEAD != 0,
            cell_id: row.get(1)?,
            base_form_id: row.get(2)?,
            base_record_type,
            base_is_marker: base_flags.is_some_and(|flags| flags & MARKER_RECORD_FLAG != 0),
            model_path: row.get(3)?,
            position: [row.get(4)?, row.get(5)?, row.get(6)?],
            rotation: [row.get(7)?, row.get(8)?, row.get(9)?],
            scale: row.get(10)?,
            bounds_min,
            bounds_max,
            bounds_valid: bounds.is_some(),
            light,
            light_radius_override: row.get(24)?,
            door,
            emittance,
            emittance_day_parts,
        },
        enable_inputs,
    ))
}
