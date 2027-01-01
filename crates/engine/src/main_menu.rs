//! The main menu: go on with the game that was saved last, begin a new one, or leave.
//!
//! The world is loaded behind it, so that it is there when the player chooses.
//!
//! STAND-IN(#1321): there is no list of the saved games, no credits, and the music and the smoke of
//! the original are missing. The day goes on behind it.

use crate::{
    config::EngineConfig,
    console::ConsoleState,
    interface::START,
    physics::PlayerInput,
    saving::{has_any, load_newest},
    startup_cover::HoldStart,
    sun::is_frozen_run,
};
use bevy::{input::InputSystems, prelude::*};
use ui::{Rows, Screen, ShowInterface};

/// Over every menu of the game.
const DEPTH: i32 = 10;
const MENU: &str = "MenuHolder.Menu_mc";
const LINES: Rows = Rows {
    list: "MenuHolder.Menu_mc.MainListHolder.List_mc",
    count: 17,
    chosen: 8,
};
/// Seconds after which the world begins without the menu, if its movie never comes.
const PATIENCE: f32 = 15.0;
/// What belongs to other pages of this movie, or to shops.
const OTHERS: [&str; 13] = [
    "DeleteButton",
    "ChangeUserButton",
    "GamerTagWidget_mc",
    "DeleteMouseButton",
    "LoadingContentMessage",
    "MessageOfTheDay_mc",
    "DLCPanel",
    "ConfirmPanel_mc",
    "SaveLoadPanel_mc",
    "ButtonRect",
    "VersionText",
    "BottomButtons_mc",
    "LoginHolder_mc",
];
const SHOP: [&str; 3] = ["bg_Sky10", "Sky10Text", "Sky10SelectionHint_mc"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Continue,
    New,
    Quit,
}

impl Choice {
    fn words(self) -> String {
        let words = match self {
            Self::Continue => "$CONTINUE",
            Self::New => "$NEW",
            Self::Quit => "$QUIT",
        };
        words.to_owned()
    }
}

#[derive(Resource, Debug, Default)]
struct MainMenu {
    /// What can be chosen. Nothing once the game has begun.
    choices: Vec<Choice>,
    marked: usize,
    has_input: bool,
    chosen: Option<Choice>,
}

impl MainMenu {
    fn is_open(&self) -> bool {
        !self.choices.is_empty()
    }
}

pub struct MainMenuPlugin;

impl Plugin for MainMenuPlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>();
        if !config.begins_with_menu() || is_frozen_run(config) {
            return;
        }
        app.init_resource::<MainMenu>()
            .add_systems(Startup, open)
            .add_systems(
                PreUpdate,
                (
                    choose.run_if(|menu: Res<MainMenu>| menu.is_open()),
                    begin.run_if(|menu: Res<MainMenu>| menu.chosen.is_some()),
                )
                    .chain()
                    .after(InputSystems)
                    .before(crate::conversation::ConversationInputSet),
            )
            .add_systems(PostUpdate, draw.before(ShowInterface));
    }
}

fn open(world: &mut World) {
    let goes_on = has_any(world).then_some(Choice::Continue);
    let choices = goes_on.into_iter().chain([Choice::New, Choice::Quit]);
    world.resource_mut::<MainMenu>().choices = choices.collect();
    world.write_message(HoldStart::Black);
}

fn choose(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    console: Option<Res<ConsoleState>>,
    mut menu: ResMut<MainMenu>,
    mut input: PlayerInput,
) {
    if !menu.has_input {
        menu.has_input = true;
        input.take();
    }
    if console.is_some_and(|console| console.has_keys()) {
        return;
    }
    // The settings do not open over it.
    keys.clear_just_pressed(KeyCode::Escape);
    if keys.any_just_pressed([KeyCode::KeyS, KeyCode::ArrowDown]) {
        menu.marked = (menu.marked + 1).min(menu.choices.len() - 1);
    } else if keys.any_just_pressed([KeyCode::KeyW, KeyCode::ArrowUp]) {
        menu.marked = menu.marked.saturating_sub(1);
    } else if keys.any_just_pressed([KeyCode::KeyE, KeyCode::Enter]) {
        menu.chosen = menu.choices.get(menu.marked).copied();
    }
}

fn begin(world: &mut World) {
    let mut menu = world.resource_mut::<MainMenu>();
    let chosen = menu.chosen.take();
    menu.choices.clear();
    match chosen {
        Some(Choice::Quit) => {
            world.write_message(AppExit::Success);
            return;
        }
        Some(Choice::Continue) if !load_newest(world) => {
            warn!("there is no saved game any more, a new one begins");
        }
        Some(_) | None => {}
    }
    world.write_message(HoldStart::Over);
}

fn draw(
    mut menu: ResMut<MainMenu>,
    time: Res<Time<Real>>,
    screen: Option<ResMut<Screen>>,
    mut input: PlayerInput,
    mut holds: MessageWriter<HoldStart>,
    (mut is_shown, mut is_over): (Local<bool>, Local<bool>),
) {
    let Some(mut screen) = screen else { return };
    if !menu.is_open() {
        if menu.has_input && !std::mem::replace(&mut *is_over, true) {
            screen.close(START);
            input.give_back();
        }
        return;
    }
    if *is_shown && !menu.is_changed() {
        return;
    }
    if !*is_shown {
        // The movies are still read for a while after the start.
        let Some(layer) = screen.open(START, DEPTH) else {
            if time.elapsed_secs() > PATIENCE && menu.chosen.is_none() {
                warn!("there is no main menu: the game has no {START}");
                menu.chosen = Some(Choice::New);
            }
            return;
        };
        *is_shown = true;
        holds.write(HoldStart::Hidden);
        layer.cover();
        // The list cannot be seen in the first frames of the movie.
        layer.change().go_to(MENU, "MainStartAnim", false);
        for other in OTHERS {
            layer.set_visible(&format!("{MENU}.{other}"), false);
        }
        for shop in SHOP {
            layer.set_visible(&format!("{MENU}.MainListHolder.{shop}"), false);
        }
    }
    let Some(layer) = screen.layer_mut(START) else {
        return;
    };
    let lines = menu.choices.iter().map(|choice| choice.words());
    LINES.fill(layer, menu.marked, &lines.collect::<Vec<_>>());
}
