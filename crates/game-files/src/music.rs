//! Skyrim's music: lists of pieces (`MUSC`) and the pieces themselves (`MUST`).
//!
//! The layouts are the public ones of the modding community (UESP, xEdit).

use crate::{
    plugin::{Record, fields},
    sounds::{Condition, all_hold, settle, sound_key, text},
};
use color_eyre::eyre::Result;
use std::collections::HashMap;

const SINGLE: u32 = 0x6ED7_E048;
const PALETTE: u32 = 0x23F6_78C3;
const SILENCE: u32 = 0xA1A9_C4D5;

/// What a piece of music is.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    /// A file, spelled as [`sound_key`] spells it.
    File(String),
    /// Short pieces out of which one of this many seconds is made.
    Palette { pieces: Vec<u32>, seconds: f32 },
    /// Nothing for this many seconds.
    Silence(f32),
}

#[derive(Debug, Clone, PartialEq)]
struct Track {
    piece: Piece,
    conditions: Vec<Condition>,
}

/// The music of a kind of place or moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Playlist {
    flags: u32,
    /// Seconds in which it gives way to another one.
    pub fade: f32,
    pub tracks: Vec<u32>,
}

impl Playlist {
    /// It plays one piece and then falls silent.
    pub fn plays_once(&self) -> bool {
        self.flags & 1 != 0
    }

    /// It starts at once instead of fading.
    pub fn is_abrupt(&self) -> bool {
        self.flags & 2 != 0
    }

    /// Its pieces come in their order instead of by chance.
    pub fn keeps_order(&self) -> bool {
        self.flags & 8 != 0
    }
}

/// Everything that the plugins say about music.
#[derive(Debug, Default)]
pub struct Music {
    playlists: HashMap<u32, Playlist>,
    tracks: HashMap<u32, Track>,
}

impl Music {
    /// The kinds of records that [`Self::read`] takes.
    pub const KINDS: [[u8; 4]; 2] = [*b"MUSC", *b"MUST"];

    /// Reads one record. Other kinds change nothing.
    pub fn read(&mut self, id: u32, record: &Record<'_>) -> Result<()> {
        let body = record.body()?;
        let links = |data: &[u8]| -> Vec<u32> {
            let words = data.as_chunks::<4>().0.iter();
            let words = words.map(|word| u32::from_le_bytes(*word));
            let links = words.filter(|id| *id != 0);
            links.map(|id| record.form(id)).collect()
        };
        let word = |data: &[u8]| data.first_chunk().map(|word| u32::from_le_bytes(*word));
        let float = |data: &[u8]| {
            let value = data.first_chunk().map(|word| f32::from_le_bytes(*word));
            value.filter(|value| value.is_finite() && *value > 0.0)
        };
        match &record.kind {
            b"MUSC" => {
                let mut list = Playlist::default();
                for field in fields(&body) {
                    let (kind, data) = field?;
                    match &kind {
                        b"FNAM" => list.flags = word(data).unwrap_or(0),
                        b"WNAM" => list.fade = float(data).unwrap_or(0.0),
                        b"TNAM" => list.tracks = links(data),
                        _ => {}
                    }
                }
                self.playlists.insert(id, list);
            }
            b"MUST" => {
                let (mut kind_of, mut file, mut seconds) = (None, None, 0.0);
                let (mut pieces, mut conditions) = (Vec::new(), Vec::new());
                for field in fields(&body) {
                    let (kind, data) = field?;
                    match &kind {
                        b"CNAM" => kind_of = word(data),
                        b"ANAM" => file = sound_key(&text(data)),
                        b"FLTV" => seconds = float(data).unwrap_or(0.0),
                        b"SNAM" => pieces = links(data),
                        b"CTDA" => conditions.extend(Condition::read(data, |id| record.form(id))),
                        _ => {}
                    }
                }
                let piece = match (kind_of, file) {
                    (Some(SINGLE), Some(file)) => Piece::File(file),
                    (Some(PALETTE), _) => Piece::Palette { pieces, seconds },
                    (Some(SILENCE), _) => Piece::Silence(seconds),
                    _ => return Ok(()),
                };
                self.tracks.insert(id, Track { piece, conditions });
            }
            _ => {}
        }
        Ok(())
    }

    /// Gives the conditions the values of the globals they compare with.
    pub fn settle(&mut self, globals: &HashMap<u32, f32>) {
        for track in self.tracks.values_mut() {
            settle(&mut track.conditions, globals);
        }
    }

    pub fn playlist(&self, id: u32) -> Option<&Playlist> {
        self.playlists.get(&id)
    }

    pub fn piece(&self, id: u32) -> Option<&Piece> {
        self.tracks.get(&id).map(|track| &track.piece)
    }

    /// The pieces of a list that may be played now. `value` is as in
    /// [`Sound::may_play`](crate::sounds::Sound::may_play).
    pub fn playable(&self, tracks: &[u32], value: impl Fn(u16) -> Option<f32>) -> Vec<u32> {
        let may = |id: &u32| {
            let track = self.tracks.get(id);
            track.is_some_and(|track| all_hold(&track.conditions, &value))
        };
        tracks.iter().copied().filter(may).collect()
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }
}

/// The names under which a piece can be in the game's files. The game asks for `.wav` first, so a
/// mod's comes before the `.xwm` that the game ships.
pub fn file_names(key: &str) -> [String; 2] {
    let stem = key.strip_suffix(".wav").unwrap_or(key);
    let stem = stem.strip_suffix(".xwm").unwrap_or(stem);
    [format!("{stem}.wav"), format!("{stem}.xwm")]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_piece_is_found_in_both_formats() {
        let names = ["music/a.wav".to_owned(), "music/a.xwm".to_owned()];
        assert_eq!(file_names("music/a.wav"), names);
        assert_eq!(file_names("music/a.xwm"), names);
    }

    #[test]
    fn only_pieces_whose_conditions_hold_are_played() {
        // Function 18 is the hour: from 5 on, and before 5.
        let condition = |comparison: u8| {
            let mut data = [0; 32];
            data[0] = comparison << 5;
            data[4..8].copy_from_slice(&5.0_f32.to_le_bytes());
            data[8] = 18;
            Condition::read(&data, |id| id).unwrap()
        };
        let track = |conditions| Track {
            piece: Piece::Silence(1.0),
            conditions,
        };
        let music = Music {
            tracks: HashMap::from([
                (1, track(vec![condition(3)])),
                (2, track(vec![condition(4)])),
                (3, track(Vec::new())),
            ]),
            ..Music::default()
        };
        let at = |hour: f32| music.playable(&[1, 2, 3, 4], |id| (id == 18).then_some(hour));
        assert_eq!(at(12.0), [1, 3]);
        assert_eq!(at(2.0), [2, 3]);
    }
}
