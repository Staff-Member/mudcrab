//! What scripts tell and ask the player: `Message.Show`, `Debug.MessageBox` and `Debug.Notification`
//! (Creation Kit wiki, Show - Message).

use super::{Effect, HostParts, WorldState, form_of, string_arg};
use crate::{
    conditions::{EngineFacts, load_lists},
    messages::Question,
};
use condition_rules::{FormId, Scope, Verdict};
use mlua::{Lua, Table, Value, Variadic};

/// In `DNAM`: the words are a window that waits for an answer.
const IS_WINDOW: u32 = 1;

/// A message of the game with the names and numbers of this moment.
#[derive(Debug, Clone, PartialEq)]
pub struct Words {
    pub text: String,
    pub is_window: bool,
    /// The buttons that can be chosen, each with its number in the record.
    pub buttons: Vec<(i32, String)>,
}

/// Reads a `MESG`.
pub(super) fn words(facts: &EngineFacts<'_>, message: u32, numbers: &[f64]) -> Option<Words> {
    let fields = facts.fields(message, "MESG")?;
    let plain = |data: &[u8]| {
        let text = String::from_utf8_lossy(data);
        text.trim_end_matches('\0').trim().to_owned()
    };
    // silent-ok: a window can have no words, only buttons.
    let text = fields.find(b"DESC").map(plain).unwrap_or_default();
    let text = match fields.link(b"QNAM") {
        Some(quest) => crate::objectives::fill_in(facts, quest, &text),
        None => text,
    };
    let flags = fields.find(b"DNAM").and_then(|data| data.first_chunk());
    let is_window = flags.is_some_and(|flags| u32::from_le_bytes(*flags) & IS_WINDOW != 0);
    let lists = match load_lists(facts.records(), message) {
        Ok(lists) => lists,
        Err(error) => {
            bevy::log::warn!(target: "papyrus", "{error}");
            Vec::new()
        }
    };
    let player = Scope {
        subject: Some(FormId(super::PLAYER_REFERENCE)),
        ..Scope::default()
    };
    let can_choose = |number: u32| {
        let is_of_button = |after: &(String, u32)| after.0 == "ITXT" && after.1 == number;
        let list = (lists.iter()).find(|list| list.after.as_ref().is_some_and(is_of_button));
        list.is_none_or(|list| list.verdict(player, facts) != Verdict::False)
    };
    let buttons = (0u32..).zip(fields.all(b"ITXT"));
    let buttons = buttons.filter(|(number, _)| can_choose(*number));
    Some(Words {
        text: with_numbers(&text, numbers),
        is_window,
        buttons: buttons
            .filter_map(|(number, data)| Some((i32::try_from(number).ok()?, plain(data)))) // silent-ok: no record has that many.
            .collect(),
    })
}

/// Puts the numbers in the places of `%.0f` and the like, in their order.
fn with_numbers(text: &str, numbers: &[f64]) -> String {
    let mut numbers = numbers.iter();
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        if let Some(behind) = after.strip_prefix('%') {
            out.push('%');
            rest = behind;
            continue;
        }
        let end = after.find(|letter: char| !(letter.is_ascii_digit() || letter == '.'));
        let Some((form, 'f' | 'd' | 'i' | 'g')) =
            end.and_then(|end| Some((&after[..end], after[end..].chars().next()?)))
        else {
            out.push('%');
            rest = after;
            continue;
        };
        let places = form
            .split_once('.')
            .and_then(|(_, places)| places.parse().ok()); // silent-ok: without a number there are none.
        // silent-ok: a place without a number is 0, as the scripts give it.
        let number = numbers.next().copied().unwrap_or(0.0);
        out.push_str(&format!("{number:.*}", places.unwrap_or(0))); // silent-ok: as above.
        rest = &after[form.len() + 1..];
    }
    out.push_str(rest);
    out
}

impl WorldState {
    /// Shows a window. The script finds the answer under the number.
    fn asks(&mut self, text: String, buttons: Vec<(i32, String)>) -> u32 {
        self.questions += 1;
        let question = Question::new(self.questions, text, buttons);
        self.effects.push(Effect::Asks(question));
        self.questions
    }
}

pub(super) fn bind(lua: &Lua, runtime: &Table, parts: &HostParts) -> mlua::Result<()> {
    let (state, forms) = (parts.world.clone(), parts.forms.clone());
    let begin = lua.create_function(move |_, (target, numbers): (Table, Variadic<f64>)| {
        let message = form_of(&target)?;
        let words = forms.message(&state.borrow(), message, &numbers);
        let Some(words) = words else {
            return Ok(None);
        };
        let mut world = state.borrow_mut();
        if words.is_window {
            return Ok(Some(world.asks(words.text, words.buttons)));
        }
        world.effects.push(Effect::Notice(words.text));
        Ok(None)
    })?;
    runtime.set("begin_message", begin)?;
    let state = parts.world.clone();
    let answer = lua.create_function(move |_, question: u32| {
        Ok(state.borrow_mut().answers.remove(&question))
    })?;
    runtime.set("message_answer", answer)?;
    for (name, is_window) in [("MessageBox", true), ("Notification", false)] {
        let state = parts.world.clone();
        super::native(lua, runtime, "Debug", name, move |_, _, args| {
            let text = string_arg(args.first());
            let mut world = state.borrow_mut();
            if is_window {
                world.asks(text, Vec::new());
            } else {
                world.effects.push(Effect::Notice(text));
            }
            Ok(Value::Nil)
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_take_their_places() {
        let words = |text: &str| with_numbers(text, &[2.0, 0.5]);
        assert_eq!(words("%.0f of 10, %.1f left"), "2 of 10, 0.5 left");
        assert_eq!(words("50%% more"), "50% more");
        assert_eq!(words("100% sure"), "100% sure");
        assert_eq!(words("plain"), "plain");
        assert_eq!(words("%f %f %.0f"), "2 0 0");
    }

    #[test]
    fn every_question_has_its_own_number() {
        let mut world = WorldState::default();
        let one = world.asks("Pull it?".into(), vec![(0, "Yes".into())]);
        assert_ne!(one, world.asks("Pull it?".into(), Vec::new()));
        assert_eq!(world.effects.len(), 2);
    }
}
