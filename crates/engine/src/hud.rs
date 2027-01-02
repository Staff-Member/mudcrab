//! The display over the picture while the player walks: the crosshair, the prompt of what is looked
//! at, and the compass. All of it is drawn from the game's own movie, `hudmenu.swf`, by the names
//! that its parts have there.
//!
//! STAND-IN(#569): only these parts and the messages are filled. The distance between the key and the words is this
//! engine's own, and the compass takes the north of the world inside houses too.

mod marks;
mod meters;
mod notices;

use crate::{
    conversation::Conversation,
    door_crossing::{DoorCrossing, DoorCrossingSet, DoorTarget},
    doors::LoadDoor,
    fight::{Foe, sneak::Sneaking},
    interface::HUD as MOVIE,
    objectives::ObjectiveNotice,
    physics::CursorCapture,
    places::Near,
    settings::RenderingSettings,
    things::{ThingTarget, Things},
    world::components::StreamingCamera,
};
use bevy::prelude::*;
use ui::{Layer, Library, Screen, ShowInterface};

/// Below every menu.
const DEPTH: i32 = 2;

/// The name of everything in the movie.
const ROOT: &str = "HUDMovieBaseInstance";
const NAME: &str = "RolloverNameInstance";
const KEY: &str = "ActivateButton_tf";
const CROSSHAIR: &str = "Crosshair";
const COMPASS: &str = "CompassShoutMeterHolder.Compass";
const STRIP: &str = "DirectionRect";
const SUBTITLE: &str = "SubtitleTextHolder";
/// What has nothing to show yet. Most of it is only seen for a moment in the game too.
const HIDDEN: [&str; 16] = [
    "TutorialLockInstance",
    "LocationLockBase",
    "CompassShoutMeterHolder.ShoutMeterInstance",
    "CompassShoutMeterHolder.ShoutWarningInstance",
    "CompassShoutMeterHolder.Compass.CompassTemperatureHolderInstance",
    SUBTITLE,
    "RolloverInfoInstance",
    "GrayBarInstance",
    "WeightTranslated",
    "ValueTranslated",
    "FloatingQuestMarkerInstance",
    "FavorBackButtonBase",
    "BottomLeftLockInstance",
    "BottomRightLockInstance",
    "ArrowInfoInstance",
    "QuestUpdateBaseInstance.LevelMeterBaseInstance",
];

/// The key that uses what is looked at, as a picture of the movie, and its size on the stage.
const KEY_PICTURE: &str =
    "<p align='right'><img src='E.png' width='32' height='32' vspace='-8'></p>";
const KEY_GAP: f32 = 6.0;

pub struct HudPlugin;

impl Plugin for HudPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Hud>()
            .init_resource::<notices::Notices>()
            .add_message::<ObjectiveNotice>()
            .add_systems(
                PostUpdate,
                // After this frame's door target.
                (
                    open,
                    fill,
                    turn,
                    marks::show.run_if(resource_exists::<Near>),
                    show_subtitle,
                    meters::show,
                    meters::show_foe.run_if(resource_exists::<Foe>),
                    meters::show_eye
                        .run_if(resource_exists::<Sneaking>.and_then(resource_exists::<Things>)),
                    notices::take,
                    notices::show,
                )
                    .chain()
                    .after(DoorCrossingSet)
                    .before(ShowInterface)
                    .run_if(resource_exists::<Screen>),
            );
    }
}

/// What the movie says about itself.
#[derive(Resource, Default)]
struct Hud {
    /// Where the strip of the compass lies when the player looks north, and how far it moves in a
    /// whole turn.
    compass: Option<[f32; 2]>,
    /// What is seen of the compass.
    window: Option<marks::Window>,
    /// The picture of each mark that was put on it.
    marks: Vec<usize>,
}

fn path(part: &str) -> String {
    format!("{ROOT}.{part}")
}

fn open(mut hud: ResMut<Hud>, mut screen: ResMut<Screen>) {
    if screen.layer(MOVIE).is_some() || screen.library().movie(MOVIE).is_none() {
        return;
    }
    let Some(layer) = screen.open(MOVIE, DEPTH) else {
        return;
    };
    for part in HIDDEN {
        if !layer.set_visible(&path(part), false) {
            debug!("the movie of the HUD has no {part}");
        }
    }
    meters::prepare(layer);
    layer.show(false);
    let player = layer.change();
    // The other state makes the crosshair red. Only a script stops between them.
    player.go_to(ROOT, "Normal", false);
    player.go_to(&path(CROSSHAIR), "NoTarget", false);
    player.cut(&path(COMPASS), STRIP, "CompassMask_mc");
    hud.compass = compass(layer);
    hud.window = marks::window(layer);
    hud.marks.clear();
    if hud.compass.is_none() {
        warn!("the compass does not turn: its strip is not as expected");
    }
}

/// The strip shows the four directions and then north again, as the five high signs on it.
fn compass(layer: &Layer) -> Option<[f32; 2]> {
    let strip = layer.player().find(&path(&format!("{COMPASS}.{STRIP}")))?;
    let shape = strip.children().find_map(|(_, child)| child.shape())?;
    let signs = shape.extents();
    let high = |[low, high]: [[f32; 2]; 2]| high[1] - low[1];
    let most = signs.iter().copied().map(high).fold(0.0, f32::max);
    let middles = signs.iter().filter(|sign| high(**sign) > most * 0.5);
    let mut middles: Vec<f32> = middles
        .map(|[low, high]| (low[0] + high[0]) * 0.5)
        .collect();
    middles.sort_by(f32::total_cmp);
    match middles[..] {
        [north, _, _, _, again] => Some([strip.matrix.0[4], again - north]),
        _ => None,
    }
}

/// The two lines the prompt shows for a door. An automatic door needs no key, so it gets none.
fn prompt_lines(door: &LoadDoor) -> [&str; 2] {
    if door.is_automatic() {
        return [""; 2];
    }
    // silent-ok: without a destination name the prompt only says what the key does.
    ["Open", door.destination_name().unwrap_or("")]
}

/// Show the HUD while the player has control, and fill the prompt from what is looked at.
fn fill(
    capture: Res<CursorCapture>,
    crossing: Res<DoorCrossing>,
    target: Res<DoorTarget>,
    thing: Option<Res<ThingTarget>>,
    settings: Option<Res<RenderingSettings>>,
    doors: Query<&LoadDoor>,
    mut screen: ResMut<Screen>,
) {
    let library = screen.library().clone();
    let Some(layer) = screen.bypass_change_detection().layer_mut(MOVIE) else {
        return;
    };
    let enabled = settings.is_none_or(|settings| settings.hud_enabled());
    layer.show(enabled && *capture == CursorCapture::Captured && !crossing.is_active());
    let lines = match target.door().map(|entity| doors.get(entity)) {
        Some(Ok(door)) => prompt_lines(door),
        // silent-ok: without anything to use the prompt is empty.
        _ => thing
            .as_deref()
            .and_then(ThingTarget::prompt)
            .unwrap_or([""; 2]), // silent-ok: nothing is looked at.
    };
    say(layer, &library, lines);
}

/// Shows what somebody says while the player has the control.
fn show_subtitle(conversation: Option<Res<Conversation>>, mut screen: ResMut<Screen>) {
    let words = conversation.as_deref().map(Conversation::subtitle);
    let words = words.unwrap_or_default(); // silent-ok: nobody can speak.
    if let Some(layer) = screen.bypass_change_detection().layer_mut(MOVIE) {
        layer.say(&path(&format!("{SUBTITLE}.textField")), &words);
        layer.set_visible(&path(SUBTITLE), !words.is_empty());
    }
}

fn say(layer: &mut Layer, library: &Library, [action, name]: [&str; 2]) {
    let words = match (action, name) {
        (action, "") => action.to_owned(),
        (action, name) => format!("{action}\n{name}"),
    };
    if !layer.say(&path(NAME), &words) {
        return;
    }
    let key = path(KEY);
    let begin = layer.player().find(&path(NAME));
    let begin = begin.and_then(|words| words.text_begin(library));
    layer.set_visible(&key, begin.is_some() && !action.is_empty());
    if let Some(begin) = begin {
        layer.say_marked(&key, KEY_PICTURE);
        // The picture ends at the right border of its field.
        let end = layer
            .player()
            .find(&key)
            .and_then(|field| field.right_end());
        if let Some((x, end)) = end {
            layer.set_x(&key, x + begin - KEY_GAP - end);
        }
    }
}

/// From north over east, from 0 to 1.
fn heading(camera: &GlobalTransform) -> f32 {
    let ahead = camera.forward();
    (ahead.x.atan2(-ahead.z) / std::f32::consts::TAU).rem_euclid(1.0)
}

/// Turns the compass with the player.
fn turn(
    hud: Res<Hud>,
    cameras: Query<&GlobalTransform, With<StreamingCamera>>,
    mut screen: ResMut<Screen>,
) {
    let (Some([north, turn]), Some(camera)) = (hud.compass, cameras.iter().next()) else {
        return;
    };
    let strip = path(&format!("{COMPASS}.{STRIP}"));
    // Smaller steps would not be seen, and each draws the interface anew.
    let x = ((north - heading(camera) * turn) * 4.0).round() / 4.0;
    if let Some(layer) = screen.bypass_change_detection().layer_mut(MOVIE)
        && layer.is_visible()
    {
        layer.set_x(&strip, x);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doors::{DoorDestination, DoorFlags};

    fn door(name: Option<&str>, flags: Option<u8>) -> LoadDoor {
        LoadDoor {
            ref_id: 1,
            destination: DoorDestination {
                destination_ref_id: 2,
                interior_cell_id: Some(3),
                worldspace_id: None,
                arrival_position: [0.0; 3],
                arrival_rotation: [0.0; 3],
            },
            flags: flags.map(DoorFlags),
            destination_name: name.map(str::to_owned),
        }
    }

    #[test]
    fn the_prompt_names_the_destination_and_skips_automatic_doors() {
        assert_eq!(
            prompt_lines(&door(Some("Riverwood Trader"), None)),
            ["Open", "Riverwood Trader"]
        );
        assert_eq!(prompt_lines(&door(None, None)), ["Open", ""]);
        assert_eq!(prompt_lines(&door(Some(""), None)), ["Open", ""]);
        assert_eq!(prompt_lines(&door(Some("Skyrim"), Some(0x02))), ["", ""]);
        // Hidden (`FNAM` 0x04) doors still activate, so they keep their prompt.
        assert_eq!(prompt_lines(&door(None, Some(0x04))), ["Open", ""]);
    }

    #[test]
    fn the_heading_goes_from_north_over_east() {
        let looks = |to: Vec3| heading(&Transform::default().looking_to(to, Vec3::Y).into());
        // North is the other way in the engine.
        for (to, expected) in [
            (Vec3::NEG_Z, 0.0),
            (Vec3::X, 0.25),
            (Vec3::Z, 0.5),
            (Vec3::NEG_X, 0.75),
        ] {
            assert!((looks(to) - expected).abs() < 1e-5, "{to}");
        }
    }
}
