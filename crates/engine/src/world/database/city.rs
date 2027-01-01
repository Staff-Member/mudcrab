//! A walled city as its outside world shows it.
//!
//! A walled city is a world of its own behind a loading screen. The world around it only holds
//! rough stand-ins for the houses. Both worlds use the same coordinates, so the real buildings fit
//! in place of the stand-ins. They are for looks only: nobody lives there, no door opens, and the
//! gate keeps its loading screen.

use super::{CellKey, CellPayload, NoExteriorCell, ReferenceRow};
use color_eyre::Result;
use rusqlite::{Connection, OptionalExtension as _};
use std::collections::HashMap;

/// The city worlds that were compared with the world around them, and the folder that holds the
/// stand-ins. Only names with `LOD` in them are stand-ins.
const CITIES: [(&str, &str); 1] = [("WhiterunWorld", "architecture\\whiterun\\")];
/// Two placements of one model closer than this are the same object, placed in both worlds.
const SAME_PLACE: f32 = 48.0;

/// The city inside each world, with the folder of its stand-ins.
pub(super) type Cities = HashMap<u32, (u32, &'static str)>;

pub(super) fn read(connection: &Connection) -> Result<Cities> {
    let known: bool = connection.query_row(
        "SELECT COUNT(*)=3 FROM pragma_table_info('worldspaces') \
         WHERE name IN ('id','editor_id','parent_world')",
        [],
        |row| row.get(0),
    )?;
    let mut cities = Cities::new();
    // The small databases of some tests have no worlds.
    if !known {
        return Ok(cities);
    }
    for (name, folder) in CITIES {
        let city = connection
            .query_row(
                "SELECT parent_world,id FROM worldspaces \
                 WHERE editor_id=?1 AND parent_world IS NOT NULL",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((outside, city)) = city {
            cities.insert(outside, (city, folder));
        }
    }
    Ok(cities)
}

/// Puts the real city into an outside cell, in place of its stand-ins. `load` reads another cell.
pub(super) fn show(
    outside: &mut CellPayload,
    cities: &Cities,
    load: impl FnOnce(CellKey) -> Result<CellPayload>,
) {
    let CellKey::Exterior {
        worldspace_id,
        grid_x,
        grid_y,
    } = outside.key
    else {
        return;
    };
    let Some(&(city, folder)) = cities.get(&worldspace_id) else {
        return;
    };
    let key = CellKey::Exterior {
        worldspace_id: city,
        grid_x,
        grid_y,
    };
    match load(key) {
        Ok(inside) => replace(
            &mut outside.references,
            inside.references,
            folder,
            worldspace_id,
        ),
        // The city has no ground here.
        Err(error) if error.downcast_ref::<NoExteriorCell>().is_some() => {}
        Err(error) => bevy::log::warn!(?key, "the city keeps its stand-ins here: {error:#}"),
    }
}

fn replace(
    outside: &mut Vec<ReferenceRow>,
    city: Vec<ReferenceRow>,
    folder: &str,
    worldspace_id: u32,
) {
    let real: Vec<_> = city
        .into_iter()
        .filter(|row| !outside.iter().any(|other| same_object(row, other)))
        .filter_map(|row| for_looks(row, worldspace_id))
        .collect();
    if !real.is_empty() {
        outside.retain(|row| !is_stand_in(row, folder));
        outside.extend(real);
    }
}

fn is_stand_in(row: &ReferenceRow, folder: &str) -> bool {
    row.model_path.as_deref().is_some_and(|path| {
        let path = path.to_ascii_lowercase().replace('/', "\\");
        path.strip_prefix(folder)
            .and_then(|rest| rest.rsplit('\\').next())
            .is_some_and(|file| file.contains("lod"))
    })
}

fn same_object(row: &ReferenceRow, other: &ReferenceRow) -> bool {
    row.base_form_id == other.base_form_id
        && row
            .position
            .iter()
            .zip(other.position)
            .all(|(a, b)| (a - b).abs() < SAME_PLACE)
}

/// The object without anything to use, or `None` for one that is not part of the view.
fn for_looks(mut row: ReferenceRow, worldspace_id: u32) -> Option<ReferenceRow> {
    if !row.initially_enabled || row.enable_state_unresolved || row.base_is_marker {
        return None;
    }
    // The outside has its own copy of the gate.
    if row
        .door
        .as_ref()
        .is_some_and(|door| door.destination_worldspace_id == Some(worldspace_id))
    {
        return None;
    }
    match row.base_record_type.as_deref()? {
        "LIGH" => {}
        _ if row.model_path.is_none() => return None,
        "STAT" | "MSTT" | "TREE" => {}
        "ACTI" | "CONT" | "DOOR" | "FLOR" | "FURN" => row.base_record_type = Some("STAT".into()),
        _ => return None,
    }
    row.door = None;
    Some(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::database::DoorLinkRow;

    fn row(form_id: u32, kind: &str, model: &str, x: f32) -> ReferenceRow {
        ReferenceRow {
            form_id,
            initially_enabled: true,
            base_form_id: form_id,
            base_record_type: Some(kind.into()),
            model_path: Some(model.into()),
            position: [x, 0.0, 0.0],
            scale: 1.0,
            enable_state_unresolved: false,
            has_multibound_override: false,
            named_room_target: false,
            starts_dead: false,
            cell_id: 0,
            base_is_marker: false,
            rotation: [0.0; 3],
            bounds_min: [0.0; 3],
            bounds_max: [0.0; 3],
            bounds_valid: false,
            light: None,
            light_radius_override: None,
            emittance: None,
            emittance_day_parts: None,
            door: None,
        }
    }

    fn door(mut row: ReferenceRow, destination_worldspace_id: Option<u32>) -> ReferenceRow {
        row.door = Some(DoorLinkRow {
            destination_ref_id: 1,
            destination_cell_id: None,
            destination_worldspace_id,
            arrival_position: [0.0; 3],
            arrival_rotation: [0.0; 3],
            reference_flags: None,
            base_flags: None,
            destination_name: None,
        });
        row
    }

    #[test]
    fn the_real_city_replaces_its_stand_ins_and_nothing_else() {
        let folder = CITIES[0].1;
        let mut outside = vec![
            row(
                1,
                "STAT",
                "Architecture\\WhiteRun\\WRBuildings\\WRHouse01LOD.nif",
                10.0,
            ),
            row(
                2,
                "STAT",
                "Architecture\\WhiteRun\\WRCityWalls\\WRWallStr01.nif",
                500.0,
            ),
            row(3, "STAT", "Landscape\\Rocks\\RockLOD.nif", 900.0),
        ];
        let mut same_wall = row(12, "STAT", "Architecture\\WhiteRun\\WRWallStr01.nif", 510.0);
        same_wall.base_form_id = 2;
        let mut ruined = row(18, "STAT", "ruin.nif", 50.0);
        ruined.initially_enabled = false;
        let city = vec![
            row(
                11,
                "STAT",
                "Architecture\\WhiteRun\\WRBuildings\\WRHouse01.nif",
                10.0,
            ),
            same_wall,
            door(row(13, "DOOR", "house door.nif", 20.0), None),
            door(row(14, "DOOR", "gate.nif", 30.0), Some(60)),
            row(15, "NPC_", "person.nif", 40.0),
            row(16, "MISC", "cup.nif", 41.0),
            row(17, "FURN", "bench.nif", 42.0),
            ruined,
        ];
        replace(&mut outside, city, folder, 60);
        let shown: Vec<_> = outside.iter().map(|row| row.form_id).collect();
        assert_eq!(shown, [2, 3, 11, 13, 17]);
        assert!(outside.iter().all(|row| row.door.is_none()));
        assert!(
            outside
                .iter()
                .all(|row| row.base_record_type.as_deref() == Some("STAT"))
        );
    }
}
