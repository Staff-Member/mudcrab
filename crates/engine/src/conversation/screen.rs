//! Shows a conversation with the game's own movie, `dialoguemenu.swf`. The chosen topic stays in the
//! middle, and the list moves past it. The last words, after the player has the control back, are a
//! subtitle of the HUD.
//!
//! STAND-IN(#569): the movements of the list and the key that leaves are not shown. Topics that were
//! already spoken about look like the others. Nobody has observed yet whether the name of the speaker
//! stands before the last words.

use super::{Conversation, others_have_input};
use crate::{
    console::ConsoleState,
    interface::{CONVERSATION as MOVIE, Pointer},
    settings_ui::SettingsMenuState,
    things::Bag,
};
use bevy::prelude::*;
use ui::{Layer, Rows, Screen};

/// Over the HUD and below the menus that can be opened over it.
const DEPTH: i32 = 3;

const WORDS: &str = "DialogueMenu_mc.SubtitleText";
const NAME: &str = "DialogueMenu_mc.SpeakerName";
const LIST: &str = "DialogueMenu_mc.TopicListHolder";
const LEAVE: &str = "DialogueMenu_mc.ExitButton";
const ROWS: Rows = Rows {
    list: "DialogueMenu_mc.TopicListHolder.List_mc",
    count: 8,
    chosen: 4,
};

/// The player clicked on a row of the list.
#[derive(Message, Clone, Copy, Debug)]
pub(super) struct RowClicked(pub usize);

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

    /// The last words, which are heard while the player has the control back.
    pub fn subtitle(&self) -> String {
        let words = self.last_words.as_ref().filter(|_| self.talk.is_none());
        // silent-ok: nobody has just spoken.
        words.map_or_else(String::new, |words| words.said.join(" "))
    }
}

/// Runs when the conversation has changed, or what the player looks into. A merchant's goods are
/// shown in place of the words.
pub(super) fn draw(
    conversation: Res<Conversation>,
    bag: Option<Res<Bag>>,
    screen: Option<ResMut<Screen>>,
) {
    let Some(mut screen) = screen else { return };
    let is_behind = bag.is_some_and(|bag| bag.is_open());
    let Some(shown) = conversation.shown().filter(|_| !is_behind) else {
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
    ROWS.fill(layer, shown.marked, &shown.topics);
    let [above, below] = ROWS.hides(shown.marked, count);
    for (arrow, is_visible) in [("Up", above), ("Down", below)] {
        layer.set_visible(&format!("{LIST}.ScrollIndicators.{arrow}"), is_visible);
    }
}

/// The mouse chooses a topic with a click, and its wheel moves the list.
pub(super) fn read_mouse(
    mut pointer: Pointer,
    mut clicks: MessageWriter<RowClicked>,
    mut conversation: ResMut<Conversation>,
    console: Option<Res<ConsoleState>>,
    menu: Option<Res<SettingsMenuState>>,
) {
    let turned = pointer.turned();
    if conversation.talk.is_none() || others_have_input(console.as_deref(), menu.as_deref()) {
        return;
    }
    // A click means the list as it is on the screen, before the wheel moves it.
    if let Some(row) = pointer.clicked(MOVIE, &ROWS) {
        clicks.write(RowClicked(row));
    } else if turned != 0 {
        conversation.mark(turned);
    }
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
        .and_then(|shown| ROWS.line(row, shown.marked, shown.topics.len()));
    if let (Some(topic), Some(talk)) = (topic, &mut conversation.talk) {
        talk.marked = topic;
        conversation.choose();
    }
}
