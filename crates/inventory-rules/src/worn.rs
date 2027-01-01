//! What somebody wears and holds. Two things cannot be in one place.

use crate::inventory::Inventory;
use serde::{Deserialize, Serialize};

/// The places that a thing takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Places {
    /// A bit for each part of the body, as the records of clothes have them.
    pub body: u32,
    pub right: bool,
    pub left: bool,
    /// Arrows and bolts.
    #[serde(default)]
    pub quiver: bool,
    /// A spell, which is in the hand without being among the things held.
    #[serde(default)]
    pub magic: bool,
}

impl Places {
    pub const RIGHT: Self = Self {
        body: 0,
        right: true,
        left: false,
        quiver: false,
        magic: false,
    };
    pub const SPELL: Self = Self {
        magic: true,
        ..Self::RIGHT
    };
    pub const BOTH: Self = Self {
        body: 0,
        right: true,
        left: true,
        quiver: false,
        magic: false,
    };
    pub const QUIVER: Self = Self {
        body: 0,
        right: false,
        left: false,
        quiver: true,
        magic: false,
    };
    /// The part of the body that is the shield.
    const SHIELD: u32 = 1 << 9;

    /// Clothes with these parts of the body. A shield takes the left hand too.
    pub fn of_body(body: u32) -> Self {
        Self {
            body,
            right: false,
            left: body & Self::SHIELD != 0,
            quiver: false,
            magic: false,
        }
    }

    fn meets(self, other: Self) -> bool {
        self.body & other.body != 0
            || (self.right && other.right)
            || (self.left && other.left)
            || (self.quiver && other.quiver)
    }

    fn is_none(self) -> bool {
        self == Self::default()
    }
}

/// The forms that are in use, in the order in which they were put on.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Worn(Vec<(u32, Places)>);

impl Worn {
    pub fn has(&self, form: u32) -> bool {
        self.0.iter().any(|(worn, _)| *worn == form)
    }

    pub fn forms(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.iter().map(|(form, _)| *form)
    }

    /// Puts a thing on and takes off what is in its place. Answers `false` for what has no place.
    pub fn put_on(&mut self, form: u32, places: Places) -> bool {
        if places.is_none() {
            return false;
        }
        self.0
            .retain(|(worn, taken)| *worn != form && !taken.meets(places));
        self.0.push((form, places));
        true
    }

    pub fn take_off(&mut self, form: u32) {
        self.0.retain(|(worn, _)| *worn != form);
    }

    /// Takes off what the holder no longer has. Answers whether there was such a thing.
    pub fn keep(&mut self, held: &Inventory) -> bool {
        let before = self.0.len();
        self.0
            .retain(|(worn, places)| places.magic || held.count(*worn) > 0);
        self.0.len() != before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_thing_takes_the_place_of_the_old_ones() {
        let (body, head) = (Places::of_body(0x4), Places::of_body(0x2));
        let shield = Places::of_body(Places::SHIELD);
        let mut worn = Worn::default();
        for (form, places) in [(1, body), (2, head), (3, shield), (4, Places::RIGHT)] {
            assert!(worn.put_on(form, places));
        }
        assert!(!worn.put_on(5, Places::default()), "a stone is not worn");
        assert_eq!(worn.forms().collect::<Vec<_>>(), [1, 2, 3, 4]);
        // A robe with a hood, and a sword for both hands.
        worn.put_on(6, Places::of_body(0x6));
        worn.put_on(7, Places::BOTH);
        assert_eq!(worn.forms().collect::<Vec<_>>(), [6, 7]);
        worn.put_on(8, Places::QUIVER);
        worn.put_on(9, Places::QUIVER);
        assert_eq!(worn.forms().collect::<Vec<_>>(), [6, 7, 9]);
        worn.take_off(6);
        let mut held = Inventory::default();
        held.add(7, 1, None);
        held.add(9, 1, None);
        assert!(!worn.keep(&held));
        held.take(7, 1, None);
        assert!(worn.keep(&held));
        assert!(!worn.has(7));
    }
}
