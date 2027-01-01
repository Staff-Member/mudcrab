//! The settings of the game that decide about fights.

/// Makes the settings with their names in the game and the values that its program has by itself.
macro_rules! settings {
    ($($(#[$doc:meta])* $field:ident = $name:literal, $default:expr;)*) => {
        #[derive(Debug, Clone, PartialEq)]
        pub struct Settings {
            $($(#[$doc])* pub $field: f32,)*
        }

        impl Default for Settings {
            fn default() -> Self {
                Self { $($field: $default,)* }
            }
        }

        impl Settings {
            /// Sets one by its name. `false` for a setting that is not needed here.
            pub fn set(&mut self, name: &str, value: f32) -> bool {
                match name {
                    $($name => self.$field = value,)*
                    _ => return false,
                }
                true
            }
        }
    };
}

settings! {
    weapon_mult = "fDamageWeaponMult", 1.0;
    player_skill_min = "fDamagePCSkillMin", 1.0;
    player_skill_max = "fDamagePCSkillMax", 1.5;
    skill_min = "fDamageSkillMin", 1.0;
    skill_max = "fDamageSkillMax", 3.0;
    armor_scaling = "fArmorScalingFactor", 0.12;
    armor_per_piece = "fArmorBaseFactor", 0.03;
    armor_most = "fMaxArmorRating", 80.0;
    player_armor_min = "fArmorRatingPCBase", 1.0;
    player_armor_max = "fArmorRatingPCMax", 1.4;
    armor_min = "fArmorRatingBase", 1.0;
    armor_max = "fArmorRatingMax", 2.5;
    shield_scaling = "fShieldScalingFactor", 0.2;
    shield_base = "fShieldBaseFactor", 0.45;
    block_scaling = "fBlockWeaponScaling", 0.2;
    block_base = "fBlockWeaponBase", 0.3;
    block_power_mult = "fBlockPowerAttackMult", 0.66;
    block_most = "fPlayerMaxResistance", 85.0;
    sneak_hands = "fCombatSneakHandMult", 2.0;
    sneak_sword = "fCombatSneak1HSwordMult", 3.0;
    sneak_dagger = "fCombatSneak1HDaggerMult", 3.0;
    sneak_axe = "fCombatSneak1HAxeMult", 3.0;
    sneak_mace = "fCombatSneak1HMaceMult", 3.0;
    sneak_great_sword = "fCombatSneak2HSwordMult", 2.0;
    sneak_great_axe = "fCombatSneak2HAxeMult", 2.0;
    sneak_bow = "fCombatSneakBowMult", 2.0;
    sneak_staff = "fCombatSneakStaffMult", 1.0;
    sneak_crossbow = "fCombatSneakCrossbowMult", 2.0;
    /// The length of a weapon with the reach 1, in units.
    reach = "fCombatDistance", 141.0;
    /// Health that somebody else than the player gets with each level.
    health_per_level = "fNPCHealthLevelBonus", 5.0;
    /// Points for health, magicka and stamina together with each level.
    points_per_level = "iAVDhmsLevelUp", 10.0;
    /// Points for all skills together with each level.
    skills_per_level = "iAVDSkillsLevelUp", 8.0;
    health_wait = "fDamagedHealthRegenDelay", 0.5;
    magicka_wait = "fDamagedMagickaRegenDelay", 0.5;
    stamina_wait = "fDamagedStaminaRegenDelay", 0.5;
    /// The longest that stamina waits before it comes back.
    stamina_wait_most = "fStaminaRegenDelayMax", 5.0;
    stagger_base = "fStaggerMassBase", 0.0;
    stagger_mass = "fStaggerMassMult", 1.0;
    /// From this mass on somebody reels less, by so much for each more of it.
    stagger_heavy = "fStaggerMassOffsetBase", 2.1;
    stagger_heavy_mult = "fStaggerMassOffsetMult", 0.15;
    stagger_player = "fStaggerPlayerMassMult", 2.5;
    attack_stamina = "fStaminaAttackWeaponBase", 20.0;
    attack_stamina_weight = "fStaminaAttackWeaponMult", 1.0;
    power_stamina = "fPowerAttackStaminaPenalty", 2.0;
    block_stamina = "fStaminaBlockBase", 0.0;
    block_stamina_damage = "fStaminaBlockDmgMult", 0.25;
    /// Units that the player falls without harm.
    fall_harmless = "fJumpFallHeightMin", 600.0;
    fall_mult = "fJumpFallHeightMult", 0.1;
    fall_exponent = "fJumpFallHeightExponent", 1.45;
    /// The damage of an arrow from a bow that is hardly drawn, and what drawing it adds.
    draw_base = "fDamageGunWeapCondBase", 0.66;
    draw_mult = "fDamageGunWeapCondMult", 0.34;
    notice_distance = "fSneakMaxDistance", 2_500.0;
    notice_outside = "fSneakExteriorDistanceMult", 2.1;
    notice_falloff = "fSneakDistanceAttenuationExponent", 2.0;
    behind_walls = "fSneakSoundLosMult", 0.3;
    notice_running = "fSneakRunningMult", 2.0;
    notice_weight = "fSneakEquippedWeightMult", 0.5;
    notice_weight_base = "fSneakEquippedWeightBase", 12.0;
    notice_sounds = "fSneakSoundsMult", 1.0;
    light_moving = "fSneakLightMoveMult", 0.01;
    light_running = "fSneakLightRunMult", 0.2;
    light_outside = "fSneakLightExteriorMult", 0.5;
    light_inside = "fSneakLightMult", 0.33;
    light_base = "fDetectionSneakLightMod", 15.0;
    notice_fight = "fSneakCombatMod", -0.4;
    notice_skill = "fSneakSkillMult", 0.5;
    notice_base = "fSneakBaseValue", -15.0;
    player_sneak_mult = "fPlayerDetectionSneakMult", 0.4;
    player_sneak_base = "fPlayerDetectionSneakBase", 10.0;
    /// How likely somebody strikes in one turn.
    strike_min = "fCombatAttackChanceMin", 0.05;
    strike_max = "fCombatAttackChanceMax", 1.0;
    strike_guarding_swing = "fCombatAttackChanceBlockingSwingMult", 0.0;
    strike_guarding_min = "fCombatAttackChanceBlockingMultMin", 0.2;
    strike_guarding_max = "fCombatAttackChanceBlockingMultMax", 0.67;
    strike_waited = "fCombatAttackChanceLastAttackBonus", 1.5;
    strike_waited_time = "fCombatAttackChanceLastAttackBonusTime", 5.0;
    parry_min = "fCombatBlockAttackChanceMin", 0.0;
    parry_max = "fCombatBlockAttackChanceMax", 1.0;
    guard_min = "fCombatBlockChanceMin", 0.0;
    guard_max = "fCombatBlockChanceMax", 1.0;
    guard_weapon = "fCombatBlockChanceWeaponMult", 0.25;
    /// Seconds after which whoever is not noticed any more is given up.
    lost_time = "fCombatDetectionLostRemoveTime", 30.0;
    /// Seconds without a blow after which nobody flees any more.
    flee_calm = "fAIFleeSuccessTimeout", 120.0;
    flee_outside = "fCombatFleeDistanceExterior", 4_096.0;
    flee_inside = "fCombatFleeDistanceInterior", 2_048.0;
    /// How fast they come back in a fight, as a part of the usual.
    fight_health = "fCombatHealthRegenRateMult", 0.0;
    fight_magicka = "fCombatMagickaRegenRateMult", 0.33;
    fight_stamina = "fCombatStaminaRegenRateMult", 0.35;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_is_found_by_its_name() {
        let mut settings = Settings::default();
        assert!(settings.set("fMaxArmorRating", 90.0));
        assert!(!settings.set("fJumpHeightMin", 1.0));
        assert_eq!(settings.armor_most, 90.0);
    }
}
