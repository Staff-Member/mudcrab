//! Lets a process that owns this session's standard input play the game: keys, looking, the state of
//! the player and pictures. Everything goes through the systems that a person's input uses. The mouse
//! of the user is not touched, and the window needs no focus.

use std::path::PathBuf;

use bevy::{
    input::{
        ButtonState, InputSystems,
        keyboard::{Key, KeyboardInput, NativeKey},
        mouse::MouseButtonInput,
    },
    prelude::*,
    render::view::screenshot::{Screenshot, ScreenshotCaptured},
    time::Real,
    window::PrimaryWindow,
};
use serde_json::json;

use crate::{
    console::{AppConsoleExt, ConsoleCommand},
    conversation::Conversation,
    door_crossing::{DoorCrossing, DoorTarget},
    doors::LoadDoor,
    physics::{
        CursorCapture, LookIntent, MoveMode, PlayerBody, TeleportPlayer, WalkEntryStatus,
        WalkSpawnHold, WalkState, give_input, take_input, turn_view,
    },
    streaming::{ActiveSpace, RenderOrigin, StreamingMetrics, creation_to_bevy},
    world::components::{FormId, StreamingCamera},
};

/// How long a key is held without a given time.
const TAP_SECONDS: f32 = 0.1;
/// The longest time for one `Press`, so that a lost release cannot go on for ever.
const LONGEST_PRESS_SECONDS: f32 = 60.0;

/// What `Press` can hold.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pressable {
    Key(KeyCode),
    Mouse(MouseButton),
}

/// A key that `Press` holds.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Held {
    key: Pressable,
    seconds: f32,
    /// Whether the game has got the key press.
    sent: bool,
}

/// Whether something outside controls the player, and the keys that it holds.
#[derive(Resource, Debug, Default)]
pub struct LiveControl {
    on: bool,
    held: Vec<Held>,
}

impl LiveControl {
    #[cfg(test)]
    pub fn started() -> Self {
        Self {
            on: true,
            held: Vec::new(),
        }
    }

    /// Whether the game takes its input from outside.
    pub fn is_on(&self) -> bool {
        self.on
    }
}

pub(crate) struct LiveControlPlugin;

impl Plugin for LiveControlPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LiveControl>()
            .add_message::<KeyboardInput>()
            .add_message::<MouseButtonInput>()
            .add_systems(PreUpdate, send_keys.before(InputSystems))
            .add_console_command(ConsoleCommand::new(
                "Control",
                "Control <on|off>",
                "take the input of the player without window focus, or give it back",
                |world, args| match args {
                    ["on"] => start(world),
                    ["off"] => {
                        stop(world);
                        Ok("control is off".into())
                    }
                    _ => Err("usage: Control <on|off>".into()),
                },
            ))
            .add_console_command(ConsoleCommand::new(
                "Press",
                "Press <key>[+<key>...] [seconds]",
                "hold keys or mouse buttons for a time",
                press,
            ))
            .add_console_command(ConsoleCommand::new(
                "Look",
                "Look <right> <up>",
                "turn the view by degrees",
                look,
            ))
            .add_console_command(ConsoleCommand::new(
                "Stand",
                "Stand <x> <y> <z> <yaw>",
                "put the player at a place inside, and turn them by degrees",
                stand,
            ))
            .add_console_command(ConsoleCommand::new(
                "Face",
                "Face <reference> [distance]",
                "put the player before somebody or something inside, and turn them to it",
                face,
            ))
            .add_console_command(ConsoleCommand::new(
                "PlayerState",
                "PlayerState",
                "report where the player is and what is in front",
                |world, args| {
                    if !args.is_empty() {
                        return Err("usage: PlayerState".into());
                    }
                    Ok(player_state(world).to_string())
                },
            ))
            .add_console_command(ConsoleCommand::new(
                "Snap",
                "Snap <png-path>",
                "save the next frame, settled or not",
                snap,
            ));
    }
}

fn start(world: &mut World) -> Result<String, String> {
    if !world.contains_resource::<CursorCapture>() {
        return Err("no player to control in this run".into());
    }
    world.resource_mut::<LiveControl>().on = true;
    give_input(world);
    Ok("control is on".into())
}

/// Ends the control and releases every key.
pub(crate) fn stop(world: &mut World) {
    let Some(mut control) = world.get_resource_mut::<LiveControl>() else {
        return;
    };
    if !control.on {
        return;
    }
    control.on = false;
    // The game never got these presses, so there is nothing to release.
    control.held.retain(|held| held.sent);
    for held in &mut control.held {
        held.seconds = 0.0;
    }
    take_input(world);
}

fn controlled(world: &World) -> Result<(), String> {
    if world.resource::<LiveControl>().on {
        Ok(())
    } else {
        Err("run `Control on` first".into())
    }
}

fn press(world: &mut World, args: &[&str]) -> Result<String, String> {
    const USAGE: &str = "usage: Press <key>[+<key>...] [seconds]";
    controlled(world)?;
    let (names, seconds) = match args {
        [names] => (names, TAP_SECONDS),
        [names, seconds] => (names, number(seconds)?),
        _ => return Err(USAGE.into()),
    };
    if !(0.0..=LONGEST_PRESS_SECONDS).contains(&seconds) {
        return Err(format!(
            "the time must be 0 to {LONGEST_PRESS_SECONDS} seconds"
        ));
    }
    let keys = names
        .split('+')
        .map(|name| pressable(name).ok_or_else(|| format!("unknown key `{name}`")))
        .collect::<Result<Vec<_>, _>>()?;
    let mut control = world.resource_mut::<LiveControl>();
    if let Some(busy) = keys
        .iter()
        .find(|key| control.held.iter().any(|held| held.key == **key))
    {
        return Err(format!("{busy:?} is still held"));
    }
    for key in keys {
        // A key named twice is one key.
        if control.held.iter().all(|held| held.key != key) {
            control.held.push(Held {
                key,
                seconds,
                sent: false,
            });
        }
    }
    Ok(format!("holding {names} for {seconds} s"))
}

fn look(world: &mut World, args: &[&str]) -> Result<String, String> {
    controlled(world)?;
    let [right, up] = args else {
        return Err("usage: Look <right> <up>".into());
    };
    let (right, up) = (number(right)?, number(up)?);
    let (yaw, pitch) = turn_view(world, right, up).ok_or("no player to turn in this run")?;
    Ok(format!("looking at yaw {yaw:.1}, pitch {pitch:.1}"))
}

/// The numbers are those of the records, and of the line at the bottom of the screen.
fn stand(world: &mut World, args: &[&str]) -> Result<String, String> {
    let [x, y, z, yaw] = args else {
        return Err("usage: Stand <x> <y> <z> <yaw>".into());
    };
    let (x, y, z, yaw) = (number(x)?, number(y)?, number(z)?, number(yaw)?);
    let space = world.get_resource::<ActiveSpace>();
    if space.is_none_or(|space| space.interior_cell().is_none()) {
        return Err("only inside a building, use coe outside".into());
    }
    let feet = creation_to_bevy(Vec3::new(x, y, z));
    world.write_message(TeleportPlayer::to(feet, yaw.to_radians()));
    Ok(format!("standing at {x} {y} {z}"))
}

/// A distance below zero is behind it. Some things have their front there.
fn face(world: &mut World, args: &[&str]) -> Result<String, String> {
    const USAGE: &str = "usage: Face <reference> [distance]";
    let (reference, distance) = match args {
        [reference] => (reference, 130.0),
        [reference, distance] => (reference, number(distance)?),
        _ => return Err(USAGE.into()),
    };
    let wanted = u32::from_str_radix(reference, 16).map_err(|_| USAGE)?;
    let space = world.get_resource::<ActiveSpace>();
    if space.is_none_or(|space| space.interior_cell().is_none()) {
        return Err("only inside a building".into());
    }
    let mut placed = world.query::<(&FormId, &GlobalTransform)>();
    let place = placed.iter(world).find(|(id, _)| id.0 == wanted);
    let place = place
        .ok_or_else(|| format!("{wanted:08X} is not loaded"))?
        .1;
    let way = place.forward().with_y(0.0).normalize_or_zero() * distance;
    let feet = place.translation() + way;
    let yaw = way.x.atan2(way.z);
    world.write_message(TeleportPlayer::to(feet, yaw));
    Ok(format!("standing before {wanted:08X}"))
}

fn number(text: &str) -> Result<f32, String> {
    match text.parse::<f32>() {
        Ok(number) if number.is_finite() => Ok(number),
        _ => Err(format!("`{text}` is no number")),
    }
}

/// Sends the presses and releases as key messages, before Bevy reads the keys of this frame.
fn send_keys(
    mut control: ResMut<LiveControl>,
    time: Res<Time<Real>>,
    window: Query<Entity, With<PrimaryWindow>>,
    mut keys: MessageWriter<KeyboardInput>,
    mut buttons: MessageWriter<MouseButtonInput>,
) {
    if control.held.is_empty() {
        return;
    }
    let window = window.single().unwrap_or(Entity::PLACEHOLDER);
    let mut send = |key, state| match key {
        Pressable::Key(key_code) => {
            keys.write(KeyboardInput {
                key_code,
                logical_key: Key::Unidentified(NativeKey::Unidentified),
                state,
                text: None,
                repeat: false,
                window,
            });
        }
        Pressable::Mouse(button) => {
            buttons.write(MouseButtonInput {
                button,
                state,
                window,
            });
        }
    };
    let passed = time.delta_secs();
    control.held.retain_mut(|held| {
        if !held.sent {
            held.sent = true;
            send(held.key, ButtonState::Pressed);
            return true;
        }
        held.seconds -= passed;
        if held.seconds > 0.0 {
            return true;
        }
        send(held.key, ButtonState::Released);
        info!(target: "live_console", "released {:?}", held.key);
        false
    });
}

fn player_state(world: &mut World) -> serde_json::Value {
    let interior = world
        .get_resource::<ActiveSpace>()
        .and_then(ActiveSpace::interior_cell);
    let origin = world
        .get_resource::<RenderOrigin>()
        .map_or(IVec2::ZERO, |origin| origin.0);
    let place = |at: Vec3| json!(crate::coordinates::skyrim_place(at, origin, interior));
    let camera = world
        .query_filtered::<&Transform, With<StreamingCamera>>()
        .iter(world)
        .next()
        .map(|at| place(at.translation));
    let body = world
        .query_filtered::<(&Transform, Option<&WalkState>), (With<PlayerBody>, Without<StreamingCamera>)>()
        .iter(world)
        .next()
        .map(|(at, walk)| {
            json!({
                "centre": place(at.translation),
                "grounded": walk.map(WalkState::grounded),
                "speed": walk.map(|walk| walk.horizontal_velocity.length().round()),
            })
        });
    let door = world
        .get_resource::<DoorTarget>()
        .and_then(|target| target.door())
        .and_then(|door| world.get::<LoadDoor>(door))
        .map(|door| json!({"reference": format!("{:08X}", door.ref_id), "to": door.destination_name()}));
    let look = world.get_resource::<LookIntent>().map(LookIntent::degrees);
    let streaming = world.get_resource::<StreamingMetrics>();
    json!({
        "control": world.resource::<LiveControl>().on,
        "camera": camera,
        "body": body,
        "mode": world.get_resource::<MoveMode>().map(|mode| format!("{mode:?}")),
        "starting": world
            .get_resource::<crate::startup_cover::StartupCover>()
            .map(crate::startup_cover::StartupCover::is_black),
        "waiting_for_ground": world.get_resource::<WalkSpawnHold>().map(WalkSpawnHold::is_active),
        "walk_blocked": world
            .get_resource::<WalkEntryStatus>()
            .and_then(|status| status.blocked_reason.clone()),
        "yaw": look.map(|(yaw, _)| yaw),
        "pitch": look.map(|(_, pitch)| pitch),
        "interior": interior.map(|cell| format!("{cell:08X}")),
        "loading_cells": streaming.map(StreamingMetrics::cells_loading),
        "pending_objects": streaming.map(StreamingMetrics::objects_pending),
        "paused": world.get_resource::<Time<Virtual>>().map(Time::is_paused),
        "crossing_door": world.get_resource::<DoorCrossing>().map(DoorCrossing::is_active),
        "door": door,
        "conversation": world.get_resource::<Conversation>().and_then(Conversation::report),
    })
}

fn snap(world: &mut World, args: &[&str]) -> Result<String, String> {
    let [path] = args else {
        return Err("usage: Snap <png-path>".into());
    };
    let path = PathBuf::from(path);
    if path.extension().is_none_or(|extension| extension != "png") {
        return Err("Snap requires a .png path".into());
    }
    if path.exists() {
        return Err("Snap does not replace a file".into());
    }
    if world
        .query::<&Window>()
        .iter(world)
        .any(|window| window.physical_width() == 0 || window.physical_height() == 0)
    {
        return Err("the window is minimised and draws nothing; restore it, or start the game with --hidden-window".into());
    }
    // The window gives one picture per frame, to one request.
    if world.query::<&Screenshot>().iter(world).next().is_some() {
        return Err("another picture is still being taken; try again".into());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let answer = format!("picture requested: {}", path.display());
    world
        .spawn(Screenshot::primary_window())
        .observe(move |event: On<ScreenshotCaptured>| {
            let saved = event
                .image
                .clone()
                .try_into_dynamic()
                .map_err(|error| error.to_string())
                .and_then(|image| {
                    // The picture has no use for the alpha of the window.
                    image
                        .to_rgb8()
                        .save(&path)
                        .map_err(|error| error.to_string())
                });
            match saved {
                Ok(()) => info!(target: "live_console", "saved picture {}", path.display()),
                Err(error) => error!(target: "live_console", "picture failed: {error}"),
            }
        });
    Ok(answer)
}

/// The key or the mouse button with this name, ignoring case.
fn pressable(name: &str) -> Option<Pressable> {
    Some(match name.to_ascii_lowercase().as_str() {
        "mouseleft" => Pressable::Mouse(MouseButton::Left),
        "mouseright" => Pressable::Mouse(MouseButton::Right),
        _ => Pressable::Key(key(name)?),
    })
}

/// The key with this name, ignoring case.
fn key(name: &str) -> Option<KeyCode> {
    use KeyCode::*;
    const LETTERS: [KeyCode; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO,
        KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    ];
    const DIGITS: [KeyCode; 10] = [
        Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    ];
    const FUNCTIONS: [KeyCode; 12] = [F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12];
    let name = name.to_ascii_lowercase();
    if let [byte] = name.as_bytes() {
        return match byte {
            b'a'..=b'z' => Some(LETTERS[usize::from(byte - b'a')]),
            b'0'..=b'9' => Some(DIGITS[usize::from(byte - b'0')]),
            _ => None,
        };
    }
    if let Some(number) = name.strip_prefix('f') {
        let number = number.parse::<usize>().ok()?; // silent-ok: the caller names the unknown key.
        return FUNCTIONS.get(number.checked_sub(1)?).copied();
    }
    Some(match name.as_str() {
        "space" => Space,
        "shift" => ShiftLeft,
        "ctrl" => ControlLeft,
        "alt" => AltLeft,
        "tab" => Tab,
        "enter" => Enter,
        "esc" => Escape,
        "up" => ArrowUp,
        "down" => ArrowDown,
        "left" => ArrowLeft,
        "right" => ArrowRight,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use core::time::Duration;

    use bevy::{input::InputPlugin, time::TimeUpdateStrategy};

    use super::*;
    use crate::{
        console::{ConsoleState, execute_line},
        focus_pause::FocusPausePlugin,
        physics::clamp_pitch,
    };

    fn session() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            InputPlugin,
            FocusPausePlugin,
            LiveControlPlugin,
        ))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
            50,
        )))
        .insert_resource(crate::config::EngineConfig::default())
        .init_resource::<ConsoleState>()
        .init_resource::<CursorCapture>()
        .init_resource::<LookIntent>();
        app.world_mut().spawn((
            Window {
                focused: false,
                ..default()
            },
            PrimaryWindow,
        ));
        app.update();
        app
    }

    fn run(app: &mut App, line: &str) -> String {
        execute_line(app.world_mut(), line)
    }

    fn pressed(app: &App, key: KeyCode) -> bool {
        app.world().resource::<ButtonInput<KeyCode>>().pressed(key)
    }

    #[test]
    fn control_plays_without_focus_until_it_ends() {
        let mut app = session();
        let paused = |app: &App| app.world().resource::<Time<Virtual>>().is_paused();
        let capture = |app: &App| *app.world().resource::<CursorCapture>();
        assert!(paused(&app));
        assert!(run(&mut app, "Press w").starts_with("error"));
        assert!(run(&mut app, "Look 1 1").starts_with("error"));
        run(&mut app, "Control on");
        app.update();
        assert!(!paused(&app));
        assert_eq!(capture(&app), CursorCapture::Captured);
        run(&mut app, "Press w 60");
        app.update();
        assert!(pressed(&app, KeyCode::KeyW));
        run(&mut app, "Control off");
        app.update();
        assert!(!pressed(&app, KeyCode::KeyW));
        assert_eq!(capture(&app), CursorCapture::Released);
        app.update();
        assert!(paused(&app));
    }

    #[test]
    fn a_press_that_was_never_sent_ends_with_the_control() {
        let mut app = session();
        run(&mut app, "Control on");
        run(&mut app, "Press w 5");
        run(&mut app, "Control off");
        app.update();
        let keys = app.world().resource::<ButtonInput<KeyCode>>();
        assert!(!keys.just_pressed(KeyCode::KeyW) && !keys.pressed(KeyCode::KeyW));
    }

    #[test]
    fn two_pictures_at_once_are_refused() {
        let mut app = session();
        let directory = tempfile::tempdir().unwrap();
        let mut snap = |name: &str| {
            let path = directory.path().join(name);
            // The console would split a path with a space in it.
            super::snap(app.world_mut(), &[path.to_str().unwrap()])
        };
        assert!(snap("a.png").unwrap().starts_with("picture requested"));
        assert!(snap("b.png").unwrap_err().contains("still being taken"));
    }

    #[test]
    fn press_holds_the_keys_for_the_time() {
        let mut app = session();
        run(&mut app, "Control on");
        run(&mut app, "Press W+shift 0.12");
        assert!(run(&mut app, "Press w").starts_with("error"));
        app.update();
        let keys = app.world().resource::<ButtonInput<KeyCode>>();
        assert!(keys.just_pressed(KeyCode::KeyW) && keys.just_pressed(KeyCode::ShiftLeft));
        app.update();
        app.update();
        assert!(pressed(&app, KeyCode::KeyW));
        app.update();
        assert!(!pressed(&app, KeyCode::KeyW) && !pressed(&app, KeyCode::ShiftLeft));
        // Even no time at all is seen as one press.
        run(&mut app, "Press MouseLeft+mouseright 0");
        app.update();
        let buttons = app.world().resource::<ButtonInput<MouseButton>>();
        assert!(buttons.just_pressed(MouseButton::Left) && buttons.pressed(MouseButton::Right));
        app.update();
        let buttons = app.world().resource::<ButtonInput<MouseButton>>();
        assert!(!buttons.pressed(MouseButton::Left) && !buttons.pressed(MouseButton::Right));

        run(&mut app, "Press e 0");
        app.update();
        assert!(pressed(&app, KeyCode::KeyE));
        app.update();
        assert!(!pressed(&app, KeyCode::KeyE));
        for bad in [
            "Press",
            "Press w 61",
            "Press w -1",
            "Press w NaN",
            "Press f13",
            "Press w+",
        ] {
            assert!(run(&mut app, bad).starts_with("error"), "{bad}");
        }
    }

    #[test]
    fn look_turns_right_and_up_within_the_limits() {
        let mut app = session();
        run(&mut app, "Control on");
        run(&mut app, "Look 90 10");
        let look = |app: &App| app.world().resource::<LookIntent>().degrees();
        let (yaw, pitch) = look(&app);
        assert!((yaw + 90.0).abs() < 0.01);
        assert!((pitch - 10.0).abs() < 0.01);
        run(&mut app, "Look 0 500");
        assert!((look(&app).1 - clamp_pitch(10.0).to_degrees()).abs() < 0.01);
    }

    #[test]
    fn the_state_uses_the_axes_of_skyrim() {
        let mut app = session();
        app.insert_resource(RenderOrigin(IVec2::new(4, -12)));
        app.world_mut()
            .spawn((StreamingCamera, Transform::from_xyz(10.0, 300.0, -20.0)));
        let state: serde_json::Value = serde_json::from_str(&run(&mut app, "PlayerState")).unwrap();
        assert_eq!(state["camera"], json!([16394.0, -49132.0, 300.0]));
        app.insert_resource(ActiveSpace {
            interior: Some(0x133C9),
            ..default()
        });
        let inside: serde_json::Value =
            serde_json::from_str(&run(&mut app, "PlayerState")).unwrap();
        assert_eq!(inside["camera"], json!([10.0, 20.0, 300.0]));
        assert_eq!(inside["interior"], json!("000133C9"));
        assert_eq!(state["control"], json!(false));
        assert_eq!(state["paused"], json!(true));
    }

    #[test]
    fn every_named_key_is_known() {
        for (name, code) in [
            ("a", KeyCode::KeyA),
            ("Z", KeyCode::KeyZ),
            ("0", KeyCode::Digit0),
            ("f", KeyCode::KeyF),
            ("F12", KeyCode::F12),
            ("Space", KeyCode::Space),
        ] {
            assert_eq!(key(name), Some(code), "{name}");
        }
        assert_eq!(key("f0"), None);
        assert_eq!(key(""), None);
    }
}
