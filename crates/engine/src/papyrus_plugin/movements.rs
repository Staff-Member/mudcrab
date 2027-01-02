//! Scripts that move levers, gates and traps, and that wait until a movement is over.

use super::{PapyrusHostResource, ReferenceEntities};
use crate::{actor_behavior::Moves, world::components::FormId};
use bevy::prelude::*;

/// Seconds after which a thing that has no rules is not waited for any more. Its model can still be
/// on its way until then.
const PATIENCE: f32 = 5.0;
/// Seconds in which every script that waits can hear that a movement is over.
const KEPT: f32 = 1.0;

/// A script wants a thing to move.
#[derive(Message, Debug, Clone)]
pub(super) struct Move {
    pub reference: u32,
    pub event: String,
}

/// Tells the rules of each thing what its scripts want.
pub(super) fn tell(
    time: Res<Time>,
    entities: Res<ReferenceEntities>,
    mut wanted: MessageReader<Move>,
    mut things: Query<Moves, With<FormId>>,
    mut waiting: Local<Vec<(Move, f32)>>,
) {
    waiting.extend(wanted.read().map(|wanted| (wanted.clone(), 0.0)));
    // A thing gets its orders one after the other, in their order.
    waiting.retain_mut(|(wanted, since)| {
        let thing = entities.0.get(&wanted.reference);
        // silent-ok: it is not there yet, and the order waits.
        if let Some(mut moves) = thing.and_then(|thing| things.get_mut(*thing).ok()) {
            moves.send(&wanted.event);
            return false;
        }
        *since += time.delta_secs();
        *since < PATIENCE
    });
}

/// Tells the scripts which of the movements they wait for are over.
pub(super) fn answer(
    time: Res<Time>,
    host: NonSend<PapyrusHostResource>,
    entities: Res<ReferenceEntities>,
    mut things: Query<Moves, With<FormId>>,
    here: Query<(), With<FormId>>,
) {
    let mut world = host.0.world();
    world
        .awaited
        .retain(|_, awaited| !awaited.is_over || awaited.seconds < KEPT);
    for ((reference, word), awaited) in &mut world.awaited {
        if awaited.is_over {
            awaited.seconds += time.delta_secs();
            continue;
        }
        let thing = entities.0.get(reference).copied();
        let Some(thing) = thing.filter(|thing| here.contains(*thing)) else {
            // What is not loaded does not move.
            awaited.is_over = true;
            continue;
        };
        match things.get_mut(thing) {
            Ok(moves) => awaited.is_over |= moves.has(word),
            Err(_) => {
                awaited.seconds += time.delta_secs();
                awaited.is_over |= awaited.seconds > PATIENCE;
            }
        }
        if awaited.is_over {
            awaited.seconds = 0.0;
        }
    }
}
