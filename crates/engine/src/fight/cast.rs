//! Casting: a spell in the right hand is charged while the button is down, and let go with it.
//!
//! STAND-IN(#1321): only the player casts, with one hand. Only what changes
//! health, magicka or stamina works, nothing burns on, and the fire in the hand and on the way is not
//! seen.

use super::{
    Hands, Standing, Struck, View, WIDTH,
    shoot::{Arrow, Load},
};
use crate::{
    actor_behavior::{Behaving, MovesItem, OwnArms},
    actors::Actor,
    papyrus_host::PLAYER_REFERENCE,
    physics::PlayerBody,
    streaming::RenderOrigin,
    things::{Holders, Things},
    vitals::{PLAYER_BASE, Vital, Vitals},
};
use bevy::{prelude::*, world_serialization::WorldAssetRoot};
use bevy_rapier3d::prelude::*;
use inventory_rules::{
    effect::Change,
    spell::{Casting, Delivery},
};
use std::f32::consts::PI;

/// The number that the animations have for a spell in a hand.
pub(super) const SPELL: f32 = 9.0;
/// Seconds after which a spell goes that the animation never lets go.
const LATEST: f32 = 0.5;
/// Seconds between two moments in which a lasting spell works.
const BEAT: f32 = 0.25;
/// How far to each side a stream reaches, as a part of a half turn.
const STREAM: f32 = 0.06;
/// How high the middle of somebody is.
const MIDDLE: f32 = 70.0;

/// A spell that is being cast.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Cast {
    form: u32,
    /// Seconds since the button went down.
    since: f32,
    is_ready: bool,
    /// Seconds since it was let go.
    pub(super) released: Option<f32>,
    /// Seconds until a lasting one works again.
    beat: f32,
}

/// The spell part of what the player's hands do. Answers `false` if they hold no spell.
pub(super) fn use_spell(
    hands: &mut Hands,
    arms: &mut MovesItem<'_, '_>,
    things: &Things,
    (holders, vitals): (&Holders, &Vitals),
    (pressed, holds): (bool, bool),
    seconds: f32,
) -> bool {
    let Some((form, spell)) = things.ready_spell(holders) else {
        hands.cast = None;
        return false;
    };
    let lasts = spell.casting == Casting::Lasting;
    let Some(cast) = &mut hands.cast else {
        let magicka = vitals.of(PLAYER_REFERENCE, Vital::Magicka);
        // silent-ok: whoever has lost none yet is not among them.
        let left = magicka.map_or(f32::MAX, |magicka| magicka.left());
        let cost = things.spell_cost(form, PLAYER_BASE).unwrap_or(0.0); // silent-ok: as a power.
        if pressed && (cost <= 0.0 || left > 0.0 && (lasts || left >= cost)) {
            arms.send(match (spell.delivery, lasts) {
                (Delivery::Caster, false) => "MRh_SpellSelfStart",
                (Delivery::Caster, true) => "MRh_SpellSelfConcentrationStart",
                (_, false) => "MRh_SpellAimedStart",
                (_, true) => "MRh_SpellAimedConcentrationStart",
            });
            hands.cast = Some(Cast {
                form,
                ..Cast::default()
            });
        }
        return true;
    };
    cast.since += seconds;
    if let Some(released) = &mut cast.released {
        *released += seconds;
        return true;
    }
    if !cast.is_ready && cast.since >= spell.charges {
        cast.is_ready = true;
        arms.send("MRh_SpellReady_Event");
    }
    if holds {
        return true;
    }
    if cast.is_ready && !lasts {
        cast.released = Some(0.0);
        arms.send("MRh_SpellRelease_Event");
    } else {
        // It was not ready, or has lasted for long enough.
        hands.cast = None;
        arms.send("CastStop");
    }
    true
}

/// A spell that flew has met somebody.
#[derive(Message, Debug, Clone, Copy)]
pub(super) struct SpellHits {
    pub who: Entity,
    pub base: u32,
    pub form: u32,
}

/// Lets the spells work that met somebody.
pub(super) fn arrive(
    mut hits: MessageReader<SpellHits>,
    players: Query<Entity, With<PlayerBody>>,
    ids: Query<&crate::world::components::FormId>,
    (things, mut vitals): (Res<Things>, ResMut<Vitals>),
    mut struck: MessageWriter<Struck>,
) {
    for hit in hits.read() {
        // silent-ok: whoever is gone meanwhile feels nothing.
        if let (Ok(player), Ok(id)) = (players.single(), ids.get(hit.who)) {
            let (who, by) = ((hit.who, id.0, hit.base), (player, hit.form, 1.0));
            struck.write_batch(reach(&things, &mut vitals, who, by));
        }
    }
}

/// What of somebody a change hurts, if it does.
fn harm(change: &Change) -> Option<f32> {
    const HEALTH: u32 = 24;
    (change.value == HEALTH && change.amount < 0.0).then_some(-change.amount)
}

/// Lets a spell reach somebody else. Harm goes the way of a blow, so that they answer it.
pub(super) fn reach(
    things: &Things,
    vitals: &mut Vitals,
    (who, reference, base): (Entity, u32, u32),
    (by, form, part): (Entity, u32, f32),
) -> Option<Struck> {
    let mut health = 0.0;
    for change in things.spell_changes(form, base) {
        let change = Change {
            amount: change.amount * part,
            ..change
        };
        match harm(&change) {
            Some(harm) => health += harm,
            None => vitals.change(things, (reference, base), &change),
        }
    }
    (health > 0.0).then_some(Struck {
        who,
        by,
        health,
        blocked: None,
        stagger: 0.0,
    })
}

type Others<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static GlobalTransform,
        &'static Actor,
        &'static crate::world::components::FormId,
    ),
    Standing,
>;

/// Lets the spell go in the moment that the animation has for it, and a lasting one work.
#[allow(clippy::too_many_arguments)]
pub(super) fn cast(
    mut commands: Commands,
    (time, server): (Res<Time<Virtual>>, Res<AssetServer>),
    arms: Query<&Behaving, With<OwnArms>>,
    (view, origin): (View, Option<Res<RenderOrigin>>),
    (players, physics): (Query<Entity, With<PlayerBody>>, ReadRapierContext),
    things: Res<Things>,
    others: Others,
    mut vitals: ResMut<Vitals>,
    mut hands: ResMut<Hands>,
    mut struck: MessageWriter<Struck>,
) {
    let Some(mut cast) = hands.cast.filter(|cast| cast.is_ready) else {
        return;
    };
    let (Some(spell), Ok(view), Ok(player)) =
        (things.spell(cast.form), view.single(), players.single())
    else {
        return;
    };
    let me = (PLAYER_REFERENCE, PLAYER_BASE);
    let cost = things.spell_cost(cast.form, PLAYER_BASE).unwrap_or(0.0); // silent-ok: as a power.
    let is_own = spell.delivery == Delivery::Caster;
    if spell.casting == Casting::Lasting {
        let seconds = time.delta_secs();
        let left = vitals.take(&things, me, Vital::Magicka, cost * seconds);
        cast.beat -= seconds;
        if cast.beat <= 0.0 {
            cast.beat += BEAT;
            if is_own {
                for change in things.spell_changes(cast.form, PLAYER_BASE) {
                    let amount = change.amount * BEAT;
                    vitals.change(&things, me, &Change { amount, ..change });
                }
            } else if let Some((who, _, actor, id)) = faced(
                view,
                things.spell_range(cast.form),
                &others,
                &physics,
                player,
            ) {
                let who = (who, id.0, actor.base_form_id);
                let by = (player, cast.form, BEAT);
                struck.write_batch(reach(&things, &mut vitals, who, by));
            }
        }
        // Without magicka it goes out.
        hands.cast = left.is_none_or(|left| left > 0.0).then_some(cast);
        return;
    }
    let goes = arms.iter().any(|arms| arms.has("MRh_SpellFire_Event"));
    if !cast.released.is_some_and(|since| goes || since > LATEST) {
        return;
    }
    hands.cast = None;
    debug!("the player casts {} for {cost:.1}", spell.name);
    vitals.take(&things, me, Vital::Magicka, cost);
    if is_own {
        for change in things.spell_changes(cast.form, PLAYER_BASE) {
            vitals.change(&things, me, &change);
        }
        return;
    }
    let Some((flight, model)) = things.spell_flight(cast.form) else {
        debug!("{} cannot fly", spell.name);
        return;
    };
    let (_, turn, from) = view.to_scale_rotation_translation();
    let origin = origin.map_or(IVec2::ZERO, |origin| origin.0);
    let bolt = Arrow::new(
        *flight,
        turn * Vec3::NEG_Z * flight.speed,
        Load::Spell(cast.form),
        origin,
    );
    let mut bolt = commands.spawn((
        Name::new("Spell"),
        bolt,
        Transform::from_translation(from).with_rotation(turn),
        Visibility::default(),
    ));
    if !model.is_empty() {
        bolt.insert(WorldAssetRoot(crate::held::scene(&server, model)));
    }
}

/// Whoever a stream from the eyes meets, with nothing solid between.
fn faced<'a>(
    view: &GlobalTransform,
    range: f32,
    others: &'a Others,
    physics: &ReadRapierContext,
    player: Entity,
) -> Option<(
    Entity,
    &'a GlobalTransform,
    &'a Actor,
    &'a crate::world::components::FormId,
)> {
    let (from, ahead) = (view.translation(), view.forward().as_vec3());
    let near = others.iter().filter(|(_, place, ..)| {
        let to = place.translation() + Vec3::Y * MIDDLE - from;
        let wide = WIDTH / to.length().max(1.0) / PI;
        to.length() < range && to.angle_between(ahead) / PI < STREAM + wide
    });
    let found = near.min_by(|a, b| {
        let far = |place: &GlobalTransform| place.translation().distance_squared(from);
        far(a.1).total_cmp(&far(b.1))
    })?;
    let middle = found.1.translation() + Vec3::Y * MIDDLE - from;
    // silent-ok: without solid things nothing is between.
    let hit = physics.single().ok().zip(Dir3::new(middle).ok());
    let hit = hit.and_then(|(solid, way)| {
        let filter = QueryFilter::only_fixed().exclude_rigid_body(player);
        solid.cast_ray(from, *way, middle.length() - WIDTH, true, filter)
    });
    hit.is_none().then_some(found)
}
