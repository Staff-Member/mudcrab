//! Whether somebody notices somebody else, by sight, by ear and by skill (RF-DETECT-001 to
//! RF-DETECT-004).
//!
//! STAND-IN(#1321): perks, invisible people, blind and sleeping ones, those who lie in wait, and
//! the size of whoever is looked for take no part yet.

use crate::Settings;

/// Whom somebody could notice, and from where.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sought {
    pub distance: f32,
    /// From where the other one looks, in degrees.
    pub angle: f32,
    /// Whether nothing solid is between.
    pub is_clear: bool,
    pub is_outside: bool,
    /// The light on them, from 0 to 300.
    pub light: f32,
    pub is_moving: bool,
    pub is_running: bool,
    /// What they wear and hold weighs this much.
    pub weight: f32,
    /// Their skill in sneaking while they sneak. `None` for those who do not.
    pub sneaks: Option<f32>,
}

/// The sneaking skill of the player as the eyes of others count it.
pub fn players_sneak(skill: f32, settings: &Settings) -> f32 {
    skill * settings.player_sneak_mult + settings.player_sneak_base
}

/// The distance from which nobody is noticed any more.
pub fn range(is_outside: bool, settings: &Settings) -> f32 {
    let more = if is_outside {
        settings.notice_outside
    } else {
        1.0
    };
    settings.notice_distance * more
}

/// How clearly somebody with this skill notices them. Above zero they know where they are.
/// `in_fight` is for whoever fights already.
pub fn notice(perception: f32, in_fight: bool, sought: &Sought, settings: &Settings) -> f32 {
    const WIDE: f32 = 60.0;
    const VIEW: f32 = 95.0;
    let farthest = range(sought.is_outside, settings);
    // Behind them it must be nearer.
    let least = if sought.is_outside { 0.5 } else { 0.75 };
    let aside = ((sought.angle - WIDE) / (180.0 - WIDE)).clamp(0.0, 1.0);
    let reaches = sought.distance < farthest * (1.0 - aside * (1.0 - least));
    let sees = reaches && sought.is_clear;
    let near = ((farthest - sought.distance) / farthest).max(0.0);
    let near = near.powf(settings.notice_falloff);

    let heard = if sees {
        near
    } else {
        near * settings.behind_walls
    };
    let step = if sought.is_running {
        settings.notice_running
    } else {
        1.0
    };
    let noise = settings.notice_weight * sought.weight + settings.notice_weight_base;
    let sound = if sought.is_moving {
        step * noise * heard * settings.notice_sounds
    } else {
        0.0
    };

    let by_light = if sought.is_outside {
        settings.light_outside
    } else {
        settings.light_inside
    };
    let stirs = f32::from(u8::from(sought.is_moving)) * settings.light_moving
        + f32::from(u8::from(sought.is_running)) * settings.light_running;
    let sight = if sees && sought.angle < VIEW {
        near * (1.0 + stirs) * (sought.light * by_light + settings.light_base)
    } else {
        0.0
    };

    let alert = if in_fight {
        1.0 + settings.notice_fight
    } else {
        1.0
    };
    // silent-ok: whoever does not sneak hides nothing.
    let hides = sought.sneaks.unwrap_or(0.0);
    let skill = (near * alert * perception - hides) * settings.notice_skill;
    settings.notice_base + sound + sight + skill
}

#[cfg(test)]
mod tests {
    use super::*;

    const STANDS: Sought = Sought {
        distance: 500.0,
        angle: 0.0,
        is_clear: true,
        is_outside: false,
        light: 60.0,
        is_moving: false,
        is_running: false,
        weight: 20.0,
        sneaks: None,
    };

    fn of(sought: Sought) -> f32 {
        notice(15.0, false, &sought, &Settings::default())
    }

    #[test]
    fn the_numbers_are_those_of_the_formula() {
        // Four fifths of the way near, so 0.64 of everything: the light, and half of the skill.
        let sight = 0.64 * (60.0 * 0.33 + 15.0);
        let expected = -15.0 + sight + 0.64 * 15.0 * 0.5;
        assert!((of(STANDS) - expected).abs() < 1e-3);
        let moves = Sought {
            is_moving: true,
            ..STANDS
        };
        let more = 0.64 * (0.5 * 20.0 + 12.0) + sight * 0.01;
        assert!((of(moves) - expected - more).abs() < 1e-3);
    }

    #[test]
    fn distance_walls_backs_and_sneaking_hide() {
        assert!(of(STANDS) > 0.0);
        let hidden = [
            Sought {
                distance: 2_400.0,
                ..STANDS
            },
            Sought {
                is_clear: false,
                ..STANDS
            },
            Sought {
                angle: 150.0,
                ..STANDS
            },
            Sought {
                sneaks: Some(players_sneak(60.0, &Settings::default())),
                ..STANDS
            },
        ];
        for sought in hidden {
            assert!(of(sought) < 0.0, "{sought:?}");
        }
        let runs_behind = Sought {
            angle: 150.0,
            is_moving: true,
            is_running: true,
            ..STANDS
        };
        assert!(of(runs_behind) > 0.0);
    }
}
