//! What can be carried.

use crate::{
    effect::{self, Effect},
    worn::Places,
};

/// The kinds of things that a container can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Weapon,
    Ammo,
    Armor,
    Potion,
    Scroll,
    Ingredient,
    Book,
    Key,
    SoulGem,
    Light,
    Misc,
}

impl Kind {
    /// The kind of a record by its type. `None` for what nobody can carry.
    pub fn of(record_type: &[u8]) -> Option<Self> {
        Some(match record_type {
            b"WEAP" => Self::Weapon,
            b"AMMO" => Self::Ammo,
            b"ARMO" => Self::Armor,
            b"ALCH" => Self::Potion,
            b"SCRL" => Self::Scroll,
            b"INGR" => Self::Ingredient,
            b"BOOK" => Self::Book,
            b"KEYM" => Self::Key,
            b"SLGM" => Self::SoulGem,
            b"LIGH" => Self::Light,
            b"MISC" | b"APPA" => Self::Misc,
            _ => return None,
        })
    }
}

/// What a thing is good for in a fight, before the skills of who uses it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Strength {
    Damage(f32),
    Armor(f32),
}

/// One thing, apart from who has it.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub kind: Kind,
    /// Empty for things that the game never shows, as the weapon of bare hands.
    pub name: String,
    pub value: u32,
    pub weight: f32,
    pub strength: Option<Strength>,
    /// Whether it is eaten or drunk as a meal, and no potion.
    pub is_food: bool,
    /// Whether it is for a blade and not for drinking.
    pub is_poison: bool,
    /// What it does to whoever eats, drinks or reads it.
    pub effects: Vec<Effect>,
    /// The sound of eating or drinking it.
    pub used: Option<u32>,
    /// What it takes when it is worn or held.
    ///
    /// STAND-IN(#563): a weapon for one hand is always in the right one.
    pub places: Places,
    /// Whether armour is heavy or light. Clothes are neither.
    pub is_heavy: Option<bool>,
    /// Sounds of taking it and of putting it down.
    pub taken: Option<u32>,
    pub put: Option<u32>,
}

impl Item {
    /// Reads a thing from its record. `None` for what nobody can carry, as a lamp on a wall.
    pub fn read<'a>(
        record_type: &[u8],
        fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])> + Clone,
    ) -> Option<Self> {
        let kind = Kind::of(record_type)?;
        let effects = match kind {
            Kind::Potion | Kind::Scroll | Kind::Ingredient => effect::effects(fields.clone()),
            _ => Vec::new(),
        };
        let (mut name, mut data, mut potion) = (None, None, None);
        let (mut taken, mut put) = (None, None);
        let (mut armor, mut body, mut looks) = (None, None, None);
        for (tag, field) in fields {
            match tag {
                b"FULL" => name = name.or(Some(text(field))),
                b"DATA" => data = data.or(Some(field)),
                b"YNAM" => taken = long(field, 0).filter(|sound| *sound != 0),
                b"ZNAM" => put = long(field, 0).filter(|sound| *sound != 0),
                b"DNAM" if kind == Kind::Armor => armor = long(field, 0),
                // The older field has flags before the kind.
                b"BOD2" => body = long(field, 0).map(|places| (places, long(field, 4))),
                // Its oldest form does not say how heavy it is.
                b"BODT" => body = long(field, 0).map(|places| (places, long(field, 8))),
                b"DNAM" if kind == Kind::Weapon => looks = field.first().copied(),
                b"ENIT" => potion = potion.or(Some(field)),
                _ => {}
            }
        }
        let data = data.unwrap_or_default();
        // Where the value and the weight lie.
        let (value, weight) = match kind {
            Kind::Potion => (long(potion.unwrap_or_default(), 0), float(data, 0)),
            // The oldest form of the record has no weight.
            Kind::Ammo => (long(data, 12), float(data, 16)),
            Kind::Book => (long(data, 8), float(data, 12)),
            Kind::Light => {
                const CARRIED: u32 = 0x2;
                if long(data, 12)? & CARRIED == 0 {
                    return None;
                }
                (long(data, 40), float(data, 44))
            }
            _ => (long(data, 0), float(data, 4)),
        };
        const FOOD: u32 = 0x2;
        const POISON: u32 = 0x2_0000;
        let potion = potion.filter(|_| kind == Kind::Potion);
        let used = potion.and_then(|potion| long(potion, 16));
        // silent-ok: a potion without the field has no marks.
        let marks = potion.and_then(|potion| long(potion, 4)).unwrap_or(0);
        let strength = match kind {
            Kind::Weapon => short(data, 8).map(|damage| Strength::Damage(damage.into())),
            Kind::Ammo => float(data, 8).map(Strength::Damage),
            // The record counts in hundredths.
            Kind::Armor => armor.map(|armor| Strength::Armor(armor as f32 / 100.0)),
            _ => None,
        };
        let places = match kind {
            // Great swords, great axes, bows and crossbows.
            Kind::Weapon if matches!(looks, Some(5..=7 | 9)) => Places::BOTH,
            Kind::Weapon => Places::RIGHT,
            Kind::Ammo => Places::QUIVER,
            // silent-ok: armour without places cannot be worn.
            Kind::Armor => Places::of_body(body.map_or(0, |(places, _)| places)),
            _ => Places::default(),
        };
        let is_heavy = body.and_then(|(_, kind)| match kind? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        });
        Some(Self {
            kind,
            name: name.unwrap_or_default(),
            value: value.unwrap_or(0),
            weight: weight.filter(|weight| weight.is_finite()).unwrap_or(0.0),
            strength,
            places,
            is_heavy: is_heavy.filter(|_| kind == Kind::Armor),
            is_food: marks & FOOD != 0,
            is_poison: marks & POISON != 0,
            effects,
            used: used.filter(|sound| *sound != 0),
            taken,
            put,
        })
    }
}

fn short(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..)?.first_chunk()?;
    Some(u16::from_le_bytes(*bytes))
}

pub(crate) fn long(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..)?.first_chunk()?;
    Some(u32::from_le_bytes(*bytes))
}

pub(crate) fn float(data: &[u8], at: usize) -> Option<f32> {
    long(data, at).map(f32::from_bits)
}

/// The game's own texts end with a zero.
pub(crate) fn text(data: &[u8]) -> String {
    let end = data.iter().position(|byte| *byte == 0);
    String::from_utf8_lossy(&data[..end.unwrap_or(data.len())]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(record_type: &[u8; 4], fields: &[(&[u8; 4], Vec<u8>)]) -> Option<Item> {
        let fields = fields.iter().map(|(tag, data)| (&tag[..], &data[..]));
        Item::read(record_type, fields)
    }

    fn bytes(parts: &[u32]) -> Vec<u8> {
        parts.iter().flat_map(|part| part.to_le_bytes()).collect()
    }

    #[test]
    fn value_and_weight_lie_where_the_kind_has_them() {
        let half = 0.5f32.to_bits();
        let named = |rest: &[(&'static [u8; 4], Vec<u8>)]| {
            let mut fields = vec![(b"FULL", b"Thing\0".to_vec()), (b"YNAM", bytes(&[9]))];
            fields.extend(rest.iter().cloned());
            fields
        };
        let cases: [(&[u8; 4], _, Kind); 5] = [
            (b"MISC", vec![(b"DATA", bytes(&[7, half]))], Kind::Misc),
            (
                b"BOOK",
                vec![(b"DATA", bytes(&[1, 0, 7, half]))],
                Kind::Book,
            ),
            (
                b"ALCH",
                vec![(b"DATA", bytes(&[half])), (b"ENIT", bytes(&[7, 1]))],
                Kind::Potion,
            ),
            (
                b"AMMO",
                vec![(b"DATA", bytes(&[1, 2, 3, 7, half]))],
                Kind::Ammo,
            ),
            (
                b"LIGH",
                vec![(b"DATA", bytes(&[1, 2, 3, 0x2, 5, 6, 8, 9, 10, 11, 7, half]))],
                Kind::Light,
            ),
        ];
        for (record_type, fields, kind) in cases {
            let item = read(record_type, &named(&fields)).unwrap();
            let expected = Item {
                kind,
                name: "Thing".into(),
                value: 7,
                weight: 0.5,
                strength: (kind == Kind::Ammo).then_some(Strength::Damage(f32::from_bits(3))),
                places: match kind {
                    Kind::Ammo => Places::QUIVER,
                    _ => Places::default(),
                },
                is_heavy: None,
                is_food: false,
                is_poison: false,
                effects: Vec::new(),
                used: None,
                taken: Some(9),
                put: None,
            };
            assert_eq!(item, expected);
        }
    }

    #[test]
    fn weapons_and_armor_have_a_strength() {
        let sword = [bytes(&[25, 9.0f32.to_bits()]), vec![7, 0]].concat();
        let sword = read(b"WEAP", &[(b"DATA", sword)]).unwrap();
        assert_eq!(sword.strength, Some(Strength::Damage(7.0)));
        assert_eq!((sword.places, sword.is_heavy), (Places::RIGHT, None));
        let fields = [(b"DNAM", bytes(&[2050])), (b"BOD2", bytes(&[0x4, 1]))];
        let armor = read(b"ARMO", &fields).unwrap();
        assert_eq!(armor.strength, Some(Strength::Armor(20.5)));
        assert_eq!(armor.places, Places::of_body(0x4));
        assert_eq!(armor.is_heavy, Some(true));
        let clothes = read(b"ARMO", &[(b"BODT", bytes(&[0x2, 0, 2]))]).unwrap();
        assert_eq!(clothes.places, Places::of_body(0x2));
        assert_eq!(clothes.is_heavy, None);
        let old = read(b"ARMO", &[(b"BODT", bytes(&[0x2, 0]))]).unwrap();
        assert_eq!((old.places, old.is_heavy), (Places::of_body(0x2), None));
    }

    #[test]
    fn a_meal_is_no_potion() {
        let bread = read(b"ALCH", &[(b"ENIT", bytes(&[2, 0x3]))]).unwrap();
        assert!(bread.is_food);
        let potion = read(b"ALCH", &[(b"ENIT", bytes(&[2, 0x1]))]).unwrap();
        assert!(!potion.is_food);
    }

    #[test]
    fn a_lamp_on_the_wall_stays_there() {
        assert_eq!(read(b"LIGH", &[(b"DATA", bytes(&[0; 12]))]), None);
        assert_eq!(read(b"LIGH", &[]), None);
        assert_eq!(read(b"STAT", &[]), None);
    }

    #[test]
    fn a_damaged_record_is_worth_nothing() {
        let item = read(b"WEAP", &[(b"DATA", vec![1, 2])]).unwrap();
        assert_eq!((item.value, item.weight), (0, 0.0));
        let heavy = bytes(&[1, f32::NAN.to_bits()]);
        assert_eq!(read(b"WEAP", &[(b"DATA", heavy)]).unwrap().weight, 0.0);
    }
}
