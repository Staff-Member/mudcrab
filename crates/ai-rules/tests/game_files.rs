//! Reads the packages of an installed Skyrim: `cargo test -p ai-rules -- --ignored --nocapture`

use ai_rules::{
    package::{At, Input, Package, Place},
    walk_map::{Beyond, How, WalkMap},
};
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

#[test]
#[ignore = "needs an installed Skyrim"]
fn every_walk_map_of_the_game_leads_on_to_others() {
    let start = std::time::Instant::now();
    let plugins = plugins();
    let records = plugins.records(&[*b"NAVM"]).unwrap();
    println!("{} found in {:?}", records.len(), start.elapsed());
    let mut maps = HashMap::new();
    let mut without = 0;
    for (id, record) in &records {
        let body = record.body().unwrap();
        let field = fields(&body)
            .map(Result::unwrap)
            .find(|(kind, _)| kind == b"NVNM");
        let Some((_, field)) = field else {
            without += 1;
            continue;
        };
        let map = WalkMap::read(field, &|id| record.form(id));
        maps.insert(
            *id,
            map.unwrap_or_else(|error| panic!("{id:08X}: {error:#}")),
        );
    }
    println!(
        "{} maps read after {:?}, {without} empty",
        maps.len(),
        start.elapsed()
    );
    let (mut links, mut lost, mut back, mut up) = (0, 0, 0, 0);
    let (mut triangles, mut points, mut clockwise) = (0, 0, 0);
    for (id, map) in &maps {
        points += map.points.len();
        for (at, triangle) in map.triangles.iter().enumerate() {
            triangles += 1;
            let [a, b, c] = triangle.points.map(|point| map.points[usize::from(point)]);
            let turn = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            clockwise += usize::from(turn < 0.0);
            for beyond in triangle.beyond {
                let Beyond::Link(link) = beyond else {
                    continue;
                };
                links += 1;
                up += usize::from(link.how != How::Walk);
                let there = maps.get(&link.map);
                let there = there.and_then(|map| map.triangles.get(usize::from(link.triangle)));
                match there {
                    None => lost += 1,
                    Some(there) => {
                        back += usize::from(there.beyond.iter().any(|beyond| {
                            matches!(beyond, Beyond::Link(link)
                                if link.map == *id && usize::from(link.triangle) == at)
                        }));
                    }
                }
            }
        }
    }
    println!("{points} points, {triangles} triangles ({clockwise} clockwise)");
    println!("{links} links: {back} lead back, {lost} lead nowhere, {up} over ledges");
    assert!(maps.len() > 15_000 && lost * 50 < links);
}
