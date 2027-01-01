//! Waiting and sleeping: T or a bed asks for how many hours, and they pass in a few moments.
//!
//! STAND-IN(#1321): the day is written as its number, and the player does not lie down. Owned
//! places and falling are not asked about.

use crate::{
    console::ConsoleState,
    conversation::Conversation,
    fight::Foe,
    interface::WAIT,
    physics::PlayerInput,
    settings_ui::SettingsMenuState,
    sun::{GameClock, HourPasses, pass_hours},
    things::{Bag, GoesToBed, Learns, Things},
};
use bevy::{input::InputSystems, prelude::*};
use inventory_rules::growth::RESTED_HOURS;
use ui::{Screen, ShowInterface};

/// Over the HUD and below the console.
const DEPTH: i32 = 3;
const MENU: &str = "SleepWaitMenu_mc";
const MOST: u32 = 24;
/// Seconds in which an hour passes.
const PACE: f32 = 0.15;

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    /// The hours that are chosen.
    Asks(u32),
    /// The hours that are left, and the seconds until the next one is over.
    Passes(u32, f32),
}

#[derive(Resource, Debug, Default)]
pub struct Waiting {
    state: Option<State>,
    sleeps: bool,
    /// The key that closed it must not do anything else, so the input goes back a frame later.
    closing: bool,
}

pub struct WaitingPlugin;

impl Plugin for WaitingPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Waiting>()
            .add_message::<HourPasses>()
            .add_message::<GoesToBed>()
            .add_systems(
                PreUpdate,
                wait.after(InputSystems)
                    .before(crate::conversation::ConversationInputSet)
                    .run_if(resource_exists::<Things>)
                    .run_if(resource_exists::<GameClock>),
            )
            .add_systems(Update, pass_hours.run_if(resource_exists::<GameClock>))
            .add_systems(
                PostUpdate,
                draw.run_if(resource_changed::<Waiting>)
                    .run_if(resource_exists::<Things>)
                    .run_if(resource_exists::<GameClock>)
                    .before(ShowInterface),
            );
    }
}

#[allow(clippy::too_many_arguments)]
fn wait(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    (time, real): (Res<Time<Virtual>>, Res<Time<Real>>),
    (console, menu, talks, bag, foe): (
        Option<Res<ConsoleState>>,
        Option<Res<SettingsMenuState>>,
        Option<Res<Conversation>>,
        Option<Res<Bag>>,
        Option<Res<Foe>>,
    ),
    (things, clock): (Res<Things>, Res<GameClock>),
    mut learns: MessageWriter<Learns>,
    mut waiting: ResMut<Waiting>,
    mut input: PlayerInput,
    (mut beds, mut hours_pass): (MessageReader<GoesToBed>, MessageWriter<HourPasses>),
    mut notices: MessageWriter<crate::objectives::ObjectiveNotice>,
) {
    let to_bed = beds.read().count() > 0;
    if waiting.closing {
        waiting.closing = false;
        input.give_back();
    }
    if console.is_some_and(|console| console.has_keys())
        || menu.is_some_and(|menu| menu.blocks_gameplay())
        || talks.is_some_and(|talks| talks.blocks_gameplay())
        || bag.is_some_and(|bag| bag.has_keys())
    {
        return;
    }
    let pressed = |codes: &[KeyCode]| keys.any_just_pressed(codes.iter().copied());
    let Some(state) = waiting.state else {
        if (to_bed || pressed(&[KeyCode::KeyT])) && input.moves_player() && !time.is_paused() {
            if foe.is_some_and(|foe| foe.is_there()) {
                let words = match to_bed {
                    true => "sNoSleepHostileActorsNear",
                    false => "sNoWaitHostileActorsNear",
                };
                let words = things.word(words).to_owned();
                notices.write(crate::objectives::ObjectiveNotice::words(words));
                return;
            }
            waiting.state = Some(State::Asks(1));
            waiting.sleeps = to_bed;
            input.take();
        }
        return;
    };
    let leaves = pressed(&[KeyCode::Escape, KeyCode::Tab]);
    let next = match state {
        _ if leaves => None,
        State::Asks(hours) if pressed(&[KeyCode::KeyE, KeyCode::Enter]) => {
            Some(State::Passes(hours, PACE))
        }
        State::Asks(hours) if pressed(&[KeyCode::KeyD, KeyCode::ArrowRight]) => {
            Some(State::Asks((hours + 1).min(MOST)))
        }
        State::Asks(hours) if pressed(&[KeyCode::KeyA, KeyCode::ArrowLeft]) => {
            Some(State::Asks((hours - 1).max(1)))
        }
        State::Asks(hours) => Some(State::Asks(hours)),
        State::Passes(hours, left) => {
            let left = left - real.delta_secs();
            if left > 0.0 {
                Some(State::Passes(hours, left))
            } else {
                hours_pass.write(HourPasses);
                if waiting.sleeps {
                    // The clock moves on after this.
                    let until = clock.now() + (1.0 + RESTED_HOURS) / 24.0;
                    learns.write(Learns::Rested(until));
                }
                (hours > 1).then_some(State::Passes(hours - 1, PACE))
            }
        }
    };
    if leaves {
        // The settings must not open with the same key.
        keys.clear_just_pressed(KeyCode::Escape);
    }
    if next != waiting.state {
        waiting.closing = next.is_none();
        waiting.state = next;
    }
}

/// The time of the day as the game writes it.
fn time_of(clock: &GameClock) -> String {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a day has few minutes"
    )]
    let minutes = (clock.hour() * 60.0) as u32 % (24 * 60);
    let (hour, minute) = (minutes / 60, minutes % 60);
    let half = if hour < 12 { "AM" } else { "PM" };
    let hour = if hour.is_multiple_of(12) {
        12
    } else {
        hour % 12
    };
    format!("{hour}:{minute:02} {half}")
}

/// The day and its time as the menus write them.
pub fn date_of(clock: &GameClock) -> String {
    let day = clock.days().floor() + 1.0;
    format!("{day:.0}, {}", time_of(clock))
}

fn draw(
    waiting: Res<Waiting>,
    (things, clock): (Res<Things>, Res<GameClock>),
    screen: Option<ResMut<Screen>>,
    mut is_open: Local<bool>,
) {
    let Some(mut screen) = screen else { return };
    let Some(state) = waiting.state else {
        if std::mem::take(&mut *is_open) {
            screen.close(WAIT);
        }
        return;
    };
    if !*is_open && screen.open(WAIT, DEPTH).is_none() {
        warn_once!("waiting is not shown: the game has no {WAIT}");
        return;
    }
    *is_open = true;
    let Some(layer) = screen.layer_mut(WAIT) else {
        return;
    };
    let (State::Asks(hours) | State::Passes(hours, _)) = state;
    let question = match waiting.sleeps {
        true => "$Rest how long?",
        false => "$Wait how long?",
    };
    layer.say(&format!("{MENU}.QuestionInstance"), question);
    layer.say(&format!("{MENU}.HoursText"), &hours.to_string());
    layer.say(&format!("{MENU}.CurrentTime"), &date_of(&clock));
    for button in ["AcceptGamepadButton", "CancelGamepadButton"] {
        layer.set_visible(&format!("{MENU}.ButtonRect.{button}"), false);
    }
    for (button, word) in [("Accept", "sOk"), ("Cancel", "sCancel")] {
        let path = format!("{MENU}.ButtonRect.{button}MouseButton.textField");
        layer.say(&path, things.word(word));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hours_pass_over_midnight_and_are_written_in_halves() {
        let mut clock = GameClock {
            hour: 23.5,
            days: 2.0,
            timescale: 20.0,
        };
        assert_eq!(time_of(&clock), "11:30 PM");
        clock.pass(1.0);
        assert_eq!((clock.days(), time_of(&clock).as_str()), (3.0, "12:30 AM"));
        clock.pass(12.0);
        assert_eq!(time_of(&clock), "12:30 PM");
    }
}
