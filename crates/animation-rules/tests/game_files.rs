//! Reads every behaviour file of an installed Skyrim.

use animation_rules::{
    behavior::{Behavior, Part, Variable},
    character::{Character, plain, read_project},
    clip::{decode_clip, decode_skeleton},
    formula::{Formula, Statement},
    graph::Graph,
    player::{Player, Playing, Rules, Update},
};
use game_files::{bsa::iter_raw_entries, detection::find_skyrim_data_dir};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

#[test]
#[ignore = "needs an installed Skyrim"]
fn every_behavior_file_of_the_game_reads() {
    let folder = find_skyrim_data_dir().expect("Skyrim's data folder");
    let archive = std::fs::read(folder.join("Skyrim - Animations.bsa")).unwrap();
    let mut files = 0;
    let mut nodes = 0;
    let mut unread = BTreeMap::<String, usize>::new();
    let mut failed = Vec::new();
    let mut empty = Vec::new();
    let mut formulas = 0;
    let mut refused = BTreeMap::<String, usize>::new();
    for entry in iter_raw_entries(&archive).unwrap() {
        let path = entry.name.to_lowercase();
        if !path.ends_with(".hkx") {
            continue;
        }
        let file = entry.decompress().unwrap();
        // Skeletons, clips and lists of files share the ending.
        let class = b"hkbBehaviorGraph\0";
        if !file.windows(class.len()).any(|bytes| bytes == class) {
            continue;
        }
        files += 1;
        match Behavior::read(&file) {
            Ok(behavior) => {
                nodes += behavior.nodes.len();
                if behavior.root.is_none() {
                    empty.push(path);
                }
                let variable = |name: &str| {
                    let known = |variable: &Variable| variable.name.eq_ignore_ascii_case(name);
                    behavior
                        .variables
                        .iter()
                        .position(known)
                        .map(|at| at as u32)
                };
                let mut check = |result: Result<(), String>| {
                    formulas += 1;
                    if let Err(error) = result {
                        *refused.entry(error).or_default() += 1;
                    }
                };
                for node in &behavior.nodes {
                    match &node.part {
                        Part::StateMachine(machine) => {
                            let own = machine.states.iter().flat_map(|state| &state.transitions);
                            for condition in machine
                                .from_any
                                .iter()
                                .chain(own)
                                .filter_map(|transition| transition.condition.as_deref())
                            {
                                let formula = Formula::parse(condition, variable);
                                check(formula.map(drop).map_err(|error| format!("{error:#}")));
                            }
                        }
                        Part::Expressions(expressions) => {
                            for expression in expressions {
                                let statement = Statement::parse(&expression.text, variable);
                                check(statement.map(drop).map_err(|error| format!("{error:#}")));
                            }
                        }
                        _ => {}
                    }
                    if let Part::Unread(kind) = &node.part {
                        *unread.entry(kind.clone()).or_default() += 1;
                    }
                }
            }
            Err(error) => failed.push(format!("{path}: {error:#}")),
        }
    }
    println!("{files} files, {nodes} nodes; not read yet: {unread:#?}");
    println!("{formulas} formulas, refused: {refused:#?}");
    assert!(failed.is_empty(), "{} failed: {failed:#?}", failed.len());
    assert!(files > 400);
    // One condition has a stray comma, and three name a variable that their file does not have.
    assert_eq!(refused.values().sum::<usize>(), 4);
    empty.sort();
    let names: Vec<_> = empty
        .iter()
        .filter_map(|path| path.rsplit(['/', '\\']).next())
        .collect();
    let distant = [
        "frostbitespiderbehavior_lod.hkx",
        "goatbehavior_lod.hkx",
        "noncombatidle_lod.hkx",
    ];
    assert_eq!(names, distant);
}

/// The weights of every bone are 1 together. Answers the bones that nothing moves.
fn assert_whole(update: &Update, bones: usize, what: &str) -> Vec<usize> {
    let mut still = Vec::new();
    for bone in 0..bones {
        let weight = |clip: &Playing| {
            let masks = clip.masks.iter().map(|mask| update.shares[mask].of(bone));
            clip.weight * masks.product::<f32>()
        };
        let share: f32 = update.clips.iter().map(weight).sum();
        if share == 0.0 {
            still.push(bone);
        } else {
            assert!((share - 1.0).abs() < 1e-3, "{what}: bone {bone}: {share}");
        }
    }
    still
}

/// The joined graph of a person, and how many files it has.
fn person() -> (Graph, usize) {
    let folder = find_skyrim_data_dir().expect("Skyrim's data folder");
    let archive = std::fs::read(folder.join("Skyrim - Animations.bsa")).unwrap();
    let entries = iter_raw_entries(&archive).unwrap();
    let plain = |path: &str| path.to_lowercase().replace('/', "\\");
    let mut files = 0;
    let graph = Graph::join("Behaviors\\0_Master.hkx", |path| {
        files += 1;
        let path = plain(&format!("meshes\\actors\\character\\{path}"));
        let entry = entries.iter().find(|entry| plain(&entry.name) == path);
        Behavior::read(&entry.expect("a file of the archive").decompress()?)
    })
    .unwrap();
    (graph, files)
}

#[test]
#[ignore = "needs an installed Skyrim"]
fn the_files_of_a_person_join() {
    let (graph, files) = person();
    println!(
        "{files} files, {} nodes, {} events, {} variables",
        graph.nodes.len(),
        graph.events.len(),
        graph.variables.len()
    );
    assert!(files > 12);
    for name in ["Speed", "Direction", "TurnDelta", "isInFurniture"] {
        assert!(graph.variable(name).is_some(), "{name}");
    }
    for name in ["moveStart", "moveStop"] {
        assert!(graph.event(name).is_some(), "{name}");
    }
    assert!(
        !graph
            .nodes
            .iter()
            .any(|node| matches!(node.part, Part::File(_)))
    );
}

#[test]
#[ignore = "needs an installed Skyrim"]
fn a_person_stands_walks_and_stops() {
    let (graph, _) = person();
    let rules = Rules::new(graph);
    assert_eq!(rules.refused, [""; 0]);
    let mut player = Player::new(&rules);
    let variable = |name: &str| rules.graph.variable(name).expect(name);
    let event = |name: &str| rules.graph.event(name).expect(name);
    player.set(variable("IsPlayer"), 0.0);
    player.set(variable("IsNPC"), 1.0);
    player.set(variable("i1stPerson"), 0.0);
    const STEP: f32 = 1.0 / 30.0;
    let mut feet = 0;
    // Two seconds; the answer is the clips at the end of them.
    let mut run = |player: &mut Player| -> Vec<String> {
        let mut before: Vec<Playing> = Vec::new();
        for _ in 0..60 {
            let update = player.update(&rules, STEP, |_| Some(1.0));
            assert!(assert_whole(&update, 99, "a person").is_empty());
            for clip in &update.clips {
                let same = |other: &&Playing| other.node == clip.node;
                for other in update.clips.iter().filter(same) {
                    assert_eq!(
                        other.time, clip.time,
                        "layers of one clip are at one moment"
                    );
                }
                let Some(old) = before.iter().find(same) else {
                    continue;
                };
                let Part::Clip(part) = &rules.graph.node(clip.node).part else {
                    panic!("{clip:?} is no clip");
                };
                let length = 1.0 - part.crop_start - part.crop_end;
                assert!((part.crop_start..=1.0 - part.crop_end).contains(&clip.time));
                // A blend can speed a clip up, but never several times over.
                let step = (clip.time - old.time).rem_euclid(length);
                assert!(step < 1.9 * STEP, "{step} {part:?}");
            }
            feet += update
                .sent
                .iter()
                .filter(|notice| rules.graph.events[notice.event as usize].starts_with("Foot"))
                .count();
            before = update.clips;
        }
        let path = |clip: &Playing| match &rules.graph.node(clip.node).part {
            Part::Clip(clip) => clip.path.to_lowercase(),
            other => panic!("{other:?} plays"),
        };
        before.iter().map(path).collect()
    };
    let plays = |clips: &[String], name: &str| {
        assert!(
            clips.iter().any(|clip| clip.contains(name)),
            "{name}: {clips:#?}"
        );
    };
    plays(&run(&mut player), "mt_idle.hkx");
    player.set(variable("Speed"), 80.0);
    player.send(event("moveStart"));
    plays(&run(&mut player), "mt_walkforward.hkx");
    player.set(variable("Speed"), 370.0);
    plays(&run(&mut player), "mt_runforward.hkx");
    player.set(variable("Speed"), 0.0);
    player.send(event("moveStop"));
    let clips = run(&mut player);
    plays(&clips, "mt_idle.hkx");
    assert!(
        !clips.iter().any(|clip| clip.contains("forward")),
        "{clips:#?}"
    );
    println!("{feet} footsteps; not run yet: {:#?}", player.skipped);
}

#[test]
#[ignore = "needs an installed Skyrim"]
fn a_person_uses_furniture_and_gets_up() {
    let (graph, _) = person();
    let rules = Rules::new(graph);
    let event = |name: &str| rules.graph.event(name).expect(name);
    for (enter, stays, leave) in [
        ("IdleChairFrontEnter", "chair_", "IdleChairFrontExit"),
        ("IdleChairEnterInstant", "chair_", "idleChairLeftExit"),
        ("IdleStoolEnter", "aobarstoolidle", "IdleStoolBackExit"),
        (
            "IdleStoolEnterInstant",
            "aobarstoolidle",
            "IdleStoolBackExit",
        ),
        ("IdleBedLeftEnterStart", "bed_leftsleep", "IdleBedExitStart"),
        (
            "IdleBedLeftEnterInstant",
            "bed_leftsleep",
            "IdleBedExitStart",
        ),
        (
            "IdleBlackSmithingEnterStart",
            "blacksmith",
            "IdleChairExitStart",
        ),
    ] {
        let mut player = Player::new(&rules);
        player.set(rules.graph.variable("IsNPC").unwrap(), 1.0);
        player.set(rules.graph.variable("i1stPerson").unwrap(), 0.0);
        let mut sent = Vec::new();
        let mut run = |player: &mut Player, seconds: u32| {
            let mut clips = Vec::new();
            sent.clear();
            for _ in 0..seconds * 30 {
                let update = player.update(&rules, 1.0 / 30.0, |_| Some(2.0));
                sent.extend(update.sent.iter().map(|sent| sent.event));
                clips = update.clips;
            }
            let path = |clip: &Playing| match &rules.graph.node(clip.node).part {
                Part::Clip(clip) => clip.path.to_lowercase(),
                other => panic!("{other:?} plays"),
            };
            let clips: Vec<_> = clips.iter().map(path).collect();
            (clips, sent.clone())
        };
        run(&mut player, 1);
        player.send(event(enter));
        let (clips, sent) = run(&mut player, 6);
        assert!(
            clips.iter().all(|clip| clip.contains(stays)),
            "{enter}: {clips:?}"
        );
        let settled = [event("IdleChairSitting"), event("IdleBedSleeping")];
        assert!(settled.iter().any(|on| sent.contains(on)), "{enter}");
        player.send(event(leave));
        let (clips, sent) = run(&mut player, 6);
        assert!(
            clips.iter().any(|clip| clip.contains("mt_idle.hkx")),
            "{leave}: {clips:?}"
        );
        assert!(sent.contains(&event("IdleFurnitureExit")), "{leave}");
    }
}

/// Prints how long all clips take, which decides whether the game can read them itself.
#[test]
#[ignore = "needs an installed Skyrim"]
fn every_clip_of_the_game_decodes() {
    let folder = find_skyrim_data_dir().expect("Skyrim's data folder");
    let archive = std::fs::read(folder.join("Skyrim - Animations.bsa")).unwrap();
    let (mut unpacking, mut decoding) = (Duration::ZERO, Duration::ZERO);
    let (mut clips, mut seconds, mut samples, mut slowest) = (0, 0.0, 0, Duration::ZERO);
    let mut failed = BTreeMap::<String, Vec<String>>::new();
    for entry in iter_raw_entries(&archive).unwrap() {
        let start = Instant::now();
        let file = entry.decompress().unwrap();
        unpacking += start.elapsed();
        let class = b"hkaSplineCompressedAnimation\0";
        if !entry.name.to_lowercase().ends_with(".hkx")
            || !file.windows(class.len()).any(|bytes| bytes == class)
        {
            continue;
        }
        let start = Instant::now();
        let clip = decode_clip(&file);
        let took = start.elapsed();
        decoding += took;
        slowest = slowest.max(took);
        match clip {
            Ok(clip) => {
                clips += 1;
                seconds += clip.duration_seconds;
                let tracks = clip.tracks.iter();
                samples += tracks.map(|track| track.samples.len()).sum::<usize>();
            }
            Err(error) => failed
                .entry(format!("{error:#}"))
                .or_default()
                .push(entry.name.clone()),
        }
    }
    println!(
        "{clips} clips of {seconds:.0} s, {samples} samples; unpacking {unpacking:?}, decoding {decoding:?}, slowest {slowest:?}"
    );
    for (error, files) in &failed {
        println!("{} times: {error}, for example {}", files.len(), files[0]);
    }
    assert!(clips > 5_000);
}

/// Every actor of the game stands still, with its own clips and their real lengths.
#[test]
#[ignore = "needs an installed Skyrim"]
fn every_actor_of_the_game_stands() {
    let folder = find_skyrim_data_dir().expect("Skyrim's data folder");
    let archive = std::fs::read(folder.join("Skyrim - Animations.bsa")).unwrap();
    let entries = iter_raw_entries(&archive).unwrap();
    let files: BTreeMap<_, _> = entries
        .iter()
        .map(|entry| (plain(&entry.name), entry))
        .collect();
    let read = |path: &str| {
        let path = plain(path);
        let entry = files.get(&path);
        entry
            .ok_or_else(|| color_eyre::eyre::eyre!("no {path}"))?
            .decompress()
    };
    let mut projects = 0;
    let mut skeletons = BTreeMap::new();
    let mut still = BTreeSet::new();
    for path in files.keys() {
        // A project lies beside the folders of its parts, and only they have clips.
        let (base, name) = path.rsplit_once('\\').unwrap();
        if !path.starts_with("meshes\\actors\\") || base.contains("animations") {
            continue;
        }
        let Ok(characters) = read(path).and_then(|file| read_project(&file)) else {
            continue;
        };
        projects += 1;
        assert_eq!(characters.len(), 1, "{path}");
        let below = |path: &str| read(&format!("{base}\\{path}"));
        let character = Character::read(&below(&characters[0]).unwrap()).unwrap();
        let skeleton = decode_skeleton(&below(&character.skeleton).unwrap()).unwrap();
        assert!(!skeleton.bone_names.is_empty(), "{path}");
        let graph = Graph::join(&character.behavior, |path| Behavior::read(&below(path)?)).unwrap();
        let own: BTreeSet<_> = character.clips.iter().map(|clip| plain(clip)).collect();
        for clip in &own {
            // Some clips of the lists were never made.
            let Ok(clip) = below(clip).and_then(|file| decode_clip(&file)) else {
                continue;
            };
            let named = &clip.original_skeleton_name;
            *skeletons
                .entry((
                    named == &skeleton.name,
                    named.clone(),
                    skeleton.name.clone(),
                ))
                .or_insert(0) += 1;
        }
        for node in &graph.nodes {
            if let Part::Clip(clip) = &node.part
                && name != "defaultfemale.hkx"
            {
                assert!(own.contains(&plain(&clip.path)), "{path}: {}", clip.path);
            }
        }
        for event in ["moveStart", "moveStop"] {
            assert!(graph.event(event).is_some(), "{path}: {event}");
        }
        let rules = Rules::new(graph);
        let mut player = Player::new(&rules);
        for _ in 0..90 {
            let update = player.update(&rules, 1.0 / 30.0, |path| {
                let file = below(path).ok()?;
                Some(decode_clip(&file).ok()?.duration_seconds)
            });
            for bone in assert_whole(&update, skeleton.bone_names.len(), path) {
                still.insert((name, skeleton.bone_names[bone].as_str().to_owned()));
            }
        }
    }
    println!("{skeletons:#?}, never moved: {still:#?}");
    assert_eq!(projects, 49);
}

/// The rules name the clips of men. Women have their own at the same places of their list.
#[test]
#[ignore = "needs an installed Skyrim"]
fn women_find_their_own_clips() {
    let folder = find_skyrim_data_dir().expect("Skyrim's data folder");
    let archive = std::fs::read(folder.join("Skyrim - Animations.bsa")).unwrap();
    let entries = iter_raw_entries(&archive).unwrap();
    let read = |path: &str| {
        let path = format!("meshes\\actors\\character\\{path}");
        let entry = entries.iter().find(|entry| plain(&entry.name) == path);
        Character::read(&entry.unwrap().decompress().unwrap()).unwrap()
    };
    let man = read("characters\\defaultmale.hkx");
    let woman = read("characters female\\defaultfemale.hkx");
    let found = woman.stand_for(&man);
    assert_eq!(found.len(), 108);
    for (his, hers) in found {
        assert_eq!(his.replace("\\male\\", "\\female\\"), hers);
    }
}
