//! Picking pockets: how likely it is that nobody feels it.
//!
//! STAND-IN(#1321): the numbers are the game's settings. How they are put together follows from
//! their names and is unverified. So is that it does not matter whether the other one looks.

/// `fPickPocketActorSkillBase`, `fPickPocketActorSkillMult`.
const SKILL: [f32; 2] = [20.0, 1.0];
/// `fPickPocketTargetSkillBase`, `fPickPocketTargetSkillMult`.
const OTHERS_SKILL: [f32; 2] = [20.0, -0.25];
/// `fPickPocketAmountMult`, for each gold of the value.
const VALUE: f32 = -0.1;
/// `fPickPocketWeightMult`.
const WEIGHT: f32 = -4.0;
/// `fPickPocketMinChance`, `fPickPocketMaxChance`.
const LEAST: f32 = 0.0;
const MOST: f32 = 90.0;
/// `fPickpocketSkillUsesCurve`.
const CURVE: f32 = 0.8;

/// The chance in hundredths before perks. `value` and `weight` are those of everything that is taken
/// at once.
pub fn chance(skill: f32, others_skill: f32, value: f32, weight: f32) -> f32 {
    let skills = SKILL[0] + SKILL[1] * skill + OTHERS_SKILL[0] + OTHERS_SKILL[1] * others_skill;
    skills + VALUE * value + WEIGHT * weight
}

/// The chance after perks, as it is rolled for. Nobody is ever sure.
pub fn limited(chance: f32) -> f32 {
    chance.clamp(LEAST, MOST)
}

/// How much practice it is to take something of this value.
pub fn practice(value: f32) -> f32 {
    value.max(1.0).powf(CURVE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heavy_and_dear_things_are_felt_sooner() {
        let ring = chance(15.0, 15.0, 10.0, 0.5);
        assert!((ring - 48.25).abs() < 0.01);
        assert!(chance(15.0, 15.0, 500.0, 0.5) < ring);
        assert!(chance(15.0, 15.0, 10.0, 5.0) < ring);
        assert!(chance(50.0, 15.0, 10.0, 0.5) > ring);
        assert!(chance(15.0, 60.0, 10.0, 0.5) < ring);
        assert_eq!(limited(chance(100.0, 0.0, 0.0, 0.0)), 90.0);
        assert_eq!(limited(chance(15.0, 15.0, 9_000.0, 20.0)), 0.0);
        assert!(practice(100.0) < 100.0 && practice(0.0) == 1.0);
    }
}
