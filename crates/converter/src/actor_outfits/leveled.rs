//! Leveled lists in an outfit: which armor an actor wears when its outfit names a list, and which
//! actor a leveled template gives it.
//!
//! The pick itself is [`shared::leveled`]. An outfit list uses the actor's own level, count 1. The
//! "special loot" level curve depends on the player and is not applied.

use crate::esm::{extractors::SubrecordView, records::RawRecord};
use shared::leveled::{Draw, LeveledList, NpcTemplate, TemplatePick, USE_STATS, pick_template};
use std::collections::HashMap;

/// `NPC_/ACBS` flag: the level is a multiple of the player's.
const PC_LEVEL_MULT: u32 = 0x80;

/// The template an actor takes from the leveled list its template chain ends in.
pub(super) fn template_pick(
    records: &HashMap<u32, RawRecord>,
    npc_id: u32,
) -> Option<TemplatePick> {
    pick_template(
        npc_id,
        |id| {
            let record = records.get(&id)?;
            (&record.record_type == b"NPC_" && !record.is_deleted())
                .then(|| NpcTemplate::read(fields(record)))
        },
        |id| leveled_list(records, b"LVLN", id),
    )
}

/// The items the outfit lists give `npc_id`, in the order they are asked for.
pub(super) fn outfit_draw(
    records: &HashMap<u32, RawRecord>,
    npc_id: u32,
    pick: Option<TemplatePick>,
) -> Draw<impl Fn(u32) -> Option<LeveledList>> {
    let stats = pick
        .filter(|pick| pick.supplies(USE_STATS))
        .map_or(npc_id, |pick| pick.npc_id);
    Draw::new(npc_id, actor_level(records, stats), |id| {
        leveled_list(records, b"LVLI", id)
    })
}

fn fields(record: &RawRecord) -> impl Iterator<Item = (&[u8], &[u8])> {
    record
        .subrecords
        .iter()
        .map(|(tag, data)| (tag.as_slice(), data.as_slice()))
}

/// The list `id` of type `kind`. A deleted one gives nothing.
fn leveled_list(records: &HashMap<u32, RawRecord>, kind: &[u8; 4], id: u32) -> Option<LeveledList> {
    let record = records
        .get(&id)
        .filter(|record| &record.record_type == kind)?;
    if record.is_deleted() {
        return Some(LeveledList::default());
    }
    Some(LeveledList::read(fields(record), |id| {
        let global = records
            .get(&id)
            .filter(|record| &record.record_type == b"GLOB")?;
        let value = SubrecordView::new(&global.subrecords).find(b"FLTV")?;
        value.first_chunk().copied().map(f32::from_le_bytes)
    }))
}

/// The level `npc_id` has when the player is at level 1, from its own stats or its Use Stats
/// template's.
fn actor_level(records: &HashMap<u32, RawRecord>, npc_id: u32) -> u16 {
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

#[cfg(test)]
mod tests {
    use super::super::tests::{ids, record};
    use super::*;
    use shared::leveled::{ALL_LEVELS, USE_ALL};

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
            .map(|id| outfit_draw(&records, id, None).items(LIST))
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
