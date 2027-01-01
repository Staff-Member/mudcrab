//! What the player put down: it lies where it fell until somebody takes it.
//!
//! STAND-IN(#563): it does not fall or roll, but lies on the ground before the player at once. Nobody
//! minds it, and nothing tidies it away after some days.

use super::{Holders, Lies, Things, Usable};
use crate::{
    physics::PlayerBody,
    routines::{to_game, to_render},
    streaming::{ActiveSpace, RenderOrigin},
    world::components::{ExpectedModelBounds, FormId, StreamingCamera},
};
use bevy::{prelude::*, world_serialization::WorldAssetRoot};
use bevy_rapier3d::prelude::*;
use inventory_rules::inventory::Stack;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The references from here on belong to what came up during the game, as in the original.
const FIRST: u32 = 0xFF00_0000;
/// How far before the eyes a thing goes down, and how far below them the ground can be.
const BEFORE: f32 = 60.0;
const DEEPEST: f32 = 2_000.0;

/// Something on the ground.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Dropped {
    form: u32,
    count: u32,
    owner: Option<u32>,
    /// The cell inside, or the worldspace outside.
    interior: Option<u32>,
    worldspace: Option<u32>,
    /// In the coordinates of the game.
    place: [f32; 3],
    /// The way in which the player looked, around the upright.
    turn: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Drops {
    lying: BTreeMap<u32, Dropped>,
    /// Counts on, so that no reference comes twice.
    given: u32,
    /// What the player lets go in this frame.
    #[serde(skip)]
    falling: Vec<Stack>,
}

impl Drops {
    pub(super) fn let_go(&mut self, stack: Stack) {
        self.falling.push(stack);
    }

    pub(super) fn lies(&self, reference: u32) -> Option<Lies> {
        let dropped = self.lying.get(&reference)?;
        Some(Lies {
            base: dropped.form,
            count: dropped.count,
            owner: dropped.owner,
        })
    }

    /// Somebody took it. Answers `false` if it was none of these.
    pub(super) fn pick_up(&mut self, reference: u32) -> bool {
        self.lying.remove(&reference).is_some()
    }

    fn put(&mut self, dropped: Dropped) -> u32 {
        let reference = FIRST + self.given;
        self.given += 1;
        self.lying.insert(reference, dropped);
        reference
    }
}

/// A thing on the ground that is drawn.
#[derive(Component)]
pub(super) struct Lying;

/// Puts down what the player let go.
pub(super) fn fall(
    (things, mut holders): (Res<Things>, ResMut<Holders>),
    views: Query<&GlobalTransform, With<StreamingCamera>>,
    players: Query<Entity, With<PlayerBody>>,
    physics: ReadRapierContext,
    (space, origin): (Option<Res<ActiveSpace>>, Option<Res<RenderOrigin>>),
) {
    if holders.bypass_change_detection().drops.falling.is_empty() {
        return;
    }
    let falling = std::mem::take(&mut holders.drops.falling);
    let Ok(view) = views.single() else {
        // Nothing may get lost.
        for stack in falling {
            holders.player.add(stack.form, stack.count, stack.owner);
        }
        return;
    };
    // silent-ok: a game without a world has neither, and is at its middle.
    let origin = origin.map_or(RenderOrigin(IVec2::ZERO), |origin| *origin);
    let (interior, worldspace) = space.map_or((None, None), |it| (it.interior, it.worldspace_id));
    let (eyes, ahead) = (view.translation(), view.forward().with_y(0.0));
    let ahead = ahead.normalize_or(Vec3::NEG_Z);
    // silent-ok: without solid things there is no wall and no ground.
    let solid = physics.single().ok();
    let hit = |from: Vec3, way: Vec3, most: f32| {
        let mut filter = QueryFilter::only_fixed();
        filter.exclude_rigid_body = players.single().ok(); // silent-ok: nobody is in the way then.
        let (_, far) = solid.as_ref()?.cast_ray(from, way, most, true, filter)?;
        Some(far)
    };
    let free = hit(eyes, ahead, BEFORE).map_or(BEFORE, |wall| (wall - 10.0).max(0.0));
    let above = eyes + ahead * free;
    let ground = hit(above, Vec3::NEG_Y, DEEPEST).unwrap_or(120.0); // silent-ok: about where the feet are.
    let turn = ahead.x.atan2(ahead.z);
    for stack in falling {
        // The box of a thing ends at its lowest point.
        let lowest = things.bounds(stack.form).map_or(0.0, |bounds| bounds.min.y);
        let at = above - Vec3::Y * (ground + lowest);
        holders.drops.put(Dropped {
            form: stack.form,
            count: stack.count,
            owner: stack.owner,
            interior,
            worldspace,
            place: to_game(at, interior.is_some(), &origin),
            turn,
        });
    }
}

/// Draws what lies in this place, and only that.
pub(super) fn show(
    mut commands: Commands,
    server: Option<Res<AssetServer>>,
    (things, holders): (Res<Things>, Res<Holders>),
    (space, origin): (Option<Res<ActiveSpace>>, Option<Res<RenderOrigin>>),
    mut shown: Query<(Entity, &FormId, &mut Transform), With<Lying>>,
) {
    let moved = origin.as_ref().is_some_and(|origin| origin.is_changed());
    let elsewhere = space.as_ref().is_some_and(|space| space.is_changed());
    if !holders.is_changed() && !things.is_added() && !moved && !elsewhere {
        return;
    }
    // silent-ok: as above.
    let origin = origin.map_or(RenderOrigin(IVec2::ZERO), |origin| *origin);
    let here = space.map_or((None, None), |it| (it.interior, it.worldspace_id));
    let is_here = |dropped: &&Dropped| match here.0 {
        Some(_) => dropped.interior == here.0,
        None => dropped.interior.is_none() && dropped.worldspace == here.1,
    };
    let lying = &holders.drops.lying;
    let place = |dropped: &Dropped| {
        Transform::from_translation(to_render(dropped.place, here.0.is_some(), &origin))
            .with_rotation(Quat::from_rotation_y(dropped.turn))
    };
    let mut drawn = Vec::new();
    for (entity, id, mut at) in &mut shown {
        match lying.get(&id.0).filter(is_here) {
            Some(dropped) => {
                at.set_if_neq(place(dropped));
                drawn.push(id.0);
            }
            None => commands.entity(entity).despawn(),
        }
    }
    for (reference, dropped) in lying {
        if drawn.contains(reference) || !is_here(&dropped) {
            continue;
        }
        let mut thing = commands.spawn((
            Name::new("Dropped"),
            Lying,
            Usable,
            FormId(*reference),
            place(dropped),
            Visibility::default(),
        ));
        if let Some(bounds) = things.bounds(dropped.form) {
            thing.insert(bounds);
        }
        match server.as_ref().zip(things.look(dropped.form)) {
            Some((server, model)) => {
                thing.insert(WorldAssetRoot(crate::held::scene(server, model)));
            }
            None => debug!("{:08X} has no model to lie there", dropped.form),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_never_comes_twice() {
        let mut drops = Drops::default();
        let dropped = Dropped {
            form: 7,
            count: 3,
            owner: None,
            interior: None,
            worldspace: Some(0x3C),
            place: [1.0, 2.0, 3.0],
            turn: 0.0,
        };
        let one = drops.put(dropped);
        assert_eq!(
            drops.lies(one).map(|lies| (lies.base, lies.count)),
            Some((7, 3))
        );
        assert!(drops.pick_up(one) && !drops.pick_up(one));
        assert_ne!(drops.put(dropped), one);
        let saved = serde_json::to_string(&drops).unwrap();
        let loaded: Drops = serde_json::from_str(&saved).unwrap();
        assert_eq!((loaded.lying, loaded.given), (drops.lying, 2));
    }
}
