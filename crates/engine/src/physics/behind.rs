//! Third person: F puts the camera behind the player, and the wheel moves it.
//!
//! The camera stays at the eyes while the systems of the game run. Just before the picture it goes
//! straight back, and at the start of the next frame it returns. So the line through the crosshair
//! is the same one, and whoever reads the `Transform` of the camera sees from the eyes. Its
//! `GlobalTransform` is where the picture was taken. [`Eyes`] gives the eyes for it.
//!
//! STAND-IN(#1321): the original looks over the shoulder, swings around a player who stands still
//! and moves softly. Here the camera is right behind, and stops at once before a wall.

use super::{
    CursorCapture, GROUP_WORLD, MoveMode, MovementTuning, PlayerBody, WalkViewPose,
    body_height_above_feet,
};
use crate::{things::Bag, world::components::StreamingCamera};
use bevy::{
    ecs::system::SystemParam, input::mouse::MouseWheel, prelude::*, transform::TransformSystems,
};
use bevy_rapier3d::prelude::{CollisionGroups, Group, QueryFilter, ReadRapierContext};

/// How near and how far the camera can be, and how far one step of the wheel moves it.
///
/// STAND-IN(#1321): the distances of the original are not measured yet.
const NEAREST: f32 = 110.0;
const FARTHEST: f32 = 600.0;
const STEP: f32 = 40.0;
const AT_FIRST: f32 = 220.0;
/// So far before a wall the camera stays.
const BEFORE_WALL: f32 = 14.0;

/// Where the camera is behind the player.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct Behind {
    is_on: bool,
    wanted: f32,
    /// What was added to the place of the camera for the last picture.
    offset: Vec3,
    /// Where the feet are in this picture, while the camera is back.
    feet: Option<Vec3>,
}

/// The camera leaves the eyes for the picture.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CameraGoesBack;

impl Default for Behind {
    fn default() -> Self {
        Self {
            is_on: false,
            wanted: AT_FIRST,
            offset: Vec3::ZERO,
            feet: None,
        }
    }
}

impl Behind {
    /// Whether the player sees their own body.
    pub fn is_on(&self) -> bool {
        self.is_on
    }

    pub fn feet(&self) -> Option<Vec3> {
        self.feet
    }

    /// Whether the camera is far enough away to see the body from outside.
    pub fn sees_body(&self) -> bool {
        const INSIDE: f32 = 45.0;
        self.offset.length() > INSIDE
    }

    /// One step of the wheel. Nearer than the nearest are the eyes, as in the original.
    fn turn(&mut self, steps: f32) {
        if !self.is_on {
            if steps < 0.0 {
                (self.is_on, self.wanted) = (true, NEAREST);
            }
            return;
        }
        let wanted = self.wanted - steps * STEP;
        self.is_on = wanted >= NEAREST;
        self.wanted = wanted.clamp(NEAREST, FARTHEST);
    }
}

/// What the player looks along, wherever the camera is.
#[derive(SystemParam)]
pub struct Eyes<'w, 's> {
    cameras: Query<'w, 's, &'static GlobalTransform, With<StreamingCamera>>,
    behind: Option<Res<'w, Behind>>,
}

impl Eyes<'_, '_> {
    /// The eyes in the last picture. `None` without a camera.
    pub fn view(&self) -> Option<Transform> {
        // silent-ok: without a camera nobody looks.
        let mut view = self.cameras.single().ok()?.compute_transform();
        if let Some(behind) = &self.behind {
            view.translation -= behind.offset;
        }
        Some(view)
    }
}

pub(super) fn build(app: &mut App) {
    app.init_resource::<Behind>()
        .add_message::<MouseWheel>()
        .add_systems(First, go_back)
        .add_systems(PreUpdate, choose.after(bevy::input::InputSystems))
        .add_systems(
            PostUpdate,
            pull_back
                .in_set(CameraGoesBack)
                .before(TransformSystems::Propagate),
        );
}

fn choose(
    keys: Res<ButtonInput<KeyCode>>,
    mut wheel: MessageReader<MouseWheel>,
    (capture, bag): (Res<CursorCapture>, Option<Res<Bag>>),
    mut behind: ResMut<Behind>,
) {
    // A wheel that turns to the side has no height.
    let steps = wheel.read().map(|turn| turn.y).filter(|by| *by != 0.0);
    let steps: f32 = steps.map(f32::signum).sum();
    let is_free = *capture == CursorCapture::Captured && !bag.is_some_and(|bag| bag.has_keys());
    if !is_free {
        return;
    }
    if keys.just_pressed(KeyCode::KeyF) {
        behind.is_on = !behind.is_on;
    } else if steps != 0.0 {
        behind.turn(steps);
    }
}

/// The camera returns to the eyes before anything asks for it.
fn go_back(behind: Res<Behind>, mut cameras: Query<&mut Transform, With<StreamingCamera>>) {
    // The offset stays known, since the last `GlobalTransform` still has it.
    if behind.offset != Vec3::ZERO
        && let Ok(mut view) = cameras.single_mut()
    {
        view.translation -= behind.offset;
    }
}

fn pull_back(
    mut behind: ResMut<Behind>,
    mode: Res<MoveMode>,
    (pose, tuning, fixed): (Res<WalkViewPose>, Res<MovementTuning>, Res<Time<Fixed>>),
    physics: ReadRapierContext,
    players: Query<Entity, With<PlayerBody>>,
    mut cameras: Query<&mut Transform, With<StreamingCamera>>,
) {
    let behind = behind.bypass_change_detection();
    (behind.offset, behind.feet) = (Vec3::ZERO, None);
    if !behind.is_on || *mode != MoveMode::Walk || players.is_empty() {
        return;
    }
    let Ok(mut view) = cameras.single_mut() else {
        return;
    };
    let back = view.back().as_vec3();
    let world = QueryFilter::default()
        .groups(CollisionGroups::new(Group::ALL, GROUP_WORLD))
        .exclude_sensors();
    // silent-ok: without solid things nothing is in the way.
    let wall = physics.single().ok().and_then(|physics| {
        let reach = behind.wanted + BEFORE_WALL;
        physics.cast_ray(view.translation, back, reach, true, world)
    });
    let free = wall.map_or(behind.wanted, |(_, at)| (at - BEFORE_WALL).max(0.0));
    behind.offset = back * free.min(behind.wanted);
    view.translation += behind.offset;
    let middle = pose.shown(fixed.overstep_fraction());
    behind.feet = Some(middle - Vec3::Y * body_height_above_feet(&tuning));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wheel_leads_from_the_eyes_to_the_back_and_home_again() {
        let mut behind = Behind::default();
        behind.turn(1.0);
        assert!(!behind.is_on(), "nearer than the eyes is nothing");
        behind.turn(-1.0);
        assert_eq!((behind.is_on(), behind.wanted), (true, NEAREST));
        behind.turn(-100.0);
        assert_eq!(behind.wanted, FARTHEST);
        behind.turn(1.0);
        assert!(behind.is_on() && behind.wanted < FARTHEST);
        behind.turn(100.0);
        assert!(!behind.is_on());
    }

    #[test]
    fn the_camera_is_at_the_eyes_while_the_game_runs() {
        #[derive(Resource, Default)]
        struct Seen(Vec3);
        fn see(mut seen: ResMut<Seen>, view: Single<&Transform, With<StreamingCamera>>) {
            seen.0 = view.translation;
        }
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<Seen>()
            .init_resource::<WalkViewPose>()
            .init_resource::<MovementTuning>()
            .insert_resource(CursorCapture::Captured)
            .insert_resource(MoveMode::Walk)
            .add_systems(Update, see);
        build(&mut app);
        let eyes = Vec3::new(1.0, 120.0, 3.0);
        let view = (StreamingCamera, Transform::from_translation(eyes));
        let camera = app.world_mut().spawn(view).id();
        app.world_mut().spawn(PlayerBody);
        app.world_mut().resource_mut::<Behind>().is_on = true;
        for _ in 0..3 {
            app.update();
            assert!(app.world().resource::<Seen>().0.distance(eyes) < 1e-3);
            let at = app.world().get::<Transform>(camera).unwrap().translation;
            assert!(at.distance(eyes + Vec3::Z * AT_FIRST) < 1e-3, "{at}");
            let behind = app.world().resource::<Behind>();
            assert!((at - behind.offset).distance(eyes) < 1e-3);
            let height = body_height_above_feet(app.world().resource::<MovementTuning>());
            assert_eq!(behind.feet(), Some(Vec3::NEG_Y * height), "under the body");
        }
    }
}
