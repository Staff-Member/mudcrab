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
//! Khajiit and Argonians with a tail, werewolves, Falmer, and skeletons with a jaw or without a neck
//! body of their own. A person can store the list with a tail too. [`CREATURES`] holds those of animals
//! and machines.
//!
//! Most bodies hang together, so only rotations are applied: some corpses were saved with an earlier
//! skeleton of slightly other proportions. Skeletons and Dwarven machines come apart, and their
//! stored offsets are applied too ([`COME_APART`]).
//!
//! A corpse with no `XRGD`, or one saved in the skeleton's standing pose, has no authored resting
//! pose. It borrows one from [`BORROWED`].

mod creatures;

use crate::{
    actor_animation::{ANIMATION_ROOT_NODE, ActorBodyReady, ActorClips, animation_targets},
    actor_drive::{ActorDrive, ActorGait, ActorGaitNodes},
    actors::Actor,
    config::EngineConfig,
    world::{components::FormId, database::ACTOR_STARTS_DEAD},
};
use bevy::prelude::*;
use creatures::CREATURES;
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

/// Loose skeletons number their neck as a part of the head.
const LOOSE_SKELETON: BoneList = &[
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
    (1, "NPC Neck"),
    (1, "NPC Head"),
    (11, "NPC R UpperArm"),
    (12, "NPC R Forearm"),
    (13, "NPC R Hand"),
    (5, "NPC L UpperArm"),
    (6, "NPC L Forearm"),
    (7, "NPC L Hand"),
];

/// Every known order of the two-legged skeletons. No list with its optional last entry matches another.
const LISTS: [BoneList; 6] = [PERSON, FALMER, BEAST, WEREWOLF, SKELETON, LOOSE_SKELETON];

const JAW: &str = "NPC Head [Jaw]";

/// Bones a body may lack: people store the list with a tail too, and not every skull has a jaw.
fn is_optional(bone: &str) -> bool {
    bone == JAW || bone.starts_with("TailBone")
}

/// Skeletons whose stored offsets are applied: pieces of these bodies lie apart in the pack.
const COME_APART: [&str; 4] = [
    "actors/draugr/character assets/skeletons.nif",
    "actors/dwarvenspherecenturion/",
    "actors/dwarvenspider/",
    "actors/dwarvensteamcenturion/",
];

/// STAND-IN(#1028): keeps a few poses of other corpses of the pack, taken from the flattest ones,
/// until the engine has ragdolls (#400) that fall as the game lets them. Per skeleton: the
/// references that lend their pose, and how far above the ground each holds the body.
const BORROWED: &[(&str, &[(u32, f32)])] = &[
    (
        "actors/character/",
        &[
            (0x0002C3BF, 13.0),
            (0x0004817C, 10.0),
            (0x000C9161, 11.0),
            (0x02019FFD, 11.0),
        ],
    ),
    (
        "actors/draugr/character assets/skeletons.nif",
        &[(0x0007503E, 11.0), (0x0008BA07, 10.0), (0x001093A8, 10.0)],
    ),
    (
        "actors/draugr/",
        &[(0x0006A74C, 10.0), (0x0004192D, 10.0), (0x000D5494, 10.0)],
    ),
    (
        "actors/falmer/",
        &[(0x0005E975, 11.0), (0x0200F73A, 14.0), (0x0008E9F7, 12.0)],
    ),
    ("actors/hagraven/", &[(0x0005F341, 20.0)]),
    ("actors/werewolfbeast/", &[(0x000ECB4A, 16.0)]),
    ("actors/dwarvenspherecenturion/", &[(0x0006662F, 24.0)]),
    ("actors/deer/", &[(0x0009838A, 22.0), (0x0003EA48, 30.0)]),
    ("actors/goat/", &[(0x000F50AF, 17.0), (0x0001B9DF, 17.0)]),
    ("actors/skeever/", &[(0x06000A43, 15.0), (0x0003B9EE, 16.0)]),
    ("actors/slaughterfish/", &[(0x0006AA29, 8.0)]),
];

/// The bone that carries both the hips and the spine. It has no body of its own, and it sits where
/// the hips do, so the first entry moves this bone and the hips follow.
const ROOT_BONE: &str = "NPC COM";

/// Length of one `XRGD` entry.
const ENTRY_LEN: usize = 28;

/// Offsets longer than this, in game units, are broken numbers: the body is about 130 units long,
/// and one corpse in the pack stores its hips 2,357 units away.
const MAX_OFFSET: f32 = 256.0;

/// How far a stored offset may be from the bone's own, in game units, to count as the same bone.
/// Bodies saved with an earlier skeleton differ by a few units.
const SAME_OFFSET: f32 = 6.0;

/// One entry of `XRGD`, in the skeleton's own (Creation) axes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Entry {
    part: u8,
    offset: Vec3,
    rotation: Quat,
}

/// Reads `XRGD`. `None` for unusable numbers.
fn read_entries(data: &[u8]) -> Option<Vec<Entry>> {
    let (entries, rest) = data.as_chunks::<ENTRY_LEN>();
    if !rest.is_empty() {
        return None;
    }
    entries
        .iter()
        .map(|entry| {
            let vector = |start: usize| {
                Vec3::from_array([0, 4, 8].map(|axis| {
                    let at = start + axis;
                    f32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]])
                }))
            };
            let (offset, angles) = (vector(4), vector(16));
            (offset.is_finite() && angles.is_finite()).then(|| Entry {
                part: entry[0],
                offset,
                rotation: Quat::from_rotation_x(-angles.x)
                    * Quat::from_rotation_y(-angles.y)
                    * Quat::from_rotation_z(-angles.z),
            })
        })
        .collect()
}

/// A corpse's pose in the skeleton's own (Creation) axes.
#[derive(Debug, Clone, PartialEq)]
struct RestPose {
    /// The bone that carries the whole body.
    root: &'static str,
    hips: Vec3,
    /// The whole body's rotation in the actor's frame.
    body: Quat,
    /// The other bones, each with its offset and rotation from its parent.
    bones: Vec<(&'static str, Vec3, Quat)>,
    /// Whether the offsets are applied: see [`COME_APART`].
    comes_apart: bool,
    /// Whether the entries were named by the skeleton alone, without part numbers to confirm them.
    by_skeleton: bool,
}

impl RestPose {
    /// Names the bones of `entries` for a skeleton file below `meshes/`. `None` for an order that
    /// is not known and for hips far away.
    fn new(entries: &[Entry], skeleton: &str) -> Option<Self> {
        let creature = CREATURES.iter().find(|order| {
            skeleton.starts_with(order.skeletons)
                && order.mark.is_none_or(|(index, offset)| {
                    entries.get(index).is_some_and(|entry| {
                        entry.offset.distance(Vec3::from_array(offset)) < SAME_OFFSET
                    })
                })
        });
        let ((root, first), bodies) = if let Some(order) = creature {
            if entries.len() * 2 < order.bones.len() {
                return None;
            }
            let mut bodies = entries
                .iter()
                .zip(order.bones)
                .filter(|(_, bone)| !bone.is_empty())
                .map(|(entry, bone)| (*bone, entry));
            let (bone, root) = bodies.next()?;
            ((bone, root), bodies.collect::<Vec<_>>())
        } else {
            let list = LISTS.into_iter().find(|list| is_list(entries, list))?;
            let (first, others) = entries.split_first()?;
            let bones = list[1..].iter().map(|(_, bone)| *bone);
            ((ROOT_BONE, first), bones.zip(others).collect())
        };
        let bones = bodies
            .into_iter()
            .map(|(bone, entry)| (bone, entry.offset, entry.rotation))
            .collect();
        (first.offset.length() <= MAX_OFFSET).then_some(Self {
            root,
            hips: first.offset,
            body: first.rotation,
            bones,
            comes_apart: COME_APART.iter().any(|start| skeleton.starts_with(start)),
            by_skeleton: creature.is_some(),
        })
    }

    /// Where each bone of this pose goes on a body. `transform` gives the bones as the skeleton
    /// stands, and `carrier` the frame that the root bone hangs from.
    fn lay(
        &self,
        bone: impl Fn(&str) -> Option<Entity>,
        transform: impl Fn(Entity) -> Option<Transform>,
        carrier: impl Fn(Entity) -> Transform,
    ) -> Result<Vec<(Entity, Transform)>, &'static str> {
        const LACKS_BONE: &str = "its body lacks a posed bone";
        let root = bone(self.root).ok_or(LACKS_BONE)?;
        let carrier = carrier(root);
        let standing = carrier * transform(root).ok_or(LACKS_BONE)?;
        let turned = self.body * standing.rotation.inverse();
        if self.hips.distance(standing.translation) < 1.0
            && (turned * Vec3::Z).angle_between(Vec3::Z) < 0.1
        {
            return Err("it was saved standing");
        }
        let mut laid = Vec::with_capacity(self.bones.len() + 1);
        let mut same = 0;
        for (name, offset, rotation) in &self.bones {
            let Some(entity) = bone(name) else {
                if is_optional(name) {
                    continue;
                }
                return Err(LACKS_BONE);
            };
            let mut placed = transform(entity).ok_or(LACKS_BONE)?;
            let distance = placed.translation.distance(*offset);
            same += usize::from(distance < SAME_OFFSET);
            if self.comes_apart && distance <= MAX_OFFSET {
                placed.translation = *offset;
            }
            placed.rotation = *rotation;
            laid.push((entity, placed));
        }
        if self.by_skeleton && same * 2 < laid.len() {
            return Err("its pose was saved for another body");
        }
        let inverse = carrier.compute_affine().inverse();
        let mut placed = transform(root).ok_or(LACKS_BONE)?;
        placed.translation = inverse.transform_point3(self.hips);
        placed.rotation = carrier.rotation.inverse() * self.body;
        laid.push((root, placed));
        Ok(laid)
    }
}

/// Whether `entries` are stored in the order of `list`. One more entry with part 0 may follow: the
/// character's bumper, which moves no bone.
fn is_list(entries: &[Entry], list: BoneList) -> bool {
    entries
        .split_at_checked(list.len())
        .is_some_and(|(bones, extra)| {
            matches!(extra, [] | [Entry { part: 0, .. }])
                && bones
                    .iter()
                    .zip(list)
                    .all(|(entry, (part, _))| entry.part == *part)
        })
}

/// The poses to try on a corpse, best first.
#[derive(Component, Debug, Clone, PartialEq)]
struct Corpse(Vec<RestPose>);

/// What the pack stores about the placed corpses.
#[derive(Resource, Debug, Default)]
struct RestPoses {
    /// The `XRGD` entries by reference FormID, empty for a corpse without a usable list.
    corpses: HashMap<u32, Vec<Entry>>,
    /// The skeleton file of each race, below `meshes/`.
    skeletons: HashMap<u32, String>,
}

impl RestPoses {
    fn open(path: &Path) -> rusqlite::Result<Self> {
        Self::read(&Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)
    }

    fn read(connection: &Connection) -> rusqlite::Result<Self> {
        // The skeletons of the two sexes lie in directories that sort the same way here. A few races
        // have none, and an older database lacks the whole table.
        let known: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master \
             WHERE type='table' AND name='race_animation_sources')",
            [],
            |row| row.get(0),
        )?;
        let skeletons = if known {
            connection
                .prepare(
                    "SELECT race_id, skeleton_nif FROM race_animation_sources \
                     WHERE skeleton_nif IS NOT NULL ORDER BY sex",
                )?
                .query_map([], |row| {
                    let path: String = row.get(1)?;
                    Ok((
                        row.get(0)?,
                        path.strip_prefix("meshes/").unwrap_or(&path).to_owned(),
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?
        } else {
            HashMap::new()
        };
        let mut statement = connection.prepare(
            "SELECT r.id, r.data FROM \"references\" r \
             JOIN actor_models a ON a.id=r.base_form_id WHERE r.header_flags & ?1",
        )?;
        let mut rows = statement.query([ACTOR_STARTS_DEAD])?;
        let mut corpses = HashMap::new();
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
            let entries = record
                .subrecords
                .iter()
                .find(|field| &field.tag == b"XRGD")
                .and_then(|field| read_entries(&field.data));
            // silent-ok: a corpse without its own pose data keeps an empty list.
            corpses.insert(reference, entries.unwrap_or_default());
        }
        Ok(Self { corpses, skeletons })
    }

    /// The poses for a corpse of `race`: its own, then a borrowed one. `None` for the living.
    fn of(&self, reference: u32, race: u32) -> Option<Vec<RestPose>> {
        let own = self.corpses.get(&reference)?;
        let skeleton = self.skeletons.get(&race).map_or("", String::as_str);
        let borrowed = BORROWED
            .iter()
            .find(|(start, _)| skeleton.starts_with(start))
            .and_then(|(_, lenders)| {
                let (lender, height) = lenders[reference as usize % lenders.len()];
                let pose = RestPose::new(self.corpses.get(&lender)?, skeleton)?;
                Some(RestPose {
                    hips: Vec3::Z * height,
                    ..pose
                })
            });
        Some(
            RestPose::new(own, skeleton)
                .into_iter()
                .chain(borrowed)
                .collect(),
        )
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
            let authored = poses.corpses.values().filter(|entries| !entries.is_empty());
            info!(
                "{} of {} corpses have an authored resting pose",
                authored.count(),
                poses.corpses.len()
            );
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

/// Gives each newly spawned corpse its poses and takes its clips away. The first run also looks at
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
        let Some(poses) = poses.of(reference.0, actor.race_id) else {
            continue;
        };
        if poses.is_empty() {
            warn!("corpse {:08X} keeps standing: no known pose", reference.0);
            continue;
        }
        commands
            .entity(entity)
            .remove::<LivingComponents>()
            .insert(Corpse(poses));
    }
}

type PosedCorpses<'w, 's> =
    Query<'w, 's, (Entity, &'static FormId, &'static Corpse), With<ActorBodyReady>>;

/// Sets the bones of each corpse whose body scene is ready, once. A body that no pose fits is
/// reported and left as it is, because half a pose would tear it.
fn lay_corpses_down(
    mut commands: Commands,
    corpses: PosedCorpses,
    names: Query<&Name>,
    children: Query<&Children>,
    parents: Query<&ChildOf>,
    mut transforms: Query<&mut Transform>,
) {
    for (corpse, reference, Corpse(poses)) in &corpses {
        commands.entity(corpse).remove::<Corpse>();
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
        // silent-ok: a bone that is gone has no transform to read.
        let transform = |entity: Entity| transforms.get(entity).ok().copied();
        // The bones above the root one, below the node that turns the skeleton's axes.
        let carrier = |root: Entity| {
            parents
                .iter_ancestors(root)
                .take_while(|entity| {
                    names
                        .get(*entity)
                        .is_ok_and(|name| name.as_str() != ANIMATION_ROOT_NODE)
                })
                .filter_map(transform)
                .fold(Transform::IDENTITY, |below, above| above * below)
        };
        let laid = poses
            .iter()
            .map(|pose| pose.lay(bone, transform, carrier))
            .reduce(|best, next| best.or(next));
        match laid {
            Some(Ok(bones)) => {
                for (entity, placed) in bones {
                    if let Ok(mut transform) = transforms.get_mut(entity) {
                        *transform = placed;
                    }
                }
            }
            Some(Err(reason)) => warn!("corpse {:08X} keeps standing: {reason}", reference.0),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests;
