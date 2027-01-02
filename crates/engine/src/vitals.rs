//! Health, magicka and stamina of the player and of everybody who has been hurt.
//!
//! STAND-IN(#1321): perks and worn gear do not change these pools yet. Script modifiers
//! are kept separately from combat damage and regeneration.

use crate::{
    console::{AppConsoleExt, ConsoleCommand},
    papyrus_host::PLAYER_REFERENCE,
    physics::Swimming,
    saving::AppSavingExt,
    sun::HourPasses,
    things::{LevelGained, Things},
};
use bevy::{ecs::system::SystemParam, prelude::*};
use combat_rules::{
    actor::{self, SKILLS, Three},
    pool::Pool,
};
use inventory_rules::effect::Change;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, hash_map::Entry};

/// The record of the player.
pub const PLAYER_BASE: u32 = 7;

/// One of the three values that go down and come back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vital {
    Health,
    Magicka,
    Stamina,
}

impl Vital {
    pub const ALL: [Self; 3] = [Self::Health, Self::Magicka, Self::Stamina];

    fn named(name: &str) -> Option<Self> {
        let all = Self::ALL.iter().copied();
        all.zip(["health", "magicka", "stamina"])
            .find_map(|(vital, known)| known.eq_ignore_ascii_case(name).then_some(vital))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Body {
    pools: [Pool; 3],
    /// The part of each, in hundredths, that comes back in a second.
    heals: Three,
    /// What goes on for some time, as a soup that warms.
    #[serde(default)]
    lasting: Vec<Lasting>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Lasting {
    /// The place among the pools.
    pool: usize,
    per_second: f32,
    seconds: f32,
}

/// By the references of those who are not whole. The player is always among them.
#[derive(Resource, Debug, Default, Clone, Serialize, Deserialize)]
pub struct Vitals(HashMap<u32, Body>);

/// The door for what is eaten and drunk to the strength of the player.
#[derive(SystemParam)]
pub struct Nourishes<'w> {
    vitals: Option<ResMut<'w, Vitals>>,
}

impl Nourishes<'_> {
    /// Answers whether there is a strength that can change.
    pub fn is_ready(&self) -> bool {
        self.vitals.is_some()
    }

    pub fn nourish(&mut self, things: &Things, changes: &[Change]) {
        let player = (PLAYER_REFERENCE, PLAYER_BASE);
        if let Some(vitals) = &mut self.vitals {
            for change in changes {
                vitals.change(things, player, change);
            }
        }
    }
}

impl Vitals {
    /// Snapshot only the values conditions can read, leaving timed effects with the simulation.
    pub(crate) fn pools(&self) -> HashMap<u32, [Pool; 3]> {
        self.0.iter().map(|(&id, body)| (id, body.pools)).collect()
    }

    /// What somebody has at most and has left. `None` for who has not been hurt yet.
    pub fn of(&self, reference: u32, vital: Vital) -> Option<&Pool> {
        let body = self.0.get(&reference)?;
        body.pools.get(vital as usize)
    }

    fn body(&mut self, things: &Things, reference: u32, base: u32) -> Option<&mut Body> {
        let body = match self.0.entry(reference) {
            Entry::Occupied(body) => body.into_mut(),
            Entry::Vacant(place) => {
                let (most, _) = things.strength(base)?;
                place.insert(Body {
                    pools: most.map(Pool::full),
                    heals: things.heals(base)?,
                    lasting: Vec::new(),
                })
            }
        };
        Some(body)
    }

    /// Takes something away from somebody. Answers what is left, or `None` for somebody unknown.
    pub fn take(
        &mut self,
        things: &Things,
        (reference, base): (u32, u32),
        vital: Vital,
        amount: f32,
    ) -> Option<f32> {
        let settings = things.fight_settings();
        let waits = [
            settings.health_wait,
            settings.magicka_wait,
            settings.stamina_wait,
        ];
        let at = vital as usize;
        let pool = self.body(things, reference, base)?.pools.get_mut(at)?;
        pool.take(amount, *waits.get(at)?);
        Some(pool.left())
    }

    /// Takes the stamina that a blow of the player costs.
    pub fn pay(&mut self, things: &Things, cost: f32) {
        let settings = things.fight_settings();
        let waits = (settings.stamina_wait, settings.stamina_wait_most);
        let Some(body) = self.body(things, PLAYER_REFERENCE, PLAYER_BASE) else {
            return;
        };
        let at = Vital::Stamina as usize;
        body.pools[at].pay(cost, body.heals[at], waits);
    }

    /// Whether something that goes on takes health from the player.
    pub fn player_is_hurt(&self) -> bool {
        let lasting = self.0.get(&PLAYER_REFERENCE).map(|body| &body.lasting);
        lasting.is_some_and(|lasting| {
            let mut lasting = lasting.iter();
            lasting.any(|it| it.pool == Vital::Health as usize && it.per_second < 0.0)
        })
    }

    pub fn player_is_dead(&self) -> bool {
        let health = self.of(PLAYER_REFERENCE, Vital::Health);
        health.is_some_and(Pool::is_empty)
    }

    /// Makes somebody whole again.
    pub fn heal(&mut self, reference: u32) {
        for vital in Vital::ALL {
            self.give(reference, vital, f32::MAX);
        }
    }

    /// Lets an effect reach somebody.
    ///
    /// STAND-IN(#1321): only health, magicka and stamina change, and no other value.
    pub fn change(&mut self, things: &Things, (reference, base): (u32, u32), change: &Change) {
        const HEALTH: u32 = 24;
        let pool = change.value.checked_sub(HEALTH);
        // silent-ok: every number of a pool fits.
        let pool = pool.and_then(|pool| usize::try_from(pool).ok());
        let Some(vital) = pool.and_then(|pool| Vital::ALL.get(pool).copied()) else {
            return;
        };
        if change.seconds > 0 {
            if let Some(body) = self.body(things, reference, base) {
                body.lasting.push(Lasting {
                    pool: vital as usize,
                    per_second: change.amount,
                    seconds: change.seconds as f32,
                });
            }
        } else if change.amount < 0.0 {
            self.take(things, (reference, base), vital, -change.amount);
        } else {
            self.give(reference, vital, change.amount);
        }
    }

    fn give(&mut self, reference: u32, vital: Vital, amount: f32) -> Option<f32> {
        let pool = self.0.get_mut(&reference)?.pools.get_mut(vital as usize)?;
        pool.give(amount);
        Some(pool.left())
    }

    fn pass(&mut self, seconds: f32) {
        self.0.retain(|reference, body| {
            let is_dead = body.pools[0].is_empty();
            if !is_dead {
                for (pool, heals) in body.pools.iter_mut().zip(body.heals) {
                    pool.pass(seconds, heals);
                }
                for lasting in &mut body.lasting {
                    let now = lasting.seconds.min(seconds);
                    lasting.seconds -= now;
                    let amount = lasting.per_second * now;
                    if let Some(pool) = body.pools.get_mut(lasting.pool) {
                        pool.give(amount);
                        pool.take(-amount, 0.0);
                    }
                }
            }
            let lasting = &mut body.lasting;
            lasting.retain(|lasting| lasting.seconds > 0.0 && !is_dead);
            let is_whole = lasting.is_empty() && body.pools.iter().all(|pool| pool.part() >= 1.0);
            *reference == PLAYER_REFERENCE || !is_whole
        });
    }
}

pub struct VitalsPlugin;

impl Plugin for VitalsPlugin {
    fn build(&self, app: &mut App) {
        let change = |name, usage, help, sign: f32| {
            ConsoleCommand::new(
                name,
                usage,
                help,
                move |world: &mut World, args: &[&str]| {
                    let [value, amount] = args else {
                        return Err(format!("usage: {usage}"));
                    };
                    let vital = Vital::named(value).ok_or("health, magicka or stamina")?;
                    let amount: f32 = amount.parse().map_err(|_| "the amount is no number")?;
                    change_player(world, vital, amount * sign)
                },
            )
        };
        app.init_resource::<Breath>()
            .init_resource::<Vitals>()
            .add_saved(
                "vitals",
                |world| world.resource::<Vitals>().clone(),
                |world, vitals: Vitals| {
                    world.insert_resource(vitals);
                    world.insert_resource(Breath::default());
                },
            )
            .add_console_command(change(
                "DamageActorValue",
                "DamageActorValue <health|magicka|stamina> <amount>",
                "hurt the player",
                -1.0,
            ))
            .add_console_command(change(
                "RestoreActorValue",
                "RestoreActorValue <health|magicka|stamina> <amount>",
                "heal the player",
                1.0,
            ))
            .add_message::<LevelGained>()
            .add_message::<HourPasses>()
            .add_systems(
                Update,
                (
                    renew,
                    (pass, breathe).chain().run_if(resource_exists::<Things>),
                )
                    .chain(),
            );
    }
}

fn change_player(world: &mut World, vital: Vital, amount: f32) -> Result<String, String> {
    world.resource_scope(|world, mut vitals: Mut<Vitals>| {
        let things = world.get_resource::<Things>();
        let things = things.ok_or("the things of the game are still read")?;
        let player = (PLAYER_REFERENCE, PLAYER_BASE);
        let left = vitals.take(things, player, vital, (-amount).max(0.0));
        let left = match amount > 0.0 {
            true => vitals.give(PLAYER_REFERENCE, vital, amount),
            false => left,
        };
        let left = left.ok_or("the record of the player is missing")?;
        Ok(format!("{vital:?}: {left:.1}"))
    })
}

/// A new level or an hour of rest gives the player full strength, as it is from now on.
fn renew(
    mut gained: MessageReader<LevelGained>,
    mut rests: MessageReader<HourPasses>,
    things: Option<Res<Things>>,
    mut vitals: ResMut<Vitals>,
) {
    let rests = rests.read().count() > 0;
    if gained.read().count() > 0 || rests {
        // Whoever is not listed has lost nothing.
        let before = vitals.0.remove(&PLAYER_REFERENCE);
        // What goes on for some time goes on, and an hour is longer than all of it.
        if let (Some(before), Some(things), false) = (before, things, rests)
            && let Some(body) = vitals.body(&things, PLAYER_REFERENCE, PLAYER_BASE)
        {
            body.lasting = before.lasting;
        }
    }
}

fn pass(things: Res<Things>, mut vitals: ResMut<Vitals>, time: Res<Time<Virtual>>) {
    // Nobody looks at this for changes: it is different in nearly every frame.
    vitals.body(&things, PLAYER_REFERENCE, PLAYER_BASE);
    vitals.pass(time.delta_secs());
}

/// Seconds that the player can be under water, from half of 50 and 10 more, and the part of the
/// whole health that every second after that costs (`fActorSwimBreathDamage`).
const BREATH: f32 = 35.0;
const DROWNS: f32 = 0.08;

/// Seconds that the player has been under water.
#[derive(Resource, Default)]
struct Breath(f32);

fn breathe(
    things: Res<Things>,
    swimming: Option<Res<Swimming>>,
    time: Res<Time<Virtual>>,
    mut vitals: ResMut<Vitals>,
    mut held: ResMut<Breath>,
) {
    let held = &mut held.0;
    if !swimming.is_some_and(|swimming| swimming.is_under()) {
        *held = 0.0;
        return;
    }
    *held += time.delta_secs();
    if *held > BREATH {
        let health = vitals.of(PLAYER_REFERENCE, Vital::Health);
        let whole = health.map_or(0.0, |pool| pool.most);
        let player = (PLAYER_REFERENCE, PLAYER_BASE);
        let amount = whole * DROWNS * time.delta_secs();
        vitals.take(&things, player, Vital::Health, amount);
    }
}

/// What a record says about the strength of somebody: the three values and the skills.
pub fn strength(
    stats: &inventory_rules::person::Stats,
    race: &actor::Race,
    class: Option<&actor::Class>,
    is_player: bool,
    settings: &combat_rules::Settings,
) -> (Three, [f32; SKILLS]) {
    if let Some((three, skills)) = stats.own {
        return (three.map(f32::from), skills.map(f32::from));
    }
    let nobody = actor::Class::default();
    let class = class.unwrap_or(&nobody);
    let three = actor::three(race, class, stats.offsets, stats.level, is_player, settings);
    (three, actor::skills(race, class, stats.level, settings))
}
