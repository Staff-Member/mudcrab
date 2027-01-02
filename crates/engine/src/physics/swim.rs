//! Swimming: in deep water the player goes where they look, and floats instead of falling.
//!
//! STAND-IN(#1321): only the water of the open world is known, not that of pools inside. Weapons
//! stay in the hand, nothing splashes, there are no animations of it, and only the player swims.

use super::{
    CursorCapture, LookIntent, MoveMode, MovementTuning, PlayerBody, WalkIntent, WalkState,
};
use crate::world::{
    components::{CELL_SIZE, WaterSurface},
    water::FlatWaterBody,
};
use bevy::prelude::*;

/// The parts of the player's height under water from which on they swim, are under water, and at
/// which they float: the eyes are just above the surface then.
const SWIMS: f32 = 0.7;
const UNDER: f32 = 0.95;
const FLOATS: f32 = 0.86;
/// Who swims at the surface and looks down less than this does not dive.
const DIVES: f32 = -0.35;

/// How the player is in the water.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq)]
pub struct Swimming {
    /// The height of the water where the player is.
    surface: Option<f32>,
    /// The part of the player that is under water.
    share: f32,
    /// Whether the key for jumping leads up.
    rises: bool,
}

impl Swimming {
    pub fn is_on(&self) -> bool {
        self.share >= SWIMS
    }

    /// Whether the player cannot breathe.
    pub fn is_under(&self) -> bool {
        self.share >= UNDER
    }
}

pub(super) fn rise(
    keys: Res<ButtonInput<KeyCode>>,
    capture: Res<CursorCapture>,
    mut swimming: ResMut<Swimming>,
) {
    let rises = *capture == CursorCapture::Captured && keys.pressed(KeyCode::Space);
    if swimming.rises != rises {
        swimming.rises = rises;
    }
}

/// Finds the water that the player is in.
pub(super) fn find_water(
    mode: Res<MoveMode>,
    tuning: Res<MovementTuning>,
    player: Query<&Transform, With<PlayerBody>>,
    waters: Query<(&GlobalTransform, &FlatWaterBody), With<WaterSurface>>,
    mut swimming: ResMut<Swimming>,
) {
    // silent-ok: nobody swims without a body.
    let body = player.single().ok().filter(|_| *mode == MoveMode::Walk);
    let surface = body.and_then(|body| {
        let at = body.translation;
        let over = waters.iter().filter_map(|(plane, _)| {
            let way = (plane.translation() - at).abs();
            let here = way.x.max(way.z) <= CELL_SIZE * 0.5;
            here.then_some(plane.translation().y)
        });
        over.max_by(f32::total_cmp)
    });
    let rises = swimming.rises;
    let now = match surface.zip(body) {
        Some((height, body)) => {
            let feet = body.translation.y - super::body_height_above_feet(&tuning);
            let share = (height - feet) / tuning.capsule_standing_height;
            Swimming {
                surface,
                share: share.clamp(0.0, 1.0),
                rises,
            }
        }
        None => Swimming { rises, ..default() },
    };
    swimming.set_if_neq(now);
}

/// Where the keys lead in the water: ahead is where the player looks.
fn way(wish: Vec3, look: LookIntent, rises: bool, at_surface: bool) -> Vec3 {
    let ahead = Vec3::new(-look.yaw.sin(), 0.0, -look.yaw.cos());
    let forward = wish.dot(ahead);
    let pitch = match at_surface && look.pitch > DIVES && forward > 0.0 {
        true => 0.0,
        false => look.pitch,
    };
    let sideways = wish - ahead * forward;
    let way = sideways + (ahead * pitch.cos() + Vec3::Y * pitch.sin()) * forward;
    (way + Vec3::Y * f32::from(u8::from(rises))).normalize_or_zero()
}

/// How far the player gets in one step.
pub(super) fn swim(
    swimming: &Swimming,
    state: &mut WalkState,
    (intent, look): (&WalkIntent, LookIntent),
    tuning: &MovementTuning,
    body: f32,
    dt: f32,
) -> Vec3 {
    let feet = body - super::body_height_above_feet(tuning);
    let floats = swimming.surface.map_or(feet, |surface| {
        surface - tuning.capsule_standing_height * FLOATS
    });
    let at_surface = feet >= floats - 1.0;
    let way = way(intent.wish_dir, look, swimming.rises, at_surface);
    let speed = intent
        .target_speed
        .max(if swimming.rises { RISES } else { 0.0 });
    let most = tuning.horizontal_acceleration * dt;
    let before = state.horizontal_velocity + Vec3::Y * state.sinks;
    let velocity = before + (way * speed - before).clamp_length_max(most);
    // Nobody swims out of the water, and who falls into it comes up again.
    let up = (velocity.y * dt).min((floats - feet).max(-RISES * dt));
    let along = velocity.with_y(0.0);
    *state = WalkState::default();
    state.horizontal_velocity = along;
    state.sinks = up / dt;
    along * dt + Vec3::Y * up
}

/// Units per second straight up.
const RISES: f32 = 150.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_looks_down_dives_and_who_looks_ahead_stays_up() {
        let look = |pitch| LookIntent { yaw: 0.0, pitch };
        let dives = way(Vec3::NEG_Z, look(-1.0), false, true);
        assert!(dives.y < -0.8 && dives.z < -0.5);
        assert_eq!(way(Vec3::NEG_Z, look(-0.2), false, true), Vec3::NEG_Z);
        assert!(way(Vec3::NEG_Z, look(-0.2), false, false).y < -0.1);
        assert_eq!(way(Vec3::X, look(-1.0), false, false), Vec3::X);
        assert_eq!(way(Vec3::ZERO, look(-1.0), true, false), Vec3::Y);
    }

    #[test]
    fn nobody_swims_out_of_the_water() {
        let tuning = MovementTuning::default();
        let high = tuning.capsule_standing_height;
        let swimming = Swimming {
            surface: Some(1_000.0),
            share: 1.0,
            rises: true,
        };
        let intent = WalkIntent::default();
        let mut state = WalkState::default();
        let mut body = 600.0 + super::super::body_height_above_feet(&tuning);
        let look = LookIntent {
            yaw: 0.0,
            pitch: 0.0,
        };
        for _ in 0..600 {
            body += swim(
                &swimming,
                &mut state,
                (&intent, look),
                &tuning,
                body,
                1.0 / 60.0,
            )
            .y;
        }
        let feet = body - super::super::body_height_above_feet(&tuning);
        assert!((feet - (1_000.0 - high * FLOATS)).abs() < 0.5, "{feet}");
    }
}
