//! What can be made at a bench, and of what.

use crate::item::long;

/// Forms and how many of each.
type Counts = Vec<(u32, u32)>;

/// A condition of a recipe.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Condition {
    /// It is enough if this one or the next one holds.
    or: bool,
    comparison: u8,
    than: f32,
    function: u16,
    form: u32,
}

impl Condition {
    fn read(field: &[u8]) -> Option<Self> {
        let flags = *field.first()?;
        let function = long(field, 8)?.to_le_bytes();
        Some(Self {
            or: flags & 1 != 0,
            comparison: flags >> 5,
            than: f32::from_bits(long(field, 4)?),
            function: u16::from_le_bytes([function[0], function[1]]),
            form: long(field, 12)?,
        })
    }

    fn holds(&self, value: f32) -> bool {
        match self.comparison {
            0 => value == self.than,
            1 => value != self.than,
            2 => value > self.than,
            3 => value >= self.than,
            4 => value < self.than,
            5 => value <= self.than,
            _ => false,
        }
    }
}

/// One thing that can be made.
#[derive(Debug, Clone, PartialEq)]
pub struct Recipe {
    pub makes: u32,
    pub count: u32,
    /// The keyword of the benches where it is made.
    pub bench: u32,
    pub needs: Counts,
    conditions: Vec<Condition>,
}

impl Recipe {
    /// Reads the fields of a `COBJ` record. `None` if it makes nothing.
    pub fn read<'a>(fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) -> Option<Self> {
        let (mut makes, mut bench, mut count) = (None, None, 1);
        let (mut needs, mut conditions) = (Counts::new(), Vec::new());
        for (tag, field) in fields {
            match tag {
                b"CNAM" => makes = long(field, 0),
                b"BNAM" => bench = long(field, 0),
                b"NAM1" => {
                    let number = field.first_chunk::<2>()?;
                    count = u32::from(u16::from_le_bytes(*number)).max(1);
                }
                b"CNTO" => needs.push((long(field, 0)?, long(field, 4)?)),
                b"CTDA" => conditions.push(Condition::read(field)?),
                _ => {}
            }
        }
        Some(Self {
            makes: makes.filter(|form| *form != 0)?,
            count,
            bench: bench?,
            needs,
            conditions,
        })
    }

    /// Whether its conditions hold. `value` answers a function for a form; what it does not know
    /// counts as not held.
    pub fn is_open(&self, value: impl Fn(u16, u32) -> Option<f32>) -> bool {
        let mut any = false;
        for (at, condition) in self.conditions.iter().enumerate() {
            let value = value(condition.function, condition.form);
            any |= value.is_some_and(|value| condition.holds(value));
            let is_last = at + 1 == self.conditions.len();
            if !condition.or || is_last {
                if !any {
                    return false;
                }
                any = false;
            }
        }
        true
    }

    /// Whether everything is there that it needs.
    pub fn is_enough(&self, has: impl Fn(u32) -> u32) -> bool {
        self.needs.iter().all(|(form, count)| has(*form) >= *count)
    }
}

/// How much making a thing of this value teaches (UESP, Smithing).
#[must_use]
pub fn practice(value: f32) -> f32 {
    3.0 * value.max(0.0).powf(0.65) + 25.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn condition(flags: u8, function: u16, form: u32, than: f32) -> Vec<u8> {
        let mut field = vec![flags, 0, 0, 0];
        field.extend(than.to_le_bytes());
        field.extend(u32::from(function).to_le_bytes());
        field.extend(form.to_le_bytes());
        field
    }

    fn recipe(conditions: &[Vec<u8>]) -> Recipe {
        let need = [7_u32.to_le_bytes(), 2_u32.to_le_bytes()].concat();
        let (makes, bench) = (1_u32.to_le_bytes(), 9_u32.to_le_bytes());
        let mut fields: Vec<(&[u8], &[u8])> = vec![
            (b"CNTO", &need),
            (b"CNAM", &makes),
            (b"BNAM", &bench),
            (b"NAM1", &[24, 0]),
        ];
        fields.extend(conditions.iter().map(|it| (&b"CTDA"[..], it.as_slice())));
        Recipe::read(fields).unwrap()
    }

    #[test]
    fn a_recipe_says_what_it_makes_and_needs() {
        let recipe = recipe(&[]);
        assert_eq!((recipe.makes, recipe.count, recipe.bench), (1, 24, 9));
        assert!(!recipe.is_enough(|form| u32::from(form == 7)));
        assert!(recipe.is_enough(|form| if form == 7 { 2 } else { 0 }));
        assert!(recipe.is_open(|_, _| None));
    }

    #[test]
    fn one_of_several_conditions_can_be_enough() {
        let perk = |flags, form| condition(flags, 448, form, 1.0);
        let has = |own: u32| move |_: u16, form: u32| Some(f32::from(u8::from(form == own)));
        let either = recipe(&[perk(1, 5), perk(0, 6)]);
        assert!(either.is_open(has(5)) && either.is_open(has(6)) && !either.is_open(has(7)));
        let both = recipe(&[perk(0, 5), perk(0, 6)]);
        assert!(!both.is_open(has(5)) && !both.is_open(has(6)));
        // What nobody can answer does not hold.
        assert!(!recipe(&[perk(0, 5)]).is_open(|_, _| None));
    }
}
