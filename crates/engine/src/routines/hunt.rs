//! Somebody goes after somebody else instead of following their day.

use super::{
    Ask, Doing, Routines, Seated, Sliding, Stand, TURN, Tells, Walking, place_of, to_game,
};
use crate::{
    actor_behavior::Lives,
    actor_drive::ActorDrive,
    config::EngineConfig,
    streaming::{ActiveSpace, PendingAssetProfile, RenderOrigin},
    world::components::FormId,
};
use bevy::prelude::*;

/// Whoever is hunted may move this far before a new way is looked for.
const MOVED: f32 = 96.0;
/// Seconds between two looks for a way.
const ASK_AGAIN: f32 = 0.7;

/// While somebody has this, they follow another one and do nothing else.
#[derive(Component, Debug)]
pub struct Hunts {
    pub whom: Entity,
    /// Close enough, in units.
    pub near: f32,
    /// Stands still for a while, as in a blow.
    pub stays: bool,
    /// Where the other one was when the last way was looked for.
    asked: Option<Vec3>,
    waits: f32,
}

impl Hunts {
    pub fn new(whom: Entity, near: f32) -> Self {
        Self {
            whom,
            near,
            stays: false,
            asked: None,
            waits: 0.0,
        }
    }

    /// The flat way from a place to whoever is hunted.
    fn to(&self, from: &GlobalTransform, places: &Query<&GlobalTransform>) -> Option<Vec3> {
        let to = places.get(self.whom).ok()?; // silent-ok: they have gone, and there is no way.
        Some((to.translation() - from.translation()).with_y(0.0))
    }
}

/// Everybody whose day is interrupted gets up and forgets what they were about.
pub(super) fn begin(
    mut commands: Commands,
    mut hunters: Query<(Entity, &mut ActorDrive), Added<Hunts>>,
) {
    for (hunter, mut drive) in &mut hunters {
        drive.speed = 0.0;
        commands
            .entity(hunter)
            .remove::<(Walking, Doing, Seated, Sliding, Tells)>();
    }
}

type Hunters<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static FormId,
        &'static mut Hunts,
        &'static mut Transform,
        &'static GlobalTransform,
        &'static mut ActorDrive,
        Has<Walking>,
    ),
    (With<Lives>, Without<PendingAssetProfile>),
>;

/// Looks for the way, and faces the other one once they are near.
pub(super) fn hunt(
    mut commands: Commands,
    time: Res<Time>,
    routines: Res<Routines>,
    origin: Res<RenderOrigin>,
    space: Res<ActiveSpace>,
    config: Res<EngineConfig>,
    mut hunters: Hunters,
    places: Query<&GlobalTransform>,
) {
    let here = place_of(&space, &config);
    let inside = routines.inside;
    for (entity, id, mut hunts, mut place, at, mut drive, walks) in &mut hunters {
        hunts.waits -= time.delta_secs();
        let Some(to) = hunts.to(at, &places) else {
            drive.speed = 0.0;
            continue;
        };
        if hunts.stays || to.length() <= hunts.near {
            drive.speed = 0.0;
            hunts.asked = None;
            if walks {
                commands.entity(entity).remove::<Walking>();
            }
            if let Ok(to) = Dir3::new(to) {
                let wanted = Transform::IDENTITY.looking_to(to, Vec3::Y).rotation;
                let turn = TURN * time.delta_secs();
                place.rotation = place.rotation.rotate_towards(wanted, turn);
            }
            continue;
        }
        let goal = at.translation() + to;
        let moved = hunts.asked.is_none_or(|asked| asked.distance(goal) > MOVED);
        if hunts.waits > 0.0 || (walks && !moved) {
            continue;
        }
        let height = places
            .get(hunts.whom)
            .map_or(goal.y, |place| place.translation().y);
        let stand = |at: Vec3| Stand {
            space: here,
            at: to_game(at, inside, &origin),
            heading: None,
            reference: 0,
        };
        let way = Ask::Way {
            actor: entity,
            from: stand(at.translation()),
            to: stand(goal.with_y(height)),
        };
        if routines.asks.send(way).is_err() {
            debug!(
                "{:08X} finds no way, because nobody looks for ways any more",
                id.0
            );
        }
        hunts.asked = Some(goal);
        hunts.waits = ASK_AGAIN;
    }
}
