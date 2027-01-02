//! Who walks into a trigger and out of it, and which references are there at all.
//!
//! A trigger is a reference with a room (`XPRM`) and a script. It has no model.
//!
//! STAND-IN(#1321): only people and animals count, by where they stand. Things that fall or fly into
//! a trigger do not, and `OnTrigger`, which comes as long as somebody is inside, is never sent.

use super::{PapyrusHostResource, ReferenceEntities, ScriptDisabled};
use crate::{
    actors::Actor,
    papyrus_host::{PLAYER_REFERENCE, Room},
    physics::PlayerBody,
    shots::shot_camera_translation,
    streaming::RenderOrigin,
    world::components::{ForLooks, FormId},
};
use bevy::prelude::*;
use shared::coordinates::runtime_to_creation_vector;
use std::collections::BTreeSet;

/// Seconds between two looks.
const LOOK: f32 = 0.1;
/// How far a body reaches to the sides and from its middle up and down, in game units.
const REACH: [f32; 2] = [18.0, 60.0];

/// The room of a reference whose scripts can hear of it.
#[derive(Component, Debug)]
pub(super) struct Trigger(pub(super) Room);

type People<'w, 's> = Query<
    'w,
    's,
    (&'static FormId, &'static GlobalTransform),
    (With<Actor>, Without<ScriptDisabled>, Without<ForLooks>),
>;

/// Tells the triggers who stands in them, and the scripts where people are.
pub(super) fn watch(
    time: Res<Time<Virtual>>,
    mut since: Local<f32>,
    host: NonSend<PapyrusHostResource>,
    origin: Option<Res<RenderOrigin>>,
    people: People,
    player: Query<&GlobalTransform, With<PlayerBody>>,
    triggers: Query<(&FormId, &GlobalTransform, &Trigger), Without<ScriptDisabled>>,
) {
    *since += time.delta_secs();
    if time.is_paused() || *since < LOOK {
        return;
    }
    *since = 0.0;
    let mut bodies = Vec::new();
    {
        let mut world = host.0.world();
        let is_outside = world
            .live
            .player
            .is_some_and(|player| player.interior.is_none());
        // silent-ok: a house, and a world without an origin, are not moved.
        let origin = origin.filter(|_| is_outside).map(|origin| origin.0);
        let moved = shot_camera_translation([0.0; 3], origin.unwrap_or_default()); // silent-ok: as above.
        for (form, place) in &people {
            let feet = place.translation();
            let absolute = runtime_to_creation_vector((feet - moved).to_array());
            world.places.insert(form.0, Some(absolute));
            bodies.push((form.0, feet + Vec3::Y * REACH[1]));
        }
        // Who flies about without a body walks into nothing.
        if world.live.player.is_some()
            && let Ok(body) = player.single()
        {
            bodies.push((PLAYER_REFERENCE, body.translation()));
        }
    }
    for (form, place, trigger) in &triggers {
        let to_room = place.affine().inverse();
        let inside = bodies.iter().filter(|(_, body)| {
            let body = to_room.transform_point3(*body);
            trigger
                .0
                .holds(runtime_to_creation_vector(body.to_array()), REACH)
        });
        let inside: BTreeSet<u32> = inside.map(|(who, _)| *who).collect();
        host.0.stand_in(form.0, inside);
    }
}

/// A reference that is no longer in the world has no model either.
pub(super) fn forget(
    gone: On<Remove, FormId>,
    forms: Query<&FormId>,
    entities: Option<Res<ReferenceEntities>>,
    host: Option<NonSend<PapyrusHostResource>>,
) {
    let (Some(host), Ok(form)) = (host, forms.get(gone.entity)) else {
        return;
    };
    // A copy for looks has the same number, and so has whoever came instead of this one.
    let real = entities.and_then(|entities| entities.0.get(&form.0).copied());
    if real.is_none_or(|real| real == gone.entity) {
        host.0.world().forget_place(form.0);
    }
}
