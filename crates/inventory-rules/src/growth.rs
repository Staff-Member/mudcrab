//! How skills grow by their use, and how somebody gains levels by their skills.

use crate::item::float;
use serde::{Deserialize, Serialize};

/// How many skills there are, and the actor value of the first one.
pub const SKILLS: usize = 18;
pub const FIRST_SKILL: u32 = 6;
/// Nobody gets better than this by practice.
const MOST: f32 = 100.0;

/// The settings `fSkillUseCurve`, `fXPPerSkillRank`, `fXPLevelUpBase`, `fXPLevelUpMult`, `iAVDhmsLevelUp`
/// and `fLevelUpCarryWeightMod`.
const CURVE: f32 = 1.95;
const PER_RISE: f32 = 1.0;
const LEVEL_BASE: f32 = 75.0;
const LEVEL_MULT: f32 = 25.0;
/// The perk `RestedPerk`, and how long its spell lasts.
const RESTED: f32 = 1.05;
pub const RESTED_HOURS: f64 = 8.0;
pub const GAINS: f32 = 10.0;
pub const CARRIES: f32 = 5.0;

/// How one skill grows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Course {
    use_mult: f32,
    use_offset: f32,
    improve_mult: f32,
    improve_offset: f32,
}

impl Course {
    /// Reads the field `AVSK` of an `AVIF` record.
    pub fn read(field: &[u8]) -> Option<Self> {
        Some(Self {
            use_mult: float(field, 0)?,
            use_offset: float(field, 4)?,
            improve_mult: float(field, 8)?,
            improve_offset: float(field, 12)?,
        })
    }

    /// The points that lead from this value to the next one.
    fn needs(&self, value: f32) -> f32 {
        value.powf(CURVE) * self.improve_mult + self.improve_offset
    }
}

/// What the player has learned since the start.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Growth {
    /// How much each skill has risen above the one of the record.
    risen: [f32; SKILLS],
    /// The points towards the next rise.
    points: [f32; SKILLS],
    pub level: u16,
    /// The experience towards the next level.
    experience: f32,
    /// How often health, magicka and stamina were chosen.
    pub chosen: [u16; 3],
    pub perk_points: u16,
    /// The days since the start until which sleep still helps.
    pub rested_until: f64,
}

impl Default for Growth {
    fn default() -> Self {
        Self {
            risen: [0.0; SKILLS],
            points: [0.0; SKILLS],
            level: 1,
            experience: 0.0,
            chosen: [0; 3],
            perk_points: 0,
            rested_until: 0.0,
        }
    }
}

impl Growth {
    /// How much a use counts now.
    pub fn zeal(&self, now: f64) -> f32 {
        if now < self.rested_until { RESTED } else { 1.0 }
    }

    /// How much a skill has risen.
    pub fn risen(&self, skill: usize) -> f32 {
        self.risen.get(skill).copied().unwrap_or(0.0) // silent-ok: what is no skill never rises.
    }

    /// The part of the way to the next rise.
    pub fn progress(&self, skill: usize, start: f32, course: &Course) -> f32 {
        let points = self.points.get(skill).copied().unwrap_or(0.0); // silent-ok: as above.
        (points / course.needs(start + self.risen(skill))).clamp(0.0, 1.0)
    }

    /// The player used a skill, which was `start` in their record. Answers the new value if it rose.
    pub fn practise(
        &mut self,
        skill: usize,
        start: f32,
        course: &Course,
        amount: f32,
    ) -> Option<f32> {
        let (risen, points) = (self.risen.get_mut(skill)?, self.points.get_mut(skill)?);
        if amount <= 0.0 || start + *risen >= MOST {
            return None;
        }
        *points += amount * course.use_mult + course.use_offset;
        let mut rose = None;
        while start + *risen < MOST {
            let needs = course.needs(start + *risen);
            if *points < needs {
                break;
            }
            *points -= needs;
            *risen += 1.0;
            self.experience += (start + *risen) * PER_RISE;
            rose = Some(start + *risen);
        }
        rose
    }

    /// A skill rises by one without practice, and its points stay.
    pub fn rise_once(&mut self, skill: usize, start: f32) -> Option<f32> {
        let risen = self.risen.get_mut(skill)?;
        if start + *risen >= MOST {
            return None;
        }
        *risen += 1.0;
        let value = start + *risen;
        self.experience += value * PER_RISE;
        Some(value)
    }

    /// The experience that leads from this level to the next one.
    fn level_needs(&self) -> f32 {
        LEVEL_BASE + LEVEL_MULT * f32::from(self.level)
    }

    pub fn level_progress(&self) -> f32 {
        (self.experience / self.level_needs()).clamp(0.0, 1.0)
    }

    /// Whether the player can choose what a new level brings.
    pub fn can_rise(&self) -> bool {
        self.experience >= self.level_needs()
    }

    /// Takes one level, with more health (0), magicka (1) or stamina (2).
    pub fn rise(&mut self, choice: usize) -> bool {
        let needs = self.level_needs();
        let Some(chosen) = self.chosen.get_mut(choice) else {
            return false;
        };
        if self.experience < needs {
            return false;
        }
        self.experience -= needs;
        *chosen += 1;
        self.level += 1;
        self.perk_points += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lockpicking as the game has it.
    fn lockpicking() -> Course {
        let field = [45.0f32, 10.0, 0.25, 300.0].map(f32::to_le_bytes).concat();
        Course::read(&field).unwrap()
    }

    #[test]
    fn a_skill_rises_with_its_use() {
        let (course, mut growth) = (lockpicking(), Growth::default());
        // From 15 to 16 it needs 0.25 times 15 to the power of 1.95, and 300.
        assert!((course.needs(15.0) - 349.13).abs() < 0.1);
        // An easy lock gives 3 times 45, and 10.
        assert_eq!(growth.practise(8, 15.0, &course, 3.0), None);
        assert!((growth.progress(8, 15.0, &course) - 145.0 / 349.13).abs() < 1e-3);
        assert_eq!(growth.practise(8, 15.0, &course, 3.0), None);
        assert_eq!(growth.practise(8, 15.0, &course, 3.0), Some(16.0));
        assert_eq!((growth.risen(8), growth.risen(7)), (1.0, 0.0));
        assert_eq!(growth.practise(8, 15.0, &course, 0.0), None);
    }

    #[test]
    fn sleep_helps_for_some_hours() {
        let growth = Growth {
            rested_until: 2.0 + RESTED_HOURS / 24.0,
            ..Growth::default()
        };
        assert_eq!((growth.zeal(2.3), growth.zeal(2.4)), (1.05, 1.0));
    }

    #[test]
    fn nobody_gets_better_than_best() {
        let (course, mut growth) = (lockpicking(), Growth::default());
        assert_eq!(growth.practise(8, 98.0, &course, 1e6), Some(100.0));
        assert_eq!(growth.practise(8, 98.0, &course, 1e6), None);
    }

    #[test]
    fn skills_bring_levels() {
        let (course, mut growth) = (lockpicking(), Growth::default());
        assert!(!growth.can_rise() && !growth.rise(0));
        // Six rises from 15 bring 16 + 17 + 18 + 19 + 20 + 21 of the 100 that the second level needs.
        while growth.risen(8) < 6.0 {
            growth.practise(8, 15.0, &course, 1.0);
        }
        assert!(growth.can_rise());
        assert!(growth.rise(2) && !growth.can_rise());
        assert_eq!((growth.level, growth.chosen), (2, [0, 0, 1]));
        assert!((growth.level_progress() - 11.0 / 125.0).abs() < 1e-6);
    }
}
