//! Travelling to a place of the map: what forbids it, and the time that passes.
//!
//! STAND-IN(#1321): scripts cannot forbid journeys yet, nobody comes along, and the people on the way
//! do not notice how much time has passed.

use super::{Outside, Places};
use crate::{
    config::EngineConfig,
    conversation::Conversation,
    door_crossing::{DoorCrossing, travel_through},
    doors::LoadDoor,
    fight::{Foe, guards_come},
    physics::{MoveMode, PlayerBody, WalkState},
    streaming::ActiveSpace,
    sun::{HourPasses, pass_time},
    things::{Overloaded, Things},
    vitals::Vitals,
};
use bevy::prelude::*;
use map_rules::{Refusal, journey, refusal};

/// The words of the game for a reason.
fn words(reason: Refusal) -> &'static str {
    match reason {
        Refusal::EnemiesNear => "sNoFastTravelHostileActorsNear",
        Refusal::Pursued => "sNoFastTravelAlarm",
        Refusal::Overloaded => "sNoFastTravelOverencumbered",
        Refusal::Hurt => "sFastTravelNoTravelHealthDamage",
        Refusal::SwitchedOff => "sNoFastTravelScriptBlock",
        Refusal::InTheAir => "sNoFastTravelInAir",
        Refusal::Busy => "sNoFastTravelDefault",
        Refusal::Forbidden => "sNoFastTravelCell",
    }
}

/// What the game says when the player cannot travel now.
pub fn refused(world: &mut World) -> Option<String> {
    let guards_come = guards_come(world);
    let mut walks = world.query_filtered::<&WalkState, With<PlayerBody>>();
    let walks_now = world.get_resource::<MoveMode>() == Some(&MoveMode::Walk);
    let is_in_air = walks_now && walks.iter(world).any(|state| state.airborne);
    let space = world.get_resource::<ActiveSpace>().copied();
    let config = world.get_resource::<EngineConfig>();
    let is_forbidden = (world.get_resource::<Places>().zip(space).zip(config)).is_some_and(
        |((places, space), config)| places.forbids_travel(&space, config.worldspace_id),
    );
    let world = &*world;
    let vitals = world.get_resource::<Vitals>();
    let reason = refusal(|reason| match reason {
        Refusal::EnemiesNear => world.get_resource::<Foe>().is_some_and(Foe::is_there),
        Refusal::Pursued => guards_come,
        Refusal::Overloaded => world.get_resource::<Overloaded>().is_some_and(|it| it.0),
        Refusal::Hurt => vitals.is_some_and(Vitals::player_is_hurt),
        Refusal::SwitchedOff => false,
        Refusal::InTheAir => is_in_air,
        Refusal::Busy => {
            let crossing = world.get_resource::<DoorCrossing>();
            let talks = world.get_resource::<Conversation>();
            vitals.is_some_and(Vitals::player_is_dead)
                || crossing.is_some_and(DoorCrossing::is_active)
                || talks.is_some_and(Conversation::blocks_gameplay)
        }
        Refusal::Forbidden => is_forbidden,
    })?;
    let name = words(reason);
    let things = world.get_resource::<Things>();
    Some(things.map_or(name, |things| things.word(name)).to_owned())
}

/// Brings the player to a place with the fade and the loading of a door, and lets the time of the
/// journey pass.
pub fn travel(world: &mut World, place: u32) -> Result<String, String> {
    let places = world.get_resource::<Places>();
    let places = places.ok_or("the places are not read yet")?;
    let sight = places.sight(place);
    let sight = sight.ok_or_else(|| format!("{place:08X} is no place of the map"))?;
    let name = sight.name.clone();
    let arrival = sight.arrival.clone();
    let arrival = arrival.ok_or_else(|| format!("nobody can travel to {name}"))?;
    let [x, y, _] = arrival.place();
    travel_through(world, LoadDoor::unplaced(arrival, &name))?;
    let from = world
        .get_resource::<Outside>()
        .and_then(|outside| outside.0);
    let hours = from.map_or(0.0, |(_, [east, north, _])| journey([east, north], [x, y]));
    pass(world, hours);
    Ok(format!("travelling to {name}, {hours:.1} hours"))
}

/// The full hours let everybody rest, as when the player waits.
fn pass(world: &mut World, hours: f32) {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a journey takes some hours"
    )]
    let full = hours.floor().clamp(0.0, 240.0) as usize;
    world.write_message_batch(std::iter::repeat_n(HourPasses, full));
    pass_time(world, f64::from(hours.fract()));
}
