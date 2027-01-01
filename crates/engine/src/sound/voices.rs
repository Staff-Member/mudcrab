//! What people say. Each sentence of the dialogue is a file, and they follow one another.
//!
//! STAND-IN(#891): only the lines of conversations are spoken, as loud wherever the speaker
//! stands. The lips do not move, and the words on the screen do not wait for the voice.

use super::{Files, Library, Voice};
use bevy::{
    audio::{PlaybackMode, Volume},
    prelude::*,
};
use color_eyre::eyre::{Result, eyre};
use game_files::sounds::Output;
use std::collections::VecDeque;

/// Letters of the quest and the topic in the name of a file, and those of a quest that is cut.
const LETTERS: usize = 25;
const QUEST_LETTERS: usize = 10;
const GROUP: &str = "AudioCategoryVOC";

/// A sentence, as the files of the game are named after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sentence {
    /// The names of the voice, the quest and the topic.
    voice: String,
    quest: String,
    topic: String,
    /// The line, and the number of the sentence in it.
    line: u32,
    number: u8,
}

impl Sentence {
    /// A sentence of a line, by the names of its voice, its quest and its topic.
    pub fn new([voice, quest, topic]: [&str; 3], line: u32, number: u8) -> Self {
        Self {
            voice: voice.to_owned(),
            quest: quest.to_owned(),
            topic: topic.to_owned(),
            line,
            number,
        }
    }

    /// The file, below the plugin that brings the line.
    fn file(&self, plugins: &[String]) -> Option<String> {
        let plugin = plugins.get((self.line >> 24) as usize)?;
        let cut = |text: &str, most: usize| text.chars().take(most).collect::<String>();
        let (mut quest, mut topic) = (self.quest.clone(), self.topic.clone());
        if quest.chars().count() + topic.chars().count() > LETTERS {
            quest = cut(&quest, QUEST_LETTERS);
            topic = cut(&topic, LETTERS - quest.chars().count());
        }
        let (voice, line, number) = (&self.voice, self.line & 0x00FF_FFFF, self.number);
        let name = format!("sound/voice/{plugin}/{voice}/{quest}_{topic}_{line:08x}_{number}.fuz");
        Some(name.to_lowercase())
    }
}

/// Somebody speaks. What was said before stops.
#[derive(Message, Debug, Clone)]
pub struct Says(pub Vec<Sentence>);

/// The sentences that are still to come, and the one that is heard.
#[derive(Resource, Default)]
pub(super) struct Speech {
    next: VecDeque<String>,
    now: Option<Entity>,
}

/// Takes the sound out of a file that also holds the movements of the lips.
pub(super) fn unpack(file: &[u8]) -> Result<Vec<u8>> {
    let lips = file.get(8..12).and_then(|bytes| bytes.first_chunk());
    let lips = lips.ok_or_else(|| eyre!("it is too short"))?;
    let start = 12 + u32::from_le_bytes(*lips) as usize;
    let sound = file.get(start..).ok_or_else(|| eyre!("it is cut off"))?;
    super::xwma::to_wave(sound.to_vec())
}

pub(super) fn talk(
    mut commands: Commands,
    mut says: MessageReader<Says>,
    mut speech: ResMut<Speech>,
    mut files: ResMut<Files>,
    library: Res<Library>,
    voices: Query<(), With<Voice>>,
) {
    if let Some(Says(sentences)) = says.read().last() {
        if let Some(old) = speech.now.take()
            && voices.contains(old)
        {
            commands.entity(old).despawn();
        }
        let names = sentences.iter().filter_map(|it| it.file(&library.plugins));
        speech.next = names.collect();
    }
    if speech.now.is_some_and(|now| voices.contains(now)) {
        return;
    }
    speech.now = None;
    let Some(file) = speech.next.front().and_then(|name| files.get(name)) else {
        return;
    };
    let name = speech.next.pop_front();
    let Some(file) = file else { return };
    debug!("somebody says {name:?}");
    let voice = Voice {
        sound: 0,
        source: None,
        at: None,
        output: Output {
            reach: None,
            curve: [100; 5],
        },
        loudness: library.sounds.group_loudness(GROUP),
        asked: 1.0,
        fade: 1.0,
        ends: false,
    };
    let settings = PlaybackSettings {
        mode: PlaybackMode::Despawn,
        volume: Volume::Linear(0.0),
        ..PlaybackSettings::ONCE
    };
    let sound = (
        Name::new("Spoken sentence"),
        voice,
        AudioPlayer::new(file),
        settings,
    );
    speech.now = Some(commands.spawn(sound).id());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(quest: &str, topic: &str) -> Option<String> {
        let sentence = Sentence::new(["FemaleNord", quest, topic], 0x0003_30AB, 1);
        sentence.file(&["Skyrim.esm".to_owned()])
    }

    #[test]
    fn a_sentence_names_its_file() {
        let file = |name: &str| Some(format!("sound/voice/skyrim.esm/femalenord/{name}"));
        assert_eq!(
            name("DialogueGeneric", ""),
            file("dialoguegeneric__000330ab_1.fuz")
        );
        assert_eq!(
            name("DialogueGeneric", "DialogueGenericSharedInfo"),
            file("dialoguege_dialoguegeneric_000330ab_1.fuz")
        );
        // A short quest leaves its letters to the topic.
        assert_eq!(
            name("DA05", "DA05SindingGhostIDidIt"),
            file("da05_da05sindingghostididi_000330ab_1.fuz")
        );
    }

    #[test]
    fn a_damaged_file_is_an_error() {
        assert!(unpack(b"FUZE").is_err());
        assert!(unpack(b"FUZE\x01\0\0\0\xFF\0\0\0").is_err());
    }
}
