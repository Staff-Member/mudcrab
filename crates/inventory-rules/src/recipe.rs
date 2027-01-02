//! What can be made at a bench, and of what.

use crate::item::long;
use condition_rules::{
    Call, Comparison, ConditionItem, Facts, Flags, FormId, Operator, Parameter, RunOn, Scope,
    UnknownReason, Verdict, evaluate_until_failed,
};

/// Forms and how many of each.
type Counts = Vec<(u32, u32)>;

fn condition_item(field: &[u8]) -> Option<ConditionItem> {
    let flags = Flags(*field.first()? & 31);
    let operator = Operator::from_number(field[0] >> 5);
    if matches!(operator, Operator::Unrecognized(_)) {
        return None;
    }
    let rhs = long(field, 4)?;
    let form = long(field, 12)?;
    Some(ConditionItem {
        flags,
        operator,
        comparison: if flags.contains(Flags::USE_GLOBAL) {
            Comparison::Global(FormId(rhs))
        } else {
            Comparison::Value(f32::from_bits(rhs))
        },
        function: u16::from_le_bytes([field[8], field[9]]),
        parameters: [
            Parameter {
                raw: Some(form),
                form: Some(FormId(form)),
                text: None,
            },
            Parameter {
                raw: long(field, 16),
                ..Default::default()
            },
        ],
        // silent-ok: a record that is cut short asks about the subject.
        run_on: RunOn::from_number(long(field, 20).unwrap_or_default()),
        reference: long(field, 24).filter(|id| *id != 0).map(FormId),
        // silent-ok: nearly no condition has one.
        run_on_argument: long(field, 28).unwrap_or_default().cast_signed(),
    })
}

struct BenchFacts<F> {
    player: FormId,
    value: F,
}

impl<F: Fn(u16, u32) -> Option<f32>> Facts for BenchFacts<F> {
    fn function(&self, call: Call<'_>) -> Result<f32, UnknownReason> {
        let item = call.item;
        if call.scope.subject != Some(self.player)
            || item.flags.contains(Flags::USE_ALIASES)
            || item.flags.contains(Flags::USE_PACKAGE_DATA)
        {
            return Err(UnknownReason::Fact("recipe context"));
        }
        let form = item.parameters[0]
            .form
            .ok_or(UnknownReason::ParameterMissing(0))?;
        (self.value)(item.function, form.0).ok_or(UnknownReason::Function)
    }

    fn global(&self, _: FormId) -> Option<f32> {
        None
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
    conditions: Vec<ConditionItem>,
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
                b"CNTO" => {
                    // The same form can occur more than once. Check the whole cost
                    // before the bench removes anything, keeping the first-seen order.
                    let (form, count) = (long(field, 0)?, long(field, 4)?);
                    if let Some((_, total)) = needs.iter_mut().find(|(id, _)| *id == form) {
                        *total = total.checked_add(count)?;
                    } else {
                        needs.push((form, count));
                    }
                }
                b"CTDA" => conditions.push(condition_item(field)?),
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

    /// Evaluate for the player. Unresolved conditions cannot unlock a recipe on their own.
    pub fn is_open_for(&self, player: u32, value: impl Fn(u16, u32) -> Option<f32>) -> bool {
        let player = FormId(player);
        let scope = Scope {
            subject: Some(player),
            ..Default::default()
        };
        evaluate_until_failed(&self.conditions, scope, &BenchFacts { player, value }).verdict
            == Verdict::True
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
        assert!(recipe.is_open_for(20, |_, _| None));
    }

    #[test]
    fn unrelated_subjects_and_unavailable_globals_do_not_unlock_recipes() {
        let mut target = condition(0, 448, 5, 1.0);
        target.resize(32, 0);
        target[20] = 1;
        assert!(!recipe(&[target]).is_open_for(20, |_, _| Some(1.0)));
        for flag in [2, 4, 8] {
            assert!(!recipe(&[condition(flag, 448, 5, 0.0)]).is_open_for(20, |_, _| Some(0.0)));
        }
    }

    #[test]
    fn repeated_costs_are_combined_in_order_and_cannot_wrap() {
        let ingredient = |id: u32, count: u32| [id.to_le_bytes(), count.to_le_bytes()].concat();
        let first = ingredient(7, 2);
        let second = ingredient(8, 1);
        let read = |extra: u32| {
            let last = ingredient(7, extra);
            let fields: [(&[u8], &[u8]); 5] = [
                (b"CNAM", &1u32.to_le_bytes()),
                (b"BNAM", &2u32.to_le_bytes()),
                (b"CNTO", &first),
                (b"CNTO", &second),
                (b"CNTO", &last),
            ];
            Recipe::read(fields)
        };
        let combined = read(3).unwrap();
        assert_eq!(combined.needs, [(7, 5), (8, 1)]);
        assert!(!combined.is_enough(|_| 3));
        assert!(combined.is_enough(|_| 5));
        assert!(read(u32::MAX).is_none());
    }

    #[test]
    fn one_of_several_conditions_can_be_enough() {
        let perk = |flags, form| condition(flags, 448, form, 1.0);
        let has = |own: u32| move |_: u16, form: u32| Some(f32::from(u8::from(form == own)));
        let either = recipe(&[perk(1, 5), perk(0, 6)]);
        assert!(
            either.is_open_for(20, has(5))
                && either.is_open_for(20, has(6))
                && !either.is_open_for(20, has(7))
        );
        let both = recipe(&[perk(0, 5), perk(0, 6)]);
        assert!(!both.is_open_for(20, has(5)) && !both.is_open_for(20, has(6)));
        // What nobody can answer does not hold.
        assert!(!recipe(&[perk(0, 5)]).is_open_for(20, |_, _| None));
    }
}
