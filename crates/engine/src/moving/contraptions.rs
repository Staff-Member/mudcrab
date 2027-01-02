//! Levers, gates, traps and puzzle doors: things whose model names a project of movements, as the
//! bodies of people do. The game's own rules move them ([`crate::actor_behavior`]), and scripts tell
//! them what to do.

use crate::{
    actor_behavior::{AtRest, Contraption, Moves},
    sound::HearNamed,
    streaming::{PendingAssetProfile, door_shapes},
    world::components::ForLooks,
};
use bevy::{gltf::GltfSceneExtras, prelude::*};
use bevy_rapier3d::prelude::{Collider, RigidBody};
use std::collections::HashMap;

/// The solid parts that move with a contraption.
#[derive(Component)]
pub(super) struct Solid {
    parts: Vec<SolidPart>,
}

struct SolidPart {
    /// What the part hangs on, from the contraption down to the part itself.
    chain: Vec<Entity>,
    /// From the part at rest to the contraption, turned around.
    back: Mat4,
    body: Entity,
}

/// Contraptions whose model has come, and whose solid parts do not move yet.
type Unready = (
    With<Contraption>,
    Without<Solid>,
    Without<PendingAssetProfile>,
    Without<ForLooks>,
);

/// Every node below a thing by its name, with the way to it.
fn nodes(
    thing: Entity,
    children: &Query<&Children>,
    names: &Query<(&Name, &Transform)>,
) -> HashMap<String, Vec<Entity>> {
    let mut found = HashMap::new();
    let mut open = vec![(thing, Vec::new())];
    while let Some((entity, way)) = open.pop() {
        for child in children.get(entity).into_iter().flatten() {
            let mut way: Vec<Entity> = way.clone();
            if let Ok((name, _)) = names.get(*child) {
                way.push(*child);
                found.entry(name.to_string()).or_insert(way.clone());
            }
            open.push((*child, way));
        }
    }
    found
}

fn along<'a>(chain: &[Entity], place: impl Fn(Entity) -> Option<&'a Transform>) -> Mat4 {
    let steps = chain.iter().filter_map(|node| place(*node));
    steps.fold(Mat4::IDENTITY, |all, step| all * step.to_matrix())
}

/// Gives each part that the rules move a solid body of its own. The loader made one that stands.
pub(super) fn make_solid(
    mut commands: Commands,
    mut things: Query<(Entity, Moves, Option<&AtRest>), Unready>,
    children: Query<&Children>,
    names: Query<(&Name, &Transform)>,
    extras: Query<&GltfSceneExtras>,
    made: Query<(), (With<Collider>, Without<Name>)>,
) {
    for (thing, moves, rest) in &mut things {
        let shapes = match door_shapes(thing, &children, &extras) {
            Ok(shapes) => shapes.unwrap_or_default(), // silent-ok: a model without shapes is not solid.
            Err(error) => {
                warn!("a contraption is not solid: {error}");
                Vec::new()
            }
        };
        let nodes = nodes(thing, &children, &names);
        let moved: Vec<&str> = moves.bones_of_rules().map(|(bone, _)| bone).collect();
        // A shape moves with the nearest bone above its part.
        let bone_of = |part: &str| {
            let way = nodes.get(part)?;
            let is_moved = |name: &Name| {
                let is = |bone: &&str| bone.eq_ignore_ascii_case(name.as_str());
                moved.iter().any(is)
            };
            let has = |node: &Entity| names.get(*node).is_ok_and(|(name, _)| is_moved(name));
            way.iter().any(has).then_some(way)
        };
        let moving =
            |part: &Option<String>| part.as_deref().is_some_and(|it| bone_of(it).is_some());
        if !shapes.iter().any(|shape| moving(&shape.part)) {
            commands.entity(thing).insert(Solid { parts: Vec::new() });
            continue;
        }
        commands.entity(thing).remove::<(Collider, RigidBody)>();
        for child in children.get(thing).into_iter().flatten() {
            if made.contains(*child) {
                commands.entity(*child).despawn();
            }
        }
        let mut bodies: HashMap<Option<String>, Entity> = HashMap::new();
        for shape in shapes {
            let part = shape.part.filter(|part| bone_of(part).is_some());
            let body = *bodies.entry(part.clone()).or_insert_with(|| {
                let kind = match part {
                    Some(_) => RigidBody::KinematicPositionBased,
                    None => RigidBody::Fixed,
                };
                let body = (Name::new("Moving shape"), kind, Transform::IDENTITY);
                commands.spawn((body, ChildOf(thing))).id()
            });
            commands.spawn((
                shape.collider,
                Transform::from_translation(shape.at),
                crate::physics::world_collision_groups(),
                ChildOf(body),
            ));
        }
        let parts = bodies.into_iter().filter_map(|(part, body)| {
            let chain = nodes.get(&part?)?.clone();
            // The movements may have begun already.
            let place = |node| {
                let first = rest.and_then(|rest| rest.place(node));
                first.or_else(|| names.get(node).ok().map(|(_, place)| place)) // silent-ok: it was found by its name.
            };
            let back = along(&chain, place).inverse();
            Some(SolidPart { chain, back, body })
        });
        let parts = parts.collect();
        commands.entity(thing).insert(Solid { parts });
    }
}

/// Moves the solid bodies with their parts.
pub(super) fn carry(things: Query<&Solid>, mut places: Query<&mut Transform>) {
    for part in things.iter().flat_map(|thing| &thing.parts) {
        let now = {
            let places = places.as_readonly();
            along(&part.chain, |node| {
                places.get_inner(node).ok() // silent-ok: a part that is gone does not move.
            })
        };
        let moved = Transform::from_matrix(now * part.back);
        if let Ok(mut body) = places.get_mut(part.body)
            && (!body.translation.abs_diff_eq(moved.translation, 1e-3)
                || !body.rotation.abs_diff_eq(moved.rotation, 1e-4)
                || !body.scale.abs_diff_eq(moved.scale, 1e-4))
        {
            *body = moved;
        }
    }
}

/// Lets the sounds in the movements be heard.
pub(super) fn sound(
    mut things: Query<(Moves, &GlobalTransform), With<Contraption>>,
    mut hear: MessageWriter<HearNamed>,
) {
    const SOUND: &str = "soundplay.";
    for (moves, place) in &mut things {
        for word in moves.words() {
            let is_sound = word
                .get(..SOUND.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(SOUND));
            if is_sound {
                hear.write(HearNamed::new(&word[SOUND.len()..], place.translation()));
            }
        }
    }
}
