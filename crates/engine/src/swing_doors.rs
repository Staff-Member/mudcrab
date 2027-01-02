//! Doors that open in place, as most doors inside buildings and dungeons do.
//!
//! The game's own models carry how they move ([`game_files::motion`]). The converted model has the
//! same parts by name, and its collision says which shape belongs to which part, so that each leaf
//! takes its shape along. While a leaf swings it is not solid, so it pushes nobody.
//!
//! STAND-IN(#362): only the player uses keys. People open a door that
//! they come near and it closes behind them; how the game does that is unverified. Doors that move
//! by a behaviour file (about 60) or by a script stay as they are.

use crate::{
    actor_drive::ActorDrive,
    config::EngineConfig,
    door_crossing::{DoorTarget, no_door_crossing, ray_hits_door},
    physics::{GROUP_WORLD, world_collision_groups},
    sound::HearNamed,
    streaming::{PendingAssetProfile, door_shapes},
    things::Locks,
    world::components::{ExpectedModelBounds, FormId, StreamingCamera},
};
use bevy::{gltf::GltfSceneExtras, prelude::*};
use bevy_rapier3d::prelude::{
    ColliderDisabled, CollisionGroups, Group, QueryFilter, ReadRapierContext, RigidBody,
};
use color_eyre::eyre::{Result, eyre};
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use game_files::{
    bsa::read_entries,
    detection,
    motion::{Motion, motions},
    source::ArchiveSource,
};
use std::{collections::HashMap, fs::File, path::Path, sync::Arc};
use world_data::tables::{Result as TableResult, WorldTables};

const ARCHIVES: [&str; 2] = ["Skyrim - Meshes0.bsa", "Skyrim - Meshes1.bsa"];
/// How far the player reaches.
const REACH: f32 = 180.0;
/// How near somebody comes before they open a door, and how far they are when it closes again.
const OPENS: f32 = 130.0;
const CLOSES: f32 = 220.0;

/// The two movements of a door.
#[derive(Debug)]
struct Leaves {
    open: Motion,
    close: Motion,
}

#[derive(Debug, Clone)]
struct Fact {
    leaves: Arc<Leaves>,
    locked: bool,
    open: bool,
}

/// The placed doors that open in place, by their references. `open` is how the player left them.
#[derive(Resource, Debug, Default)]
struct Facts(HashMap<u32, Fact>);

#[derive(Resource)]
struct Reading(Receiver<Result<Facts>>);

/// A part that swings, and its shape.
#[derive(Debug)]
struct Leaf {
    part: String,
    node: Entity,
    /// As the closed door has it.
    rest: Transform,
    /// From the door to what the part hangs on.
    above: Mat4,
    shapes: Option<Entity>,
}

/// A solid moving part at its fully open pose. Frames and closed doors stay unmarked.
#[derive(Component)]
pub struct OpenLeaf;

/// A door that opens in place.
#[derive(Component, Debug)]
pub struct SwingDoor {
    leaves: Arc<Leaves>,
    swings: Vec<Leaf>,
    open: bool,
    /// Seconds into the movement. `None` at rest.
    moves: Option<f32>,
    /// Somebody else than the player opened it.
    by_actor: bool,
}

/// The looked-at door that opens in place.
#[derive(Resource, Debug, Default, PartialEq)]
pub struct SwingTarget(Option<Entity>);

impl SwingTarget {
    pub fn door(&self) -> Option<Entity> {
        self.0
    }
}

/// Register after the plugin that fills [`DoorTarget`].
pub struct SwingDoorPlugin;

impl Plugin for SwingDoorPlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>();
        if !config.loads_world() {
            return;
        }
        let (data, database) = (
            config.texture_folders().1.map(Path::to_owned),
            config.assets_dir().join("skyrim_world.db"),
        );
        let (answer, reading) = bounded(1);
        let started = std::thread::Builder::new()
            .name("doors".into())
            .spawn(move || {
                let data = data.or_else(detection::find_skyrim_data_dir);
                let facts = data
                    .ok_or_else(|| eyre!("the game is not found"))
                    .and_then(|data| Facts::read(&data, &database));
                answer.send(facts)
            });
        if let Err(error) = started {
            warn!("doors stay shut: {error}");
            return;
        }
        app.insert_resource(Reading(reading))
            .init_resource::<SwingTarget>()
            .add_systems(Update, receive.run_if(resource_exists::<Reading>))
            .add_systems(
                Update,
                (hang, look, use_door.run_if(no_door_crossing), pass, swing)
                    .chain()
                    .run_if(resource_exists::<Facts>)
                    .after(receive),
            );
    }
}

/// The doors that lead nowhere: the reference, its model, whether it has a lock and whether it starts
/// open.
fn placed_doors(tables: &WorldTables) -> TableResult<Vec<(u32, String, bool, bool)>> {
    let mut models: HashMap<u32, String> = HashMap::new();
    let statics = tables.table("statics")?;
    for door in tables.table("records")?.rows_where("record_type", "DOOR")? {
        let base: u32 = door.get("form_id")?;
        let Some(row) = statics.first("id", base)? else {
            continue;
        };
        if let Some(model) = row.get::<Option<&str>>("model_path")? {
            let model = model.to_lowercase().replace('\\', "/");
            let model = model.strip_prefix("meshes/").unwrap_or(&model);
            models.insert(base, model.to_owned());
        }
    }
    let (links, details) = (
        tables.table("door_links")?,
        tables.table("reference_details")?,
    );
    let mut doors = Vec::new();
    let placed = tables.table("references")?;
    for (id, base) in placed.read("id, base_form_id", |row| {
        Ok((row.get::<u32>(0)?, row.get::<Option<u32>>(1)?))
    })? {
        let Some(model) = base.and_then(|base| models.get(&base)) else {
            continue;
        };
        if links.first("ref_id", id)?.is_some() {
            continue;
        }
        let (mut locked, mut open) = (false, false);
        if let Some(row) = details.first("reference_id", id)? {
            locked = row.get::<Option<i64>>("lock_level")?.is_some()
                || row.get::<Option<i64>>("lock_flags")?.is_some();
            open = row
                .get::<Option<i64>>("open_by_default")?
                .is_some_and(|open| open != 0);
        }
        doors.push((id, model.clone(), locked, open));
    }
    Ok(doors)
}

impl Facts {
    fn read(data: &Path, database: &Path) -> Result<Self> {
        let rows = placed_doors(&*world_data::tables::open(database)?)?;
        let mut models: HashMap<String, Option<Arc<Leaves>>> = rows
            .iter()
            .map(|(_, model, ..)| (model.clone(), None))
            .collect();
        for archive in ARCHIVES {
            let file = File::open(data.join(archive))?;
            for entry in read_entries(&ArchiveSource::from_file(file.try_clone()?)?)? {
                let name = entry.name.to_lowercase().replace('\\', "/");
                let name = name.strip_prefix("meshes/").unwrap_or(&name);
                let Some(leaves) = models.get_mut(name) else {
                    continue;
                };
                match entry.read_from(&file).and_then(|model| motions(&model)) {
                    Ok(motions) => *leaves = Leaves::of(motions).map(Arc::new),
                    Err(error) => warn!("the door {name} stays shut: {error:#}"),
                }
            }
        }
        let facts = rows.into_iter().filter_map(|(id, model, locked, open)| {
            let leaves = models.get(&model)?.clone()?;
            Some((
                id,
                Fact {
                    leaves,
                    locked,
                    open,
                },
            ))
        });
        Ok(Self(facts.collect()))
    }
}

impl Leaves {
    fn of(motions: Vec<Motion>) -> Option<Self> {
        let (mut open, mut close) = (None, None);
        for motion in motions {
            match motion.name.as_str() {
                "Open" | "open" => open = Some(motion),
                "Close" | "close" => close = Some(motion),
                _ => {}
            }
        }
        Some(Self {
            open: open?,
            close: close?,
        })
    }
}

fn receive(mut commands: Commands, reading: Res<Reading>) {
    let facts = match reading.0.try_recv() {
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err(eyre!("reading them failed")),
        Ok(facts) => facts,
    };
    commands.remove_resource::<Reading>();
    match facts {
        Ok(facts) => {
            info!("{} doors open in place", facts.0.len());
            commands.insert_resource(facts);
        }
        Err(error) => warn!("doors stay shut: {error:#}"),
    }
}

/// Everything below the door with its name, its place and the way from the door to what it hangs on.
fn parts(
    door: Entity,
    children: &Query<&Children>,
    nodes: &Query<(&Name, &Transform)>,
) -> HashMap<String, (Entity, Transform, Mat4)> {
    let mut found = HashMap::new();
    let mut open = vec![(door, Mat4::IDENTITY)];
    while let Some((entity, above)) = open.pop() {
        for child in children.get(entity).into_iter().flatten() {
            let Ok((name, transform)) = nodes.get(*child) else {
                // A scene root can be without a name and place. Its children still count.
                open.push((*child, above));
                continue;
            };
            found
                .entry(name.to_string())
                .or_insert((*child, *transform, above));
            open.push((*child, above * transform.to_matrix()));
        }
    }
    found
}

/// Doors that have their model and do not hang yet.
type Unhung = (
    Without<SwingDoor>,
    Without<PendingAssetProfile>,
    Without<crate::world::components::ForLooks>,
);

/// Hangs the doors whose model has come.
#[expect(
    clippy::too_many_arguments,
    reason = "a Bevy system: each argument is a resource or query it reads"
)]
fn hang(
    mut commands: Commands,
    facts: Res<Facts>,
    placed: Query<(Entity, &FormId), Unhung>,
    children: Query<&Children>,
    nodes: Query<(&Name, &Transform)>,
    extras: Query<&GltfSceneExtras>,
    fresh: Query<(), Added<GltfSceneExtras>>,
    mut ready: RemovedComponents<PendingAssetProfile>,
) {
    // A door can wait for its turn long after its model has come.
    if ready.read().count() == 0 && fresh.is_empty() {
        return;
    }
    for (entity, id) in &placed {
        let Some(fact) = facts.0.get(&id.0) else {
            continue;
        };
        let shapes = match door_shapes(entity, &children, &extras) {
            Ok(Some(shapes)) => shapes,
            // The model is not there yet, or it has no shape.
            Ok(None) => continue,
            Err(error) => {
                warn!("the door {:08X} is not solid: {error}", id.0);
                Vec::new()
            }
        };
        let found = parts(entity, &children, &nodes);
        let mut bodies: HashMap<Option<&str>, Entity> = HashMap::new();
        let moving = |name: &str| {
            let of = |motion: &Motion| motion.parts.iter().any(|part| part.node == name);
            of(&fact.leaves.open)
        };
        for shape in &shapes {
            let part = shape.part.as_deref().filter(|part| moving(part));
            let body = *bodies.entry(part).or_insert_with(|| {
                let kind = if part.is_some() {
                    RigidBody::KinematicPositionBased
                } else {
                    RigidBody::Fixed
                };
                let body = (Name::new("Door shape"), kind, Transform::IDENTITY);
                commands.spawn((body, ChildOf(entity))).id()
            });
            commands.spawn((
                shape.collider.clone(),
                Transform::from_translation(shape.at),
                world_collision_groups(),
                ChildOf(body),
            ));
        }
        let swings = fact.leaves.open.parts.iter().filter_map(|part| {
            let (node, rest, above) = *found.get(&part.node)?;
            Some(Leaf {
                part: part.node.clone(),
                node,
                rest,
                above,
                shapes: bodies.get(&Some(part.node.as_str())).copied(),
            })
        });
        let swings: Vec<_> = swings.collect();
        commands.entity(entity).insert(SwingDoor {
            leaves: fact.leaves.clone(),
            swings,
            open: fact.open,
            // One that stands open gets its place without a sound.
            moves: fact.open.then_some(f32::INFINITY),
            by_actor: false,
        });
    }
}

/// Finds the door that the player looks at.
fn look(
    camera: Query<&GlobalTransform, With<StreamingCamera>>,
    doors: Query<(Entity, &GlobalTransform, &ExpectedModelBounds), With<SwingDoor>>,
    other: Option<Res<DoorTarget>>,
    physics: ReadRapierContext,
    parents: Query<&ChildOf>,
    mut target: ResMut<SwingTarget>,
) {
    let looked_at = || {
        // A door that leads elsewhere comes first.
        if other.is_some_and(|other| other.door().is_some()) {
            return None;
        }
        let view = camera.single().ok()?; // silent-ok: without a camera nobody looks.
        let (from, way) = (view.translation(), view.forward().as_vec3());
        let hits = doors.iter().filter_map(|(entity, place, bounds)| {
            let distance = ray_hits_door(from, way, place, bounds, REACH)?;
            Some((entity, distance))
        });
        let (door, distance) = hits.min_by(|a, b| a.1.total_cmp(&b.1))?;
        let filter = QueryFilter::default().groups(CollisionGroups::new(Group::ALL, GROUP_WORLD));
        let physics = physics.single().ok(); // silent-ok: without solid things nothing hides it.
        let hit = physics.and_then(|physics| physics.cast_ray(from, way, distance, true, filter));
        let own = |hit| parents.iter_ancestors(hit).any(|above| above == door);
        hit.is_none_or(|(hit, _)| own(hit)).then_some(door)
    };
    let looked_at = looked_at();
    target.set_if_neq(SwingTarget(looked_at));
}

impl SwingDoor {
    /// Opens or closes it. One that is moving turns around where it is.
    fn turn(&mut self, open: bool, by_actor: bool) {
        if self.open == open {
            return;
        }
        let (from, to) = if open {
            (&self.leaves.close, &self.leaves.open)
        } else {
            (&self.leaves.open, &self.leaves.close)
        };
        let done = self.moves.map_or(1.0, |at| part_of(at, from.seconds));
        self.moves = Some((1.0 - done) * to.seconds);
        self.open = open;
        self.by_actor = by_actor;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }
}

/// How much of a movement is done, from 0 to 1.
fn part_of(at: f32, seconds: f32) -> f32 {
    if seconds > 0.0 {
        (at / seconds).clamp(0.0, 1.0)
    } else {
        1.0
    }
}

fn use_door(
    keyboard: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Virtual>>,
    target: Res<SwingTarget>,
    mut facts: ResMut<Facts>,
    mut doors: Query<(&mut SwingDoor, &FormId)>,
    mut locks: Locks,
) {
    if time.is_paused() || !keyboard.just_pressed(KeyCode::KeyE) {
        return;
    }
    let Some((mut door, id)) = target.0.and_then(|door| {
        // silent-ok: a door that is gone since the look cannot be used.
        doors.get_mut(door).ok()
    }) else {
        return;
    };
    let Some(fact) = facts.0.get_mut(&id.0) else {
        return;
    };
    if fact.locked && !door.open {
        if !locks.are_known() || !locks.open(id.0) {
            return;
        }
        fact.locked = false;
    }
    let open = !door.open;
    door.turn(open, false);
    fact.open = open;
}

/// Opens doors for people on their way, and closes them behind them.
fn pass(
    facts: Res<Facts>,
    actors: Query<(&GlobalTransform, &ActorDrive)>,
    mut doors: Query<(
        &mut SwingDoor,
        &FormId,
        &GlobalTransform,
        &ExpectedModelBounds,
    )>,
) {
    for (mut door, id, place, bounds) in &mut doors {
        let shut_out = facts.0.get(&id.0).is_none_or(|fact| fact.locked);
        if shut_out || (door.open && !door.by_actor) {
            continue;
        }
        let middle = place.transform_point((bounds.min + bounds.max) / 2.0);
        let near = |reach: f32, only_moving: bool| {
            actors.iter().any(|(actor, drive)| {
                let way = actor.translation() - middle;
                let moves = drive.animation_speed().is_some_and(|speed| speed > 0.0);
                Vec2::new(way.x, way.z).length() < reach
                    && way.y.abs() < 200.0
                    && (moves || !only_moving)
            })
        };
        if door.open {
            if !near(CLOSES, false) {
                door.turn(false, true);
            }
        } else if near(OPENS, true) {
            door.turn(true, true);
        }
    }
}

/// Moves the leaves.
fn swing(
    mut commands: Commands,
    time: Res<Time>,
    mut doors: Query<(&mut SwingDoor, &GlobalTransform)>,
    mut transforms: Query<&mut Transform>,
    children: Query<&Children>,
    mut hear: MessageWriter<HearNamed>,
) {
    for (mut door, place) in &mut doors {
        let Some(before) = door.moves else {
            continue;
        };
        let leaves = door.leaves.clone();
        let motion = if door.open {
            &leaves.open
        } else {
            &leaves.close
        };
        let now = (before + time.delta_secs()).min(motion.seconds);
        let rests = now >= motion.seconds;
        for (at, word) in &motion.words {
            let passed = (before < *at || (before == 0.0 && *at == 0.0)) && *at <= now;
            if let Some(name) = passed.then(|| sound_of(word)).flatten() {
                hear.write(HearNamed::new(name, place.translation()));
            }
        }
        for leaf in &door.swings {
            let Some(part) = motion.parts.iter().find(|part| part.node == leaf.part) else {
                continue;
            };
            let pose = part.at(now);
            let swung = Transform {
                translation: pose.place.map_or(leaf.rest.translation, Vec3::from_array),
                rotation: pose.turn.map_or(leaf.rest.rotation, Quat::from_array),
                scale: pose.size.map_or(leaf.rest.scale, Vec3::splat),
            };
            if let Ok(mut node) = transforms.get_mut(leaf.node) {
                node.set_if_neq(swung);
            }
            let Some(shapes) = leaf.shapes else {
                continue;
            };
            let along = leaf.above
                * swung.to_matrix()
                * leaf.rest.to_matrix().inverse()
                * leaf.above.inverse();
            if let Ok(mut body) = transforms.get_mut(shapes) {
                body.set_if_neq(Transform::from_matrix(along));
            }
            for shape in children.get(shapes).into_iter().flatten() {
                let mut collider = commands.entity(*shape);
                if rests {
                    collider.remove::<ColliderDisabled>();
                    if door.open {
                        collider.insert(OpenLeaf);
                    } else {
                        collider.remove::<OpenLeaf>();
                    }
                } else {
                    collider.remove::<OpenLeaf>().insert(ColliderDisabled);
                }
            }
        }
        door.moves = (!rests).then_some(now);
    }
}

/// The name of the sound in a word such as `Sound: DRSWoodOpen`. What follows it is a part.
fn sound_of(word: &str) -> Option<&str> {
    let (kind, name) = word.split_once(':')?;
    let name = name.split_whitespace().next()?;
    kind.trim().eq_ignore_ascii_case("sound").then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn door() -> SwingDoor {
        let motion = |name: &str, seconds| Motion {
            name: name.to_owned(),
            seconds,
            parts: Vec::new(),
            words: Vec::new(),
        };
        let motions = vec![
            motion("Close", 1.0),
            motion("Open", 2.0),
            motion("Idle", 9.0),
        ];
        SwingDoor {
            leaves: Arc::new(Leaves::of(motions).unwrap()),
            swings: Vec::new(),
            open: false,
            moves: None,
            by_actor: false,
        }
    }

    #[test]
    fn a_door_turns_around_where_it_is() {
        let mut door = door();
        door.turn(true, false);
        assert_eq!((door.open, door.moves), (true, Some(0.0)));
        // A quarter open: three quarters of closing are done.
        door.moves = Some(0.5);
        door.turn(false, false);
        assert_eq!((door.open, door.moves), (false, Some(0.75)));
        door.turn(false, false);
        assert_eq!(door.moves, Some(0.75));
        // One that stands open already begins at the start of closing.
        door.open = true;
        door.moves = None;
        door.turn(false, true);
        assert_eq!((door.moves, door.by_actor), (Some(0.0), true));
    }

    #[test]
    fn a_model_without_both_movements_is_no_such_door() {
        assert!(Leaves::of(Vec::new()).is_none());
    }

    #[test]
    fn a_word_names_a_sound() {
        assert_eq!(sound_of("Sound: DRSWoodOpen"), Some("DRSWoodOpen"));
        assert_eq!(sound_of("sound:DRSBar NodeA"), Some("DRSBar"));
        assert_eq!(sound_of("start"), None);
        assert_eq!(sound_of("Other: A"), None);
    }
}
