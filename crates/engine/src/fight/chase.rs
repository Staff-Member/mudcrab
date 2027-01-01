//! Whoever fights the player flees from a stronger one, and looks for one who is out of sight.
//!
//! STAND-IN(#1321): those who flee do not run to friends, through doors or behind something, and
//! nobody says a word about it.

use super::{
    Fighter, Standing, dice,
    sneak::{Sneaking, notices, what_shows},
    watch::Around,
};
use crate::{
    actor_behavior::Behaving,
    actors::Actor,
    physics::{PlayerBody, WalkState},
    routines::{Hunts, to_game, to_render},
    streaming::RenderOrigin,
    things::{Holders, Things},
    vitals::{PLAYER_BASE, PLAYER_REFERENCE, Vital, Vitals},
    world::components::FormId,
};
use bevy::prelude::*;
use combat_rules::{hit, side};
use std::{collections::HashMap, f32::consts::TAU};

/// Seconds between two looks.
const LOOK: f32 = 0.25;
/// Close enough to a place, in units.
const ARRIVED: f32 = 150.0;
/// Seconds until another place is chosen, if somebody cannot get to one.
const GIVES_UP: f32 = 10.0;
/// Seconds that somebody looks around in a place.
const LOOKS_AROUND: f32 = 2.0;
/// Seconds that somebody flees in one direction.
const FLEES_ON: f32 = 4.0;
/// How far around the last place somebody is looked for.
const AROUND: [f32; 2] = [300.0, 900.0];

/// What all who fight the player know of them.
#[derive(Default)]
pub(super) struct Trail {
    /// Where somebody noticed the player last, in the coordinates of the game.
    seen: [f32; 3],
    /// Seconds since then.
    lost: f32,
    /// Seconds until the next look.
    waits: f32,
    seed: u32,
    /// The damage, the armour and the pieces of it for each record.
    strengths: HashMap<u32, (f32, f32, u8)>,
}

/// What somebody fights with and wears.
fn strength(things: &Things, base: u32, weapon: Option<u32>) -> (f32, f32, u8) {
    let Some((skills, unarmed)) = things.fight_skills(base) else {
        return (0.0, 0.0, 0);
    };
    let weapon = weapon.and_then(|form| things.weapon(form));
    let skill = weapon.and_then(|weapon| skills.get(weapon.skill?.checked_sub(6)?));
    let striker = hit::Striker {
        is_player: false,
        skill: skill.copied().unwrap_or(0.0), // silent-ok: bare hands have no skill.
        unarmed: unarmed.damage,
        critical: 0.0,
    };
    let (armor, pieces) = things.own_armor(base, &skills);
    let damage = hit::damage(weapon, &striker, things.fight_settings());
    (damage, armor, pieces)
}

/// The threat that the player is for others.
fn players_threat(things: &Things, holders: &Holders, vitals: &Vitals) -> Option<f32> {
    let weapon = things.held_weapon(holders).map(|(_, weapon)| weapon);
    let (skills, _) = things.fight_skills(PLAYER_BASE)?;
    let (armor, pieces) = things.armor(holders.worn.forms(), &skills, true);
    let health = vitals.of(PLAYER_REFERENCE, Vital::Health)?.left();
    let damage = things.own_damage(weapon.as_ref())?;
    let settings = things.fight_settings();
    Some(side::threat(damage, health, (armor, pieces), settings))
}

type Chasers<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Actor,
        &'static FormId,
        &'static GlobalTransform,
        &'static mut Fighter,
        &'static mut Hunts,
        Option<&'static mut Behaving>,
    ),
    Standing,
>;

/// Decides for everybody who fights the player whether they go on, search, flee or give up.
pub(super) fn chase(
    mut commands: Commands,
    (time, origin): (Res<Time>, Res<RenderOrigin>),
    (things, holders, vitals): (Res<Things>, Res<Holders>, Res<Vitals>),
    (around, sneaking): (Around, Res<Sneaking>),
    players: Query<(Entity, &GlobalTransform, &WalkState), With<PlayerBody>>,
    mut chasers: Chasers,
    mut trail: Local<Trail>,
) {
    let trail = &mut *trail;
    trail.waits -= time.delta_secs();
    let (true, Ok((player, at, walk))) = (trail.waits <= 0.0, players.single()) else {
        return;
    };
    trail.waits = LOOK;
    if chasers.is_empty() {
        trail.lost = 0.0;
        return;
    }
    if around.is_peaceful() {
        return;
    }
    let (at, inside) = (at.translation(), !around.is_outside());
    let shows = what_shows(&around, (&things, &holders), walk, sneaking.is_on);
    // What one of them notices, all of them know.
    let is_seen = (chasers.iter()).any(|(_, actor, _, place, fighter, ..)| {
        let who = (place, actor.base_form_id, true);
        fighter.foe == player && notices(&around, &things, who, (player, at), &shows) > 0.0
    });
    if is_seen {
        (trail.seen, trail.lost) = (to_game(at, inside, &origin), 0.0);
    } else {
        trail.lost += LOOK;
    }
    let settings = things.fight_settings();
    let mut ours = 0.0;
    for (_, actor, id, _, fighter, ..) in &chasers {
        if fighter.foe != player || fighter.flees {
            continue;
        }
        let base = actor.base_form_id;
        let strengths = &mut trail.strengths;
        let (damage, armor, pieces) =
            *(strengths.entry(base)).or_insert_with(|| strength(&things, base, fighter.weapon));
        let health = vitals.of(id.0, Vital::Health).map(|health| health.left());
        let health = health.or_else(|| things.strength(base).map(|(three, _)| three[0]));
        // silent-ok: nobody is afraid of somebody without a known strength.
        ours += side::threat(damage, health.unwrap_or(0.0), (armor, pieces), settings);
    }
    let theirs = players_threat(&things, &holders, &vitals).filter(|threat| *threat > 0.0);
    let seen = to_render(trail.seen, inside, &origin);
    for (entity, actor, id, place, mut fighter, mut hunts, behaving) in &mut chasers {
        if fighter.foe != player {
            continue;
        }
        fighter.calm += LOOK;
        fighter.until -= LOOK;
        if trail.lost >= settings.lost_time {
            debug!("{:08X} gives up, the player is gone", id.0);
            if let Some(mut behaving) = behaving {
                behaving.send("Unequip");
            }
            commands.entity(entity).remove::<(Fighter, Hunts)>();
            continue;
        }
        let ratio = theirs
            .filter(|_| fighter.calm < settings.flee_calm)
            .map(|theirs| ours / theirs);
        let confidence = things.temper(actor.base_form_id).confidence;
        let flees = ratio.is_some_and(|ratio| side::flees(confidence, ratio));
        if flees != fighter.flees {
            debug!("{:08X} flees: {flees}, by {ratio:.2?}", id.0);
            (fighter.flees, fighter.until) = (flees, 0.0);
            hunts.goes = None;
        }
        if !flees && trail.lost <= 0.0 {
            hunts.goes = None;
            continue;
        }
        let from = place.translation();
        let goes = hunts.goes.map(|goes| to_render(goes, inside, &origin));
        let is_there = goes.is_some_and(|goes| (goes - from).with_y(0.0).length() < ARRIVED);
        if is_there {
            fighter.until = fighter.until.min(if flees { 0.0 } else { LOOKS_AROUND });
        }
        if goes.is_some() && fighter.until > 0.0 {
            continue;
        }
        trail.seed ^= id.0;
        let [turn, far] = [(); 2].map(|()| dice(&mut trail.seed));
        let goal = if flees {
            fighter.until = FLEES_ON;
            let most = if inside {
                settings.flee_inside
            } else {
                settings.flee_outside
            };
            // silent-ok: whoever stands in the same place flees to any side.
            let away = (from - at).with_y(0.0).try_normalize().unwrap_or(Vec3::X);
            let away = Quat::from_rotation_y((turn - 0.5) * TAU / 3.0) * away;
            from + away * most * (0.25 + 0.75 * far)
        } else {
            fighter.until = GIVES_UP;
            let [near, wide] = AROUND;
            let to = Quat::from_rotation_y(turn * TAU) * Vec3::X * (near + (wide - near) * far);
            // First to where the player was.
            if goes.is_none() { seen } else { seen + to }
        };
        hunts.goes = Some(to_game(goal, inside, &origin));
        hunts.stays = false;
    }
}
