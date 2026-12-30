//! Leveled lists in an outfit: which armor an actor wears when its outfit names a list.
//!
//! The rules are in `docs/research/retail/q9-leveled-lists.md`: the actor's own level, count 1, one
//! chance-none roll per list, and a uniform pick among the entries at the highest level the actor
//! reaches (or among all entries up to it, with "calculate from all levels").
//!
//! STAND-IN(#661): retail rolls again whenever it creates the actor, so no fixed answer is *the*
//! answer. The catalog has one row per `NPC_` base, so the roll here is seeded with the base's
//! FormID. Each base always wears the same possible draw, and two references of one base match.
//! The "special loot" level curve depends on the player and is not applied.

use crate::esm::{extractors::SubrecordView, records::RawRecord};
use std::collections::HashMap;

const ALL_LEVELS: u8 = 0x01;
const EACH_IN_COUNT: u8 = 0x02;
const USE_ALL: u8 = 0x04;

/// `NPC_/ACBS` flag: the level is a multiple of the player's.
const PC_LEVEL_MULT: u32 = 0x80;
/// `NPC_/ACBS` template flag: the actor uses its template's stats, so also its level.
const USE_STATS: u16 = 0x0002;

/// The level `npc_id` has when the player is at level 1, from its own stats or its Use Stats
/// template's.
pub(super) fn actor_level(records: &HashMap<u32, RawRecord>, npc_id: u32) -> u16 {
    let mut current = npc_id;
    let mut visited = vec![npc_id];
    loop {
        let Some(record) = records
            .get(&current)
            .filter(|record| &record.record_type == b"NPC_")
        else {
            return 1;
        };
        let view = SubrecordView::new(&record.subrecords);
        let Some(stats) = view.find(b"ACBS").filter(|data| data.len() >= 20) else {
            return 1;
        };
        let half = |at: usize| u16::from_le_bytes([stats[at], stats[at + 1]]);
        if half(18) & USE_STATS != 0
            && let Some(template) = view.get_form_id(b"TPLT").filter(|id| {
                !visited.contains(id)
                    && records
                        .get(id)
                        .is_some_and(|record| &record.record_type == b"NPC_")
            })
        {
            visited.push(template);
            current = template;
            continue;
        }
        let flags = u32::from_le_bytes([stats[0], stats[1], stats[2], stats[3]]);
        let level = if flags & PC_LEVEL_MULT == 0 {
            half(8)
        } else {
            // The multiple is in thousandths. A maximum of zero is no maximum.
            let (low, high) = (half(10), half(12));
            let scaled = (half(8) / 1000).max(low);
            if high == 0 { scaled } else { scaled.min(high) }
        };
        return level.max(1);
    }
}

/// One actor's draws, in outfit order.
pub(super) struct Draw<'a> {
    records: &'a HashMap<u32, RawRecord>,
    level: u16,
    /// SplitMix64 state.
    state: u64,
}

struct Entry {
    level: u16,
    item: u32,
}

impl<'a> Draw<'a> {
    pub(super) fn new(records: &'a HashMap<u32, RawRecord>, npc_id: u32) -> Self {
        Self {
            records,
            level: actor_level(records, npc_id),
            state: u64::from(npc_id),
        }
    }

    /// The items `list` gives, without any lists among them. Empty when the roll gives nothing.
    pub(super) fn items(&mut self, list: u32) -> Vec<u32> {
        let mut items = Vec::new();
        self.add(list, self.level, &mut Vec::new(), &mut items);
        items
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

    fn add(&mut self, list: u32, level: u16, path: &mut Vec<u32>, items: &mut Vec<u32>) {
        let records = self.records;
        let Some(record) = records
            .get(&list)
            .filter(|record| !record.is_deleted() && !path.contains(&list))
        else {
            return;
        };
        let view = SubrecordView::new(&record.subrecords);
        if self.below(100) < chance_none(records, &view) {
            return;
        }
        let flags = view
            .find(b"LVLF")
            .and_then(|data| data.first().copied())
            .unwrap_or(0);
        let mut entries: Vec<Entry> = view
            .find_all(b"LVLO")
            .filter(|data| data.len() >= 8)
            .map(|data| Entry {
                level: u16::from_le_bytes([data[0], data[1]]),
                item: u32::from_le_bytes([data[4], data[5], data[6], data[7]]),
            })
            .collect();
        entries.sort_by_key(|entry| entry.level);

        let mut level = level;
        if flags & ALL_LEVELS != 0
            && let Some(highest) = entries.last()
        {
            level = level.min(highest.level.max(1));
        }
        let picked: Vec<u32> = if flags & USE_ALL != 0 && flags & EACH_IN_COUNT == 0 {
            entries.iter().map(|entry| entry.item).collect()
        } else {
            entries.retain(|entry| entry.level <= level);
            if flags & ALL_LEVELS == 0
                && let Some(reached) = entries.last().map(|entry| entry.level)
            {
                entries.retain(|entry| entry.level == reached);
            }
            if entries.is_empty() {
                return;
            }
            vec![entries[self.below(entries.len())].item]
        };
        path.push(list);
        for item in picked {
            match records.get(&item) {
                Some(record) if &record.record_type == b"LVLI" => {
                    self.add(item, level, path, items);
                }
                _ => items.push(item),
            }
        }
        path.pop();
    }
}

/// Percent chance that the list gives nothing: its global's value, else its own.
fn chance_none(records: &HashMap<u32, RawRecord>, view: &SubrecordView<'_>) -> usize {
    let global = view
        .get_form_id(b"LVLG")
        .and_then(|id| records.get(&id))
        .filter(|record| &record.record_type == b"GLOB")
        .and_then(|record| {
            let value = SubrecordView::new(&record.subrecords).find(b"FLTV")?;
            value.first_chunk().copied().map(f32::from_le_bytes)
        });
    match global {
        // Whole percents, rounded down. A negative or invalid value is no chance.
        Some(value) => (1..=100u8)
            .rev()
            .find(|percent| f32::from(*percent) <= value)
            .unwrap_or(0)
            .into(),
        None => view
            .find(b"LVLD")
            .and_then(|data| data.first().copied())
            .unwrap_or(0)
            .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{ids, record};
    use super::*;

    const LIST: u32 = 0x700;

    fn list(id: u32, flags: u8, chance_none: u8, entries: &[(u16, u32)]) -> (u32, RawRecord) {
        let mut fields = vec![(b"LVLD", vec![chance_none]), (b"LVLF", vec![flags])];
        for (level, item) in entries {
            let mut data = u32::from(*level).to_le_bytes().to_vec();
            data.extend(item.to_le_bytes());
            data.extend(1u32.to_le_bytes());
            fields.push((b"LVLO", data));
        }
        record(b"LVLI", id, fields)
    }

    fn npc(id: u32, flags: u32, level: u16, minimum: u16, maximum: u16) -> (u32, RawRecord) {
        let mut stats = vec![0u8; 24];
        stats[..4].copy_from_slice(&flags.to_le_bytes());
        stats[8..10].copy_from_slice(&level.to_le_bytes());
        stats[10..12].copy_from_slice(&minimum.to_le_bytes());
        stats[12..14].copy_from_slice(&maximum.to_le_bytes());
        record(b"NPC_", id, vec![(b"ACBS", stats)])
    }

    /// What 200 different actors of `level` get from [`LIST`].
    fn draws(level: u16, lists: Vec<(u32, RawRecord)>) -> Vec<Vec<u32>> {
        let mut records: HashMap<_, _> = lists.into_iter().collect();
        records.extend((1..=200).map(|id| npc(id, 0, level, 0, 0)));
        (1..=200)
            .map(|id| Draw::new(&records, id).items(LIST))
            .collect()
    }

    fn distinct(draws: &[Vec<u32>]) -> Vec<Vec<u32>> {
        let mut distinct = draws.to_vec();
        distinct.sort();
        distinct.dedup();
        distinct
    }

    #[test]
    fn one_entry_of_the_highest_level_reached_is_worn() {
        // Out of order, as a plugin may store them.
        let entries = [(10, 3), (1, 1), (5, 2), (5, 4), (20, 5)];
        let result = draws(12, vec![list(LIST, 0, 0, &entries)]);
        assert_eq!(distinct(&result), [vec![3]]);
        let result = draws(6, vec![list(LIST, 0, 0, &entries)]);
        assert_eq!(distinct(&result), [vec![2], vec![4]], "both of level 5");
        let result = draws(12, vec![list(LIST, ALL_LEVELS, 0, &entries)]);
        assert_eq!(distinct(&result), [vec![1], vec![2], vec![3], vec![4]]);
        let result = draws(1, vec![list(LIST, 0, 0, &entries[2..])]);
        assert_eq!(distinct(&result), [Vec::<u32>::new()], "none is reached");
    }

    #[test]
    fn a_use_all_list_gives_every_entry_and_its_nested_lists() {
        let result = draws(
            3,
            vec![
                list(LIST, USE_ALL, 0, &[(1, 1), (1, 0x701), (1, 2)]),
                // A list that names its parent ends there.
                list(0x701, USE_ALL, 0, &[(1, 8), (1, LIST)]),
            ],
        );
        assert_eq!(distinct(&result), [vec![1, 8, 2]]);
    }

    #[test]
    fn chance_none_leaves_some_actors_without_and_a_global_replaces_it() {
        let bare = |draws: &[Vec<u32>]| draws.iter().filter(|items| items.is_empty()).count();
        let result = draws(1, vec![list(LIST, 0, 25, &[(1, 1)])]);
        assert!((25..75).contains(&bare(&result)), "{}", bare(&result));

        let (id, mut with_global) = list(LIST, 0, 25, &[(1, 1)]);
        with_global
            .subrecords
            .push((b"LVLG".to_vec(), ids(&[0x800])));
        let global = record(
            b"GLOB",
            0x800,
            vec![(b"FLTV", 100f32.to_le_bytes().to_vec())],
        );
        assert_eq!(bare(&draws(1, vec![(id, with_global), global])), 200);
    }

    #[test]
    fn the_same_actor_always_gets_the_same_items() {
        let lists = || vec![list(LIST, 0, 10, &[(1, 1), (1, 2), (1, 3)])];
        assert_eq!(draws(1, lists()), draws(1, lists()));
    }

    #[test]
    fn an_actor_level_follows_the_player_scale_and_the_stats_template() {
        let (id, mut templated) = npc(5, 0, 40, 0, 0);
        templated.subrecords[0].1[18] = 0x02;
        templated.subrecords.push((b"TPLT".to_vec(), ids(&[2])));
        let records: HashMap<_, _> = [
            npc(1, 0, 7, 0, 0),
            npc(2, PC_LEVEL_MULT, 1000, 10, 50),
            npc(3, PC_LEVEL_MULT, 2000, 0, 0),
            npc(4, 0, 0, 0, 0),
            (id, templated),
        ]
        .into_iter()
        .collect();
        let levels = [1, 2, 3, 4, 5, 6].map(|id| actor_level(&records, id));
        assert_eq!(levels, [7, 10, 2, 1, 10, 1]);
    }
}
