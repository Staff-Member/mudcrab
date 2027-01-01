//! Local avoidance of a solid, open door leaf. The planner still owns the route.
use super::Walking;
use crate::{physics::GROUP_WORLD, swing_doors::OpenLeaf};
use bevy::prelude::*;
use bevy_rapier3d::prelude::{
    Collider, CollisionGroups, Group, QueryFilter, RapierContext, ShapeCastOptions,
};

/// So often somebody looks for a way around before they walk on as planned.
const TRIES: u8 = 4;

#[derive(Default)]
pub(super) struct Bypass {
    /// Index of the point where the detour rejoins the planned segment.
    pub(super) until: usize,
    retry: f32,
    /// Looks without a way around, and the corner they were for.
    tries: u8,
    gave_up: Option<Vec3>,
}

impl Bypass {
    /// Nobody may stand before a door for ever. After some looks they go on, through the leaf if it
    /// must be.
    fn blocked(&mut self, corner: Vec3) {
        self.tries += 1;
        if self.tries < TRIES {
            self.retry = 0.35;
        } else {
            (self.tries, self.gave_up) = (0, Some(corner));
        }
    }
}

/// Look on both sides, testing the approach, passage and return to the route.
/// Work in offsets from the feet so an origin change cannot move the detour.
fn route(delta: Vec3, hit: f32, clear: impl Fn(Vec3, Vec3) -> bool) -> Option<[Vec3; 3]> {
    let flat = delta.with_y(0.0);
    let length = flat.length();
    if length < hit + 24.0 || delta.y.abs() > 0.15 * length {
        return None;
    }
    let along = delta / length;
    let sideways = Vec3::Y.cross(flat / length);
    let before = (hit - 32.0).max(0.0);
    let after = (hit + 90.0).min(length);
    let join = along * (after + 48.0).min(length);
    for width in [40.0, 68.0, 96.0] {
        for side in [width, -width] {
            let a = along * before + sideways * side;
            let b = along * after + sideways * side;
            if clear(Vec3::ZERO, a) && clear(a, b) && clear(b, join) {
                return Some([a, b, join]);
            }
        }
    }
    None
}

/// Wait while blocked, or for one update after inserting a detour.
pub(super) fn wait(
    context: &RapierContext,
    leaves: &Query<(), With<OpenLeaf>>,
    walking: &mut Walking,
    start: Vec3,
    delta: Vec3,
    seconds: f32,
) -> bool {
    walking.bypass.retry = (walking.bypass.retry - seconds).max(0.0);
    if walking.bypass.retry > 0.0 {
        return true;
    }
    if let Some(corner) = walking.bypass.gave_up {
        if walking.way.get(walking.next) == Some(&corner) {
            return false;
        }
        walking.bypass.gave_up = None;
    }
    let world = QueryFilter::default()
        .groups(CollisionGroups::new(Group::ALL, GROUP_WORLD))
        .exclude_sensors();
    let leaf = |entity| leaves.contains(entity);
    static CAPSULE: std::sync::LazyLock<Collider> =
        std::sync::LazyLock::new(|| Collider::capsule_y(36.0, 20.0));
    let sweep = |from: Vec3, step: Vec3, filter| {
        context.cast_shape(
            start + from + Vec3::Y * 76.0,
            Quat::IDENTITY,
            step.normalize_or_zero(),
            &*CAPSULE.raw,
            ShapeCastOptions {
                max_time_of_impact: step.length(),
                target_distance: 2.0,
                stop_at_penetration: false,
                compute_impact_geometry_on_penetration: false,
            },
            filter,
        )
    };
    let look = delta.clamp_length_max(160.0);
    let Some((_, hit)) = sweep(Vec3::ZERO, look, world.predicate(&leaf)) else {
        return false;
    };
    let clear = |a: Vec3, b: Vec3| {
        if sweep(a, b - a, world).is_some() {
            return false;
        }
        // Do not go round a door over a drop or a staircase.
        [a.midpoint(b), b].into_iter().all(|at| {
            context
                .cast_ray(start + at + Vec3::Y * 18.0, Vec3::NEG_Y, 36.0, false, world)
                .is_some()
        })
    };
    let next = walking.next;
    if next > walking.bypass.until
        && let Some(points) = route(delta, hit.time_of_impact, clear)
    {
        let local = walking.way[next] - delta;
        let points = points.map(|point| local + point);
        walking.way.splice(next..next, points);
        walking.bypass.until = next + 2;
        walking.bypass.tries = 0;
    } else {
        // A second obstacle cannot recursively grow the route.
        let corner = walking.way[next];
        walking.bypass.blocked(corner);
        return walking.bypass.gave_up.is_none();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_other_side_is_used_if_a_wall_or_drop_blocks_the_first() {
        let delta = Vec3::X * 400.0;
        let [a, b, join] = route(delta, 75.0, |_, end| end.z >= 0.0).unwrap();
        assert!(a.z > 0.0 && b.z > 0.0);
        assert!(a.x < 75.0 && b.x > 75.0);
        assert_eq!(join.z, 0.0);
        assert!(join.x <= delta.x);
    }

    #[test]
    fn a_long_leaf_can_need_a_wider_approach() {
        let path = route(Vec3::Z * 240.0, 50.0, |a, b| {
            !(a.z < 70.0 && b.z > 70.0 && a.x.abs() < 80.0)
        })
        .unwrap();
        assert_eq!(path[0].x.abs(), 96.0);
        assert_eq!(path[1].x, path[0].x);
        assert_eq!(path[2].x, 0.0);
    }

    #[test]
    fn nobody_waits_for_ever() {
        let mut bypass = Bypass::default();
        for _ in 1..TRIES {
            bypass.blocked(Vec3::X);
            assert!(bypass.retry > 0.0 && bypass.gave_up.is_none());
            bypass.retry = 0.0;
        }
        bypass.blocked(Vec3::X);
        assert_eq!((bypass.retry, bypass.gave_up), (0.0, Some(Vec3::X)));
    }

    #[test]
    fn no_way_around_a_leaf_is_better_than_crossing_a_wall() {
        assert!(route(Vec3::X * 300.0, 60.0, |_, b| b.z != 0.0).is_none());
        assert!(route(Vec3::X * 70.0, 60.0, |_, _| true).is_none());
        assert!(route(Vec3::new(300.0, 100.0, 0.0), 60.0, |_, _| true).is_none());
    }
}
