//! The authored resting pose of an actor that is placed dead.
//!
//! An `ACHR` with the `Starts Dead` header flag usually carries `XRGD`: one 28-byte entry per
//! ragdoll body, with a biped part number (1 byte and 3 unused), a position and three angles. The
//! engine has no ragdoll, so it lays the body's own bones into that pose once and plays no clip.
//!
//! What the converted pack shows, over the 908 human-shaped corpses whose race resolves:
//! - The entries follow the ragdoll bodies of the race's `skeleton.nif`, in file order. The median position of each entry is the
//!   offset of that bone from its parent in the skeleton, so an entry is relative to the parent bone.
//! - The angles use the convention of `REFR/DATA` (`Rx(-x) * Ry(-y) * Rz(-z)`, see
//!   [`shared::coordinates::creation_euler_to_runtime_quaternion`]). With it the bodies lie flat,
//!   and calves, forearms and spine stay within a few degrees of the skeleton's rest rotation. The
//!   other axis orders and signs do neither.
//! - The first entry places the hips in the actor's own frame. It is almost always the origin; a
//!   few corpses store the hip height of a standing skeleton.
//!
//! [`LISTS`] holds the orders of the two-legged skeletons, read from those files: people and draugr,
//! Khajiit and Argonians with a tail, werewolves, Falmer, and skeletons with a jaw. A person can store
//! the list with a tail too. Other creatures keep their bind pose, because the pack does not hold the
//! ragdolls that name their bones. So do 30 skeletons whose neck has part 1: most of them store bones
//! lying apart, and only rotations are applied here. A corpse with no `XRGD` has no authored pose at
//! all: the game lets its ragdoll fall.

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

/// One order of `XRGD` entries: the biped part number and skeleton bone of each.
type BoneList = &'static [(u8, &'static str)];

/// Builds a [`BoneList`] from the legs up. The lists differ in the part numbers of the upper spine,
/// in the bodies between the legs and the spine, and in those after the head.
macro_rules! bone_list {
    (tail: [$($tail:expr),*], spine: [$spine1:literal, $spine2:literal], jaw: [$($jaw:expr),*]) => {
        &[
            (2, "NPC Pelvis"),
            (8, "NPC L Thigh"),
            (9, "NPC L Calf"),
            (10, "NPC L Foot"),
            (14, "NPC R Thigh"),
            (15, "NPC R Calf"),
            (16, "NPC R Foot"),
            $($tail,)*
            (2, "NPC Spine"),
            ($spine1, "NPC Spine1"),
            ($spine2, "NPC Spine2"),
            (0, "NPC Neck"),
            (1, "NPC Head"),
            $($jaw,)*
            (11, "NPC R UpperArm"),
            (12, "NPC R Forearm"),
            (13, "NPC R Hand"),
            (5, "NPC L UpperArm"),
            (6, "NPC L Forearm"),
            (7, "NPC L Hand"),
        ]
    };
}

const PERSON: BoneList = bone_list!(tail: [], spine: [3, 4], jaw: []);
const FALMER: BoneList = bone_list!(tail: [], spine: [2, 2], jaw: []);
const BEAST: BoneList = bone_list!(
    tail: [
        (0, "TailBone01"),
        (0, "TailBone02"),
        (0, "TailBone03"),
        (0, "TailBone04"),
        (0, "TailBone05")
    ],
    spine: [3, 4],
    jaw: []
);
const WEREWOLF: BoneList = bone_list!(
    tail: [
        (2, "TailBone01"),
        (2, "TailBone02"),
        (2, "TailBone03"),
        (2, "TailBone04"),
        (2, "TailBone05")
    ],
    spine: [3, 4],
    jaw: []
);
const SKELETON: BoneList = bone_list!(tail: [], spine: [3, 4], jaw: [(1, JAW)]);

/// Every known order. No list with its optional last entry matches another.
const LISTS: [BoneList; 5] = [PERSON, FALMER, BEAST, WEREWOLF, SKELETON];

const JAW: &str = "NPC Head [Jaw]";

/// Bones a body may lack: people store the list with a tail too, and not every skull has a jaw.
fn is_optional(bone: &str) -> bool {
    bone == JAW || bone.starts_with("TailBone")
}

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
    /// The whole body's rotation in the actor's frame.
    body: Quat,
    /// The other bones, each with its rotation from its parent.
    bones: Vec<(&'static str, Quat)>,
}

impl RestPose {
    /// Reads `XRGD`. `None` for a bone list outside [`LISTS`] and for unusable numbers. One more
    /// entry with part 0 may follow: the character's bumper, which moves no bone.
    fn read(data: &[u8]) -> Option<Self> {
        let (entries, rest) = data.as_chunks::<ENTRY_LEN>();
        if !rest.is_empty() {
            return None;
        }
        let list = LISTS.into_iter().find(|list| {
            entries
                .split_at_checked(list.len())
                .is_some_and(|(bones, extra)| {
                    matches!(extra, [] | [[0, ..]])
                        && bones
                            .iter()
                            .zip(*list)
                            .all(|(entry, (part, _))| entry[0] == *part)
                })
        })?;
        let vector = |entry: &[u8; ENTRY_LEN], start: usize| {
            Vec3::from_array([0, 4, 8].map(|axis| {
                let at = start + axis;
                f32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]])
            }))
        };
        let rotation = |entry: &[u8; ENTRY_LEN]| {
            let angles = vector(entry, 16);
            angles.is_finite().then(|| {
                Quat::from_rotation_x(-angles.x)
                    * Quat::from_rotation_y(-angles.y)
                    * Quat::from_rotation_z(-angles.z)
            })
        };
        let (first, others) = entries.split_first()?;
        let hips = vector(first, 4);
        let bones = others
            .iter()
            .zip(&list[1..])
            .map(|(entry, (_, bone))| Some((*bone, rotation(entry)?)))
            .collect::<Option<Vec<_>>>()?;
        let body = rotation(first)?;
        (hips.length() <= MAX_HIP_DISTANCE).then_some(Self { hips, body, bones })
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
        // `NPC L Calf [LClf]` in the skeleton is `NPC L Calf` here. The head comes before its jaw,
        // which only its full name tells apart.
        let bone = |wanted: &str| {
            targets.iter().map(|target| target.entity).find(|entity| {
                names.get(*entity).is_ok_and(|name| {
                    name.as_str() == wanted || name.split(" [").next() == Some(wanted)
                })
            })
        };
        let bones: Option<Vec<(Entity, Quat)>> = pose
            .bones
            .iter()
            .filter_map(|(name, rotation)| match bone(name) {
                Some(entity) => Some(Some((entity, *rotation))),
                None if is_optional(name) => None,
                None => Some(None),
            })
            .collect();
        let Some((bones, root)) = bones.zip(bone(ROOT_BONE)) else {
            warn!(
                "corpse {:08X} keeps standing: its body lacks a posed bone",
                reference.0
            );
            continue;
        };
        for (entity, rotation) in bones {
            if let Ok(mut transform) = transforms.get_mut(entity) {
                transform.rotation = rotation;
            }
        }
        if let Ok(mut transform) = transforms.get_mut(root) {
            transform.translation = pose.hips;
            transform.rotation = pose.body;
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
        xrgd_of(PERSON, hips, body, bone)
    }

    fn xrgd_of(list: BoneList, hips: Vec3, body: Vec3, bone: Vec3) -> Vec<u8> {
        let mut data = Vec::new();
        for (index, (part, _)) in list.iter().enumerate() {
            let (position, angles) = if index == 0 {
                (hips, body)
            } else {
                (Vec3::ZERO, bone)
            };
            data.extend([*part, 0, 0, 0]);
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
        assert!((basis * pose.body * basis.inverse()).angle_between(placed) < 1e-3);
    }

    #[test]
    fn each_list_names_its_own_bones() {
        for list in LISTS {
            // Every entry gets its own angle, so a shifted list would show.
            let mut data = xrgd_of(list, Vec3::ZERO, Vec3::ZERO, Vec3::ZERO);
            for (index, entry) in data.as_chunks_mut::<ENTRY_LEN>().0.iter_mut().enumerate() {
                entry[24..].copy_from_slice(&(index as f32 * 0.1).to_le_bytes());
            }
            for bumper in [false, true] {
                if bumper {
                    data.extend([0; ENTRY_LEN]);
                }
                let pose = RestPose::read(&data).unwrap();
                assert_eq!(pose.bones.len(), list.len() - 1);
                for (index, (bone, rotation)) in pose.bones.iter().enumerate() {
                    assert_eq!(*bone, list[index + 1].1);
                    let expected = Quat::from_rotation_z((index + 1) as f32 * -0.1);
                    assert!(rotation.angle_between(expected) < 1e-3, "{bone}");
                }
            }
        }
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
        for (_, name) in PERSON {
            if skipped != Some(*name) {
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

    #[test]
    fn a_person_with_the_list_of_a_tailed_body_lies_down_too() {
        for list in [BEAST, SKELETON] {
            let mut app = app();
            let data = xrgd_of(
                list,
                Vec3::ZERO,
                Vec3::new(-FRAC_PI_2, 0.0, 0.0),
                Vec3::ZERO,
            );
            app.insert_resource(RestPoses(HashMap::from([(
                CORPSE,
                RestPose::read(&data).unwrap(),
            )])));
            let (_, bones) = actor(&mut app, CORPSE, None);
            app.update();
            assert!(heights(&app, &bones).iter().all(|z| z.abs() < 1e-3));
        }
    }

    #[test]
    fn a_jaw_and_a_tail_turn_with_their_own_entries() {
        for (list, name) in [(BEAST, "TailBone03"), (SKELETON, JAW)] {
            let mut app = app();
            let index = list.iter().position(|(_, bone)| *bone == name).unwrap();
            let mut data = xrgd_of(list, Vec3::ZERO, Vec3::ZERO, Vec3::ZERO);
            data[index * ENTRY_LEN + 24..][..4].copy_from_slice(&0.5_f32.to_le_bytes());
            app.insert_resource(RestPoses(HashMap::from([(
                CORPSE,
                RestPose::read(&data).unwrap(),
            )])));
            let (_, bones) = actor(&mut app, CORPSE, None);
            let own = app
                .world_mut()
                .spawn((Name::new(name), Transform::default(), ChildOf(bones[0])))
                .id();
            app.update();
            let turn = |entity: Entity| {
                let transform = app.world().get::<Transform>(entity).unwrap();
                transform.rotation.angle_between(Quat::IDENTITY)
            };
            assert!((turn(own) - 0.5).abs() < 1e-3);
            assert!(bones.iter().all(|bone| turn(*bone) < 1e-3));
        }
    }
}
