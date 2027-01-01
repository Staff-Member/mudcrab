//! Shows a conversation with the game's own movie, `dialoguemenu.swf`. The chosen topic stays in the
//! middle, and the list moves past it. The last words, after the player has the control back, are a
//! subtitle of the HUD.
//!
//! STAND-IN(#569): the movements of the list and the key that leaves are not shown. Topics that were
//! already spoken about look like the others. Nobody has observed yet whether the name of the speaker
//! stands before the last words.

use super::{Conversation, others_have_input};
use crate::{console::ConsoleState, hud, settings_ui::SettingsMenuState};
use bevy::{input::mouse::MouseWheel, prelude::*, window::PrimaryWindow};
use ui::{Layer, Screen, movie::raster::view};

pub const MOVIE: &str = "dialoguemenu.swf";
/// Over the HUD and below the menus that can be opened over it.
const DEPTH: i32 = 3;

const WORDS: &str = "DialogueMenu_mc.SubtitleText";
const NAME: &str = "DialogueMenu_mc.SpeakerName";
const LIST: &str = "DialogueMenu_mc.TopicListHolder";
const LEAVE: &str = "DialogueMenu_mc.ExitButton";
/// How many rows the list has, and the one of the chosen topic.
pub(super) const ROWS: usize = 8;
const MIDDLE: usize = 4;

/// The player clicked on a row of the list.
#[derive(Message, Clone, Copy, Debug)]
pub(super) struct RowClicked(pub usize);

/// The topic in a row, when this one is chosen.
pub(super) fn topic_in(row: usize, marked: usize, topics: usize) -> Option<usize> {
    let topic = (marked + row).checked_sub(MIDDLE)?;
    (topic < topics).then_some(topic)
}

/// What the screen says.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Shown {
    pub name: String,
    pub words: String,
    pub topics: Vec<String>,
    pub marked: usize,
}

impl Conversation {
    /// What the movie shows while the player talks. `None` without a conversation.
    pub(super) fn shown(&self) -> Option<Shown> {
        let talk = self.talk.as_ref()?;
        let choices = talk.choices.iter().flatten();
        Some(Shown {
            // silent-ok: somebody without a name has none to show.
            name: talk.name.clone().unwrap_or_default(),
            words: talk.said.join(" "),
            topics: choices.map(|(_, prompt)| prompt.clone()).collect(),
            marked: talk.marked,
        })
    }

    fn subtitle(&self) -> String {
        let words = self.last_words.as_ref().filter(|_| self.talk.is_none());
        // silent-ok: nobody has just spoken.
        words.map_or_else(String::new, |words| words.said.join(" "))
    }
}

fn row_path(row: usize) -> String {
    format!("{LIST}.List_mc.Entry{row}")
}

/// Runs when the conversation has changed.
pub(super) fn draw(conversation: Res<Conversation>, screen: Option<ResMut<Screen>>) {
    let Some(mut screen) = screen else { return };
    hud::set_subtitle(&mut screen, &conversation.subtitle());
    let Some(shown) = conversation.shown() else {
        screen.close(MOVIE);
        return;
    };
    if screen.layer(MOVIE).is_none() {
        if let Some(layer) = screen.open(MOVIE, DEPTH) {
            layer.set_visible(LEAVE, false);
        } else {
            warn!("the conversation is not shown: the game has no {MOVIE}");
            return;
        }
    }
    if let Some(layer) = screen.layer_mut(MOVIE) {
        fill(layer, &shown);
    }
}

fn fill(layer: &mut Layer, shown: &Shown) {
    layer.say(NAME, &shown.name);
    layer.say(WORDS, &shown.words);
    let count = shown.topics.len();
    layer.set_visible(LIST, count > 0);
    for row in 0..ROWS {
        let topic = topic_in(row, shown.marked, count);
        let path = row_path(row);
        layer.set_visible(&path, topic.is_some());
        if let Some(topic) = topic {
            layer.say(&format!("{path}.textField"), &shown.topics[topic]);
        }
    }
    let arrows = [
        ("Up", shown.marked > MIDDLE),
        ("Down", shown.marked + ROWS - MIDDLE < count),
    ];
    for (arrow, is_visible) in arrows {
        layer.set_visible(&format!("{LIST}.ScrollIndicators.{arrow}"), is_visible);
    }
}

/// Finds the row under a place on the stage. Each reaches to the next one.
fn row_at(layer: &Layer, [x, y]: [f32; 2]) -> Option<usize> {
    let player = layer.player();
    let corner = |row: usize| player.place(&row_path(row));
    let tops: Vec<[f32; 2]> = (0..ROWS).filter_map(corner).collect();
    let height = tops.get(1)?[1] - tops.first()?[1];
    let row = tops.iter().rposition(|top| top[1] <= y)?;
    let is_in = x >= tops[row][0] && y < tops[row][1] + height;
    let is_seen = player.find(&row_path(row))?.is_visible;
    (is_in && is_seen).then_some(row)
}

/// The mouse chooses a topic with a click, and its wheel moves the list.
#[allow(clippy::too_many_arguments)]
pub(super) fn read_mouse(
    buttons: Option<Res<ButtonInput<MouseButton>>>,
    mut wheel: MessageReader<MouseWheel>,
    windows: Query<&Window, With<PrimaryWindow>>,
    screen: Option<Res<Screen>>,
    mut clicks: MessageWriter<RowClicked>,
    mut conversation: ResMut<Conversation>,
    console: Option<Res<ConsoleState>>,
    menu: Option<Res<SettingsMenuState>>,
) {
    let turned: f32 = wheel.read().map(|turn| turn.y).sum();
    if conversation.talk.is_none() || others_have_input(console.as_deref(), menu.as_deref()) {
        return;
    }
    if turned != 0.0 {
        conversation.mark(if turned > 0.0 { -1 } else { 1 });
    }
    let clicked = buttons.is_some_and(|buttons| buttons.just_pressed(MouseButton::Left));
    let layer = screen.as_deref().and_then(|screen| screen.layer(MOVIE));
    let (true, Some(layer), Ok(window)) = (clicked, layer, windows.single()) else {
        return;
    };
    let Some(cursor) = window.physical_cursor_position() else {
        return;
    };
    let size = window.physical_size().to_array().map(|side| side as usize);
    let back = view(layer.player().movie().stage, size).back();
    let row = back.and_then(|back| row_at(layer, back.apply(cursor.to_array())));
    clicks.write_batch(row.map(RowClicked));
}

pub(super) fn choose_clicked(
    mut clicks: MessageReader<RowClicked>,
    mut conversation: ResMut<Conversation>,
    console: Option<Res<ConsoleState>>,
    menu: Option<Res<SettingsMenuState>>,
) {
    let Some(RowClicked(row)) = clicks.read().last().copied() else {
        return;
    };
    if others_have_input(console.as_deref(), menu.as_deref()) {
        return;
    }
    let topic = conversation
        .shown()
        .and_then(|shown| topic_in(row, shown.marked, shown.topics.len()));
    if let (Some(topic), Some(talk)) = (topic, &mut conversation.talk) {
        talk.marked = topic;
        conversation.choose();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chosen_topic_is_in_the_middle() {
        let rows = |marked, topics| (0..ROWS).map(|row| topic_in(row, marked, topics)).collect();
        let first: Vec<_> = rows(0, 3);
        let none = None;
        assert_eq!(
            first,
            [none, none, none, none, Some(0), Some(1), Some(2), none]
        );
        let last: Vec<_> = rows(11, 12);
        assert_eq!(
            last,
            [
                Some(7),
                Some(8),
                Some(9),
                Some(10),
                Some(11),
                none,
                none,
                none
            ]
        );
    }
}
