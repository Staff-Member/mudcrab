//! Chests, barrels, sacks and the like.

use crate::{
    inventory::Inventory,
    item::{long, text},
};
use shared::leveled::{Draw, LeveledList};

/// One line of what a container holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Holds {
    /// A thing or a levelled list.
    pub form: u32,
    pub count: u32,
    /// The person or faction that the line itself names as the owner.
    pub owner: Option<u32>,
}

/// A `CONT` record. People have the same lines in theirs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    pub holds: Vec<Holds>,
    /// It is filled again after some days.
    pub refills: bool,
    /// Sounds of opening and closing.
    pub opens: Option<u32>,
    pub closes: Option<u32>,
}

impl Container {
    pub fn read<'a>(fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) -> Self {
        const REFILLS: u8 = 0x2;
        let mut read = Self::default();
        let mut last_was_read = false;
        for (tag, data) in fields {
            match tag {
                b"FULL" => read.name = text(data),
                b"CNTO" => {
                    let line = long(data, 0).zip(long(data, 4));
                    last_was_read = line.is_some();
                    if let Some((form, count)) = line {
                        read.holds.push(Holds {
                            form,
                            count: count.cast_signed().unsigned_abs(),
                            owner: None,
                        });
                    }
                }
                // It belongs to the line before it.
                b"COED" => {
                    if let Some(line) = read.holds.last_mut().filter(|_| last_was_read) {
                        line.owner = long(data, 0).filter(|owner| *owner != 0);
                    }
                }
                b"DATA" => read.refills = data.first().is_some_and(|flags| flags & REFILLS != 0),
                b"SNAM" => read.opens = long(data, 0).filter(|sound| *sound != 0),
                b"QNAM" => read.closes = long(data, 0).filter(|sound| *sound != 0),
                _ => {}
            }
        }
        read
    }

    /// Fills it. Everything in it belongs to `owner`, unless its line names another.
    ///
    /// STAND-IN(#661): the game rolls anew whenever a container is filled. Here `seed` decides,
    /// which is the reference, so that a container holds the same until games can be saved.
    pub fn fill(
        &self,
        seed: u32,
        level: u16,
        owner: Option<u32>,
        lists: impl Fn(u32) -> Option<LeveledList>,
    ) -> Inventory {
        let mut inventory = Inventory::default();
        let mut draw = Draw::new(seed, level, &lists);
        for line in &self.holds {
            let owner = line.owner.or(owner);
            if lists(line.form).is_some() {
                for (form, count) in draw.stacks(line.form, line.count) {
                    inventory.add(form, count, owner);
                }
            } else {
                inventory.add(line.form, line.count, owner);
            }
        }
        inventory
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::Stack;

    #[test]
    fn a_chest_holds_its_lines_and_what_its_lists_give() {
        let pair = |a: u32, b: u32| [a.to_le_bytes(), b.to_le_bytes()].concat();
        let (gold, list, owner) = (pair(0xF, 20), pair(0x700, 2), pair(0x77, 0));
        let sound = 5u32.to_le_bytes();
        let fields: [(&[u8], &[u8]); 8] = [
            (b"FULL", b"Chest\0"),
            (b"CNTO", &gold),
            (b"COED", &owner),
            (b"CNTO", &list),
            // The owner of a line that cannot be read owns nothing else.
            (b"CNTO", &[1, 2]),
            (b"COED", &owner),
            (b"DATA", &[2, 0, 0, 0, 0]),
            (b"SNAM", &sound),
        ];
        let chest = Container::read(fields);
        assert_eq!((chest.name.as_str(), chest.holds.len()), ("Chest", 2));
        assert_eq!(chest.holds[1].owner, None);
        assert!(chest.refills);
        assert_eq!((chest.opens, chest.closes), (Some(5), None));

        let entry = [1u32.to_le_bytes(), 8u32.to_le_bytes(), 3u32.to_le_bytes()].concat();
        let lists =
            |id| (id == 0x700).then(|| LeveledList::read([(&b"LVLO"[..], &entry[..])], |_| None));
        let filled = chest.fill(1, 1, Some(0x99), lists);
        let stack = |form, count, owner| Stack {
            form,
            count,
            owner: Some(owner),
        };
        assert_eq!(filled.stacks(), [stack(0xF, 20, 0x77), stack(8, 6, 0x99)]);
    }
}
