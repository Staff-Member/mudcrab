//! Who begins a fight with the player, and who comes to help.
//!
//! STAND-IN(#1321): only the player is attacked, so wolves leave deer alone. The light on the
//! player is guessed from the hour. Crimes, quests and scripts change nobody's side, and nobody
//! warns before they attack.

use super::{Fighter, Standing, take_up};
use crate::{
    actor_behavior::OwnArms,
    actors::Actor,
    conversation::Conversation,
    door_crossing::DoorCrossing,
    physics::{MoveMode, PlayerBody, WalkState},
    streaming::ActiveSpace,
    sun::GameClock,
    things::{Holders, Things},
    vitals::{PLAYER_BASE, Vitals},
};
use bevy::{ecs::system::SystemParam, prelude::*};
use bevy_rapier3d::prelude::*;
use combat_rules::{
    notice::{Sought, notice},
    side::{Stance, Temper},
};
use std::collections::HashMap;

/// Seconds between two looks around.
const LOOK: f32 = 0.25;
/// The height of the eyes, where the model of somebody does not say it.
const EYES: f32 = 110.0;
/// Nobody comes to help from further away.
const HELP: f32 = 3_000.0;

/// What decides whom somebody attacks. It stays the same as long as the records do.
#[derive(Clone, Copy)]
pub(super) struct Side {
    temper: Temper,
    to_player: Stance,
    perception: f32,
}

#[derive(SystemParam)]
pub(super) struct Around<'w, 's> {
    space: Option<Res<'w, ActiveSpace>>,
    clock: Option<Res<'w, GameClock>>,
    mode: Option<Res<'w, MoveMode>>,
    talk: Option<Res<'w, Conversation>>,
    crossing: Option<Res<'w, DoorCrossing>>,
    vitals: Res<'w, Vitals>,
    physics: ReadRapierContext<'w, 's>,
}

impl Around<'_, '_> {
    /// Whether somebody could attack the player now.
    fn is_peaceful(&self) -> bool {
        self.mode.as_deref() == Some(&MoveMode::Noclip)
            || self
                .talk
                .as_ref()
                .is_some_and(|talk| talk.blocks_gameplay())
            || self.crossing.as_ref().is_some_and(|it| it.is_active())
            || self.vitals.player_is_dead()
    }

    fn light(&self, is_outside: bool) -> f32 {
        const LAMPS: f32 = 60.0;
        const DAY: f32 = 150.0;
        const NIGHT: f32 = 25.0;
        let hour = self.clock.as_ref().map_or(12.0, |clock| clock.hour());
        match is_outside {
            false => LAMPS,
            true if (6.0..20.0).contains(&hour) => DAY,
            true => NIGHT,
        }
    }

    fn is_clear(&self, from: Vec3, to: Vec3, player: Entity) -> bool {
        let Ok(solid) = self.physics.single() else {
            return true;
        };
        let way = to - from;
        let Ok(ahead) = Dir3::new(way) else {
            return true;
        };
        // People are no walls. Each of them has a body that is moved by hand.
        let filter = QueryFilter::only_fixed().exclude_rigid_body(player);
        let hit = solid.cast_ray(from, *ahead, way.length(), true, filter);
        hit.is_none()
    }
}

/// Those who have nothing to fight.
type Idle = (Standing, Without<Fighter>, Without<OwnArms>);

/// Looks around for everybody who has nothing to fight, and lets them begin.
pub(super) fn watch(
    mut commands: Commands,
    (time, things, holders): (Res<Time>, Res<Things>, Res<Holders>),
    around: Around,
    players: Query<(Entity, &GlobalTransform, &WalkState), With<PlayerBody>>,
    idle: Query<(Entity, &Actor, &GlobalTransform), Idle>,
    fighters: Query<(&Actor, &Fighter, &GlobalTransform)>,
    (mut sides, mut waits): (Local<HashMap<u32, Side>>, Local<f32>),
) {
    *waits -= time.delta_secs();
    if *waits > 0.0 {
        return;
    }
    *waits = LOOK;
    let Ok((player, at, walk)) = players.single() else {
        return;
    };
    if around.is_peaceful() {
        return;
    }
    let settings = things.fight_settings();
    let is_outside = around.space.as_ref().is_none_or(|it| it.interior.is_none());
    let speed = walk.horizontal_velocity.length();
    let weight = holders
        .worn
        .forms()
        .map(|form| things.weight_of(form))
        .sum();
    let plain = Sought {
        is_outside,
        light: around.light(is_outside),
        is_moving: speed > 1.0,
        // Halfway between walking and running.
        is_running: speed > 200.0,
        weight,
        ..default()
    };
    let farthest = combat_rules::notice::range(is_outside, settings);
    let struggles: Vec<_> = (fighters.iter())
        .filter(|(_, fighter, _)| fighter.foe == player)
        .map(|(actor, _, at)| (actor.base_form_id, at.translation()))
        .collect();
    for (entity, actor, place) in &idle {
        let way = at.translation() - place.translation();
        let distance = way.length();
        if distance > farthest {
            continue;
        }
        let base = actor.base_form_id;
        let side = *sides.entry(base).or_insert_with(|| Side {
            temper: things.temper(base),
            to_player: things.stance(base, PLAYER_BASE),
            // silent-ok: animals without skills see as well as anybody without practice.
            perception: things
                .fight_skills(base)
                .map_or(15.0, |(skills, _)| skills[SNEAK]),
        });
        let within = side.temper.attacks_within;
        let begins = side.temper.attacks(side.to_player)
            && within.is_none_or(|within| distance <= within as f32);
        let helps = || {
            let near = (struggles.iter()).filter(|(_, at)| at.distance(place.translation()) < HELP);
            let mut near = near.map(|(other, _)| things.stance(base, *other));
            side.temper.assistance > 0
                && !matches!(side.to_player, Stance::Ally | Stance::Friend)
                && near.any(|stance| side.temper.helps(stance))
        };
        if !begins && !helps() {
            continue;
        }
        let eyes = place.translation() + Vec3::Y * EYES;
        let sought = Sought {
            distance,
            angle: place.forward().angle_between(way).to_degrees(),
            is_clear: around.is_clear(eyes, at.translation(), player),
            ..plain
        };
        if notice(side.perception, false, &sought, settings) > 0.0 {
            debug!("{base:08X} attacks the player from {distance:.0} units away");
            commands
                .entity(entity)
                .insert(take_up(&things, base, player));
        }
    }
}

/// The place of sneaking among the skills.
const SNEAK: usize = 9;
