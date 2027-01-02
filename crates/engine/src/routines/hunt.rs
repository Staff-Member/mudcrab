//! Somebody goes after somebody else instead of following their day.

use super::{
    Ask, Doing, Routines, Seated, Sliding, Stand, TURN, Tells, Vanishes, Walking, place_of,
    to_game, to_render,
};
use crate::{
    actor_behavior::Lives,
    actor_drive::ActorDrive,
    config::EngineConfig,
    streaming::{ActiveSpace, PendingAssetProfile, RenderOrigin},
    world::components::FormId,
};
use bevy::{ecs::query::QueryData, prelude::*};

/// Whoever is hunted may move this far before a new way is looked for.
const MOVED: f32 = 96.0;
/// Close enough to a place, in units.
const THERE: f32 = 100.0;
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
    /// Goes here instead of to the other one, in the coordinates of the game.
    pub goes: Option<[f32; 3]>,
    /// Where the other one was when the last way was looked for.
    asked: Option<Vec3>,
    waits: f32,
    /// Where they were to go before. An answer about the way there comes too late.
    before: Option<Stand>,
}

/// The door for a fight to the hunt of somebody.
#[derive(QueryData)]
#[query_data(mutable)]
pub struct Chase {
    hunts: &'static mut Hunts,
}

impl ChaseItem<'_, '_> {
    /// Close enough, in units.
    pub fn near(&self) -> f32 {
        self.hunts.near
    }

    pub fn stays(&self) -> bool {
        self.hunts.stays
    }

    /// Stands still for a while, as in a blow, or goes on.
    pub fn stay(&mut self, stays: bool) {
        self.hunts.stays = stays;
    }

    /// Whether they go to a place instead of to the other one.
    pub fn goes_elsewhere(&self) -> bool {
        self.hunts.goes.is_some()
    }

    /// Goes to this place instead of to the other one, in the coordinates of the game.
    pub fn go_to(&mut self, place: Option<[f32; 3]>) {
        if self.hunts.goes != place {
            self.hunts.goes = place;
            self.hunts.stays &= place.is_none();
        }
    }
}

impl Hunts {
    pub fn new(whom: Entity, near: f32) -> Self {
        Self {
            whom,
            near,
            stays: false,
            goes: None,
            asked: None,
            waits: 0.0,
            before: None,
        }
    }

    /// Whether a way to a place belongs to the hunt.
    pub(super) fn wants(&self, to: &Stand) -> bool {
        self.before.as_ref() != Some(to)
    }

    /// Where they go now, and how near is enough.
    fn goal(
        &self,
        places: &Query<&GlobalTransform>,
        inside: bool,
        origin: &RenderOrigin,
    ) -> Option<(Vec3, f32)> {
        if let Some(goes) = self.goes {
            return Some((to_render(goes, inside, origin), THERE));
        }
        let to = places.get(self.whom).ok()?; // silent-ok: they have gone, and there is no way.
        Some((to.translation(), self.near))
    }
}

/// Everybody whose day is interrupted gets up and forgets what they were about.
pub(super) fn begin(
    mut commands: Commands,
    mut hunters: Query<(Entity, &mut ActorDrive, &mut Hunts, Option<&Doing>), Added<Hunts>>,
) {
    for (hunter, mut drive, mut hunts, doing) in &mut hunters {
        drive.speed = 0.0;
        hunts.before = doing.map(|doing| doing.0.stand);
        commands
            .entity(hunter)
            .remove::<(Walking, Doing, Seated, Sliding, Tells, Vanishes)>();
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
    (time, routines): (Res<Time>, Res<Routines>),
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
        let Some((goal, near)) = hunts.goal(&places, inside, &origin) else {
            drive.speed = 0.0;
            if walks {
                commands.entity(entity).remove::<Walking>();
            }
            continue;
        };
        let to = (goal - at.translation()).with_y(0.0);
        if hunts.stays || to.length() <= near {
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
        let moved = hunts.asked.is_none_or(|asked| asked.distance(goal) > MOVED);
        if hunts.waits > 0.0 || (walks && !moved) {
            continue;
        }
        let stand = |at: Vec3| Stand {
            space: here,
            at: to_game(at, inside, &origin),
            heading: None,
            reference: 0,
        };
        let way = Ask::Way {
            actor: entity,
            from: stand(at.translation()),
            to: stand(goal),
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
