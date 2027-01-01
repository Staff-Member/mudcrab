//! Guards come to a player with a bounty and speak to them. What the player answers is carried out
//! here: paying, jail, or a fight.
//!
//! STAND-IN(#1321): one guard at a time comes, however small the bounty is. In jail the player keeps
//! their skills and wears nothing of the jail, and nobody follows along. Whoever leaves the jail
//! before the time is over has escaped, seen or not.

use super::{
    Fighter, Standing,
    crime::write_down,
    sneak::{Sneaking, notices, what_shows},
    take_up,
    watch::Around,
};
use crate::{
    actors::Actor,
    conditions::{ReferenceActivity, RuntimeConditions},
    conversation::Conversation,
    door_crossing::{DoorCrossing, travel_through},
    doors::{DoorDestination, LoadDoor},
    objectives::ObjectiveNotice,
    physics::{PlayerBody, PlayerInput, WalkState},
    routines::Hunts,
    streaming::ActiveSpace,
    sun::HourPasses,
    things::{Holders, Justice, PlayerMoved, Things},
    world::components::FormId,
};
use bevy::prelude::*;
use inventory_rules::{
    crime::{Bounty, Crime, Law},
    inventory::GOLD,
};
use std::collections::HashSet;

/// `DGCrimeForcegreetTopic`, with which a guard begins.
const TOPIC: u32 = 0x2_67DE;
/// Seconds between two looks.
const LOOK: f32 = 0.25;
/// So near a guard comes, and from a little further away they speak.
const NEAR: f32 = 130.0;
const SPEAKS: f32 = 190.0;
/// Seconds until a guard asks again whom the player left without an answer.
const ASKS_AGAIN: f32 = 8.0;
/// `CrimeArrestOnSightViolentThreshold` and `CrimeArrestOnSightNonViolentThreshold`. From here on
/// guards fight at once.
const VIOLENT: u32 = 999;
const NONVIOLENT: u32 = 1_000;

/// A guard on the way to arrest the player.
#[derive(Component)]
pub(super) struct Arrests;

/// The factions whose guards the player resisted. It ends with the bounty.
#[derive(Resource, Default)]
pub(super) struct Resisted(HashSet<u32>);

/// Where the player is led as soon as the conversation is over.
#[derive(Resource, Default)]
pub(super) struct Led(Option<DoorDestination>);

/// What a guard does about a bounty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Nothing,
    Arrest,
    Attack,
}

fn answer(law: &Law, bounty: Bounty, resisted: bool) -> Answer {
    let is_grave = bounty.violent > VIOLENT || bounty.nonviolent > NONVIOLENT;
    match () {
        () if bounty.sum() == 0 => Answer::Nothing,
        () if resisted || law.attacks_on_sight && is_grave || !law.arrests => Answer::Attack,
        () => Answer::Arrest,
    }
}

type Guards<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Actor,
        &'static FormId,
        &'static GlobalTransform,
        Has<Arrests>,
    ),
    (Standing, Without<Fighter>),
>;

/// Sends a guard who notices the player, and lets them speak once they are there.
pub(super) fn come(
    mut commands: Commands,
    (time, things, holders): (Res<Time>, Res<Things>, Res<Holders>),
    (around, sneaking, mut resisted): (Around, Res<Sneaking>, ResMut<Resisted>),
    players: Query<(Entity, &GlobalTransform, &WalkState), With<PlayerBody>>,
    guards: Guards,
    mut input: PlayerInput,
    mut conditions: ResMut<RuntimeConditions>,
    (mut waits, mut patience): (Local<f32>, Local<f32>),
) {
    let crimes = &holders.crimes;
    if !resisted.0.is_empty() {
        resisted.0.retain(|law| crimes.of(*law).sum() > 0);
    }
    *waits -= time.delta_secs();
    *patience -= time.delta_secs();
    let (true, Ok((player, at, walk))) = (*waits <= 0.0, players.single()) else {
        return;
    };
    *waits = LOOK;
    let is_free = crimes.all().next().is_none() || crimes.sentence.is_some();
    if is_free || around.is_peaceful() {
        // Whoever speaks stays where they are, and faces the player.
        let talks = around.somebody_talks();
        for (entity, _, id, _, comes) in &guards {
            if comes && !talks {
                commands.entity(entity).remove::<(Arrests, Hunts)>();
                alarm(&mut conditions, id.0, false);
            }
        }
        return;
    }
    let shows = what_shows(&around, (&things, &holders), walk, sneaking.is_on);
    let farthest = combat_rules::notice::range(shows.is_outside, things.fight_settings());
    let at = at.translation();
    let mut nearest: Option<(f32, Entity, u32, bool)> = None;
    let mut coming = None;
    for (entity, actor, id, place, comes) in &guards {
        let base = actor.base_form_id;
        let distance = place.translation().distance(at);
        if distance > farthest || !things.is_guard(base) {
            if comes {
                commands.entity(entity).remove::<(Arrests, Hunts)>();
                alarm(&mut conditions, id.0, false);
            }
            continue;
        }
        let Some((faction, law)) = things
            .law_of(base)
            .and_then(|faction| Some((faction, things.law(faction)?)))
        else {
            continue;
        };
        let answer = answer(law, crimes.of(faction), resisted.0.contains(&faction));
        if answer == Answer::Nothing {
            // Their faction has got its gold, and others may still want theirs.
            if comes && !around.somebody_talks() {
                commands.entity(entity).remove::<(Arrests, Hunts)>();
                alarm(&mut conditions, id.0, false);
            }
            continue;
        }
        let sees = || {
            let who = (place, base, comes);
            notices(&around, &things, who, (player, at), &shows) > 0.0
        };
        if !comes && !sees() {
            continue;
        }
        if answer == Answer::Attack {
            debug!("{:08X} attacks a criminal", id.0);
            let fights = take_up(&things, base, player);
            commands.entity(entity).remove::<Arrests>().insert(fights);
            alarm(&mut conditions, id.0, false);
            continue;
        }
        if comes {
            coming = Some((distance, entity, id.0));
        }
        if nearest.is_none_or(|(least, ..)| distance < least) {
            nearest = Some((distance, entity, id.0, comes));
        }
    }
    let Some((distance, guard, id)) = coming else {
        if let Some((_, guard, id, _)) = nearest.filter(|_| *patience <= 0.0) {
            debug!("{id:08X} comes to arrest the player");
            let hunts = Hunts::new(player, NEAR);
            commands.entity(guard).insert((Arrests, hunts));
        }
        return;
    };
    if distance > SPEAKS || *patience > 0.0 || !input.moves_player() {
        return;
    }
    *patience = ASKS_AGAIN;
    alarm(&mut conditions, id, true);
    // The conversation is read above, so it changes only after this.
    commands.queue(move |world: &mut World| {
        if let Some(mut conversation) = world.get_resource_mut::<Conversation>() {
            conversation.accost(guard, id, TOPIC);
        }
    });
    input.take();
}

/// The talk of a guard asks whether they are after somebody.
fn alarm(conditions: &mut RuntimeConditions, guard: u32, is_on: bool) {
    let people = &mut conditions.inputs_mut().activity_mut().references;
    let guard = condition_rules::FormId(guard);
    let known: &mut ReferenceActivity = people.entry(guard).or_default();
    known.alarmed = Some(is_on);
}

/// Does what the scripts of the talk ask for.
pub(super) fn carry_out(
    mut commands: Commands,
    mut orders: MessageReader<Justice>,
    (things, mut holders): (Res<Things>, ResMut<Holders>),
    people: Query<(Entity, &FormId, &Actor)>,
    fighters: Query<Entity, (With<Fighter>, With<Hunts>)>,
    (mut led, mut resisted): (ResMut<Led>, ResMut<Resisted>),
    mut moved: MessageWriter<PlayerMoved>,
    mut hours: MessageWriter<HourPasses>,
    mut messages: MessageWriter<ObjectiveNotice>,
) {
    for order in orders.read() {
        info!("justice: {order:?}");
        match *order {
            Justice::Pay { law, stolen, goes } => {
                let owes = holders.crimes.clear(law);
                let paid = holders.player.remove(GOLD, owes);
                moved.write(PlayerMoved(crate::papyrus_host::ItemsMoved::between(
                    Some(crate::papyrus_host::PLAYER_REFERENCE),
                    None,
                    GOLD,
                    paid,
                )));
                let chest = things.law(law).and_then(|law| law.stolen);
                if let Some(chest) = chest.filter(|_| stolen) {
                    moved.write_batch(things.take_away(&mut holders, chest, |it| it.is_some()));
                }
                if goes {
                    led.0 = things.jail(law).map(|jail| jail.outside.clone());
                }
                let words = things.word("sRemoveCrimeGold");
                let words = format!("{owes}{words}{}", things.law_name(law));
                messages.write(ObjectiveNotice::words(words));
            }
            Justice::Jail { law, all } => {
                let Some(jail) = things.jail(law) else {
                    warn!("the faction {law:08X} has no jail, so the crimes are forgotten");
                    holders.crimes.clear(law);
                    continue;
                };
                holders.crimes.imprison(law);
                let chests = things.law(law).map(|law| (law.stolen, law.belongings));
                let (stolen, own) = chests.unwrap_or_default(); // silent-ok: it has a jail, so it is there.
                if let Some(chest) = stolen {
                    moved.write_batch(things.take_away(&mut holders, chest, |it| it.is_some()));
                }
                if let Some(chest) = own.filter(|_| all) {
                    moved.write_batch(things.take_away(&mut holders, chest, |_| true));
                }
                led.0 = Some(jail.inside.clone());
            }
            Justice::Serve => {
                let Some(sentence) = holders.crimes.sentence.take() else {
                    continue;
                };
                let law = sentence.law;
                holders.crimes.clear(law);
                if let Some(chest) = things.law(law).and_then(|law| law.belongings) {
                    moved.write_batch(things.give_back(&mut holders, chest));
                }
                hours.write_batch((0..sentence.days * 24).map(|_| HourPasses));
                led.0 = things.jail(law).map(|jail| jail.outside.clone());
            }
            Justice::Gold {
                law,
                violent,
                gold,
                adds,
            } => holders.crimes.set(law, violent, |now| {
                crate::papyrus_host::changed(now, gold, adds)
            }),
            Justice::Resist(guard) => {
                let who = people.iter().find(|(_, id, _)| id.0 == guard);
                let law = who.and_then(|(.., actor)| things.law_of(actor.base_form_id));
                resisted.0.extend(law);
            }
            Justice::Calm => {
                resisted.0.clear();
                for fighter in &fighters {
                    commands.entity(fighter).remove::<(Fighter, Hunts)>();
                }
            }
        }
    }
}

/// Whoever leaves the jail on their own has escaped.
pub(super) fn escape(
    (things, mut holders): (Res<Things>, ResMut<Holders>),
    (space, crossing, led): (
        Option<Res<ActiveSpace>>,
        Option<Res<DoorCrossing>>,
        Res<Led>,
    ),
    mut messages: MessageWriter<ObjectiveNotice>,
) {
    let Some(sentence) = holders.crimes.sentence else {
        return;
    };
    let moves = led.0.is_some() || crossing.is_some_and(|crossing| crossing.is_active());
    let (Some(space), Some(jail), false) = (space, things.jail(sentence.law), moves) else {
        return;
    };
    if space.interior == jail.inside.interior_cell_id {
        return;
    }
    holders.crimes.sentence = None;
    let court = Some(sentence.law);
    let words = write_down(&things, &mut holders.crimes, Crime::Escape, court);
    messages.write_batch(words.map(ObjectiveNotice::words));
}

/// Leads the player away.
pub(super) fn lead(
    mut commands: Commands,
    mut led: ResMut<Led>,
    conversation: Option<ResMut<Conversation>>,
    crossing: Option<Res<DoorCrossing>>,
) {
    if led.0.is_none() || crossing.is_some_and(|crossing| crossing.is_active()) {
        return;
    }
    if let Some(mut conversation) = conversation.filter(|talk| talk.blocks_gameplay()) {
        if conversation.speaker().is_some() {
            conversation.break_off();
        }
        return;
    }
    let Some(place) = led.0.take() else {
        return;
    };
    commands.queue(move |world: &mut World| {
        if let Err(error) = travel_through(world, LoadDoor::unplaced(place.clone(), "")) {
            // Until it works nobody has escaped.
            warn_once!("the player cannot be led away yet: {error}");
            world.resource_mut::<Led>().0 = Some(place);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn law(arrests: u8, on_sight: u8) -> Law {
        let fines = [arrests, on_sight, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        Law::read([(&b"CRVA"[..], &fines[..])])
    }

    #[test]
    fn guards_arrest_for_little_and_fight_for_much() {
        let owes = |violent, nonviolent| Bounty {
            violent,
            nonviolent,
        };
        let usual = law(1, 1);
        assert_eq!(answer(&usual, owes(0, 0), true), Answer::Nothing);
        assert_eq!(answer(&usual, owes(40, 0), false), Answer::Arrest);
        assert_eq!(answer(&usual, owes(40, 0), true), Answer::Attack);
        assert_eq!(answer(&usual, owes(999, 1_000), false), Answer::Arrest);
        assert_eq!(answer(&usual, owes(1_000, 0), false), Answer::Attack);
        assert_eq!(answer(&law(1, 0), owes(5_000, 0), false), Answer::Arrest);
        assert_eq!(answer(&law(0, 0), owes(5, 0), false), Answer::Attack);
    }
}
