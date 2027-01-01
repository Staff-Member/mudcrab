use super::*;
use crate::actors::{ActorResolution, ActorSex};
use rusqlite::Connection;
use shared::records::ArchivedSubRecord;
use std::f32::consts::FRAC_PI_2;

const CORPSE: u32 = 0x10;
const RACE: u32 = 1;
const PEOPLE: &str = "actors/character/character assets/skeleton.nif";

fn read_pose(data: &[u8]) -> Option<RestPose> {
    RestPose::new(&read_entries(data)?, PEOPLE)
}

/// One corpse of a race with this skeleton, and the references that lend a pose.
fn corpses(skeleton: &str, stored: &[(u32, &[u8])]) -> RestPoses {
    RestPoses {
        corpses: stored
            .iter()
            .map(|(id, data)| (*id, read_entries(data).unwrap()))
            .collect(),
        skeletons: HashMap::from([(RACE, skeleton.to_owned())]),
    }
}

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
    let pose = read_pose(&xrgd(Vec3::Z, angles, Vec3::ZERO)).unwrap();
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
            let pose = read_pose(&data).unwrap();
            assert_eq!(pose.bones.len(), list.len() - 1);
            for (index, (bone, _, rotation)) in pose.bones.iter().enumerate() {
                assert_eq!(*bone, list[index + 1].1);
                let expected = Quat::from_rotation_z((index + 1) as f32 * -0.1);
                assert!(rotation.angle_between(expected) < 1e-3, "{bone}");
            }
        }
    }
}

#[test]
fn another_bone_list_or_broken_numbers_give_no_pose() {
    assert!(read_pose(&lying()).is_some());
    let mut bumper = lying();
    bumper.extend([0; ENTRY_LEN]);
    assert!(read_pose(&bumper).is_some());
    bumper.extend([0; ENTRY_LEN]);
    assert_eq!(read_pose(&bumper), None, "two more entries");

    let mut creature = lying();
    creature[ENTRY_LEN] = 0;
    assert_eq!(read_pose(&creature), None, "another part order");
    assert_eq!(read_pose(&lying()[..ENTRY_LEN * 17]), None);
    assert_eq!(read_pose(&lying()[..ENTRY_LEN * 18 - 1]), None);
    assert_eq!(
        read_pose(&xrgd(Vec3::Z * 2357.0, Vec3::ZERO, Vec3::ZERO)),
        None
    );
    assert_eq!(read_pose(&xrgd(Vec3::ZERO, Vec3::ZERO, Vec3::NAN)), None);
}

#[test]
fn only_actors_that_start_dead_have_a_pose() {
    let connection = Connection::open_in_memory().unwrap();
    connection
        .execute_batch(
            "CREATE TABLE actor_models(id INTEGER PRIMARY KEY);
             INSERT INTO actor_models VALUES(1);
             CREATE TABLE race_animation_sources(race_id INTEGER, sex TEXT, skeleton_nif TEXT);
             INSERT INTO race_animation_sources VALUES(7,'male','meshes/actors/bear/x.nif'),
                 (8,'male',NULL);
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
    let poses = RestPoses::read(&crate::test_tables(&connection)).unwrap();
    assert_eq!(poses.corpses.into_keys().collect::<Vec<_>>(), [CORPSE]);
    assert_eq!(poses.skeletons[&7], "actors/bear/x.nif");

    // An older database has no skeletons, and its corpses still lie down.
    connection
        .execute_batch("DROP TABLE race_animation_sources")
        .unwrap();
    let poses = RestPoses::read(&crate::test_tables(&connection)).unwrap();
    assert!(poses.corpses.contains_key(&CORPSE) && poses.skeletons.is_empty());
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
    corpses(PEOPLE, &[(CORPSE, &lying())])
}

/// A person with a small body: hips, spine, and every other posed bone below the spine.
fn actor(app: &mut App, reference: u32, skipped: Option<&str>) -> (Entity, Vec<Entity>) {
    let bones: Vec<String> = PERSON
        .iter()
        .filter(|(_, name)| skipped != Some(*name))
        .map(|(_, name)| format!("{name} [Abcd]"))
        .collect();
    body(app, reference, "NPC COM [COM ]", &bones)
}

/// An actor whose bones all hang 20 units above the root one, which hangs 68 above the ground.
fn body<T: AsRef<str>>(
    app: &mut App,
    reference: u32,
    root: &str,
    names: &[T],
) -> (Entity, Vec<Entity>) {
    let world = app.world_mut();
    let actor = world
        .spawn((
            FormId(reference),
            Actor {
                base_form_id: 1,
                race_id: RACE,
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
    let root = bone(root, 68.0, basis);
    let mut bones = vec![root];
    bones.extend(names.iter().map(|name| bone(name.as_ref(), 20.0, root)));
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
        app.insert_resource(corpses(PEOPLE, &[(CORPSE, &data)]));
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
        app.insert_resource(corpses(PEOPLE, &[(CORPSE, &data)]));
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

/// A creature's list: the root on its side, the others 20 units along it, all with part 0.
fn creature_xrgd(offsets: &[Vec3]) -> Vec<u8> {
    let mut data = Vec::new();
    for (index, offset) in offsets.iter().enumerate() {
        let angles = if index == 0 {
            Vec3::X * -FRAC_PI_2
        } else {
            Vec3::ZERO
        };
        data.extend([0; 4]);
        for value in offset.to_array().into_iter().chain(angles.to_array()) {
            data.extend(value.to_le_bytes());
        }
    }
    data
}

fn order_of(skeletons: &str, marked: bool) -> &'static creatures::BoneOrder {
    CREATURES
        .iter()
        .find(|order| order.skeletons == skeletons && order.mark.is_some() == marked)
        .unwrap()
}

#[test]
fn each_creature_list_starts_with_its_root_and_names_a_bone_once() {
    for (index, order) in CREATURES.iter().enumerate() {
        let mut names: Vec<&str> = order.bones.to_vec();
        names.retain(|name| !name.is_empty());
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count, "{}", order.skeletons);
        // A list without a mark takes every corpse, so none may follow it.
        assert!(
            CREATURES[..index]
                .iter()
                .all(|earlier| earlier.skeletons != order.skeletons || earlier.mark.is_some())
        );
    }
}

#[test]
fn an_animal_lies_down_by_the_order_of_its_skeleton() {
    let order = order_of("actors/skeever/", false);
    let mut offsets = vec![Vec3::Z * 20.0; order.bones.len()];
    offsets[0] = Vec3::ZERO;
    let data = creature_xrgd(&offsets);
    let mut app = app();
    app.insert_resource(corpses(
        "actors/skeever/character assets/skeleton.nif",
        &[(CORPSE, &data)],
    ));
    let (_, bones) = body(&mut app, CORPSE, order.bones[0], &order.bones[1..]);
    app.update();
    assert!(heights(&app, &bones).iter().all(|z| z.abs() < 1e-3));
}

#[test]
fn a_pose_saved_for_another_animal_is_not_used() {
    let order = order_of("actors/skeever/", false);
    let mut offsets = vec![Vec3::Y * 50.0; order.bones.len()];
    offsets[0] = Vec3::ZERO;
    let data = creature_xrgd(&offsets);
    let mut app = app();
    app.insert_resource(corpses("actors/skeever/", &[(CORPSE, &data)]));
    let (_, bones) = body(&mut app, CORPSE, order.bones[0], &order.bones[1..]);
    app.update();
    assert!(heights(&app, &bones).iter().all(|z| *z > 80.0));
}

#[test]
fn an_earlier_list_is_told_by_its_marked_offset() {
    let skeleton = "actors/dwarvenspider/";
    let (earlier, current) = (order_of(skeleton, true), order_of(skeleton, false));
    let (index, offset) = earlier.mark.unwrap();
    let mut offsets = vec![Vec3::ZERO; earlier.bones.len()];
    let last = |offsets: &[Vec3]| {
        let entries = read_entries(&creature_xrgd(offsets)).unwrap();
        RestPose::new(&entries, skeleton).unwrap().bones[index - 1].0
    };
    assert_eq!(last(&offsets), current.bones[index]);
    offsets[index] = Vec3::from_array(offset);
    assert_eq!(last(&offsets), earlier.bones[index]);
}

#[test]
fn an_entry_without_a_bone_moves_nothing() {
    // The first body of a giant is its bumper; the second carries it.
    let order = order_of("actors/giant/", false);
    assert_eq!(order.bones[0], "");
    let entries = read_entries(&creature_xrgd(&vec![Vec3::ZERO; order.bones.len()])).unwrap();
    let pose = RestPose::new(&entries, order.skeletons).unwrap();
    assert_eq!(pose.root, order.bones[1]);
    assert_eq!(pose.bones.len(), order.bones.len() - 2);
}

#[test]
fn only_loose_bodies_come_apart_and_broken_offsets_stay_attached() {
    let skeletons = "actors/draugr/character assets/skeletons.nif";
    for (skeleton, apart) in [(skeletons, true), (PEOPLE, false)] {
        let mut data = xrgd_of(LOOSE_SKELETON, Vec3::ZERO, Vec3::ZERO, Vec3::ZERO);
        for (index, x) in [(1_usize, 90.0_f32), (2, 900.0)] {
            data[index * ENTRY_LEN + 4..][..4].copy_from_slice(&x.to_le_bytes());
        }
        let mut app = app();
        app.insert_resource(corpses(skeleton, &[(CORPSE, &data)]));
        let (_, bones) = actor(&mut app, CORPSE, None);
        app.update();
        let place = |index: usize| {
            app.world()
                .get::<Transform>(bones[index + 1])
                .unwrap()
                .translation
        };
        let attached = Vec3::Z * 20.0;
        assert_eq!(place(1), if apart { Vec3::X * 90.0 } else { attached });
        assert_eq!(place(2), attached);
    }
}

#[test]
fn a_corpse_without_a_resting_pose_borrows_one() {
    let (lender, height) = BORROWED[0].1[CORPSE as usize % BORROWED[0].1.len()];
    let standing = xrgd(Vec3::Z * 68.0, Vec3::ZERO, Vec3::ZERO);
    for own in [&[][..], &standing] {
        let mut app = app();
        app.insert_resource(corpses(PEOPLE, &[(CORPSE, own), (lender, &lying())]));
        let (_, bones) = actor(&mut app, CORPSE, None);
        app.update();
        assert!(
            heights(&app, &bones)
                .iter()
                .all(|z| (z - height).abs() < 1e-3)
        );
    }
}

#[test]
fn the_bones_above_the_root_do_not_move_the_body() {
    let mut app = app();
    app.insert_resource(poses());
    let (_, bones) = actor(&mut app, CORPSE, None);
    let world = app.world_mut();
    let basis = world.get::<ChildOf>(bones[0]).unwrap().parent();
    let above = Transform::from_xyz(3.0, 0.0, 9.0).with_rotation(Quat::from_rotation_y(0.5));
    let holder = world
        .spawn((Name::new("NPC Root [Root]"), above, ChildOf(basis)))
        .id();
    world.entity_mut(bones[0]).insert(ChildOf(holder));
    app.update();
    let root = above * *app.world().get::<Transform>(bones[0]).unwrap();
    assert!(root.translation.length() < 1e-3);
    assert!(
        root.rotation
            .angle_between(Quat::from_rotation_x(FRAC_PI_2))
            < 1e-3
    );
}
