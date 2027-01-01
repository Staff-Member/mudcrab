//! The objectives of quests on the screen: the text of an objective, and the notice that appears when
//! a script shows, completes or fails one. See `docs/specs/engine/quests.md`.

use bevy::prelude::*;
use condition_rules::{FormId, GameState};

use crate::conditions::{EngineFacts, Fields};

/// What stands for a name or a number that is not known (Creation Kit wiki, Text Replacement,
/// revision 24702, for an empty alias).
const NO_TEXT: &str = "[...]";

/// What a script did to an objective.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectiveChange {
    Shown,
    Completed,
    Failed,
}

/// The words for an objective.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectiveText {
    /// The name of the quest. Many quests that only work in the background have none.
    pub quest: Option<String>,
    pub objective: String,
}

/// An objective of a quest changed. The notice shows it.
#[derive(Message, Clone, Debug)]
pub struct ObjectiveNotice {
    /// Whether the words are an objective. Other messages have a place of their own.
    is_about_a_quest: bool,
    change: ObjectiveChange,
    text: ObjectiveText,
}

impl ObjectiveNotice {
    /// Words that belong to no quest.
    pub fn words(words: String) -> Self {
        let text = ObjectiveText {
            quest: None,
            objective: words,
        };
        Self {
            is_about_a_quest: false,
            ..Self::new(ObjectiveChange::Shown, text)
        }
    }

    pub fn new(change: ObjectiveChange, text: ObjectiveText) -> Self {
        Self {
            is_about_a_quest: true,
            change,
            text,
        }
    }

    pub fn change(&self) -> ObjectiveChange {
        self.change
    }

    pub fn objective(&self) -> &str {
        &self.text.objective
    }

    pub fn is_about_a_quest(&self) -> bool {
        self.is_about_a_quest
    }
}

/// The words for an objective, with the names and numbers of this moment. `None` when the quest has no
/// such objective, or one without a text.
pub fn objective_text(facts: &EngineFacts<'_>, quest: u32, number: i64) -> Option<ObjectiveText> {
    let fields = facts.fields(quest, "QUST")?;
    let words = objective_words(fields.tagged(), number)?;
    Some(ObjectiveText {
        quest: name(&fields),
        objective: fill_in(facts, quest, &words),
    })
}

/// Words that belong to a quest, with the names and numbers of this moment.
pub fn fill_in(facts: &EngineFacts<'_>, quest: u32, words: &str) -> String {
    if !words.contains('<') {
        return words.to_owned();
    }
    let fields = facts.fields(quest, "QUST");
    replace_tags(words, |tag, parameter| match tag {
        "alias" => alias_name(facts, fields.as_ref()?, quest, parameter),
        "global" => global_text(facts, fields.as_ref()?, parameter),
        _ => None,
    })
}

/// `NNAM` holds the text of the `QOBJ` before it. After the objectives the same tag means something
/// else.
fn objective_words<'a>(
    fields: impl Iterator<Item = (&'a [u8; 4], &'a [u8])>,
    number: i64,
) -> Option<String> {
    let mut in_objective = false;
    for (tag, data) in fields {
        match tag {
            b"QOBJ" => {
                in_objective = data
                    .first_chunk::<2>()
                    .is_some_and(|found| i64::from(u16::from_le_bytes(*found)) == number);
            }
            b"NNAM" if in_objective => return text(data),
            b"FNAM" | b"NNAM" | b"QSTA" | b"CTDA" | b"CIS1" | b"CIS2" => {}
            _ => in_objective = false,
        }
    }
    None
}

fn name(fields: &Fields) -> Option<String> {
    fields.find(b"FULL").and_then(text)
}

/// The text of a subrecord. `None` for an empty one.
fn text(data: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(data);
    let text = text.trim_end_matches('\0').trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Put text in the place of every `<Tag=Parameter>`. A tag that `find` does not know, with a subtag
/// for example, becomes [`NO_TEXT`].
fn replace_tags(words: &str, find: impl Fn(&str, &str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = words;
    while let Some((before, after)) = rest.split_once('<') {
        let Some((tag, behind)) = after.split_once('>') else {
            break;
        };
        out.push_str(before);
        let found = tag
            .split_once('=')
            .and_then(|(tag, parameter)| find(&tag.to_ascii_lowercase(), parameter));
        match found {
            Some(found) => out.push_str(&found),
            None => out.push_str(NO_TEXT),
        }
        rest = behind;
    }
    out.push_str(rest);
    out
}

/// The name of what fills an alias of a quest.
fn alias_name(facts: &EngineFacts<'_>, quest: &Fields, id: u32, alias: &str) -> Option<String> {
    let mut fields = quest.tagged();
    let (number, is_location) = loop {
        let (tag, data) = fields.next()?;
        if !matches!(tag, b"ALST" | b"ALLS") {
            continue;
        }
        let number = i32::from_le_bytes(*data.first_chunk::<4>()?);
        // The name of an alias follows its number.
        let (_, name) = fields
            .by_ref()
            .find(|(tag, _)| matches!(*tag, b"ALID" | b"ALED"))?;
        if text(name).is_some_and(|name| name.eq_ignore_ascii_case(alias)) {
            break (number, tag == b"ALLS");
        }
    };
    let display = fields
        .take_while(|(tag, _)| *tag != b"ALED")
        .find(|(tag, _)| *tag == b"ALDN");
    if is_location {
        let location = facts.alias_location(FormId(id), number)??;
        return name(&facts.fields(location.0, "LCTN")?);
    }
    // Creation Kit wiki, Quest Alias Tab (revision 26283): the title of a message can replace the name
    // of the reference in the alias.
    if let Some((_, message)) = display {
        if !facts.alias_is_filled(FormId(id), number)? {
            return None;
        }
        let message = u32::from_le_bytes(*message.first_chunk::<4>()?);
        return name(&facts.fields(message, "MESG")?).filter(|name| !name.contains('<'));
    }
    let reference = facts.alias_reference(FormId(id), number)??;
    name(&facts.name_fields(reference)?)
}

/// The value of a global in the list of the quest (`QTGL`). Whether the game rounds a fraction is
/// unverified.
fn global_text(facts: &EngineFacts<'_>, quest: &Fields, name: &str) -> Option<String> {
    let global = quest.all(b"QTGL").find_map(|data| {
        let global = u32::from_le_bytes(*data.first_chunk::<4>()?);
        let id = text(facts.fields(global, "GLOB")?.find(b"EDID")?)?;
        id.eq_ignore_ascii_case(name).then_some(global)
    })?;
    Some(facts.global_value(FormId(global))?.to_string())
}

/// Lets scripts tell of objectives. The HUD shows them.
pub struct ObjectivesPlugin;

impl Plugin for ObjectivesPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<ObjectiveNotice>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_get_their_text() {
        let find = |tag: &str, parameter: &str| match (tag, parameter) {
            ("alias", "Friend") => Some("Test Person".to_owned()),
            ("global", "Count") => Some("3".to_owned()),
            _ => None,
        };
        let replaced = |words| replace_tags(words, find);
        assert_eq!(
            replaced("Bring <Global=Count> stones to <Alias=Friend>"),
            "Bring 3 stones to Test Person"
        );
        assert_eq!(replaced("Ask <Alias=Nobody>"), "Ask [...]");
        assert_eq!(replaced("Ask <Alias.Race=Friend> now"), "Ask [...] now");
        assert_eq!(replaced("A < B"), "A < B");
        assert_eq!(replaced("Plain"), "Plain");
    }

    #[test]
    fn the_description_of_a_quest_is_not_an_objective() {
        let fields = [
            (*b"QOBJ", vec![10, 0]),
            (*b"FNAM", vec![0; 4]),
            (*b"NNAM", b"Find it\0".to_vec()),
            (*b"QSTA", vec![0; 8]),
            (*b"QOBJ", vec![20, 0]),
            (*b"FNAM", vec![0; 4]),
            (*b"ANAM", vec![1, 0, 0, 0]),
            (*b"NNAM", b"What the quest is about\0".to_vec()),
        ];
        let words = |number| {
            let tagged = fields.iter().map(|(tag, data)| (tag, data.as_slice()));
            objective_words(tagged, number)
        };
        assert_eq!(words(10).as_deref(), Some("Find it"));
        assert_eq!(words(20), None);
    }

    #[test]
    #[ignore = "needs a converted pack; set MUDCRAB_CONDITION_PACK"]
    fn measure_the_texts_of_a_real_pack() {
        let pack = std::env::var_os("MUDCRAB_CONDITION_PACK").expect("MUDCRAB_CONDITION_PACK");
        let connection = std::path::Path::new(&pack);
        let connection = std::rc::Rc::new(world_data::records::Records::open(connection).unwrap());
        let facts = EngineFacts::new(&connection, None, None);
        let quests = connection.of_type(*b"QUST").unwrap();
        let (mut whole, mut open, mut without) = (0, 0, 0);
        for quest in quests {
            let Some(fields) = facts.fields(quest, "QUST") else {
                continue;
            };
            for data in fields.all(b"QOBJ") {
                let number = i64::from(u16::from_le_bytes([data[0], data[1]]));
                match objective_text(&facts, quest, number) {
                    Some(text) if text.objective.contains(NO_TEXT) => open += 1,
                    Some(_) => whole += 1,
                    None => without += 1,
                }
            }
        }
        println!("texts: whole {whole}, with an unknown name {open}, none {without}");
    }
}
