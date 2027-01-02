//! Optional runtime providers captured with the rest of a condition evaluation.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

use bevy::{
    ecs::system::SystemParam,
    prelude::{ResMut, Resource, World},
};

use super::RuntimeInputs;
use crate::things::{Holders, Learned, Things};
use crate::vitals::Vitals;
use combat_rules::pool::Pool;
use condition_rules::{ConditionFunction, Crimes, FormId, RuntimeQuery, UnknownReason};
use inventory_rules::{inventory::Inventory, trade::Shop, worn::Worn};

type Provider = dyn Fn(RuntimeQuery<'_>) -> Result<f32, UnknownReason> + Send + Sync;

/// Providers for function numbers outside the built-in table. Install as a Bevy resource or
/// pass directly to [`super::EngineFacts::with_providers`]. Capture immutable input data in
/// each provider. Replace the provider when its data changes, so older moments keep their data.
#[derive(Resource, Clone, Default)]
pub struct RuntimeConditions {
    pub(super) inputs: RuntimeInputs,
    // Purchased ranks belong to the same moment as the other facts. Read the
    // saved resource directly, even before the skills menu has synchronized.
    pub(super) player_perks: crate::things::Perks,
    pub(super) player_items: Option<(Inventory, Worn)>,
    pub(super) growth: Option<inventory_rules::growth::Growth>,
    pub(super) learned_spells: Vec<u32>,
    pub(super) pools: HashMap<u32, [Pool; 3]>,
    /// What people are about.
    pub(super) duties: crate::routines::Duties,
    /// The shops by their factions.
    pub(super) shops: Arc<HashMap<u32, Shop>>,
    pub(super) functions: Arc<BTreeMap<u16, Arc<Provider>>>,
}

impl fmt::Debug for RuntimeConditions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.functions.keys()).finish()
    }
}

/// Why a provider could not be registered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderError {
    /// The evaluator owns this number.
    BuiltIn(u16),
    /// Another provider already supplies the number.
    Occupied(u16),
}

/// The door for the law to what the conditions of the game know.
#[derive(SystemParam)]
pub struct Reports<'w> {
    conditions: ResMut<'w, RuntimeConditions>,
}

impl Reports<'_> {
    /// The talk of a guard asks whether they are after somebody.
    pub fn alarm(&mut self, guard: u32, is_on: bool) {
        let people = &mut self.conditions.inputs_mut().activity_mut().references;
        people.entry(FormId(guard)).or_default().alarmed = Some(is_on);
    }

    /// Says anew what the player owes: who is asked, about which faction and which crimes.
    pub fn owes(&mut self, gold: HashMap<(FormId, Option<FormId>, Crimes), u32>) {
        self.conditions.inputs_mut().activity_mut().crime_gold = gold;
    }
}

impl RuntimeConditions {
    /// Publish typed inputs. Explicit callbacks have priority over these readers.
    pub fn inputs_mut(&mut self) -> &mut RuntimeInputs {
        &mut self.inputs
    }

    pub(super) fn pool(&self, reference: u32, value: i32) -> Option<Pool> {
        let slot = match value {
            24 => 0,
            25 => 1,
            26 => 2,
            _ => return None,
        };
        self.pools.get(&reference).map(|pools| pools[slot])
    }

    pub(super) fn capture(world: &mut World, days: Option<f64>) -> Self {
        // silent-ok: the world can have no plugin providers.
        let mut snapshot = world.get_resource::<Self>().cloned().unwrap_or_default();
        if let Some(perks) = world.get_resource::<crate::things::Perks>() {
            snapshot.player_perks = perks.clone();
        }
        // Holders exists before the starting inventory is populated. Preserve
        // the distinction between an unloaded inventory and an empty one.
        snapshot.player_items = if world.contains_resource::<Things>() {
            world
                .get_resource::<Holders>()
                .map(|held| (held.player.clone(), held.worn.clone()))
        } else {
            None
        };
        snapshot.growth = world.get_resource::<Learned>().map(|learned| learned.0);
        if let Some(held) = world.get_resource::<Holders>() {
            snapshot.learned_spells = held.learned_spells().collect();
        }
        if let Some(vitals) = world.get_resource::<Vitals>() {
            snapshot.pools = vitals.pools();
        }
        if let Some(routines) = world.get_resource::<crate::routines::Routines>() {
            snapshot.duties = routines.duties();
        }
        if let Some(things) = world.get_resource::<crate::things::Things>() {
            snapshot.shops = things.shops();
        }
        snapshot.inputs.capture(world, days);
        snapshot
    }

    /// Supply a function from a snapshot of runtime state. Return an explicit unknown reason
    /// for missing inputs. The provider cannot replace a built-in or an existing registration.
    pub fn register(
        &mut self,
        function: u16,
        provider: impl Fn(RuntimeQuery<'_>) -> Result<f32, UnknownReason> + Send + Sync + 'static,
    ) -> Result<(), ProviderError> {
        if ConditionFunction::from_number(function).is_some() {
            return Err(ProviderError::BuiltIn(function));
        }
        if self.functions.contains_key(&function) {
            return Err(ProviderError::Occupied(function));
        }
        Arc::make_mut(&mut self.functions).insert(function, Arc::new(provider));
        Ok(())
    }

    /// Remove a registration for subsequent evaluations. Captured moments retain their providers.
    pub fn remove(&mut self, function: u16) -> bool {
        Arc::make_mut(&mut self.functions)
            .remove(&function)
            .is_some()
    }

    pub(super) fn registered(&self, function: u16) -> bool {
        self.functions.contains_key(&function)
    }

    pub(super) fn answer(&self, query: RuntimeQuery<'_>) -> Option<Result<f32, UnknownReason>> {
        if let Some(provider) = self.functions.get(&query.function) {
            return Some(provider(query));
        }
        match query.function {
            465 if !self.inputs.has_inventory(query.scope.subject) => None,
            261 | 497 => None,
            _ => match self.inputs.answer(query) {
                Err(UnknownReason::Function) => None,
                result => Some(result),
            },
        }
    }
}
