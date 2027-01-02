use super::*;
use crate::{
    papyrus_host::PLAYER_REFERENCE,
    vitals::{Vital, Vitals},
    world::components::StreamingCamera,
};
use rusqlite::{Connection, params};
use shared::records::ArchivedSubRecord;

const SWORD: u32 = 0x10;
const CHEST: u32 = 0x20;
const LIST: u32 = 0x30;
const OWNER: u32 = 0x40;
const SOUP: u32 = 0xB0;

fn blob(fields: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let fields = fields.iter().map(|(tag, data)| ArchivedSubRecord {
        tag: **tag,
        data: data.clone(),
    });
    let record = ArchivedRecordData {
        subrecords: fields.collect(),
    };
    rkyv::to_bytes::<rkyv::rancor::Error>(&record)
        .unwrap()
        .to_vec()
}

fn bytes(numbers: &[u32]) -> Vec<u8> {
    let bytes = numbers.iter().flat_map(|number| number.to_le_bytes());
    bytes.collect()
}

/// A sword that lies twice in an owned cell, and a chest with gold and a list of swords.
fn things() -> Things {
    let database = Connection::open_in_memory().unwrap();
    database
        .execute_batch(
            "CREATE TABLE records(form_id INTEGER PRIMARY KEY, record_type TEXT, data BLOB);
             CREATE TABLE door_links(ref_id INTEGER PRIMARY KEY, destination_cell_id INTEGER);
             CREATE TABLE cells(id INTEGER PRIMARY KEY, data BLOB);
             CREATE TABLE \"references\"(id INTEGER PRIMARY KEY, base_form_id INTEGER,
                cell_id INTEGER, data BLOB, header_flags INTEGER);
             CREATE TABLE reference_details(reference_id INTEGER PRIMARY KEY, owner_id INTEGER,
                lock_level INTEGER, lock_key_id INTEGER);
             INSERT INTO reference_details VALUES(3, NULL, 25, 0x60);",
        )
        .unwrap();
    let name = |name: &str| (b"FULL", format!("{name}\0").into_bytes());
    let weight = 2.0_f32.to_bits();
    // Whoever plays can carry two swords.
    let mut race = vec![0; 104];
    for (at, number) in [(36, 50.0_f32), (48, 5.0)] {
        race[at..at + 4].copy_from_slice(&number.to_le_bytes());
    }
    let records = [
        (
            SWORD,
            "WEAP",
            blob(&[name("Sword"), (b"DATA", bytes(&[5, weight]))]),
        ),
        (
            CHEST,
            "CONT",
            blob(&[
                name("Chest"),
                (b"CNTO", bytes(&[0xF, 20])),
                (b"CNTO", bytes(&[LIST, 1])),
            ]),
        ),
        (
            0xF,
            "MISC",
            blob(&[name("Gold"), (b"DATA", bytes(&[1, 0]))]),
        ),
        (LIST, "LVLI", blob(&[(b"LVLO", bytes(&[1, SWORD, 1]))])),
        (0x50, "WEAP", blob(&[])),
        (
            0x80,
            "NPC_",
            blob(&[
                name("Unlucky"),
                (b"DOFT", bytes(&[0x81])),
                (b"CNTO", bytes(&[0xF, 3])),
            ]),
        ),
        (0x81, "OTFT", blob(&[(b"INAM", bytes(&[LIST]))])),
        (
            0x90,
            "FLOR",
            blob(&[name("Nest"), (b"PFIG", bytes(&[SWORD]))]),
        ),
        (
            7,
            "NPC_",
            blob(&[
                (b"ACBS", bytes(&[0, 0, 1, 0, 0, 0])),
                (b"RNAM", bytes(&[0xA0])),
            ]),
        ),
        (0xA0, "RACE", blob(&[(b"DATA", race)])),
        (
            0x91,
            "BOOK",
            blob(&[
                name("Diary"),
                (b"DESC", b"One[pagebreak]Two\0".to_vec()),
                (b"DATA", bytes(&[0, u32::MAX, 5, 0])),
            ]),
        ),
        (0x60, "KEYM", blob(&[name("Small Key")])),
        (
            SOUP,
            "ALCH",
            blob(&[
                name("Soup"),
                (b"ENIT", bytes(&[3, 0x2, 0, 0, 0x99])),
                (b"EFID", bytes(&[0xB1])),
                (b"EFIT", bytes(&[20.0_f32.to_bits(), 0, 0])),
            ]),
        ),
        (
            0xB1,
            "MGEF",
            blob(&[
                (b"DATA", bytes(&[&[0; 17][..], &[24]].concat())),
                (b"DNAM", b"Restore <mag> points.\0".to_vec()),
            ]),
        ),
        (
            0x70,
            "GMST",
            blob(&[
                (b"EDID", b"sSteal\0".to_vec()),
                (b"DATA", b"<font color='#FF0000'>Rob</font>\0".to_vec()),
            ]),
        ),
    ];
    for (id, kind, data) in records {
        database
            .execute(
                "INSERT INTO records VALUES(?1, ?2, ?3)",
                params![id, kind, data],
            )
            .unwrap();
    }
    let cell = blob(&[(b"XOWN", bytes(&[OWNER]))]);
    database
        .execute("INSERT INTO cells VALUES(1, ?1)", [cell])
        .unwrap();
    let two = blob(&[(b"XCNT", bytes(&[2]))]);
    for (id, base, cell, data) in [
        (1, SWORD, 1, Some(two)),
        (2, CHEST, 2, None),
        (3, CHEST, 2, None),
        (4, 0x50, 2, None),
        (5, 0x999, 2, None),
        (6, 0x80, 2, None),
        (8, 0x90, 2, None),
        (9, 0x91, 2, None),
    ] {
        database
            .execute(
                "INSERT INTO \"references\" VALUES(?1, ?2, ?3, ?4, 0)",
                params![id, base, cell, data],
            )
            .unwrap();
    }
    // Somebody who lies there dead, and the same one alive.
    database
        .execute_batch(
            "UPDATE \"references\" SET header_flags=512 WHERE id=6;
             INSERT INTO \"references\" VALUES(7, 128, 2, NULL, 0);",
        )
        .unwrap();
    Things::read(&crate::test_tables(&database)).unwrap()
}

#[test]
fn placed_things_have_names_counts_and_owners() {
    let things = things();
    let holders = Holders::default();
    let words = |id| {
        let (action, name) = things.prompt(&holders, id)?;
        Some(format!("{action} {name}"))
    };
    assert_eq!(words(1).as_deref(), Some("Rob Sword (2)"));
    assert_eq!(words(2).as_deref(), Some("Search Chest"));
    assert_eq!(words(3).as_deref(), Some("Unlock Chest\nApprentice"));
    assert_eq!(words(4), None, "a thing without a name");
    assert_eq!(words(5), None);
    assert_eq!(words(6).as_deref(), Some("Search Unlucky"));
    assert_eq!(words(7), None, "the living are not searched");
    let body = things.fill(6);
    assert_eq!((body.count(SWORD), body.count(0xF)), (1, 3));
    let chest = things.fill(2);
    assert_eq!((chest.count(0xF), chest.count(SWORD)), (20, 1));
}

struct Game {
    app: App,
}

impl Game {
    /// The player stands before the thing with this reference and looks at it.
    fn before(reference: u32) -> (Self, Entity) {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<ButtonInput<KeyCode>>()
            .insert_resource(crate::physics::CursorCapture::Captured)
            .insert_resource(things())
            .init_resource::<ThingTarget>()
            .init_resource::<Holders>()
            .init_resource::<Overloaded>()
            .init_resource::<Vitals>()
            .add_message::<Hear>()
            .add_message::<PlayerMoved>()
            .add_message::<ObjectiveNotice>()
            .add_message::<ScriptMoved>()
            .add_message::<Learns>()
            .add_message::<Offence>()
            .add_message::<Justice>()
            .add_message::<GoesToBed>()
            .init_resource::<Learned>()
            .add_plugins((BagPlugin, PicksPlugin))
            .add_systems(
                Update,
                (
                    follow_scripts,
                    weigh,
                    mark,
                    keep_taken_away,
                    look,
                    use_thing,
                )
                    .chain(),
            );
        app.world_mut()
            .spawn((StreamingCamera, GlobalTransform::default()));
        let bounds = ExpectedModelBounds::new(Vec3::splat(-10.0), Vec3::splat(10.0)).unwrap();
        let place = GlobalTransform::from_xyz(0.0, 0.0, -100.0);
        let thing = (FormId(reference), place, bounds, Visibility::default());
        let thing = app.world_mut().spawn(thing).id();
        app.update();
        app.update();
        (Self { app }, thing)
    }

    fn press(&mut self, key: KeyCode) {
        let world = self.app.world_mut();
        world.resource_mut::<ButtonInput<KeyCode>>().press(key);
        self.app.update();
        let world = self.app.world_mut();
        world.resource_mut::<ButtonInput<KeyCode>>().reset_all();
        self.app.update();
    }

    fn holders(&self) -> &Holders {
        self.app.world().resource()
    }

    fn moves(&self) -> bool {
        *self.app.world().resource::<crate::physics::CursorCapture>()
            == crate::physics::CursorCapture::Captured
    }
}

#[test]
fn a_taken_thing_is_gone_also_when_its_cell_comes_again() {
    let (mut game, thing) = Game::before(1);
    let prompt = game.app.world().resource::<ThingTarget>().prompt();
    assert_eq!(prompt, Some(["Rob", "Sword (2)"]));
    game.press(KeyCode::KeyE);
    let stack = game.holders().player.stacks()[0];
    assert_eq!((stack.form, stack.count), (SWORD, 2));
    assert_eq!(stack.owner, Some(OWNER));
    let shows = |game: &Game, entity| *game.app.world().get::<Visibility>(entity).unwrap();
    assert_eq!(shows(&game, thing), Visibility::Hidden);
    assert_eq!(game.app.world().resource::<ThingTarget>().prompt(), None);
    game.press(KeyCode::KeyE);
    assert_eq!(game.holders().player.count(SWORD), 2, "nothing is left");
    let again = (FormId(1), Visibility::default());
    let again = game.app.world_mut().spawn(again).id();
    game.app.update();
    game.app.update();
    assert_eq!(shows(&game, again), Visibility::Hidden);
}

/// The offences that were not read yet.
fn offences(game: &mut Game) -> Vec<Offence> {
    let messages = game.app.world_mut().resource_mut::<Messages<Offence>>();
    messages.iter_current_update_messages().copied().collect()
}

#[test]
fn only_the_things_of_others_are_stolen() {
    let things = things();
    assert!(things.is_of_others(Some(OWNER)));
    assert!(!things.is_of_others(Some(PLAYER)) && !things.is_of_others(None));
    let theft = things.theft(OWNER, &[(SWORD, 2)]);
    assert_eq!(theft.crime, inventory_rules::crime::Crime::Theft(10));
    assert_eq!(theft.against, OWNER);

    let (mut game, _) = Game::before(1);
    game.app
        .world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyE);
    game.app.update();
    assert_eq!(offences(&mut game), [theft]);

    let (mut game, _) = Game::before(8);
    game.app
        .world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyE);
    game.app.update();
    assert_eq!(game.holders().player.count(SWORD), 1);
    assert_eq!(offences(&mut game), [], "a wild plant belongs to nobody");
}

#[test]
fn a_plant_gives_once_and_stays() {
    let (mut game, plant) = Game::before(8);
    let prompt = |game: &Game| {
        let target = game.app.world().resource::<ThingTarget>();
        target.prompt().map(|lines| lines.map(str::to_owned))
    };
    assert_eq!(prompt(&game).unwrap(), ["Harvest", "Nest"]);
    game.press(KeyCode::KeyE);
    game.press(KeyCode::KeyE);
    assert_eq!(game.holders().player.count(SWORD), 1);
    assert_eq!(prompt(&game), None);
    let shows = game.app.world().get::<Visibility>(plant).unwrap();
    assert_eq!(*shows, Visibility::Inherited);
}

#[test]
fn a_book_is_read_and_then_taken() {
    let (mut game, book) = Game::before(9);
    let open = |game: &Game| game.app.world().resource::<pages::Pages>().is_open();
    game.press(KeyCode::KeyE);
    assert!(open(&game) && !game.moves());
    assert_eq!(game.holders().player.count(0x91), 0);
    game.press(KeyCode::KeyD);
    assert!(open(&game));
    // Closed without taking it, and then taken from its page.
    game.press(KeyCode::Tab);
    assert!(!open(&game) && game.moves());
    assert_eq!(game.holders().player.count(0x91), 0);
    game.press(KeyCode::KeyE);
    game.press(KeyCode::KeyE);
    assert!(!open(&game) && game.moves());
    assert_eq!(game.holders().player.count(0x91), 1);
    let shows = game.app.world().get::<Visibility>(book).unwrap();
    assert_eq!(*shows, Visibility::Hidden);
    // In the bag it opens over the list, which stays open below.
    game.press(KeyCode::KeyI);
    for _ in 0..5 {
        game.press(KeyCode::KeyE);
        if open(&game) {
            break;
        }
        game.press(KeyCode::KeyS);
    }
    assert!(open(&game));
    game.press(KeyCode::Tab);
    assert!(!open(&game) && !game.moves());
    game.press(KeyCode::Tab);
    assert!(game.moves());
}

#[test]
fn a_soup_heals_and_a_sword_goes_into_the_hand() {
    let (mut game, _) = Game::before(2);
    let things = things();
    let world = game.app.world_mut();
    let mut vitals = world.resource_mut::<Vitals>();
    vitals.take(&things, (PLAYER_REFERENCE, PLAYER), Vital::Health, 30.0);
    let before = vitals.of(PLAYER_REFERENCE, Vital::Health).unwrap().left();
    let mut holders = world.resource_mut::<Holders>();
    holders.player.add(SOUP, 2, None);
    holders.player.add(SWORD, 1, None);
    let soup = things.item(SOUP).unwrap();
    assert!(soup.is_food && soup.used == Some(0x99));
    assert_eq!(things.describe(&soup.effects), "Restore 20 points.");
    game.press(KeyCode::KeyI);
    // The sword comes before the soup.
    game.press(KeyCode::KeyD);
    game.press(KeyCode::KeyE);
    assert!(game.holders().worn.has(SWORD));
    game.press(KeyCode::KeyE);
    assert!(!game.holders().worn.has(SWORD));
    game.press(KeyCode::KeyS);
    game.press(KeyCode::KeyE);
    assert_eq!(game.holders().player.count(SOUP), 1);
    let vitals = game.app.world().resource::<Vitals>();
    let health = vitals.of(PLAYER_REFERENCE, Vital::Health).unwrap();
    assert_eq!(health.left(), before + 20.0);
}

#[test]
fn a_chest_keeps_what_is_left_and_what_is_put_in() {
    let (mut game, _) = Game::before(2);
    game.press(KeyCode::KeyE);
    assert!(!game.moves(), "the panel has the keys");
    // The sword comes before the gold.
    game.press(KeyCode::KeyE);
    assert_eq!(game.holders().player.count(SWORD), 1);
    game.press(KeyCode::KeyR);
    assert_eq!(game.holders().player.count(0xF), 20);
    // Nothing is left on the shelves of the chest, and those of the player come below them.
    game.press(KeyCode::KeyS);
    game.press(KeyCode::KeyD);
    game.press(KeyCode::KeyE);
    assert_eq!(game.holders().player.count(SWORD), 0);
    game.press(KeyCode::Tab);
    assert!(game.moves(), "the player has the keys again");
    game.press(KeyCode::KeyE);
    assert_eq!(game.holders().containers[&2].count(SWORD), 1);
    assert_eq!(game.holders().containers[&2].count(0xF), 0);
}

#[test]
fn a_gift_of_a_script_counts_once_wherever_it_is_taken_over() {
    let mut world = World::new();
    world.insert_resource(things());
    world.init_resource::<Holders>();
    world.init_resource::<Messages<ScriptMoved>>();
    let gift = ItemsMoved::between(None, Some(PLAYER_REFERENCE), SWORD, 1);
    world.write_message(ScriptMoved(gift));
    for _ in 0..2 {
        world.run_system_cached(follow_scripts).unwrap();
        assert_eq!(world.resource::<Holders>().player.count(SWORD), 1);
    }
}

#[test]
fn scripts_and_the_player_move_the_same_things() {
    let (mut game, _) = Game::before(2);
    let give = |game: &mut Game, from, to, item, count| {
        let moved = ItemsMoved {
            from,
            to,
            item,
            count,
        };
        game.app.world_mut().write_message(ScriptMoved(moved));
        game.app.update();
    };
    // The player gets the two swords that lie as reference 1.
    give(&mut game, None, Some(PLAYER_REFERENCE), 1, 2);
    assert_eq!(game.holders().player.count(SWORD), 2);
    assert!(
        game.holders().taken.contains(&1),
        "they lie there no longer"
    );
    let overloaded = |game: &Game| game.app.world().resource::<Overloaded>().0;
    assert!(!overloaded(&game));
    give(&mut game, None, Some(PLAYER_REFERENCE), SWORD, 1);
    assert!(overloaded(&game));
    give(&mut game, Some(PLAYER_REFERENCE), None, SWORD, 1);
    assert!(!overloaded(&game));
    give(&mut game, Some(PLAYER_REFERENCE), Some(2), SWORD, 1);
    assert_eq!(game.holders().player.count(SWORD), 1);
    assert_eq!(game.holders().containers[&2].count(SWORD), 2, "on top");
    give(&mut game, Some(0x999), None, SWORD, 1);

    game.press(KeyCode::KeyE);
    game.press(KeyCode::KeyR);
    let moved = game.app.world().resource::<Messages<PlayerMoved>>();
    let moved: Vec<_> = moved.get_cursor().read(moved).copied().collect();
    let all = |item, count| {
        PlayerMoved(ItemsMoved {
            from: Some(2),
            to: Some(PLAYER_REFERENCE),
            item,
            count,
        })
    };
    assert_eq!(moved, [all(SWORD, 2), all(0xF, 20)]);
    assert_eq!(game.holders().player.count(SWORD), 3);
}

#[test]
fn a_locked_chest_needs_its_key() {
    let (mut game, _) = Game::before(3);
    game.press(KeyCode::KeyE);
    assert!(game.moves());
    assert!(game.holders().containers.is_empty());
    let mut holders = game.app.world_mut().resource_mut::<Holders>();
    holders.player.add(0x60, 1, None);
    game.press(KeyCode::KeyE);
    assert!(!game.moves(), "the key opens it");
    assert_eq!(game.holders().containers[&3].count(0xF), 20);
    game.press(KeyCode::Tab);
    let mut holders = game.app.world_mut().resource_mut::<Holders>();
    holders.player.remove(0x60, 1);
    game.press(KeyCode::KeyE);
    assert!(!game.moves(), "it stays unlocked");
}

#[test]
fn a_lockpick_lets_the_player_try_the_lock() {
    let (mut game, _) = Game::before(3);
    let picks = |game: &Game| game.app.world().resource::<Picks>().is_open();
    let mut holders = game.app.world_mut().resource_mut::<Holders>();
    holders.player.add(LOCKPICK, 1, None);
    game.press(KeyCode::KeyE);
    game.app.update();
    assert!(picks(&game) && !game.moves());
    game.press(KeyCode::Tab);
    game.app.update();
    assert!(!picks(&game) && game.moves());
    assert!(game.holders().unlocked.is_empty());
}

#[test]
fn only_the_lock_of_somebody_else_is_broken_into() {
    let mut things = things();
    let mut holders = Holders::default();
    assert_eq!(things.breaks_in(&holders, 3), None, "nobody owns the chest");
    if let Some(lock) = things.locks.get_mut(&3) {
        lock.owner = Some(OWNER);
    }
    let offence = things.breaks_in(&holders, 3).unwrap();
    assert_eq!(offence.against, OWNER);
    assert_eq!(offence.crime, inventory_rules::crime::Crime::Trespass);
    holders.crimes.imprison(OWNER);
    assert_eq!(things.breaks_in(&holders, 3), None, "not in jail");
}

#[test]
fn only_what_is_not_worn_can_be_picked_from_a_pocket() {
    const UNLUCKY: u32 = 0x80;
    let things = things();
    let pockets = things.pockets(UNLUCKY);
    let owners = pockets.stacks().iter().map(|stack| stack.owner);
    assert!(owners.eq(pockets.stacks().iter().map(|_| Some(UNLUCKY))));
    assert_eq!((pockets.count(0xF), pockets.count(SWORD)), (3, 1));
    assert!(things.is_loose(0xF) && !things.is_loose(SWORD));
}

#[test]
fn whoever_picks_the_door_of_a_home_is_no_guest() {
    const HOME: u32 = 77;
    let mut things = things();
    let mut holders = Holders::default();
    things.homes.insert(HOME, law::Home::behind(OWNER, 3));
    assert_eq!(things.intrudes(&holders, HOME), None, "it was open");
    holders.unlocked.insert(3);
    assert_eq!(things.intrudes(&holders, HOME).unwrap().against, OWNER);
    assert_eq!(things.intrudes(&holders, HOME + 1), None);
    holders.player.add(0x60, 1, None);
    assert_eq!(things.intrudes(&holders, HOME), None, "with the key");
}

#[test]
fn what_the_player_drops_can_be_taken_again() {
    let (mut game, _) = Game::before(1);
    let systems = (drops::fall, drops::show).chain().before(look);
    game.app.add_systems(Update, systems);
    let mut holders = game.app.world_mut().resource_mut::<Holders>();
    holders.player.add(SWORD, 2, None);
    game.press(KeyCode::KeyI);
    game.press(KeyCode::KeyD);
    game.press(KeyCode::KeyR);
    game.press(KeyCode::Tab);
    game.app.update();
    assert_eq!(game.holders().player.count(SWORD), 1);
    let world = game.app.world_mut();
    let mut lying = world.query_filtered::<&FormId, With<drops::Lying>>();
    let references: Vec<_> = lying.iter(world).map(|id| id.0).collect();
    assert_eq!(references.len(), 1);
    let things = game.app.world().resource::<Things>();
    let (action, _) = things.prompt(game.holders(), references[0]).unwrap();
    assert_eq!(action, things.word("sTake"));
    let mut holders = game.app.world_mut().resource_mut::<Holders>();
    assert!(holders.drops.pick_up(references[0]));
    game.app.update();
    let world = game.app.world_mut();
    assert_eq!(lying.iter(world).count(), 0, "it is no longer drawn");
}

#[test]
fn a_picked_chest_opens_by_itself() {
    let (mut game, _) = Game::before(3);
    let mut holders = game.app.world_mut().resource_mut::<Holders>();
    holders.player.add(SKELETON_KEY, 1, None);
    game.press(KeyCode::KeyE);
    game.app.update();
    let world = game.app.world_mut();
    world.resource_mut::<Picks>().solve();
    world
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::KeyD);
    for _ in 0..4 {
        game.app.update();
    }
    assert_eq!(game.holders().unlocked.len(), 1);
    assert!(game.app.world().resource::<bag::Bag>().is_open());
}

#[test]
fn a_book_teaches_its_spell_once() {
    const TOME: u32 = 0x70;
    const FIRE: u32 = 0x71;
    let mut things = Things::two_people(0x80, 0);
    let data = [4u32, FIRE].map(u32::to_le_bytes).concat();
    let book: [(&[u8], &[u8]); 1] = [(b"DATA", &data)];
    things.books.insert(TOME, Book::read(book));
    let spell = Spell {
        name: "Firebolt".into(),
        ..Spell::default()
    };
    things.spells.insert(FIRE, spell);
    let mut holders = Holders::default();
    let castable = |holders: &Holders| things.castable(PLAYER, holders.learned.iter().copied());
    assert!(castable(&holders).is_empty());
    assert_eq!(things.learn(&mut holders, TOME), Some("Firebolt"));
    assert_eq!(castable(&holders), [FIRE]);
    assert_eq!(things.learn(&mut holders, TOME), None);
    assert_eq!(things.spell_cost(FIRE, PLAYER), Some(0.0));
}

#[test]
fn an_ability_of_the_race_protects() {
    const FROST: u32 = 43;
    const SPELL: u32 = 0x71;
    const ABILITY: u32 = 0x72;
    let mut things = Things::two_people(0x80, 0);
    let mut add = |form: u32, kind, flags: u32, resisted_by: u32, value: u32| {
        let mut data = vec![0; 0x98];
        for (at, number) in [(0, flags), (16, resisted_by), (0x44, value)] {
            data[at..at + 4].copy_from_slice(&number.to_le_bytes());
        }
        let fields: [(&[u8], &[u8]); 1] = [(b"DATA", &data)];
        things.magic.insert(form, MagicEffect::read(fields));
        let effect = inventory_rules::effect::Effect {
            kind: form,
            magnitude: 50.0,
            area: 0,
            seconds: 0,
        };
        let spell = Spell {
            kind,
            effects: vec![effect],
            ..Spell::default()
        };
        things.spells.insert(form, spell);
    };
    add(SPELL, spell::Kind::Spell, 0x4, FROST, 24);
    add(ABILITY, spell::Kind::Trait, 0x2, u32::MAX, FROST);
    let harm = |things: &Things| things.spell_changes(SPELL, 0x80)[0].amount;
    assert_eq!(harm(&things), -50.0);
    things.gifts.insert(0xA0, vec![ABILITY]);
    assert_eq!(harm(&things), -25.0);
}

#[test]
fn a_record_names_its_converted_model() {
    let named = |path: &str| {
        let data = blob(&[(b"MODL", format!("{path}\0").into_bytes())]);
        model(&decode(&data).unwrap())
    };
    let sword = Some("meshes/weapons/iron/longsword.glb".to_owned());
    assert_eq!(named("Weapons\\Iron\\LongSword.nif"), sword);
    assert_eq!(named("meshes/weapons/iron/longsword.NIF"), sword);
    assert_eq!(named("nothing"), None);
}

#[test]
fn a_shot_arrow_is_gone_even_if_it_was_stolen() {
    let mut app = App::new();
    app.init_resource::<Holders>()
        .add_message::<ArrowShot>()
        .add_message::<PlayerMoved>()
        .add_systems(Update, spend_arrows);
    let mut holders = app.world_mut().resource_mut::<Holders>();
    holders.player.add(SWORD, 2, Some(7));
    assert!(
        holders
            .worn
            .put_on(SWORD, inventory_rules::worn::Places::of_body(1))
    );
    for left in [1, 0] {
        app.world_mut().write_message(ArrowShot(SWORD));
        app.update();
        let holders = app.world().resource::<Holders>();
        assert_eq!(holders.player.count(SWORD), left);
        assert_eq!(holders.worn.has(SWORD), left > 0);
    }
    // One for each arrow.
    assert_eq!(app.world().resource::<Messages<PlayerMoved>>().len(), 2);
}

#[test]
fn a_blow_fits_the_hand_and_the_ground() {
    let mut things = Things::default();
    let events = [
        "attackStart_MC_1HMRight",
        "AttackStartH2HRight",
        "attackStartLeftHand",
        "attackStart",
        "attackPowerStartForward",
        "attackStartGSChop",
    ];
    let attacks = events.map(|event| {
        let mut data = [0; 44];
        // The damage and the chance.
        data[..4].copy_from_slice(&1.0f32.to_le_bytes());
        data[4..8].copy_from_slice(&1.0f32.to_le_bytes());
        // The left hand, and power.
        data[12] = match event {
            "attackStartLeftHand" => 8,
            "attackPowerStartForward" => 4,
            _ => 0,
        };
        Attack::read(&data, event.as_bytes()).unwrap()
    });
    things.attacks.insert(1, attacks.into());
    let blow = |hold, power: f32, dice: f32| {
        let weight = |attack: &Attack| if attack.is_power { power } else { 1.0 };
        let attack = things.attack(1, hold, weight, dice);
        attack.map(|attack| attack.event.as_str())
    };
    let (sword, big) = (Some(Hold::Sword), Some(Hold::GreatSword));
    for dice in [0.0, 0.3, 0.6, 1.0] {
        assert_eq!(blow(sword, 0.0, dice), Some("attackstart"));
        assert_eq!(blow(None, 1.0, dice), Some("attackstarth2hright"));
    }
    assert_eq!(blow(sword, 1.0, 0.2), Some("attackstart"));
    assert_eq!(blow(sword, 1.0, 0.8), Some("attackpowerstartforward"));
    assert_eq!(blow(big, 0.0, 0.8), Some("attackstartgschop"));
}

#[test]
#[ignore = "needs converted data: set MUDCRAB_TEST_PACK"]
fn the_guards_of_whiterun_arrest_whom_they_see() {
    const WHITERUN: u32 = 0x2_67EA;
    let pack = std::env::var("MUDCRAB_TEST_PACK").unwrap();
    let things = Things::open(&std::path::Path::new(&pack).join("skyrim_world.db")).unwrap();
    let serves = |base: &&u32| things.law_of(**base) == Some(WHITERUN);
    let (guards, others): (Vec<u32>, Vec<u32>) =
        (things.people.keys().filter(serves)).partition(|base| things.is_guard(**base));
    println!("{} guards, {} others", guards.len(), others.len());
    for base in others {
        let person = &things.people[&base];
        if person.name.contains("Guard") {
            println!(
                "no guard: {base:08X} {} {:?}",
                person.name,
                person::factions(&things, base)
            );
        }
    }
    println!("{:?}", things.law(WHITERUN));
    assert!(!guards.is_empty() && things.law(WHITERUN).unwrap().arrests);
    // Somebody who stands still in the hall of Dragonsreach.
    let stands = combat_rules::notice::Sought {
        distance: 500.0,
        angle: 10.0,
        is_clear: true,
        light: 60.0,
        ..default()
    };
    for base in guards {
        let skill = things
            .fight_skills(base)
            .map_or(15.0, |(skills, _)| skills[9]);
        let seen = combat_rules::notice::notice(skill, false, &stands, things.fight_settings());
        println!(
            "{base:08X} {} sneaking {skill} notices {seen}",
            things.people[&base].name
        );
        assert!(seen > 0.0);
    }
}
