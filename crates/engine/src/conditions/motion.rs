//! Capture movement and selected opponents without retaining world entity handles.

use bevy::prelude::{Component, Entity, Has, With, World};
use condition_rules::FormId;
use std::collections::HashMap;

use super::{PLAYER_REFERENCE, RuntimeConditions, RuntimeInputs};
use crate::physics::{MoveMode, PlayerBody, WalkIntent, WalkState};
use crate::world::components::FormId as PlacedId;

/// The combat system's selected opponent. Attach to the actor, not to its target.
/// An explicit empty selection is different from an actor without a reading.
#[derive(Component, Debug, Clone, Copy)]
pub struct CombatFocus(pub Option<Entity>);

/// Per-axis path controller readings in Creation coordinates.
/// The direction of motion alone does not establish the desired facing.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct PathingAngles {
    pub target_offset: [Option<f32>; 3],
    pub target_angle: [Option<f32>; 3],
    pub current_angle: [Option<f32>; 3],
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Motion {
    pub target: Option<f32>,
    pub current: Option<f32>,
}

fn identity(id: Option<&PlacedId>, player: bool) -> Option<FormId> {
    if player {
        Some(FormId(PLAYER_REFERENCE))
    } else {
        id.filter(|id| id.0 != 0).map(|id| FormId(id.0))
    }
}

impl RuntimeInputs {
    pub(super) fn capture_motion(&mut self, world: &mut World) {
        // A parked WALK body in noclip does not describe the camera's movement.
        if world.get_resource::<MoveMode>() == Some(&MoveMode::Walk) {
            let mut bodies = world.query_filtered::<Option<&WalkState>, With<PlayerBody>>();
            if let Ok(body) = bodies.single(world) {
                let current = body
                    .map(|state| state.horizontal_velocity.length())
                    .filter(|n| n.is_finite());
                let target = world
                    .get_resource::<WalkIntent>()
                    .filter(|intent| intent.target_speed.is_finite() && intent.target_speed >= 0.0)
                    .map(|intent| (intent.wish_dir * intent.target_speed).length())
                    .filter(|n| n.is_finite());
                self.player_motion = Some(Motion { current, target });
            }
        }
        let mut angles = world.query::<(Option<&PlacedId>, Has<PlayerBody>, &PathingAngles)>();
        for (id, player, reading) in angles.iter(world) {
            if let Some(actor) = identity(id, player) {
                self.pathing
                    .entry(actor)
                    .and_modify(|r| *r = None)
                    .or_insert(Some(*reading));
            }
        }
        let mut focuses = world.query::<(Option<&PlacedId>, Has<PlayerBody>, &CombatFocus)>();
        let mut targets = HashMap::new();
        for (id, player, focus) in focuses.iter(world) {
            let Some(actor) = identity(id, player) else {
                continue;
            };
            let target = match focus.0 {
                None => Some(None),
                Some(entity) => identity(
                    world.get::<PlacedId>(entity),
                    world.get::<PlayerBody>(entity).is_some(),
                )
                .filter(|id| *id != actor)
                .map(Some),
            };
            // Duplicate owners and stale entity generations cannot establish an empty slot.
            targets
                .entry(actor)
                .and_modify(|r| *r = None)
                .or_insert(target);
        }
        for (actor, target) in targets {
            // The snapshot shares provider data until the first write. Retire superseded
            // selections in the publisher too, or a later return can restore old readings.
            let previous = self.activity().and_then(|c| c.selection(actor));
            if previous.is_some() && previous == target {
                continue;
            }
            if previous.is_some()
                && let Some(mut stored) = world.get_resource_mut::<RuntimeConditions>()
            {
                stored.inputs_mut().activity_mut().forget_opponent(actor);
            }
            let context = self.activity_mut();
            if let Some(opponent) = target {
                context.set_opponent(actor, opponent);
            } else {
                context.forget_opponent(actor);
            }
        }
    }

    pub(super) fn speed(&self, id: FormId, target: bool) -> Option<f32> {
        if id.0 == PLAYER_REFERENCE {
            let motion = self.player_motion?;
            return if target {
                motion.target
            } else {
                motion.current
            };
        }
        // ActorDrive advances at the requested speed without acceleration.
        // Pending asset profiles don't participate in actor translation.
        let drive = self.speeds.get(&id)?.as_ref()?;
        if target { drive.target } else { drive.current }
    }
}
