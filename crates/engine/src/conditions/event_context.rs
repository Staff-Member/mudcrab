//! Momentary context for item use, player history and perk entry points.
//! A producer must supply the observed state. Missing facts stay unknown.

use super::{
    EngineFacts, FormId, GameState, HashMap, HashSet, RuntimeQuery, UnknownReason, single,
};

/// One perk invocation. Replacing the invocation replaces all of its arguments.
#[derive(Clone, Debug)]
pub enum PerkEvent {
    Alchemy {
        poison: bool,
        effect_keywords: HashSet<FormId>,
    },
    Tempering {
        enchanted: bool,
        item_keywords: HashSet<FormId>,
    },
    MagicSkill(u32),
    SkillUse {
        action: u32,
        object_keywords: HashSet<FormId>,
    },
}

/// Additional actor observations. Complete sets distinguish an empty list from no reading.
#[derive(Clone, Debug, Default)]
pub struct ActorContext {
    /// Complete readings per base effect, in active-effect iteration order.
    pub magnitudes: HashMap<FormId, Vec<f32>>,
    pub permanent_values: HashMap<i32, f32>,
    pub legacy_variables: HashMap<String, f32>,
    pub known_shouts: Option<HashSet<FormId>>,
    pub last_idle: Option<Option<FormId>>,
    /// Form list used by the current guard warning procedure (23450).
    pub warning_list: Option<Option<FormId>>,
    /// Base object of the killing blow, when established by the producer.
    pub killer_object: Option<Option<FormId>>,
    pub planted_explosive: Option<bool>,
    pub rotating: Option<bool>,
    pub aggro_radius_violated: Option<bool>,
    pub warmth: Option<f32>,
    pub animation_action: Option<i16>,
    pub broken_lock: Option<bool>,
    pub water_object: Option<bool>,
    /// Observed loaded model attributes (Creation Kit wiki 23455, 23453).
    pub model_addons: Option<bool>,
    pub populated_value_node: Option<bool>,
    pub crime_enemy: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct EventContext {
    pub actors: HashMap<FormId, ActorContext>,
    pub perk: Option<PerkEvent>,
    /// Version reported by the host extension: major, minor, beta and release.
    pub extension_version: Option<[u16; 4]>,
    /// Control flags in CK order. The packed condition carries only two selectors.
    pub disabled_controls: Option<[bool; 7]>,
    /// The active idle evaluation's once-only state, supplied by the idle manager.
    pub idle_done_once: Option<bool>,
    /// Observed default class field, distinct from the player's current class.
    pub default_class: Option<FormId>,
    pub frame_seconds: Option<f32>,
    pub ignores_crime: Option<bool>,
    pub teammates: Option<u16>,
    pub used_item: Option<Option<FormId>>,
    pub camera_mode: Option<u16>,
    pub camera_target_height: Option<f32>,
    pub faction_enemies: HashMap<FormId, bool>,
    pub faction_murders: HashMap<FormId, u32>,
    pub faction_attacks: HashMap<FormId, u32>,
    pub stolen_value: HashMap<FormId, u32>,
    pub assistance: HashMap<(FormId, FormId), bool>,
}

fn flag(value: bool) -> f32 {
    f32::from(u8::from(value))
}

impl EngineFacts<'_> {
    pub(super) fn event_answer(&self, q: RuntimeQuery<'_>) -> Result<f32, UnknownReason> {
        let subject = || q.scope.subject.ok_or(UnknownReason::NoSubject);
        let param = |i: usize| {
            if q.uses_aliases || q.uses_package_data {
                return Err(UnknownReason::Unsettled("the event parameter binding"));
            }
            Ok(&q.parameters[i])
        };
        let form = |i| param(i)?.form.ok_or(UnknownReason::ParameterMissing(i));
        let raw = |i| param(i)?.raw.ok_or(UnknownReason::ParameterMissing(i));
        let number = |n: u32| single(f64::from(n));
        let result = match q.function {
            12 => self
                .binding(|c| c.events_context.frame_seconds)
                .or_else(|| self.providers?.inputs.frame_seconds)
                .filter(|v| *v >= 0.0),
            53 => {
                let id = self.observed_reference(q)?;
                let name = q.parameters[1]
                    .text
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .ok_or(UnknownReason::ParameterMissing(1))?;
                self.binding(|c| {
                    c.events_context
                        .actors
                        .get(&id)?
                        .legacy_variables
                        .get(name)
                        .copied()
                })
            }
            60 => {
                let actor = subject()?;
                let faction = form(0)?;
                let other = form(1)?;
                let rank = |id| self.faction_rank(id, faction).flatten().filter(|v| *v >= 0);
                // Only defined ranks can be subtracted. Preserve missing and sentinel ranks.
                rank(actor)
                    .zip(rank(other))
                    .map(|(a, b)| f32::from(a) - f32::from(b))
            }
            98 => {
                // CK 23446: any selected disabled control is sufficient. Do not assume
                // omitted selectors are false when the packed format truncates the list.
                let controls = self
                    .binding(|c| c.events_context.disabled_controls)
                    .ok_or(UnknownReason::Fact("the player control flags"))?;
                let selectors = [param(0)?.raw, param(1)?.raw];
                if selectors.into_iter().flatten().any(|v| v > 1) {
                    return Err(UnknownReason::Unsettled("a player control selector"));
                }
                if !controls.iter().any(|v| *v) {
                    Some(0.0)
                } else if selectors == [None, None]
                    || selectors
                        .into_iter()
                        .zip(controls)
                        .any(|(selected, disabled)| selected == Some(1) && disabled)
                {
                    Some(1.0)
                } else {
                    return Err(UnknownReason::Unsettled(
                        "the remaining player control selectors",
                    ));
                }
            }
            228 => {
                let class = form(0)?;
                self.binding(|c| c.events_context.default_class)
                    .map(|id| flag(id == class))
            }
            262 => {
                let actor = subject()?;
                let list = form(0)?;
                self.binding(|c| c.events_context.actors.get(&actor)?.warning_list)
                    .map(|target| flag(target == Some(list)))
            }
            318 => self.binding(|c| c.events_context.idle_done_once).map(flag),
            409 => {
                let actor = subject()?;
                let list = form(0)?;
                match self.binding(|c| c.events_context.actors.get(&actor)?.killer_object) {
                    Some(Some(object)) => {
                        self.form_list(list).map(|ids| flag(ids.contains(&object)))
                    }
                    Some(None) => Some(0.0),
                    None => None,
                }
            }
            427 => {
                let actor = subject()?;
                self.binding(|c| c.events_context.actors.get(&actor)?.planted_explosive)
                    .map(flag)
            }
            81 | 118 | 153 | 154 | 219 | 304 | 458 | 519 | 735 => {
                let id = subject()?;
                if matches!(q.function, 153 | 154) && self.loaded_3d(id) == Some(false) {
                    return Ok(0.0);
                }
                self.binding(|c| {
                    let a = c.events_context.actors.get(&id)?;
                    match q.function {
                        81 => a.rotating.map(flag),
                        118 => a.aggro_radius_violated.map(flag),
                        153 => a.model_addons.map(flag),
                        154 => a.populated_value_node.map(flag),
                        219 => a.animation_action.map(f32::from),
                        304 => a.water_object.map(flag),
                        458 => a.crime_enemy.map(flag),
                        519 => a.broken_lock.map(flag),
                        _ => a.warmth,
                    }
                })
            }
            192 => self.binding(|c| c.events_context.ignores_crime).map(flag),
            195 | 197 | 199 | 373 => {
                let faction = form(0)?;
                self.binding(|c| {
                    let ctx = &c.events_context;
                    match q.function {
                        195 => ctx.faction_murders.get(&faction).copied().map(number),
                        197 => ctx.faction_enemies.get(&faction).copied().map(flag),
                        199 => ctx.faction_attacks.get(&faction).copied().map(number),
                        _ => ctx.stolen_value.get(&faction).copied().map(number),
                    }
                })
            }
            224 => self
                .binding(|c| c.events_context.camera_mode)
                .map(f32::from),
            235 => self.binding(|c| c.events_context.camera_target_height),
            246 => {
                let expected = form(0)?;
                self.binding(|c| c.events_context.used_item)
                    .map(|item| flag(item == Some(expected)))
            }
            378 | 450 => {
                let id = subject()?;
                let expected = form(0)?;
                self.binding(|c| {
                    let a = c.events_context.actors.get(&id)?;
                    if q.function == 378 {
                        Some(flag(a.known_shouts.as_ref()?.contains(&expected)))
                    } else {
                        Some(flag(a.last_idle? == Some(expected)))
                    }
                })
            }
            410 => {
                let from = form(0)?;
                let to = form(1)?;
                self.faction_reaction(from.0, to.0)
                    .filter(|v| *v <= 3)
                    .map(f32::from)
            }
            552 => {
                // CK 11517 leaves effect selection unspecified. If all entries name
                // one effect, the selection cannot change the sum.
                let actor = subject()?;
                let spell = form(0)?;
                let fields = self
                    .fields(spell.0, "SPEL")
                    .ok_or(UnknownReason::Fact("the spell effects"))?;
                let mut effects = fields
                    .0
                    .iter()
                    .filter(|f| &f.tag == b"EFID")
                    .map(|f| super::linked(&f.data));
                let effect = effects
                    .next()
                    .flatten()
                    .ok_or(UnknownReason::Fact("the spell effect"))?;
                if !effects.all(|id| id == Some(effect)) {
                    return Err(UnknownReason::Unsettled("which spell effect to use"));
                }
                self.binding(|c| {
                    Some(
                        c.events_context
                            .actors
                            .get(&actor)?
                            .magnitudes
                            .get(&FormId(effect))?
                            .iter()
                            .sum::<f32>(),
                    )
                })
            }
            454 => self.binding(|c| c.events_context.teammates).map(f32::from),
            494 => {
                let id = subject()?;
                let key = raw(0)?.cast_signed();
                self.binding(|c| {
                    c.events_context
                        .actors
                        .get(&id)?
                        .permanent_values
                        .get(&key)
                        .copied()
                })
            }
            500 | 501 | 660 | 681 | 691 | 692 => {
                // Resolve the active event first so an unrelated event cannot reuse older fields.
                let event = self.binding(|c| c.events_context.perk.as_ref());
                match (q.function, event) {
                    (500, Some(PerkEvent::Alchemy { poison, .. })) => Some(flag(*poison)),
                    (
                        501,
                        Some(PerkEvent::Alchemy {
                            effect_keywords, ..
                        }),
                    ) => Some(flag(effect_keywords.contains(&form(0)?))),
                    (660, Some(PerkEvent::Tempering { item_keywords, .. })) => {
                        Some(flag(item_keywords.contains(&form(0)?)))
                    }
                    (681, Some(PerkEvent::MagicSkill(skill))) => Some(flag(*skill == raw(0)?)),
                    (
                        691,
                        Some(PerkEvent::SkillUse {
                            object_keywords, ..
                        }),
                    ) => Some(flag(object_keywords.contains(&form(0)?))),
                    (692, Some(PerkEvent::SkillUse { action, .. })) => {
                        Some(flag(*action == raw(0)?))
                    }
                    _ => None,
                }
            }
            705 => {
                let from = subject()?;
                let to = self.observed_reference(q)?;
                self.binding(|c| c.events_context.assistance.get(&(from, to)).copied())
                    .map(flag)
            }
            1024..=1027 => self
                .binding(|c| c.events_context.extension_version)
                .map(|version| f32::from(version[usize::from(q.function - 1024)])),
            _ => return Err(UnknownReason::Function),
        };
        result
            .filter(|v| v.is_finite())
            .ok_or(UnknownReason::Fact("the requested runtime context"))
    }
}
