//! The places around the player on the compass.
//!
//! STAND-IN(#1321): targets of quests, enemies and the mark of the player are not shown yet, and
//! inside houses there is nothing. How a mark fades is this engine's own.

use super::{COMPASS, Hud, MOVIE, STRIP, heading, path};
use crate::{
    coordinates::skyrim_place, places::Near, streaming::RenderOrigin,
    world::components::StreamingCamera,
};
use bevy::prelude::*;
use ui::Screen;

/// The part of the strip that holds them. It moves with the strip, and ends where the strip does.
const HOLDER: &str = "MarkerHolder";
/// The clip of the movie with a picture for everything that the compass can show.
const MARK: &str = "Compass Marker";
/// Its pictures of places begin here, for those that are known and for the others. The kinds of
/// places count from 1.
const KNOWN: usize = 4;
const UNKNOWN: usize = 71;
/// So many marks are seen at once.
const MOST: usize = 16;
/// More of a turn than the compass shows to each side.
const SIDE: f32 = 0.25;
/// `iMapMarkerFadeStartDistance` and `iMapMarkerVisibleDistance`.
const FADES: f32 = 10_000.0;
const FARTHEST: f32 = 12_500.0;

/// How far to the right of the view something is, as a part of a whole turn. Less than zero is left.
fn aside(heading: f32, way: [f32; 2]) -> f32 {
    let bearing = way[0].atan2(way[1]) / std::f32::consts::TAU;
    (bearing - heading + 0.5).rem_euclid(1.0) - 0.5
}

fn opacity(distance: f32) -> f32 {
    ((FARTHEST - distance) / (FARTHEST - FADES)).clamp(0.0, 1.0)
}

/// The number of a picture, counted from 0. Places of the kind 0 have none.
fn picture(kind: u8, is_known: bool) -> Option<usize> {
    let first = if is_known { KNOWN } else { UNKNOWN };
    Some(first + usize::from(kind.checked_sub(1)?))
}

/// Puts the marks where their places are.
pub(super) fn show(
    mut hud: ResMut<Hud>,
    near: Res<Near>,
    origin: Option<Res<RenderOrigin>>,
    cameras: Query<&GlobalTransform, With<StreamingCamera>>,
    mut screen: ResMut<Screen>,
) {
    let (Some([_, turn, north_sign]), Some(camera)) = (hud.compass, cameras.iter().next()) else {
        return;
    };
    let Some(layer) = screen.bypass_change_detection().layer_mut(MOVIE) else {
        return;
    };
    if !layer.is_visible() {
        return;
    }
    let origin = origin.map_or(IVec2::ZERO, |origin| origin.0);
    let [east, north, _] = skyrim_place(camera.translation(), origin, None).map(|at| at as f32);
    let heading = heading(camera);
    let seen = near.0.iter().filter_map(|mark| {
        let way = [mark.at[0] - east, mark.at[1] - north];
        let aside = aside(heading, way);
        // The strip shows a whole turn and north again. Where it stands now, this is the nearest.
        let x = north_sign + (heading + aside) * turn;
        let opacity = opacity(way[0].hypot(way[1]));
        let picture = picture(mark.kind, mark.is_known)?;
        (aside.abs() < SIDE && opacity > 0.0).then_some((picture, x, opacity))
    });
    let seen: Vec<_> = seen.take(MOST).collect();
    let holder = path(&format!("{COMPASS}.{STRIP}.{HOLDER}"));
    let marks = &mut hud.bypass_change_detection().marks;
    for (number, (picture, x, opacity)) in seen.iter().enumerate() {
        let name = format!("Mark{number}");
        let mark = format!("{holder}.{name}");
        if number == marks.len() {
            if !layer.attach(&holder, MARK, &name) {
                debug!("the movie of the HUD has no marks");
                return;
            }
            marks.push(usize::MAX);
        }
        if marks[number] != *picture {
            layer.change().go_to_frame(&mark, *picture, false);
            marks[number] = *picture;
        }
        layer.set_visible(&mark, true);
        // Smaller steps would not be seen, and each draws the interface anew.
        layer.set_x(&mark, (x * 4.0).round() / 4.0);
        layer.set_opacity(&mark, (opacity * 20.0).round() / 20.0);
    }
    for number in seen.len()..marks.len() {
        layer.set_visible(&format!("{holder}.Mark{number}"), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_to_the_right_of_the_view_is_right_on_the_compass() {
        // North, and something in the east.
        assert!((aside(0.0, [5.0, 0.0]) - 0.25).abs() < 1e-6);
        assert!((aside(0.0, [-5.0, 0.0]) + 0.25).abs() < 1e-6);
        // Nearly north from both sides, over the seam of the turn.
        assert!((aside(0.99, [0.0, 5.0]) - 0.01).abs() < 1e-5);
        assert!((aside(0.01, [0.0, 5.0]) + 0.01).abs() < 1e-5);
    }

    #[test]
    fn each_kind_of_place_has_two_pictures() {
        // A city is the first kind, and a place without a kind is not shown.
        assert_eq!(picture(1, true), Some(4));
        assert_eq!(picture(1, false), Some(71));
        assert_eq!(picture(0, true), None);
    }

    #[test]
    fn a_far_place_fades() {
        assert_eq!(opacity(9_000.0), 1.0);
        assert_eq!(opacity(11_250.0), 0.5);
        assert_eq!(opacity(20_000.0), 0.0);
    }
}
