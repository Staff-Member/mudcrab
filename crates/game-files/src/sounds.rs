//! Skyrim's sounds: what its records say about them, and their files in the archives.
//!
//! The layouts are the public ones of the modding community (UESP, xEdit).

use crate::{
    plugin::{Record, fields},
    textures::{GameTextures, TextureSources, loose_files},
};
use color_eyre::eyre::{Result, WrapErr, eyre};
use std::{collections::HashMap, fs, path::PathBuf};

/// A sound that the game can play (`SNDR`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sound {
    /// One of them is played. Spelled as [`sound_key`] spells them.
    pub files: Vec<String>,
    pub loops: bool,
    /// Form IDs of the category and of the way it is heard.
    pub category: Option<u32>,
    pub output: Option<u32>,
    /// How much faster it is played, and by how much that may vary, in percent.
    pub shift: i8,
    pub shift_range: i8,
    /// How much quieter it is, and by how much that may vary, in decibels.
    pub quieter: f32,
    pub quieter_range: f32,
    /// When it may be played.
    pub conditions: Vec<Condition>,
}

/// One condition of a sound (`CTDA`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Condition {
    /// The number of the function that gives the value to compare.
    pub function: u16,
    pub value: Against,
    comparison: u8,
    /// It and the next condition are two ways to the same end.
    or_next: bool,
}

/// What the value of a condition is compared with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Against {
    Number(f32),
    /// The value of a global (`GLOB`), until [`settle`] replaces it.
    Global(u32),
}

impl Condition {
    /// The bit of the first byte that makes the number the form of a global.
    const USES_GLOBAL: u8 = 0x04;

    /// `form` makes a form ID of the record one of the whole load order.
    pub(crate) fn read(data: &[u8], form: impl Fn(u32) -> u32) -> Option<Self> {
        let number = *data.get(4..)?.first_chunk()?;
        let value = if data.first()? & Self::USES_GLOBAL == 0 {
            Against::Number(f32::from_le_bytes(number))
        } else {
            Against::Global(form(u32::from_le_bytes(number)))
        };
        Some(Self {
            function: u16::from_le_bytes(*data.get(8..)?.first_chunk()?),
            value,
            comparison: data.first()? >> 5,
            or_next: data.first()? & 1 != 0,
        })
    }

    /// A global that no plugin has is unknown, and a condition on the unknown is taken as met.
    fn holds(&self, value: f32) -> bool {
        let Against::Number(other) = self.value else {
            return true;
        };
        match self.comparison {
            0 => value == other,
            1 => value != other,
            2 => value > other,
            3 => value >= other,
            4 => value < other,
            _ => value <= other,
        }
    }
}

/// Gives conditions the values that the globals start with.
pub(crate) fn settle(conditions: &mut [Condition], globals: &HashMap<u32, f32>) {
    for condition in conditions {
        if let Against::Global(id) = condition.value
            && let Some(value) = globals.get(&id)
        {
            condition.value = Against::Number(*value);
        }
    }
}

impl Sound {
    /// Whether it may be played. `value` gives the value of a function, or `None` for one that it
    /// does not know: such a condition is taken as met.
    pub fn may_play(&self, value: impl Fn(u16) -> Option<f32>) -> bool {
        all_hold(&self.conditions, value)
    }
}

/// Whether conditions hold together. Those that are two ways to the same end need only one.
pub(crate) fn all_hold(conditions: &[Condition], value: impl Fn(u16) -> Option<f32>) -> bool {
    let mut met = false;
    for condition in conditions {
        met |= value(condition.function).is_none_or(|value| condition.holds(value));
        if !condition.or_next {
            if !met {
                return false;
            }
            met = false;
        }
    }
    true
}

/// How a sound is heard over a distance (`SOPM`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Output {
    /// The distances up to which it is loudest and from which on it is silent. `None` for a
    /// sound that is as loud everywhere.
    pub reach: Option<(f32, f32)>,
    /// The loudness in percent at five places from the one distance to the other.
    pub curve: [u8; 5],
}

impl Output {
    /// How loud it is from 0 to 1.
    pub fn loudness(&self, distance: f32) -> f32 {
        let Some((near, far)) = self.reach else {
            return 1.0;
        };
        if distance >= far {
            return 0.0;
        }
        let curve = self.curve.map(|percent| f32::from(percent) / 100.0);
        let at = ((distance - near) / (far - near)).clamp(0.0, 1.0) * 4.0;
        let (mut before, mut left) = (curve[0], at);
        for next in &curve[1..] {
            if left <= 1.0 {
                return before + (next - before) * left;
            }
            (before, left) = (*next, left - 1.0);
        }
        before
    }
}

/// A group of sounds that share a loudness (`SNCT`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Category {
    pub parent: Option<u32>,
    /// From 0 to 1.
    pub loudness: f32,
}

/// Everything that the plugins say about sounds.
#[derive(Debug, Default)]
pub struct Sounds {
    sounds: HashMap<u32, Sound>,
    /// Sounds that can be placed in the world, and what each plays (`SOUN`).
    markers: HashMap<u32, u32>,
    outputs: HashMap<u32, Output>,
    categories: HashMap<u32, Category>,
    /// Sounds by their names in lowercase, as animations name them.
    names: HashMap<String, u32>,
    /// The same for categories.
    groups: HashMap<String, u32>,
}

impl Sounds {
    /// The kinds of records that [`Self::read`] takes.
    pub const KINDS: [[u8; 4]; 4] = [*b"SNDR", *b"SOUN", *b"SOPM", *b"SNCT"];

    /// Reads one record. Other kinds change nothing.
    pub fn read(&mut self, id: u32, record: &Record<'_>) -> Result<()> {
        let body = record.body()?;
        let link = |data: &[u8]| {
            let id = u32::from_le_bytes(*data.first_chunk()?);
            (id != 0).then(|| record.form(id))
        };
        match &record.kind {
            b"SNDR" => {
                let mut sound = Sound::default();
                // Records before form version 35 have their flags in `FNAM`.
                let mut has_new_flags = false;
                for field in fields(&body) {
                    let (kind, data) = field?;
                    match &kind {
                        b"EDID" => {
                            self.names.insert(text(data).to_lowercase(), id);
                        }
                        b"ANAM" => sound.files.extend(sound_key(&text(data))),
                        b"GNAM" => sound.category = link(data),
                        b"ONAM" => sound.output = link(data),
                        b"LNAM" => {
                            sound.loops = data.get(1).is_some_and(|flags| flags & 8 != 0);
                            has_new_flags = true;
                        }
                        b"FNAM" if !has_new_flags => {
                            sound.loops = data.first().is_some_and(|flags| flags & 0x10 != 0);
                        }
                        b"CTDA" => {
                            let read = Condition::read(data, |id| record.form(id));
                            sound.conditions.extend(read);
                        }
                        b"BNAM" => {
                            let [shift, range, _, quieter_range, low, high] =
                                *data.first_chunk().ok_or_else(|| eyre!("a short BNAM"))?;
                            sound.shift = shift.cast_signed();
                            sound.shift_range = range.cast_signed();
                            sound.quieter_range = f32::from(quieter_range);
                            sound.quieter = f32::from(u16::from_le_bytes([low, high])) / 100.0;
                        }
                        _ => {}
                    }
                }
                self.sounds.insert(id, sound);
            }
            b"SOUN" => {
                for field in fields(&body) {
                    if let (kind, data) = field?
                        && kind == *b"SDSC"
                        && let Some(plays) = link(data)
                    {
                        self.markers.insert(id, plays);
                    }
                }
            }
            b"SOPM" => {
                // Records before form version 35 have their flags in `FNAM`.
                let (mut fades, mut old_fades) = (None, None);
                let (mut reach, mut curve) = (None, [100; 5]);
                for field in fields(&body) {
                    match field? {
                        (kind, data) if kind == *b"NAM1" => {
                            fades = data.first().map(|flags| flags & 1 != 0);
                        }
                        (kind, data) if kind == *b"FNAM" => {
                            old_fades = data.first().map(|flags| flags & 1 != 0);
                        }
                        (kind, data) if kind == *b"ANAM" => {
                            let float = |at: usize| {
                                let bytes = data.get(at..)?.first_chunk()?;
                                Some(f32::from_le_bytes(*bytes)).filter(|n| n.is_finite())
                            };
                            reach = float(4).zip(float(8)).filter(|(near, far)| far > near);
                            if let Some(given) = data.get(12..).and_then(|data| data.first_chunk())
                            {
                                curve = *given;
                            }
                        }
                        _ => {}
                    }
                }
                let reach = reach.filter(|_| fades.or(old_fades) == Some(true));
                self.outputs.insert(id, Output { reach, curve });
            }
            b"SNCT" => {
                let (mut parent, mut loudness) = (None, 1.0);
                for field in fields(&body) {
                    match field? {
                        (kind, data) if kind == *b"EDID" => {
                            self.groups.insert(text(data).to_lowercase(), id);
                        }
                        (kind, data) if kind == *b"PNAM" => parent = link(data),
                        (kind, data) if kind == *b"VNAM" => {
                            if let Some(value) = data.first_chunk() {
                                loudness = f32::from(u16::from_le_bytes(*value)) / 65535.0;
                            }
                        }
                        _ => {}
                    }
                }
                self.categories.insert(id, Category { parent, loudness });
            }
            _ => {}
        }
        Ok(())
    }

    /// Gives the conditions the values of the globals they compare with.
    pub fn settle(&mut self, globals: &HashMap<u32, f32>) {
        for sound in self.sounds.values_mut() {
            settle(&mut sound.conditions, globals);
        }
    }

    /// A sound by its own record or by a placed one's.
    pub fn sound(&self, id: u32) -> Option<&Sound> {
        let id = self.markers.get(&id).unwrap_or(&id);
        self.sounds.get(id)
    }

    /// The sound with a name, whatever its case.
    pub fn named(&self, name: &str) -> Option<u32> {
        self.names.get(&name.to_lowercase()).copied()
    }

    /// How a sound is heard. One that does not say is as loud everywhere.
    pub fn output(&self, sound: &Sound) -> Output {
        let named = sound.output.and_then(|id| self.outputs.get(&id));
        named.copied().unwrap_or(Output {
            reach: None,
            curve: [100; 5],
        })
    }

    /// The loudness that a sound has from its own record and its categories, from 0 to 1.
    pub fn loudness(&self, sound: &Sound) -> f32 {
        10.0_f32.powf(-sound.quieter / 20.0) * self.loudness_of_group(sound.category)
    }

    /// The loudness of a category by its name, whatever its case. One that is not known is as loud
    /// as it can be.
    pub fn group_loudness(&self, name: &str) -> f32 {
        self.loudness_of_group(self.groups.get(&name.to_lowercase()).copied())
    }

    fn loudness_of_group(&self, mut group: Option<u32>) -> f32 {
        let mut loudness = 1.0;
        // A circle of categories must not hang the game.
        for _ in 0..8 {
            let Some(category) = group.and_then(|id| self.categories.get(&id)) else {
                break;
            };
            loudness *= category.loudness;
            group = category.parent;
        }
        loudness
    }

    pub fn len(&self) -> usize {
        self.sounds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sounds.is_empty()
    }
}

pub(crate) fn text(data: &[u8]) -> String {
    let data = data.strip_suffix(&[0]).unwrap_or(data);
    String::from_utf8_lossy(data).into_owned()
}

/// The one spelling of a sound's name: lowercase, forward slashes, below `sound/` or `music/`.
/// `None` for any other file.
pub fn sound_key(name: &str) -> Option<String> {
    let name = name.to_lowercase().replace('\\', "/");
    let name = name.trim_start_matches('/');
    let name = name.strip_prefix("data/").unwrap_or(name);
    let known = name.starts_with("sound/") || name.starts_with("music/");
    let safe = !name
        .split('/')
        .any(|part| part == ".." || part.contains(':'));
    (known && safe).then(|| name.to_owned())
}

/// The sound files in the game's archives and its `Data` folder, readable from any thread.
pub struct SoundFiles {
    archived: GameTextures,
    /// The files in the `Data` folder, by their keys. Not every system takes lower for upper case.
    loose: HashMap<String, PathBuf>,
}

impl SoundFiles {
    /// Reads the name tables of the archives. No sound is read yet.
    pub fn open(sources: &TextureSources) -> Result<Self> {
        let sources = TextureSources {
            loose: Vec::new(),
            ..sources.clone()
        };
        let loose = match &sources.data {
            Some(data) => loose_files(data, &["sound", "music"], sound_key)?,
            None => Vec::new(),
        };
        Ok(Self {
            archived: GameTextures::open_named(&sources, sound_key)?,
            loose: loose.into_iter().collect(),
        })
    }

    /// The file with a name that [`sound_key`] gave. `None` when no archive has it.
    pub fn read(&self, key: &str) -> Option<Result<Vec<u8>>> {
        // A loose file replaces an archived one.
        if let Some(loose) = self.loose.get(key) {
            return Some(fs::read(loose).wrap_err_with(|| format!("cannot read {key}")));
        }
        self.archived.read(key)
    }

    /// Why each archive that was left out could not be read.
    pub fn unreadable(&self) -> &[String] {
        self.archived.unreadable()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dummy_content::{Entry, bsa as fixture};

    #[test]
    fn sounds_have_one_spelling() {
        let key = |name| sound_key(name);
        assert_eq!(
            key("Data\\Sound\\FX\\AMB\\Rain.wav").as_deref(),
            Some("sound/fx/amb/rain.wav")
        );
        assert_eq!(key("music\\Town.XWM").as_deref(), Some("music/town.xwm"));
        assert_eq!(key("textures\\sky.dds"), None);
        assert_eq!(key("sound\\..\\..\\secret.wav"), None);
    }

    #[test]
    fn a_sound_fades_along_its_curve() {
        let output = Output {
            reach: Some((100.0, 500.0)),
            curve: [100, 50, 20, 5, 0],
        };
        let heard = [0.0, 100.0, 150.0, 200.0, 250.0, 400.0, 499.99, 500.0, 900.0]
            .map(|distance| (output.loudness(distance) * 1000.0).round());
        assert_eq!(
            heard,
            [1000.0, 1000.0, 750.0, 500.0, 350.0, 50.0, 0.0, 0.0, 0.0]
        );
        let everywhere = Output {
            reach: None,
            curve: [0; 5],
        };
        assert_eq!(everywhere.loudness(1.0e6), 1.0);
    }

    #[test]
    fn a_sound_waits_for_its_hour() {
        // The hour (function 18) is at least 20 or below 5, and the place is not inside (300).
        let condition = |flags: u8, value: f32, function: u16| {
            let mut data = vec![flags, 0, 0, 0];
            data.extend(value.to_le_bytes());
            data.extend(function.to_le_bytes());
            data.resize(32, 0);
            Condition::read(&data, |id| id).unwrap()
        };
        let sound = Sound {
            conditions: vec![
                condition(3 << 5 | 1, 20.0, 18),
                condition(4 << 5, 5.0, 18),
                condition(0, 0.0, 300),
            ],
            ..Sound::default()
        };
        let plays = |hour: f32, inside: f32| {
            sound.may_play(|function| match function {
                18 => Some(hour),
                300 => Some(inside),
                _ => None,
            })
        };
        assert!(plays(21.0, 0.0) && plays(3.0, 0.0));
        assert!(!plays(12.0, 0.0) && !plays(21.0, 1.0));
        assert!(sound.may_play(|_| None));
    }

    #[test]
    fn a_condition_can_compare_with_a_global() {
        let mut data = vec![3 << 5 | 4, 0, 0, 0];
        data.extend(7_u32.to_le_bytes());
        data.extend(18_u16.to_le_bytes());
        data.resize(32, 0);
        let mut conditions = [Condition::read(&data, |id| id + 1).unwrap()];
        assert_eq!(conditions[0].value, Against::Global(8));
        // One that is not known stands in nobody's way.
        settle(&mut conditions, &HashMap::new());
        assert!(all_hold(&conditions, |_| Some(12.0)));
        settle(&mut conditions, &HashMap::from([(8, 20.0)]));
        assert!(!all_hold(&conditions, |_| Some(12.0)));
        assert!(all_hold(&conditions, |_| Some(21.0)));
    }

    #[test]
    fn categories_multiply_and_a_circle_ends() {
        let mut sounds = Sounds::default();
        let category = |parent, loudness| Category { parent, loudness };
        sounds.categories.insert(1, category(Some(2), 0.5));
        sounds.categories.insert(2, category(None, 0.5));
        sounds.categories.insert(3, category(Some(3), 1.0));
        let mut sound = Sound {
            category: Some(1),
            quieter: 20.0,
            ..Sound::default()
        };
        assert!((sounds.loudness(&sound) - 0.025).abs() < 1e-6);
        sound.category = Some(3);
        assert!((sounds.loudness(&sound) - 0.1).abs() < 1e-6);
    }

    #[test]
    fn a_loose_sound_replaces_an_archived_one() {
        let data = tempfile::tempdir().unwrap();
        let entries = [
            Entry::new("sound/fx/a.wav", b"old a"),
            Entry::new("sound/fx/b.wav", b"old b"),
            Entry::new("textures/c.dds", b"c"),
            Entry::new("music/d.xwm", b"old d"),
        ];
        let archive = data.path().join("Game.bsa");
        let bytes = fixture::v105(&entries, fixture::Compression::Lz4).unwrap();
        fs::write(&archive, bytes).unwrap();
        fs::create_dir_all(data.path().join("Sound/FX")).unwrap();
        fs::write(data.path().join("Sound/FX/B.wav"), b"new b").unwrap();
        fs::create_dir_all(data.path().join("Music")).unwrap();
        fs::write(data.path().join("Music/D.wav"), b"new d").unwrap();
        let files = SoundFiles::open(&TextureSources {
            archives: vec![archive],
            loose: Vec::new(),
            data: Some(data.path().to_owned()),
        })
        .unwrap();
        let read = |key: &str| files.read(key).map(|file| file.unwrap());
        // The same for a piece of music that the archive has in the other format.
        let piece = crate::music::file_names("music/d.xwm");
        assert_eq!(piece.iter().find_map(|name| read(name)).unwrap(), b"new d");
        assert_eq!(read("sound/fx/a.wav").unwrap(), b"old a");
        assert_eq!(read("sound/fx/b.wav").unwrap(), b"new b");
        assert!(read("textures/c.dds").is_none() && read("sound/fx/d.wav").is_none());
    }
}
