//! Who goes somewhere for a scene, and tells it when they are there.

use super::{Doing, Routines, Sliding, THERE, Walking, place_of, planner::Stand, to_render};
use crate::{
    actors::Actor,
    config::EngineConfig,
    papyrus_host::{OrdersChanged, SceneLineOver},
    streaming::{ActiveSpace, RenderOrigin},
    world::components::FormId,
};
use bevy::prelude::*;
use std::collections::HashMap;

/// A scene does not wait longer than this for somebody who finds no way, in seconds.
const PATIENCE: f32 = 60.0;
/// Seconds until the next list when somebody gets other orders.
const SOON: f32 = 0.5;

/// Somebody has to be at a place for a scene. Without a person or a place there is nothing to wait
/// for.
#[derive(Debug, Clone, PartialEq)]
pub struct Staged {
    pub over: SceneLineOver,
    pub goes: Option<(u32, Stand)>,
}

type Cast<'w, 's> = Query<
    'w,
    's,
    (
        &'static FormId,
        &'static GlobalTransform,
        Option<&'static Doing>,
        Has<Walking>,
        Has<Sliding>,
    ),
    With<Actor>,
>;

/// Asks for a new list soon when the orders of somebody change.
pub(super) fn hurry(mut changed: MessageReader<OrdersChanged>, mut routines: ResMut<Routines>) {
    if changed.read().count() > 0 {
        routines.next_look = routines.next_look.min(SOON);
        routines.hurries = true;
    }
}

/// STAND-IN(#1321): a package of a scene is over when its actor has come to the place. In the game
/// some go on, for example passing the time there.
pub(super) fn report(
    time: Res<Time>,
    routines: Res<Routines>,
    (origin, space, config): (Res<RenderOrigin>, Res<ActiveSpace>, Res<EngineConfig>),
    people: Cast,
    // Seconds that each one is on the way. `None` for those who are there.
    mut waits: Local<HashMap<SceneLineOver, Option<f32>>>,
    mut over: MessageWriter<SceneLineOver>,
) {
    let staged = routines.table.as_ref().map(|table| table.staged.as_slice());
    let staged = staged.unwrap_or_default(); // silent-ok: without a list nobody goes anywhere.
    waits.retain(|known, _| staged.iter().any(|it| it.over == *known));
    let here = place_of(&space, &config);
    for Staged { over: what, goes } in staged {
        let wait = waits.entry(*what).or_insert(Some(0.0));
        let Some(seconds) = wait else {
            continue;
        };
        *seconds += time.delta_secs();
        let is_there = goes.is_none_or(|(id, stand)| {
            let mut found = people.iter().filter(|(person, ..)| person.0 == id);
            // Who is not near the player is where they should be at once.
            let Some((_, at, doing, walks, slides)) = found.next() else {
                return true;
            };
            let goal = to_render(stand.at, routines.inside, &origin);
            let is_near = (at.translation() - goal).xz().length() <= 2.0 * THERE;
            // Whoever has just come has not been told yet.
            let is_told = doing.is_some_and(|doing| doing.0.stand == stand);
            let is_done = is_told && !walks && !slides;
            is_done && is_near && stand.space == here
        });
        if is_there || *seconds > PATIENCE {
            *wait = None;
            over.write(*what);
        }
    }
}
