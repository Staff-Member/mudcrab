//! Skyrim's `CenterOnExterior` (`coe`) and `CenterOnCell` (`coc`) console commands.
//!
//! Both read the world database for the target cell, take its ground height from the cell cache, and
//! send a [`TeleportPlayer`]; [`crate::physics`] places the player and the camera, and the
//! streaming plugin loads the new area around the camera (re-centring its render origin as
//! needed). Skyrim puts the player on the cell's COC marker; the converter does not export those
//! yet, so the player lands on the cell centre instead, or, in an interior, where the first load
//! door that leads into it puts the player. An interior that no load door leads into is refused.
//!
//! The streaming planner keeps only the active space resident. A target in another space (into or
//! out of an interior, or to another worldspace) is therefore reached with a door crossing
//! ([`crate::door_crossing`]), which switches the space behind black.

use bevy::prelude::*;
use std::sync::Arc;
use world_data::tables::{Result as TableResult, WorldTables};

use crate::{
    config::EngineConfig,
    console::{AppConsoleExt, ConsoleCommand},
    door_crossing::{ALREADY_CROSSING, DoorCrossing, travel_through},
    doors::{DoorDestination, LoadDoor},
    physics::{LookIntent, TeleportPlayer},
    streaming::{ActiveSpace, RenderOrigin, StreamingWorld},
    world::{cache::CellCache, components::CELL_SIZE, database::CellKey},
};

/// Add `CenterOnExterior` and `CenterOnCell` to the console registry.
pub fn register_cell_commands(app: &mut App) {
    app.add_console_command(center_on_exterior_command())
        .add_console_command(center_on_cell_command());
}

fn center_on_exterior_command() -> ConsoleCommand {
    ConsoleCommand {
        name: "CenterOnExterior",
        short: Some("coe"),
        usage: "CenterOnExterior <x> <y>",
        help: "move the player to exterior cell x y of the current worldspace",
        handler: Box::new(|world, args| {
            let (grid_x, grid_y) = parse_grid_args(args)?;
            let (worldspace_id, tables) = open_world(world)?;
            let cell_id = find_exterior_cell(&tables, worldspace_id, grid_x, grid_y)?
                .ok_or_else(|| format!("no exterior cell at {grid_x} {grid_y}"))?;
            teleport_to_cell(world, cell_id, grid_x, grid_y, worldspace_id)?;
            Ok(format!("moved to exterior cell {grid_x} {grid_y}"))
        }),
    }
}

fn center_on_cell_command() -> ConsoleCommand {
    ConsoleCommand {
        name: "CenterOnCell",
        short: Some("coc"),
        usage: "CenterOnCell <cell editor id>",
        help: "move the player to a cell by editor id",
        handler: Box::new(|world, args| {
            let name = parse_cell_name(args)?;
            let (worldspace_id, tables) = open_world(world)?;
            let cell = find_cell_by_editor_id(&tables, name, worldspace_id)?
                .ok_or_else(|| format!("no cell named {name}"))?;
            let Some(worldspace_id) = cell.worldspace_id else {
                let destination = interior_arrival(&tables, cell.id)?.ok_or_else(|| {
                    format!("no load door leads into {name}, so it has no known place to stand")
                })?;
                travel_through(world, LoadDoor::unplaced(destination, name))?;
                return Ok(format!("moving to {name} (interior cell {:08X})", cell.id));
            };
            let (grid_x, grid_y) = cell
                .grid
                .ok_or_else(|| format!("{name} is an exterior cell with no grid position"))?;
            // Read the height from the cell streaming would load at that square, which is the
            // named cell unless the database holds two cells for it.
            let cell_id =
                find_exterior_cell(&tables, worldspace_id, grid_x, grid_y)?.unwrap_or(cell.id);
            teleport_to_cell(world, cell_id, grid_x, grid_y, worldspace_id)?;
            Ok(format!("moved to {name} (exterior cell {grid_x} {grid_y})"))
        }),
    }
}

/// `coe` takes exactly two integer grid coordinates.
pub fn parse_grid_args(args: &[&str]) -> Result<(i32, i32), String> {
    const USAGE: &str = "usage: CenterOnExterior <x> <y>";
    let [x, y] = args else {
        return Err(USAGE.to_owned());
    };
    match (x.parse::<i32>(), y.parse::<i32>()) {
        (Ok(x), Ok(y)) => Ok((x, y)),
        _ => Err(format!("{USAGE} (x and y are whole numbers)")),
    }
}

/// `coc` takes exactly one cell editor id.
pub fn parse_cell_name<'a>(args: &[&'a str]) -> Result<&'a str, String> {
    match args {
        [name] if !name.is_empty() => Ok(name),
        _ => Err("usage: CenterOnCell <cell editor id>".to_owned()),
    }
}

/// A `cells` row: interiors have no worldspace and no grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellRow {
    pub id: u32,
    pub worldspace_id: Option<u32>,
    pub grid: Option<(i32, i32)>,
}

/// The cell with this editor id, ignoring case. `cells.interior_name` holds the editor id of
/// interiors and of named exteriors alike, and is not unique: when two cells share a name, a
/// cell with a grid position in `streaming_worldspace` wins, then one in that worldspace without
/// a grid, then one that is not an exterior without a grid (no place to go), then the lowest id,
/// so the answer is stable.
pub fn find_cell_by_editor_id(
    tables: &WorldTables,
    name: &str,
    streaming_worldspace: u32,
) -> Result<Option<CellRow>, String> {
    let read = || -> TableResult<_> {
        let cells = tables.table("cells")?;
        let found = cells.read("interior_name, id, worldspace_id, grid_x, grid_y", |row| {
            if !row
                .get::<Option<&str>>(0)?
                .is_some_and(|known| known.eq_ignore_ascii_case(name))
            {
                return Ok(None);
            }
            let (x, y): (Option<i32>, Option<i32>) = (row.get(3)?, row.get(4)?);
            Ok(Some(CellRow {
                id: row.get(1)?,
                worldspace_id: row.get(2)?,
                grid: x.zip(y),
            }))
        })?;
        Ok(found.into_iter().flatten().min_by_key(|cell| {
            let here = cell.worldspace_id == Some(streaming_worldspace);
            (
                !(here && cell.grid.is_some()),
                !here,
                cell.worldspace_id.is_some() && cell.grid.is_none(),
                cell.id,
            )
        }))
    };
    read().map_err(|e| format!("world database query failed: {e}"))
}

/// The exterior cell at this grid square of this worldspace, using the streaming plugin's query.
pub fn find_exterior_cell(
    tables: &WorldTables,
    worldspace_id: u32,
    grid_x: i32,
    grid_y: i32,
) -> Result<Option<u32>, String> {
    world_data::areas::exterior_cell_id_at(tables, worldspace_id, grid_x, grid_y)
        .map_err(|e| format!("world database query failed: {e}"))
}

/// Where the player arrives in this interior: the arrival point of a load door that leads into it,
/// the door with the lowest id for a stable answer.
pub fn interior_arrival(
    tables: &WorldTables,
    cell_id: u32,
) -> Result<Option<DoorDestination>, String> {
    let read = || -> TableResult<_> {
        let links = tables.table("door_links")?;
        let mut first: Option<(u32, _)> = None;
        for row in links.rows_where("destination_cell_id", cell_id)? {
            let door: u32 = row.get("ref_id")?;
            if first.is_none_or(|(known, _)| door < known) {
                first = Some((door, row));
            }
        }
        let Some((_, row)) = first else {
            return Ok(None);
        };
        Ok(Some(DoorDestination::interior(
            cell_id,
            row.get("destination_ref_id")?,
            [row.get("pos_x")?, row.get("pos_y")?, row.get("pos_z")?],
            [row.get("rot_x")?, row.get("rot_y")?, row.get("rot_z")?],
        )))
    };
    read().map_err(|e| format!("world database query failed: {e}"))
}

/// The worldspace the player is in, or left to enter an interior, and the world database.
fn open_world(world: &World) -> Result<(u32, Arc<WorldTables>), String> {
    let config = world
        .get_resource::<EngineConfig>()
        .ok_or("no world is loaded in this run")?;
    let path = config.assets_dir.join("skyrim_world.db");
    let tables = world_data::tables::open(&path)
        .map_err(|e| format!("cannot open {}: {e:#}", path.display()))?;
    let configured = config.worldspace_id;
    let worldspace_id = world
        .get_resource::<ActiveSpace>()
        .map_or(configured, |space| space.exterior_worldspace(configured));
    Ok((worldspace_id, tables))
}

/// Render-space feet position for the centre of grid square `grid` at `ground`.
pub fn cell_centre_feet(grid: (i32, i32), origin: IVec2, ground: f32) -> Vec3 {
    let dx = i64::from(grid.0) - i64::from(origin.x);
    let dy = i64::from(grid.1) - i64::from(origin.y);
    Vec3::new(
        (dx as f32 + 0.5) * CELL_SIZE,
        ground,
        -(dy as f32 + 0.5) * CELL_SIZE,
    )
}

/// How far above the terrain sample the feet land, the same clearance the start position uses,
/// so a walking capsule does not start inside the ground. The destination's static collision is
/// not loaded yet when the teleport runs, so there is nothing to search for a free spot against.
pub const LANDING_CLEARANCE: f32 = 16.0;

/// The teleport itself, kept apart so it can be swapped for another way of placing the player.
/// A cell with no terrain in the cache is refused rather than guessed at: worldspaces sit
/// thousands of units above or below 0, so a made-up height can drop the player under the world.
/// The landing point is relative to the render origin of the space the planner is streaming, so a
/// player in another space goes there with a door crossing instead. So does one who goes to a cell
/// that is not loaded: the loading then runs behind the black screen, without the per-frame limits
/// that keep play smooth, and the player does not stand in an empty world meanwhile.
fn teleport_to_cell(
    world: &mut World,
    cell_id: u32,
    grid_x: i32,
    grid_y: i32,
    worldspace_id: u32,
) -> Result<(), String> {
    // The crossing would still end at its own door after the player has moved.
    if world
        .get_resource::<DoorCrossing>()
        .is_some_and(DoorCrossing::is_active)
    {
        return Err(ALREADY_CROSSING.to_owned());
    }
    let space = *world
        .get_resource::<ActiveSpace>()
        .ok_or("no world is streaming in this run")?;
    let origin = world
        .get_resource::<RenderOrigin>()
        .ok_or("no world is streaming in this run")?
        .0;
    let ground = world
        .get_resource::<CellCache>()
        .and_then(|cache| cache.centre_height(cell_id))
        .ok_or_else(|| format!("cell {grid_x} {grid_y} has no terrain height to stand on"))?;
    let configured = world
        .get_resource::<EngineConfig>()
        .map_or(worldspace_id, |config| config.worldspace_id);
    let loaded = world
        .get_resource::<StreamingWorld>()
        .is_none_or(|streaming| {
            streaming.is_resident(CellKey::Exterior {
                worldspace_id,
                grid_x,
                grid_y,
            })
        });
    let yaw = world
        .get_resource::<LookIntent>()
        .map_or(0.0, |look| look.yaw);
    if space.interior.is_some() || space.exterior_worldspace(configured) != worldspace_id || !loaded
    {
        let centre = |square: i32| (square as f32 + 0.5) * CELL_SIZE;
        let destination = DoorDestination::open_ground(
            worldspace_id,
            [centre(grid_x), centre(grid_y), ground + LANDING_CLEARANCE],
            // The game turns clockwise around its up axis, the engine counter-clockwise.
            -yaw,
        );
        return travel_through(world, LoadDoor::unplaced(destination, "the outdoors"));
    }
    let Some(mut teleports) = world.get_resource_mut::<Messages<TeleportPlayer>>() else {
        return Err("no player to move in this run".to_owned());
    };
    teleports.write(TeleportPlayer {
        position: cell_centre_feet((grid_x, grid_y), origin, ground + LANDING_CLEARANCE),
        sampled_ground_y: Some(ground),
        yaw,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        console::{ConsoleState, execute_line},
        physics::headless,
        sky::CameraSpace,
        world::components::StreamingCamera,
    };
    use rusqlite::Connection;

    fn database() -> tempfile::TempDir {
        let directory = tempfile::tempdir().unwrap();
        let connection = Connection::open(directory.path().join("skyrim_world.db")).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE cells(id INTEGER PRIMARY KEY,worldspace_id INTEGER,grid_x INTEGER,grid_y INTEGER,interior_name TEXT);
                 -- EXTERIOR_CELL_ID_SQL LEFT JOINs `land` (rows only break ties), so it must exist.
                 CREATE TABLE land(cell_id INTEGER PRIMARY KEY);
                 INSERT INTO cells VALUES(1,60,4,-12,'Riverwood');
                 INSERT INTO cells VALUES(2,60,5,-12,NULL);
                 INSERT INTO cells VALUES(3,NULL,NULL,NULL,'WhiterunBanneredMare');
                 INSERT INTO cells VALUES(4,61,0,0,'OtherWorldCell');
                 -- A second Riverwood in another worldspace, with a lower id: the streaming
                 -- worldspace's cell must still win.
                 INSERT INTO cells VALUES(0,61,7,7,'Riverwood');
                 -- An exterior with no terrain in the cell cache, and one with no grid.
                 INSERT INTO cells VALUES(5,60,6,-12,'NoLand');
                 INSERT INTO cells VALUES(6,60,NULL,NULL,'NoGrid');
                 -- A name shared by a gridless cell of the streaming worldspace (lower id) and its
                 -- real exterior: the one with a grid must win.
                 INSERT INTO cells VALUES(7,60,NULL,NULL,'SharedName');
                 INSERT INTO cells VALUES(8,60,9,9,'SharedName');
                 -- An interior with two load doors into it, and the door back out.
                 INSERT INTO cells VALUES(9,NULL,NULL,NULL,'RiverwoodTrader');
                 CREATE TABLE door_links(ref_id INTEGER PRIMARY KEY, destination_ref_id INTEGER NOT NULL,
                     pos_x REAL NOT NULL, pos_y REAL NOT NULL, pos_z REAL NOT NULL,
                     rot_x REAL NOT NULL, rot_y REAL NOT NULL, rot_z REAL NOT NULL,
                     destination_cell_id INTEGER NOT NULL, destination_worldspace_id INTEGER);
                 INSERT INTO door_links VALUES(21,30,7,7,7,0,0,0,9,NULL);
                 INSERT INTO door_links VALUES(20,30,10,20,30,0,0,1.5,9,NULL);
                 INSERT INTO door_links VALUES(30,20,1,2,3,0,0,0,1,60);",
            )
            .unwrap();
        directory
    }

    fn connection(directory: &tempfile::TempDir) -> Connection {
        Connection::open(directory.path().join("skyrim_world.db")).unwrap()
    }

    #[test]
    fn coe_arguments_need_two_whole_numbers() {
        assert_eq!(parse_grid_args(&["4", "-12"]), Ok((4, -12)));
        for bad in [
            &[][..],
            &["1"],
            &["1", "2", "3"],
            &["a", "2"],
            &["1", "2.5"],
            &[""],
        ] {
            assert!(
                parse_grid_args(bad).unwrap_err().contains("usage"),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn coc_takes_exactly_one_name() {
        assert_eq!(parse_cell_name(&["Riverwood"]), Ok("Riverwood"));
        assert!(parse_cell_name(&[]).is_err());
        for bad in [&[][..], &[""], &["a", "b"]] {
            assert!(
                parse_cell_name(bad).unwrap_err().contains("usage"),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn editor_id_lookup_ignores_case_and_reports_unknown_names() {
        let directory = database();
        let connection = connection(&directory);
        let row = find_cell_by_editor_id(&crate::test_tables(&connection), "rIvErWoOd", 60)
            .unwrap()
            .unwrap();
        assert_eq!(
            row,
            CellRow {
                id: 1,
                worldspace_id: Some(60),
                grid: Some((4, -12))
            }
        );
        assert_eq!(
            find_cell_by_editor_id(&crate::test_tables(&connection), "riverwood", 61)
                .unwrap()
                .map(|row| row.id),
            Some(0),
            "the other worldspace's Riverwood when that one streams"
        );
        assert_eq!(
            find_cell_by_editor_id(&crate::test_tables(&connection), "Nowhere", 60).unwrap(),
            None
        );
        assert_eq!(
            find_exterior_cell(&crate::test_tables(&connection), 60, 5, -12).unwrap(),
            Some(2)
        );
        assert_eq!(
            find_exterior_cell(&crate::test_tables(&connection), 60, 99, 99).unwrap(),
            None
        );
    }

    #[test]
    fn a_shared_name_prefers_the_streaming_worldspaces_cell_with_a_grid() {
        let directory = database();
        let connection = connection(&directory);
        let row = find_cell_by_editor_id(&crate::test_tables(&connection), "SharedName", 60)
            .unwrap()
            .unwrap();
        assert_eq!(
            row.id, 8,
            "the gridded exterior, not the lower-id gridless row"
        );
        assert_eq!(row.grid, Some((9, 9)));
    }

    #[test]
    fn an_interior_is_entered_where_its_lowest_load_door_leads() {
        let directory = database();
        let connection = connection(&directory);
        let arrival = interior_arrival(&crate::test_tables(&connection), 9)
            .unwrap()
            .unwrap();
        assert_eq!(arrival.destination_ref_id, 30);
        assert_eq!(arrival.interior_cell_id, Some(9));
        assert_eq!(arrival.worldspace_id, None);
        assert_eq!(arrival.arrival_position, [10.0, 20.0, 30.0]);
        assert_eq!(arrival.arrival_rotation, [0.0, 0.0, 1.5]);
        assert_eq!(
            interior_arrival(&crate::test_tables(&connection), 3).unwrap(),
            None
        );
    }

    /// Expected values are written out from the engine's convention: the origin cell's centre is
    /// (2048, ground, -2048) (`setup_world`'s start position) and +grid_y runs towards -z.
    #[test]
    fn cell_centre_is_half_a_cell_in_from_the_corner_relative_to_the_origin() {
        for (grid, origin, ground, expected) in [
            (
                (0, 0),
                IVec2::new(0, 0),
                7.0,
                Vec3::new(2048.0, 7.0, -2048.0),
            ),
            (
                (0, 1),
                IVec2::new(0, 0),
                0.0,
                Vec3::new(2048.0, 0.0, -6144.0),
            ),
            (
                (1, 0),
                IVec2::new(0, 0),
                0.0,
                Vec3::new(6144.0, 0.0, -2048.0),
            ),
            (
                (-1, -1),
                IVec2::new(0, 0),
                0.0,
                Vec3::new(-2048.0, 0.0, 2048.0),
            ),
            (
                (4, -12),
                IVec2::new(4, -12),
                123.0,
                Vec3::new(2048.0, 123.0, -2048.0),
            ),
            (
                (6, -10),
                IVec2::new(4, -12),
                123.0,
                Vec3::new(10240.0, 123.0, -10240.0),
            ),
            (
                (2, -13),
                IVec2::new(4, -12),
                -5.5,
                Vec3::new(-6144.0, -5.5, 2048.0),
            ),
        ] {
            assert_eq!(
                cell_centre_feet(grid, origin, ground),
                expected,
                "grid {grid:?} origin {origin:?}"
            );
        }
    }

    /// A cell cache with flat terrain for cells 1 (height 0) and 2 (height 100); cell 5 has none.
    fn cell_cache(directory: &tempfile::TempDir) -> CellCache {
        let path = directory.path().join("cell_cache.rkyv");
        let land = |cell_id, height| shared::CachedLand {
            cell_id,
            width: 3,
            height: 3,
            heights: vec![height; 9],
            normals: vec![0; 27],
            vertex_colors: vec![255; 27],
            layers: vec![],
            water_height: None,
            water_type_form_id: None,
        };
        let source = shared::CellCache {
            version: shared::CELL_CACHE_VERSION,
            cells: vec![land(1, 0.0), land(2, 100.0), land(8, 50.0)],
        };
        let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&source).unwrap();
        std::fs::write(&path, bytes).unwrap();
        CellCache::open(&path).unwrap()
    }

    fn command_app(directory: &tempfile::TempDir) -> App {
        let assets_dir = directory.path().to_owned();
        let cache = cell_cache(directory);
        let mut app = headless::fixture_app_with(|app| {
            app.insert_resource(cache)
                .insert_resource(EngineConfig {
                    assets_dir,
                    worldspace_id: 60,
                    ..default()
                })
                .insert_resource(RenderOrigin(IVec2::new(4, -12)))
                .init_resource::<ActiveSpace>()
                .init_resource::<CameraSpace>()
                .init_resource::<DoorCrossing>()
                .init_resource::<ConsoleState>();
            register_cell_commands(app);
        });
        app.update();
        app
    }

    fn scrollback(app: &App) -> String {
        app.world().resource::<ConsoleState>().scrollback.join("\n")
    }

    fn camera_position(app: &mut App) -> Vec3 {
        let mut query = app
            .world_mut()
            .query_filtered::<&Transform, With<StreamingCamera>>();
        query.single(app.world()).unwrap().translation
    }

    #[test]
    fn help_lists_both_commands_with_their_short_forms() {
        let directory = database();
        let app = command_app(&directory);
        let text = app
            .world()
            .resource::<crate::console::ConsoleRegistry>()
            .help_text(None);
        assert!(text.contains("CenterOnExterior <x> <y> [coe]"), "{text}");
        assert!(
            text.contains("CenterOnCell <cell editor id> [coc]"),
            "{text}"
        );
    }

    #[test]
    fn coe_moves_the_camera_to_the_cell_centre_and_bad_input_moves_nothing() {
        let directory = database();
        let mut app = command_app(&directory);
        let before = camera_position(&mut app);
        for line in [
            "coe",
            "coe 1",
            "coe a b",
            "coe 99 99",
            "coc",
            "coc ",
            "coc Nowhere",
            "coc WhiterunBanneredMare",
            "coc OtherWorldCell",
            "coc NoGrid",
            "coe 6 -12",
            "coc NoLand",
        ] {
            execute_line(app.world_mut(), line);
        }
        app.update();
        assert_eq!(camera_position(&mut app), before);
        let text = scrollback(&app);
        assert_eq!(text.matches("error:").count(), 12, "{text}");
        assert!(
            text.contains("no load door leads into WhiterunBanneredMare"),
            "{text}"
        );
        assert_eq!(
            text.matches("cell 6 -12 has no terrain height").count(),
            2,
            "{text}"
        );

        execute_line(app.world_mut(), "COE 5 -12");
        app.update();
        // Feet at (6144, 100 + 16, -2048) in the render space around origin (4, -12): the
        // terrain sample plus the landing clearance. The camera sits 50.4 (capsule centre) +
        // 68.1 (eye height) above them.
        let at = camera_position(&mut app);
        let camera = Vec3::new(6144.0, 234.5, -2048.0);
        assert!((at - camera).length() < 1e-2, "{at:?} vs {camera:?}");

        execute_line(app.world_mut(), "coc riverwood");
        app.update();
        let at = camera_position(&mut app);
        let camera = Vec3::new(2048.0, 134.5, -2048.0);
        assert!((at - camera).length() < 1e-2, "{at:?} vs {camera:?}");
    }

    fn target(app: &App) -> Option<(ActiveSpace, Vec3, Option<IVec2>)> {
        app.world().resource::<DoorCrossing>().target_for_test()
    }

    #[test]
    fn coc_goes_into_an_interior_through_a_door_crossing() {
        let directory = database();
        let mut app = command_app(&directory);
        let before = camera_position(&mut app);
        execute_line(app.world_mut(), "coc riverwoodtrader");
        let inside = ActiveSpace {
            worldspace_id: Some(60),
            interior: Some(9),
        };
        assert_eq!(
            target(&app),
            Some((inside, Vec3::new(10.0, 30.0, -20.0), None))
        );
        assert_eq!(
            camera_position(&mut app),
            before,
            "nothing moves before black"
        );
        // A second move cannot start until the first has ended.
        execute_line(app.world_mut(), "coc riverwoodtrader");
        assert!(scrollback(&app).contains("already on the way"));
    }

    /// As a saved game does it.
    #[test]
    fn the_place_of_the_player_leads_back_to_where_they_stand() {
        let directory = database();
        let mut app = command_app(&directory);
        for interior in [None, Some(9)] {
            app.insert_resource(DoorCrossing::default());
            app.insert_resource(ActiveSpace {
                worldspace_id: Some(61),
                interior,
            });
            let world = app.world_mut();
            let mut cameras = world.query_filtered::<&mut Transform, With<StreamingCamera>>();
            let mut camera = cameras.single_mut(world).unwrap();
            camera.rotation = Quat::from_rotation_y(0.7);
            let eye = camera.translation;
            let place = crate::door_crossing::player_destination(world).unwrap();
            // The player goes elsewhere before the game is loaded.
            let elsewhere = ActiveSpace {
                worldspace_id: Some(60),
                interior: None,
            };
            world.insert_resource(elsewhere);
            travel_through(world, LoadDoor::unplaced(place, "")).unwrap();
            let (space, feet, origin) = target(&app).unwrap();
            assert_eq!((space.worldspace_id, space.interior), (Some(61), interior));
            let tuning = app.world().resource::<crate::physics::MovementTuning>();
            let (_, back) = crate::physics::body_and_camera_for_feet(tuning, feet);
            let now = app.world().resource::<RenderOrigin>().0;
            let moved = origin.map_or(IVec2::ZERO, |origin| origin - now).as_vec2();
            let back = back + Vec3::new(moved.x, 0.0, -moved.y) * CELL_SIZE;
            assert!((back - eye).length() < 0.1, "{interior:?}: {back} {eye}");
            let crossing = app.world().resource::<DoorCrossing>();
            let yaw = crossing.target_yaw_for_test().unwrap();
            assert!((yaw - 0.7).abs() < 1e-3, "{yaw}");
        }
    }

    /// Also when the cell is loaded and the player could be put there at once.
    #[test]
    fn coe_waits_for_a_crossing_to_end() {
        let directory = database();
        let mut app = command_app(&directory);
        execute_line(app.world_mut(), "coc riverwoodtrader");
        let before = (target(&app), camera_position(&mut app));
        execute_line(app.world_mut(), "coe 5 -12");
        assert!(scrollback(&app).contains("already on the way"));
        app.update();
        assert_eq!((target(&app), camera_position(&mut app)), before);
    }

    /// The planner keeps only the active space resident, so a move out of an interior switches the
    /// space instead of teleporting into empty air.
    #[test]
    fn coc_and_coe_leave_an_interior_through_a_door_crossing() {
        for (line, grid, ground) in [
            ("coe 5 -12", IVec2::new(5, -12), 100.0),
            ("coc riverwood", IVec2::new(4, -12), 0.0),
        ] {
            let directory = database();
            let mut app = command_app(&directory);
            app.insert_resource(ActiveSpace {
                worldspace_id: Some(60),
                interior: Some(3),
            });
            execute_line(app.world_mut(), line);
            let outside = ActiveSpace {
                worldspace_id: Some(60),
                interior: None,
            };
            let feet = Vec3::new(2048.0, ground + LANDING_CLEARANCE, -2048.0);
            assert_eq!(target(&app), Some((outside, feet, Some(grid))), "{line}");
        }
    }

    /// An unloaded cell of the same worldspace loads behind the black screen, and the player keeps
    /// looking the same way.
    #[test]
    fn coe_goes_to_a_cell_that_is_not_loaded_through_a_door_crossing() {
        let directory = database();
        let mut app = command_app(&directory);
        app.init_resource::<StreamingWorld>();
        app.world_mut().resource_mut::<LookIntent>().yaw = 0.75;
        execute_line(app.world_mut(), "coe 5 -12");
        let here = ActiveSpace {
            worldspace_id: Some(60),
            interior: None,
        };
        let feet = Vec3::new(2048.0, 100.0 + LANDING_CLEARANCE, -2048.0);
        assert_eq!(target(&app), Some((here, feet, Some(IVec2::new(5, -12)))));
        let yaw = app
            .world()
            .resource::<DoorCrossing>()
            .target_yaw_for_test()
            .unwrap();
        assert!((yaw - 0.75).abs() < 1e-4, "{yaw}");
    }

    /// `coe` counts squares in the worldspace the player is in. `coc` prefers that worldspace and
    /// crosses over to another one when only that has the cell.
    #[test]
    fn cells_are_looked_up_in_the_players_worldspace_first() {
        let directory = database();
        let mut app = command_app(&directory);
        app.insert_resource(ActiveSpace {
            worldspace_id: Some(61),
            interior: None,
        });
        execute_line(app.world_mut(), "coe 5 -12");
        assert!(scrollback(&app).contains("no exterior cell at 5 -12"));
        assert_eq!(target(&app), None);
        execute_line(app.world_mut(), "coc SharedName");
        let other = ActiveSpace {
            worldspace_id: Some(60),
            interior: None,
        };
        let feet = Vec3::new(2048.0, 50.0 + LANDING_CLEARANCE, -2048.0);
        assert_eq!(target(&app), Some((other, feet, Some(IVec2::new(9, 9)))));
    }

    #[derive(Resource)]
    struct QueuedCommand(Option<&'static str>);

    fn execute_queued_command(world: &mut World) {
        if let Some(command) = world.resource_mut::<QueuedCommand>().0.take() {
            execute_line(world, command);
        }
    }

    fn streaming_command_app(directory: &tempfile::TempDir, with_player: bool) -> App {
        use crate::{
            physics::{MoveMode, PhysicsFixturePlugin},
            profiling::ProfilingState,
            render::{TerrainMaterial, WaterMaterial, WaterReflectionTexture},
            streaming::StreamingPlugin,
            world::database::{AssetCatalog, WorldDatabase},
        };
        use bevy::{mesh::MeshPlugin, time::TimeUpdateStrategy};
        use std::time::Duration;

        let path = directory.path().join("skyrim_world.db");
        connection(directory)
            .execute_batch(&format!(
                "CREATE TABLE schema_info(version INTEGER NOT NULL);
                 INSERT INTO schema_info VALUES({});",
                shared::WORLD_DATABASE_SCHEMA_VERSION
            ))
            .unwrap();
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            TransformPlugin,
            bevy::input::InputPlugin,
            AssetPlugin::default(),
            MeshPlugin,
            MaterialPlugin::<StandardMaterial>::default(),
        ))
        .init_asset::<Image>()
        .init_asset::<WorldAsset>()
        .init_asset::<TerrainMaterial>()
        .init_asset::<WaterMaterial>()
        .init_resource::<AssetCatalog>()
        .init_resource::<crate::world::actor_catalog::ActorCatalog>()
        .init_resource::<ProfilingState>()
        .init_resource::<ConsoleState>()
        .insert_resource(WaterReflectionTexture(Handle::default()))
        .insert_resource(WorldDatabase::open(&path).unwrap())
        .insert_resource(cell_cache(directory))
        .insert_resource(EngineConfig {
            assets_dir: directory.path().to_owned(),
            worldspace_id: 60,
            // No asset loads are needed to exercise the real streaming/rebase schedule.
            stream_radius: -1,
            ..default()
        })
        .insert_resource(RenderOrigin(IVec2::new(4, -12)))
        .insert_resource(MoveMode::Noclip)
        .insert_resource(QueuedCommand(None))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(
            1.0 / 60.0,
        )))
        .init_resource::<crate::visual_profile::VisualProfile>()
        // Match app::run: streaming is registered before the player controls.
        .add_plugins(StreamingPlugin)
        .add_systems(PreUpdate, execute_queued_command);
        if with_player {
            app.add_plugins(PhysicsFixturePlugin);
            register_cell_commands(&mut app);
        } else {
            app.world_mut()
                .spawn((Transform::default(), StreamingCamera));
        }
        app.finish();
        app.update();
        app
    }

    #[test]
    fn console_teleport_keeps_the_requested_world_cell_when_the_origin_rebases() {
        let directory = database();
        let mut app = streaming_command_app(&directory, true);

        // This is reachable when the preceding frame's controls run after rebasing.
        let mut camera = app
            .world_mut()
            .query_filtered::<&mut Transform, With<StreamingCamera>>();
        camera.single_mut(app.world_mut()).unwrap().translation =
            Vec3::new(2.25 * CELL_SIZE, 200.0, 0.0);
        // A loaded cell: the player goes there at once, not through the black screen.
        let root = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<StreamingWorld>()
            .set_resident_for_test(
                CellKey::Exterior {
                    worldspace_id: 60,
                    grid_x: 5,
                    grid_y: -12,
                },
                root,
            );
        app.world_mut().resource_mut::<QueuedCommand>().0 = Some("coe 5 -12");
        app.update();

        let origin = app.world().resource::<RenderOrigin>().0;
        let local = camera_position(&mut app);
        let world_position = local
            + Vec3::new(
                origin.x as f32 * CELL_SIZE,
                0.0,
                -origin.y as f32 * CELL_SIZE,
            );
        let expected = Vec3::new(5.5 * CELL_SIZE, 234.5, 11.5 * CELL_SIZE);
        assert!(
            (world_position - expected).length() < 1e-2,
            "requested cell 5 -12, got {world_position:?} around origin {origin:?}"
        );
        assert_eq!(origin, IVec2::new(5, -12));
        assert!(
            app.world()
                .resource::<crate::streaming::StreamingMetrics>()
                .origin_rebases
                > 0
        );
    }

    #[test]
    fn streaming_rebases_when_the_player_controls_set_is_empty() {
        let directory = database();
        let mut app = streaming_command_app(&directory, false);
        let mut camera = app
            .world_mut()
            .query_filtered::<&mut Transform, With<StreamingCamera>>();
        camera.single_mut(app.world_mut()).unwrap().translation =
            Vec3::new(2.25 * CELL_SIZE, 200.0, 0.0);
        app.update();
        assert_eq!(app.world().resource::<RenderOrigin>().0, IVec2::new(6, -12));
        assert_eq!(
            camera_position(&mut app),
            Vec3::new(0.25 * CELL_SIZE, 200.0, 0.0)
        );
    }
}
