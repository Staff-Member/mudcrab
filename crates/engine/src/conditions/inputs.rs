//! Typed inputs for conditions. Only facts supplied by the runtime can be read.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::motion::{Motion, PathingAngles};
use bevy::prelude::World;
use condition_rules::{FormId, RuntimeQuery, UnknownReason};

use crate::actor_drive::visit_drive_speeds;

use super::single;

/// A named input on one reference's animation graph.
#[derive(Debug, Clone, Copy)]
pub enum AnimationValue {
    /// A boolean, also readable as an integer.
    Bool(bool),
    /// A signed graph integer.
    Int(i32),
    /// A floating point graph value.
    Float(f32),
}

/// One inventory stack with its complete set of resolved keywords.
#[derive(Debug, Clone)]
pub struct InventoryStack {
    /// Number of items in the stack.
    pub count: u32,
    /// Keywords on the item, independent of the stack size.
    pub keywords: HashSet<FormId>,
}

/// The day at the start of the clock. Creation Kit wiki, GetDayOfWeek (10623).
#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum Weekday {
    /// Day zero.
    Sunday = 0,
    /// Day one.
    Monday,
    /// Day two.
    Tuesday,
    /// Day three.
    Wednesday,
    /// Day four.
    Thursday,
    /// Day five.
    Friday,
    /// Day six.
    Saturday,
}

/// Equipped spell sources (GetEquippedSpell - Actor, revision 25137).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum SpellSlot {
    /// Left hand.
    Left,
    /// Right hand.
    Right,
    /// Voice or power.
    Voice,
}

impl SpellSlot {
    pub(super) fn decode(raw: i32) -> Option<Self> {
        match raw {
            0 => Some(Self::Left),
            1 => Some(Self::Right),
            2 => Some(Self::Voice),
            _ => None,
        }
    }
}

/// GetCurrentCastingType, revision 10590.
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
pub enum CastingType {
    /// Continuous passive effect.
    Constant = 0,
    /// A single cast.
    FireAndForget = 1,
    /// Sustained by the caster.
    Concentration = 2,
}

/// GetCurrentDeliveryType, revision 10592.
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
pub enum DeliveryType {
    /// Delivered to the caster.
    Caster = 0,
    /// Delivered on contact.
    Contact = 1,
    /// Aimed by the caster.
    Aimed = 2,
    /// Directed at an actor.
    Actor = 3,
    /// Directed at a location.
    Location = 4,
}

/// Metadata supplied for an occupied slot. Missing keywords differ from a known empty set.
#[derive(Clone, Debug)]
pub struct EquippedSpell {
    /// How the spell is cast.
    pub casting: CastingType,
    /// Where the effect goes.
    pub delivery: DeliveryType,
    /// Complete set of keywords if known.
    pub keywords: Option<HashSet<FormId>>,
}

/// Currently selected procedure codes supplied by an AI adapter. A missing snapshot is
/// different from a snapshot with no process or no selected procedure.
#[derive(Clone, Copy, Debug)]
pub enum ProcedureState {
    /// The actor has no AI process.
    NoProcess,
    /// Current condition codes, after the adapter has resolved the package procedures.
    Running {
        /// Temporary override, if a run-once package is active.
        temporary: Option<i32>,
        /// Procedure of the underlying package.
        current: Option<i32>,
    },
}

type Graphs = HashMap<FormId, HashMap<String, AnimationValue>>;

/// Additional runtime state. Maps are shared until a caller updates them. An absent inventory
/// differs from a complete, empty inventory. Graphs can be partial.
#[derive(Debug, Default, Clone)]
pub struct RuntimeInputs {
    activity: Option<Arc<super::ActivityContext>>,
    // Capturing the clock must not clone the shared activity maps every frame.
    pub(super) frame_seconds: Option<f32>,
    /// How far the change of weather is, and the wind.
    pub(super) weather: (Option<f32>, Option<f32>),
    /// The weather that goes while another comes, and the share of the one that comes.
    pub(super) leaving: Option<(u32, f32)>,
    loads: Arc<HashMap<FormId, (f32, f32)>>,
    procedures: Arc<HashMap<FormId, ProcedureState>>,
    spells: Arc<HashMap<(FormId, SpellSlot), EquippedSpell>>,
    graphs: Arc<Graphs>,
    inventories: Arc<HashMap<FormId, Vec<InventoryStack>>>,
    calendar: Option<(Weekday, f64)>,
    pub(super) speeds: HashMap<FormId, Option<Motion>>,
    pub(super) player_motion: Option<Motion>,
    pub(super) pathing: HashMap<FormId, Option<PathingAngles>>,
}

impl RuntimeInputs {
    /// Update one snapshot of pathing, interaction and visibility measurements.
    pub fn activity_mut(&mut self) -> &mut super::ActivityContext {
        Arc::make_mut(self.activity.get_or_insert_with(Arc::default))
    }

    pub(super) fn activity(&self) -> Option<&super::ActivityContext> {
        self.activity.as_deref()
    }

    pub(super) fn insert_graph_value(
        &mut self,
        id: FormId,
        name: &str,
        value: AnimationValue,
    ) -> bool {
        Arc::make_mut(&mut self.graphs)
            .entry(id)
            .or_default()
            .insert(name.to_owned(), value)
            .is_some()
    }

    /// Publish current inventory weight and effective carrying capacity together.
    pub fn set_load(&mut self, actor: FormId, load: Option<(f32, f32)>) {
        let loads = Arc::make_mut(&mut self.loads);
        if let Some(pair) = load {
            loads.insert(actor, pair);
        } else {
            loads.remove(&actor);
        }
    }

    /// Replace the actor's active package observations or withdraw them.
    pub fn set_procedures(&mut self, actor: FormId, state: Option<ProcedureState>) {
        let procedures = Arc::make_mut(&mut self.procedures);
        if let Some(state) = state {
            procedures.insert(actor, state);
        } else {
            procedures.remove(&actor);
        }
    }

    /// Replace the metadata for a slot, or remove it when the spell is unequipped.
    pub fn set_spell(&mut self, actor: FormId, slot: SpellSlot, spell: Option<EquippedSpell>) {
        if let Some(context) = &mut self.activity {
            let context = Arc::make_mut(context);
            if let Some(r) = context.references.get_mut(&actor) {
                match slot {
                    SpellSlot::Left => r.hand_types[0] = None,
                    SpellSlot::Right => r.hand_types[1] = None,
                    SpellSlot::Voice => {}
                }
            }
            context.equipped_spells.remove(&(actor, slot));
            context.spell_keywords.retain(|(who, source, _), _| {
                *who != actor || SpellSlot::decode(*source) != Some(slot)
            });
        }
        let spells = Arc::make_mut(&mut self.spells);
        if let Some(spell) = spell {
            spells.insert((actor, slot), spell);
        } else {
            spells.remove(&(actor, slot));
        }
    }

    pub(super) fn spell(&self, actor: FormId, source: i32) -> Option<&EquippedSpell> {
        self.spells.get(&(actor, SpellSlot::decode(source)?))
    }

    /// Replace all known graph inputs for this reference. Names are exact.
    pub fn set_graph(&mut self, id: FormId, variables: HashMap<String, AnimationValue>) {
        Arc::make_mut(&mut self.graphs).insert(id, variables);
    }

    /// Publish a complete inventory. Leave partial inventories absent.
    pub fn set_inventory(&mut self, id: FormId, stacks: Vec<InventoryStack>) {
        Arc::make_mut(&mut self.inventories).insert(id, stacks);
    }

    /// Forget all published reference data when their reference leaves the runtime.
    pub fn remove_reference(&mut self, id: FormId) {
        Arc::make_mut(&mut self.loads).remove(&id);
        if let Some(context) = &mut self.activity {
            Arc::make_mut(context).remove_reference(id);
        }
        Arc::make_mut(&mut self.procedures).remove(&id);
        Arc::make_mut(&mut self.spells).retain(|(actor, _), _| *actor != id);
        Arc::make_mut(&mut self.graphs).remove(&id);
        Arc::make_mut(&mut self.inventories).remove(&id);
        self.speeds.remove(&id);
        self.pathing.remove(&id);
        if id.0 == super::PLAYER_REFERENCE {
            self.player_motion = None;
        }
    }

    /// Set the starting weekday and the number of midnights since then. A live GameClock
    /// supplies its own midnight count when the moment is captured.
    pub fn set_calendar(&mut self, start: Weekday, midnights: f64) {
        self.calendar = Some((start, midnights));
    }

    pub(super) fn capture(&mut self, world: &mut World, days: Option<f64>) {
        if let (Some((_, elapsed)), Some(days)) = (&mut self.calendar, days) {
            *elapsed = days;
        }
        self.frame_seconds = world
            .get_resource::<bevy::prelude::Time>()
            .map(|clock| clock.delta_secs());
        self.weather = world
            .get_resource::<crate::color_pipeline::SceneGradeSource>()
            .map_or((None, None), |source| {
                (source.weather_share(), source.wind())
            });
        self.leaving = world
            .get_resource::<crate::color_pipeline::SceneGradeSource>()
            .and_then(|source| source.turning.as_ref())
            .map(|(before, share)| (before.form_id, *share));
        // Speed is a graph input in this engine. Duplicate live references are ambiguous.
        visit_drive_speeds(world, |id, target, current| {
            self.speeds
                .entry(FormId(id))
                .and_modify(|speed| *speed = None)
                .or_insert(Some(Motion { target, current }));
        });
        self.capture_motion(world);
    }

    fn variable(&self, id: FormId, name: &str) -> Option<AnimationValue> {
        if let Some(value) = self.graphs.get(&id).and_then(|graph| graph.get(name)) {
            return Some(*value);
        }
        // GetAnimationVariableFloat (25074) and List of Animation Variables (23193).
        if name == "Speed" {
            return self
                .speeds
                .get(&id)
                .copied()
                .flatten()
                .and_then(|motion| motion.target)
                .map(AnimationValue::Float);
        }
        None
    }

    /// A partial scenario overrides only the observed slot or variable.
    pub(super) fn has_reading(&self, query: RuntimeQuery<'_>) -> bool {
        let Some(id) = query.scope.subject else {
            return false;
        };
        let parameter = &query.parameters[0];
        match query.function {
            571 | 572 => parameter
                .raw
                .is_some_and(|slot| self.spell(id, slot.cast_signed()).is_some()),
            645 => self.variable(id, "Injured").is_some(),
            447 | 675 => parameter
                .text
                .as_deref()
                .is_some_and(|name| self.variable(id, name).is_some()),
            _ => false,
        }
    }

    pub(super) fn has_inventory(&self, subject: Option<FormId>) -> bool {
        subject.is_some_and(|id| self.inventories.contains_key(&id))
    }

    pub(super) fn answer(&self, query: RuntimeQuery<'_>) -> Result<f32, UnknownReason> {
        let subject = || query.scope.subject.ok_or(UnknownReason::NoSubject);
        let observed = |id| self.activity()?.interactions.actors.get(&id);
        match query.function {
            // IsOverEncumbered (26370), IsOverEncumbered - Actor (25487).
            734 => {
                let id = subject()?;
                let pair = self
                    .loads
                    .get(&id)
                    .or_else(|| observed(id)?.load.as_ref())
                    .filter(|(weight, limit)| weight.is_finite() && limit.is_finite())
                    .ok_or(UnknownReason::Fact("inventory weight and carry weight"))?;
                Ok(f32::from(u8::from(pair.0 > pair.1)))
            }
            // GetCurrentAIProcedure (26313). Never interpret an internal package ID as a code.
            143 => {
                let id = subject()?;
                let Some(state) = self.procedures.get(&id) else {
                    return observed(id)
                        .and_then(|a| a.procedure)
                        .filter(|code| (-1..=54).contains(code))
                        .map(f32::from)
                        .ok_or(UnknownReason::Fact("the actor's current AI process"));
                };
                let selected = match *state {
                    ProcedureState::NoProcess => None,
                    ProcedureState::Running { temporary, current } => temporary.or(current),
                };
                match selected {
                    Some(code @ 0..=54) => Ok(single(f64::from(code))),
                    _ => Ok(-1.0),
                }
            }
            571 | 572 => {
                if query.uses_package_data || query.uses_aliases {
                    return Err(UnknownReason::Unsettled("how the casting source is bound"));
                }
                let actor = subject()?;
                let raw = query.parameters[0]
                    .raw
                    .ok_or(UnknownReason::ParameterMissing(0))?;
                let slot = SpellSlot::decode(raw.cast_signed())
                    .ok_or(UnknownReason::Unsettled("the casting source"))?;
                let spell = self
                    .spells
                    .get(&(actor, slot))
                    .ok_or(UnknownReason::Fact("the spell at this casting source"))?;
                let code = if query.function == 571 {
                    spell.casting as u8
                } else {
                    spell.delivery as u8
                };
                Ok(f32::from(code))
            }
            // GetGraphVariableFloat (23548), GetGraphVariableInt (23107), GetIsInjured (10914).
            447 | 675 | 645 => {
                let id = subject()?;
                let name = if query.function == 645 {
                    "Injured"
                } else {
                    query.parameters[0]
                        .text
                        .as_deref()
                        .filter(|name| !name.is_empty())
                        .ok_or(UnknownReason::ParameterMissing(0))?
                };
                match (query.function, self.variable(id, name)) {
                    (645, None) => observed(id)
                        .and_then(|a| a.injured)
                        .map(|v| f32::from(u8::from(v)))
                        .ok_or(UnknownReason::Fact(
                            "the requested animation variable and type",
                        )),
                    (447, Some(AnimationValue::Float(value))) => Ok(value),
                    (675, Some(AnimationValue::Int(value))) => Ok(single(f64::from(value))),
                    (675 | 645, Some(AnimationValue::Bool(value))) => {
                        Ok(f32::from(u8::from(value)))
                    }
                    _ => Err(UnknownReason::Fact(
                        "the requested animation variable and type",
                    )),
                }
            }
            // GetKeywordItemCount (10963) counts items rather than distinct stacks.
            465 if !self.inventories.is_empty() => {
                if query.uses_aliases || query.uses_package_data {
                    return Err(UnknownReason::Unsettled(
                        "how the keyword argument is bound",
                    ));
                }
                let id = subject()?;
                let keyword = query.parameters[0]
                    .form
                    .ok_or(UnknownReason::ParameterMissing(0))?;
                let stacks = self
                    .inventories
                    .get(&id)
                    .ok_or(UnknownReason::Fact("the complete inventory"))?;
                let count = stacks
                    .iter()
                    .filter(|stack| stack.keywords.contains(&keyword))
                    .try_fold(0_u32, |sum, stack| sum.checked_add(stack.count))
                    .ok_or(UnknownReason::Fact("a representable item count"))?;
                Ok(single(f64::from(count)))
            }
            // GetDayOfWeek (10623). The clock alone does not establish day zero.
            170 => {
                let (start, days) = self.calendar.ok_or(UnknownReason::Function)?;
                if !days.is_finite() || days.fract() != 0.0 || days.abs() >= 9_007_199_254_740_992.0
                {
                    return Err(UnknownReason::Fact("an exact midnight count"));
                }
                Ok(single(
                    (days.rem_euclid(7.0) + f64::from(start as u8)).rem_euclid(7.0),
                ))
            }
            _ => Err(UnknownReason::Function),
        }
    }
}
