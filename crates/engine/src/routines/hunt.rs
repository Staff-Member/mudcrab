//! Somebody goes after somebody else instead of following their day.

use super::{
    Ask, Doing, Routines, SearchFailure, Seated, Sliding, Stand, TURN, Tells, Vanishes, Walking,
    place_of, to_game, to_render,
};
use crate::{
    actor_behavior::Lives,
    actor_drive::ActorDrive,
    config::EngineConfig,
    streaming::{ActiveSpace, PendingAssetProfile, RenderOrigin},
    swing_doors::SwingDoor,
    world::components::FormId,
};
use bevy::{ecs::query::QueryData, prelude::*};

/// Whoever is hunted may move this far before a new way is looked for.
const MOVED: f32 = 96.0;
/// Close enough to a place, in units.
const THERE: f32 = 100.0;
/// Seconds between two looks for a way.
const ASK_AGAIN: f32 = 0.7;

/// Real seconds to defer an expensive identical failure.
const RETRY_FAILURE: f32 = 4.0;

#[derive(Debug)]
enum Status {
    Pending(u64),
    Failed(f32),
}

/// At most one outstanding request or remembered failure per hunter.
/// Game coordinates keep the key stable across a render origin shift.
#[derive(Debug)]
struct Search {
    whom: Entity,
    from: Stand,
    to: Stand,
    status: Status,
    doors_changed: bool,
}

impl Search {
    fn blocks(
        &mut self,
        whom: Entity,
        from: Stand,
        to: Stand,
        seconds: f32,
        changed: bool,
    ) -> bool {
        let near = |a: Stand, b: Stand| {
            a.space == b.space && Vec3::from(a.at).distance(Vec3::from(b.at)) <= MOVED
        };
        if self.whom != whom || !near(self.from, from) || !near(self.to, to) {
            return false;
        }
        self.doors_changed |= changed;
        match &mut self.status {
            Status::Pending(_) => true,
            Status::Failed(left) => {
                *left -= seconds;
                !self.doors_changed && *left > 0.0
            }
        }
    }
}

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
    search: Option<Search>,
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

/// Sends somebody after another one, until they are as near as this.
pub fn go_after(hunter: &mut EntityCommands, whom: Entity, near: f32) {
    hunter.insert(Hunts::new(whom, near));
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
            search: None,
        }
    }

    pub(super) fn answered(&mut self, ticket: u64, failure: Option<SearchFailure>) -> bool {
        let Some(search) = self.search.as_mut() else {
            return false;
        };
        if !matches!(search.status, Status::Pending(id) if id == ticket) {
            return false;
        }
        if failure.is_some_and(SearchFailure::expensive) && !search.doors_changed {
            search.status = Status::Failed(RETRY_FAILURE);
        } else {
            self.search = None;
        }
        true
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
    mut hunters: Query<(Entity, &mut ActorDrive), Added<Hunts>>,
) {
    for (hunter, mut drive) in &mut hunters {
        drive.speed = 0.0;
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
    (origin, space, config): (Res<RenderOrigin>, Res<ActiveSpace>, Res<EngineConfig>),
    mut hunters: Hunters,
    mut serial: Local<u64>,
    (doors, mut removed): (Query<(), Changed<SwingDoor>>, RemovedComponents<SwingDoor>),
    places: Query<&GlobalTransform>,
) {
    let removed_door = removed.read().count() != 0;
    let mut doors_changed = None;
    let here = place_of(&space, &config);
    let inside = routines.inside;
    for (entity, id, mut hunts, mut place, at, mut drive, walks) in &mut hunters {
        hunts.waits -= time.delta_secs();
        let Some((goal, near)) = hunts.goal(&places, inside, &origin) else {
            drive.speed = 0.0;
            hunts.search = None;
            hunts.asked = None;
            if walks {
                commands.entity(entity).remove::<Walking>();
            }
            continue;
        };
        let to = (goal - at.translation()).with_y(0.0);
        if hunts.stays || to.length() <= near {
            drive.speed = 0.0;
            hunts.asked = None;
            hunts.search = None;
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
        if hunts.search.is_none() && (hunts.waits > 0.0 || (walks && !moved)) {
            continue;
        }
        let stand = |at: Vec3| Stand {
            space: here,
            at: to_game(at, inside, &origin),
            heading: None,
            reference: 0,
        };
        let (from, to) = (stand(at.translation()), stand(goal));
        let whom = hunts.whom;
        if let Some(search) = &mut hunts.search {
            let changed = *doors_changed.get_or_insert_with(|| removed_door || !doors.is_empty());
            if search.blocks(whom, from, to, time.delta_secs(), changed) {
                continue;
            }
            hunts.search = None;
            if hunts.waits > 0.0 {
                continue;
            }
        }
        *serial = serial.wrapping_add(1);
        let way = Ask::Way {
            actor: entity,
            ticket: Some(*serial),
            from,
            to,
        };
        if routines.asks.send(way).is_err() {
            debug!(
                "{:08X} finds no way, because nobody looks for ways any more",
                id.0
            );
        } else {
            hunts.search = Some(Search {
                whom,
                from,
                to,
                status: Status::Pending(*serial),
                doors_changed: false,
            });
        }
        hunts.asked = Some(goal);
        hunts.waits = ASK_AGAIN;
    }
}

#[cfg(test)]
mod tests {
    use super::super::Space;
    use super::*;

    #[test]
    fn late_replies_cannot_replace_a_newer_request_or_cache_a_stale_failure() {
        let whom = Entity::PLACEHOLDER;
        let stand = Stand {
            at: [0.0; 3],
            space: Space::Interior(1),
            reference: 0,
            heading: None,
        };
        let mut hunt = Hunts::new(whom, 100.0);
        let pending = || Search {
            whom,
            from: stand,
            to: stand,
            status: Status::Pending(7),
            doors_changed: false,
        };
        hunt.search = Some(pending());
        assert!(!hunt.answered(6, Some(SearchFailure::Limit)));
        assert!(
            hunt.search
                .as_mut()
                .unwrap()
                .blocks(whom, stand, stand, 5.0, true)
        );
        assert!(hunt.answered(7, Some(SearchFailure::Limit)));
        assert!(hunt.search.is_none());
        hunt.search = Some(pending());
        assert!(hunt.answered(7, Some(SearchFailure::Missing)));
        assert!(hunt.search.is_none());
        hunt.search = Some(pending());
        assert!(hunt.answered(7, Some(SearchFailure::Unreachable(2000))));
        assert!(!hunt.answered(7, None));
        assert!(
            hunt.search
                .as_mut()
                .unwrap()
                .blocks(whom, stand, stand, 0.1, false)
        );
    }

    #[test]
    fn failures_expire_and_changes_to_either_endpoint_or_doors_allow_a_retry() {
        let whom = Entity::PLACEHOLDER;
        let from = Stand {
            at: [0.0; 3],
            space: Space::Interior(1),
            reference: 0,
            heading: None,
        };
        let to = Stand {
            at: [500.0, 0.0, 0.0],
            ..from
        };
        let failed = || Search {
            whom,
            from,
            to,
            status: Status::Failed(RETRY_FAILURE),
            doors_changed: false,
        };
        let mut search = failed();
        assert!(search.blocks(whom, from, to, 1.0, false));
        assert!(!search.blocks(whom, from, to, RETRY_FAILURE - 1.0, false));
        assert!(!failed().blocks(whom, from, to, 0.0, true));
        assert!(!failed().blocks(whom, to, to, 0.0, false));
        assert!(!failed().blocks(whom, from, from, 0.0, false));
        let other = Stand {
            space: Space::Interior(2),
            ..from
        };
        assert!(!failed().blocks(whom, other, to, 0.0, false));
    }
}
