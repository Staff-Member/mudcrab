//! Picking a lock: where the pick has to be, how far the lock turns, and when the pick breaks.
//!
//! STAND-IN(#1321): where the game places the one right angle, how fast the lock turns and how long a
//! pick lasts are unverified. The time is made of the settings that are named after it.

use serde::{Deserialize, Serialize};

/// A pick can be turned this far, in degrees.
const WAY: f32 = 180.0;
/// Seconds that a lock takes for its whole turn.
const TURNS: f32 = 0.6;

/// How hard a lock is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hardness {
    Novice,
    Apprentice,
    Adept,
    Expert,
    Master,
}

impl Hardness {
    /// By the level in the data of a lock. `None` for one that only its key opens.
    pub fn of(level: u8) -> Option<Self> {
        Some(match level {
            0..25 => Self::Novice,
            25..50 => Self::Apprentice,
            50..75 => Self::Adept,
            75..100 => Self::Expert,
            100..=254 => Self::Master,
            255 => return None,
        })
    }

    /// The right zone and the one around it in which the lock turns a little, in degrees
    /// (`fSweetSpot...`, `fPartialPick...`), and how long a pick lasts (`fLockpickBreak...`).
    fn numbers(self) -> (f32, f32, f32) {
        match self {
            Self::Novice => (30.0, 22.0, 2.0),
            Self::Apprentice => (15.0, 18.0, 1.0),
            Self::Adept => (7.5, 14.0, 0.75),
            Self::Expert => (3.75, 10.0, 0.5),
            Self::Master => (1.875, 6.0, 0.25),
        }
    }
}

/// A lock that somebody is about to open.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Picking {
    /// Half the width of the right zone, and the width of the zone on each side of it.
    right: f32,
    around: f32,
    /// Seconds that a new pick stands.
    lasts: f32,
    /// The right angle.
    hidden: f32,
    /// Where the pick is, from 0 to 180 degrees.
    pub angle: f32,
    /// How far the lock is turned, from 0 to 1.
    pub turned: f32,
    pub pick: Pick,
    /// The pick takes no harm, as the Skeleton Key.
    pub lasts_forever: bool,
}

/// The pick in use. It keeps its wear when the lock is left.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pick {
    pub health: f32,
}

impl Default for Pick {
    fn default() -> Self {
        Self { health: 1.0 }
    }
}

/// What became of the lock in a moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Rests,
    Turns,
    /// It turns no further, and the pick suffers.
    Strains,
    Breaks,
    Opens,
}

impl Picking {
    /// Makes the right zone wider, as perks do.
    #[must_use]
    pub fn widened(mut self, times: f32) -> Self {
        self.right = (self.right * times.max(1.0)).min(WAY / 2.0);
        self.hidden = self.hidden.clamp(self.right, WAY - self.right);
        self
    }

    /// `luck` is from 0 to 1 and places the right angle.
    pub fn new(hardness: Hardness, skill: f32, luck: f32, pick: Pick) -> Self {
        let (right, around, lasts) = hardness.numbers();
        let right = right * (skill * 0.006 + 0.82) * 0.5;
        Self {
            right,
            around: around * (skill * 0.015 + 0.775),
            lasts: lasts * (skill * 0.005 + 1.0),
            hidden: right + luck.clamp(0.0, 1.0) * (WAY - 2.0 * right),
            angle: WAY * 0.5,
            turned: 0.0,
            pick,
            lasts_forever: false,
        }
    }

    /// The angle of the pick at which the lock opens.
    pub fn right_angle(&self) -> f32 {
        self.hidden
    }

    /// How far the lock can turn with the pick where it is, from 0 to 1.
    pub fn most(&self) -> f32 {
        let aside = (self.angle - self.hidden).abs() - self.right;
        (1.0 - aside.max(0.0) / self.around).max(0.0)
    }

    /// Moves the pick by some degrees. A lock that is being turned holds it.
    pub fn move_pick(&mut self, degrees: f32) {
        if self.turned <= 0.0 {
            self.angle = (self.angle + degrees).clamp(0.0, WAY);
        }
    }

    /// Lets time go by while somebody turns the lock, or lets it go.
    pub fn pass(&mut self, seconds: f32, pushes: bool) -> Outcome {
        let step = seconds / TURNS;
        if !pushes {
            self.turned = (self.turned - step).max(0.0);
            return Outcome::Rests;
        }
        let most = self.most();
        self.turned = (self.turned + step).min(most);
        if self.turned >= 1.0 {
            return Outcome::Opens;
        }
        if self.turned < most {
            return Outcome::Turns;
        }
        if self.lasts_forever {
            return Outcome::Strains;
        }
        self.pick.health -= seconds / self.lasts;
        if self.pick.health > 0.0 {
            return Outcome::Strains;
        }
        (self.pick, self.turned) = (Pick::default(), 0.0);
        Outcome::Breaks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock(hardness: Hardness) -> Picking {
        // The right angle is in the middle.
        Picking::new(hardness, 0.0, 0.5, Pick::default())
    }

    #[test]
    fn the_right_angle_opens_the_lock() {
        let mut lock = lock(Hardness::Master);
        assert_eq!(lock.pass(0.3, true), Outcome::Turns);
        // A lock that is turned holds the pick.
        lock.move_pick(50.0);
        assert_eq!(lock.angle, 90.0);
        assert_eq!(lock.pass(0.4, true), Outcome::Opens);
    }

    #[test]
    fn the_skeleton_key_never_breaks() {
        let mut lock = lock(Hardness::Master);
        lock.lasts_forever = true;
        lock.move_pick(-90.0);
        for _ in 0..100 {
            assert_eq!(lock.pass(1.0, true), Outcome::Strains);
        }
        assert_eq!(lock.pick, Pick::default());
    }

    #[test]
    fn beside_it_the_lock_turns_less_and_the_pick_breaks() {
        let mut lock = lock(Hardness::Apprentice);
        lock.move_pick(0.5 * 15.0 * 0.82 + 0.5 * 18.0 * 0.775);
        assert!((lock.most() - 0.5).abs() < 1e-4);
        assert_eq!(lock.pass(0.1, true), Outcome::Turns);
        assert_eq!(lock.pass(0.5, true), Outcome::Strains);
        assert!((lock.pick.health - 0.5).abs() < 1e-6);
        assert_eq!(lock.pass(0.6, true), Outcome::Breaks);
        assert_eq!((lock.pick, lock.turned), (Pick::default(), 0.0));
        lock.move_pick(90.0);
        assert_eq!((lock.angle, lock.most()), (180.0, 0.0));
        assert_eq!(lock.pass(0.1, true), Outcome::Strains);
        assert_eq!(lock.pass(9.0, false), Outcome::Rests);
    }

    #[test]
    fn skill_helps_and_some_locks_need_their_key() {
        let skilled = Picking::new(Hardness::Expert, 100.0, 0.0, Pick::default());
        let other = Picking::new(Hardness::Expert, 0.0, 0.0, Pick::default());
        assert!(skilled.right > other.right && skilled.around > other.around);
        assert!(skilled.lasts > other.lasts);
        assert!(other.hidden >= other.right, "the whole zone can be reached");
        assert_eq!(Hardness::of(u8::MAX), None);
        assert_eq!(Hardness::of(1), Some(Hardness::Novice));
        assert_eq!(Hardness::of(100), Some(Hardness::Master));
    }
}
