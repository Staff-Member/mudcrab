//! Which armor models (`ARMA`) of an `ARMO` fit an actor's race.
//!
//! The converter's body and outfit catalogs and the engine's late body lookup share this rule.

/// `DefaultRace`: armatures of this race fit every race that has none of its own.
pub const DEFAULT_RACE: u32 = 0x0000_0019;

/// How an armature fits a race, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ArmatureFit {
    /// The armature names the race, as its own race or as an additional one.
    Race,
    /// The armature names the race whose armor this race wears (`RACE/RNAM`, "Armor race" in the
    /// xEdit TES5 definitions). The Creation Club mudcrabs and horker have only this link.
    ArmorRace,
    /// The armature is made for `DefaultRace`.
    Default,
}

impl ArmatureFit {
    /// `own` is `ARMA/RNAM`; `additional` holds the additional races (`ARMA/MODL`).
    pub fn find(
        race: u32,
        armor_race: Option<u32>,
        own: Option<u32>,
        additional: &[u32],
    ) -> Option<Self> {
        let names = |race: u32| race != 0 && (own == Some(race) || additional.contains(&race));
        if names(race) {
            Some(Self::Race)
        } else if armor_race.is_some_and(names) {
            Some(Self::ArmorRace)
        } else {
            (own == Some(DEFAULT_RACE)).then_some(Self::Default)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_armature_fits_its_races_then_the_armor_race_then_every_race() {
        let fit = |own, additional: &[u32]| ArmatureFit::find(7, Some(8), own, additional);
        assert_eq!(fit(Some(7), &[]), Some(ArmatureFit::Race));
        assert_eq!(fit(Some(9), &[7]), Some(ArmatureFit::Race));
        assert_eq!(fit(Some(8), &[]), Some(ArmatureFit::ArmorRace));
        assert_eq!(fit(None, &[9, 8]), Some(ArmatureFit::ArmorRace));
        assert_eq!(fit(Some(DEFAULT_RACE), &[]), Some(ArmatureFit::Default));
        assert_eq!(fit(Some(9), &[10]), None);
        assert_eq!(ArmatureFit::find(7, None, Some(8), &[]), None);
        assert_eq!(ArmatureFit::find(0, Some(0), Some(0), &[0]), None);
        assert!(ArmatureFit::Race < ArmatureFit::ArmorRace);
        assert!(ArmatureFit::ArmorRace < ArmatureFit::Default);
    }
}
