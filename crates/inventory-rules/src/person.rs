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
/// `ACBS` template flags: the factions and the temper come from the template.
const USE_FACTIONS: u16 = 0x0004;
const USE_TEMPER: u16 = 0x0010;
/// `ACBS` template flag: the spells come from the template.
const USE_SPELLS: u16 = 0x0008;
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
    factions: Vec<u32>,
    /// The faction that hears of crimes against them.
    law: Option<u32>,
    spells: Vec<u32>,
    /// The color of the skin.
    skin: Option<[f32; 3]>,
    /// The field that says how ready for a fight somebody is.
    temper: Vec<u8>,
    /// The record of how they fight.
    style: Option<u32>,
    template: NpcTemplate,
    /// Flags, level and its bounds.
    level: (u32, [u16; 3]),
    race: Option<u32>,
    class: Option<u32>,
    /// What is added to health, magicka and stamina.
    offsets: [i16; 3],
    /// Health, magicka and stamina, and before them the skills, as the record has them.
    own: Option<([u16; 3], [u8; 18])>,
}

/// What makes somebody strong or weak. Each part comes from who gives it up the chain of templates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    /// Beside a player of level 1.
    pub level: u16,
    pub race: Option<u32>,
    pub class: Option<u32>,
    pub offsets: [i16; 3],
    /// Health, magicka, stamina and skills of somebody that the class has no say in.
    pub own: Option<([u16; 3], [u8; 18])>,
    /// Never dies.
    pub is_essential: bool,
    /// Only dies by the hand of the player.
    pub is_protected: bool,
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
                b"RNAM" => person.race = long(data, 0).filter(|id| *id != 0),
                b"CNAM" => person.class = long(data, 0).filter(|id| *id != 0),
                b"DNAM" => {
                    let skills = data.first_chunk().copied();
                    person.own = three(data, [36, 38, 40]).zip(skills);
                }
                b"CRIF" => person.law = long(data, 0).filter(|id| *id != 0),
                // Whoever has a rank below zero is no member.
                b"SNAM" if data.get(4).is_none_or(|rank| rank.cast_signed() >= 0) => {
                    person.factions.extend(long(data, 0));
                }
                b"SPLO" => person.spells.extend(long(data, 0)),
                b"QNAM" => {
                    let color = [0, 4, 8].map(|at| long(data, at).map(f32::from_bits));
                    if let [Some(red), Some(green), Some(blue)] = color {
                        person.skin = Some([red, green, blue]);
                    }
                }
                b"AIDT" => person.temper = data.to_vec(),
                b"ZNAM" => person.style = long(data, 0).filter(|id| *id != 0),
                b"INAM" => person.death_list = long(data, 0).filter(|id| *id != 0),
                b"ACBS" => {
                    let offsets = three(data, [20, 4, 6]);
                    // silent-ok: a record that is cut short adds nothing.
                    person.offsets = offsets.unwrap_or_default().map(u16::cast_signed);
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

/// Three short numbers at their places.
fn three(data: &[u8], places: [usize; 3]) -> Option<[u16; 3]> {
    let [a, b, c] = places.map(|at| {
        let pair = data.get(at..)?.first_chunk()?;
        Some(u16::from_le_bytes(*pair))
    });
    Some([a?, b?, c?])
}

/// Who gives `id` the fields of a template group: the person, or somebody up the chain. Whoever is
/// drawn from a list can have templates too.
fn giver(world: &impl World, id: u32, group: u16, pick: Option<TemplatePick>) -> u32 {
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

/// The color of somebody's skin.
pub fn skin(world: &impl World, id: u32) -> Option<[f32; 3]> {
    let giver = giver(world, id, USE_TRAITS, pick(world, id));
    world.person(giver)?.skin
}

/// The factions of somebody.
pub fn factions(world: &impl World, id: u32) -> &[u32] {
    let giver = giver(world, id, USE_FACTIONS, pick(world, id));
    // silent-ok: somebody without a record belongs to nobody.
    world
        .person(giver)
        .map_or(&[], |person| &person.factions[..])
}

/// The faction that hears of crimes against somebody. It comes with their factions.
pub fn law(world: &impl World, id: u32) -> Option<u32> {
    let giver = giver(world, id, USE_FACTIONS, pick(world, id));
    world.person(giver)?.law
}

/// The field `AIDT` of somebody, which says how ready for a fight they are.
pub fn temper(world: &impl World, id: u32) -> &[u8] {
    let giver = giver(world, id, USE_TEMPER, pick(world, id));
    // silent-ok: as above.
    world.person(giver).map_or(&[], |person| &person.temper[..])
}

/// The spells and abilities that somebody has besides those of their race.
pub fn spells(world: &impl World, id: u32) -> &[u32] {
    let giver = giver(world, id, USE_SPELLS, pick(world, id));
    // silent-ok: as above.
    world.person(giver).map_or(&[], |person| &person.spells[..])
}

/// The record of how somebody fights. It comes with their temper.
pub fn style(world: &impl World, id: u32) -> Option<u32> {
    let giver = giver(world, id, USE_TEMPER, pick(world, id));
    world.person(giver)?.style
}

/// The name that somebody has. Empty for those without one.
pub fn name(world: &impl World, id: u32) -> &str {
    let giver = giver(world, id, USE_BASE_DATA, pick(world, id));
    world.person(giver).map_or("", |person| &person.name)
}

pub fn stats(world: &impl World, id: u32) -> Option<Stats> {
    const ESSENTIAL: u32 = 0x2;
    const PROTECTED: u32 = 0x800;
    /// The class and the level make the values.
    const BY_CLASS: u32 = 0x10;
    world.person(id)?;
    let pick = pick(world, id);
    let of = |group| world.person(giver(world, id, group, pick));
    let stats = of(USE_STATS)?;
    let (base, _) = of(USE_BASE_DATA)?.level;
    Some(Stats {
        level: stats.level(),
        race: of(USE_TRAITS)?.race,
        class: stats.class,
        offsets: stats.offsets,
        own: stats.own.filter(|_| stats.level.0 & BY_CLASS == 0),
        is_essential: base & ESSENTIAL != 0,
        is_protected: base & PROTECTED != 0,
    })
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
        crowds: HashMap<u32, LeveledList>,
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
            self.crowds.get(&id).cloned()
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
    fn whoever_is_drawn_from_a_list_has_templates_too() {
        let above = |id: u32| [(b"TPLT".as_slice(), bytes(&[id]))];
        // One entry: level 1, the person 2, one of them.
        let entry = bytes(&[1, 2, 1]);
        let crowd = LeveledList::read([(b"LVLO".as_slice(), entry.as_slice())], |_| None);
        let all = USE_BASE_DATA | USE_STATS;
        let world = Small {
            people: [
                (1, person("", 1, all, &above(9))),
                (2, person("", 1, all, &above(3))),
                (3, person("Bandit", 4, 0, &[])),
            ]
            .into(),
            crowds: [(9, crowd)].into(),
            ..Small::default()
        };
        assert_eq!(name(&world, 1), "Bandit");
        assert_eq!(stats(&world, 1).unwrap().level, 4);
    }

    #[test]
    fn strength_comes_from_who_gives_it() {
        let mut stats = vec![0; 24];
        stats[0] = 0x12;
        stats[8] = 7;
        stats[4..6].copy_from_slice(&(-25i16).to_le_bytes());
        stats[20..22].copy_from_slice(&50i16.to_le_bytes());
        let (race, class) = (bytes(&[0x70]), bytes(&[0x71]));
        let own: [(&[u8], &[u8]); 3] = [(b"ACBS", &stats), (b"RNAM", &race), (b"CNAM", &class)];
        let strong = Person::read(own);
        let fields: [(&[u8], Vec<u8>); 2] = [(b"TPLT", bytes(&[1])), (b"RNAM", bytes(&[0x80]))];
        let world = Small {
            people: [(1, strong), (2, person("", 3, USE_STATS, &fields))].into(),
            ..Small::default()
        };
        let strong = super::stats(&world, 1).unwrap();
        assert_eq!((strong.level, strong.offsets), (7, [50, -25, 0]));
        assert!(strong.is_essential && !strong.is_protected && strong.own.is_none());
        let other = super::stats(&world, 2).unwrap();
        assert_eq!(
            (other.level, other.race, other.class),
            (7, Some(0x80), Some(0x71))
        );
        assert!(!other.is_essential);
        assert_eq!(super::stats(&world, 3), None);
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
            crowds: [(0x70, group)].into(),
            ..Small::default()
        };
        assert_eq!(belongings(&world, 0x10).count(0xF), 7);
    }
}
