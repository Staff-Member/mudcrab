//! Windows with words that wait for the player, from scripts. The game's own movie shows them.

use crate::{
    console::ConsoleState,
    conversation::Conversation,
    interface::{MESSAGE, Pointer},
    physics::PlayerInput,
    settings_ui::SettingsMenuState,
    things::{Bag, Things},
    world_map::WorldMap,
};
use bevy::{input::InputSystems, prelude::*};
use std::collections::VecDeque;
use ui::{Layer, Screen, ShowInterface};

/// Over the HUD, the lists and a conversation.
const DEPTH: i32 = 5;
const MENU: &str = "MessageMenu";
/// Pixels of the stage. The window has room for this much text below its first line, and this is
/// its own height.
const ROOM: f32 = 84.0;
const HEIGHT: f32 = 180.0;
/// From one button to the next, down and to the side.
const LINE: f32 = 28.0;
const GAP: f32 = 40.0;
const WIDTH: f32 = 380.0;
/// The middle of the buttons in a window of its own height.
const BUTTONS: f32 = 69.0;

/// A window that a script wants to show.
#[derive(Message, Debug, Clone, PartialEq)]
pub struct Question {
    number: u32,
    text: String,
    /// Each with its own number, which is the answer.
    buttons: Vec<(i32, String)>,
}

impl Question {
    /// `number` comes back with the answer.
    pub fn new(number: u32, text: String, buttons: Vec<(i32, String)>) -> Self {
        Self {
            number,
            text,
            buttons,
        }
    }
}

/// The player chose a button.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct Answer {
    pub number: u32,
    pub button: i32,
}

/// The windows that wait. The first one is on the screen.
#[derive(Resource, Debug, Default)]
pub struct Windows {
    open: VecDeque<Question>,
    /// The player's input belongs to the first window.
    has_input: bool,
    marked: usize,
    /// The game's window did not open, so nobody can answer the first one.
    cannot_show: bool,
    /// The key that closed it must not do anything else, so the input goes back a frame later.
    closing: bool,
}

impl Windows {
    /// Whether a window waits for an answer.
    pub fn are_open(&self) -> bool {
        !self.open.is_empty()
    }

    fn mark(&mut self, change: isize) {
        let last = self.open.front().map_or(0, |it| it.buttons.len());
        let last = last.saturating_sub(1);
        self.marked = self.marked.saturating_add_signed(change).min(last);
    }

    /// Takes the first window away. What is chosen is the answer.
    fn choose(&mut self) -> Option<Answer> {
        let question = self.open.pop_front()?;
        let button = question.buttons.get(self.marked);
        self.marked = 0;
        Some(Answer {
            number: question.number,
            button: button.map_or(0, |(button, _)| *button),
        })
    }
}

pub struct MessagesPlugin;

/// When a window takes its keys. Whatever it lies over comes before.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct MessageKeys;

impl Plugin for MessagesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Windows>()
            .add_message::<Question>()
            .add_message::<Answer>()
            .add_systems(
                PreUpdate,
                keys.in_set(MessageKeys)
                    .after(InputSystems)
                    .before(crate::conversation::ConversationInputSet),
            )
            .add_systems(
                PostUpdate,
                draw.run_if(resource_changed::<Windows>)
                    .before(ShowInterface),
            );
    }
}

/// What else can have the input of the player.
type OtherWindows<'w> = (
    Option<Res<'w, SettingsMenuState>>,
    Option<Res<'w, Conversation>>,
    Option<Res<'w, Bag>>,
    Option<Res<'w, WorldMap>>,
    Option<Res<'w, ConsoleState>>,
);

fn keys(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    pointer: Pointer,
    mut wanted: MessageReader<Question>,
    mut windows: ResMut<Windows>,
    mut input: PlayerInput,
    (menu, talks, bag, map, console): OtherWindows,
    mut answers: MessageWriter<Answer>,
) {
    // The map has the input already, and keeps it after the answer.
    let over_map = map.is_some_and(|map| map.is_open());
    if !wanted.is_empty() {
        windows.open.extend(wanted.read().cloned());
    }
    if windows.closing {
        windows.closing = false;
        input.give_back();
    }
    if windows.open.is_empty()
        || menu.is_some_and(|menu| menu.blocks_gameplay())
        || console.is_some_and(|console| console.has_keys())
    {
        return;
    }
    if !windows.has_input {
        // Other windows come first.
        if talks.is_some_and(|talks| talks.blocks_gameplay())
            || bag.is_some_and(|bag| bag.has_keys())
            || !(over_map || input.moves_player())
        {
            return;
        }
        windows.has_input = true;
        input.take();
        return;
    }
    if std::mem::take(&mut windows.cannot_show) {
        // The scripts of the game read this as no answer.
        let question = windows.open.pop_front();
        answers.write_batch(question.map(|question| Answer {
            number: question.number,
            button: -1,
        }));
        windows.marked = 0;
        if windows.open.is_empty() {
            windows.has_input = false;
            windows.closing = !over_map;
        }
        return;
    }
    let clicked = windows.open.front().and_then(|question| {
        let letters = |at: usize| {
            question
                .buttons
                .get(at)
                .map_or(2, |it| it.1.chars().count())
        };
        pointer.clicked_on(MESSAGE, |layer, at| {
            (0..question.buttons.len().max(1)).find(|button| {
                let place = layer.player().place(&format!("{MENU}.Button{button}"));
                #[allow(clippy::cast_precision_loss, reason = "a button has few letters")]
                let wide = letters(*button) as f32 * 4.5 + GAP / 2.0;
                place.is_some_and(|place| {
                    (at[0] - place[0]).abs() <= wide && (at[1] - place[1]).abs() <= LINE / 2.0
                })
            })
        })
    });
    if let Some(clicked) = clicked {
        windows.marked = clicked;
    }
    let pressed = |codes: &[KeyCode]| keys.any_just_pressed(codes.iter().copied());
    if pressed(&[KeyCode::KeyE, KeyCode::Enter, KeyCode::NumpadEnter]) || clicked.is_some() {
        answers.write_batch(windows.choose());
        if windows.open.is_empty() {
            windows.has_input = false;
            windows.closing = !over_map;
        }
        keys.clear_just_pressed(KeyCode::KeyE);
    } else if pressed(&[
        KeyCode::ArrowLeft,
        KeyCode::KeyA,
        KeyCode::ArrowUp,
        KeyCode::KeyW,
    ]) {
        windows.mark(-1);
    } else if pressed(&[
        KeyCode::ArrowRight,
        KeyCode::KeyD,
        KeyCode::ArrowDown,
        KeyCode::KeyS,
    ]) {
        windows.mark(1);
    }
}

fn draw(
    mut windows: ResMut<Windows>,
    things: Option<Res<Things>>,
    screen: Option<ResMut<Screen>>,
    mut shown: Local<Option<(u32, usize)>>,
) {
    let Some(mut screen) = screen else { return };
    let question = windows.open.front().filter(|_| windows.has_input);
    if shown.is_some_and(|(number, _)| question.is_none_or(|it| it.number != number)) {
        screen.close(MESSAGE);
        *shown = None;
    }
    let Some(question) = question else { return };
    let ok = things.map_or_else(|| "OK".to_owned(), |things| things.word("sOk").to_owned());
    let names: Vec<&str> = match question.buttons.is_empty() {
        true => vec![&ok],
        false => (question.buttons.iter().map(|(_, name)| name.as_str())).collect(),
    };
    if shown.is_none() {
        if screen.open(MESSAGE, DEPTH).is_none() {
            warn_once!("a message is not shown: the game has no {MESSAGE}");
            windows.cannot_show = true;
            return;
        }
        if let Some(layer) = screen.layer_mut(MESSAGE) {
            arrange(layer, &question.text, &names);
        }
        *shown = Some((question.number, names.len()));
    }
    let Some(layer) = screen.layer_mut(MESSAGE) else {
        return;
    };
    for at in 0..names.len() {
        let holder = format!("{MENU}.Button{at}.SelectionIndicatorHolder");
        layer.set_visible(&holder, at == windows.marked);
    }
}

/// Puts the words and the buttons into a new window, and makes it as high as they need.
fn arrange(layer: &mut Layer, text: &str, names: &[&str]) {
    let field = format!("{MENU}.MessageText");
    layer.say(&field, text);
    let letters: usize = names.iter().map(|name| name.chars().count()).sum();
    // STAND-IN(#1321): the record says whether the buttons stand below each other; here it is their
    // length.
    #[allow(clippy::cast_precision_loss, reason = "a window has few buttons")]
    let (count, wide) = (names.len() as f32, letters as f32 * 9.0);
    let is_column = wide + GAP * count > WIDTH;
    let player = layer.player();
    let drop = player
        .find(&field)
        .and_then(|it| it.text_drop(player.library()));
    // silent-ok: a text without a second line needs no more room.
    let more = (drop.unwrap_or(0.0) - ROOM).max(0.0);
    let rows = if is_column { count - 1.0 } else { 0.0 };
    let half = (more + rows * LINE) / 2.0;
    if let Some(back) = layer.change().find_mut(&format!("{MENU}.Background_mc")) {
        back.take().matrix.0[3] *= (HEIGHT + 2.0 * half) / HEIGHT;
    }
    layer.move_down(&field, -half);
    layer.move_down(&format!("{MENU}.Divider"), half - rows * LINE);
    let first = BUTTONS + half - rows * LINE;
    let mut x = -(wide + GAP * (count - 1.0)) / 2.0;
    for (at, name) in names.iter().enumerate() {
        let button = format!("Button{at}");
        layer.attach(MENU, "MessageBoxButton", &button);
        let path = format!("{MENU}.{button}");
        layer.say(&format!("{path}.ButtonText"), name);
        #[allow(clippy::cast_precision_loss, reason = "a window has few buttons")]
        let (at, own) = (at as f32, name.chars().count() as f32 * 9.0);
        if is_column {
            layer.set_x(&path, 0.0);
            layer.set_y(&path, first + at * LINE);
        } else {
            layer.set_x(&path, x + own / 2.0);
            layer.set_y(&path, first);
            x += own + GAP;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_can_start() {
        IntoSystem::into_system(keys).initialize(&mut World::new());
    }

    #[test]
    fn the_answer_is_the_number_of_the_marked_button() {
        let mut windows = Windows::default();
        let buttons = vec![(0, "Take".into()), (2, "Leave".into())];
        windows
            .open
            .push_back(Question::new(7, "?".into(), buttons));
        windows
            .open
            .push_back(Question::new(8, "!".into(), Vec::new()));
        windows.mark(5);
        let (number, button) = (7, 2);
        assert_eq!(windows.choose(), Some(Answer { number, button }));
        // A window without buttons of its own only says OK.
        windows.mark(1);
        let (number, button) = (8, 0);
        assert_eq!(windows.choose(), Some(Answer { number, button }));
        assert_eq!(windows.choose(), None);
    }
}
