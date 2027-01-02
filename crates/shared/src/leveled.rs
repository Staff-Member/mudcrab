//! Leveled lists and leveled actor templates: the pick that the converter and the engine share.
//!
//! The rules are in `docs/research/retail/q9-leveled-lists.md` (the pick) and
//! `docs/research/retail/q10-npc-templates.md` (what an actor takes from the picked template).
//! Both programs must reach the same pick, because the converter writes the outfit of an actor
//! whose body the engine picks.
//!
//! STAND-IN(#661): retail rolls again whenever it creates an actor, so no fixed answer is *the*
//! answer. The roll here is seeded with the FormID of the `NPC_` base. Each base always gives the
//! same possible draw, and two references of one base match.

/// `LVLF`: every entry up to the level is a candidate, not only those of the highest level reached.
pub const ALL_LEVELS: u8 = 0x01;
/// `LVLF`: roll again for each item of the count.
pub const EACH_IN_COUNT: u8 = 0x02;
/// `LVLF`: the list gives every entry.
pub const USE_ALL: u8 = 0x04;

/// `NPC_/ACBS` template flags: the group of fields an actor takes from its template.
pub const USE_TRAITS: u16 = 0x0001;
pub const USE_STATS: u16 = 0x0002;
pub const USE_INVENTORY: u16 = 0x0100;

/// Rolls of one list for one entry of a container. The game's own lists ask for far fewer; lists
/// inside each other could otherwise ask for billions.
const MOST_ROLLS: u32 = 1_000;
/// Rolls of all the lists together for one entry of a container.
const MOST_ROLLS_IN_ALL: u32 = 100_000;

/// The level at which a leveled actor template is resolved.
///
/// STAND-IN(#597): retail uses the level of the encounter zone, else of the player, times the
/// reference's own level modifier (RF-LVL-006). The engine has none of the three yet, so the
/// player is at level 1 and no zone applies.
pub const ACTOR_TEMPLATE_LEVEL: u16 = 1;

/// One `LVLO` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub level: u16,
    pub item: u32,
    /// How many of it. The record may hold a negative number, which counts the same.
    pub count: u16,
}

/// The fields of an `LVLI` or `LVLN` record that decide a pick.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeveledList {
    flags: u8,
    /// Percent chance that the list gives nothing.
    chance_none: u8,
    /// Sorted by level. A plugin may store them in another order.
    entries: Vec<Entry>,
}

impl LeveledList {
    /// Reads the list from its `(tag, data)` subrecords. `global` gives the value of a `GLOB`, which
    /// replaces the list's own chance of nothing.
    pub fn read<'a>(
        fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])>,
        global: impl Fn(u32) -> Option<f32>,
    ) -> Self {
        let mut flags = None;
        let mut own_chance = None;
        let mut global_id = None;
        let mut entries = Vec::new();
        for (tag, data) in fields {
            match tag {
                b"LVLF" => flags = flags.or(data.first().copied()),
                b"LVLD" => own_chance = own_chance.or(data.first().copied()),
                b"LVLG" => {
                    global_id = global_id.or(data.first_chunk().copied().map(u32::from_le_bytes));
                }
                b"LVLO" => {
                    if let [low, high, _, _, a, b, c, d, ref count @ ..] = *data {
                        let count = count.first_chunk().copied().map(i16::from_le_bytes);
                        entries.push(Entry {
                            level: u16::from_le_bytes([low, high]),
                            item: u32::from_le_bytes([a, b, c, d]),
                            count: count.map_or(1, i16::unsigned_abs),
                        });
                    }
                }
                _ => {}
            }
        }
        entries.sort_by_key(|entry| entry.level);
        let chance_none = match global_id.and_then(global) {
            // Whole percents, rounded down. A negative or invalid value is no chance.
            Some(value) => (1..=100u8)
                .rev()
                .find(|percent| f32::from(*percent) <= value)
                // retail-enum: #661 a global below one percent is no chance of an empty draw
                .unwrap_or(0),
            // retail-enum: #661 a list without LVLD has no chance of an empty draw
            None => own_chance.unwrap_or(0),
        };
        Self {
            // retail-enum: #661 a list without LVLF sets no flag
            flags: flags.unwrap_or(0),
            chance_none,
            entries,
        }
    }
}

/// One actor's draws, in order. `lists` gives the leveled list of a FormID, and `None` for a form
/// that is not a live list.
pub struct Draw<F> {
    lists: F,
    level: u16,
    /// SplitMix64 state.
    state: u64,
    /// How many more rolls the entry that is being filled may take.
    rolls_left: u32,
}

impl<F: Fn(u32) -> Option<LeveledList>> Draw<F> {
    pub fn new(seed: u32, level: u16, lists: F) -> Self {
        Self {
            lists,
            level,
            state: u64::from(seed),
            rolls_left: 0,
        }
    }

    /// The forms `list` gives, without any lists among them. Empty when the roll gives nothing.
    pub fn items(&mut self, list: u32) -> Vec<u32> {
        let mut items = Vec::new();
        self.add(list, self.level, false, &mut Vec::new(), &mut items);
        items
    }

    /// What `count` of `list` put into a container: each form and how many of it, in the order of
    /// the draws. A form can come more than once.
    pub fn stacks(&mut self, list: u32, count: u32) -> Vec<(u32, u32)> {
        let mut stacks = Vec::new();
        self.rolls_left = MOST_ROLLS_IN_ALL;
        self.fill(list, self.level, count, &mut Vec::new(), &mut stacks);
        stacks
    }

    /// The one form a leveled actor becomes: a single pick, whatever the list's count flags say.
    pub fn pick(&mut self, list: u32) -> Option<u32> {
        let mut items = Vec::new();
        self.add(list, self.level, true, &mut Vec::new(), &mut items);
        items.first().copied()
    }

    fn below(&mut self, bound: usize) -> usize {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.state;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^= mixed >> 31;
        // Bounds here are at most a list's length, so the remainder's bias is far below one part
        // in a billion.
        usize::try_from(mixed % bound.max(1) as u64).unwrap_or(0)
    }

    /// One roll of a list: the entries that it gives, and the level for the lists among them.
    fn roll(&mut self, list: LeveledList, level: u16, single: bool) -> (Vec<Entry>, u16) {
        let LeveledList {
            flags,
            chance_none,
            mut entries,
        } = list;
        if self.below(100) < usize::from(chance_none) {
            return (Vec::new(), level);
        }
        let mut level = level;
        if flags & ALL_LEVELS != 0
            && let Some(highest) = entries.last()
        {
            level = level.min(highest.level.max(1));
        }
        if single || flags & USE_ALL == 0 || flags & EACH_IN_COUNT != 0 {
            entries.retain(|entry| entry.level <= level);
            if flags & ALL_LEVELS == 0
                && let Some(reached) = entries.last().map(|entry| entry.level)
            {
                entries.retain(|entry| entry.level == reached);
            }
            if !entries.is_empty() {
                entries = vec![entries[self.below(entries.len())]];
            }
        }
        (entries, level)
    }

    fn fill(
        &mut self,
        list: u32,
        level: u16,
        count: u32,
        path: &mut Vec<u32>,
        stacks: &mut Vec<(u32, u32)>,
    ) {
        if path.contains(&list) {
            return;
        }
        let Some(found) = (self.lists)(list) else {
            return;
        };
        path.push(list);
        let (rolls, each) = if found.flags & EACH_IN_COUNT != 0 {
            (count.min(MOST_ROLLS), 1)
        } else {
            // retail-enum: #1321 a number of things, not a coded value: nothing is rolled for none
            (count.min(1), count)
        };
        for _ in 0..rolls {
            let Some(left) = self.rolls_left.checked_sub(1) else {
                break;
            };
            self.rolls_left = left;
            let (entries, level) = self.roll(found.clone(), level, false);
            for entry in entries {
                let count = each.saturating_mul(entry.count.into());
                if (self.lists)(entry.item).is_some() {
                    self.fill(entry.item, level, count, path, stacks);
                } else if count > 0 {
                    stacks.push((entry.item, count));
                }
            }
        }
        path.pop();
    }

    fn add(
        &mut self,
        list: u32,
        level: u16,
        single: bool,
        path: &mut Vec<u32>,
        items: &mut Vec<u32>,
    ) {
        if path.contains(&list) {
            return;
        }
        let Some(found) = (self.lists)(list) else {
            return;
        };
        let (entries, level) = self.roll(found, level, single);
        path.push(list);
        for Entry { item, .. } in entries {
            if (self.lists)(item).is_some() {
                self.add(item, level, single, path, items);
            } else {
                items.push(item);
            }
        }
        path.pop();
    }
}

/// The template fields of one `NPC_` record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NpcTemplate {
    /// `ACBS` template flags.
    pub flags: u16,
    /// `TPLT`, when it is not zero.
    pub template: Option<u32>,
}

impl NpcTemplate {
    /// Reads the template from an `NPC_` record's `(tag, data)` subrecords.
    pub fn read<'a>(fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) -> Self {
        let mut stats: Option<&[u8]> = None;
        let mut template: Option<&[u8]> = None;
        for (tag, data) in fields {
            match tag {
                b"ACBS" => stats = stats.or(Some(data)),
                b"TPLT" => template = template.or(Some(data)),
                _ => {}
            }
        }
        Self {
            flags: stats
                .and_then(|data| data.get(18..20)?.first_chunk().copied())
                .map_or(0, u16::from_le_bytes),
            template: template
                .and_then(|data| data.first_chunk().copied())
                .map(u32::from_le_bytes)
                .filter(|id| *id != 0),
        }
    }
}

/// The `NPC_` a leveled template gave an actor, and the groups of fields it supplies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TemplatePick {
    pub npc_id: u32,
    /// The template flags that every actor of the chain up to the list has.
    flags: u16,
}

impl TemplatePick {
    /// Whether the actor takes this group ([`USE_TRAITS`] and so on) from the pick.
    pub fn supplies(&self, group: u16) -> bool {
        self.flags & group == group
    }
}

/// Picks the template of `npc_id` when its template chain ends in a leveled list. `None` when it
/// does not, when the roll gives nothing, or when the pick is not an `NPC_`.
pub fn pick_template(
    npc_id: u32,
    npcs: impl Fn(u32) -> Option<NpcTemplate>,
    lists: impl Fn(u32) -> Option<LeveledList>,
) -> Option<TemplatePick> {
    let mut visited = vec![npc_id];
    let mut current = npcs(npc_id)?;
    let mut flags = current.flags;
    loop {
        let template = current.template?;
        if lists(template).is_some() {
            let pick = Draw::new(npc_id, ACTOR_TEMPLATE_LEVEL, &lists).pick(template)?;
            return npcs(pick).map(|_| TemplatePick {
                npc_id: pick,
                flags,
            });
        }
        if visited.contains(&template) {
            return None;
        }
        visited.push(template);
        current = npcs(template)?;
        flags &= current.flags;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn list(flags: u8, entries: &[(u16, u32)]) -> LeveledList {
        let entries: Vec<Vec<u8>> = entries
            .iter()
            .map(|(level, item)| {
                let mut data = u32::from(*level).to_le_bytes().to_vec();
                data.extend(item.to_le_bytes());
                data.extend(1u32.to_le_bytes());
                data
            })
            .collect();
        let flags = [flags];
        let fields = entries
            .iter()
            .map(|data| (b"LVLO".as_slice(), data.as_slice()))
            .chain([(b"LVLF".as_slice(), flags.as_slice())]);
        LeveledList::read(fields, |_| None)
    }

    fn templated(flags: u16, template: u32) -> NpcTemplate {
        NpcTemplate {
            flags,
            template: Some(template),
        }
    }

    #[test]
    fn a_two_entry_list_gives_another_actor_at_another_level() {
        let two = list(0, &[(10, 2), (1, 1)]);
        let pick = |level| Draw::new(7, level, |id| (id == 0x700).then(|| two.clone())).pick(0x700);
        assert_eq!(pick(1), Some(1));
        assert_eq!(pick(9), Some(1));
        assert_eq!(pick(10), Some(2));
        assert_eq!(pick(0), None, "no entry is reached");
    }

    #[test]
    fn a_container_gets_as_many_as_the_entries_say() {
        let give = |flags, entries: &[(u16, u32, i16)], count| {
            let entries: Vec<Vec<u8>> = entries
                .iter()
                .map(|(level, item, count)| {
                    let mut data = u32::from(*level).to_le_bytes().to_vec();
                    data.extend(item.to_le_bytes());
                    data.extend(count.to_le_bytes());
                    data
                })
                .collect();
            let flags = [flags];
            let fields = entries.iter().map(|data| (&b"LVLO"[..], &data[..]));
            let outer = LeveledList::read(fields.chain([(&b"LVLF"[..], &flags[..])]), |_| None);
            let inner = list(USE_ALL, &[(1, 8), (1, 9)]);
            let lists = |id| match id {
                0x700 => Some(outer.clone()),
                0x701 => Some(inner.clone()),
                _ => None,
            };
            Draw::new(3, 1, lists).stacks(0x700, count)
        };
        assert_eq!(give(0, &[(1, 5, 20)], 3), [(5, 60)]);
        assert_eq!(give(0, &[(1, 5, -2)], 1), [(5, 2)]);
        assert_eq!(give(EACH_IN_COUNT, &[(1, 5, 2)], 3), [(5, 2); 3]);
        let all = [(1, 5, 2), (1, 0x701, 4), (2, 6, 1)];
        assert_eq!(
            give(USE_ALL, &all, 1),
            [(5, 2), (8, 4), (9, 4), (6, 1)],
            "every level of a list that gives all"
        );
        assert_eq!(give(0, &[(1, 0x700, 1)], 1), [], "a list inside itself");
        assert_eq!(give(0, &[(1, 5, 1)], 0), []);
    }

    #[test]
    fn lists_in_each_other_come_to_an_end() {
        let lists = |id: u32| {
            let next = id + 1;
            let mut data = 1u32.to_le_bytes().to_vec();
            data.extend(next.to_le_bytes());
            data.extend(1_000u32.to_le_bytes());
            let flags = [EACH_IN_COUNT];
            let fields = [(&b"LVLO"[..], &data[..]), (&b"LVLF"[..], &flags[..])];
            (id < 0x703).then(|| LeveledList::read(fields, |_| None))
        };
        let stacks = Draw::new(3, 1, lists).stacks(0x700, 1_000);
        assert!(stacks.len() <= MOST_ROLLS_IN_ALL as usize);
        assert!(!stacks.is_empty());
    }

    #[test]
    fn a_leveled_actor_is_one_actor_even_from_a_use_all_list() {
        let all = list(USE_ALL, &[(1, 1), (1, 2), (1, 3)]);
        let lists = |id| (id == 0x700).then(|| all.clone());
        assert_eq!(Draw::new(7, 1, lists).items(0x700), [1, 2, 3]);
        let picks: Vec<_> = (0..50)
            .filter_map(|seed| Draw::new(seed, 1, lists).pick(0x700))
            .collect();
        assert_eq!(picks.len(), 50);
        assert!([1, 2, 3].iter().all(|id| picks.contains(id)));
    }

    #[test]
    fn a_template_chain_ends_in_the_pick_and_keeps_the_groups_all_of_it_shares() {
        let npcs: HashMap<u32, NpcTemplate> = [
            (
                0x10,
                templated(USE_TRAITS | USE_STATS | USE_INVENTORY, 0x11),
            ),
            // The middle of the chain has an inventory of its own.
            (0x11, templated(USE_TRAITS | USE_STATS, 0x700)),
            (0x20, NpcTemplate::default()),
            // A chain without a list, a cycle, a missing template and a pick that is no actor.
            (0x30, templated(USE_TRAITS, 0x20)),
            (0x31, templated(USE_TRAITS, 0x32)),
            (0x32, templated(USE_TRAITS, 0x31)),
            (0x33, templated(USE_TRAITS, 0x999)),
            (0x34, templated(USE_TRAITS, 0x702)),
        ]
        .into();
        let lists: HashMap<u32, LeveledList> = [
            (0x700, list(ALL_LEVELS | EACH_IN_COUNT, &[(1, 0x701)])),
            (0x701, list(ALL_LEVELS | EACH_IN_COUNT, &[(1, 0x20)])),
            (0x702, list(0, &[(1, 0x998)])),
        ]
        .into();
        let pick = |id| {
            pick_template(
                id,
                |id| npcs.get(&id).copied(),
                |id| lists.get(&id).cloned(),
            )
        };
        let found = pick(0x10).unwrap();
        assert_eq!(found.npc_id, 0x20);
        assert!(found.supplies(USE_TRAITS) && found.supplies(USE_STATS));
        assert!(!found.supplies(USE_INVENTORY));
        for id in [0x20, 0x30, 0x31, 0x33, 0x34, 0x999] {
            assert_eq!(pick(id), None, "{id:X}");
        }
    }

    #[test]
    fn a_template_is_read_from_the_record_fields() {
        let mut stats = [0u8; 24];
        stats[18..20].copy_from_slice(&(USE_TRAITS | USE_INVENTORY).to_le_bytes());
        let read = |template: u32| {
            let template = template.to_le_bytes();
            NpcTemplate::read([
                (b"ACBS".as_slice(), stats.as_slice()),
                (b"TPLT".as_slice(), template.as_slice()),
            ])
        };
        assert_eq!(read(5), templated(USE_TRAITS | USE_INVENTORY, 5));
        assert_eq!(read(0).template, None);
        let short = NpcTemplate::read([(b"ACBS".as_slice(), [1u8; 8].as_slice())]);
        assert_eq!(short, NpcTemplate::default());
    }
}
