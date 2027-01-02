//! People and animals live by the daily routines of the game: where they are and the ways they go.
//!
//! A thread reads the routines from the game's own files and keeps a list of where everybody should
//! be at this hour. A cell that loads gets its people from that list, so a trader stands at the
//! market although she was placed in her home. Whoever is loaded when the hour comes walks there.
//!
//! Not done yet: tools in the hands, routines that a quest gives to somebody, and plugins that
//! a mod manager keeps elsewhere.

mod bypass;
mod doors;
mod hunt;
mod orders;
mod planner;
mod seats;
mod staged;

use crate::{
    actor_behavior::{Behaving, Lives},
    actor_drive::ActorDrive,
    conditions::Moment,
    config::EngineConfig,
    movement_speeds::ActorMovementSpeeds,
    papyrus_host::{OrdersChanged, SceneLineOver},
    streaming::{
        ActiveSpace, CellsArrive, PendingAssetProfile, RenderOrigin, creation_rotation_to_bevy,
        creation_to_bevy,
    },
    sun::{GameClock, is_frozen_run},
    world::components::{CELL_SIZE, ExteriorCellGrid, FormId, StreamedCellRoot, StreamingCamera},
};
use ai_rules::way::SearchFailure;
use bevy::prelude::*;
use bevy_rapier3d::prelude::ReadRapierContext;
use color_eyre::eyre::{Result, eyre};
use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use game_files::detection;
pub use hunt::{Chase, Hunts, go_after};
pub use planner::Stand;
use planner::{Errand, Planner, Space, Table, put};
use seats::Use;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};
use world_data::areas::{CellPayload, ReferenceRow};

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
        ticket: Option<u64>,
        from: Stand,
        to: Stand,
    },
}

enum Tell {
    Table(Table),
    Way {
        actor: Entity,
        ticket: Option<u64>,
        to: Stand,
        /// The points, and whether the last one is a door to another place.
        way: Result<(Vec<[f32; 3]>, bool), SearchFailure>,
    },
}

/// Where everybody should be, as far as the planner has said.
#[derive(Resource)]
pub struct Routines {
    asks: Sender<Ask>,
    tells: Receiver<Tell>,
    table: Option<Arc<Table>>,
    waits: bool,
    /// Somebody's orders changed after the last question.
    hurries: bool,
    /// Real seconds until the next look at the clock.
    next_look: f32,
    /// The player is in a building, whose places do not move with the player.
    inside: bool,
    /// Nobody has looked at the list yet.
    is_new: bool,
    /// The thread has ended, and there will be no list.
    ended: bool,
    /// The people move; in a run for pictures they do not.
    walks: bool,
}

/// What somebody is about.
#[derive(Component, Debug, Clone, PartialEq)]
struct Doing(Errand);

/// A way, in the space of the parent of the actor.
#[derive(Component)]
struct Walking {
    way: Vec<Vec3>,
    next: usize,
    bypass: bypass::Bypass,
    /// Where the actor ends up: in the seat, if there is one.
    end: Transform,
    turns: bool,
    /// Goes through a door at the end, and is gone.
    leaves: bool,
}

/// Has no way to where they should be, and vanishes once nobody sees it.
#[derive(Component)]
struct Vanishes;

/// Somebody comes in.
#[derive(Message, Debug, Clone, Copy)]
pub struct Arrival {
    pub id: u32,
    /// Where they come out of a door, if they do.
    pub door: Option<Stand>,
    pub goal: Stand,
}

/// Gets into a seat or out of it, while the body plays its part of it.
#[derive(Component)]
struct Sliding {
    from: Transform,
    to: Transform,
    seconds: f32,
    spent: f32,
    /// The seat that is free once this is over.
    leaves: Option<(u32, u8)>,
}

/// Is in a seat, or about to be.
#[derive(Component)]
pub struct Seated(Use);

/// How somebody rests.
#[derive(bevy::ecs::query::QueryData)]
pub struct Rest {
    seated: Option<&'static Seated>,
}

impl RestItem<'_, '_> {
    /// Whether they are in a bed, or about to be.
    pub fn is_in_bed(&self) -> bool {
        self.seated.is_some_and(|seated| seated.0.is_bed)
    }
}

/// An event that the animation rules of the actor do not know yet.
#[derive(Component)]
struct Tells(Arc<str>);

/// Where everybody finds out where to go next.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct RoutineSet;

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
            hurries: false,
            next_look: 0.0,
            inside: false,
            is_new: false,
            ended: false,
            walks,
        })
        .add_message::<OrdersChanged>()
        .add_message::<SceneLineOver>()
        .add_systems(
            Update,
            (
                staged::hurry,
                look_at_the_clock,
                hunt::begin,
                hear,
                hunt::hunt,
                set_out,
                (change_cells, walk, slide, vanish)
                    .chain()
                    .run_if(move || walks),
                tell,
                staged::report,
            )
                .chain()
                .in_set(RoutineSet)
                // A cell that loads asks who is alive, so whoever leaves has to be gone by then.
                .before(CellsArrive),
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
            Ask::Way {
                actor,
                ticket,
                from,
                to,
            } => Tell::Way {
                actor,
                ticket,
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
pub fn load_order(database: &Path) -> Result<Vec<String>> {
    world_data::assets::load_order(&*world_data::tables::open(database)?)
}

/// What people were about at one moment.
#[derive(Debug, Clone, Default)]
pub struct Duties(Option<Arc<Table>>);

impl Duties {
    /// Whether somebody offers services now. `None` for those without a daily routine.
    pub fn serves(&self, person: u32) -> Option<bool> {
        let table = self.0.as_ref()?;
        let has_errand = table.people.contains_key(&person);
        has_errand.then(|| table.serving.contains(&person))
    }
}

impl Routines {
    pub fn duties(&self) -> Duties {
        Duties(self.table.clone())
    }

    /// Whether the places of the people are known, or never will be.
    pub fn is_ready(&self) -> bool {
        self.table.is_some() || self.ended
    }

    /// Takes out of a cell who is elsewhere now, and adds who is there. `present` is everybody who
    /// is in the world already.
    pub fn settle(&self, cell: &mut CellPayload, present: &HashSet<u32>) {
        let Some(table) = &self.table else {
            return;
        };
        let key = cell.key;
        cell.references.retain_mut(|row| {
            if row.starts_dead {
                return true;
            }
            // Somebody whose errand ended on a visit is there and has no other.
            if present.contains(&row.form_id) {
                return false;
            }
            let Some(errand) = table.people.get(&row.form_id) else {
                return true;
            };
            put(row, &errand.stand);
            errand.stand.cell() == key
        });
        let known: HashSet<_> = cell.references.iter().map(|row| row.form_id).collect();
        let visitors = table.visitors.get(&key).into_iter().flatten();
        let here = visitors.filter(|row| {
            !row.starts_dead && !present.contains(&row.form_id) && !known.contains(&row.form_id)
        });
        cell.references.extend(here.cloned());
    }

    /// Who has gone to another place since the last list. They may still be in the world.
    fn arrivals(&self) -> Vec<Arrival> {
        let Some(table) = self.table.as_ref().filter(|_| self.walks) else {
            return Vec::new();
        };
        let arrivals = table.arrivals.iter().filter_map(|(id, door)| {
            let goal = table.people.get(id)?.stand;
            Some(Arrival {
                id: *id,
                door: *door,
                goal,
            })
        });
        arrivals.collect()
    }

    /// Whether somebody still wants to go there.
    pub fn goes_to(&self, id: u32, goal: &Stand) -> bool {
        let errand = self.table.as_ref().and_then(|table| table.people.get(&id));
        errand.is_some_and(|errand| errand.stand == *goal)
    }

    /// The data of somebody who comes in at this place.
    pub fn row(&self, id: u32, stand: &Stand) -> Option<ReferenceRow> {
        let table = self.table.as_ref()?;
        let goal = table.people.get(&id)?.stand.cell();
        let mut row = table
            .visitors
            .get(&goal)?
            .iter()
            .find(|row| row.form_id == id)?
            .clone();
        put(&mut row, stand);
        (!row.starts_dead).then_some(row)
    }
}

/// Asks the planner for the list of this hour.
fn look_at_the_clock(world: &mut World) {
    let seconds = world.resource::<Time<Real>>().delta_secs();
    let mut routines = world.resource_mut::<Routines>();
    routines.next_look -= seconds;
    if routines.waits || routines.next_look > 0.0 {
        return;
    }
    let Some(clock) = world.get_resource::<GameClock>().copied() else {
        // Without a clock nobody has a day.
        world.resource_mut::<Routines>().ended = true;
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
    routines.hurries = false;
    if routines.asks.send(ask).is_err() {
        routines.ended = true;
    }
}

type Told<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        &'static ChildOf,
        &'static mut ActorDrive,
        Option<&'static Seated>,
        Option<&'static Doing>,
        Option<&'static mut Hunts>,
    ),
    With<Lives>,
>;

fn hear(
    mut commands: Commands,
    mut routines: ResMut<Routines>,
    mut arrivals: MessageWriter<Arrival>,
    origin: Res<RenderOrigin>,
    mut people: Told,
    roots: Query<&GlobalTransform, With<StreamedCellRoot>>,
) {
    loop {
        match routines.tells.try_recv() {
            Ok(Tell::Table(table)) => {
                debug!("{} people have something to do", table.people.len());
                routines.table = Some(Arc::new(table));
                routines.is_new = true;
                arrivals.write_batch(routines.arrivals());
                routines.waits = false;
                let hurries = std::mem::take(&mut routines.hurries);
                routines.next_look = if hurries { 0.0 } else { LOOK };
            }
            Ok(Tell::Way {
                actor,
                ticket,
                to,
                way,
            }) => {
                let Ok((place, parent, mut drive, seated, doing, hunts)) = people.get_mut(actor)
                else {
                    continue;
                };
                // A reply may belong to an earlier hunt, or to the interrupted routine.
                match (hunts, ticket) {
                    (Some(mut hunt), Some(ticket)) => {
                        if !hunt.answered(ticket, way.as_ref().err().copied()) {
                            continue;
                        }
                    }
                    (None, None) if doing.is_some_and(|doing| doing.0.stand == to) => {}
                    _ => continue,
                }
                drive.speed = 0.0;
                let (Ok((way, leaves)), Ok(root)) = (way, roots.get(parent.parent())) else {
                    if ticket.is_none() {
                        commands.entity(actor).insert(Vanishes);
                    }
                    continue;
                };
                let local =
                    |at: [f32; 3]| to_render(at, routines.inside, &origin) - root.translation();
                let way: Vec<_> = way.into_iter().map(local).collect();
                let mut actor = commands.entity(actor);
                if let Some(Seated(how)) = seated {
                    // silent-ok: without a first point they get up where they are.
                    let first = way.first().copied().unwrap_or(place.translation);
                    let to = place.with_translation(first);
                    actor.insert((
                        Sliding {
                            leaves: Some(how.place),
                            ..Sliding::new(*place, to, &how.leave)
                        },
                        Tells(how.leave.clone()),
                    ));
                    actor.remove::<Seated>();
                }
                let end = Transform {
                    translation: local(to.at),
                    rotation: to.heading.map_or(Quat::IDENTITY, turned),
                    scale: place.scale,
                };
                let turns = to.heading.is_some();
                actor.remove::<Vanishes>();
                actor.insert(Walking {
                    way,
                    next: 1,
                    bypass: default(),
                    end,
                    turns,
                    leaves,
                });
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                routines.ended = true;
                break;
            }
        }
    }
}

fn turned(heading: f32) -> Quat {
    creation_rotation_to_bevy([0.0, 0.0, heading])
}

impl Sliding {
    /// The clips for it are this long.
    fn new(from: Transform, to: Transform, event: &str) -> Self {
        let event = event.to_lowercase();
        let seconds = match (event.contains("bed"), event.contains("exit")) {
            (true, true) => 8.0,
            (true, false) => 6.4,
            (false, _) => 1.6,
        };
        Self {
            from,
            to,
            seconds,
            spent: 0.0,
            leaves: None,
        }
    }
}

/// A point of the game in the space that is drawn. Interiors do not move with the player.
pub fn to_render(at: [f32; 3], inside: bool, origin: &RenderOrigin) -> Vec3 {
    let grid = if inside { IVec2::ZERO } else { origin.0 };
    let moved = Vec3::new(grid.x as f32 * CELL_SIZE, 0.0, -(grid.y as f32 * CELL_SIZE));
    creation_to_bevy(Vec3::from_array(at)) - moved
}

impl Stand {
    /// Where that is drawn.
    pub fn in_render_space(&self, origin: &RenderOrigin) -> Vec3 {
        to_render(self.at, matches!(self.space, Space::Interior(_)), origin)
    }
}

/// A place in the world of the game, from one that is drawn.
pub fn to_game(at: Vec3, inside: bool, origin: &RenderOrigin) -> [f32; 3] {
    let grid = if inside { IVec2::ZERO } else { origin.0 };
    let moved = Vec3::new(grid.x as f32 * CELL_SIZE, 0.0, -(grid.y as f32 * CELL_SIZE));
    shared::coordinates::runtime_to_creation_vector((at + moved).to_array())
}

type People<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static FormId,
        &'static mut Transform,
        &'static GlobalTransform,
        Option<&'static Doing>,
        Option<&'static mut ActorDrive>,
        Has<Seated>,
        Option<&'static ChildOf>,
    ),
    // Nothing may move a body whose model is still being checked.
    (
        With<Lives>,
        Without<Hunts>,
        Without<PendingAssetProfile>,
        Without<StreamedCellRoot>,
    ),
>;

fn place_of(space: &ActiveSpace, config: &EngineConfig) -> Space {
    match space.interior_cell() {
        Some(cell) => Space::Interior(cell),
        None => Space::World(space.exterior_worldspace(config.worldspace_id())),
    }
}

/// Sends off everybody whose place has changed.
#[allow(clippy::too_many_arguments)]
fn set_out(
    mut commands: Commands,
    mut routines: ResMut<Routines>,
    origin: Res<RenderOrigin>,
    space: Res<ActiveSpace>,
    config: Res<EngineConfig>,
    roots: Query<&Transform, With<StreamedCellRoot>>,
    mut people: People,
) {
    let Some(table) = routines.table.clone() else {
        return;
    };
    let is_new = std::mem::take(&mut routines.bypass_change_detection().is_new);
    let here = place_of(&space, &config);
    let inside = matches!(here, Space::Interior(_));
    routines.bypass_change_detection().inside = inside;
    for (entity, id, mut place, global, doing, drive, sits, parent) in &mut people {
        // Who was there before the list only looks at it once it is new.
        if !is_new && doing.is_some() {
            continue;
        }
        let Some(errand) = table.people.get(&id.0) else {
            continue;
        };
        if doing.is_some_and(|doing| doing.0 == *errand) {
            continue;
        }
        let mut actor = commands.entity(entity);
        actor.insert(Doing(errand.clone()));
        // The list can have changed while the model was checked, and then the way begins where the
        // actor was put.
        // An actor that came in this picture has no place in the world yet, but its cell has.
        // silent-ok: without a cell its place is that in the world.
        let root = parent.and_then(|parent| roots.get(parent.parent()).ok());
        let at = root.map_or(global.translation(), |root| {
            root.translation + place.translation
        });
        let from = Stand {
            space: here,
            at: to_game(at, inside, &origin),
            heading: None,
            reference: 0,
        };
        let to = to_render(errand.stand.at, inside, &origin);
        let there = errand.stand.space == here && (at - to).xz().length() <= THERE;
        // A cell is loaded with everybody in their places. Only who comes in by a door is not.
        if doing.is_none() && (there || !routines.walks) {
            if let Some(how) = &errand.seat {
                actor.insert((Seated(how.clone()), Tells(how.at_once.clone())));
            }
            if let Some(heading) = errand.stand.heading {
                place.rotation = turned(heading);
            }
            continue;
        }
        // The old way ends here, and so does leaving because there was none.
        actor.remove::<(Walking, Vanishes)>();
        if let Some(mut drive) = drive {
            drive.speed = 0.0;
        }
        if !there || errand.seat.is_some() || sits {
            let to = errand.stand;
            let way = Ask::Way {
                actor: entity,
                ticket: None,
                from,
                to,
            };
            if routines.asks.send(way).is_err() {
                debug!("{:08X} stays, because nobody finds ways any more", id.0);
            }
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
        &'static GlobalTransform,
        &'static mut ActorDrive,
        Option<&'static ActorMovementSpeeds>,
        Option<&'static Doing>,
    ),
    (With<Lives>, Without<Sliding>, Without<PendingAssetProfile>),
>;

type Movers<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static mut Walking,
        &'static mut Transform,
        &'static ChildOf,
        Option<&'static mut Sliding>,
    ),
    Without<StreamedCellRoot>,
>;

/// Gives whoever walks into another exterior cell to that one. An actor goes when its cell goes.
fn change_cells(
    mut commands: Commands,
    mut movers: Movers,
    roots: Query<(Entity, &ExteriorCellGrid, &Transform), With<StreamedCellRoot>>,
) {
    for (entity, mut walking, mut place, parent, sliding) in &mut movers {
        let Ok((_, old, old_root)) = roots.get(parent.parent()) else {
            continue;
        };
        let over = (place.translation.xz() / CELL_SIZE).floor().as_ivec2();
        // North is the other way in the game.
        let over = IVec2::new(over.x, -1 - over.y);
        if over == IVec2::ZERO {
            continue;
        }
        let Some((new, _, root)) = roots.iter().find(|(_, grid, _)| grid.0 == old.0 + over) else {
            continue;
        };
        let moved = old_root.translation - root.translation;
        place.translation += moved;
        walking.end.translation += moved;
        if let Some(mut sliding) = sliding {
            sliding.from.translation += moved;
            sliding.to.translation += moved;
        }
        walking.way.iter_mut().for_each(|point| *point += moved);
        commands.entity(entity).insert(ChildOf(new));
    }
}

/// Everybody who is in a seat or gets out of one.
type Seats<'w, 's> = Query<
    'w,
    's,
    (Option<&'static Seated>, Option<&'static Sliding>),
    Or<(With<Seated>, With<Sliding>)>,
>;

/// Turns everybody towards the next corner of their way. [`crate::actor_drive`] moves them on.
fn walk(
    mut commands: Commands,
    time: Res<Time>,
    mut walkers: Walkers,
    seats: Seats,
    physics: ReadRapierContext,
    leaves: Query<(), With<crate::swing_doors::OpenLeaf>>,
) {
    let seconds = time.delta_secs();
    let turn = TURN * seconds;
    let taken = |(sits, slides): (Option<&Seated>, Option<&Sliding>)| {
        let sits = sits.map(|seated| seated.0.place);
        [sits, slides.and_then(|sliding| sliding.leaves)]
    };
    let mut taken: HashSet<_> = seats.iter().flat_map(taken).flatten().collect();
    let solid = (!leaves.is_empty())
        // silent-ok: unloaded physics and worlds without open leaves use the planned way.
        .then(|| physics.single().ok())
        .flatten();
    for (entity, mut walking, mut place, global, mut drive, speeds, doing) in &mut walkers {
        let flat = |to: Vec3| (to - place.translation).with_y(0.0);
        while walking.next < walking.way.len()
            && flat(walking.way[walking.next]).length()
                < if walking.next <= walking.bypass.until {
                    1.0
                } else {
                    AT_CORNER
                }
        {
            walking.next += 1;
        }
        let Some(corner) = walking.way.get(walking.next).copied() else {
            drive.speed = 0.0;
            let mut actor = commands.entity(entity);
            if walking.leaves {
                actor.try_despawn();
                continue;
            }
            if let Some(how) = doing.and_then(|doing| doing.0.seat.as_ref()) {
                // Whoever still sits there gets up first.
                if !taken.insert(how.place) {
                    continue;
                }
                actor.insert((
                    Sliding::new(*place, walking.end, &how.enter),
                    Seated(how.clone()),
                    Tells(how.enter.clone()),
                ));
                actor.remove::<Walking>();
                continue;
            }
            if walking.turns {
                place.rotation = place.rotation.rotate_towards(walking.end.rotation, turn);
            }
            if !walking.turns || place.rotation.angle_between(walking.end.rotation) < 0.01 {
                actor.remove::<Walking>();
            }
            continue;
        };
        if let Some(context) = &solid {
            let start = global.translation();
            let offset = corner - place.translation;
            if bypass::wait(context, &leaves, &mut walking, start, offset, seconds) {
                drive.speed = 0.0;
                continue;
            }
        }
        let to = flat(corner);
        let wanted = Transform::IDENTITY.looking_to(to, Vec3::Y).rotation;
        place.rotation = place.rotation.rotate_towards(wanted, turn);
        // Whoever looks the other way turns round first.
        let angle = place.rotation.angle_between(wanted);
        let ahead = if walking.next <= walking.bypass.until {
            angle < 0.01
        } else {
            angle < 1.0
        };
        // silent-ok: a race without speeds cannot walk, and stays.
        let speed = speeds.map_or(0.0, |speeds| {
            // Whoever is about nothing goes after somebody.
            if doing.is_none_or(|doing| doing.0.runs) {
                speeds.run
            } else {
                speeds.walk
            }
        });
        // No further than the corner in one step, however long a picture takes.
        let most = to.length() / seconds.max(0.001);
        drive.speed = if ahead { speed.min(most) } else { 0.0 };
        // Between two points of the way the ground is taken as even.
        let before = walking.way[walking.next - 1];
        let line = (corner - before).with_y(0.0);
        let share = 1.0 - (to.length() / line.length().max(1.0)).clamp(0.0, 1.0);
        place.translation.y = before.y + (corner.y - before.y) * share;
    }
}

fn vanish(
    mut commands: Commands,
    camera: Query<&GlobalTransform, With<StreamingCamera>>,
    leaving: Query<(Entity, &GlobalTransform), With<Vanishes>>,
) {
    for (entity, place) in &leaving {
        let far = |camera: &GlobalTransform| {
            camera.translation().distance(place.translation()) > OUT_OF_SIGHT
        };
        if camera.iter().all(far) {
            commands.entity(entity).try_despawn();
        }
    }
}

fn slide(
    mut commands: Commands,
    time: Res<Time>,
    mut actors: Query<(Entity, &mut Sliding, &mut Transform), Without<PendingAssetProfile>>,
) {
    for (entity, mut sliding, mut place) in &mut actors {
        sliding.spent += time.delta_secs();
        let share = (sliding.spent / sliding.seconds).min(1.0);
        let even = share * share * (3.0 - 2.0 * share);
        place.translation = sliding.from.translation.lerp(sliding.to.translation, even);
        place.rotation = sliding.from.rotation.slerp(sliding.to.rotation, even);
        if share >= 1.0 {
            commands.entity(entity).remove::<Sliding>();
        }
    }
}

/// An actor that has just appeared cannot be told anything until its rules are read.
fn tell(mut commands: Commands, mut actors: Query<(Entity, &Tells, &mut Behaving)>) {
    for (entity, tells, mut behaving) in &mut actors {
        behaving.send(&tells.0);
        commands.entity(entity).remove::<Tells>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{actor_drive::advance_actor, movement_speeds::SpeedMultiplier};
    use std::{collections::HashMap, time::Duration};
    use world_data::areas::CellKey;

    const PERSON: u32 = 7;
    const HERE: Space = Space::Interior(1);

    fn errand(space: Space, x: f32, seat: Option<Use>) -> Errand {
        let stand = Stand {
            space,
            at: [x, 0.0, 0.0],
            heading: Some(0.0),
            reference: 0,
        };
        Errand {
            package: 1,
            stand,
            runs: false,
            seat,
        }
    }

    #[test]
    fn only_who_has_an_errand_offers_services_or_does_not() {
        let people = [(1, errand(HERE, 0.0, None)), (2, errand(HERE, 9.0, None))].into();
        let table = Table {
            people,
            serving: [2].into(),
            ..Table::default()
        };
        let duties = Duties(Some(Arc::new(table)));
        let serve = [1, 2, 3].map(|person| duties.serves(person));
        assert_eq!(serve, [Some(false), Some(true), None]);
        assert_eq!(Duties::default().serves(1), None);
    }

    fn chair() -> Use {
        Use {
            place: (0x50, 1),
            at_once: "AtOnce".into(),
            enter: "Enter".into(),
            leave: "FrontExit".into(),
            is_bed: false,
        }
    }

    /// A room with one person at 0 and a planner that the test plays itself.
    fn room() -> (App, Entity, Receiver<Ask>, Sender<Tell>) {
        let mut app = App::new();
        let (asks, asked) = unbounded();
        let (tell, tells) = unbounded();
        app.insert_resource(Routines {
            asks,
            tells,
            table: None,
            waits: false,
            hurries: false,
            next_look: 0.0,
            inside: true,
            is_new: false,
            ended: false,
            walks: true,
        })
        .init_resource::<Time>()
        .add_message::<Arrival>()
        .insert_resource(RenderOrigin(IVec2::ZERO))
        .insert_resource(ActiveSpace {
            interior: Some(1),
            ..default()
        })
        .insert_resource(EngineConfig::default())
        .add_plugins(TransformPlugin)
        .add_systems(
            Update,
            (hunt::begin, hear, hunt::hunt, set_out, walk, slide, vanish).chain(),
        );
        let root = (StreamedCellRoot, Transform::IDENTITY);
        let root = app.world_mut().spawn(root).id();
        let neutral = crate::movement_speeds::SpeedMultiplier::NEUTRAL;
        let speeds = ActorMovementSpeeds::new(80.0, 370.0, neutral);
        let person = (
            FormId(PERSON),
            Lives,
            Transform::IDENTITY,
            ActorDrive::default(),
            speeds,
            ChildOf(root),
        );
        let person = app.world_mut().spawn(person).id();
        app.world_mut()
            .spawn((StreamingCamera, Transform::from_xyz(0.0, 0.0, 900.0)));
        app.update();
        (app, person, asked, tell)
    }

    fn list(tell: &Sender<Tell>, errand: Errand) {
        let people = HashMap::from([(PERSON, errand)]);
        let table = Table {
            people,
            ..default()
        };
        tell.send(Tell::Table(table)).unwrap();
    }

    /// Lets time pass and moves the person on as `actor_drive` does.
    fn pass(app: &mut App, person: Entity, seconds: f32) {
        for _ in 0..(seconds * 30.0) as u32 {
            let step = Duration::from_secs_f32(1.0 / 30.0);
            app.world_mut().resource_mut::<Time>().advance_by(step);
            app.update();
            let Ok(mut person) = app.world_mut().get_entity_mut(person) else {
                return;
            };
            let speed = person.get::<ActorDrive>().unwrap().speed;
            let mut place = person.get_mut::<Transform>().unwrap();
            let ahead = place.forward() * speed / 30.0;
            place.translation += ahead;
        }
    }

    #[test]
    fn a_person_walks_to_a_chair_sits_down_and_gets_up() {
        let (mut app, person, asked, tell) = room();
        list(&tell, errand(HERE, 0.0, None));
        app.update();
        assert!(asked.try_recv().is_err(), "whoever is there stays");
        list(&tell, errand(HERE, 300.0, Some(chair())));
        app.update();
        let Ok(Ask::Way {
            actor,
            ticket,
            from,
            to,
        }) = asked.try_recv()
        else {
            panic!("nobody asked for a way");
        };
        assert_eq!((from.at[0], to.at[0]), (0.0, 300.0));
        let way = vec![[0.0; 3], [150.0, 0.0, 10.0], [270.0, 0.0, 0.0]];
        let way = Ok((way, false));
        tell.send(Tell::Way {
            actor,
            ticket,
            to,
            way,
        })
        .unwrap();
        pass(&mut app, person, 2.0);
        let x = |app: &App| app.world().get::<Transform>(person).unwrap().translation.x;
        assert!((60.0..180.0).contains(&x(&app)), "on the way: {}", x(&app));
        pass(&mut app, person, 6.0);
        assert!((x(&app) - 300.0).abs() < 0.1, "in the chair: {}", x(&app));
        assert!(app.world().get::<Seated>(person).is_some());
        // The next errand leads back.
        list(&tell, errand(HERE, 0.0, None));
        app.update();
        let Ok(Ask::Way {
            actor, ticket, to, ..
        }) = asked.try_recv()
        else {
            panic!("nobody asked for the way back");
        };
        let way = Ok((vec![[270.0, 0.0, 0.0], [0.0; 3]], false));
        tell.send(Tell::Way {
            actor,
            ticket,
            to,
            way,
        })
        .unwrap();
        pass(&mut app, person, 1.0);
        assert!(x(&app) > 265.0, "still getting up: {}", x(&app));
        pass(&mut app, person, 7.0);
        assert!(x(&app).abs() < AT_CORNER + 3.0, "back again: {}", x(&app));
        assert!(app.world().get::<Seated>(person).is_none());
    }

    #[test]
    fn pending_and_expensive_hunts_wait_but_new_goals_and_missing_data_retry() {
        let (mut app, person, asked, tell) = room();
        let prey = app
            .world_mut()
            .spawn(Transform::from_xyz(400.0, 0.0, 0.0))
            .id();
        app.update();
        app.world_mut()
            .entity_mut(person)
            .insert(Hunts::new(prey, 100.0));
        pass(&mut app, person, 1.5);
        let Ask::Way {
            actor, ticket, to, ..
        } = asked.try_recv().unwrap()
        else {
            panic!()
        };
        assert!(ticket.is_some());
        assert!(asked.is_empty(), "only one job while the worker is busy");
        tell.send(Tell::Way {
            actor,
            ticket,
            to,
            way: Err(SearchFailure::Limit),
        })
        .unwrap();
        pass(&mut app, person, 1.5);
        assert!(asked.is_empty(), "do not repeat an expensive failure");
        app.world_mut()
            .get_mut::<Transform>(prey)
            .unwrap()
            .translation
            .x += 200.0;
        pass(&mut app, person, 0.2);
        let Ask::Way {
            ticket: next,
            to: goal,
            ..
        } = asked.try_recv().unwrap()
        else {
            panic!()
        };
        assert_ne!(ticket, next);
        tell.send(Tell::Way {
            actor,
            ticket,
            to,
            way: Err(SearchFailure::Limit),
        })
        .unwrap();
        tell.send(Tell::Way {
            actor,
            ticket: next,
            to: goal,
            way: Err(SearchFailure::Missing),
        })
        .unwrap();
        pass(&mut app, person, 1.0);
        assert!(matches!(asked.try_recv(), Ok(Ask::Way { .. })));
    }

    #[test]
    fn a_hunter_comes_near_and_goes_back_to_the_day_afterwards() {
        let (mut app, person, asked, tell) = room();
        list(&tell, errand(HERE, 0.0, None));
        app.update();
        let prey = Transform::from_xyz(400.0, 0.0, 0.0);
        let prey = app.world_mut().spawn(prey).id();
        app.update();
        app.world_mut()
            .entity_mut(person)
            .insert(Hunts::new(prey, 100.0));
        app.update();
        let Ok(Ask::Way {
            actor, ticket, to, ..
        }) = asked.try_recv()
        else {
            panic!("nobody asked for a way to the prey");
        };
        assert_eq!(to.at[0], 400.0);
        let way = Ok((vec![[0.0; 3], [400.0, 0.0, 0.0]], false));
        tell.send(Tell::Way {
            actor,
            ticket,
            to,
            way,
        })
        .unwrap();
        pass(&mut app, person, 4.0);
        let x = |app: &App| app.world().get::<Transform>(person).unwrap().translation.x;
        // At the speed of a run it takes a step or two to stop.
        assert!((280.0..=330.0).contains(&x(&app)), "near: {}", x(&app));
        assert!(app.world().get::<Walking>(person).is_none());
        while asked.try_recv().is_ok() {}
        app.world_mut().entity_mut(person).remove::<Hunts>();
        list(&tell, errand(HERE, 0.0, None));
        app.update();
        let Ok(Ask::Way { to, .. }) = asked.try_recv() else {
            panic!("nobody asked for the way back");
        };
        assert_eq!(to.at[0], 0.0);
    }

    #[test]
    fn whoever_goes_elsewhere_leaves_by_the_door() {
        let (mut app, person, asked, tell) = room();
        list(&tell, errand(HERE, 0.0, None));
        app.update();
        list(&tell, errand(Space::World(60), 9_000.0, None));
        app.update();
        let Ok(Ask::Way {
            actor, ticket, to, ..
        }) = asked.try_recv()
        else {
            panic!("nobody asked for the door");
        };
        let way = Ok((vec![[0.0; 3], [100.0, 0.0, 0.0]], true));
        tell.send(Tell::Way {
            actor,
            ticket,
            to,
            way,
        })
        .unwrap();
        pass(&mut app, person, 0.5);
        assert!(app.world().get_entity(person).is_ok());
        pass(&mut app, person, 2.0);
        assert!(app.world().get_entity(person).is_err(), "through the door");
    }

    #[test]
    fn people_without_a_way_vanish_only_unseen() {
        let (mut app, person, asked, tell) = room();
        list(&tell, errand(HERE, 0.0, None));
        app.update();
        list(&tell, errand(Space::World(60), 9_000.0, None));
        app.update();
        let Ok(Ask::Way {
            actor, ticket, to, ..
        }) = asked.try_recv()
        else {
            panic!("nobody asked for the door");
        };
        tell.send(Tell::Way {
            actor,
            ticket,
            to,
            way: Err(SearchFailure::Missing),
        })
        .unwrap();
        pass(&mut app, person, 1.0);
        assert!(app.world().get_entity(person).is_ok(), "the player looks");
        let mut cameras = app
            .world_mut()
            .query_filtered::<&mut Transform, With<StreamingCamera>>();
        cameras.single_mut(app.world_mut()).unwrap().translation.z = 9_000.0;
        pass(&mut app, person, 1.0);
        assert!(app.world().get_entity(person).is_err());
    }

    fn drive(time: Res<Time>, mut actors: Query<(&ActorDrive, &mut Transform)>) {
        for (drive, mut place) in &mut actors {
            advance_actor(&mut place, drive.speed, time.delta_secs());
        }
    }

    fn game() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .add_systems(Update, (change_cells, walk, slide, drive).chain());
        app
    }

    fn walker(app: &mut App, way: Vec<Vec3>, seat: Option<Use>) -> Entity {
        let end = Transform::from_translation(way[way.len() - 1]);
        let from = Transform::from_translation(way[0]);
        let speeds = ActorMovementSpeeds::new(80.0, 370.0, SpeedMultiplier::NEUTRAL);
        let walking = Walking {
            way,
            next: 1,
            bypass: default(),
            end,
            turns: false,
            leaves: false,
        };
        let doing = Doing(errand(HERE, 0.0, seat));
        let actor = (Lives, from, ActorDrive { speed: 0.0 }, speeds, doing);
        app.world_mut().spawn((actor, walking)).id()
    }

    fn run(app: &mut App, seconds: f32, pictures: u32) {
        for _ in 0..pictures {
            let mut time = app.world_mut().resource_mut::<Time>();
            time.advance_by(std::time::Duration::from_secs_f32(seconds));
            app.update();
        }
    }

    #[test]
    fn a_runner_arrives_however_few_pictures_there_are() {
        for pictures in [5_u16, 10, 60, 240] {
            let mut app = game();
            let corner = |at: u8| Vec3::new(f32::from(at) * 64.0, 0.0, f32::from(at % 2) * 40.0);
            let way: Vec<_> = (0..12).map(corner).collect();
            let end = way[11];
            let actor = walker(&mut app, way, None);
            run(
                &mut app,
                1.0 / f32::from(pictures),
                u32::from(pictures) * 12,
            );
            let actor = app.world().entity(actor);
            let place = actor.get::<Transform>().unwrap().translation;
            assert!(place.distance(end) < 13.0, "{pictures}: {place}");
            assert!(!actor.contains::<Walking>(), "{pictures}");
            assert_eq!(actor.get::<ActorDrive>().unwrap().speed, 0.0);
        }
    }

    #[test]
    fn nobody_sits_down_on_somebody_else() {
        let mut app = game();
        let sitting = app.world_mut().spawn(Seated(chair())).id();
        let way = vec![Vec3::ZERO, Vec3::X * 60.0];
        let one = walker(&mut app, way.clone(), Some(chair()));
        let other = walker(&mut app, way, Some(chair()));
        let sits = |app: &App| [one, other].map(|actor| app.world().get::<Seated>(actor).is_some());
        run(&mut app, 0.05, 40);
        assert_eq!(sits(&app), [false, false]);
        // The seat is free once the one before has got up, and then for a single person.
        let up = Sliding {
            leaves: Some(chair().place),
            ..Sliding::new(Transform::IDENTITY, Transform::IDENTITY, "leave")
        };
        let mut actor = app.world_mut().entity_mut(sitting);
        actor.insert((up, Transform::IDENTITY)).remove::<Seated>();
        run(&mut app, 0.05, 20);
        assert_eq!(sits(&app), [false, false]);
        run(&mut app, 0.05, 40);
        assert_eq!(sits(&app).iter().filter(|sits| **sits).count(), 1);
    }

    #[test]
    fn whoever_walks_into_another_cell_belongs_to_it() {
        let mut app = game();
        let mut root = |grid: IVec2| {
            let at = Vec3::new(grid.x as f32 * CELL_SIZE, 0.0, -grid.y as f32 * CELL_SIZE);
            let root = (
                StreamedCellRoot,
                ExteriorCellGrid(grid),
                Transform::from_translation(at),
            );
            app.world_mut().spawn(root).id()
        };
        let (old, new) = (root(IVec2::new(2, 3)), root(IVec2::new(2, 4)));
        // North over the border, where no cell is loaded to the east.
        let way = vec![
            Vec3::new(50.0, 7.0, 100.0 - CELL_SIZE),
            Vec3::new(50.0, 7.0, -100.0 - CELL_SIZE),
        ];
        let end = way[1];
        let actor = walker(&mut app, way, None);
        app.world_mut().entity_mut(actor).insert(ChildOf(old));
        run(&mut app, 0.02, 10);
        assert_eq!(app.world().get::<ChildOf>(actor).unwrap().parent(), old);
        run(&mut app, 0.02, 250);
        assert_eq!(app.world().get::<ChildOf>(actor).unwrap().parent(), new);
        let place = app.world().get::<Transform>(actor).unwrap().translation;
        let there = end + Vec3::Z * CELL_SIZE;
        assert!(place.distance(there) < 13.0, "{place}");
        app.world_mut().entity_mut(old).despawn();
        assert!(app.world().get_entity(actor).is_ok());
    }

    /// The list of an hour, and where the questions for ways arrive.
    fn routines(people: HashMap<u32, Errand>) -> (Routines, Receiver<Ask>) {
        let (asks, asked) = unbounded();
        let table = Table {
            people,
            ..Default::default()
        };
        let routines = Routines {
            asks,
            tells: unbounded().1,
            table: Some(Arc::new(table)),
            waits: false,
            hurries: false,
            next_look: 0.0,
            inside: false,
            is_new: true,
            ended: false,
            walks: true,
        };
        (routines, asked)
    }

    #[test]
    fn who_was_placed_before_the_list_changed_goes_to_the_new_place() {
        let world = Space::World(EngineConfig::default().worldspace_id());
        for (at, goes) in [(5.0, false), (900.0, true)] {
            let errand = errand(world, at, Some(chair()));
            let (routines, asked) = routines([(7, errand)].into());
            let mut app = game();
            app.insert_resource(routines)
                .insert_resource(RenderOrigin(IVec2::ZERO))
                .insert_resource(ActiveSpace::default())
                .insert_resource(EngineConfig::default())
                .add_systems(Update, set_out);
            let root = (StreamedCellRoot, Transform::IDENTITY);
            let root = app.world_mut().spawn(root).id();
            let actor = (Lives, FormId(7), Transform::IDENTITY, ChildOf(root));
            let actor = app.world_mut().spawn(actor).id();
            app.update();
            assert_eq!(app.world().get::<Seated>(actor).is_none(), goes, "{at}");
            assert_eq!(matches!(asked.try_recv(), Ok(Ask::Way { .. })), goes);
        }
    }

    #[test]
    fn who_is_on_a_visit_without_an_errand_does_not_come_home_twice() {
        let (routines, _asked) = routines(HashMap::new());
        let row = |form_id, starts_dead| ReferenceRow {
            form_id,
            initially_enabled: true,
            enable_state_unresolved: false,
            has_multibound_override: false,
            named_room_target: false,
            starts_dead,
            cell_id: 1,
            base_form_id: 2,
            base_record_type: Some("NPC_".into()),
            base_is_marker: false,
            model_path: None,
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: 1.0,
            bounds_min: [0.0; 3],
            bounds_max: [0.0; 3],
            bounds_valid: false,
            light: None,
            light_radius_override: None,
            emittance: None,
            emittance_day_parts: None,
            door: None,
        };
        let mut cell = CellPayload {
            generation: 0,
            key: CellKey::Interior(1),
            cell_id: 1,
            references: vec![row(7, false), row(8, false), row(9, true)],
            land_hide_flags: 0,
            authors_land: false,
            for_looks: Default::default(),
        };
        routines.settle(&mut cell, &[7, 9].into());
        let left: Vec<_> = cell.references.iter().map(|row| row.form_id).collect();
        assert_eq!(left, [8, 9]);
    }

    #[test]
    fn who_gets_up_at_a_border_keeps_the_way_out_of_the_seat() {
        let mut app = game();
        let mut root = |grid: IVec2| {
            let at = Vec3::new(grid.x as f32 * CELL_SIZE, 0.0, -grid.y as f32 * CELL_SIZE);
            let at = Transform::from_translation(at);
            let root = (StreamedCellRoot, ExteriorCellGrid(grid), at);
            app.world_mut().spawn(root).id()
        };
        let (old, new) = (root(IVec2::ZERO), root(IVec2::X));
        let from = Transform::from_xyz(CELL_SIZE - 6.0, 0.0, -50.0);
        let to = Transform::from_xyz(CELL_SIZE + 26.0, 0.0, -50.0);
        let way = vec![to.translation, to.translation];
        let actor = walker(&mut app, way, None);
        let sliding = Sliding {
            from,
            to,
            seconds: 1.0,
            spent: 0.0,
            leaves: None,
        };
        app.world_mut()
            .entity_mut(actor)
            .insert((ChildOf(old), from, sliding));
        run(&mut app, 0.1, 12);
        assert_eq!(app.world().get::<ChildOf>(actor).unwrap().parent(), new);
        let place = app.world().get::<Transform>(actor).unwrap().translation;
        assert!((place.x - 26.0).abs() < 1.0, "{place}");
    }

    #[test]
    fn who_is_told_something_else_forgets_the_old_way() {
        let (mut app, person, asked, tell) = room();
        list(&tell, errand(HERE, 0.0, None));
        app.update();
        let walking = Walking {
            way: vec![Vec3::ZERO, Vec3::X * 900.0],
            next: 1,
            bypass: default(),
            end: Transform::IDENTITY,
            turns: false,
            leaves: false,
        };
        let sits = (walking, Seated(chair()));
        app.world_mut().entity_mut(person).insert(sits);
        // The place is near, but whoever sits has to get up for it.
        let near = errand(HERE, 5.0, None);
        list(&tell, near.clone());
        app.update();
        assert!(!app.world().entity(person).contains::<Walking>());
        let Ok(Ask::Way {
            actor, ticket, to, ..
        }) = asked.try_recv()
        else {
            panic!("nobody asked for a way");
        };
        assert_eq!(to, near.stand);
        // An answer to an older question is not followed.
        for (to, follows) in [(errand(HERE, 9.0, None).stand, false), (to, true)] {
            let way = Ok((vec![[0.0; 3], [5.0, 0.0, 0.0]], false));
            tell.send(Tell::Way {
                actor,
                ticket,
                to,
                way,
            })
            .unwrap();
            app.update();
            assert_eq!(app.world().get::<Seated>(person).is_none(), follows);
        }
    }
}
