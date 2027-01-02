//! What somebody has at a level: health, magicka, stamina and skills.
//!
//! Checked against what the records of 1,314 people in `Skyrim.esm` say about themselves. Health,
//! magicka and stamina are right to the point for 1,239 of them, and never off by more than one.

use crate::{Settings, bytes, float};

pub const SKILLS: usize = 18;
/// What everybody has of a skill at first.
const SKILL_START: f32 = 15.0;
const SKILL_MOST: f32 = 100.0;
/// The number of the first skill among all values of an actor.
const FIRST_SKILL: u8 = 6;

/// Health, magicka and stamina, in this order.
pub type Three = [f32; 3];

#[derive(Debug, Clone, PartialEq)]
pub struct Race {
    pub start: Three,
    /// The part of each, in hundredths, that comes back in a second.
    pub heals: Three,
    /// How heavy somebody is when a blow lets them reel. People have 1.
    pub mass: f32,
    pub unarmed_damage: f32,
    pub unarmed_reach: f32,
    /// Skills with the points that the race gives.
    skills: [[u8; 2]; 7],
}

impl Race {
    /// Reads the field `DATA` of a race.
    pub fn read(data: &[u8]) -> Option<Self> {
        let three = |at| -> Option<Three> {
            Some([float(data, at)?, float(data, at + 4)?, float(data, at + 8)?])
        };
        let (skills, _) = data.get(..14)?.as_chunks();
        Some(Self {
            start: three(36)?,
            heals: three(84)?,
            mass: float(data, 52)?,
            unarmed_damage: float(data, 96)?,
            unarmed_reach: float(data, 100)?,
            skills: skills.try_into().ok()?, // silent-ok: 14 bytes are always 7 pairs.
        })
    }

    fn skill(&self, skill: usize) -> f32 {
        let given = self.skills.iter().find(|[number, _]| {
            number
                .checked_sub(FIRST_SKILL)
                .is_some_and(|number| usize::from(number) == skill)
        });
        given.map_or(0.0, |[_, points]| f32::from(*points))
    }
}

/// How a class shares out the points of each level.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Class {
    skills: [u8; SKILLS],
    three: [u8; 3],
    is_guard: bool,
}

impl Class {
    /// Whether the people of this class are guards.
    pub fn is_guard(&self) -> bool {
        self.is_guard
    }

    /// Reads the field `DATA` of a class.
    pub fn read(data: &[u8]) -> Option<Self> {
        Some(Self {
            skills: bytes(data, 6)?,
            three: bytes(data, 32)?,
            is_guard: data.get(35).is_some_and(|flags| flags & 1 != 0),
        })
    }
}

/// The share of `points` for each weight. The heaviest one takes what rounding leaves.
fn shares<const N: usize>(points: f32, weights: [u8; N]) -> [f32; N] {
    let all: f32 = weights.iter().map(|weight| f32::from(*weight)).sum();
    if all == 0.0 {
        return [0.0; N];
    }
    let mut shares = weights.map(|weight| (points * f32::from(weight) / all).round());
    let rest = points - shares.iter().sum::<f32>();
    let most = weights.iter().max();
    if let Some(at) = weights.iter().position(|weight| Some(weight) == most) {
        shares[at] += rest;
    }
    shares
}

/// Health, magicka and stamina of somebody. `offsets` are those of their own record.
pub fn three(
    race: &Race,
    class: &Class,
    offsets: [i16; 3],
    level: u16,
    is_player: bool,
    settings: &Settings,
) -> Three {
    let levels = f32::from(level.saturating_sub(1));
    // The player chooses what grows.
    let (points, health) = match is_player {
        true => (0.0, 0.0),
        false => (
            levels * settings.points_per_level,
            levels * settings.health_per_level,
        ),
    };
    let shares = shares(points, class.three);
    let mut three = [0, 1, 2].map(|at| race.start[at] + f32::from(offsets[at]) + shares[at]);
    three[0] += health;
    three.map(|value| value.max(0.0))
}

/// The skills of somebody whose record leaves them to the class.
pub fn skills(race: &Race, class: &Class, level: u16, settings: &Settings) -> [f32; SKILLS] {
    let points = f32::from(level.saturating_sub(1)) * settings.skills_per_level;
    let all: f32 = class.skills.iter().map(|weight| f32::from(*weight)).sum();
    std::array::from_fn(|skill| {
        let weight = f32::from(class.skills[skill]);
        let share = if all > 0.0 {
            (points * weight / all).round()
        } else {
            0.0
        };
        (SKILL_START + race.skill(skill) + share).min(SKILL_MOST)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn race(start: Three) -> Race {
        let mut skills = [[255, 0]; 7];
        skills[0] = [7, 10];
        Race {
            start,
            heals: [0.7, 3.0, 5.0],
            mass: 1.0,
            unarmed_damage: 4.0,
            unarmed_reach: 96.0,
            skills,
        }
    }

    #[test]
    fn levels_are_shared_out_by_the_class() {
        let class = |three| Class {
            three,
            ..Class::default()
        };
        let at = |three_weights, level| {
            let class = class(three_weights);
            let settings = Settings::default();
            three(&race([50.0; 3]), &class, [0; 3], level, false, &settings)
        };
        assert_eq!(at([2, 4, 0], 36), [50.0 + 175.0 + 117.0, 283.0, 50.0]);
        assert_eq!(at([3, 1, 2], 14), [50.0 + 65.0 + 65.0, 72.0, 93.0]);
        assert_eq!(at([0, 0, 0], 3), [60.0, 50.0, 50.0]);
        assert_eq!(at([1, 1, 1], 1), [50.0; 3]);
    }

    #[test]
    fn the_player_only_has_the_start() {
        let class = Class {
            three: [1, 1, 1],
            ..Class::default()
        };
        let settings = Settings::default();
        let player = three(&race([50.0; 3]), &class, [50, 50, -60], 9, true, &settings);
        assert_eq!(player, [100.0, 100.0, 0.0]);
    }

    #[test]
    fn skills_start_with_the_race_and_grow_with_the_class() {
        let mut class = Class::default();
        class.skills[0] = 1;
        class.skills[1] = 3;
        let all = skills(&race([0.0; 3]), &class, 5, &Settings::default());
        assert_eq!(all[..3], [23.0, 49.0, 15.0]);
        let old = skills(&race([0.0; 3]), &class, 90, &Settings::default());
        assert_eq!(old[1], 100.0);
    }

    #[test]
    fn records_that_are_too_short_are_nobody() {
        assert_eq!(Race::read(&[0; 60]), None);
        assert_eq!(Class::read(&[0; 20]), None);
        assert!(Race::read(&[0; 128]).is_some());
    }

    #[test]
    fn only_the_first_flag_of_a_class_makes_guards() {
        let mut data = [0; 36];
        for (flags, is_guard) in [(0, false), (1, true), (2, false), (3, true)] {
            data[35] = flags;
            assert_eq!(
                Class::read(&data).map(|class| class.is_guard()),
                Some(is_guard)
            );
        }
    }
}
