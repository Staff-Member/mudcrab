//! People greet the player in passing. The line is one of the game's own greetings, and the player
//! keeps the control.

use super::{Ask, Conversation, Farewell};
use crate::{
    actor_behavior::Lives,
    actors::Actor,
    fight::{Dead, Fighter},
    physics::{PlayerBody, PlayerInput},
    routines::Rest,
    world::components::FormId,
};
use bevy::{platform::collections::HashMap, prelude::*};
use bevy_rapier3d::prelude::{QueryFilter, ReadRapierContext};

/// How near the player has to come, in game units.
///
/// STAND-IN(#1321): this and the times are this engine's own choice, as nobody has measured them in
/// the original game.
const NEAR: f32 = 150.0;
/// Nobody greets somebody on another floor.
const FLOOR: f32 = 80.0;
/// Seconds between two looks around.
const LOOKS: f32 = 0.5;
/// Seconds until the same person greets again.
const AGAIN: f64 = 60.0;

/// When each person last greeted the player, in seconds of the game's run.
#[derive(Default)]
pub(super) struct Greeted {
    last: HashMap<u32, f64>,
    next_look: f64,
}

type Passers = (
    Entity,
    &'static FormId,
    &'static GlobalTransform,
    Option<&'static InheritedVisibility>,
    Rest,
);
type Awake = (
    With<Actor>,
    With<Lives>,
    Without<Dead>,
    Without<Fighter>,
    Without<crate::world::components::ForLooks>,
);

pub(super) fn in_passing(
    time: Res<Time<Virtual>>,
    mut greeted: Local<Greeted>,
    mut conversation: ResMut<Conversation>,
    input: PlayerInput,
    player: Query<(Entity, &GlobalTransform), With<PlayerBody>>,
    people: Query<Passers, Awake>,
    physics: ReadRapierContext,
) {
    let now = time.elapsed_secs_f64();
    if now < greeted.next_look {
        return;
    }
    greeted.next_look = now + f64::from(LOOKS);
    if time.is_paused() || !conversation.is_silent() || !input.moves_player() {
        return;
    }
    let Ok((body, place)) = player.single() else {
        return;
    };
    let here = place.translation();
    let near = people.iter().filter_map(|(entity, id, place, seen, rest)| {
        let way = place.translation() - here;
        let distance = way.xz().length();
        let comes = distance < NEAR
            // The player's middle is about half a person above the feet of the other one.
            && way.y.abs() < FLOOR + 64.0
            && seen.is_none_or(|seen| seen.get())
            && !rest.is_in_bed();
        let last = greeted.last.get(&id.0);
        let is_new = last.is_none_or(|last| now - last > AGAIN);
        (comes && is_new).then_some((distance, entity, id.0, place.translation()))
    });
    let Some((_, _, speaker, feet)) = near.min_by(|one, other| one.0.total_cmp(&other.0)) else {
        return;
    };
    // Nobody greets through a wall. Without a physics world nothing can be in between.
    if let Ok(physics) = physics.single() {
        let filter = QueryFilter::only_fixed().exclude_rigid_body(body);
        let way = feet + Vec3::Y * 100.0 - here;
        if physics.cast_ray(here, way, 1.0, true, filter).is_some() {
            return;
        }
    }
    greeted.last.insert(speaker, now);
    conversation.greet(speaker);
}

impl Conversation {
    /// Whether nobody speaks with the player or is about to.
    fn is_silent(&self) -> bool {
        !self.blocks_gameplay() && self.farewell.is_none() && self.last_words.is_none()
    }

    /// Somebody greets the player, who goes on.
    fn greet(&mut self, speaker: u32) {
        self.farewell = Some(Farewell {
            speaker,
            ask: Some(Ask::Greet),
            number: 0,
            said: Vec::new(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialogue::Step;

    #[test]
    fn a_greeting_leaves_the_player_the_control() {
        let mut conversation = Conversation::default();
        assert!(conversation.is_silent());
        conversation.greet(7);
        assert!(!conversation.is_silent() && !conversation.blocks_gameplay());
        conversation.receive_farewell(Step {
            said: vec!["Hello.".into()],
            ends: true,
            ..Step::default()
        });
        assert!(!conversation.blocks_gameplay() && !conversation.says_farewell());
        // The words are on the screen for a moment.
        assert!(!conversation.is_silent());
    }
}
