//! A new level: K opens the choice, A and D go through it, and E takes it.
//!
//! STAND-IN(#1321): the original shows the skills as stars and opens this from there.

use super::{Learned, Things, bag::BagInputSet};
use crate::{
    console::ConsoleState, conversation::Conversation, interface::LEVEL_UP, physics::PlayerInput,
    settings_ui::SettingsMenuState,
};
use bevy::{input::InputSystems, prelude::*};
use ui::{Screen, ShowInterface};

/// Over the HUD and below the console.
const DEPTH: i32 = 3;
const MENU: &str = "LevelUpMenu_mc";
/// From left to right, and which of the three values each one brings.
const BUTTONS: [(&str, &str, usize); 3] = [
    ("MagickaButton", "sMagicka", 1),
    ("HealthButton", "sHealth", 0),
    ("StaminaButton", "sStamina", 2),
];
const MIDDLE: usize = 1;

#[derive(Resource, Debug, Default)]
pub struct LevelUp {
    /// The marked one of the three.
    shows: Option<usize>,
    /// The key that closed it must not do anything else, so the input goes back a frame later.
    closing: bool,
}

/// The player chose what a new level brings.
#[derive(Message, Debug, Clone, Copy)]
pub struct LevelGained;

pub struct LevelsPlugin;

impl Plugin for LevelsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<LevelUp>()
            .add_message::<LevelGained>()
            .add_systems(
                PreUpdate,
                choose
                    .after(InputSystems)
                    .before(BagInputSet)
                    .run_if(resource_exists::<Things>),
            )
            .add_systems(
                PostUpdate,
                draw.run_if(resource_exists::<Things>)
                    .run_if(resource_changed::<LevelUp>)
                    .before(ShowInterface),
            );
    }
}

#[allow(clippy::too_many_arguments)]
fn choose(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    time: Res<Time<Virtual>>,
    (console, menu, talks): (
        Option<Res<ConsoleState>>,
        Option<Res<SettingsMenuState>>,
        Option<Res<Conversation>>,
    ),
    mut level: ResMut<LevelUp>,
    mut learned: ResMut<Learned>,
    mut things: ResMut<Things>,
    mut gained: MessageWriter<LevelGained>,
    mut input: PlayerInput,
) {
    if level.closing {
        level.closing = false;
        input.give_back();
    }
    if console.is_some_and(|console| console.has_keys())
        || menu.is_some_and(|menu| menu.blocks_gameplay())
        || talks.is_some_and(|talks| talks.blocks_gameplay())
    {
        return;
    }
    let Some(marked) = level.shows else {
        let wants = keys.just_pressed(KeyCode::KeyK) && input.moves_player();
        if wants && learned.0.can_rise() && !time.is_paused() {
            level.shows = Some(MIDDLE);
            input.take();
        }
        return;
    };
    if keys.any_just_pressed([KeyCode::KeyE, KeyCode::Enter]) {
        if learned.0.rise(BUTTONS[marked].2) {
            things.growth = learned.0;
            gained.write(LevelGained);
            info!("the player has reached level {}", learned.0.level);
        }
        // Several levels ask one after the other.
        if !learned.0.can_rise() {
            (level.shows, level.closing) = (None, true);
        }
    } else if keys.any_just_pressed([KeyCode::Escape, KeyCode::Tab, KeyCode::KeyK]) {
        // The settings must not open with the same key.
        keys.clear_just_pressed(KeyCode::Escape);
        (level.shows, level.closing) = (None, true);
    } else if keys.any_just_pressed([KeyCode::KeyD, KeyCode::ArrowRight]) {
        level.shows = Some((marked + 1) % BUTTONS.len());
    } else if keys.any_just_pressed([KeyCode::KeyA, KeyCode::ArrowLeft]) {
        level.shows = Some((marked + BUTTONS.len() - 1) % BUTTONS.len());
    }
}

fn draw(
    level: Res<LevelUp>,
    things: Res<Things>,
    screen: Option<ResMut<Screen>>,
    mut is_open: Local<bool>,
) {
    let Some(mut screen) = screen else { return };
    let Some(marked) = level.shows else {
        if std::mem::take(&mut *is_open) {
            screen.close(LEVEL_UP);
        }
        return;
    };
    if !*is_open && screen.open(LEVEL_UP, DEPTH).is_none() {
        warn_once!("a new level is not shown: the game has no {LEVEL_UP}");
        return;
    }
    *is_open = true;
    let Some(layer) = screen.layer_mut(LEVEL_UP) else {
        return;
    };
    let title = things.word("sChooseLevel");
    layer.say(&format!("{MENU}.ItemTextField"), title);
    for (at, (button, word, _)) in BUTTONS.into_iter().enumerate() {
        let path = format!("{MENU}.{button}");
        let label = if at == marked { "over" } else { "up" };
        layer.change().go_to(&path, label, false);
        layer.say(&format!("{path}.textField"), things.word(word));
    }
}
