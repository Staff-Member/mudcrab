//! What people and animals have on them.

use crate::{
    container::{Container, Holds},
    inventory::Inventory,
    item::long,
};
use shared::leveled::{
    Draw, LeveledList, NpcTemplate, TemplatePick, USE_INVENTORY, USE_STATS, USE_TRAITS,
    pick_template,
};

/// `ACBS` template flag: the name comes from the template.
const USE_BASE_DATA: u16 = 0x0080;
/// `ACBS` flag: the level is a multiple of the player's.
const PLAYER_LEVEL_TIMES: u32 = 0x80;

/// The fields of an `NPC_` record that say what somebody has.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Person {
    pub name: String,
    pub holds: Vec<Holds>,
    /// Clothes, which are only worn and not among the things held.
    pub outfit: Option<u32>,
    /// A list that only the dead have.
    pub death_list: Option<u32>,
    template: NpcTemplate,
    /// Flags, level and its bounds.
    level: (u32, [u16; 3]),
}

/// Where the records of people come from.
pub trait World {
    fn person(&self, id: u32) -> Option<&Person>;
    /// The things and lists of an outfit.
    fn outfit(&self, id: u32) -> Option<&[u32]>;
    /// A list of things.
    fn things(&self, id: u32) -> Option<LeveledList>;
    /// A list of people.
    fn people(&self, id: u32) -> Option<LeveledList>;
}

impl Person {
    pub fn read<'a>(fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])> + Clone) -> Self {
        let Container { name, holds, .. } = Container::read(fields.clone());
        let mut person = Self {
            name,
            holds,
            template: NpcTemplate::read(fields.clone()),
            ..Self::default()
        };
        for (tag, data) in fields {
            match tag {
                b"DOFT" => person.outfit = long(data, 0).filter(|id| *id != 0),
                b"INAM" => person.death_list = long(data, 0).filter(|id| *id != 0),
                b"ACBS" => {
                    if let (Some(flags), Some([a, b, c, d, e, f])) =
                        (long(data, 0), data.get(8..14))
                    {
                        let pair = |low: &u8, high: &u8| u16::from_le_bytes([*low, *high]);
                        person.level = (flags, [pair(a, b), pair(c, d), pair(e, f)]);
                    }
                }
                _ => {}
            }
        }
        person
    }

    /// The level beside a player of level 1.
    fn level(&self) -> u16 {
        let (flags, [level, low, high]) = self.level;
        let level = if flags & PLAYER_LEVEL_TIMES == 0 {
            level
        } else {
            // The multiple is in thousandths. A highest level of zero is none.
            let times = (level / 1000).max(low);
            if high == 0 { times } else { times.min(high) }
        };
        level.max(1)
    }
}

/// Who gives `id` the fields of a template group: the person, or somebody up the chain.
fn giver(world: &impl World, id: u32, group: u16, pick: Option<TemplatePick>) -> u32 {
    // The one that a list picks can have a template as well.
    let pick = pick.filter(|pick| pick.supplies(group));
    let mut seen = vec![pick.map_or(id, |pick| pick.npc_id)];
    loop {
        let current = seen[seen.len() - 1];
        let template = world.person(current).map(|person| person.template);
        let next = template
            .filter(|template| template.flags & group != 0)
            .and_then(|template| template.template)
            .filter(|next| !seen.contains(next) && world.person(*next).is_some());
        match next {
            Some(next) => seen.push(next),
            None => return current,
        }
    }
}

fn pick(world: &impl World, id: u32) -> Option<TemplatePick> {
    pick_template(
        id,
        |id| world.person(id).map(|person| person.template),
        |id| world.people(id),
    )
}

/// The name that somebody has. Empty for those without one.
pub fn name(world: &impl World, id: u32) -> &str {
    let giver = giver(world, id, USE_BASE_DATA, pick(world, id));
    world.person(giver).map_or("", |person| &person.name)
}

/// What a dead one has on them.
///
/// The clothes are drawn as the converter draws those that the body wears, so that both match.
/// STAND-IN(#563): the group of the death list among the templates is unverified.
pub fn belongings(world: &impl World, id: u32) -> Inventory {
    let pick = pick(world, id);
    let of = |group| world.person(giver(world, id, group, pick));
    let level = of(USE_STATS).map_or(1, Person::level);
    let mut draw = Draw::new(id, level, |list| world.things(list));
    let mut inventory = Inventory::default();
    let holder = of(USE_INVENTORY);
    let outfit = holder.and_then(|holder| world.outfit(holder.outfit?));
    for &worn in outfit.into_iter().flatten() {
        if world.things(worn).is_some() {
            for item in draw.items(worn) {
                inventory.add(item, 1, None);
            }
        } else {
            inventory.add(worn, 1, None);
        }
    }
    let held = holder.into_iter().flat_map(|holder| &holder.holds);
    let dead = of(USE_TRAITS).and_then(|person| person.death_list);
    let dead = dead.map(|form| Holds {
        form,
        count: 1,
        owner: None,
    });
    for line in held.copied().chain(dead) {
        if world.things(line.form).is_some() {
            for (form, count) in draw.stacks(line.form, line.count) {
                inventory.add(form, count, line.owner);
            }
        } else {
            inventory.add(line.form, line.count, line.owner);
        }
    }
    inventory
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Small {
        people: HashMap<u32, Person>,
        outfits: HashMap<u32, Vec<u32>>,
        lists: HashMap<u32, LeveledList>,
        groups: HashMap<u32, LeveledList>,
    }

    impl World for Small {
        fn person(&self, id: u32) -> Option<&Person> {
            self.people.get(&id)
        }
        fn outfit(&self, id: u32) -> Option<&[u32]> {
            self.outfits.get(&id).map(Vec::as_slice)
        }
        fn things(&self, id: u32) -> Option<LeveledList> {
            self.lists.get(&id).cloned()
        }
        fn people(&self, id: u32) -> Option<LeveledList> {
            self.groups.get(&id).cloned()
        }
    }

    fn bytes(numbers: &[u32]) -> Vec<u8> {
        let bytes = numbers.iter().flat_map(|number| number.to_le_bytes());
        bytes.collect()
    }

    fn person(name: &str, level: u16, flags: u16, fields: &[(&[u8], Vec<u8>)]) -> Person {
        let mut stats = vec![0; 24];
        stats[8..10].copy_from_slice(&level.to_le_bytes());
        stats[18..20].copy_from_slice(&flags.to_le_bytes());
        let name = format!("{name}\0");
        let own: [(&[u8], &[u8]); 2] = [(b"ACBS", &stats), (b"FULL", name.as_bytes())];
        let fields = fields.iter().map(|(tag, data)| (*tag, data.as_slice()));
        Person::read(own.into_iter().chain(fields))
    }

    #[test]
    fn the_dead_have_their_clothes_their_things_and_what_only_the_dead_have() {
        let (robe, gold, teeth) = (1, 0xF, 3);
        let list = |level: u32, item| {
            let entry = bytes(&[level, item, 1]);
            LeveledList::read([(&b"LVLO"[..], &entry[..])], |_| None)
        };
        let guard = person(
            "Guard",
            5,
            0,
            &[
                (b"DOFT", bytes(&[0x50])),
                (b"CNTO", bytes(&[gold, 7])),
                (b"CNTO", bytes(&[0x61, 1])),
                (b"INAM", bytes(&[0x60])),
            ],
        );
        let template = (&b"TPLT"[..], bytes(&[0x10]));
        let all = USE_INVENTORY | USE_STATS | USE_BASE_DATA | USE_TRAITS;
        let same = person("Nobody", 1, all, std::slice::from_ref(&template));
        let only_name = person("Nobody", 1, USE_BASE_DATA, &[template]);
        let world = Small {
            people: [(0x10, guard), (0x11, same), (0x12, only_name)].into(),
            outfits: [(0x50, vec![robe])].into(),
            // The second one asks for a higher level than the guard has.
            lists: [(0x60, list(5, teeth)), (0x61, list(6, 9))].into(),
            ..Small::default()
        };
        for id in [0x10, 0x11] {
            let has = belongings(&world, id);
            let stacks: Vec<_> = has.stacks().iter().map(|s| (s.form, s.count)).collect();
            assert_eq!(stacks, [(robe, 1), (gold, 7), (teeth, 1)], "{id:X}");
            assert_eq!(name(&world, id), "Guard");
        }
        assert_eq!(belongings(&world, 0x12), Inventory::default());
        assert_eq!(name(&world, 0x12), "Guard");
        assert_eq!(belongings(&world, 0x99), Inventory::default());
        assert_eq!(name(&world, 0x99), "");
    }
    #[test]
    fn the_one_that_a_list_picks_can_have_a_template_too() {
        let template = |id| (&b"TPLT"[..], bytes(&[id]));
        let entry = bytes(&[1, 0x11, 1]);
        let group = LeveledList::read([(&b"LVLO"[..], &entry[..])], |_| None);
        let rich = person("Rich", 1, 0, &[(b"CNTO", bytes(&[0xF, 7]))]);
        let world = Small {
            people: [
                (0x10, person("First", 1, USE_INVENTORY, &[template(0x70)])),
                (0x11, person("Picked", 1, USE_INVENTORY, &[template(0x12)])),
                (0x12, rich),
            ]
            .into(),
            groups: [(0x70, group)].into(),
            ..Small::default()
        };
        assert_eq!(belongings(&world, 0x10).count(0xF), 7);
    }
}
