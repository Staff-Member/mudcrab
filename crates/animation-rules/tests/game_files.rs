//! Reads every behaviour file of an installed Skyrim.

use animation_rules::behavior::{Behavior, Part};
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
                for node in &behavior.nodes {
                    if let Part::Unread(kind) = &node.part {
                        *unread.entry(kind.clone()).or_default() += 1;
                    }
                }
            }
            Err(error) => failed.push(format!("{path}: {error:#}")),
        }
    }
    println!("{files} files, {nodes} nodes; not read yet: {unread:#?}");
    assert!(failed.is_empty(), "{} failed: {failed:#?}", failed.len());
    assert!(files > 400);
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
