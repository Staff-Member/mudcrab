//! Arrows: drawn with the bow, loosed, and on their way.
//!
//! STAND-IN(#1321): only the player shoots, and only with bows. The bow does not bend, the view does
//! not come nearer, and an arrow that has hit something cannot be taken back.

use super::{
    Hands, Standing, Struck, View, WIDTH, cast::SpellHits, dice, sneak::Ambush, strike_other,
};
use crate::{
    actor_behavior::{Behaving, MovesItem, OwnArms},
    actors::Actor,
    physics::{PlayerBody, render_origin_displacement},
    streaming::{ActiveSpace, RenderOrigin},
    things::{ArrowShot, Holders, Things},
};
use bevy::{prelude::*, world_serialization::WorldAssetRoot};
use bevy_rapier3d::prelude::*;
use combat_rules::{
    flight::{Flight, shot},
    weapon::{Hold, Weapon},
};

/// Seconds until a bow is drawn as far as it goes: the length of the animation.
const DRAWN: f32 = 1.67;
/// How tall people are.
const TALL: f32 = 130.0;
/// Seconds for which an arrow stays where it hit.
///
/// STAND-IN(#1321): the time of the game is unverified.
const STAYS: f32 = 60.0;

/// How long an arrow is, from the place of its model to the tip, and how deep it sinks in.
const LENGTH: f32 = 58.0;
const SINKS: f32 = 12.0;

/// An arrow on its way or in a wall.
#[derive(Component)]
pub(super) struct Arrow {
    flight: Flight,
    velocity: Vec3,
    /// Units that it has flown.
    flown: f32,
    load: Load,
    /// Where the middle of the world was when the arrow was moved last.
    origin: IVec2,
    /// Seconds until it goes, once it has hit something.
    stays: Option<f32>,
}

/// What flies.
#[derive(Debug, Clone, Copy)]
pub(super) enum Load {
    /// The bow, with the damage of this shot.
    Arrow(Weapon),
    Spell(u32),
}

impl Arrow {
    pub(super) fn new(flight: Flight, velocity: Vec3, load: Load, origin: IVec2) -> Self {
        Self {
            flight,
            velocity,
            flown: 0.0,
            load,
            origin,
            stays: None,
        }
    }
}

/// The bow part of what the player's hands do. Answers `false` if they hold no bow.
pub(super) fn use_bow(
    hands: &mut Hands,
    arms: &mut MovesItem<'_, '_>,
    (is_bow, has_arrow): (bool, bool),
    (pressed, holds): (bool, bool),
    seconds: f32,
) -> bool {
    if !is_bow {
        hands.draws = None;
        return false;
    }
    match &mut hands.draws {
        None if pressed && has_arrow => {
            hands.draws = Some(0.0);
            arms.send("bowAttackStart");
        }
        Some(draws) if holds => *draws += seconds,
        Some(draws) => {
            hands.drew = (*draws / DRAWN).min(1.0);
            hands.draws = None;
            arms.send("attackRelease");
        }
        None => {}
    }
    true
}

/// Lets an arrow go in the moment that the animation has for it.
pub(super) fn loose(
    mut commands: Commands,
    server: Res<AssetServer>,
    arms: Query<&Behaving, With<OwnArms>>,
    (view, origin): (View, Option<Res<RenderOrigin>>),
    (things, holders): (Res<Things>, Res<Holders>),
    mut hands: ResMut<Hands>,
    mut shots: MessageWriter<ArrowShot>,
) {
    let has = |word: &str| arms.iter().any(|arms| arms.has(word));
    if has("arrowAttach") {
        hands.nocked = true;
    }
    if !has("arrowRelease") || !std::mem::take(&mut hands.nocked) {
        return;
    }
    let (Ok(view), Some((held, bow))) = (view.single(), things.held_weapon(&holders)) else {
        return;
    };
    let Some((form, arrow)) = things.arrow_for(&holders, bow.hold) else {
        return;
    };
    let Some((flight, model)) = things.flight(arrow.projectile) else {
        debug!("the arrow {form:08X} cannot fly");
        return;
    };
    shots.write(ArrowShot(form));
    let damage = shot(
        bow.damage,
        arrow.damage,
        hands.drew,
        things.fight_settings(),
    ) * things.players_blow(Some(held));
    debug!(
        "an arrow flies with {damage:.1} damage, drawn {:.2}",
        hands.drew
    );
    let (_, turn, from) = view.to_scale_rotation_translation();
    let arrow = Arrow::new(
        *flight,
        turn * Vec3::NEG_Z * flight.speed * hands.drew.max(LEAST),
        Load::Arrow(Weapon { damage, ..bow }),
        origin.map_or(IVec2::ZERO, |origin| origin.0),
    );
    let place = Transform::from_translation(from).with_rotation(turn);
    let model = WorldAssetRoot(crate::held::scene(&server, model));
    commands.spawn((
        Name::new("Arrow"),
        arrow,
        place,
        Visibility::default(),
        model,
    ));
}

/// The part of its speed that an arrow from a bow has that is hardly drawn.
///
/// STAND-IN(#1321): how the speed depends on the drawing is unverified.
const LEAST: f32 = 0.3;

/// Where a way first meets somebody who stands at `feet`, as a part of the way.
fn meets(from: Vec3, to: Vec3, feet: Vec3) -> Option<f32> {
    let (way, off) = (to - from, from - feet);
    let (along, aside) = (way.xz(), off.xz());
    let (a, b) = (along.length_squared(), along.dot(aside));
    let c = aside.length_squared() - WIDTH * WIDTH;
    // From where to where it is near enough, and from where to where at the right height.
    let near = if a < 1e-6 {
        (c <= 0.0).then_some((0.0, 1.0))?
    } else {
        let root = b * b - a * c;
        let root = (root >= 0.0).then(|| root.sqrt())?;
        ((-b - root) / a, (-b + root) / a)
    };
    let level = if way.y.abs() < 1e-6 {
        (0.0..=TALL).contains(&off.y).then_some((0.0, 1.0))?
    } else {
        let (feet, head) = (-off.y / way.y, (TALL - off.y) / way.y);
        (feet.min(head), feet.max(head))
    };
    let (first, last) = (near.0.max(level.0).max(0.0), near.1.min(level.1).min(1.0));
    (first <= last).then_some(first)
}

/// Moves the arrows until they hit something.
#[allow(clippy::too_many_arguments)]
pub(super) fn fly(
    mut commands: Commands,
    (time, things, mut ambush): (Res<Time>, Res<Things>, Ambush),
    (origin, space): (Option<Res<RenderOrigin>>, Option<Res<ActiveSpace>>),
    (physics, parents): (ReadRapierContext, Query<&ChildOf>),
    players: Query<Entity, With<PlayerBody>>,
    others: Query<(Entity, &GlobalTransform, &Actor), Standing>,
    mut hits: MessageWriter<SpellHits>,
    mut arrows: Query<(Entity, &mut Arrow, &mut Transform)>,
    (mut struck, mut seed): (MessageWriter<Struck>, Local<u32>),
) {
    let Ok(player) = players.single() else {
        return;
    };
    // What flew in another place is not here.
    let is_elsewhere = space.is_some_and(|space| space.is_changed());
    let seconds = time.delta_secs();
    for (entity, mut arrow, mut place) in &mut arrows {
        if is_elsewhere {
            commands.entity(entity).despawn();
            continue;
        }
        if let Some(origin) = &origin
            && origin.0 != arrow.origin
        {
            place.translation -= render_origin_displacement(arrow.origin, origin.0);
            arrow.origin = origin.0;
        }
        if let Some(stays) = &mut arrow.stays {
            *stays -= seconds;
            if *stays <= 0.0 {
                commands.entity(entity).despawn();
            }
            continue;
        }
        let from = place.translation;
        let (to, velocity) =
            (arrow.flight).step(from.to_array(), arrow.velocity.to_array(), seconds);
        let (to, way) = (Vec3::from_array(to), Vec3::from_array(to) - from);
        arrow.velocity = Vec3::from_array(velocity);
        arrow.flown += way.length();
        let Ok(ahead) = Dir3::new(way) else {
            continue;
        };
        let people = others.iter().filter_map(|(who, at, actor)| {
            Some((meets(from, to, at.translation())?, who, (at, actor)))
        });
        let person = people.min_by(|a, b| a.0.total_cmp(&b.0));
        // silent-ok: without solid things nothing is in the way.
        let solid = physics.single().ok().and_then(|solid| {
            let filter = QueryFilter::default()
                .exclude_rigid_body(player)
                .exclude_sensors();
            solid.cast_ray(from, *ahead, way.length(), true, filter)
        });
        let wall = solid.map(|(_, far)| far / way.length());
        let is_of = |who: Entity| {
            solid.is_some_and(|(hit, _)| {
                let mut of = std::iter::once(hit).chain(parents.iter_ancestors(hit));
                of.any(|of| of == who)
            })
        };
        // People are solid too, and their bodies are not exactly round.
        let person = person.filter(|(at, who, _)| {
            let more = if is_of(*who) { 2.0 * WIDTH } else { 0.0 };
            wall.is_none_or(|wall| *at <= wall + more / way.length())
        });
        if let Some((_, who, (at, actor))) = person {
            let base = actor.base_form_id;
            let weapon = match arrow.load {
                Load::Arrow(weapon) => Some(weapon),
                Load::Spell(form) => {
                    hits.write(SpellHits { who, base, form });
                    commands.entity(entity).despawn();
                    continue;
                }
            };
            let is_sneak = ambush.surprises(&things, (who, at, base));
            let luck = (dice(&mut seed), is_sneak);
            if let Some(harm) = strike_other(&things, (base, None), weapon, None, luck) {
                ambush.tell(&things, &harm);
                struck.write(Struck {
                    who,
                    by: player,
                    health: harm.health,
                    blocked: harm.blocked,
                    // silent-ok: no record of an attack belongs to a shot, and only a perk lets
                    // it make somebody reel.
                    stagger: 0.0,
                });
            }
            commands.entity(entity).despawn();
        } else if wall.is_some() && matches!(arrow.load, Load::Spell(_)) {
            commands.entity(entity).despawn();
        } else if let Some(wall) = wall {
            place.translation = from + way * wall - *ahead * (LENGTH - SINKS);
            arrow.stays = Some(STAYS);
        } else if arrow.flown > arrow.flight.range {
            commands.entity(entity).despawn();
        } else {
            *place = Transform::from_translation(to).looking_to(ahead, Vec3::Y);
        }
    }
}

/// Whether the player can shoot with what they hold.
pub(super) fn is_bow(hold: Option<Hold>) -> bool {
    hold == Some(Hold::Bow)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_arrow_meets_whom_it_passes_at_their_height() {
        let (from, feet) = (Vec3::new(0.0, 100.0, 0.0), Vec3::new(0.0, 0.0, -500.0));
        let to = |x: f32, y: f32| Vec3::new(x, y, -1_000.0);
        let at = meets(from, to(0.0, 100.0), feet).unwrap();
        assert!((at - 0.48).abs() < 1e-3, "{at}");
        assert_eq!(meets(from, to(100.0, 100.0), feet), None, "beside");
        assert_eq!(meets(from, to(0.0, 400.0), feet), None, "over the head");
        let short = Vec3::new(0.0, 100.0, -400.0);
        assert_eq!(meets(from, short, feet), None, "not there yet");
        assert_eq!(meets(feet + Vec3::Y * 50.0, short, feet), Some(0.0));
        let above = meets(feet + Vec3::Y * 230.0, feet, feet).unwrap();
        assert!((above - 100.0 / 230.0).abs() < 1e-3, "on the head: {above}");
    }
}
