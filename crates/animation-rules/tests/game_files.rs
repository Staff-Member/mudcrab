//! Reads every behaviour file of an installed Skyrim.

use animation_rules::{
    behavior::{Behavior, Part, Variable},
    formula::{Formula, Statement},
    graph::Graph,
};
use game_files::{bsa::iter_raw_entries, detection::find_skyrim_data_dir};
use std::collections::BTreeMap;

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

#[test]
#[ignore = "needs an installed Skyrim"]
fn the_files_of_a_person_join() {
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
