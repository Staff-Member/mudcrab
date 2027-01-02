//! The view turns to whoever speaks with the player, also when they speak first from the side.

use super::Conversation;
use crate::{
    actor_head::HEAD_BONE,
    physics::{LookIntent, PlayerBody},
    world::components::StreamingCamera,
};
use bevy::prelude::*;

/// Where the face of a person without a head bone is, in game units above the feet.
const FACE: f32 = 118.0;
/// The view covers this part of what is left in a second, as a power of e.
///
/// STAND-IN(#1321): how fast the original game turns the view has not been measured.
const HASTE: f32 = 6.0;

/// The yaw and the pitch that look along a way.
fn angles(way: Vec3) -> Option<(f32, f32)> {
    let flat = way.x.hypot(way.z);
    (flat > 1.0).then(|| ((-way.x).atan2(-way.z), way.y.atan2(flat)))
}

/// One step of the turn, the short way around.
fn turned(from: (f32, f32), to: (f32, f32), seconds: f32) -> (f32, f32) {
    let share = 1.0 - (-HASTE * seconds).exp();
    let half = std::f32::consts::PI;
    let aside = (to.0 - from.0 + half).rem_euclid(2.0 * half) - half;
    (from.0 + aside * share, from.1 + (to.1 - from.1) * share)
}

pub(super) fn follow(
    time: Res<Time>,
    conversation: Res<Conversation>,
    look: Option<ResMut<LookIntent>>,
    cameras: Query<&GlobalTransform, With<StreamingCamera>>,
    mut bodies: Query<&mut Transform, With<PlayerBody>>,
    places: Query<&GlobalTransform>,
    (children, names): (Query<&Children>, Query<&Name>),
    mut known: Local<Option<(Entity, Entity)>>,
) {
    let Some(speaker) = conversation.talk.as_ref().map(|talk| talk.entity) else {
        *known = None;
        return;
    };
    let (Some(mut look), Ok(camera)) = (look, cameras.single()) else {
        return;
    };
    // The bones can be made anew while somebody speaks.
    if known.is_none_or(|(of, head)| of != speaker || !places.contains(head)) {
        let mut bones = children.iter_descendants(speaker);
        let head = bones.find(|bone| {
            names
                .get(*bone)
                .is_ok_and(|name| name.as_str() == HEAD_BONE)
        });
        *known = head.map(|head| (speaker, head));
    }
    let head = known.and_then(|(_, head)| places.get(head).ok());
    let face = match (head, places.get(speaker)) {
        (Some(head), _) => head.translation(),
        (None, Ok(feet)) => feet.translation() + Vec3::Y * FACE,
        (None, Err(_)) => return,
    };
    let Some(aim) = angles(face - camera.translation()) else {
        return;
    };
    (look.yaw, look.pitch) = turned((look.yaw, look.pitch), aim, time.delta_secs());
    // The keys turn the body, and they are not the player's while somebody speaks.
    for mut body in &mut bodies {
        body.rotation = Quat::from_rotation_y(look.yaw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_angles_look_along_the_way() {
        for way in [
            Vec3::new(3.0, 0.0, -4.0),
            Vec3::new(-50.0, 20.0, 9.0),
            Vec3::new(2.0, -7.0, 30.0),
        ] {
            let (yaw, pitch) = angles(way).unwrap();
            let view = Quat::from_euler(EulerRot::YXZ, yaw, pitch, 0.0) * Vec3::NEG_Z;
            assert!(view.distance(way.normalize()) < 1e-5, "{way}: {view}");
        }
        // Straight above there is no side to turn to.
        assert_eq!(angles(Vec3::Y * 50.0), None);
    }

    #[test]
    fn the_view_turns_the_short_way_and_arrives() {
        let (from, to) = ((3.0, 0.0), (-3.0, 0.2));
        let (yaw, _) = turned(from, to, 0.1);
        assert!(yaw > 3.0, "{yaw}");
        let end = (0..180).fold(from, |at, _| turned(at, to, 1.0 / 60.0));
        let apart = (end.0 - to.0).rem_euclid(std::f32::consts::TAU);
        assert!(apart.min(std::f32::consts::TAU - apart) < 1e-3);
        assert!((end.1 - to.1).abs() < 1e-3);
    }
}
