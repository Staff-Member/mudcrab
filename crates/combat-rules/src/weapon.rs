//! What weapons and attacks are like.

use crate::{bytes, float};

/// How a weapon is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Hold {
    #[default]
    Hands,
    Sword,
    Dagger,
    Axe,
    Mace,
    GreatSword,
    /// Battle axes and war hammers.
    GreatAxe,
    Bow,
    Staff,
    Crossbow,
}

impl Hold {
    fn of(number: u8) -> Option<Self> {
        const ALL: [Hold; 10] = [
            Hold::Hands,
            Hold::Sword,
            Hold::Dagger,
            Hold::Axe,
            Hold::Mace,
            Hold::GreatSword,
            Hold::GreatAxe,
            Hold::Bow,
            Hold::Staff,
            Hold::Crossbow,
        ];
        ALL.get(usize::from(number)).copied()
    }

    /// Whether it needs both hands.
    pub fn is_big(self) -> bool {
        matches!(
            self,
            Self::GreatSword | Self::GreatAxe | Self::Bow | Self::Crossbow
        )
    }

    pub fn shoots(self) -> bool {
        matches!(self, Self::Bow | Self::Staff | Self::Crossbow)
    }
}

/// A weapon as its record has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Weapon {
    pub hold: Hold,
    pub damage: f32,
    pub weight: f32,
    pub speed: f32,
    /// In lengths of a usual weapon.
    pub reach: f32,
    pub stagger: f32,
    /// The number of its skill among the values of an actor.
    pub skill: Option<usize>,
    /// The number of the value that protects from it.
    pub resisted_by: Option<usize>,
    pub critical_damage: f32,
    pub critical_mult: f32,
}

impl Weapon {
    /// Reads the fields `DATA`, `DNAM` and `CRDT` of a weapon.
    pub fn read(data: &[u8], looks: &[u8], critical: Option<&[u8]>) -> Option<Self> {
        let value = |at| -> Option<usize> {
            let number = i32::from_le_bytes(bytes(looks, at)?);
            usize::try_from(number).ok() // silent-ok: a negative number means none.
        };
        Some(Self {
            hold: Hold::of(*looks.first()?)?,
            damage: u16::from_le_bytes(bytes(data, 8)?).into(),
            weight: float(data, 4)?,
            speed: float(looks, 4)?,
            reach: float(looks, 8)?,
            stagger: float(looks, 96).unwrap_or(0.0),
            skill: value(76),
            resisted_by: value(88),
            critical_damage: critical
                .and_then(|critical| bytes(critical, 0))
                .map_or(0.0, |damage| u16::from_le_bytes(damage).into()),
            critical_mult: critical
                .and_then(|critical| float(critical, 4))
                .unwrap_or(0.0),
        })
    }
}

/// One way in which a race strikes.
#[derive(Debug, Clone, PartialEq)]
pub struct Attack {
    /// What the animations call it.
    pub event: String,
    pub damage_mult: f32,
    pub chance: f32,
    pub is_power: bool,
    pub is_bash: bool,
    /// Strikes with the left hand.
    pub is_left: bool,
    /// Where it goes, and how far to each side it still hits, in degrees.
    pub angle: f32,
    pub width: f32,
    pub stagger: f32,
    pub stamina_mult: f32,
}

impl Attack {
    /// Reads the field `ATKD` with the name from the field `ATKE` after it.
    pub fn read(data: &[u8], event: &[u8]) -> Option<Self> {
        const BASH: u32 = 0x2;
        const POWER: u32 = 0x4;
        const LEFT: u32 = 0x8;
        let flags = u32::from_le_bytes(bytes(data, 12)?);
        let event = event.split(|byte| *byte == 0).next()?;
        Some(Self {
            event: String::from_utf8_lossy(event).to_lowercase(),
            damage_mult: float(data, 0)?,
            chance: float(data, 4)?,
            is_power: flags & POWER != 0,
            is_bash: flags & BASH != 0,
            is_left: flags & LEFT != 0,
            angle: float(data, 16)?,
            width: float(data, 20)?,
            stagger: float(data, 24)?,
            stamina_mult: float(data, 40)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(parts: &[u32]) -> Vec<u8> {
        parts.iter().flat_map(|part| part.to_le_bytes()).collect()
    }

    #[test]
    fn a_weapon_is_read_from_its_fields() {
        let data = [bytes(&[25, 9.0f32.to_bits()]), vec![7, 0]].concat();
        let mut looks = vec![0; 100];
        looks[0] = 1;
        looks[4..8].copy_from_slice(&1.25f32.to_le_bytes());
        looks[8..12].copy_from_slice(&0.7f32.to_le_bytes());
        looks[76..80].copy_from_slice(&6i32.to_le_bytes());
        looks[88..92].copy_from_slice(&(-1i32).to_le_bytes());
        looks[96..100].copy_from_slice(&0.75f32.to_le_bytes());
        let critical = [vec![3, 0, 0, 0], bytes(&[1.0f32.to_bits()])].concat();
        let sword = Weapon::read(&data, &looks, Some(&critical)).unwrap();
        let expected = Weapon {
            hold: Hold::Sword,
            damage: 7.0,
            weight: 9.0,
            speed: 1.25,
            reach: 0.7,
            stagger: 0.75,
            skill: Some(6),
            resisted_by: None,
            critical_damage: 3.0,
            critical_mult: 1.0,
        };
        assert_eq!(sword, expected);
        looks[0] = 77;
        assert_eq!(Weapon::read(&data, &looks, None), None);
    }

    #[test]
    fn an_attack_is_read_with_its_name() {
        let one = 1.0f32.to_bits();
        let data = bytes(&[
            2.0f32.to_bits(),
            one,
            0,
            0x4,
            0,
            35.0f32.to_bits(),
            one,
            0,
            0,
            0,
            one,
        ]);
        let attack = Attack::read(&data, b"attackPowerStartForward\0").unwrap();
        assert_eq!(attack.event, "attackpowerstartforward");
        assert!(attack.is_power && !attack.is_bash);
        assert_eq!((attack.damage_mult, attack.width), (2.0, 35.0));
        assert_eq!(Attack::read(&data[..40], b"x\0"), None);
    }
}
