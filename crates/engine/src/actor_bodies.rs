//! Makes people and animals solid, so that the player walks round them.
//!
//! The skeleton of an actor holds the size of its body as a box. A body that is about as wide as it
//! is deep is round, as the game treats the player; its radius is the mean of width and depth.
//! Which shape the game gives a long animal is not known. Here it keeps its box, because a circle
//! as wide as a cow is long would stop the player far from its sides.
//!
//! Actors have no body in the physics world. The part of the player's step that leads into one is
//! taken away before the controller moves the player. The controller itself can sink into a round
//! body that is hit head-on, and it would let a walking actor drag the player along.
//!
//! Loose objects still pass through actors. That has to wait until people sit and work where they
//! should: those who now stand in their chairs would push the plates off the table.

use crate::{
    actor_behavior::Lives,
    actors::{Actor, ActorSex},
    config::EngineConfig,
    physics::{MovementTuning, PlayerBody, ViewFollowsBody, walk_movement_system},
};
use bevy::prelude::*;
use bevy_rapier3d::prelude::{
    KinematicCharacterController, KinematicCharacterControllerOutput, PhysicsSet,
};
use color_eyre::eyre::{Result, eyre};
use game_files::{
    bsa::{BsaEntry, read_entries},
    detection,
    skeleton::{BodyBox, body_box},
    source::ArchiveSource,
};
use rusqlite::{Connection, OpenFlags};
use std::{collections::HashMap, fs::File, path::Path, thread::JoinHandle};

const ARCHIVES: [&str; 2] = ["Skyrim - Meshes0.bsa", "Skyrim - Meshes1.bsa"];
/// A body longer than this many times its width keeps its box.
const LONG: f32 = 2.0;
/// The space that stays between the player and a body, as the controller keeps it to walls.
const GAP: f32 = 2.0;
/// How fast a player who stands inside somebody is moved out, in units per second.
const WAY_OUT: f32 = 100.0;
/// How often the step is held back by all bodies nearby. Between two people it settles in a few.
const PASSES: usize = 8;

/// The size of each race.
#[derive(Resource)]
struct Sizes(HashMap<(u32, ActorSex), BodyBox>);

#[derive(Resource)]
struct ReadingSizes(Option<JoinHandle<Result<Sizes>>>);

/// Register after `EngineConfig` is inserted.
pub struct ActorBodiesPlugin;

impl Plugin for ActorBodiesPlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>();
        if !config.loads_world() {
            return;
        }
        let given = config.texture_folders().1.map(Path::to_owned);
        let database = config.assets_dir().join("skyrim_world.db");
        let read = move || {
            let data = given
                .or_else(detection::find_skyrim_data_dir)
                .ok_or_else(|| eyre!("the game is not found"))?;
            Sizes::read(&data, &database)
        };
        app.insert_resource(ReadingSizes(Some(std::thread::spawn(read))))
            .add_systems(
                Update,
                receive_sizes.run_if(resource_exists::<ReadingSizes>),
            )
            .add_plugins(stop_at_actors);
    }
}

impl Sizes {
    fn read(data: &Path, database: &Path) -> Result<Self> {
        let connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut statement = connection.prepare(
            "SELECT race_id, sex, skeleton_nif FROM race_animation_sources
             WHERE skeleton_nif IS NOT NULL",
        )?;
        let races = statement
            .query_map([], |row| {
                Ok((row.get(0)?, row.get::<_, String>(1)?, row.get(2)?))
            })?
            .collect::<rusqlite::Result<Vec<(u32, String, String)>>>()?;
        let files = Skeletons::open(data)?;
        let mut known = HashMap::new();
        let mut sizes = HashMap::new();
        for (race, sex, skeleton) in races {
            let size = known.entry(skeleton).or_insert_with_key(|skeleton| {
                let size = files.read(skeleton).and_then(|file| body_box(&file));
                size.unwrap_or_else(|error| {
                    warn!("the actors of {skeleton} are not solid: {error:#}");
                    None
                })
            });
            let sex = match sex.as_str() {
                "female" => ActorSex::Female,
                _ => ActorSex::Male,
            };
            if let Some(size) = size {
                sizes.insert((race, sex), *size);
            }
        }
        Ok(Self(sizes))
    }
}

struct Skeletons<'a> {
    data: &'a Path,
    archives: Vec<File>,
    entries: HashMap<String, (usize, BsaEntry)>,
}

impl<'a> Skeletons<'a> {
    fn open(data: &'a Path) -> Result<Self> {
        let mut archives = Vec::new();
        let mut entries = HashMap::new();
        for (at, name) in ARCHIVES.iter().enumerate() {
            let file = File::open(data.join(name))?;
            let found = read_entries(&ArchiveSource::from_file(file.try_clone()?)?)?;
            entries.extend(found.into_iter().filter_map(|entry| {
                let name = entry.name.to_lowercase().replace('\\', "/");
                (name.contains("skeleton") && name.ends_with(".nif")).then_some((name, (at, entry)))
            }));
            archives.push(file);
        }
        Ok(Self {
            data,
            archives,
            entries,
        })
    }

    fn read(&self, path: &str) -> Result<Vec<u8>> {
        let loose = self.data.join(path);
        if loose.is_file() {
            return Ok(std::fs::read(loose)?);
        }
        let found = self.entries.get(&path.to_lowercase().replace('\\', "/"));
        let (archive, entry) = found.ok_or_else(|| eyre!("the game has no {path}"))?;
        entry.read_from(&self.archives[*archive])
    }
}

fn receive_sizes(mut commands: Commands, mut reading: ResMut<ReadingSizes>) {
    let Some(worker) = reading.0.take_if(|worker| worker.is_finished()) else {
        return;
    };
    commands.remove_resource::<ReadingSizes>();
    match worker.join() {
        Ok(Ok(sizes)) => {
            info!("the bodies of {} races are solid", sizes.0.len());
            commands.insert_resource(sizes);
        }
        Ok(Err(error)) => warn!("actors are not solid: {error:#}"),
        Err(_) => error!("actors are not solid: reading their sizes panicked"),
    }
}

fn stop_at_actors(app: &mut App) {
    app.init_resource::<Held>().add_systems(
        FixedUpdate,
        (
            hold_player_back
                .run_if(resource_exists::<Sizes>)
                // Without a player who walks, such as for pictures, there are no settings for it.
                .run_if(resource_exists::<MovementTuning>)
                .after(walk_movement_system)
                .before(PhysicsSet::SyncBackend),
            hold_after_walls
                .after(PhysicsSet::Writeback)
                .before(ViewFollowsBody),
        ),
    );
}

/// The outline of a body on the ground: everything within `reach` of a box.
#[derive(Debug, Clone, Copy)]
struct Outline {
    half: Vec2,
    reach: f32,
}

impl Outline {
    /// Of a body, for a player with this radius.
    fn new(size: &BodyBox, scale: f32, player: f32) -> Self {
        let [wide, deep, _] = size.half.map(|half| half * scale);
        if wide.max(deep) > LONG * wide.min(deep) {
            return Self {
                half: Vec2::new(wide, deep),
                reach: player + GAP,
            };
        }
        Self {
            half: Vec2::ZERO,
            reach: (wide + deep) / 2.0 + player + GAP,
        }
    }

    /// What the body asks of a player at `at`, in the space of the body. Somebody inside is moved
    /// out, by no more than `way_out`.
    fn limit(&self, at: Vec2, way_out: f32) -> Limit {
        let apart = at - at.clamp(-self.half, self.half);
        let (away, room) = match apart.try_normalize() {
            Some(away) => (away, apart.length() - self.reach),
            // Above the box itself: out over the nearest side.
            None => {
                let left = self.half - at.abs();
                let away = if left.x < left.y {
                    Vec2::X * 1_f32.copysign(at.x)
                } else {
                    Vec2::Y * 1_f32.copysign(at.y)
                };
                (away, -left.min_element() - self.reach)
            }
        };
        let least = if room < 0.0 {
            (-room).min(way_out)
        } else {
            -room
        };
        Limit { away, least }
    }
}

/// A step has to lead at least this far in a direction. Below zero it may lead towards the body.
#[derive(Debug, Clone, Copy)]
struct Limit {
    away: Vec2,
    least: f32,
}

/// Slides a step along the bodies. The way round one can lead into the next, so where no step fits
/// all of them, it ends before the first.
fn hold_back(step: Vec2, limits: &[Limit]) -> Vec2 {
    let mut held = step;
    for _ in 0..PASSES {
        let before = held;
        for limit in limits {
            held += limit.away * (limit.least - held.dot(limit.away)).max(0.0);
        }
        if held == before {
            break;
        }
    }
    shorten(held, limits)
}

/// The part of a step that comes too close to nobody.
fn shorten(step: Vec2, limits: &[Limit]) -> Vec2 {
    let share = limits.iter().fold(1.0_f32, |share, limit| {
        let outward = step.dot(limit.away);
        // Who stands inside already gets out of there, and is not held.
        if limit.least <= 0.0 && outward < limit.least - 0.01 {
            share.min(limit.least / outward)
        } else {
            share
        }
    });
    if share < 1.0 { step * share } else { step }
}

/// Where the player was before the step that the walls decide on, and what the bodies ask of it.
#[derive(Resource, Default)]
struct Held {
    from: Option<Vec3>,
    wanted: f32,
    limits: Vec<Limit>,
}

/// A wall can turn the step of the player towards a body. The part of it that is left then ends
/// before that body, on the line between two places that are both free.
fn hold_after_walls(
    mut held: ResMut<Held>,
    mut player: Query<
        (
            &mut Transform,
            Option<&mut KinematicCharacterControllerOutput>,
        ),
        With<PlayerBody>,
    >,
) {
    let (Some(from), Ok((mut place, output))) = (held.from.take(), player.single_mut()) else {
        return;
    };
    let step = (place.translation - from).xz();
    // Somebody put the player elsewhere.
    if step.length() > held.wanted + 1.0 {
        return;
    }
    let short = shorten(step, &held.limits);
    if short != step {
        place.translation.x = from.x + short.x;
        place.translation.z = from.z + short.y;
        // Whoever asks for the speed of the player must not count what was taken back.
        if let Some(mut output) = output {
            output.effective_translation.x += short.x - step.x;
            output.effective_translation.z += short.y - step.y;
        }
    }
}

type Living<'w, 's> =
    Query<'w, 's, (&'static Actor, &'static GlobalTransform), (With<Lives>, Without<PlayerBody>)>;

fn hold_player_back(
    time: Res<Time<Fixed>>,
    sizes: Res<Sizes>,
    tuning: Res<MovementTuning>,
    mut player: Query<(&Transform, &mut KinematicCharacterController), With<PlayerBody>>,
    actors: Living,
    mut held: ResMut<Held>,
) {
    held.from = None;
    held.limits.clear();
    let Ok((place, mut controller)) = player.single_mut() else {
        return;
    };
    let Some(wanted) = controller.translation else {
        return;
    };
    let at = place.translation;
    let (radius, half_height) = tuning.body_size();
    let way_out = WAY_OUT * time.delta_secs();
    for (actor, place) in &actors {
        let Some(size) = sizes.0.get(&(actor.race_id, actor.sex)) else {
            continue;
        };
        let (scale, turn, origin) = place.to_scale_rotation_translation();
        let [x, y, z] = size.center;
        let center = origin + turn * (Vec3::new(x, z, -y) * scale);
        if (at.y - center.y).abs() >= size.half[2] * scale.y + half_height {
            continue;
        }
        let outline = Outline::new(size, scale.x, radius);
        let inward = turn.inverse();
        let place = (inward * (at - center)).xz();
        let most = outline.half.length() + outline.reach + wanted.length();
        if place.length_squared() <= most * most {
            let limit = outline.limit(place, way_out);
            let away = turn * Vec3::new(limit.away.x, 0.0, limit.away.y);
            held.limits.push(Limit {
                away: away.xz().normalize_or_zero(),
                ..limit
            });
        }
    }
    if held.limits.is_empty() {
        return;
    }
    let step = hold_back(wanted.xz(), &held.limits);
    held.from = Some(at);
    held.wanted = step.length();
    if step != wanted.xz() {
        controller.translation = Some(Vec3::new(step.x, wanted.y, step.y));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        actors::ActorResolution,
        physics::{WalkIntent, headless},
    };

    const RACE: u32 = 7;
    const PERSON: BodyBox = BodyBox {
        center: [0.0, 0.0, 64.0],
        half: [22.0, 14.0, 64.0],
    };
    const COW: BodyBox = BodyBox {
        center: [0.0, 0.0, 50.0],
        half: [25.7, 90.4, 50.0],
    };

    /// The player stands on the flat ground of the fixture, beside an actor at this distance.
    fn app(size: BodyBox, away: Vec3) -> (App, Entity, Vec3) {
        let mut app = headless::fixture_app_with(|app| {
            let sizes = HashMap::from([((RACE, ActorSex::Male), size)]);
            app.insert_resource(Sizes(sizes))
                .add_plugins(stop_at_actors);
        });
        headless::place_player(&mut app, Vec3::new(0.0, 80.0, 0.0));
        for _ in 0..90 {
            app.update();
        }
        let (at, grounded) = headless::player_pose(&mut app);
        assert!(grounded, "{at}");
        let ground = at.y - app.world().resource::<MovementTuning>().body_size().1;
        let actor = app
            .world_mut()
            .spawn((
                Actor::new(1, RACE, ActorSex::Male, ActorResolution::Body),
                Lives,
                Transform::from_translation(Vec3::new(at.x, ground, at.z) + away),
            ))
            .id();
        app.update();
        app.update();
        (app, actor, at)
    }

    /// How far the player gets in a second and a half.
    fn walk(app: &mut App, direction: Vec3) -> Vec3 {
        let from = headless::player_pose(app).0;
        app.insert_resource(WalkIntent {
            wish_dir: direction,
            target_speed: 150.0,
            jump_pressed: false,
        });
        for _ in 0..90 {
            app.update();
        }
        headless::player_pose(app).0 - from
    }

    #[test]
    fn a_game_without_a_player_runs() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(Sizes(HashMap::new()))
            .add_plugins(stop_at_actors);
        app.world_mut().run_schedule(FixedUpdate);
    }

    #[test]
    fn a_dead_person_is_not_in_the_way() {
        let (mut app, actor, _) = app(PERSON, Vec3::X * 100.0);
        app.world_mut().entity_mut(actor).remove::<Lives>();
        let way = walk(&mut app, Vec3::X);
        assert!(way.x > 200.0, "{way}");
    }

    #[test]
    fn nobody_squeezes_between_two_people() {
        for speed in [150.0, 900.0] {
            let (mut app, one, _) = app(PERSON, Vec3::new(100.0, 0.0, -40.0));
            let mut place = *app.world().get::<Transform>(one).unwrap();
            place.translation.z += 80.0;
            let kind = Actor::new(2, RACE, ActorSex::Male, ActorResolution::Body);
            app.world_mut().spawn((kind, Lives, place));
            app.update();
            let closest = closest(&mut app, one, Vec3::X, speed);
            let at = headless::player_pose(&mut app).0;
            assert!(HELD.contains(&closest), "{speed}: {closest}");
            assert!(at.x < place.translation.x, "{speed}: {at}");
        }
    }

    #[test]
    fn a_step_fits_everybody_or_ends_early() {
        // Two people just too close together to pass between, as seen on the way to them.
        let outline = Outline::new(&PERSON, 1.0, 28.0);
        let at = Vec2::new(190.0, 0.0);
        let bodies = [Vec2::new(200.0, 47.0), Vec2::new(200.0, -47.0)];
        let limits = bodies.map(|body| outline.limit(at - body, 5.0));
        for wanted in [15.0, 3.0, 400.0] {
            let to = at + hold_back(Vec2::new(wanted, 0.5), &limits);
            for body in bodies {
                let before = at.distance(body).min(outline.reach);
                assert!(to.distance(body) > before - 0.02, "{wanted}: {to}");
            }
        }
    }

    #[test]
    fn a_wall_does_not_push_the_player_into_somebody() {
        use bevy_rapier3d::prelude::{Collider, RigidBody};
        for speed in [150.0, 370.0, 900.0] {
            let (mut app, actor, at) = app(PERSON, Vec3::new(40.0, 0.0, 90.0));
            // Whoever walks east against it slides south, to where the other one stands.
            let turn = Quat::from_rotation_y(-std::f32::consts::FRAC_PI_4);
            let wall = Transform::from_translation(at + Vec3::new(70.0, 0.0, 0.0));
            app.world_mut().spawn((
                wall.with_rotation(turn),
                Collider::cuboid(400.0, 200.0, 5.0),
                RigidBody::Fixed,
            ));
            app.update();
            let closest = closest(&mut app, actor, Vec3::X, speed);
            let moved = headless::player_pose(&mut app).0 - at;
            // The speed on the screen comes from the output of the last step.
            let before = headless::player_pose(&mut app).0;
            app.update();
            let step = headless::player_pose(&mut app).0 - before;
            let world = app.world_mut();
            let mut outputs = world.query::<&KinematicCharacterControllerOutput>();
            let told = outputs.single(world).unwrap().effective_translation;
            assert!((told - step).xz().length() < 0.01, "{told} {step}");
            assert!(closest > HELD.start, "{speed}: {closest}");
            assert!(moved.z > 10.0, "{speed}: {moved}");
        }
    }

    #[test]
    fn a_long_animal_is_narrow_from_the_side() {
        let (mut from_the_side, ..) = app(COW, Vec3::X * 100.0);
        let way = walk(&mut from_the_side, Vec3::X);
        assert!((way.x - (100.0 - 25.7 - 30.0)).abs() < 2.0, "{way}");
        let (mut from_behind, ..) = app(COW, Vec3::Z * 170.0);
        let way = walk(&mut from_behind, Vec3::Z);
        assert!((way.z - (170.0 - 90.4 - 30.0)).abs() < 2.0, "{way}");
    }

    /// The two stay 48 apart. A fast player can stop a part of a step earlier.
    const HELD: std::ops::Range<f32> = 47.5..50.0;

    /// The smallest distance to the actor on a walk of three seconds. The player slides round it.
    fn closest(app: &mut App, actor: Entity, direction: Vec3, speed: f32) -> f32 {
        let place = app.world().get::<Transform>(actor).unwrap().translation;
        app.insert_resource(WalkIntent {
            wish_dir: direction,
            target_speed: speed,
            jump_pressed: false,
        });
        let mut closest = f32::MAX;
        for _ in 0..180 {
            app.update();
            let away = headless::player_pose(app).0 - place;
            closest = closest.min(away.xz().length());
        }
        closest
    }

    #[test]
    fn nobody_is_walked_through_at_any_speed() {
        for speed in [80.0, 150.0, 370.0, 900.0] {
            for side in [0.0, 1.0, 10.0, 40.0] {
                let (mut app, actor, _) = app(PERSON, Vec3::new(200.0, 0.0, side));
                let closest = closest(&mut app, actor, Vec3::X, speed);
                assert!(HELD.contains(&closest), "{speed} {side}: {closest}");
            }
        }
    }

    #[test]
    fn a_player_inside_somebody_gets_out_and_is_stopped_afterwards() {
        for away in [0.0, 10.0, 40.0] {
            let (mut app, actor, _) = app(PERSON, Vec3::X * away);
            let way = walk(&mut app, Vec3::NEG_X);
            assert!(way.x < -150.0, "{away}: {way}");
            let closest = closest(&mut app, actor, Vec3::X, 150.0);
            assert!(HELD.contains(&closest), "{away}: {closest}");
        }
        // Without a wish to walk, the body still makes room.
        let (mut app, actor, _) = app(COW, Vec3::new(5.0, 0.0, 10.0));
        walk(&mut app, Vec3::ZERO);
        let place = app.world().get::<Transform>(actor).unwrap().translation;
        let away = headless::player_pose(&mut app).0 - place;
        assert!((away.x + 55.7).abs() < 0.5, "{away}");
    }

    #[test]
    fn a_body_far_above_or_below_is_not_in_the_way() {
        for height in [200.0, -200.0] {
            let (mut app, ..) = app(PERSON, Vec3::new(60.0, height, 0.0));
            let way = walk(&mut app, Vec3::X);
            assert!(way.x > 200.0, "{height}: {way}");
        }
    }

    #[test]
    fn a_turned_animal_is_long_the_other_way() {
        let (mut app, actor, _) = app(COW, Vec3::X * 170.0);
        let mut turned = app.world_mut().get_mut::<Transform>(actor).unwrap();
        turned.rotation = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        app.update();
        let way = walk(&mut app, Vec3::X);
        assert!((way.x - (170.0 - 90.4 - 30.0)).abs() < 2.0, "{way}");
    }

    #[test]
    #[ignore = "needs an installed Skyrim and converted data"]
    fn the_races_of_the_game_have_sizes() {
        let root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modern_assets/skyrim_world.db");
        let start = std::time::Instant::now();
        let sizes = Sizes::read(&detection::find_skyrim_data_dir().unwrap(), &root).unwrap();
        println!("{} sizes in {:?}", sizes.0.len(), start.elapsed());
        assert!(sizes.0.len() > 300);
        assert_eq!(sizes.0[&(0x13746, ActorSex::Male)].half, [22.0, 14.0, 64.0]);
    }
}
