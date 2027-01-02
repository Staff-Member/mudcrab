//! What people say. Each sentence of the dialogue is a file, and they follow one another.
//!
//! STAND-IN(#891): only conversations and greetings are spoken, and who talks with the player is as loud wherever they
//! stand. The lips do not move, and the words on the screen do not wait for the voice.

use super::{Files, Library, Voice};
use bevy::{
    audio::{PlaybackMode, SpatialScale, Volume},
    prelude::*,
};
use color_eyre::eyre::{Result, eyre};
use game_files::sounds::Output;
use std::collections::{HashMap, VecDeque};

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

/// From where on a voice gets quieter, and from where on nobody hears it.
///
/// STAND-IN(#1321): this engine's own choice; the game has its own for voices.
const REACH: (f32, f32) = (200.0, 2000.0);

/// Somebody speaks. What they said before stops.
#[derive(Message, Debug, Clone)]
pub struct Says {
    speaker: u32,
    sentences: Vec<Sentence>,
    at: Option<Vec3>,
}

impl Says {
    /// `at` is where they stand. Without a place they are heard everywhere.
    pub fn new(speaker: u32, sentences: Vec<Sentence>, at: Option<Vec3>) -> Self {
        Self {
            speaker,
            sentences,
            at,
        }
    }
}

/// Somebody has said all their sentences.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spoke(pub u32);

/// The sentences that are still to come, and the one that is heard, for each speaker.
#[derive(Resource, Default)]
pub(super) struct Speech(HashMap<u32, Words>);

struct Words {
    next: VecDeque<String>,
    now: Option<Entity>,
    at: Option<Vec3>,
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
    (mut says, mut spoke): (MessageReader<Says>, MessageWriter<Spoke>),
    mut speech: ResMut<Speech>,
    mut files: ResMut<Files>,
    library: Res<Library>,
    voices: Query<(), With<Voice>>,
) {
    for wanted in says.read() {
        let names = wanted.sentences.iter();
        let names = names.filter_map(|it| it.file(&library.plugins));
        let words = Words {
            next: names.collect(),
            now: None,
            at: wanted.at,
        };
        let before = speech.0.insert(wanted.speaker, words);
        if let Some(old) = before.and_then(|before| before.now)
            && voices.contains(old)
        {
            commands.entity(old).despawn();
        }
    }
    speech.0.retain(|speaker, words| {
        if words.now.is_some_and(|now| voices.contains(now)) {
            return true;
        }
        words.now = None;
        let Some(name) = words.next.front() else {
            spoke.write(Spoke(*speaker));
            return false;
        };
        let Some(file) = files.get(name) else {
            return true;
        };
        let name = words.next.pop_front();
        if let Some(file) = file {
            debug!("somebody says {name:?}");
            words.now = Some(utter(&mut commands, &library, file, words.at));
        }
        true
    });
}

/// Lets a sentence be heard.
fn utter(
    commands: &mut Commands,
    library: &Library,
    file: Handle<AudioSource>,
    at: Option<Vec3>,
) -> Entity {
    let voice = Voice {
        sound: 0,
        source: None,
        at,
        output: match at {
            Some(_) => Output {
                reach: Some(REACH),
                curve: [100, 50, 20, 5, 0],
            },
            None => Output {
                reach: None,
                curve: [100; 5],
            },
        },
        loudness: library.sounds.group_loudness(GROUP),
        asked: 1.0,
        fade: 1.0,
        ends: false,
    };
    let settings = PlaybackSettings {
        mode: PlaybackMode::Despawn,
        volume: Volume::Linear(0.0),
        spatial: at.is_some(),
        spatial_scale: Some(SpatialScale::new(super::NEAR)),
        ..PlaybackSettings::ONCE
    };
    let sound = (
        Name::new("Spoken sentence"),
        voice,
        AudioPlayer::new(file),
        settings,
        super::stand(at),
    );
    commands.spawn(sound).id()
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
