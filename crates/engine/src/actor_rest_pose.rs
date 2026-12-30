//! The authored resting pose of an actor that is placed dead.
//!
//! An `ACHR` with the `Starts Dead` header flag usually carries `XRGD`: one 28-byte entry per
//! ragdoll body, with a biped part number (1 byte and 3 unused), a position and three angles. The
//! engine has no ragdoll, so it lays the body's own bones into that pose once and plays no clip.
//!
//! What the converted pack shows, over the 908 human-shaped corpses whose race resolves:
//! - The entries follow one fixed bone order ([`BONES`]). The median position of each entry is the
//!   offset of that bone from its parent in the skeleton, so an entry is relative to the parent bone.
//! - The angles use the convention of `REFR/DATA` (`Rx(-x) * Ry(-y) * Rz(-z)`, see
//!   [`shared::coordinates::creation_euler_to_runtime_quaternion`]). With it the bodies lie flat,
//!   and calves, forearms and spine stay within a few degrees of the skeleton's rest rotation. The
//!   other axis orders and signs do neither.
//! - The first entry places the hips in the actor's own frame. It is almost always the origin; a
//!   few corpses store the hip height of a standing skeleton.
//!
//! Only this bone order is applied. Creatures store other lists, and the pack does not hold the
//! ragdoll skeletons that name their bones, so a dead creature keeps its bind pose. A corpse with no
//! `XRGD` has no authored pose at all: the game lets its ragdoll fall.

use crate::{
    actor_animation::{ActorBodyReady, ActorClips, animation_targets},
    actor_drive::{ActorDrive, ActorGait, ActorGaitNodes},
    actors::Actor,
    config::EngineConfig,
    world::{components::FormId, database::ACTOR_STARTS_DEAD},
};
use bevy::prelude::*;
use rusqlite::{Connection, OpenFlags};
use shared::records::ArchivedRecordData;
use std::{collections::HashMap, path::Path, thread::JoinHandle};

/// The biped part number and skeleton bone of each `XRGD` entry of a human-shaped actor.
const BONES: [(u8, &str); 18] = [
    (2, "NPC Pelvis"),
    (8, "NPC L Thigh"),
    (9, "NPC L Calf"),
    (10, "NPC L Foot"),
    (14, "NPC R Thigh"),
    (15, "NPC R Calf"),
    (16, "NPC R Foot"),
    (2, "NPC Spine"),
    (3, "NPC Spine1"),
    (4, "NPC Spine2"),
    (0, "NPC Neck"),
    (1, "NPC Head"),
    (11, "NPC R UpperArm"),
    (12, "NPC R Forearm"),
    (13, "NPC R Hand"),
    (5, "NPC L UpperArm"),
    (6, "NPC L Forearm"),
    (7, "NPC L Hand"),
];

/// The bone that carries both the hips and the spine. It has no body of its own, and it sits where
/// the hips do, so the first entry moves this bone and the hips follow.
const ROOT_BONE: &str = "NPC COM";

/// Length of one `XRGD` entry.
const ENTRY_LEN: usize = 28;

/// Hips farther than this from their reference, in game units, are a broken record: the body is
/// about 130 units long, and one corpse in the pack stores 2,357.
const MAX_HIP_DISTANCE: f32 = 256.0;

/// A corpse's pose in the skeleton's own (Creation) axes.
#[derive(Component, Debug, Clone, PartialEq)]
struct RestPose {
    hips: Vec3,
    /// Each bone's rotation from its parent, in [`BONES`] order; the first is the whole body's.
    rotations: [Quat; BONES.len()],
}

impl RestPose {
    /// Reads `XRGD`. `None` for a bone list other than [`BONES`] and for unusable numbers. One
    /// more entry with part 0 may follow; it moves no bone of the visible body.
    fn read(data: &[u8]) -> Option<Self> {
        let (entries, rest) = data.as_chunks::<ENTRY_LEN>();
        let (bones, extra) = entries.split_at_checked(BONES.len())?;
        let known_order = bones
            .iter()
            .zip(BONES)
            .all(|(entry, (part, _))| entry[0] == part);
        let known_extra = matches!(extra, [] | [[0, ..]]);
        if !rest.is_empty() || !known_order || !known_extra {
            return None;
        }
        let vector = |entry: &[u8; ENTRY_LEN], start: usize| {
            Vec3::from_array([0, 4, 8].map(|axis| {
                let at = start + axis;
                f32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]])
            }))
        };
        let hips = vector(&bones[0], 4);
        let mut rotations = [Quat::IDENTITY; BONES.len()];
        for (rotation, entry) in rotations.iter_mut().zip(bones) {
            let angles = vector(entry, 16);
            if !angles.is_finite() {
                return None;
            }
            *rotation = Quat::from_rotation_x(-angles.x)
                * Quat::from_rotation_y(-angles.y)
                * Quat::from_rotation_z(-angles.z);
        }
        (hips.length() <= MAX_HIP_DISTANCE).then_some(Self { hips, rotations })
    }
}

/// The poses of the placed corpses, by reference FormID.
#[derive(Resource, Debug, Default)]
struct RestPoses(HashMap<u32, RestPose>);

impl RestPoses {
    fn open(path: &Path) -> rusqlite::Result<Self> {
        Self::read(&Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)
    }

    fn read(connection: &Connection) -> rusqlite::Result<Self> {
        let mut statement = connection.prepare(
            "SELECT r.id, r.data FROM \"references\" r \
             JOIN actor_models a ON a.id=r.base_form_id WHERE r.header_flags & ?1",
        )?;
        let mut rows = statement.query([ACTOR_STARTS_DEAD])?;
        let mut poses = HashMap::new();
        let mut aligned = rkyv::util::AlignedVec::<16>::new();
        while let Some(row) = rows.next()? {
            aligned.clear();
            aligned.extend_from_slice(row.get_ref(1)?.as_blob()?);
            let reference: u32 = row.get(0)?;
            let record = match rkyv::from_bytes::<ArchivedRecordData, rkyv::rancor::Error>(&aligned)
            {
                Ok(record) => record,
                Err(error) => {
                    warn!("corpse {reference:08X}: unreadable record ({error})");
                    continue;
                }
            };
            let pose = record
                .subrecords
                .iter()
                .find(|field| &field.tag == b"XRGD")
                .and_then(|field| RestPose::read(&field.data));
            if let Some(pose) = pose {
                poses.insert(reference, pose);
            }
        }
        Ok(Self(poses))
    }
}

/// Reads the poses beside the start of the game: the scan takes about a third of a second.
#[derive(Resource)]
struct LoadingRestPoses(Option<JoinHandle<rusqlite::Result<RestPoses>>>);

/// Lays placed corpses down in their authored pose. Register after `EngineConfig` is inserted.
pub struct ActorRestPosePlugin;

impl Plugin for ActorRestPosePlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>();
        if !config.loads_world() {
            return;
        }
        let database = config.assets_dir().join("skyrim_world.db");
        app.insert_resource(LoadingRestPoses(Some(std::thread::spawn(move || {
            RestPoses::open(&database)
        }))))
        .add_systems(
            Update,
            (
                receive_rest_poses.run_if(resource_exists::<LoadingRestPoses>),
                (find_corpses, lay_corpses_down)
                    .chain()
                    .run_if(resource_exists::<RestPoses>),
            )
                .chain()
                .before(crate::actor_animation::start_actor_animations),
        );
    }
}

fn receive_rest_poses(mut commands: Commands, mut loading: ResMut<LoadingRestPoses>) {
    let Some(worker) = loading.0.take_if(|worker| worker.is_finished()) else {
        return;
    };
    commands.remove_resource::<LoadingRestPoses>();
    match worker.join() {
        Ok(Ok(poses)) => {
            info!("{} corpses have an authored resting pose", poses.0.len());
            commands.insert_resource(poses);
        }
        Ok(Err(error)) => warn!("corpses keep standing: cannot read their poses ({error})"),
        Err(_) => error!("corpses keep standing: the pose reader panicked"),
    }
}

/// Everything that would move the bones of a corpse.
type LivingComponents = (
    ActorClips,
    ActorDrive,
    ActorGait,
    ActorGaitNodes,
    AnimationPlayer,
    AnimationGraphHandle,
    AnimationTransitions,
);

/// Gives each newly spawned corpse its pose and takes its clips away. The first run also looks at
/// the actors that spawned before the poses were read.
fn find_corpses(
    mut commands: Commands,
    poses: Res<RestPoses>,
    actors: Query<(Entity, &FormId, Ref<Actor>)>,
) {
    let first_run = poses.is_added();
    for (entity, reference, actor) in &actors {
        if !first_run && !actor.is_added() {
            continue;
        }
        if let Some(pose) = poses.0.get(&reference.0) {
            commands
                .entity(entity)
                .remove::<LivingComponents>()
                .insert(pose.clone());
        }
    }
}

type PosedCorpses<'w, 's> =
    Query<'w, 's, (Entity, &'static FormId, &'static RestPose), With<ActorBodyReady>>;

/// Sets the bones of each corpse whose body scene is ready, once. A body without one of the bones is
/// reported and left as it is, because half a pose would tear it.
fn lay_corpses_down(
    mut commands: Commands,
    corpses: PosedCorpses,
    names: Query<&Name>,
    children: Query<&Children>,
    mut transforms: Query<&mut Transform>,
) {
    for (corpse, reference, pose) in &corpses {
        commands.entity(corpse).remove::<RestPose>();
        let targets = match animation_targets(corpse, &names, &children) {
            Ok(targets) => targets,
            Err(error) => {
                warn!(
                    "corpse {:08X} keeps standing: {}",
                    reference.0,
                    error.as_str()
                );
                continue;
            }
        };
        // `NPC L Calf [LClf]` in the skeleton is `NPC L Calf` here.
        let bone = |wanted: &str| {
            targets.iter().map(|target| target.entity).find(|entity| {
                names
                    .get(*entity)
                    .is_ok_and(|name| name.split(" [").next() == Some(wanted))
            })
        };
        let bones: Option<Vec<Entity>> = BONES.iter().map(|(_, name)| bone(name)).collect();
        let Some((bones, root)) = bones.zip(bone(ROOT_BONE)) else {
            warn!(
                "corpse {:08X} keeps standing: its body lacks a posed bone",
                reference.0
            );
            continue;
        };
        for (entity, rotation) in bones.into_iter().zip(pose.rotations).skip(1) {
            if let Ok(mut transform) = transforms.get_mut(entity) {
                transform.rotation = rotation;
            }
        }
        if let Ok(mut transform) = transforms.get_mut(root) {
            transform.translation = pose.hips;
            transform.rotation = pose.rotations[0];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        actor_animation::ANIMATION_ROOT_NODE,
        actors::{ActorResolution, ActorSex},
    };
    use shared::records::ArchivedSubRecord;
    use std::f32::consts::FRAC_PI_2;

    const CORPSE: u32 = 0x10;

    fn xrgd(hips: Vec3, body: Vec3, bone: Vec3) -> Vec<u8> {
        let mut data = Vec::new();
        for (index, (part, _)) in BONES.into_iter().enumerate() {
            let (position, angles) = if index == 0 {
                (hips, body)
            } else {
                (Vec3::ZERO, bone)
            };
            data.extend([part, 0, 0, 0]);
            for value in position.to_array().into_iter().chain(angles.to_array()) {
                data.extend(value.to_le_bytes());
            }
        }
        data
    }

    /// On its back: the skeleton's up axis turned to the horizontal.
    fn lying() -> Vec<u8> {
        xrgd(Vec3::ZERO, Vec3::new(-FRAC_PI_2, 0.0, 0.0), Vec3::ZERO)
    }

    #[test]
    fn a_pose_reads_with_the_placement_convention() {
        let angles = Vec3::new(0.3, -0.7, 1.1);
        let pose = RestPose::read(&xrgd(Vec3::Z, angles, Vec3::ZERO)).unwrap();
        assert_eq!(pose.hips, Vec3::Z);
        let basis = Quat::from_array(shared::coordinates::CREATION_TO_RUNTIME_ROTATION);
        let placed = Quat::from_array(shared::coordinates::creation_euler_to_runtime_quaternion(
            angles.to_array(),
        ));
        assert!((basis * pose.rotations[0] * basis.inverse()).angle_between(placed) < 1e-3);
    }

    #[test]
    fn another_bone_list_or_broken_numbers_give_no_pose() {
        assert!(RestPose::read(&lying()).is_some());
        let mut bumper = lying();
        bumper.extend([0; ENTRY_LEN]);
        assert!(RestPose::read(&bumper).is_some());
        bumper.extend([0; ENTRY_LEN]);
        assert_eq!(RestPose::read(&bumper), None, "two more entries");

        let mut creature = lying();
        creature[ENTRY_LEN] = 0;
        assert_eq!(RestPose::read(&creature), None, "another part order");
        assert_eq!(RestPose::read(&lying()[..ENTRY_LEN * 17]), None);
        assert_eq!(RestPose::read(&lying()[..ENTRY_LEN * 18 - 1]), None);
        assert_eq!(
            RestPose::read(&xrgd(Vec3::Z * 2357.0, Vec3::ZERO, Vec3::ZERO)),
            None
        );
        assert_eq!(
            RestPose::read(&xrgd(Vec3::ZERO, Vec3::ZERO, Vec3::NAN)),
            None
        );
    }

    #[test]
    fn only_actors_that_start_dead_have_a_pose() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE actor_models(id INTEGER PRIMARY KEY);
                 INSERT INTO actor_models VALUES(1);
                 CREATE TABLE \"references\"(id INTEGER PRIMARY KEY, base_form_id INTEGER,
                     header_flags INTEGER, data BLOB);",
            )
            .unwrap();
        let record = rkyv::to_bytes::<rkyv::rancor::Error>(&ArchivedRecordData {
            subrecords: vec![ArchivedSubRecord {
                tag: *b"XRGD",
                data: lying(),
            }],
        })
        .unwrap();
        // A corpse, a living actor, and an object whose record gives the flag another meaning.
        for (id, base, flags) in [(CORPSE, 1, 0x200), (0x11, 1, 0x400), (0x12, 2, 0x200)] {
            connection
                .execute(
                    "INSERT INTO \"references\" VALUES(?1,?2,?3,?4)",
                    rusqlite::params![id, base, flags, record.as_slice()],
                )
                .unwrap();
        }
        let poses = RestPoses::read(&connection).unwrap();
        assert_eq!(poses.0.into_keys().collect::<Vec<_>>(), [CORPSE]);
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins).add_systems(
            Update,
            (find_corpses, lay_corpses_down)
                .chain()
                .run_if(resource_exists::<RestPoses>),
        );
        app
    }

    fn poses() -> RestPoses {
        RestPoses(HashMap::from([(CORPSE, RestPose::read(&lying()).unwrap())]))
    }

    /// An actor with a small body: hips, spine, and every other posed bone below the spine.
    fn actor(app: &mut App, reference: u32, skipped: Option<&str>) -> (Entity, Vec<Entity>) {
        let world = app.world_mut();
        let actor = world
            .spawn((
                FormId(reference),
                Actor {
                    base_form_id: 1,
                    race_id: 1,
                    sex: ActorSex::Male,
                    resolution: ActorResolution::Body,
                },
                ActorDrive::default(),
                AnimationPlayer::default(),
                ActorBodyReady,
            ))
            .id();
        let mut bone = |name: &str, height: f32, parent: Entity| {
            world
                .spawn((
                    Name::new(name.to_owned()),
                    Transform::from_xyz(0.0, 0.0, height),
                    ChildOf(parent),
                ))
                .id()
        };
        let basis = bone(ANIMATION_ROOT_NODE, 0.0, actor);
        let root = bone("NPC COM [COM ]", 68.0, basis);
        let mut bones = vec![root];
        for (_, name) in BONES {
            if skipped != Some(name) {
                bones.push(bone(&format!("{name} [Abcd]"), 20.0, root));
            }
        }
        (actor, bones)
    }

    /// Bone heights in the skeleton's axes.
    fn heights(app: &App, bones: &[Entity]) -> Vec<f32> {
        let transform = |entity: &Entity| *app.world().get::<Transform>(*entity).unwrap();
        let root = transform(&bones[0]);
        bones[1..]
            .iter()
            .map(|bone| (root * transform(bone)).translation.z)
            .collect()
    }

    #[test]
    fn a_corpse_lies_down_and_the_living_keep_standing() {
        let mut app = app();
        // The corpse is there before the poses are, as when the cell loads first.
        let (corpse, corpse_bones) = actor(&mut app, CORPSE, None);
        app.update();
        assert!(heights(&app, &corpse_bones).iter().all(|z| *z > 80.0));

        app.insert_resource(poses());
        let (living, living_bones) = actor(&mut app, 0x11, None);
        app.update();
        assert!(heights(&app, &corpse_bones).iter().all(|z| z.abs() < 1e-3));
        assert!(heights(&app, &living_bones).iter().all(|z| *z > 80.0));
        assert!(!app.world().entity(corpse).contains::<AnimationPlayer>());
        assert!(!app.world().entity(corpse).contains::<ActorDrive>());
        assert!(app.world().entity(living).contains::<AnimationPlayer>());

        // One that streams in later.
        let (_, later) = actor(&mut app, CORPSE, None);
        app.update();
        assert!(heights(&app, &later).iter().all(|z| z.abs() < 1e-3));
    }

    #[test]
    fn a_body_without_a_posed_bone_is_left_whole() {
        let mut app = app();
        app.insert_resource(poses());
        let (_, bones) = actor(&mut app, CORPSE, Some("NPC L Hand"));
        app.update();
        assert!(heights(&app, &bones).iter().all(|z| *z > 80.0));
    }
}
