//! Reads the packages of an installed Skyrim: `cargo test -p ai-rules -- --ignored --nocapture`

use ai_rules::package::{At, Input, Package, Place};
use game_files::{
    detection,
    plugin::{Plugins, fields},
};
use std::collections::HashMap;

const PLUGINS: [&str; 5] = [
    "Skyrim.esm",
    "Update.esm",
    "Dawnguard.esm",
    "HearthFires.esm",
    "Dragonborn.esm",
];

fn plugins() -> Plugins {
    let data = detection::find_skyrim_data_dir().expect("the game is installed");
    Plugins::open(&data, &PLUGINS.map(str::to_owned)).unwrap()
}

#[test]
#[ignore = "needs an installed Skyrim"]
fn every_package_of_the_game_leads_to_its_steps() {
    let start = std::time::Instant::now();
    let plugins = plugins();
    let records = plugins.records(&[*b"PACK"]).unwrap();
    let packages: HashMap<_, _> = records
        .iter()
        .map(|(id, record)| {
            let body = record.body().unwrap();
            let package = Package::read(fields(&body), &|id| record.form(id));
            (
                *id,
                package.unwrap_or_else(|error| panic!("{id:08X}: {error:#}")),
            )
        })
        .collect();
    println!("{} packages in {:?}", packages.len(), start.elapsed());
    assert!(packages.len() > 7_000);
    for (id, package) in &packages {
        let template = packages.get(&package.template);
        let steps = package
            .steps
            .as_ref()
            .or(template.and_then(|found| found.steps.as_ref()));
        let steps = steps.unwrap_or_else(|| panic!("{id:08X} {} has no steps", package.name));
        assert!(!steps.procedures().is_empty(), "{id:08X}");
    }
    let eat = packages
        .values()
        .find(|package| package.name == "Eat")
        .unwrap();
    let here = Place {
        at: At::Here,
        radius: 500,
    };
    assert_eq!(eat.inputs[&0], Input::Place(here));
}
