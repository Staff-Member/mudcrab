//! People and animals live by the daily routines of the game: where they are and the ways they go.
//!
//! A thread reads the routines from the game's own files and keeps a list of where everybody should
//! be at this hour. A cell that loads gets its people from that list, so a trader stands at the
//! market although she was placed in her home. Whoever is loaded when the hour comes walks there.
//!
//! Not done yet: doors, chairs, beds and tools, moving about within a place, patrols, routines that
//! a quest gives to somebody, and people who arrive in a place that is loaded already.

mod planner;

use crate::{
    actor_behavior::Lives,
    actor_drive::ActorDrive,
    conditions::Moment,
    config::EngineConfig,
    movement_speeds::ActorMovementSpeeds,
    streaming::{RenderOrigin, creation_to_bevy},
    sun::{GameClock, is_frozen_run},
    world::components::{CELL_SIZE, FormId, StreamedCellRoot, StreamingCamera},
};
use bevy::prelude::*;
use color_eyre::eyre::{Result, eyre};
use crossbeam_channel::{Receiver, Sender, unbounded};
use game_files::detection;
use planner::{Errand, Planner, Space, Stand, Table, put};
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};
use world_data::areas::CellPayload;

/// Real seconds between two looks at the clock. At the usual speed of time these are three minutes
/// of the game.
const LOOK: f32 = 9.0;
/// Whoever stands this close to their place is there.
const THERE: f32 = 48.0;
/// How near a corner of the way has to be before the next one counts.
const AT_CORNER: f32 = 12.0;
/// Radians per second.
const TURN: f32 = 5.0;
/// Somebody who leaves for another place may vanish this far from the player.
const OUT_OF_SIGHT: f32 = 2_500.0;

enum Ask {
    Table {
        moment: Box<Moment>,
        hour: f64,
        days: f64,
    },
    Way {
        actor: Entity,
        from: Stand,
        to: Stand,
    },
}

enum Tell {
    Table(Table),
    Way {
        actor: Entity,
        to: Stand,
        way: Option<Vec<[f32; 3]>>,
    },
}

/// Where everybody should be, as far as the planner has said.
#[derive(Resource)]
pub struct Routines {
    asks: Sender<Ask>,
    tells: Receiver<Tell>,
    table: Option<Arc<Table>>,
    waits: bool,
    /// Real seconds until the next look at the clock.
    next_look: f32,
    /// Everybody who is in the world now.
    present: HashSet<u32>,
}

/// What somebody is about.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
struct Doing(Errand);

/// A way, in the space of the parent of the actor.
#[derive(Component)]
struct Walking {
    way: Vec<Vec3>,
    next: usize,
    heading: Option<Quat>,
}

pub struct RoutinesPlugin;

impl Plugin for RoutinesPlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>();
        if !config.loads_world() {
            return;
        }
        let given = config.texture_folders().1.map(Path::to_owned);
        let pack = config.assets_dir().to_owned();
        let walks = !is_frozen_run(config);
        let (asks, to_answer) = unbounded();
        let (answers, tells) = unbounded();
        let started = std::thread::Builder::new()
            .name("routines".into())
            .spawn(move || {
                if let Err(error) = plan(given, &pack, &to_answer, &answers) {
                    warn!("people stay where they were placed: {error:#}");
                }
            });
        if let Err(error) = started {
            warn!("people stay where they were placed: {error}");
            return;
        }
        app.insert_resource(Routines {
            asks,
            tells,
            table: None,
            waits: false,
            next_look: 0.0,
            present: HashSet::new(),
        })
        .add_systems(
            Update,
            (
                look_at_the_clock,
                (hear, set_out, walk).chain().run_if(move || walks),
                hear.run_if(move || !walks),
            )
                .chain(),
        );
    }
}

fn plan(
    given: Option<PathBuf>,
    pack: &Path,
    asks: &Receiver<Ask>,
    tells: &Sender<Tell>,
) -> Result<()> {
    let start = std::time::Instant::now();
    let data = given
        .or_else(detection::find_skyrim_data_dir)
        .ok_or_else(|| eyre!("the game is not found"))?;
    let names = load_order(&pack.join("skyrim_world.db"))?;
    let mut planner = Planner::open(&data, pack, &names)?;
    info!("the daily routines are read after {:?}", start.elapsed());
    for ask in asks {
        let tell = match ask {
            Ask::Table { moment, hour, days } => Tell::Table(planner.table(&moment, hour, days)),
            Ask::Way { actor, from, to } => Tell::Way {
                actor,
                to,
                way: planner.way(&from, &to),
            },
        };
        if tells.send(tell).is_err() {
            break;
        }
    }
    Ok(())
}

/// The plugins that the converted data was made of, in their order.
fn load_order(database: &Path) -> Result<Vec<String>> {
    let connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut names = connection.prepare("SELECT name FROM plugins ORDER BY priority")?;
    let names = names.query_map([], |row| row.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}

impl Routines {
    /// Takes out of a cell who is elsewhere now, and adds who is there.
    pub fn settle(&self, cell: &mut CellPayload) {
        let Some(table) = &self.table else {
            return;
        };
        let key = cell.key;
        cell.references.retain_mut(|row| {
            let Some(errand) = table.people.get(&row.form_id) else {
                return true;
            };
            if row.starts_dead {
                return true;
            }
            put(row, &errand.stand);
            errand.stand.cell() == key && !self.present.contains(&row.form_id)
        });
        let visitors = table.visitors.get(&key).into_iter().flatten();
        let here = visitors.filter(|row| !row.starts_dead && !self.present.contains(&row.form_id));
        cell.references.extend(here.cloned());
    }
}

/// Asks the planner for the list of this hour.
fn look_at_the_clock(world: &mut World) {
    let seconds = world.resource::<Time<Real>>().delta_secs();
    let mut people = world.query_filtered::<&FormId, With<Lives>>();
    let present = people.iter(world).map(|id| id.0).collect();
    let mut routines = world.resource_mut::<Routines>();
    routines.present = present;
    routines.next_look -= seconds;
    if routines.waits || routines.next_look > 0.0 {
        return;
    }
    let Some(clock) = world.get_resource::<GameClock>().copied() else {
        return;
    };
    let moment = Box::new(Moment::now(world));
    let mut routines = world.resource_mut::<Routines>();
    let ask = Ask::Table {
        moment,
        hour: clock.hour(),
        days: clock.days(),
    };
    // Without the thread there is no answer, and nobody is asked again.
    routines.waits = true;
    let _ = routines.asks.send(ask);
}

type People<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static FormId,
        &'static Transform,
        &'static GlobalTransform,
        Option<&'static Doing>,
    ),
    With<Lives>,
>;

fn hear(
    mut commands: Commands,
    mut routines: ResMut<Routines>,
    origin: Res<RenderOrigin>,
    mut people: Query<(&Transform, &ChildOf, &mut ActorDrive), With<Lives>>,
    roots: Query<&GlobalTransform, With<StreamedCellRoot>>,
) {
    while let Ok(tell) = routines.tells.try_recv() {
        match tell {
            Tell::Table(table) => {
                debug!("{} people have something to do", table.people.len());
                routines.table = Some(Arc::new(table));
                routines.waits = false;
                routines.next_look = LOOK;
            }
            Tell::Way { actor, to, way } => {
                let Ok((_, parent, mut drive)) = people.get_mut(actor) else {
                    continue;
                };
                let (Some(way), Ok(root)) = (way, roots.get(parent.parent())) else {
                    drive.speed = 0.0;
                    continue;
                };
                let inside = matches!(to.space, Space::Interior(_));
                let place = |at: [f32; 3]| to_render(at, inside, &origin) - root.translation();
                let heading = to.heading.map(|heading| {
                    crate::streaming::creation_rotation_to_bevy([0.0, 0.0, heading])
                });
                let way = way.into_iter().map(place).collect();
                commands.entity(actor).insert(Walking {
                    way,
                    next: 1,
                    heading,
                });
            }
        }
    }
}

/// A point of the game in the space that is drawn. Interiors do not move with the player.
fn to_render(at: [f32; 3], inside: bool, origin: &RenderOrigin) -> Vec3 {
    let grid = if inside { IVec2::ZERO } else { origin.0 };
    let moved = Vec3::new(grid.x as f32 * CELL_SIZE, 0.0, -(grid.y as f32 * CELL_SIZE));
    creation_to_bevy(Vec3::from_array(at)) - moved
}

fn to_game(at: Vec3, inside: bool, origin: &RenderOrigin) -> [f32; 3] {
    let grid = if inside { IVec2::ZERO } else { origin.0 };
    let moved = Vec3::new(grid.x as f32 * CELL_SIZE, 0.0, -(grid.y as f32 * CELL_SIZE));
    shared::coordinates::runtime_to_creation_vector((at + moved).to_array())
}

/// Sends off everybody whose place has changed.
fn set_out(
    mut commands: Commands,
    routines: Res<Routines>,
    origin: Res<RenderOrigin>,
    space: Res<crate::streaming::ActiveSpace>,
    config: Res<EngineConfig>,
    camera: Query<&GlobalTransform, With<StreamingCamera>>,
    people: People,
) {
    let (Some(table), true) = (&routines.table, routines.is_changed()) else {
        return;
    };
    let here = match space.interior_cell() {
        Some(cell) => Space::Interior(cell),
        None => Space::World(space.exterior_worldspace(config.worldspace_id)),
    };
    let inside = matches!(here, Space::Interior(_));
    for (entity, id, _, place, doing) in &people {
        let Some(errand) = table.people.get(&id.0) else {
            continue;
        };
        if doing.is_some_and(|doing| doing.0 == *errand) {
            continue;
        }
        if errand.stand.space != here {
            let far = camera
                .iter()
                .all(|camera| camera.translation().distance(place.translation()) > OUT_OF_SIGHT);
            if far {
                commands.entity(entity).try_despawn();
            }
            continue;
        }
        commands.entity(entity).insert(Doing(*errand));
        let from = Stand {
            space: here,
            at: to_game(place.translation(), inside, &origin),
            heading: None,
        };
        let away = Vec3::from_array(from.at).distance(Vec3::from_array(errand.stand.at));
        if away > THERE {
            let _ = routines.asks.send(Ask::Way {
                actor: entity,
                from,
                to: errand.stand,
            });
        }
    }
}

type Walkers<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Walking,
        &'static mut Transform,
        &'static mut ActorDrive,
        Option<&'static ActorMovementSpeeds>,
        &'static Doing,
    ),
    With<Lives>,
>;

/// Turns everybody towards the next corner of their way. [`crate::actor_drive`] moves them on.
fn walk(mut commands: Commands, time: Res<Time>, mut walkers: Walkers) {
    let turn = TURN * time.delta_secs();
    for (entity, mut walking, mut place, mut drive, speeds, doing) in &mut walkers {
        let flat = |to: Vec3| (to - place.translation).with_y(0.0);
        while walking.next < walking.way.len()
            && flat(walking.way[walking.next]).length() < AT_CORNER
        {
            walking.next += 1;
        }
        let Some(corner) = walking.way.get(walking.next).copied() else {
            drive.speed = 0.0;
            let end = walking.heading.unwrap_or(place.rotation);
            place.rotation = place.rotation.rotate_towards(end, turn);
            if place.rotation.angle_between(end) < 0.01 {
                commands.entity(entity).remove::<Walking>();
            }
            continue;
        };
        let to = flat(corner);
        let wanted = Transform::IDENTITY.looking_to(to, Vec3::Y).rotation;
        place.rotation = place.rotation.rotate_towards(wanted, turn);
        // Whoever looks the other way turns round first.
        let ahead = place.rotation.angle_between(wanted) < 1.0;
        // STAND-IN(#1066): an actor without speeds of its own walks as people do.
        let speed = speeds.map_or(80.0, |speeds| {
            if doing.0.runs {
                speeds.run
            } else {
                speeds.walk
            }
        });
        drive.speed = if ahead { speed } else { 0.0 };
        // Between two points of the way the ground is taken as even.
        let before = walking.way[walking.next - 1];
        let line = (corner - before).with_y(0.0);
        let share = 1.0 - (to.length() / line.length().max(1.0)).clamp(0.0, 1.0);
        place.translation.y = before.y + (corner.y - before.y) * share;
    }
}
