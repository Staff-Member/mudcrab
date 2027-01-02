//! Shops: a merchant opens the lists of a container, and every thing that moves has its price.
//!
//! STAND-IN(#563): the conditions of a shop, perks, blessings and what lies in the shop do not count,
//! and the goods come back only with a new game.

use super::{Holders, Things, bag::Bag};
use crate::{
    actors::Actor, physics::PlayerInput, streaming::ActiveSpace, sun::GameClock,
    vitals::PLAYER_BASE, world::components::FormId,
};
use bevy::prelude::*;
use inventory_rules::{
    inventory::{GOLD, Stack},
    item::Kind,
    perk, person,
    trade::{Place, Prices, Shop},
};
use std::{collections::HashMap, sync::Arc};

/// The place of this among the skills.
pub(super) const SPEECH: usize = 11;

/// A merchant wants to show what they sell.
#[derive(Message, Debug, Clone, Copy)]
pub struct WantsTrade(pub u32);

/// The shop behind the open lists.
#[derive(Debug, Clone, Copy)]
pub(super) struct Deal {
    shop: u32,
    speech: f32,
}

impl Deal {
    /// Whether a thing of the player (`own`) or of the merchant is on sale.
    pub(super) fn has(&self, things: &Things, stack: &Stack, own: bool) -> bool {
        let Some(shop) = things.shops.get(&self.shop) else {
            return false;
        };
        if stack.form == GOLD {
            return false;
        }
        let honest = shop.buys_stolen || stack.owner.is_none();
        let keywords = things
            .keywords
            .get(&stack.form)
            .map_or(&[][..], Vec::as_slice);
        let is_key = things
            .item(stack.form)
            .is_some_and(|item| item.kind == Kind::Key);
        let list = |list: u32| things.form_lists.get(&list).map(Vec::as_slice);
        !own || honest && shop.deals_in(keywords, is_key, list)
    }

    /// What one thing costs the player, or brings them.
    pub(super) fn price(&self, things: &Things, form: u32, own: bool) -> u32 {
        let value = things.item(form).map_or(0, |item| item.value);
        let mut prices = Prices::default();
        // STAND-IN(#1321): perks that ask who the merchant is do not count.
        prices.buying = things.with_perks(perk::BUYING, prices.buying, |_| None);
        prices.selling = things.with_perks(perk::SELLING, prices.selling, |_| None);
        if own {
            prices.to_sell(value, self.speech)
        } else {
            prices.to_buy(value, self.speech)
        }
    }

    /// Pays for `count` things. Answers how many change hands and for how much gold: what the player cannot pay for stays,
    /// and a merchant without enough gold gives what they have.
    pub(super) fn pay(
        &self,
        things: &Things,
        holders: &mut Holders,
        chest: u32,
        (form, own, count): (u32, bool, u32),
    ) -> (u32, u32) {
        let price = self.price(things, form, own);
        let Some(till) = holders.containers.get_mut(&chest) else {
            return (0, 0);
        };
        let (payer, paid) = if own {
            (till, &mut holders.player)
        } else {
            (&mut holders.player, till)
        };
        let gold = payer.count(GOLD);
        let count = match gold.checked_div(price) {
            Some(most) if !own => count.min(most),
            _ => count,
        };
        let sum = price.saturating_mul(count).min(gold);
        if sum > 0 {
            payer.remove(GOLD, sum);
            paid.add(GOLD, sum, None);
        }
        (count, sum)
    }
}

/// Opens the shop of a merchant.
pub(super) fn trade(
    mut wishes: MessageReader<WantsTrade>,
    (things, mut holders): (Res<Things>, ResMut<Holders>),
    people: Query<(&FormId, &Actor)>,
    (clock, space): (Option<Res<GameClock>>, Option<Res<ActiveSpace>>),
    mut bag: ResMut<Bag>,
    mut input: PlayerInput,
) {
    let Some(WantsTrade(merchant)) = wishes.read().last().copied() else {
        return;
    };
    let Some((_, actor)) = people.iter().find(|(id, _)| id.0 == merchant) else {
        debug!("the merchant {merchant:08X} is not here");
        return;
    };
    #[allow(clippy::cast_possible_truncation, reason = "an hour is a small number")]
    let hour = clock.map(|clock| clock.hour() as f32);
    let cell = space.and_then(|space| space.interior);
    let Some((form, chest)) = things.shop_of(actor.base_form_id, hour, cell) else {
        debug!("{merchant:08X} has no shop that is open");
        return;
    };
    if holders.of(&things, chest).is_none() {
        warn!("the chest {chest:08X} of the merchant {merchant:08X} is missing");
        return;
    }
    // silent-ok: a player without a record has no practice.
    let speech = things
        .fight_skills(PLAYER_BASE)
        .map_or(0.0, |(skills, _)| skills[SPEECH]);
    let name = things.person_name(actor.base_form_id);
    bag.trade((chest, name), Deal { shop: form, speech });
    input.take();
}

impl Things {
    /// The shops by their factions.
    pub fn shops(&self) -> Arc<HashMap<u32, Shop>> {
        self.shops.clone()
    }

    /// The shop where somebody works now, and its chest. One in this cell comes before others.
    fn shop_of(&self, base: u32, hour: Option<f32>, cell: Option<u32>) -> Option<(u32, u32)> {
        let shops = person::factions(self, base).iter();
        let shops = shops.filter_map(|form| Some((*form, self.shops.get(form)?)));
        let is_open = |shop: &Shop| hour.is_none_or(|hour| shop.is_open(hour));
        let has_goods = |shop: &Shop| shop.place.is_some() && shop.chest.is_some();
        let open = shops.filter(|(_, shop)| has_goods(shop) && is_open(shop));
        let is_elsewhere = |shop: &Shop| match shop.place {
            Some(Place::Cell(place)) => Some(place) != cell,
            Some(Place::Everywhere) => false,
            _ => cell.is_some(),
        };
        let (form, shop) = open.min_by_key(|(_, shop)| is_elsewhere(shop))?;
        Some((form, shop.chest?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inventory_rules::{inventory::Inventory, item::Item};

    const SWORD: u32 = 0x10;
    const CHEST: u32 = 0x20;
    const SHOP: u32 = 0x30;

    /// A shop for everything, a sword that is worth 10 gold, and somebody without practice.
    fn shop(own: u32, till: u32) -> (Things, Holders, Deal) {
        let mut things = Things::default();
        let value = [10u32, 0].map(u32::to_le_bytes).concat();
        let fields: [(&[u8], &[u8]); 2] = [(b"FULL", b"Sword\0"), (b"DATA", &value)];
        things
            .items
            .extend(Item::read(b"MISC", fields).map(|item| (SWORD, item)));
        let sells = 0x4000u32.to_le_bytes();
        let fields: [(&[u8], &[u8]); 1] = [(b"DATA", &sells)];
        Arc::make_mut(&mut things.shops).extend(Shop::read(fields).map(|shop| (SHOP, shop)));
        let mut holders = Holders::default();
        holders.player.add(GOLD, own, None);
        let mut chest = Inventory::default();
        chest.add(GOLD, till, None);
        holders.containers.insert(CHEST, chest);
        let deal = Deal {
            shop: SHOP,
            speech: 0.0,
        };
        (things, holders, deal)
    }

    #[test]
    fn the_gold_goes_to_the_other_side() {
        let (things, mut holders, deal) = shop(100, 50);
        let mut pay = |own, count| deal.pay(&things, &mut holders, CHEST, (SWORD, own, count));
        // 33 gold for each, so the player can pay for three.
        assert_eq!(pay(false, 5), (3, 99));
        assert_eq!(pay(false, 1), (0, 0));
        assert_eq!(pay(true, 2), (2, 6));
        assert_eq!(holders.player.count(GOLD), 1 + 6);
        assert_eq!(holders.containers[&CHEST].count(GOLD), 149 - 6);
    }

    #[test]
    fn a_poor_merchant_gives_what_they_have() {
        let (things, mut holders, deal) = shop(0, 4);
        let paid = deal.pay(&things, &mut holders, CHEST, (SWORD, true, 2));
        assert_eq!(paid, (2, 4));
        assert_eq!(holders.player.count(GOLD), 4);
    }

    #[test]
    fn gold_and_stolen_things_are_not_on_sale() {
        let (things, _, deal) = shop(0, 0);
        let stack = |form, owner| Stack {
            form,
            count: 1,
            owner,
        };
        assert!(!deal.has(&things, &stack(GOLD, None), false));
        assert!(deal.has(&things, &stack(SWORD, None), true));
        assert!(!deal.has(&things, &stack(SWORD, Some(7)), true));
    }
}
