//! How somebody fights: when they strike, with what, and when they block.
//!
//! STAND-IN(#1321): circling, backing off, blows with the shield and special attacks are missing.

use crate::{Settings, float, weapon::Attack};

/// Seconds between two decisions.
pub const TURN: f32 = 0.25;

/// The parts of a combat style that count for blows and blocks, from 0 to 1 or as factors.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub offensive: f32,
    pub defensive: f32,
    /// For usual blows and for those with power against somebody who reels.
    pub reeling: [f32; 2],
    /// For those with power against somebody who blocks.
    pub power_blocking: f32,
}

impl Style {
    /// Reads the fields `CSGD` and `CSME`.
    pub fn read(general: &[u8], melee: &[u8]) -> Option<Self> {
        Some(Self {
            offensive: float(general, 0)?,
            defensive: float(general, 4)?,
            reeling: [float(melee, 0)?, float(melee, 4)?],
            power_blocking: float(melee, 8)?,
        })
    }
}

/// What somebody knows of whom they fight when they decide.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Foe {
    /// Draws back for a blow.
    pub swings: bool,
    pub blocks: bool,
    pub reels: bool,
}

fn line([from, to]: [f32; 2], part: f32) -> f32 {
    from + (to - from) * part.clamp(0.0, 1.0)
}

impl Style {
    /// How likely it is that they strike in this turn, `since` seconds after their last blow.
    /// `guards` is whether they block now.
    pub fn strikes(&self, since: f32, guards: bool, foe: Foe, settings: &Settings) -> f32 {
        let mut chance = line([settings.strike_min, settings.strike_max], self.offensive);
        if foe.reels {
            chance *= self.reeling[0].max(self.reeling[1]);
        }
        if guards && foe.swings {
            chance *= settings.strike_guarding_swing;
        } else if guards {
            let limits = [settings.strike_guarding_max, settings.strike_guarding_min];
            chance *= line(limits, self.defensive);
        }
        let waited = since / settings.strike_waited_time.max(0.01);
        (chance * line([1.0, settings.strike_waited], waited)).clamp(0.0, 1.0)
    }

    /// How likely it is that they block a blow that comes.
    pub fn parries(&self, settings: &Settings) -> f32 {
        line([settings.parry_min, settings.parry_max], self.defensive)
    }

    /// How likely it is that they raise their guard although no blow comes.
    pub fn guards(&self, has_shield: bool, settings: &Settings) -> f32 {
        let chance = line([settings.guard_min, settings.guard_max], self.defensive);
        chance
            * if has_shield {
                1.0
            } else {
                settings.guard_weapon
            }
    }

    /// How likely an attack is beside the others of the race.
    pub fn weight(&self, attack: &Attack, foe: Foe) -> f32 {
        let mut chance = attack.chance;
        if foe.reels {
            chance *= self.reeling[usize::from(attack.is_power)];
        }
        if foe.blocks && attack.is_power {
            chance *= self.power_blocking;
        }
        chance.max(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CALM: Style = Style {
        offensive: 0.0,
        defensive: 1.0,
        reeling: [0.5, 2.0],
        power_blocking: 3.0,
    };
    const WILD: Style = Style {
        offensive: 1.0,
        defensive: 0.0,
        ..CALM
    };

    #[test]
    fn a_style_is_read_from_its_fields() {
        let data = |all: &[f32]| {
            all.iter()
                .flat_map(|it| it.to_le_bytes())
                .collect::<Vec<_>>()
        };
        let style = Style::read(&data(&[0.0, 1.0, 0.5]), &data(&[0.5, 2.0, 3.0, 0.1]));
        assert_eq!(style, Some(CALM));
        assert_eq!(Style::read(&[], &[]), None);
    }

    #[test]
    fn who_is_wild_strikes_and_who_is_calm_blocks() {
        let settings = Settings::default();
        let strikes = |style: Style, since, guards, foe| {
            let chance = style.strikes(since, guards, foe, &settings);
            (chance * 1000.0).round() / 1000.0
        };
        let quiet = Foe::default();
        assert_eq!(strikes(WILD, 0.0, false, quiet), 1.0);
        assert_eq!(strikes(CALM, 0.0, false, quiet), 0.05);
        // Whoever has waited for long strikes sooner.
        assert_eq!(strikes(CALM, 5.0, false, quiet), 0.075);
        let swings = Foe {
            swings: true,
            ..quiet
        };
        assert_eq!(strikes(WILD, 9.0, true, swings), 0.0);
        assert_eq!(strikes(CALM, 0.0, true, quiet), 0.01);
        assert_eq!(strikes(WILD, 0.0, true, quiet), 0.67);
        assert_eq!(
            (WILD.parries(&settings), CALM.parries(&settings)),
            (0.0, 1.0)
        );
        assert_eq!(CALM.guards(true, &settings), 1.0);
        assert_eq!(CALM.guards(false, &settings), 0.25);
    }

    #[test]
    fn a_guard_is_broken_with_power() {
        let attack = |is_power| Attack {
            event: String::new(),
            damage_mult: 1.0,
            chance: 0.5,
            is_power,
            is_bash: false,
            is_left: false,
            angle: 0.0,
            width: 35.0,
            stagger: 0.0,
            stamina_mult: 1.0,
        };
        let foe = |blocks, reels| Foe {
            blocks,
            reels,
            ..Foe::default()
        };
        let weight = |is_power, foe| CALM.weight(&attack(is_power), foe);
        assert_eq!(weight(true, foe(false, false)), 0.5);
        assert_eq!(weight(true, foe(true, false)), 1.5);
        assert_eq!(weight(false, foe(true, false)), 0.5);
        assert_eq!(weight(false, foe(false, true)), 0.25);
    }
}
