use super::*;
use crate::world::actor_catalog::ActorCatalog;
use rusqlite::{Connection, params};
use shared::actor_idle_catalog::ActorIdleBinding;
use shared::actor_outfits::{BIPED_BODY, BIPED_FEET, BIPED_HANDS};
use shared::records::ArchivedSubRecord;

const CREATURE: u32 = 0x200;
const PARENT: u32 = 0x201;
const HUMAN: u32 = 0x202;
/// Slots 40 and 41, as on the skeletal dragon's skin.
const TAIL: u32 = 0xC00;

type Fields = Vec<(&'static [u8; 4], Vec<u8>)>;

struct Pack {
    connection: Connection,
    directory: tempfile::TempDir,
}

impl Pack {
    fn new() -> Self {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE actor_models (id INTEGER PRIMARY KEY, race_id INTEGER, sex TEXT,
                    skin_armo_id INTEGER, head_model TEXT, head_source TEXT, resolution TEXT,
                    skin_tone_r REAL, skin_tone_g REAL, skin_tone_b REAL, weight REAL);
                 CREATE TABLE actor_model_parts (npc_id INTEGER, slot TEXT, model_path TEXT);
                 CREATE TABLE race_animation_sources
                    (race_id INTEGER, sex TEXT, skeleton_nif TEXT, project_hkx TEXT);
                 INSERT INTO race_animation_sources VALUES
                    (512, 'male', 'meshes/c/skeleton.nif', 'meshes/c/project.hkx'),
                    (513, 'male', 'meshes/c/skeleton.nif', 'meshes/c/project.hkx'),
                    (514, 'male', 'meshes/h/skeleton.nif', 'meshes/actors/character/p.hkx');
                 CREATE TABLE records (form_id INTEGER PRIMARY KEY, record_type TEXT, data BLOB);",
            )
            .unwrap();
        let pack = Self {
            connection,
            directory: tempfile::tempdir().unwrap(),
        };
        pack.record(CREATURE, "RACE", vec![(b"RNAM", id(PARENT))]);
        pack.record(PARENT, "RACE", vec![]);
        pack.record(HUMAN, "RACE", vec![]);
        pack
    }

    fn record(&self, id: u32, kind: &str, fields: Fields) {
        let subrecords = fields
            .into_iter()
            .map(|(tag, data)| ArchivedSubRecord { tag: *tag, data })
            .collect();
        let data =
            rkyv::to_bytes::<rkyv::rancor::Error>(&ArchivedRecordData { subrecords }).unwrap();
        self.connection
            .execute(
                "INSERT INTO records VALUES (?1, ?2, ?3)",
                params![id, kind, data.as_slice()],
            )
            .unwrap();
    }

    fn actor(&self, base: u32, race: u32, skin: Option<u32>, outfit: Option<u32>) {
        self.connection
            .execute(
                "INSERT INTO actor_models(id, race_id, sex, skin_armo_id, resolution)
                 VALUES (?1, ?2, 'male', ?3, 'unresolved')",
                params![base, race, skin],
            )
            .unwrap();
        let outfit = outfit.map(|outfit| (b"DOFT", id(outfit)));
        self.record(base, "NPC_", outfit.into_iter().collect());
    }

    /// An armor of one model, whose file is in the pack.
    fn armor(&self, armor: u32, race: u32, slots: u32, model: &str) {
        self.record(armor, "ARMO", vec![(b"MODL", id(armor + 1))]);
        let fields: Fields = vec![
            (b"BOD2", [slots, 2].map(u32::to_le_bytes).concat()),
            (b"RNAM", id(race)),
            (b"MOD2", format!("{model}.nif\0").into_bytes()),
        ];
        self.record(armor + 1, "ARMA", fields);
        let file = self.directory.path().join(format!("meshes/{model}.glb"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"model").unwrap();
    }

    fn read(&self) -> ActorCatalog {
        ActorCatalog::from_connection_with_assets_root(&self.connection, self.directory.path())
    }
}

fn id(id: u32) -> Vec<u8> {
    id.to_le_bytes().to_vec()
}

fn scene(catalog: &ActorCatalog, base: u32) -> Option<String> {
    let plan = catalog.spawn_plan(catalog.get(base)?).ok()?;
    Some(plan.scene_path)
}

#[test]
fn a_race_wears_the_skin_made_for_its_armor_race_and_moves_like_it() {
    use shared::actor_idle_catalog::{PATH, VERSION};
    let pack = Pack::new();
    pack.armor(0x300, PARENT, BIPED_BODY, "c/crab");
    pack.actor(0x100, CREATURE, Some(0x300), None);
    let clip = "meshes/actor-idles/clips/idle.glb";
    let idles = ActorIdleCatalog {
        version: VERSION,
        bindings: vec![ActorIdleBinding {
            race_id: PARENT,
            sex: "male".into(),
            body_scene: "meshes/c/crab.glb".into(),
            project: "meshes/c/project.hkx".into(),
            skeleton: "meshes/c/skeleton.hkx".into(),
            race_skeleton_nif: "meshes/c/skeleton.nif".into(),
            source: "meshes/c/idle.hkx".into(),
            scene: clip.into(),
            bound_tracks: 1,
            moving_bound_tracks: 1,
            skipped_tracks: Vec::new(),
            clips: Default::default(),
        }],
        ..Default::default()
    };
    let root = pack.directory.path();
    std::fs::create_dir_all(root.join("meshes/actor-idles/clips")).unwrap();
    std::fs::write(root.join(clip), b"clip").unwrap();
    std::fs::write(root.join(PATH), serde_json::to_vec(&idles).unwrap()).unwrap();

    let catalog = pack.read();
    let plan = catalog.spawn_plan(catalog.get(0x100).unwrap()).unwrap();
    assert_eq!(plan.scene_path, "meshes/c/crab.glb");
    assert_eq!(plan.actor.race_id, CREATURE);
    assert_eq!(catalog.idle_scene(&plan), Some(clip));
}

#[test]
fn a_creatures_only_model_is_its_body_whatever_slots_it_fills() {
    let pack = Pack::new();
    pack.armor(0x300, CREATURE, TAIL, "c/bones");
    pack.actor(0x100, CREATURE, Some(0x300), None);
    // A person's hair is not a body.
    pack.armor(0x310, HUMAN, TAIL, "h/hair");
    pack.actor(0x101, HUMAN, Some(0x310), None);
    let catalog = pack.read();
    assert_eq!(
        scene(&catalog, 0x100).as_deref(),
        Some("meshes/c/bones.glb")
    );
    assert_eq!(scene(&catalog, 0x101), None);
}

#[test]
fn a_race_with_made_faces_is_no_creature_and_the_best_fit_wins() {
    const FACES: u32 = 0x203;
    let pack = Pack::new();
    let mut data = vec![0; 36];
    data[32] = 2;
    pack.record(FACES, "RACE", vec![(b"DATA", data)]);
    pack.connection
        .execute_batch(
            "INSERT INTO race_animation_sources VALUES
                (515, 'male', 'meshes/c/skeleton.nif', 'meshes/c/project.hkx');",
        )
        .unwrap();
    pack.armor(0x300, FACES, TAIL, "c/head");
    pack.actor(0x100, FACES, Some(0x300), None);
    // One model for the race and one for its armor race.
    pack.armor(0x310, CREATURE, TAIL, "c/own");
    pack.armor(0x320, PARENT, TAIL, "c/parent");
    pack.connection
        .execute("DELETE FROM records WHERE form_id = ?1", [0x310])
        .unwrap();
    pack.record(
        0x310,
        "ARMO",
        vec![(b"MODL", id(0x321)), (b"MODL", id(0x311))],
    );
    pack.actor(0x101, CREATURE, Some(0x310), None);
    let catalog = pack.read();
    assert_eq!(scene(&catalog, 0x100), None);
    assert_eq!(scene(&catalog, 0x101).as_deref(), Some("meshes/c/own.glb"));
}

#[test]
fn a_model_in_the_head_slot_comes_before_a_better_fitting_tail() {
    let pack = Pack::new();
    pack.armor(0x310, CREATURE, TAIL, "c/tail");
    pack.armor(0x320, PARENT, 1, "c/whole");
    pack.connection
        .execute("DELETE FROM records WHERE form_id = ?1", [0x310])
        .unwrap();
    pack.record(
        0x310,
        "ARMO",
        vec![(b"MODL", id(0x311)), (b"MODL", id(0x321))],
    );
    pack.actor(0x100, CREATURE, Some(0x310), None);
    assert_eq!(
        scene(&pack.read(), 0x100).as_deref(),
        Some("meshes/c/whole.glb")
    );
}

#[test]
fn an_actor_without_a_fitting_skin_is_drawn_as_its_armor() {
    let pack = Pack::new();
    pack.armor(0x300, 0x999, BIPED_BODY, "c/other");
    pack.armor(0x310, CREATURE, BIPED_FEET, "a/boots");
    pack.armor(0x320, CREATURE, BIPED_BODY, "a/cuirass");
    pack.armor(0x330, CREATURE, BIPED_HANDS, "a/gloves");
    let items = [0x310_u32, 0x320, 0x330].map(u32::to_le_bytes).concat();
    pack.record(0x400, "OTFT", vec![(b"INAM", items)]);
    pack.actor(0x100, CREATURE, Some(0x300), Some(0x400));
    let catalog = pack.read();
    let plan = catalog.spawn_plan(catalog.get(0x100).unwrap()).unwrap();
    assert_eq!(plan.scene_path, "meshes/a/cuirass.glb");
    let worn: Vec<_> = catalog.outfits.find(0x100).unwrap().parts.iter().collect();
    assert_eq!(worn.len(), 3);
    let outfit = plan.outfit.expect("the boots and gloves");
    assert_eq!(
        outfit.worn.len(),
        2,
        "the cuirass is drawn once, as the body"
    );
}

#[test]
fn an_actor_with_neither_skin_nor_armor_stays_without_a_body() {
    let pack = Pack::new();
    pack.armor(0x300, 0x999, BIPED_BODY, "c/other");
    pack.actor(0x100, CREATURE, Some(0x300), None);
    pack.actor(0x101, CREATURE, None, None);
    pack.actor(0x102, CREATURE, Some(0x888), Some(0x889));
    let catalog = pack.read();
    for base in [0x100, 0x101, 0x102] {
        assert_eq!(scene(&catalog, base), None, "{base:X}");
    }
}
