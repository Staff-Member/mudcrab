//! Plants, nests and dead fish, from which one thing can be picked.

use crate::item::{long, text};
use shared::leveled::{Draw, LeveledList};

/// A `FLOR` or a `TREE` record that gives something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plant {
    pub name: String,
    /// What the key does, where the record has words of its own.
    pub action: Option<String>,
    /// A thing or a levelled list.
    gives: u32,
    pub sound: Option<u32>,
}

impl Plant {
    /// `None` for a plant that gives nothing.
    pub fn read<'a>(fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) -> Option<Self> {
        let (mut name, mut action, mut gives, mut sound) = (String::new(), None, None, None);
        for (tag, data) in fields {
            match tag {
                b"FULL" => name = text(data),
                b"RNAM" => action = Some(text(data)).filter(|words| !words.is_empty()),
                b"PFIG" => gives = long(data, 0).filter(|form| *form != 0),
                b"SNAM" => sound = long(data, 0).filter(|sound| *sound != 0),
                _ => {}
            }
        }
        Some(Self {
            name,
            action,
            gives: gives?,
            sound,
        })
    }

    /// What one gets from it. `seed` decides among the things of a list, as for a container.
    ///
    /// STAND-IN(#563): the chances that the record gives for each season are not used. They are 100
    /// for nearly all plants.
    pub fn pick(
        &self,
        seed: u32,
        level: u16,
        lists: impl Fn(u32) -> Option<LeveledList>,
    ) -> Vec<(u32, u32)> {
        if lists(self.gives).is_some() {
            Draw::new(seed, level, lists).stacks(self.gives, 1)
        } else {
            vec![(self.gives, 1)]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plant_gives_its_thing_or_one_of_its_list() {
        let form = |id: u32| id.to_le_bytes();
        let read = |gives: u32| {
            let (gives, sound) = (form(gives), form(5));
            let fields: [(&[u8], &[u8]); 4] = [
                (b"FULL", b"Nest\0"),
                (b"RNAM", b"Harvest\0"),
                (b"PFIG", &gives),
                (b"SNAM", &sound),
            ];
            Plant::read(fields)
        };
        let entry = [form(1), form(8), form(3)].concat();
        let lists = |id| {
            let list = LeveledList::read([(&b"LVLO"[..], &entry[..])], |_| None);
            (id == 0x70).then_some(list)
        };
        let nest = read(7).unwrap();
        assert_eq!(nest.pick(1, 1, lists), [(7, 1)]);
        assert_eq!(nest.action.as_deref(), Some("Harvest"));
        assert_eq!((nest.name.as_str(), nest.sound), ("Nest", Some(5)));
        assert_eq!(read(0x70).unwrap().pick(1, 1, lists), [(8, 3)]);
        assert_eq!(read(0), None);
    }
}
