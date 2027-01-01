//! What the player learns: skills grow by their use, and bring levels.
//!
//! STAND-IN(#1321): only picking locks, trading, casting and books teach something yet. There are no
//! perks, nobody else learns, and stones give nothing more. All beds rest the player the same.

use super::{Things, say};
use crate::{objectives::ObjectiveNotice, sun::GameClock, vitals::PLAYER_BASE};
use bevy::prelude::*;
use inventory_rules::growth::{FIRST_SKILL, Growth};
use serde::{Deserialize, Serialize};

/// The player used a skill.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub enum Learns {
    /// The place among the skills, and how much the use counts.
    Use(usize, f32),
    /// A book, which brings the next rise at once.
    Rise(usize),
    /// The player has slept, and learns better until this day.
    Rested(f64),
}

impl Learns {
    /// A use of the skill with this actor value.
    pub fn by(value: u32, amount: f32) -> Option<Self> {
        let skill = value.checked_sub(FIRST_SKILL)?;
        // silent-ok: a place among the skills always fits.
        Some(Self::Use(usize::try_from(skill).ok()?, amount))
    }
}

/// What the player has learned.
#[derive(Resource, Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Learned(pub Growth);

pub(super) fn learn(
    mut uses: MessageReader<Learns>,
    (mut learned, mut things): (ResMut<Learned>, ResMut<Things>),
    clock: Option<Res<GameClock>>,
    mut notices: MessageWriter<ObjectiveNotice>,
) {
    let zeal = clock.map_or(1.0, |clock| learned.0.zeal(clock.now()));
    // A saved game brings its own.
    if learned.is_changed() || things.is_added() {
        things.growth = learned.0;
    }
    for lesson in uses.read() {
        let (skill, amount) = match *lesson {
            Learns::Use(skill, amount) => (skill, Some(amount * zeal)),
            Learns::Rise(skill) => (skill, None),
            Learns::Rested(until) => {
                learned.0.rested_until = until;
                things.growth = learned.0;
                continue;
            }
        };
        let start = things
            .first_skills(PLAYER_BASE)
            .and_then(|it| it.get(skill).copied());
        let (Some(start), Some(course)) = (start, things.courses.get(&skill)) else {
            continue;
        };
        let could = learned.0.can_rise();
        let rose = match amount {
            Some(amount) => learned.0.practise(skill, start, course, amount),
            None => learned.0.rise_once(skill, start),
        };
        if let Some(value) = rose {
            let name = things.skill_names.get(&skill).map_or("", String::as_str);
            let words = things.word("sSkillIncreased");
            let words = words.replace("%s", name);
            notices.write(say(words.replace("%i", &format!("{value:.0}"))));
        }
        if !could && learned.0.can_rise() {
            notices.write(say(things.word("sLevelUpAvailable").to_owned()));
        }
        things.growth = learned.0;
    }
}
