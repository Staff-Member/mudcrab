//! What one blow does.
//!
//! STAND-IN(#1321): perks, enchantments, poisons, tempered weapons, blows that kill at once and the
//! extra values for damage take no part yet.

use crate::{
    Settings,
    weapon::{Hold, Weapon},
};

fn between(min: f32, max: f32, skill: f32) -> f32 {
    min + (max - min) * skill.clamp(0.0, 100.0) * 0.01
}

/// Who strikes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Striker {
    pub is_player: bool,
    /// The skill with what they hold.
    pub skill: f32,
    /// What bare hands do.
    pub unarmed: f32,
    /// The chance of a critical hit, in hundredths.
    pub critical: f32,
}

/// How the blow goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Blow {
    pub weapon: Option<Weapon>,
    /// From the attack of the race.
    pub mult: f32,
    pub is_power: bool,
    /// The player strikes somebody who does not know of them.
    pub is_sneak: bool,
    /// A throw of the dice, from 0 to 1.
    pub dice: f32,
}

/// What somebody blocks with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Guard {
    /// A shield with its armour.
    Shield(f32),
    /// A weapon with its damage.
    Weapon(f32),
}

/// Who is struck.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Target {
    pub is_player: bool,
    /// The armour of all that is worn, with the skills in it.
    pub armor: f32,
    pub pieces: u8,
    /// The protection from just this weapon, in hundredths.
    pub resists: f32,
    /// With the skill in blocking.
    pub guard: Option<(Guard, f32)>,
}

/// How hard the game is, from 0 for novices to 5 for legends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Difficulty(pub u8);

impl Default for Difficulty {
    fn default() -> Self {
        Self(2)
    }
}

impl Difficulty {
    fn mult(self, hits_player: bool) -> f32 {
        const PLAYER: [f32; 6] = [0.5, 0.75, 1.0, 1.5, 2.0, 3.0];
        const OTHERS: [f32; 6] = [2.0, 1.5, 1.0, 0.75, 0.5, 0.25];
        let all = if hits_player { PLAYER } else { OTHERS };
        all[usize::from(self.0).min(all.len() - 1)]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Harm {
    /// What the health loses.
    pub health: f32,
    /// What the guard kept away. `None` for somebody without one.
    pub blocked: Option<f32>,
    pub is_critical: bool,
    /// How much harder it was for somebody who did not notice the striker.
    pub sneak: Option<f32>,
}

fn sneak_mult(hold: Hold, settings: &Settings) -> f32 {
    match hold {
        Hold::Hands => settings.sneak_hands,
        Hold::Sword => settings.sneak_sword,
        Hold::Dagger => settings.sneak_dagger,
        Hold::Axe => settings.sneak_axe,
        Hold::Mace => settings.sneak_mace,
        Hold::GreatSword => settings.sneak_great_sword,
        Hold::GreatAxe => settings.sneak_great_axe,
        Hold::Bow => settings.sneak_bow,
        Hold::Staff => settings.sneak_staff,
        Hold::Crossbow => settings.sneak_crossbow,
    }
}

/// The factor of a skill on damage.
fn skill_mult(striker: &Striker, settings: &Settings) -> f32 {
    let (min, max) = match striker.is_player {
        true => (settings.player_skill_min, settings.player_skill_max),
        false => (settings.skill_min, settings.skill_max),
    };
    between(min, max, striker.skill)
}

/// What a weapon does before anything protects from it. The game shows this number too.
pub fn damage(weapon: Option<&Weapon>, striker: &Striker, settings: &Settings) -> f32 {
    weapon.map_or(striker.unarmed, |weapon| {
        weapon.damage * settings.weapon_mult * skill_mult(striker, settings)
    })
}

/// The armour of one worn thing with the skill in it.
pub fn armor(rating: f32, skill: f32, is_player: bool, settings: &Settings) -> f32 {
    let (min, max) = match is_player {
        true => (settings.player_armor_min, settings.player_armor_max),
        false => (settings.armor_min, settings.armor_max),
    };
    rating * between(min, max, skill)
}

/// The health that the player loses after a fall of this many units.
pub fn fall(height: f32, settings: &Settings) -> f32 {
    let too_far = (height - settings.fall_harmless).max(0.0);
    (too_far * settings.fall_mult).powf(settings.fall_exponent)
}

/// The stamina that a blow with power takes, by the weight of the weapon and the factor of the
/// attack.
///
/// STAND-IN(#1321): how the settings make the number is unverified.
pub fn power_cost(weight: f32, mult: f32, settings: &Settings) -> f32 {
    let usual = settings.attack_stamina + weight * settings.attack_stamina_weight;
    usual * settings.power_stamina * mult
}

/// How much a blow lets somebody reel, from 0 to 1. `offset` is that of the attack, and 0 for one
/// that no record describes: a usual blow lets nobody reel.
///
/// STAND-IN(#1321): that the settings with these names are the ones of the rule is unverified. Perks
/// are missing.
pub fn stagger(
    weapon: Option<&Weapon>,
    offset: f32,
    (mass, is_player): (f32, bool),
    settings: &Settings,
) -> f32 {
    let mass = mass
        * if is_player {
            settings.stagger_player
        } else {
            1.0
        };
    let holds = settings.stagger_base + settings.stagger_mass * mass;
    if holds <= 0.0 {
        return 0.0;
    }
    let heavy = (mass - settings.stagger_heavy).max(0.0) * settings.stagger_heavy_mult;
    let strength = weapon.map_or(1.0, |weapon| weapon.stagger);
    (strength * offset / holds - heavy).clamp(0.0, 1.0)
}

/// The stamina that it takes to keep this much damage away.
///
/// STAND-IN(#1321): how the settings make the number is unverified.
pub fn block_cost(blocked: f32, settings: &Settings) -> f32 {
    settings.block_stamina + blocked * settings.block_stamina_damage
}

fn blocked((guard, skill): (Guard, f32), is_power: bool, settings: &Settings) -> f32 {
    let skill = between(settings.armor_min, settings.armor_max, skill);
    let (value, scaling, base) = match guard {
        Guard::Shield(armor) => (armor, settings.shield_scaling, settings.shield_base),
        Guard::Weapon(damage) => (damage, settings.block_scaling, settings.block_base),
    };
    let part = skill * value * scaling * 0.01 + base;
    let power = if is_power {
        settings.block_power_mult
    } else {
        1.0
    };
    (part * power).clamp(0.0, settings.block_most * 0.01)
}

/// The part of a blow that armour keeps away.
pub fn protection(armor: f32, pieces: u8, settings: &Settings) -> f32 {
    let all = armor * settings.armor_scaling * 0.01 + f32::from(pieces) * settings.armor_per_piece;
    all.clamp(0.0, settings.armor_most * 0.01)
}

pub fn strike(
    striker: &Striker,
    blow: &Blow,
    target: &Target,
    difficulty: Difficulty,
    settings: &Settings,
) -> Harm {
    let weapon = blow.weapon.as_ref();
    let mut health = damage(weapon, striker, settings) * blow.mult;
    let hold = weapon.map_or(Hold::Hands, |weapon| weapon.hold);
    let sneak = (blow.is_sneak && striker.is_player).then(|| sneak_mult(hold, settings));
    health *= sneak.unwrap_or(1.0); // silent-ok: whoever is noticed strikes as usual.
    let chance = striker.critical * weapon.map_or(1.0, |weapon| weapon.critical_mult) * 0.01;
    let is_critical = blow.dice < chance;
    if is_critical {
        // Bare hands add their own damage once more.
        health += weapon.map_or(health, |weapon| weapon.critical_damage);
    }
    health *= 1.0 - protection(target.armor, target.pieces, settings);
    health *= 1.0 - target.resists.clamp(0.0, 100.0) * 0.01;
    let guarded = target.guard;
    let blocked = guarded.map(|guard| health * blocked(guard, blow.is_power, settings));
    // silent-ok: nothing is kept away without a guard.
    health -= blocked.unwrap_or(0.0);
    Harm {
        health: (health * difficulty.mult(target.is_player)).max(0.0),
        blocked,
        is_critical,
        sneak,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAYER: Striker = Striker {
        is_player: true,
        skill: 0.0,
        unarmed: 4.0,
        critical: 0.0,
    };

    const SWORD: Weapon = Weapon {
        hold: Hold::Sword,
        damage: 10.0,
        weight: 9.0,
        speed: 1.0,
        reach: 1.0,
        stagger: 0.75,
        skill: Some(6),
        resisted_by: None,
        critical_damage: 5.0,
        critical_mult: 1.0,
    };

    const BLOW: Blow = Blow {
        weapon: Some(SWORD),
        mult: 1.0,
        is_power: false,
        is_sneak: false,
        dice: 0.5,
    };

    fn health(striker: Striker, blow: Blow, target: Target) -> f32 {
        let harm = strike(
            &striker,
            &blow,
            &target,
            Difficulty::default(),
            &Settings::default(),
        );
        (harm.health * 1000.0).round() / 1000.0
    }

    #[test]
    fn strong_blows_let_light_ones_reel() {
        let reels = |weapon, offset, mass, is_player| {
            stagger(weapon, offset, (mass, is_player), &Settings::default())
        };
        assert_eq!(reels(Some(&SWORD), 0.0, 1.0, false), 0.0);
        assert_eq!(reels(Some(&SWORD), 1.0, 1.0, false), 0.75);
        assert_eq!(reels(None, 1.5, 1.0, false), 1.0);
        // A giant is too heavy for a sword.
        assert_eq!(reels(Some(&SWORD), 1.0, 4.0, false), 0.0);
        assert!((reels(None, 1.0, 1.0, true) - 0.34).abs() < 1e-6);
        assert_eq!(reels(None, 1.0, 0.0, false), 0.0);
    }

    #[test]
    fn skill_makes_a_blow_harder() {
        let nobody = Target::default();
        assert_eq!(health(PLAYER, BLOW, nobody), 10.0);
        let skill = 100.0;
        assert_eq!(health(Striker { skill, ..PLAYER }, BLOW, nobody), 15.0);
        let other = Striker {
            skill,
            is_player: false,
            ..PLAYER
        };
        assert_eq!(health(other, BLOW, nobody), 30.0);
        let hands = Blow {
            weapon: None,
            ..BLOW
        };
        assert_eq!(health(PLAYER, hands, nobody), 4.0);
    }

    #[test]
    fn armor_protects_up_to_a_limit() {
        let worn = |armor, pieces| Target {
            armor,
            pieces,
            ..Target::default()
        };
        // 100 x 0.12 % and 4 x 3 %.
        assert_eq!(health(PLAYER, BLOW, worn(100.0, 4)), 7.6);
        assert_eq!(health(PLAYER, BLOW, worn(5000.0, 4)), 2.0);
    }

    #[test]
    fn a_guard_takes_a_part() {
        let guarded = |guard| Target {
            guard: Some((guard, 0.0)),
            ..Target::default()
        };
        // 20 x 0.2 % and 45 %.
        let shield = guarded(Guard::Shield(20.0));
        assert_eq!(health(PLAYER, BLOW, shield), 5.1);
        let weapon = guarded(Guard::Weapon(10.0));
        assert_eq!(health(PLAYER, BLOW, weapon), 6.8);
        let power = Blow {
            is_power: true,
            ..BLOW
        };
        assert_eq!(health(PLAYER, power, weapon), 7.888);
    }

    #[test]
    fn sneaking_and_luck_add_to_it() {
        let sneak = Blow {
            is_sneak: true,
            ..BLOW
        };
        let nobody = Target::default();
        assert_eq!(health(PLAYER, sneak, nobody), 30.0);
        let other = Striker {
            is_player: false,
            ..PLAYER
        };
        assert_eq!(health(other, sneak, nobody), 10.0);
        let lucky = Striker {
            critical: 60.0,
            ..PLAYER
        };
        assert_eq!(health(lucky, BLOW, nobody), 15.0);
    }

    #[test]
    fn a_harder_game_hurts_the_player_more() {
        let hurt = |is_player, hard| {
            let target = Target {
                is_player,
                ..Target::default()
            };
            let hard = Difficulty(hard);
            strike(&PLAYER, &BLOW, &target, hard, &Settings::default()).health
        };
        assert_eq!([hurt(true, 0), hurt(true, 5)], [5.0, 30.0]);
        assert_eq!([hurt(false, 0), hurt(false, 5)], [20.0, 2.5]);
        assert_eq!(hurt(false, 99), 2.5);
    }

    #[test]
    fn only_a_deep_fall_hurts() {
        let settings = Settings::default();
        assert_eq!(fall(-50.0, &settings), 0.0);
        assert_eq!(fall(600.0, &settings), 0.0);
        let harm = fall(1_000.0, &settings);
        assert!((harm - 210.4).abs() < 0.5, "{harm}");
    }
}
