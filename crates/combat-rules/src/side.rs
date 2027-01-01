//! Who is on whose side, and who begins a fight.

use crate::{Settings, hit::protection};
use std::collections::HashMap;

/// How one faction stands to another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stance {
    #[default]
    Neutral,
    Enemy,
    Ally,
    Friend,
}

impl Stance {
    fn of(number: u32) -> Option<Self> {
        Some(match number {
            0 => Self::Neutral,
            1 => Self::Enemy,
            2 => Self::Ally,
            3 => Self::Friend,
            _ => return None,
        })
    }
}

/// The stances that the record of a faction names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Faction(HashMap<u32, Stance>);

impl Faction {
    pub fn read<'a>(fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) -> Self {
        let relations = fields.into_iter().filter(|(tag, _)| *tag == b"XNAM");
        let relations = relations.filter_map(|(_, data)| {
            let number = |at: usize| {
                let bytes = data.get(at..)?.first_chunk()?;
                Some(u32::from_le_bytes(*bytes))
            };
            Some((number(0)?, Stance::of(number(8)?)?))
        });
        Self(relations.collect())
    }
}

/// How two people with these factions stand to each other.
///
/// STAND-IN(#1321): what the game does when their factions do not agree is unverified. Here allies
/// and friends count before enemies.
pub fn stance(one: &[u32], other: &[u32], factions: &HashMap<u32, Faction>) -> Stance {
    let named = |from: &[u32], to: &[u32]| {
        let all = from.iter().filter_map(|faction| factions.get(faction));
        let to = to.to_vec();
        all.flat_map(move |faction| to.clone().into_iter().filter_map(|it| faction.0.get(&it)))
            .copied()
            .collect::<Vec<_>>()
    };
    let all = [named(one, other), named(other, one)].concat();
    let order = [Stance::Ally, Stance::Friend, Stance::Enemy];
    let found = order.into_iter().find(|stance| all.contains(stance));
    found.unwrap_or_default() // silent-ok: factions that say nothing of each other are neutral.
}

/// The field `AIDT` of somebody.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Temper {
    /// From 0 for those who only defend themselves to 3 for those who attack everybody.
    pub aggression: u8,
    /// From 0 for those who always flee to 4 for those who never do.
    pub confidence: u8,
    /// 1 helps allies, and 2 helps friends too.
    pub assistance: u8,
    /// Attacks at once only within this distance, if it is given.
    pub attacks_within: Option<u32>,
}

impl Temper {
    pub fn read(data: &[u8]) -> Option<Self> {
        let attacks_within = match data.get(6)? {
            0 => None,
            _ => data.get(16..20).and_then(|bytes| bytes.first_chunk()),
        };
        Some(Self {
            aggression: *data.first()?,
            confidence: *data.get(1)?,
            assistance: *data.get(5)?,
            attacks_within: attacks_within.map(|bytes| u32::from_le_bytes(*bytes)),
        })
    }

    /// Whether they attack somebody with whom they stand so, once they notice them.
    pub fn attacks(&self, stance: Stance) -> bool {
        match stance {
            Stance::Enemy => self.aggression >= 1,
            Stance::Neutral => self.aggression >= 2,
            Stance::Ally | Stance::Friend => self.aggression >= 3,
        }
    }

    /// Whether they flee if their side has this part of the threat of the other side. Whoever attacks
    /// everybody never does.
    ///
    /// STAND-IN(#1321): the limits are unverified. The game describes the confidence in words: with 0
    /// they always flee, with 1 unless they are stronger, with 2 if outmatched, with 3 only if
    /// severely outmatched, and with 4 never.
    pub fn flees(&self, ratio: f32) -> bool {
        self.aggression < 3
            && match self.confidence {
                0 => true,
                1 => ratio < 1.0,
                2 => ratio < 0.5,
                3 => ratio < 0.25,
                _ => false,
            }
    }

    /// Whether they join the fight of somebody with whom they stand so.
    pub fn helps(&self, stance: Stance) -> bool {
        match stance {
            Stance::Ally => self.assistance >= 1,
            Stance::Friend => self.assistance >= 2,
            Stance::Neutral | Stance::Enemy => false,
        }
    }
}

/// How dangerous somebody is: by the damage that they do, the health that they have left, and their
/// armour with the number of its pieces.
pub fn threat(damage: f32, health: f32, (armor, pieces): (f32, u8), settings: &Settings) -> f32 {
    // silent-ok: a setting of 100 lets nothing through, and then the health alone counts.
    let open = 1.0 - protection(armor, pieces, settings);
    damage * health / if open > 0.0 { open } else { 1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn faction(relations: &[(u32, u32)]) -> Faction {
        let data: Vec<Vec<u8>> = (relations.iter())
            .map(|(other, stance)| [*other, 0, *stance].map(u32::to_le_bytes).concat())
            .collect();
        Faction::read(data.iter().map(|data| (&b"XNAM"[..], &data[..])))
    }

    #[test]
    fn a_wolf_hunts_deer_and_leaves_its_pack_alone() {
        const WOLVES: u32 = 1;
        const HUNTERS: u32 = 2;
        const PREY: u32 = 3;
        let factions = HashMap::from([
            (WOLVES, faction(&[(WOLVES, 2)])),
            (HUNTERS, faction(&[(HUNTERS, 3), (PREY, 1)])),
        ]);
        let wolf = [WOLVES, HUNTERS];
        assert_eq!(stance(&wolf, &wolf, &factions), Stance::Ally);
        assert_eq!(stance(&wolf, &[PREY], &factions), Stance::Enemy);
        assert_eq!(stance(&[PREY], &wolf, &factions), Stance::Enemy);
        assert_eq!(stance(&wolf, &[HUNTERS], &factions), Stance::Friend);
        assert_eq!(stance(&wolf, &[9], &factions), Stance::Neutral);
    }

    #[test]
    fn the_weaker_side_flees_by_its_confidence() {
        let settings = Settings::default();
        let bare = threat(10.0, 50.0, (0.0, 0), &settings);
        assert_eq!(bare, 500.0);
        assert!(threat(10.0, 50.0, (100.0, 4), &settings) > bare);
        let temper = |aggression, confidence| Temper {
            aggression,
            confidence,
            ..Temper::default()
        };
        let who = |ratio| [0, 1, 2, 3, 4].map(|confidence| temper(1, confidence).flees(ratio));
        assert!(!temper(3, 0).flees(0.1), "the frenzied know no fear");
        assert_eq!(who(2.0), [true, false, false, false, false]);
        assert_eq!(who(0.7), [true, true, false, false, false]);
        assert_eq!(who(0.1), [true, true, true, true, false]);
    }

    #[test]
    fn a_temper_says_whom_somebody_attacks_and_helps() {
        let mut data = vec![1, 4, 50, 0, 0, 1, 1, 0];
        data.extend([3000, 1500, 1000].map(u32::to_le_bytes).concat());
        let temper = Temper::read(&data).unwrap();
        assert_eq!(temper.attacks_within, Some(1000));
        assert!(temper.attacks(Stance::Enemy) && !temper.attacks(Stance::Neutral));
        assert!(temper.helps(Stance::Ally) && !temper.helps(Stance::Friend));
        data[6] = 0;
        assert_eq!(Temper::read(&data).unwrap().attacks_within, None);
        assert_eq!(Temper::read(&[1, 2]), None);
    }
}
