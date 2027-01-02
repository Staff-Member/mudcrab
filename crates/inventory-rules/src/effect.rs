//! What magic does: the effects of potions, meals, scrolls and spells.

use crate::item::{float, long, text};

/// One effect of a thing, with the numbers that the thing gives to it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Effect {
    /// The form of the [`MagicEffect`].
    pub kind: u32,
    pub magnitude: f32,
    pub area: u32,
    /// Zero for what happens at once.
    pub seconds: u32,
}

/// The effects of a record, in their order.
pub fn effects<'a>(fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) -> Vec<Effect> {
    let mut all = Vec::new();
    let mut kind = None;
    for (tag, field) in fields {
        match tag {
            b"EFID" => kind = long(field, 0),
            b"EFIT" => {
                let effect = kind.take().and_then(|kind| {
                    Some(Effect {
                        kind,
                        magnitude: float(field, 0).filter(|value| value.is_finite())?,
                        area: long(field, 4)?,
                        seconds: long(field, 8)?,
                    })
                });
                all.extend(effect);
            }
            _ => {}
        }
    }
    all
}

/// What an effect of this kind does to whom it reaches.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MagicEffect {
    pub name: String,
    /// The sentence about it, with places for the numbers.
    text: String,
    flags: u32,
    archetype: u32,
    /// The number of the actor value that it changes.
    value: Option<u32>,
    /// What one point of it costs a caster.
    pub base_cost: f32,
    /// The actor value of the skill that it belongs to.
    pub skill: Option<u32>,
    /// The actor value that protects from it, besides the one for all magic.
    pub resisted_by: Option<u32>,
    /// What flies to whom it is aimed at.
    pub projectile: Option<u32>,
}

/// A change of an actor value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    pub value: u32,
    /// Below zero for harm. In each second if `seconds` is not zero.
    pub amount: f32,
    pub seconds: u32,
}

impl MagicEffect {
    /// Whether it adds nothing to the cost of a spell.
    pub fn is_free(&self) -> bool {
        const FREE: u32 = 0x0100_0000;
        self.flags & FREE != 0
    }

    pub fn read<'a>(fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) -> Self {
        let mut effect = Self::default();
        for (tag, field) in fields {
            match tag {
                b"FULL" => effect.name = text(field),
                b"DNAM" => effect.text = text(field),
                b"DATA" => {
                    // silent-ok: a record without data does nothing.
                    effect.flags = long(field, 0).unwrap_or(0);
                    effect.base_cost = float(field, 4).unwrap_or(0.0); // silent-ok: as above.
                    effect.skill = long(field, 12).filter(|value| *value != u32::MAX);
                    effect.resisted_by = long(field, 16).filter(|value| *value != u32::MAX);
                    effect.projectile = long(field, 0x48).filter(|form| *form != 0);
                    effect.archetype = long(field, 0x40).unwrap_or(u32::MAX); // silent-ok: as above.
                    effect.value = long(field, 0x44).filter(|value| *value != u32::MAX);
                }
                _ => {}
            }
        }
        effect
    }

    /// The sentence about it as the game shows it. `None` for what the game hides.
    pub fn describe(&self, effect: &Effect) -> Option<String> {
        const HIDDEN: u32 = 0x8000;
        if self.flags & HIDDEN != 0 || self.text.is_empty() {
            return None;
        }
        let mut words = String::new();
        let mut rest = self.text.as_str();
        while let Some((before, after)) = rest.split_once('<') {
            words.push_str(before);
            let Some((mark, after)) = after.split_once('>') else {
                break;
            };
            rest = after;
            match mark.to_ascii_lowercase().as_str() {
                "mag" => words.push_str(&format!("{:.0}", effect.magnitude)),
                "dur" => words.push_str(&effect.seconds.to_string()),
                "area" => words.push_str(&effect.area.to_string()),
                // The game writes some numbers in this way.
                number if number.parse::<f32>().is_ok() => words.push_str(number),
                _ => {}
            }
        }
        words.push_str(rest);
        // The end that only the survival mode shows.
        if let Some(at) = words.find("[SURV") {
            words.truncate(words[..at].trim_end().len());
        }
        Some(words)
    }

    /// The change of an actor value that stays. `None` for effects of another kind, as those
    /// that end with their time.
    pub fn change(&self, effect: &Effect) -> Option<Change> {
        const RECOVERS: u32 = 0x2;
        // The second one changes another value too, which is left out.
        const CHANGES_A_VALUE: [u32; 2] = [0, 5];
        if !CHANGES_A_VALUE.contains(&self.archetype) || self.flags & RECOVERS != 0 {
            return None;
        }
        self.signed(effect)
    }

    /// What it adds to an actor value for as long as somebody has it, as abilities do.
    pub fn adds(&self, effect: &Effect) -> Option<Change> {
        const CHANGE_A_VALUE: [u32; 2] = [0, 34];
        let changes = CHANGE_A_VALUE.contains(&self.archetype);
        changes.then(|| self.signed(effect)).flatten()
    }

    fn signed(&self, effect: &Effect) -> Option<Change> {
        const HARMS: u32 = 0x4;
        let harms = self.flags & HARMS != 0;
        Some(Change {
            value: self.value?,
            amount: if harms {
                -effect.magnitude
            } else {
                effect.magnitude
            },
            seconds: effect.seconds,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(flags: u32, archetype: u32, words: &str) -> MagicEffect {
        let mut data = vec![0; 0x98];
        for (at, value) in [(0, flags), (0x40, archetype), (0x44, 24)] {
            data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let words = [words.as_bytes(), b"\0"].concat();
        let fields: [(&[u8], &[u8]); 2] = [(b"DATA", &data), (b"DNAM", &words)];
        MagicEffect::read(fields)
    }

    fn of(magnitude: f32, seconds: u32) -> Effect {
        Effect {
            kind: 7,
            magnitude,
            area: 0,
            seconds,
        }
    }

    #[test]
    fn effects_come_in_pairs_of_fields() {
        let numbers = [25.0_f32.to_bits(), 0, 60];
        let numbers: Vec<u8> = numbers.iter().flat_map(|it| it.to_le_bytes()).collect();
        let id = 7_u32.to_le_bytes();
        let fields: [(&[u8], &[u8]); 4] = [
            (b"EFIT", &numbers),
            (b"EFID", &id),
            (b"EFIT", &numbers),
            (b"EFID", &id),
        ];
        assert_eq!(effects(fields), [of(25.0, 60)]);
    }

    #[test]
    fn the_sentence_has_the_numbers() {
        let heals = kind(0, 0, "Restore <MAG> points for <dur> seconds<b>, <50>%.");
        let words = heals.describe(&of(25.0, 60));
        assert_eq!(words.unwrap(), "Restore 25 points for 60 seconds, 50%.");
        assert_eq!(kind(0x8000, 0, "Secret").describe(&of(1.0, 0)), None);
        assert_eq!(kind(0, 0, "").describe(&of(1.0, 0)), None);
    }

    #[test]
    fn only_what_stays_changes_a_value() {
        let change = |flags, archetype| kind(flags, archetype, "").change(&of(5.0, 3));
        let heals = change(0, 0).unwrap();
        assert_eq!((heals.value, heals.amount, heals.seconds), (24, 5.0, 3));
        assert_eq!(change(0x5, 0).unwrap().amount, -5.0);
        assert_eq!(change(0x2, 0), None, "it ends with its time");
        assert_eq!(change(0, 34), None);
    }
}
