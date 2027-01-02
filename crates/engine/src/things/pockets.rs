//! Picking pockets: E at somebody while sneaking opens what they carry.
//!
//! STAND-IN(#1321): everything that can be worn or held stays out of reach, also a second ring,
//! and nothing can be put into a pocket. Who sleeps is no easier victim, and whoever catches the
//! player only tells the guards.

use super::{Holders, Learns, Things, bag::Bag};
use crate::{
    actors::Actor, fight::Fighter, objectives::ObjectiveNotice, physics::PlayerInput,
    vitals::PLAYER_BASE, world::components::FormId,
};
use bevy::prelude::*;
use inventory_rules::{
    inventory::{Inventory, Stack},
    perk, person, pocket,
    worn::Places,
};
use std::hash::{BuildHasher, Hasher, RandomState};

/// The place of this among the skills.
const PICKPOCKET: usize = 7;

/// The player reaches into the pockets of somebody.
#[derive(Message, Debug, Clone, Copy)]
pub struct PicksPocket(pub Entity);

/// Opens the pockets of somebody, unless they know the player already.
pub(super) fn reach(
    mut wishes: MessageReader<PicksPocket>,
    people: Query<(&FormId, &Actor), Without<Fighter>>,
    (things, mut holders): (Res<Things>, ResMut<Holders>),
    mut bag: ResMut<Bag>,
    mut input: PlayerInput,
    mut notices: MessageWriter<ObjectiveNotice>,
) {
    let Some(wish) = wishes.read().last() else {
        return;
    };
    let Ok((id, actor)) = people.get(wish.0) else {
        return;
    };
    let base = actor.base_form_id;
    let name = things.person_name(base);
    if holders.wary.contains(&id.0) {
        let words = format!("{name} {}", things.word("sNoPickPocketAgain").trim());
        notices.write(ObjectiveNotice::words(words));
        return;
    }
    let pockets = holders.containers.entry(id.0);
    pockets.or_insert_with(|| things.pockets(base));
    bag.rob((id.0, name), base);
    input.take();
}

impl Things {
    /// What somebody carries. It stays theirs when it is stolen.
    pub(super) fn pockets(&self, base: u32) -> Inventory {
        let mut pockets = Inventory::default();
        for stack in person::belongings(self, base).stacks() {
            pockets.add(stack.form, stack.count, Some(base));
        }
        pockets
    }

    /// Whether the player can reach a thing in a pocket.
    pub(super) fn is_loose(&self, form: u32) -> bool {
        let is_worn = self
            .item(form)
            .is_some_and(|item| item.places != Places::default());
        !is_worn || self.with_pocket_perks(perk::POCKET_WORN, 0.0, form) > 0.0
    }

    /// The chance in hundredths that nobody feels it when the player takes these.
    fn pocket_chance(&self, base: u32, stack: Stack, count: u32) -> f32 {
        // silent-ok: whoever has no record has no practice.
        let skill = |who| {
            self.fight_skills(who)
                .map_or(0.0, |(skills, _)| skills[PICKPOCKET])
        };
        #[allow(clippy::cast_precision_loss, reason = "a pocket holds little")]
        let weight = self.weight(stack.form) * count as f32;
        let value = self.pocket_value(stack.form, count);
        let chance = pocket::chance(skill(PLAYER_BASE), skill(base), value, weight);
        pocket::limited(self.with_pocket_perks(perk::POCKET_CHANCE, chance, stack.form))
    }

    #[allow(clippy::cast_precision_loss, reason = "a pocket holds little")]
    fn pocket_value(&self, form: u32, count: u32) -> f32 {
        // silent-ok: what is no thing has no value.
        self.item(form).map_or(0, |item| item.value) as f32 * count as f32
    }

    /// Takes it, if nobody feels it: what the player learns from it. `None` if they are caught.
    pub(super) fn slips_out(&self, base: u32, stack: Stack, count: u32) -> Option<Learns> {
        let luck = RandomState::new().build_hasher().finish() % 10_000;
        // silent-ok: it is below ten thousand.
        let luck = f32::from(u16::try_from(luck).unwrap_or(0)) / 100.0;
        let chance = self.pocket_chance(base, stack, count);
        debug!("picking a pocket: {chance} of 100, and {luck} was thrown");
        let practice = pocket::practice(self.pocket_value(stack.form, count));
        (luck < chance).then_some(Learns::Use(PICKPOCKET, practice))
    }
}
