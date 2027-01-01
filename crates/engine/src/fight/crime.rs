//! Crimes of the player: who notices them, and which faction wants gold for them.
//!
//! STAND-IN(#1321): nobody lets a crime of a friend pass, warns first, or is silenced by being
//! killed later. People asleep see as well as others. Nobody locks their door for the night, so only
//! doors that are always locked make a trespasser.

use super::{
    Falls, Fighter, Standing, Struck,
    sneak::{Sneaking, notices, what_shows},
    watch::Around,
};
use crate::{
    actors::Actor,
    conditions::RuntimeConditions,
    objectives::ObjectiveNotice,
    papyrus_host::PLAYER_REFERENCE,
    physics::{PlayerBody, WalkState},
    streaming::ActiveSpace,
    things::{Holders, Offence, Things},
    vitals::PLAYER_BASE,
};
use bevy::prelude::*;
use condition_rules::{Crimes, FormId};
use inventory_rules::crime::{Bounty, Crime, Record};

/// The player attacked them without a reason.
#[derive(Component)]
pub(super) struct Wronged;

/// A new attack after the end of a fight is a new crime. The dead keep the mark for [`kill`].
pub(super) fn forget(
    mut commands: Commands,
    mut ended: RemovedComponents<Fighter>,
    wronged: Query<(), (With<Wronged>, Standing)>,
) {
    for entity in ended.read().filter(|entity| wronged.contains(*entity)) {
        commands.entity(entity).remove::<Wronged>();
    }
}

/// The first blow against somebody peaceful is an assault.
pub(super) fn strike(
    mut commands: Commands,
    mut blows: MessageReader<Struck>,
    players: Query<(), With<PlayerBody>>,
    victims: Query<&Actor, (Standing, Without<Fighter>, Without<Wronged>)>,
    things: Res<Things>,
    mut offences: MessageWriter<Offence>,
) {
    let mut known = Vec::new();
    for blow in blows.read() {
        let Ok(actor) = victims.get(blow.who) else {
            continue;
        };
        if !players.contains(blow.by) || known.contains(&blow.who) {
            continue;
        }
        let base = actor.base_form_id;
        let attacks = things
            .temper(base)
            .attacks(things.stance(base, PLAYER_BASE));
        // Nobody asks after animals and outlaws.
        if attacks || things.law_of(base).is_none() {
            continue;
        }
        known.push(blow.who);
        commands.entity(blow.who).insert(Wronged);
        offences.write(Offence {
            crime: Crime::Assault,
            against: base,
            silent: None,
        });
    }
}

type Killed = (Added<Falls>, With<Wronged>);

/// Whoever was attacked without a reason and dies was murdered.
pub(super) fn kill(killed: Query<(Entity, &Actor), Killed>, mut offences: MessageWriter<Offence>) {
    offences.write_batch(killed.iter().map(|(entity, actor)| Offence {
        crime: Crime::Murder,
        against: actor.base_form_id,
        silent: Some(entity),
    }));
}

/// Seconds that the player may stay after they broke in, and between two looks afterwards.
///
/// STAND-IN(#1321): people warn first in the game, and how long they wait is unverified.
const MAY_STAY: f32 = 5.0;
const LOOKS_AGAIN: f32 = 1.0;

/// A stay in the home of somebody else.
#[derive(Default)]
pub(super) struct Stay {
    cell: Option<u32>,
    waits: f32,
    /// What the player owed before somebody was asked. More than that, and it is told.
    owed: Option<u32>,
    is_told: bool,
}

/// Whoever broke into a home and is noticed there trespasses, once for each visit.
pub(super) fn intrude(
    time: Res<Time>,
    (things, holders): (Res<Things>, Res<Holders>),
    space: Option<Res<ActiveSpace>>,
    mut stay: Local<Stay>,
    mut offences: MessageWriter<Offence>,
) {
    let cell = space.and_then(|space| space.interior_cell());
    if stay.cell != cell {
        *stay = Stay {
            cell,
            waits: MAY_STAY,
            ..default()
        };
    }
    let Some(cell) = cell.filter(|_| !stay.is_told) else {
        return;
    };
    stay.waits -= time.delta_secs();
    if stay.waits > 0.0 {
        return;
    }
    stay.waits = LOOKS_AGAIN;
    let owes = holders.crimes.all().map(|(_, bounty)| bounty.sum()).sum();
    if stay.owed.is_some_and(|owed| owes > owed) {
        stay.is_told = true;
        return;
    }
    stay.owed = Some(owes);
    offences.write_batch(things.intrudes(&holders, cell));
}

/// Somebody who noticed a crime, and the faction that they tell.
#[derive(Debug, Clone, Copy)]
struct Witness {
    law: u32,
    /// The wronged one, or one of the wronged faction.
    is_wronged: bool,
    is_guard: bool,
}

/// The faction that wants the gold. That of a guard comes first, then that of the wronged one.
fn court(things: &Things, crime: Crime, law: Option<u32>, seen: &[Witness]) -> Option<u32> {
    let cares = |witness: &&Witness| {
        let fits = law.is_some_and(|law| things.share_crimes(witness.law, law));
        let fine = things.law(witness.law).map_or(0, |law| law.fine(crime));
        (witness.is_wronged || fits) && fine > 0
    };
    let cares = seen.iter().filter(cares);
    let first = cares.min_by_key(|witness| (!witness.is_guard, !witness.is_wronged));
    first.map(|witness| witness.law)
}

/// Writes a crime down, and answers what the player is told.
pub(super) fn write_down(
    things: &Things,
    record: &mut Record,
    crime: Crime,
    court: Option<u32>,
) -> Option<String> {
    let charged = court.zip(court.and_then(|court| things.law(court)));
    let Some((faction, law)) = charged else {
        if let Crime::Theft(value) = crime {
            record.unseen = record.unseen.saturating_add(value);
        }
        return None;
    };
    let fine = record.charge(faction, law, crime);
    let words = things.word("sAddCrimeGold");
    (fine > 0).then(|| format!("{fine}{words}{}", things.law_name(faction)))
}

/// Looks who noticed the crimes of this frame.
pub(super) fn judge(
    mut offences: MessageReader<Offence>,
    (things, mut holders): (Res<Things>, ResMut<Holders>),
    (around, sneaking): (Around, Res<Sneaking>),
    players: Query<(Entity, &GlobalTransform, &WalkState), With<PlayerBody>>,
    others: Query<(Entity, &Actor, &GlobalTransform, Has<Fighter>), Standing>,
    mut messages: MessageWriter<ObjectiveNotice>,
) {
    if offences.is_empty() {
        return;
    }
    let Ok((player, at, walk)) = players.single() else {
        offences.clear();
        return;
    };
    let shows = what_shows(&around, (&things, &holders), walk, sneaking.is_on);
    let farthest = combat_rules::notice::range(shows.is_outside, things.fight_settings());
    let at = at.translation();
    let near = others
        .iter()
        .filter(|(_, _, place, _)| place.translation().distance(at) < farthest);
    let seen: Vec<_> = near
        .filter_map(|(entity, actor, place, fights)| {
            let base = actor.base_form_id;
            let law = things.law_of(base)?;
            let who = (place, base, fights);
            let notice = notices(&around, &things, who, (player, at), &shows);
            Some((entity, base, law, notice > 0.0))
        })
        .collect();
    for offence in offences.read() {
        let witnesses: Vec<_> = (seen.iter())
            .filter(|(entity, ..)| offence.silent != Some(*entity))
            // Whoever feels a hand in their pocket need not see it.
            .filter(|(_, base, _, sees)| {
                *sees || offence.crime == Crime::Pickpocketing && *base == offence.against
            })
            .map(|&(_, base, law, _)| Witness {
                law,
                is_wronged: things.is_or_serves(base, offence.against),
                is_guard: things.is_guard(base),
            })
            .collect();
        // A faction can hear of crimes itself. Otherwise one of its people says who does.
        let own = things
            .law(offence.against)
            .filter(|law| law.keeps_account());
        let law = things
            .law_of(offence.against)
            .or_else(|| own.map(|_| offence.against))
            .or_else(|| witnesses.iter().find(|it| it.is_wronged).map(|it| it.law));
        let court = court(&things, offence.crime, law, &witnesses);
        debug!(
            "{:?} against {:08X}, told to {court:x?}",
            offence.crime, offence.against
        );
        let words = write_down(&things, &mut holders.crimes, offence.crime, court);
        messages.write_batch(words.map(ObjectiveNotice::words));
    }
}

/// Lets the conditions of the game know what the player owes.
pub(super) fn publish(
    (things, holders): (Res<Things>, Res<Holders>),
    people: Query<(&crate::world::components::FormId, &Actor)>,
    fresh: Query<(), Added<Actor>>,
    mut conditions: ResMut<RuntimeConditions>,
    mut known: Local<Option<Record>>,
) {
    let is_new = known.as_ref() != Some(&holders.crimes);
    if !is_new && (fresh.is_empty() || holders.crimes.all().next().is_none()) {
        return;
    }
    let player = FormId(PLAYER_REFERENCE);
    let gold = &mut conditions.inputs_mut().activity_mut().crime_gold;
    gold.clear();
    let mut note = |who, faction, bounty: Bounty| {
        gold.insert((who, faction, Crimes::All), bounty.sum());
        gold.insert((who, faction, Crimes::Violent), bounty.violent);
        gold.insert((who, faction, Crimes::Nonviolent), bounty.nonviolent);
    };
    for (faction, bounty) in holders.crimes.all() {
        note(player, Some(FormId(faction)), bounty);
    }
    // Somebody who is asked answers for the faction that they tell.
    for (id, actor) in &people {
        if let Some(law) = things.law_of(actor.base_form_id) {
            note(FormId(id.0), None, holders.crimes.of(law));
        }
    }
    *known = Some(holders.crimes.clone());
}

#[cfg(test)]
mod tests {
    use super::*;

    const VICTIM: u32 = 0x80;
    const HOLD: u32 = 0x90;
    const OTHER_HOLD: u32 = 0x91;

    /// Somebody of a hold with the fines of Whiterun.
    fn things() -> Things {
        let mut things = Things::default();
        let flags = 0x40u32.to_le_bytes();
        let fines = [
            1, 1, 0xE8, 3, 0x28, 0, 5, 0, 0x19, 0, 0, 0, 0, 0, 0, 0x3F, 0x64, 0, 0xE8, 3,
        ];
        let fields: [(&[u8], &[u8]); 2] = [(b"DATA", &flags), (b"CRVA", &fines)];
        things.add_law(VICTIM, HOLD, &fields);
        things.add_law(VICTIM + 1, OTHER_HOLD, &fields);
        things
    }

    fn witness(law: u32, is_wronged: bool, is_guard: bool) -> Witness {
        Witness {
            law,
            is_wronged,
            is_guard,
        }
    }

    #[test]
    fn only_those_who_care_tell_it_and_guards_come_first() {
        let things = things();
        let of = |seen: &[Witness]| court(&things, Crime::Theft(10), Some(HOLD), seen);
        assert_eq!(of(&[]), None);
        assert_eq!(of(&[witness(OTHER_HOLD, false, true)]), None);
        assert_eq!(of(&[witness(HOLD, false, false)]), Some(HOLD));
        let both = [witness(OTHER_HOLD, true, false), witness(HOLD, false, true)];
        assert_eq!(of(&both), Some(HOLD));
    }

    #[test]
    fn a_seen_theft_costs_gold_and_an_unseen_one_does_not() {
        let things = things();
        let mut record = Record::default();
        let words = write_down(&things, &mut record, Crime::Theft(30), Some(HOLD));
        assert!(words.is_some_and(|words| words.starts_with("15") && words.ends_with("Testhold")));
        assert_eq!(
            write_down(&things, &mut record, Crime::Theft(30), None),
            None
        );
        assert_eq!((record.of(HOLD).sum(), record.unseen), (15, 30));
    }
}
