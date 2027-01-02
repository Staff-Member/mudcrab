//! Spells: how they are cast, what they cost, and what gets through to whom they reach.

use crate::{
    effect::{Effect, MagicEffect, effects},
    item::{float, long, text},
};

/// How a spell works once it is cast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Casting {
    /// Works as long as somebody has it.
    #[default]
    Constant,
    /// Is let go after it was charged.
    Fire,
    /// Goes on as long as the button is down, at its cost for each second.
    Lasting,
}

/// Whom a spell reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Delivery {
    #[default]
    Caster,
    Touch,
    Aimed,
    /// Somebody, or a place, that is looked at.
    Target,
    Place,
}

/// What kind of spell a record is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Spell,
    /// A power, which costs nothing. `true` for one that works once a day.
    Power(bool),
    /// Part of a shout.
    Voice,
    /// Abilities, diseases and addictions, which nobody casts.
    Trait,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Spell {
    pub name: String,
    pub kind: Kind,
    pub casting: Casting,
    pub delivery: Delivery,
    /// Seconds until it can be let go.
    pub charges: f32,
    pub effects: Vec<Effect>,
    /// A cost of its own. `None` if the effects decide.
    pub cost: Option<f32>,
    /// The perk that makes it cheaper, or 0.
    pub perk: u32,
}

impl Spell {
    /// Reads the fields of a `SPEL` record.
    pub fn read<'a>(fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])> + Clone) -> Self {
        const OWN_COST: u32 = 0x1;
        let mut spell = Self {
            effects: effects(fields.clone()),
            ..Self::default()
        };
        // Whether an effect has conditions.
        let mut conditional = Vec::new();
        let (mut kind, mut is_known) = (None, false);
        for (tag, field) in fields {
            match tag {
                b"FULL" => spell.name = text(field),
                // One that cannot be read is not among the effects.
                b"EFID" => kind = Some((tag, field)),
                b"EFIT" => {
                    let own = kind.take().into_iter().chain([(tag, field)]);
                    is_known = !effects(own).is_empty();
                    conditional.extend(is_known.then_some(false));
                }
                b"CTDA" => {
                    if let Some(last) = conditional.last_mut().filter(|_| is_known) {
                        *last = true;
                    }
                }
                b"SPIT" => {
                    let own = long(field, 4).is_some_and(|flags| flags & OWN_COST != 0);
                    #[allow(clippy::cast_precision_loss, reason = "a cost is a small number")]
                    let cost = long(field, 0).map(|cost| cost as f32);
                    spell.cost = cost.filter(|_| own);
                    // silent-ok: one that is cut short has no perk.
                    spell.perk = long(field, 32).unwrap_or(0);
                    spell.kind = match long(field, 8) {
                        Some(0) => Kind::Spell,
                        Some(2) => Kind::Power(true),
                        Some(3) => Kind::Power(false),
                        Some(11) => Kind::Voice,
                        _ => Kind::Trait,
                    };
                    // silent-ok: a record that is cut short needs no time.
                    spell.charges = float(field, 12).unwrap_or(0.0).max(0.0);
                    spell.casting = match long(field, 16) {
                        Some(1) => Casting::Fire,
                        Some(2) => Casting::Lasting,
                        _ => Casting::Constant,
                    };
                    spell.delivery = match long(field, 20) {
                        Some(1) => Delivery::Touch,
                        Some(2) => Delivery::Aimed,
                        Some(3) => Delivery::Target,
                        Some(4) => Delivery::Place,
                        _ => Delivery::Caster,
                    };
                }
                _ => {}
            }
        }
        // STAND-IN(#1321): nobody has perks yet, which is what nearly all of these ask for.
        let mut conditional = conditional.into_iter();
        spell.effects.retain(|_| conditional.next() != Some(true));
        spell
    }

    /// What it costs without any practice, and the actor value of the skill that it belongs to, which
    /// is the one of its costliest effect.
    pub fn cost<'a>(
        &self,
        kinds: impl Fn(u32) -> Option<&'a MagicEffect>,
        rules: &Rules,
    ) -> (f32, Option<u32>) {
        let costs = self.effects.iter().filter_map(|effect| {
            let kind = kinds(effect.kind).filter(|kind| !kind.is_free())?;
            let lasts = self.casting == Casting::Lasting;
            Some((rules.effect_cost(kind.base_cost, effect, lasts), kind.skill))
        });
        let costs: Vec<_> = costs.collect();
        let sum: f32 = costs.iter().map(|(cost, _)| cost).sum();
        let most = costs.iter().max_by(|a, b| a.0.total_cmp(&b.0));
        let cost = match self.kind {
            Kind::Spell => self.cost.unwrap_or(sum),
            _ => 0.0,
        };
        (cost, most.and_then(|(_, skill)| *skill))
    }
}

/// The settings of the game for magic.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rules {
    /// `fMagicCostScale`
    pub power: f32,
    /// `fMagicDurMagBaseCostMult`
    pub duration: f32,
    /// `fMagicCasterPCSkillCostMult`, `fMagicCasterPCSkillCostBase` and `fMagicPCSkillCostScale`
    pub player: [f32; 3],
    /// `fMagicCasterSkillCostMult`, `fMagicCasterSkillCostBase` and `fMagicSkillCostScale`
    pub others: [f32; 3],
    /// `fMagicDualCastingCostMult` and `fMagicDualCastingCostBase`
    pub both_hands: [f32; 2],
    /// `fMagicDualCastingEffectivenessBase`
    pub both_hands_strength: f32,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            power: 1.1,
            duration: 0.1,
            player: [1.0, 0.0025, 0.65],
            others: [0.5, 0.005, 0.5],
            both_hands: [2.8, 0.0],
            both_hands_strength: 2.2,
        }
    }
}

impl Rules {
    /// What one effect costs, by the cost of its kind.
    fn effect_cost(&self, base: f32, effect: &Effect, lasts: bool) -> f32 {
        #[allow(clippy::cast_precision_loss, reason = "both are small numbers")]
        let seconds = effect.seconds as f32;
        let duration = if lasts {
            1.0
        } else {
            (seconds * self.duration).max(1.0)
        };
        (base * (effect.magnitude.max(1.0) * duration).powf(self.power)).floor()
    }

    /// What is left of a cost with this skill.
    pub fn with_skill(&self, cost: f32, skill: f32, is_player: bool) -> f32 {
        let [scale, base, power] = if is_player { self.player } else { self.others };
        let practice = (skill.clamp(0.0, 100.0) * base).powf(power);
        (cost * scale * (1.0 - practice)).max(0.0)
    }

    /// The cost with both hands at once.
    pub fn with_both_hands(&self, cost: f32) -> f32 {
        let [mult, more] = self.both_hands;
        cost * mult + more
    }
}

/// The part of a spell that gets through to somebody, by what they resist in hundredths of all magic
/// and of this kind. Somebody with a weakness has a number below zero.
pub fn gets_through(magic: f32, kind: f32) -> f32 {
    let open = |resists: f32| (1.0 - resists * 0.01).max(0.0);
    open(magic) * open(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A spell with its own cost of 30 and one effect of the magnitude 20 for 10 seconds.
    fn spell(flags: u32, kind: u32) -> Spell {
        let data = [30, flags, kind, 0.5f32.to_bits(), 1, 2, 0, 0, 0];
        let data: Vec<u8> = data.into_iter().flat_map(u32::to_le_bytes).collect();
        let numbers = [20.0f32.to_bits(), 0, 10].map(u32::to_le_bytes).concat();
        let fields: [(&[u8], &[u8]); 4] = [
            (b"FULL", b"Firebolt\0"),
            (b"SPIT", &data),
            (b"EFID", &[7, 0, 0, 0]),
            (b"EFIT", &numbers),
        ];
        Spell::read(fields)
    }

    fn fire() -> MagicEffect {
        let mut data = vec![0; 0x98];
        data[4..8].copy_from_slice(&1.5f32.to_le_bytes());
        data[12..16].copy_from_slice(&20u32.to_le_bytes());
        let fields: [(&[u8], &[u8]); 1] = [(b"DATA", &data)];
        MagicEffect::read(fields)
    }

    #[test]
    fn a_spell_is_read_from_its_fields() {
        let spell = spell(1, 0);
        assert_eq!((spell.name.as_str(), spell.charges), ("Firebolt", 0.5));
        assert_eq!((spell.kind, spell.casting), (Kind::Spell, Casting::Fire));
        assert_eq!(spell.delivery, Delivery::Aimed);
        assert_eq!(spell.effects.len(), 1);
    }

    #[test]
    fn the_effects_make_the_cost_unless_the_spell_has_its_own() {
        let (fire, rules) = (fire(), Rules::default());
        let cost = |spell: Spell| spell.cost(|_| Some(&fire), &rules);
        assert_eq!(cost(spell(1, 0)), (30.0, Some(20)));
        // 1.5 times 20 to the power of 1.1.
        assert_eq!(cost(spell(0, 0)), (40.0, Some(20)));
        assert_eq!(cost(spell(1, 2)).0, 0.0, "a power costs nothing");
    }

    /// What the game stores for its own spells of one effect.
    #[test]
    fn the_costs_are_those_of_the_game() {
        let rules = Rules::default();
        for (base, magnitude, seconds, lasts, cost) in [
            (1.2, 25.0, 0, false, 41.0),    // Firebolt
            (1.5, 8.0, 0, true, 14.0),      // Flames
            (1.0, 10.0, 0, true, 12.0),     // Healing
            (0.25, 40.0, 60, false, 103.0), // Oakflesh
        ] {
            let effect = Effect {
                kind: 0,
                magnitude,
                area: 0,
                seconds,
            };
            assert_eq!(rules.effect_cost(base, &effect, lasts).floor(), cost);
        }
    }

    #[test]
    fn practice_makes_it_cheaper() {
        let rules = Rules::default();
        assert_eq!(rules.with_skill(100.0, 0.0, true), 100.0);
        assert!((rules.with_skill(100.0, 100.0, true) - 59.39).abs() < 0.01);
        assert!((rules.with_skill(100.0, 50.0, false) - 25.0).abs() < 0.01);
        assert_eq!(rules.with_both_hands(100.0), 280.0);
    }

    #[test]
    fn two_resistances_work_one_after_the_other() {
        assert_eq!(gets_through(50.0, 50.0), 0.25);
        assert_eq!(gets_through(0.0, 120.0), 0.0);
        assert_eq!(gets_through(0.0, -50.0), 1.5);
    }
}
