//! A walled city as its outside world shows it.
//!
//! A walled city is a world of its own behind a loading screen. The world around it only holds
//! rough stand-ins for the houses. Both worlds use the same coordinates, so the real buildings fit
//! in place of the stand-ins. They are for looks only: nobody lives there, no door opens, and the
//! gate keeps its loading screen.

use super::{
    CellKey, CellPayload, LargeReferenceRows, NoExteriorCell, ReferenceRow,
    large_reference_in_bucket,
};
use color_eyre::Result;
use std::collections::{BTreeSet, HashMap, HashSet};
use world_data::{
    cells::Cells,
    tables::{Result as TableResult, WorldTables},
};

/// The city worlds that were compared with the world around them, and the folder that holds the
/// stand-ins. Only names with `LOD` in them are stand-ins.
const CITIES: [(&str, &str); 1] = [("WhiterunWorld", "architecture\\whiterun\\")];
/// Two placements of one model closer than this are the same object, placed in both worlds.
const SAME_PLACE: f32 = 48.0;
/// The city walls below the folder of a city.
const WALLS: &str = "wrcitywalls\\";
/// A wall of the city and its outside copy stand on the same spot, but the copy can be this much
/// lower or higher (up to 183 units in `skyrim_world.db`).
const WALL_COPY_HEIGHT: f32 = 300.0;
/// How far the city's side of a gate steps towards the city, in game units. The gate of Whiterun is
/// two models on one spot, and most stones of one lie exactly where the other has stones, moss or
/// dirt. Both would show in turns. The city lies east, so after this step the outside model is in
/// front on the faces that look outside, and the city's on those that look into the city. The small
/// steps north and up part the faces that look along the wall, and the tops.
const GATE_STEP: [f32; 3] = [2.0, 0.7, 1.0];

/// The city inside each world, with the folder of its stand-ins.
pub(super) type Cities = HashMap<u32, (u32, &'static str)>;

fn read(tables: &WorldTables) -> TableResult<Cities> {
    let mut cities = Cities::new();
    // The small databases of some tests have no worlds.
    let Some(worlds) = tables
        .optional("worldspaces")
        .filter(|worlds| worlds.has_column("editor_id") && worlds.has_column("parent_world"))
    else {
        return Ok(cities);
    };
    for row in worlds.rows() {
        let name: Option<&str> = row.get("editor_id")?;
        let Some(&(_, folder)) = CITIES.iter().find(|(city, _)| name == Some(*city)) else {
            continue;
        };
        if let Some(outside) = row.get("parent_world")? {
            cities.insert(outside, (row.get("id")?, folder));
        }
    }
    Ok(cities)
}

/// The cities of a world, or none when it cannot say.
pub(super) fn read_or_none(tables: std::result::Result<&WorldTables, &str>) -> Cities {
    // silent-ok: every cell request reports files that do not open.
    let Ok(tables) = tables else {
        return Cities::new();
    };
    read(tables).unwrap_or_else(|error| {
        bevy::log::warn!("the cities keep their stand-ins outside: {error}");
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
pub(super) fn show(outside: &mut CellPayload, cities: &Cities, reader: &mut Cells) {
    let Some(square) = square(outside.key, cities) else {
        return;
    };
    match reader.cell(outside.generation, square.inside) {
        Ok(inside) => {
            outside.for_looks = replace(
                &mut outside.references,
                inside.references,
                square.folder,
                square.outside_world,
            );
        }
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
    reader: &mut Cells,
) -> Result<LargeReferenceRows> {
    let own = reader.large_references(key, omissions)?;
    let (Some(square), CellKey::Exterior { grid_x, grid_y, .. }) = (square(key, cities), key)
    else {
        return Ok(own);
    };
    let city = reader.large_references(square.inside, 0)?;
    if city.references.is_empty()
        // Without a stand-in or a wall there is nothing that the city could take away.
        && !own
            .references
            .iter()
            .any(|row| is_stand_in(row, square.folder) || is_wall(row, square.folder))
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

/// [`large_references`] of every outside cell that a city changes. A cell can end up with none.
pub(super) fn all_large_references(
    cities: &Cities,
    tables: &WorldTables,
    reader: &mut Cells,
) -> Vec<(CellKey, Vec<ReferenceRow>)> {
    let mut changed = Vec::new();
    for (&outside, &(city, _)) in cities {
        let squares = match squares_of(tables, city) {
            Ok(squares) => squares,
            Err(error) => {
                bevy::log::warn!("the city {city:08X} has no list of squares: {error}");
                continue;
            }
        };
        for (grid_x, grid_y) in squares {
            let key = CellKey::Exterior {
                worldspace_id: outside,
                grid_x,
                grid_y,
            };
            match large_references(key, 0, cities, reader) {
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

/// The squares that have to change from stand-ins to the real city at the same moment: a stand-in
/// of one covers pieces of the real city in the others. Half a castle would be seen otherwise.
/// The terraces do not count: they reach over a whole district, and a part of one is no gap.
pub(super) fn squares_that_change_together(
    shown: &[(CellKey, Vec<ReferenceRow>)],
    cities: &Cities,
    reader: &mut Cells,
) -> Vec<Vec<CellKey>> {
    let mut groups: Vec<Vec<CellKey>> = Vec::new();
    for &(key, _) in shown {
        let Some(square) = square(key, cities) else {
            continue;
        };
        let own = match reader.large_references(key, 0) {
            Ok(own) => own,
            Err(error) => {
                bevy::log::warn!(?key, "the stand-ins here are unknown: {error:#}");
                continue;
            }
        };
        let stand_ins: Vec<_> = own
            .references
            .iter()
            .filter(|row| is_stand_in(row, square.folder) && !is_ground(row, square.folder))
            .collect();
        let covered = shown.iter().filter(|(other, rows)| {
            *other != key
                && rows.iter().any(|row| {
                    path_in(row, square.folder).is_some()
                        && stand_ins.iter().any(|stand_in| covers(stand_in, row))
                })
        });
        let mut group: Vec<_> = covered.map(|(other, _)| *other).collect();
        if group.is_empty() {
            continue;
        }
        group.push(key);
        groups.retain(|known| {
            let apart = known.iter().all(|key| !group.contains(key));
            if !apart {
                let new: Vec<_> = known
                    .iter()
                    .filter(|key| !group.contains(key))
                    .copied()
                    .collect();
                group.extend(new);
            }
            apart
        });
        groups.push(group);
    }
    groups
}

/// Whether an object stands within the ground plan of a model.
fn covers(model: &ReferenceRow, object: &ReferenceRow) -> bool {
    let [x, y] = [0, 1].map(|axis| object.position[axis] - model.position[axis]);
    let (sin, cos) = model.rotation[2].sin_cos();
    let inside = |at: f32, axis: usize| {
        (model.bounds_min[axis]..=model.bounds_max[axis]).contains(&(at / model.scale))
    };
    model.bounds_valid && inside(x * cos - y * sin, 0) && inside(x * sin + y * cos, 1)
}

fn squares_of(tables: &WorldTables, city: u32) -> TableResult<BTreeSet<(i32, i32)>> {
    let mut squares = BTreeSet::new();
    for cell in tables.table("cells")?.rows_where("worldspace_id", city)? {
        if let (Some(x), Some(y)) = (cell.get("grid_x")?, cell.get("grid_y")?) {
            squares.insert((x, y));
        }
    }
    Ok(squares)
}

/// Puts the objects of the city among those outside, and returns the FormIDs it added.
fn replace(
    outside: &mut Vec<ReferenceRow>,
    city: Vec<ReferenceRow>,
    folder: &str,
    worldspace_id: u32,
) -> HashSet<u32> {
    // The outside copy of a wall is often a little lower than the wall. With both drawn, their
    // stones show through each other and swap as the camera moves, so the wall of the city wins.
    outside.retain(|copy| {
        !is_wall(copy, folder)
            || city.iter().any(|wall| is_exact_copy(copy, wall))
            || !city.iter().any(|wall| {
                is_wall(wall, folder) && can_be_drawn(wall) && is_moved_copy(copy, wall)
            })
    });
    let real: Vec<_> = city
        .into_iter()
        .filter(|row| {
            !outside
                .iter()
                .any(|other| can_be_drawn(other) && same_object(row, other))
        })
        .filter_map(|row| for_looks(row, worldspace_id))
        .map(|mut row| {
            let gate = outside
                .iter()
                .any(|other| can_be_drawn(other) && are_two_sides(&row, other, folder));
            if gate {
                for (place, step) in row.position.iter_mut().zip(GATE_STEP) {
                    *place += step;
                }
            }
            row
        })
        .collect();
    let added = real.iter().map(|row| row.form_id).collect();
    if !real.is_empty() {
        outside.retain(|row| !is_stand_in(row, folder));
        outside.extend(real);
    }
    added
}

/// The lower-case path of a model below the folder of the city.
fn path_in(row: &ReferenceRow, folder: &str) -> Option<String> {
    let path = row.model_path.as_deref()?;
    let path = path.to_ascii_lowercase().replace('/', "\\");
    path.strip_prefix(folder).map(str::to_owned)
}

fn is_wall(row: &ReferenceRow, folder: &str) -> bool {
    path_in(row, folder).is_some_and(|path| path.starts_with(WALLS))
}

fn is_exact_copy(copy: &ReferenceRow, wall: &ReferenceRow) -> bool {
    copy.base_form_id == wall.base_form_id && offsets(copy, wall).iter().all(|d| *d < 1.0)
}

/// A wall on the same spot at another height. Two different models at exactly the same place are
/// not copies: the two sides of the main gate belong together.
fn is_moved_copy(copy: &ReferenceRow, wall: &ReferenceRow) -> bool {
    let [x, y, z] = offsets(copy, wall);
    x < SAME_PLACE && y < SAME_PLACE && z < WALL_COPY_HEIGHT && [x, y, z].iter().any(|d| *d >= 1.0)
}

/// Two different wall models at exactly the same place: the two sides of a gate.
fn are_two_sides(row: &ReferenceRow, other: &ReferenceRow, folder: &str) -> bool {
    row.base_form_id != other.base_form_id
        && is_wall(row, folder)
        && is_wall(other, folder)
        && offsets(row, other).iter().all(|d| *d < 1.0)
}

fn offsets(a: &ReferenceRow, b: &ReferenceRow) -> [f32; 3] {
    std::array::from_fn(|axis| (a.position[axis] - b.position[axis]).abs())
}

/// The terraces that a district of the city stands on.
fn is_ground(row: &ReferenceRow, folder: &str) -> bool {
    path_in(row, folder).is_some_and(|path| path.starts_with("wrterrain\\"))
}

fn is_stand_in(row: &ReferenceRow, folder: &str) -> bool {
    path_in(row, folder).is_some_and(|path| {
        path.rsplit('\\')
            .next()
            // The glow of the castle's windows fits the real castle, which has none of its own.
            .is_some_and(|file| file.contains("lod") && !file.contains("glow"))
    })
}

fn same_object(row: &ReferenceRow, other: &ReferenceRow) -> bool {
    row.base_form_id == other.base_form_id && offsets(row, other).iter().all(|d| *d < SAME_PLACE)
}

fn can_be_drawn(row: &ReferenceRow) -> bool {
    row.initially_enabled && !row.enable_state_unresolved && !row.base_is_marker
}

/// The object without anything to use, or `None` for one that is not part of the view.
fn for_looks(mut row: ReferenceRow, worldspace_id: u32) -> Option<ReferenceRow> {
    if !can_be_drawn(&row) {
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
    fn a_disabled_object_outside_does_not_take_the_place_of_the_real_one() {
        let folder = CITIES[0].1;
        let path = "Architecture\\WhiteRun\\WRCityWalls\\WRWallTower01.nif";
        let tower = |form_id, enabled| {
            let mut row = row(form_id, "STAT", path, 0.0);
            row.base_form_id = 50;
            row.initially_enabled = enabled;
            row
        };
        let drawn = |outside_on, city_on| {
            let mut outside = vec![tower(1, outside_on)];
            let copies = replace(&mut outside, vec![tower(11, city_on)], folder, 60);
            outside.retain(can_be_drawn);
            let rows = outside
                .iter()
                .map(|row| (row.form_id, copies.contains(&row.form_id)));
            rows.collect::<Vec<_>>()
        };
        assert_eq!(drawn(true, true), [(1, false)]);
        assert_eq!(drawn(false, true), [(11, true)]);
        assert_eq!(drawn(true, false), [(1, false)]);
    }

    #[test]
    fn a_wall_replaces_its_copy_at_another_height() {
        let folder = CITIES[0].1;
        let wall = |form_id, base, file: &str, x, z| {
            let path = format!("Architecture\\WhiteRun\\WRCityWalls\\{file}.nif");
            let mut row = row(form_id, "STAT", &path, x);
            row.base_form_id = base;
            row.position[2] = z;
            row
        };
        let mut outside = vec![
            wall(1, 50, "WRWallCap01", 0.0, -175.0),
            wall(2, 51, "WRWallStrUp128", 500.0, -183.0),
            wall(3, 52, "WRWallTower01", 1000.0, 0.0),
            wall(4, 53, "WRWallMainGate01EXT", 2000.0, 0.0),
            wall(5, 50, "WRWallCap01", 3000.0, 0.0),
        ];
        let city = vec![
            wall(11, 50, "WRWallCap01", 2.0, 0.0),
            wall(12, 54, "WRWallStr01", 501.0, 0.0),
            wall(13, 52, "WRWallTower01", 1000.0, 0.0),
            wall(14, 55, "WRWallMainGate01", 2000.0, 0.0),
        ];
        replace(&mut outside, city, folder, 60);
        let ids: Vec<_> = outside.iter().map(|row| row.form_id).collect();
        assert_eq!(ids, [3, 4, 5, 11, 12, 14]);
        // The two sides of the gate stand on one spot. Only the city's makes a small step.
        let place = |id| {
            outside
                .iter()
                .find(|row| row.form_id == id)
                .unwrap()
                .position
        };
        assert_eq!(place(4), [2000.0, 0.0, 0.0]);
        assert_eq!(place(14), [2002.0, 0.7, 1.0]);
        assert_eq!(place(12), [501.0, 0.0, 0.0]);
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
        rusqlite::Connection::open(&path)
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
    fn a_stand_in_covers_what_stands_on_its_turned_ground_plan() {
        let mut castle = row(1, "STAT", "castleLOD.nif", 1000.0);
        castle.bounds_valid = true;
        castle.bounds_min = [-100.0, -10.0, 0.0];
        castle.bounds_max = [100.0, 10.0, 0.0];
        let at = |x: f32, y: f32| {
            let mut tower = row(2, "STAT", "tower.nif", x);
            tower.position[1] = y;
            tower
        };
        assert!(covers(&castle, &at(1090.0, 0.0)));
        assert!(!covers(&castle, &at(1000.0, 90.0)));
        castle.rotation[2] = std::f32::consts::FRAC_PI_2;
        assert!(!covers(&castle, &at(1090.0, 0.0)));
        assert!(covers(&castle, &at(1000.0, 90.0)));
    }

    #[test]
    fn squares_under_one_stand_in_change_together() {
        let folder = tempfile::tempdir().unwrap();
        let path = database(folder.path());
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "UPDATE statics SET bounds_min_x=-2000, bounds_max_x=6000, bounds_min_y=-2000,
                    bounds_max_y=2000 WHERE id=1;
                 INSERT INTO cells VALUES (14, 61, 3, -3);
                 INSERT INTO \"references\" VALUES (25,14,2,12500,-12200,50,0,0,0,1);
                 INSERT INTO exterior_spatial VALUES
                    (25,12500,12500,-12200,-12200,50,50,14,61);
                 INSERT INTO large_references VALUES (61,3,-3,25);",
            )
            .unwrap();
        let mut reader = Cells::open(&path, Default::default()).unwrap();
        let tables = world_data::tables::open(&path).unwrap();
        let cities = read_or_none(Ok(&tables));
        let shown = all_large_references(&cities, &tables, &mut reader);
        let groups = squares_that_change_together(&shown, &cities, &mut reader);
        assert_eq!(groups.len(), 1);
        let mut squares: Vec<_> = groups[0]
            .iter()
            .map(|key| match key {
                CellKey::Exterior { grid_x, grid_y, .. } => (*grid_x, *grid_y),
                CellKey::Interior(_) => unreachable!(),
            })
            .collect();
        squares.sort_unstable();
        assert_eq!(squares, [(2, -3), (3, -3)]);

        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "UPDATE statics SET model_path='Architecture\\Whiterun\\WRTerrain\\TerraceLOD.nif'
                 WHERE id=1;",
            )
            .unwrap();
        let mut reader = Cells::open(&path, Default::default()).unwrap();
        let shown = all_large_references(&cities, &tables, &mut reader);
        assert!(squares_that_change_together(&shown, &cities, &mut reader).is_empty());
    }

    #[test]
    fn a_wall_that_the_city_replaces_is_no_large_reference() {
        let folder = tempfile::tempdir().unwrap();
        let path = database(folder.path());
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "UPDATE statics SET model_path='Architecture\\Whiterun\\WRCityWalls\\WRWall01.nif' WHERE id=3;
                 UPDATE \"references\" SET pos_z=-125 WHERE id=31;
                 DELETE FROM large_references WHERE reference_id<>31;",
            )
            .unwrap();
        let mut reader = Cells::open(&path, Default::default()).unwrap();
        let tables = world_data::tables::open(&path).unwrap();
        let cities = read_or_none(Ok(&tables));
        let key = CellKey::Exterior {
            worldspace_id: 60,
            grid_x: 2,
            grid_y: -3,
        };
        let own = reader.large_references(key, 0).unwrap();
        assert_eq!(own.references.len(), 1);
        let shown = large_references(key, 0, &cities, &mut reader).unwrap();
        assert!(shown.references.is_empty());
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
            assert_eq!(world_data::packed::Areas::open(&path).is_ok(), packed);
            let mut reader = Cells::open(&path, Default::default()).unwrap();
            let tables = world_data::tables::open(&path).unwrap();
            let cities = read_or_none(Ok(&tables));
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
            let all = all_large_references(&cities, &tables, &mut reader);
            let (filled, emptied): (Vec<_>, Vec<_>) =
                all.iter().partition(|(_, rows)| !rows.is_empty());
            assert_eq!(filled.len(), 1);
            assert_eq!((filled[0].0, ids(&filled[0].1)), (key, vec![21, 31]));
            assert!(emptied.iter().all(|(other, _)| *other != key));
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
