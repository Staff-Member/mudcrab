//! Optional, source-versioned occluder facts. Unsupported ownership and state never hide meshes.

use super::{PortalSide, RoomGraph, assignment::master_side, occlusion::Occluder};
use std::collections::HashMap;
use world_data::tables::{Error, Result, Row, WorldTables};

fn supported(tables: &WorldTables) -> Result<bool> {
    let needed = [
        "room_occluders",
        "room_occluder_links",
        "room_graph_stats",
        "room_graph_cells",
    ];
    if !needed.iter().all(|name| tables.has_table(name)) {
        return Ok(false);
    }
    let stats = tables.table("room_graph_stats")?;
    for wanted in ["occlusion_version", "occlusion_links_verified"] {
        let is_one = |row: Row<'_>| matches!(row.get::<Option<i64>>("value"), Ok(Some(1)));
        if !stats.rows_where("name", wanted)?.any(is_one) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A roomless interior can still have a source-verified occluder graph.
pub(super) fn has_occluders(tables: &WorldTables, cell: u32) -> Result<bool> {
    if !supported(tables)? {
        return Ok(false);
    }
    let occluders = tables.table("room_occluders")?;
    Ok(occluders.rows_where("cell_id", cell)?.next().is_some())
}

/// Retail renders both members of isolated one-way and reciprocal pairs. Record each
/// authored edge at both endpoints so a disabled or missing peer also disables its neighbor.
fn plane_neighbors(tables: &WorldTables) -> Result<HashMap<u32, Option<u32>>> {
    let links = tables.table("room_occluder_links")?;
    let verified_column = links.has_column("single_target_verified");
    let mut neighbors = HashMap::new();
    for row in links.rows() {
        let (a, b): (u32, u32) = (row.get("ref_id")?, row.get("linked_ref")?);
        let verified = verified_column
            && row.get::<Option<i64>>("single_target_verified")? == Some(1)
            && row
                .get::<Option<i64>>("link_index")?
                .is_some_and(|index| (0..=3).contains(&index));
        for (id, neighbor) in [(a, b), (b, a)] {
            let candidate = (verified && a != b).then_some(neighbor);
            neighbors
                .entry(id)
                .and_modify(|old| {
                    if *old != candidate {
                        *old = None;
                    }
                })
                .or_insert(candidate);
        }
    }
    Ok(neighbors)
}

pub(super) fn load(
    tables: &WorldTables,
    cell: u32,
    graph: &RoomGraph,
    room_index: &HashMap<u32, usize>,
) -> Result<Vec<Occluder>> {
    if !supported(tables)? || !graph.supports_unbounded {
        return Ok(Vec::new());
    }
    let Some(authored) = &graph.authored else {
        return Ok(Vec::new());
    };
    if !authored.complete || authored.masters.iter().any(Option::is_none) {
        return Ok(Vec::new());
    }
    let neighbors = plane_neighbors(tables)?;
    let rules = tables.optional("room_reference_rules");
    let read = |row: Row<'_>| -> Result<_> {
        let (id, target): (u32, Option<u32>) = (row.get("ref_id")?, row.get("target_ref")?);
        let mut verified_target = false;
        if let (Some(target), Some(rules)) = (target, &rules) {
            for rule in rules.rows_where("reference_id", id)? {
                verified_target |= rule.get::<Option<u32>>("cell_id")? == Some(cell)
                    && rule.get::<Option<&str>>("assignment")? == Some("target")
                    && rule.get::<Option<u32>>("target_ref")? == Some(target);
            }
        }
        Ok((
            id,
            row.get::<u32>("shape")?,
            [row.get("pos_x")?, row.get("pos_y")?, row.get("pos_z")?],
            [row.get("rot_x")?, row.get("rot_y")?, row.get("rot_z")?],
            [row.get("half_x")?, row.get("half_y")?, row.get("half_z")?],
            row.get::<f32>("scale")?,
            row.get::<u32>("header_flags")?,
            row.get::<bool>("has_enable_parent")?,
            row.get::<bool>("has_links")?,
            target,
            verified_target,
        ))
    };
    let mut rows: Vec<_> = tables
        .table("room_occluders")?
        .rows_where("cell_id", cell)?
        .collect();
    rows.sort_by_key(|row| row.get::<u32>("ref_id").ok()); // silent-ok: `read` reports it.
    let mut occluders = Vec::new();
    let mut unusable_rows = 0usize;
    for row in rows {
        let (
            id,
            shape,
            position,
            rotation,
            half,
            scale,
            flags,
            parent,
            links,
            target,
            verified_target,
        ) = match read(row) {
            Ok(values) => values,
            Err(Error::Value { .. }) => {
                unusable_rows += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        // Retail kept isolated authored XORD pairs as separate render planes.
        if flags & (0x800 | 0x20 | shared::records::MULTIBOUND_REFERENCE_FLAG) != 0
            || parent
            || ((links || neighbors.contains_key(&id))
                && (shape != 3 || neighbors.get(&id).copied().flatten().is_none()))
            || (target.is_some() && (shape != 3 || !verified_target))
        {
            continue;
        }
        let Some(mut occluder) = Occluder::from_creation(
            id,
            shape,
            position,
            rotation,
            half,
            scale,
            PortalSide::Unknown,
        ) else {
            unusable_rows += 1;
            continue;
        };
        // Native occlusion-shape assignment tests its translation before portal sharing. More
        // than one master would require reproducing native handle/hash iteration order.
        occluder.owner = match graph.rooms_containing(occluder.center).as_slice() {
            [] if target.is_none() => PortalSide::Unbounded,
            [room]
                if target.is_none_or(|id| {
                    master_side(id, room_index, &authored.masters) == PortalSide::Room(*room)
                }) =>
            {
                PortalSide::Room(*room)
            }
            _ => continue,
        };
        occluders.push(occluder);
    }
    if !neighbors.is_empty() {
        let owners: HashMap<_, _> = occluders
            .iter()
            .filter(|o| neighbors.contains_key(&o.ref_id))
            .map(|o| (o.ref_id, o.owner))
            .collect();
        occluders.retain(|o| match neighbors.get(&o.ref_id) {
            None => true,
            Some(Some(peer)) => {
                neighbors.get(peer) == Some(&Some(o.ref_id)) && owners.get(peer) == Some(&o.owner)
            }
            Some(None) => false,
        });
    }
    if unusable_rows > 0 {
        tracing::warn!(cell_id = %format_args!("{cell:08X}"), unusable_rows, "skipped unusable occluder rows");
    }
    Ok(occluders)
}
