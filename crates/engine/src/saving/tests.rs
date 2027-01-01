use super::*;
use std::time::{Duration, SystemTime};

#[derive(Resource, Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
struct Gold(u32);

#[derive(Resource, Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
struct Depth(f32);

fn app() -> App {
    let mut app = App::new();
    app.insert_resource(Gold(5))
        .insert_resource(Depth(1.5))
        .add_saved(
            "gold",
            |world| world.resource::<Gold>().clone(),
            |world, gold| *world.resource_mut::<Gold>() = gold,
        )
        .add_saved(
            "depth",
            |world| world.resource::<Depth>().clone(),
            |world, depth| *world.resource_mut::<Depth>() = depth,
        );
    app
}

fn folder(path: &Path) -> Folder {
    Folder {
        path: path.to_owned(),
        writing: None,
    }
}

#[test]
fn every_system_gets_back_what_it_kept() {
    let mut app = app();
    let world = app.world_mut();
    let saved = collect(world).unwrap();
    *world.resource_mut::<Gold>() = Gold(0);
    *world.resource_mut::<Depth>() = Depth(0.0);
    give_back(world, saved).unwrap();
    assert_eq!(*world.resource::<Gold>(), Gold(5));
    assert_eq!(*world.resource::<Depth>(), Depth(1.5));
}

#[test]
fn a_part_that_cannot_be_read_changes_nothing() {
    let mut app = app();
    let world = app.world_mut();
    let mut saved = collect(world).unwrap();
    saved.insert("depth".into(), Value::from(1.0));
    saved.insert("gold".into(), Value::from("much"));
    let error = give_back(world, saved).unwrap_err();
    assert!(error.starts_with("gold: "), "{error}");
    assert_eq!(*world.resource::<Depth>(), Depth(1.5));
}

#[test]
fn a_missing_part_begins_anew_and_an_unknown_one_stays_in_the_game() {
    let mut app = app();
    let world = app.world_mut();
    let of_a_mod = Value::from("kept");
    let saved = [("mod".to_owned(), of_a_mod.clone())].into();
    give_back(world, saved).unwrap();
    assert_eq!(*world.resource::<Gold>(), Gold(0));
    assert_eq!(collect(world).unwrap()["mod"], of_a_mod);
}

#[test]
fn a_game_that_could_not_be_loaded_again_is_not_saved() {
    let mut app = app();
    app.insert_resource(Depth(f32::NAN));
    let error = collect(app.world_mut()).unwrap_err();
    assert!(error.starts_with("depth: "), "{error}");
    // The next try has all parts again.
    app.insert_resource(Depth(2.0));
    assert_eq!(collect(app.world_mut()).unwrap().len(), 2);
}

#[test]
fn what_cannot_be_taken_is_no_empty_part() {
    let mut app = app();
    app.try_add_saved(
        "scripts",
        |_| Err::<Gold, _>("the scripts are gone".to_owned()),
        |_, _| {},
    );
    let error = collect(app.world_mut()).unwrap_err();
    assert_eq!(error, "scripts: the scripts are gone");
}

#[test]
fn a_written_game_replaces_the_one_before() {
    let directory = tempfile::tempdir().unwrap();
    let file = folder(&directory.path().join("saves")).file("save-example");
    for gold in [1, 2] {
        let game = SavedGame {
            format: FORMAT,
            plugins: vec!["Skyrim.esm".into()],
            parts: [("gold".to_owned(), Value::from(gold))].into(),
        };
        write(&file, &game, None).unwrap();
    }
    let game: SavedGame = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(game.parts["gold"], Value::from(2));
    assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn the_backup_is_as_old_as_the_game_in_it() {
    let directory = tempfile::tempdir().unwrap();
    let folder = folder(directory.path());
    let (quick, automatic) = (folder.of(&Slot::Quick), folder.file("autosave1"));
    let mut app = app();
    let world = app.world_mut();
    let checks = readers(world);
    let game = SavedGame {
        format: FORMAT,
        plugins: vec!["base".into()],
        parts: collect(world).unwrap(),
    };
    let now = SystemTime::now();
    for (file, age) in [(&quick, 200), (&automatic, 100)] {
        write(file, &game, None).unwrap();
        let file = fs::File::options().write(true).open(file).unwrap();
        file.set_modified(now - Duration::from_secs(age)).unwrap();
    }
    write(&quick, &game, Some(&checks)).unwrap();
    assert_eq!(folder.newest(), Some(quick.clone()));
    fs::remove_file(&quick).unwrap();
    assert_eq!(folder.newest(), Some(automatic));
}

#[test]
fn a_bad_quicksave_neither_replaces_the_backup_nor_partially_changes_the_world() {
    let directory = tempfile::tempdir().unwrap();
    let folder = folder(directory.path());
    let file = folder.of(&Slot::Quick);
    let mut app = app();
    let world = app.world_mut();
    let checks = readers(world);
    let mut game = SavedGame {
        format: FORMAT,
        plugins: vec!["base".into()],
        parts: collect(world).unwrap(),
    };
    write(&file, &game, Some(&checks)).unwrap();
    game.parts.insert("gold".into(), Value::from(10));
    write(&file, &game, Some(&checks)).unwrap();
    assert_eq!(folder.newest(), Some(file.clone()));
    let backup = file.with_extension("bak");
    let first = fs::read(&backup).unwrap();
    let mut broken = serde_json::to_value(&game).unwrap();
    broken["parts"]["gold"] = Value::from("invalid");
    fs::write(&file, serde_json::to_vec(&broken).unwrap()).unwrap();
    world.resource_mut::<Gold>().0 = 20;
    restore(world, &file, &game.plugins, true).unwrap();
    assert_eq!(world.resource::<Gold>().0, 5);
    write(&file, &game, Some(&checks)).unwrap();
    assert_eq!(fs::read(&backup).unwrap(), first);
    fs::write(&file, b"{").unwrap();
    assert!(restore(world, &file, &game.plugins, false).is_err());
    assert!(restore(world, &file, &[], true).is_err());
    restore(world, &file, &game.plugins, true).unwrap();
    fs::remove_file(&file).unwrap();
    assert_eq!(folder.newest(), Some(file.clone()));
    restore(world, &file, &game.plugins, true).unwrap();
    game.format += 1;
    write(&file, &game, None).unwrap();
    assert!(restore(world, &file, &game.plugins, true).is_err());
    game.format = FORMAT;
    game.plugins.push("other".into());
    write(&file, &game, None).unwrap();
    assert!(restore(world, &file, &game.plugins[..1], true).is_err());
}

#[test]
fn automatic_saves_take_turns() {
    let directory = tempfile::tempdir().unwrap();
    let folder = folder(directory.path());
    let begin = SystemTime::now() - Duration::from_secs(1000);
    let turns = (0..5).map(|turn| {
        let file = folder.next_automatic();
        let written = fs::File::create(&file).unwrap();
        written
            .set_modified(begin + Duration::from_secs(turn))
            .unwrap();
        file.file_stem().unwrap().to_str().unwrap().to_owned()
    });
    let names = [
        "autosave1",
        "autosave2",
        "autosave3",
        "autosave1",
        "autosave2",
    ];
    assert_eq!(turns.collect::<Vec<_>>(), names);
}

#[test]
fn a_save_waits_for_the_end_of_a_way_through_a_door_and_a_loaded_game_makes_none() {
    let mut app = App::new();
    app.init_resource::<Wishes>()
        .insert_resource(DoorCrossing::default())
        .add_systems(Update, save_after_travel);
    let mut travel = |loaded: bool| {
        app.world_mut().resource_mut::<Wishes>().arriving = loaded;
        app.insert_resource(DoorCrossing::holding_for_test());
        app.update();
        assert!(app.world().resource::<Wishes>().save.is_none());
        app.insert_resource(DoorCrossing::default());
        app.update();
        app.world_mut().resource_mut::<Wishes>().save.take()
    };
    assert_eq!(travel(false), Some(Slot::Automatic));
    assert_eq!(travel(true), None);
    assert_eq!(travel(false), Some(Slot::Automatic));
}

#[test]
fn names_of_saved_games_stay_in_their_folder() {
    let mut world = World::new();
    world.init_resource::<Wishes>();
    let wish = |name| |wishes: &mut Wishes| wishes.save = Some(Slot::Named(name));
    let save = command("SaveGame", "save", "", wish);
    for name in ["", "../settings", "a/b", "c:x", "dot."] {
        assert!((save.handler)(&mut world, &[name]).is_err(), "{name}");
    }
    (save.handler)(&mut world, &["my", "game"]).unwrap();
    let saved = world.resource::<Wishes>().save.clone();
    assert_eq!(saved, Some(Slot::Named("my game".into())));
}
