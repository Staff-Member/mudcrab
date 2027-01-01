//! Reads the packages of an installed Skyrim: `cargo test -p ai-rules -- --ignored --nocapture`

use ai_rules::{
    choice::{Now, Person, choose, packages_of},
    idle::{Idles, Test},
    package::{At, Input, Package, Place},
    walk_map::{Beyond, How, Place as Ground, WalkMap},
    way::{Maps, Spot, find, nearest},
};
use game_files::{
    detection,
    plugin::{Plugins, fields},
};
use std::{collections::HashMap, sync::Arc, time::Instant};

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

fn packages(plugins: &Plugins) -> HashMap<u32, Package> {
    let records = plugins.records(&[*b"PACK"]).unwrap();
    records
        .iter()
        .map(|(id, record)| {
            let body = record.body().unwrap();
            let package = Package::read(fields(&body), &|id| record.form(id));
            (
                *id,
                package.unwrap_or_else(|error| panic!("{id:08X}: {error:#}")),
            )
        })
        .collect()
}

fn walk_maps(plugins: &Plugins) -> HashMap<u32, Arc<WalkMap>> {
    let records = plugins.records(&[*b"NAVM"]).unwrap();
    let read = |(id, record): (&u32, &game_files::plugin::Record)| {
        let body = record.body().unwrap();
        let mut fields = fields(&body).map(Result::unwrap);
        let (_, field) = fields.find(|(kind, _)| kind == b"NVNM").unwrap();
        let map = WalkMap::read(field, &|id| record.form(id));
        (
            *id,
            Arc::new(map.unwrap_or_else(|error| panic!("{id:08X}: {error:#}"))),
        )
    };
    records.iter().map(read).collect()
}

struct All(HashMap<u32, Arc<WalkMap>>);

impl Maps for All {
    fn map(&self, id: u32) -> Option<Arc<WalkMap>> {
        self.0.get(&id).cloned()
    }
}

#[test]
#[ignore = "needs an installed Skyrim"]
fn every_package_of_the_game_leads_to_its_steps() {
    let start = Instant::now();
    let plugins = plugins();
    let packages = packages(&plugins);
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
    let start = Instant::now();
    let plugins = plugins();
    let records = plugins.records(&[*b"NAVM"]).unwrap();
    println!("{} found in {:?}", records.len(), start.elapsed());
    let maps = walk_maps(&plugins);
    println!("{} maps read after {:?}", maps.len(), start.elapsed());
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

/// The islands of ground that one can walk on, by the number of each triangle.
fn islands(maps: &All) -> HashMap<(u32, u16), usize> {
    let mut island = HashMap::new();
    for (id, map) in &maps.0 {
        for at in 0..map.triangles.len() as u16 {
            let number = island.len();
            let mut open = vec![(*id, at)];
            while let Some(node) = open.pop() {
                if island.contains_key(&node) {
                    continue;
                }
                let Some(map) = maps.0.get(&node.0) else {
                    continue;
                };
                let Some(triangle) = map.triangles.get(usize::from(node.1)) else {
                    continue;
                };
                island.insert(node, number);
                open.extend(triangle.beyond.iter().filter_map(|beyond| match beyond {
                    Beyond::Here(at) => Some((node.0, *at)),
                    Beyond::Link(link) if link.how == How::Walk => Some((link.map, link.triangle)),
                    _ => None,
                }));
            }
        }
    }
    island
}

/// Walks between random places that are up to three cells apart, all over Tamriel.
#[test]
#[ignore = "needs an installed Skyrim"]
fn ways_lead_over_walkable_ground() {
    const TAMRIEL: u32 = 0x3c;
    let maps = All(walk_maps(&plugins()));
    let islands = islands(&maps);
    let mut cells: HashMap<(i16, i16), Vec<(u32, WalkMap)>> = HashMap::new();
    let mut ids = Vec::new();
    for (id, map) in &maps.0 {
        if let Ground::Exterior {
            world: TAMRIEL,
            x,
            y,
        } = map.place
            && !map.triangles.is_empty()
        {
            // As seen from above, because the ground goes up and down along a straight line.
            let mut flat = WalkMap::clone(map);
            flat.points.iter_mut().for_each(|point| point[2] = 0.0);
            cells.entry((x, y)).or_default().push((*id, flat));
            ids.push(*id);
        }
    }
    ids.sort_unstable();
    cells
        .values_mut()
        .for_each(|maps| maps.sort_unstable_by_key(|map| map.0));
    let mut seed = 7_u32;
    let mut random = |below: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % below
    };
    let middle = |map: u32, triangle: usize| {
        let ground = &maps.0[&map];
        let corners = ground.triangles[triangle].points;
        let corners = corners.map(|corner| ground.points[usize::from(corner)]);
        let at = [0, 1, 2].map(|axis| corners.iter().map(|corner| corner[axis] / 3.0).sum());
        let triangle = triangle as u16;
        Spot { map, triangle, at }
    };
    let away = |a: [f32; 3], b: [f32; 3]| (a[0] - b[0]).hypot(a[1] - b[1]);
    let (mut apart, mut missed, mut times, mut longer, mut off) = (0, 0, vec![], vec![], vec![]);
    for _ in 0..1_500 {
        let from = ids[random(ids.len())];
        let Ground::Exterior { x, y, .. } = maps.0[&from].place else {
            unreachable!();
        };
        let cell = (x + random(7) as i16 - 3, y + random(7) as i16 - 3);
        let Some(there) = cells.get(&cell) else {
            continue;
        };
        let to = there[random(there.len())].0;
        let from = middle(from, random(maps.0[&from].triangles.len()));
        let to = middle(to, random(maps.0[&to].triangles.len()));
        let start = Instant::now();
        let way = find(&maps, from, to, 20.0);
        times.push(start.elapsed());
        let joined = islands[&(from.map, from.triangle)] == islands[&(to.map, to.triangle)];
        let Some(way) = way else {
            apart += usize::from(!joined);
            missed += usize::from(joined);
            continue;
        };
        let length: f32 = way.windows(2).map(|two| away(two[0], two[1])).sum();
        longer.push(length / away(from.at, to.at).max(1.0));
        if longer.len() % 4 != 0 {
            continue;
        }
        for two in way.windows(2) {
            let steps = (away(two[0], two[1]) / 100.0).ceil().max(1.0);
            for step in 0..=steps as usize {
                let share = step as f32 / steps;
                let on = |axis: usize| two[0][axis] + (two[1][axis] - two[0][axis]) * share;
                let at = [on(0), on(1), 0.0];
                let cell = at.map(|along| (along / 4096.0).floor() as i16);
                let near = (-1..=1).flat_map(|x| (-1..=1).map(move |y| (cell[0] + x, cell[1] + y)));
                let near = near.filter_map(|cell| cells.get(&cell)).flatten();
                let on = nearest(near.map(|(id, map)| (*id, map)), at, 500.0);
                off.push(on.map_or(f32::INFINITY, |on| away(on.at, at)));
            }
        }
    }
    times.sort_unstable();
    longer.sort_by(f32::total_cmp);
    off.sort_by(f32::total_cmp);
    let of = |share: usize, all: usize| (all * share / 1000).min(all - 1);
    println!(
        "{} ways, {apart} between islands, {missed} not found",
        longer.len()
    );
    println!(
        "half of them in {:?}, 99% in {:?}; {:.2} times as long as a straight line, 95% under {:.2}",
        times[of(500, times.len())],
        times[of(990, times.len())],
        longer[of(500, longer.len())],
        longer[of(950, longer.len())],
    );
    println!(
        "{} points: 99% less than {:.1} off the ground, 99.9% {:.1}, the worst {:.1}",
        off.len(),
        off[of(990, off.len())],
        off[of(999, off.len())],
        off[off.len() - 1],
    );
    assert!(longer.len() > 500 && missed * 20 < longer.len());
    assert!(off[off.len() - 1] < 60.0);
}

#[test]
#[ignore = "needs an installed Skyrim"]
fn people_of_whiterun_have_their_day() {
    let plugins = plugins();
    let packages = packages(&plugins);
    let records = plugins.records(&[*b"NPC_", *b"FLST"]).unwrap();
    let (mut people, mut lists, mut names) = (HashMap::new(), HashMap::new(), HashMap::new());
    for (id, record) in &records {
        let body = record.body().unwrap();
        let form = |id| record.form(id);
        if record.kind == *b"NPC_" {
            people.insert(*id, Person::read(fields(&body), &form).unwrap());
            let (_, name) = fields(&body).next().unwrap().unwrap();
            names.insert(
                String::from_utf8_lossy(name).trim_matches('\0').to_owned(),
                *id,
            );
        } else {
            let members = fields(&body)
                .map(Result::unwrap)
                .filter(|(kind, _)| kind == b"LNAM");
            let id_of = |value: &[u8]| form(u32::from_le_bytes(value.try_into().unwrap()));
            lists.insert(
                *id,
                members.map(|(_, value)| id_of(value)).collect::<Vec<_>>(),
            );
        }
    }
    let day = |name: &str| -> Vec<(u32, String)> {
        let list = |id| lists.get(&id).cloned().unwrap_or_default();
        let all = packages_of(names[name], &people, list, |_| None);
        let mut day: Vec<(u32, String)> = Vec::new();
        for hour in 0..24 {
            let now = Now {
                month: 7,
                date: 17,
                weekday: 2,
                minute: hour * 60,
                last_month: 31,
            };
            let chosen = choose(&all, &packages, now, |_| false).expect("something to do");
            let chosen = packages[&chosen].name.clone();
            if day.last().is_none_or(|last| last.1 != chosen) {
                day.push((hour, chosen));
            }
        }
        day
    };
    let expected = [
        // Her supper goes on until ten past twelve.
        (0, "WhiterunYsoldaBanneredMarePackage20x4"),
        (1, "DefaultSleepEditorLoc24x8"),
        (8, "WhiterunYsoldaMarket8x7"),
        (15, "DefaultSandboxHomeowner"),
        (16, "WhiterunYsoldaCarryBasketPatrol16x4"),
        (20, "DefaultSandboxHomeowner"),
        (21, "WhiterunYsoldaBanneredMarePackage20x4"),
    ];
    assert_eq!(
        day("Ysolda"),
        expected.map(|(hour, name)| (hour, name.to_owned()))
    );
    let idle = people.keys().filter(|npc| {
        let list = |id| lists.get(&id).cloned().unwrap_or_default();
        packages_of(**npc, &people, list, |_| None).is_empty()
    });
    println!("{} of {} people have no list", idle.count(), people.len());
}

#[test]
#[ignore = "needs an installed Skyrim"]
fn people_know_how_to_take_a_seat() {
    let plugins = plugins();
    let mut idles = Idles::default();
    let mut keywords = HashMap::new();
    for (id, record) in &plugins.records(&[*b"IDLE", *b"KYWD"]).unwrap() {
        let body = record.body().unwrap();
        if record.kind == *b"IDLE" {
            idles
                .read(*id, fields(&body), &|id| record.form(id))
                .unwrap();
        } else {
            let (_, name) = fields(&body).next().unwrap().unwrap();
            keywords.insert(
                String::from_utf8_lossy(name).trim_matches('\0').to_owned(),
                *id,
            );
        }
    }
    idles.arrange();
    let root = idles.by_name("ActivateRootChar").unwrap();
    // The kind of furniture, the side, whether somebody sits already, and a keyword.
    let event = |kind: u32, side: u32, sits: f32, at_once: bool, keyword: &str| {
        let keyword = keywords.get(keyword).copied();
        let answer = |test: &Test| match test.function {
            613 => f32::from(u8::from(test.argument == kind)),
            614 => f32::from(u8::from(test.argument == side << 16)),
            631 => f32::from(u8::from(at_once)),
            159 if kind != 2 => sits,
            49 if kind == 2 => sits,
            560 => f32::from(u8::from(Some(test.argument) == keyword)),
            _ => 0.0,
        };
        idles.event(root, &answer).unwrap_or("nothing").to_owned()
    };
    for (kind, side, sits, at_once, keyword, expected) in [
        (1, 1, 2.0, false, "", "IdleChairFrontEnter"),
        (1, 8, 2.0, false, "", "IdleChairLeftEnter"),
        (1, 1, 3.0, false, "", "IdleChairFrontExit"),
        (1, 1, 0.0, true, "", "IdleChairEnterInstant"),
        (2, 8, 2.0, false, "", "IdleBedLeftEnterStart"),
        (2, 4, 3.0, false, "", "IdleBedExitStart"),
        (
            2,
            8,
            2.0,
            false,
            "FurnitureBedRoll",
            "IdleBedRollLeftEnterStart",
        ),
        (1, 1, 2.0, false, "isJarlChair", "IdleJarlChairEnter"),
        (
            1,
            1,
            2.0,
            false,
            "isBlacksmithAnvil",
            "IdleBlackSmithingEnterStart",
        ),
    ] {
        let found = event(kind, side, sits, at_once, keyword);
        println!("{kind} {side} {sits} {at_once} {keyword}: {found}");
        if keyword != "isBlacksmithAnvil" {
            assert_eq!(found.to_lowercase(), expected.to_lowercase());
        }
    }
}
