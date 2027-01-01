//! A walled city as its outside world shows it.
//!
//! A walled city is a world of its own behind a loading screen. The world around it only holds
//! rough stand-ins for the houses. Both worlds use the same coordinates, so the real buildings fit
//! in place of the stand-ins. They are for looks only: nobody lives there, no door opens, and the
//! gate keeps its loading screen.

use super::{
    CellKey, CellPayload, CellReader, LargeReferenceRows, NoExteriorCell, ReferenceRow,
    large_reference_in_bucket,
};
use color_eyre::Result;
use rusqlite::{Connection, OptionalExtension as _};
use std::collections::{HashMap, HashSet};

/// The city worlds that were compared with the world around them, and the folder that holds the
/// stand-ins. Only names with `LOD` in them are stand-ins.
const CITIES: [(&str, &str); 1] = [("WhiterunWorld", "architecture\\whiterun\\")];
/// Two placements of one model closer than this are the same object, placed in both worlds.
const SAME_PLACE: f32 = 48.0;

/// The city inside each world, with the folder of its stand-ins.
pub(super) type Cities = HashMap<u32, (u32, &'static str)>;

fn read(connection: &Connection) -> Result<Cities> {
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

/// The cities of a database, or none when it cannot say.
pub(super) fn read_or_none(connection: std::result::Result<&Connection, &str>) -> Cities {
    // silent-ok: every cell request reports a database that does not open.
    let Ok(connection) = connection else {
        return Cities::new();
    };
    read(connection).unwrap_or_else(|error| {
        bevy::log::warn!("the cities keep their stand-ins outside: {error:#}");
        Cities::new()
    })
}

/// The square of the city that lies inside an outside one.
struct Square {
    outside_world: u32,
    inside: CellKey,
    folder: &'static str,
}

fn square(key: CellKey, cities: &Cities) -> Option<Square> {
    let CellKey::Exterior {
        worldspace_id,
        grid_x,
        grid_y,
    } = key
    else {
        return None;
    };
    let &(city, folder) = cities.get(&worldspace_id)?;
    Some(Square {
        outside_world: worldspace_id,
        inside: CellKey::Exterior {
            worldspace_id: city,
            grid_x,
            grid_y,
        },
        folder,
    })
}

/// Puts the real city into an outside cell, in place of its stand-ins.
pub(super) fn show(outside: &mut CellPayload, cities: &Cities, reader: &mut CellReader) {
    let Some(square) = square(outside.key, cities) else {
        return;
    };
    match reader.cell(outside.generation, square.inside) {
        Ok(inside) => replace(
            &mut outside.references,
            inside.references,
            square.folder,
            square.outside_world,
        ),
        // The city has no ground here.
        Err(error) if error.downcast_ref::<NoExteriorCell>().is_some() => {}
        Err(error) => {
            bevy::log::warn!(key = ?square.inside, "the city keeps its stand-ins here: {error:#}");
        }
    }
}

/// The large references of an outside cell that shows the real city: its own without the
/// stand-ins, and those of the city. They are always a part of what [`show`] puts into the cell.
pub(super) fn large_references(
    key: CellKey,
    omissions: usize,
    cities: &Cities,
    reader: &mut CellReader,
) -> Result<LargeReferenceRows> {
    let own = reader.large_references(key, omissions)?;
    let (Some(square), CellKey::Exterior { grid_x, grid_y, .. }) = (square(key, cities), key)
    else {
        return Ok(own);
    };
    let city = reader.large_references(square.inside, 0)?;
    if city.references.is_empty()
        && !own
            .references
            .iter()
            .any(|row| is_stand_in(row, square.folder))
    {
        return Ok(own);
    }
    let large: HashSet<u32> = own
        .references
        .iter()
        .chain(&city.references)
        .map(|row| row.form_id)
        .collect();
    let mut cell = reader.cell(0, key)?;
    show(&mut cell, cities, reader);
    cell.references.retain(|row| {
        large.contains(&row.form_id) && large_reference_in_bucket(row, grid_x, grid_y)
    });
    Ok(LargeReferenceRows {
        references: cell.references,
        missing: own.missing,
    })
}

/// [`large_references`] of every outside cell that a city changes.
pub(super) fn all_large_references(
    cities: &Cities,
    reader: &mut CellReader,
) -> Vec<(CellKey, Vec<ReferenceRow>)> {
    let mut changed = Vec::new();
    for (&outside, &(city, _)) in cities {
        let squares = match reader
            .connection()
            .map(|connection| squares_of(connection, city))
        {
            Ok(Ok(squares)) => squares,
            Ok(Err(error)) => {
                bevy::log::warn!("the city {city:08X} has no list of squares: {error:#}");
                continue;
            }
            // silent-ok: every cell request reports a database that does not open.
            Err(_) => continue,
        };
        for (grid_x, grid_y) in squares {
            let key = CellKey::Exterior {
                worldspace_id: outside,
                grid_x,
                grid_y,
            };
            match large_references(key, 0, cities, reader) {
                Ok(rows) if rows.references.is_empty() => {}
                Ok(rows) => changed.push((key, rows.references)),
                // A square of the city without ground outside.
                Err(error) if error.downcast_ref::<NoExteriorCell>().is_some() => {}
                Err(error) => {
                    bevy::log::warn!(
                        ?key,
                        "the large references of the city are unknown: {error:#}"
                    );
                }
            }
        }
    }
    changed
}

fn squares_of(connection: &Connection, city: u32) -> Result<Vec<(i32, i32)>> {
    let squares = connection
        .prepare(
            "SELECT DISTINCT grid_x,grid_y FROM cells
             WHERE worldspace_id=?1 AND grid_x IS NOT NULL AND grid_y IS NOT NULL",
        )?
        .query_map([city], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(squares)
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
            // The glow of the castle's windows fits the real castle, which has none of its own.
            .is_some_and(|file| file.contains("lod") && !file.contains("glow"))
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
            row(
                4,
                "STAT",
                "Architecture\\WhiteRun\\WRLODWindowGlow01.nif",
                20.0,
            ),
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
        assert_eq!(shown, [2, 3, 4, 11, 13, 17]);
        assert!(outside.iter().all(|row| row.door.is_none()));
        assert!(
            outside
                .iter()
                .all(|row| row.base_record_type.as_deref() == Some("STAT"))
        );
    }

    /// Square 2,-3 of a world (60) and of the city in it (61): a stand-in, a house and its door, a
    /// wall placed in both, and the gate that leads out.
    fn database(folder: &std::path::Path) -> std::path::PathBuf {
        let path = folder.join("skyrim_world.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE worldspaces (id INTEGER PRIMARY KEY, editor_id TEXT, parent_world INTEGER);
                 INSERT INTO worldspaces VALUES (60, 'Tamriel', NULL), (61, 'WhiterunWorld', 60);
                 CREATE TABLE cells (id INTEGER PRIMARY KEY, worldspace_id INTEGER, grid_x INTEGER,
                    grid_y INTEGER);
                 INSERT INTO cells VALUES (10, 60, 2, -3), (11, 61, 2, -3), (12, 60, 3, -3),
                    (13, 61, 9, 9);
                 CREATE TABLE land (cell_id INTEGER);
                 CREATE TABLE records (form_id INTEGER PRIMARY KEY, record_type TEXT, cell_id INTEGER);
                 INSERT INTO records VALUES (1,'STAT',NULL), (2,'STAT',NULL), (3,'STAT',NULL),
                    (4,'DOOR',NULL);
                 CREATE TABLE statics (id INTEGER PRIMARY KEY, model_path TEXT, flags INTEGER,
                    bounds_min_x REAL, bounds_min_y REAL, bounds_min_z REAL,
                    bounds_max_x REAL, bounds_max_y REAL, bounds_max_z REAL, bounds_valid INTEGER);
                 INSERT INTO statics VALUES
                    (1,'Architecture\\Whiterun\\House01LOD.nif',0,-1,-1,0,1,1,9,1),
                    (2,'Architecture\\Whiterun\\House01.nif',0,-1,-1,0,1,1,9,1),
                    (3,'Architecture\\Whiterun\\Wall01.nif',0,-1,-1,0,1,1,9,1),
                    (4,'Architecture\\Whiterun\\Door01.nif',0,-1,-1,0,1,1,9,1);
                 CREATE TABLE door_links (ref_id INTEGER, destination_ref_id INTEGER,
                    destination_cell_id INTEGER, destination_worldspace_id INTEGER,
                    pos_x REAL, pos_y REAL, pos_z REAL, rot_x REAL, rot_y REAL, rot_z REAL);
                 INSERT INTO door_links VALUES (23,90,99,NULL,1,2,3,0,0,0),(24,91,NULL,60,1,2,3,0,0,0);
                 CREATE TABLE \"references\" (id INTEGER PRIMARY KEY, cell_id INTEGER, base_form_id INTEGER,
                    pos_x REAL, pos_y REAL, pos_z REAL, rot_x REAL, rot_y REAL, rot_z REAL, scale REAL);
                 INSERT INTO \"references\" VALUES
                    (30,10,1,8200,-12200,50,0,0,0,1), (31,10,3,8900,-12200,50,0,0,0,1),
                    (21,11,2,8200,-12200,50,0,0,0,1), (22,11,3,8901,-12200,50,0,0,0,1),
                    (23,11,4,8210,-12200,50,0,0,0,1), (24,11,4,8950,-12200,50,0,0,0,1);
                 CREATE VIRTUAL TABLE exterior_spatial USING rtree(id,minX,maxX,minY,maxY,minZ,maxZ,
                    +cell_id,+worldspace_id);
                 INSERT INTO exterior_spatial SELECT r.id,pos_x,pos_x,pos_y,pos_y,pos_z,pos_z,c.id,
                    c.worldspace_id FROM \"references\" r JOIN cells c ON c.id=r.cell_id;
                 CREATE TABLE large_references(worldspace_id,grid_x,grid_y,reference_id);
                 INSERT INTO large_references VALUES (60,2,-3,30),(60,2,-3,31),(61,2,-3,21),(61,2,-3,22);",
            )
            .unwrap();
        path
    }

    #[test]
    fn a_cell_and_its_large_references_agree_on_the_real_city() {
        let folder = tempfile::tempdir().unwrap();
        let path = database(folder.path());
        for packed in [false, true] {
            if packed {
                let file = path.with_file_name(world_data::packed::FILE_NAME);
                world_data::packed::write(&path, &file).unwrap();
            }
            let mut reader = CellReader::open(&path, Default::default());
            assert_eq!(reader.areas.is_ok(), packed);
            let cities = read_or_none(reader.connection());
            let key = CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 2,
                grid_y: -3,
            };
            let ids = |rows: &[ReferenceRow]| {
                let mut ids: Vec<_> = rows.iter().map(|row| row.form_id).collect();
                ids.sort_unstable();
                ids
            };
            let mut cell = reader.cell(7, key).unwrap();
            assert_eq!(ids(&cell.references), [30, 31]);
            show(&mut cell, &cities, &mut reader);
            assert_eq!(ids(&cell.references), [21, 23, 31]);
            let large = large_references(key, 0, &cities, &mut reader).unwrap();
            assert_eq!((ids(&large.references), large.missing), (vec![21, 31], 0));
            let all = all_large_references(&cities, &mut reader);
            assert_eq!(all.len(), 1);
            assert_eq!((all[0].0, ids(&all[0].1)), (key, vec![21, 31]));
            // Beside the city nothing changes.
            let beside = CellKey::Exterior {
                worldspace_id: 60,
                grid_x: 3,
                grid_y: -3,
            };
            let mut cell = reader.cell(7, beside).unwrap();
            show(&mut cell, &cities, &mut reader);
            assert!(cell.references.is_empty());
        }
    }
}
