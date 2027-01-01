//! What the player does against the law, and who hears of it.

use super::Things;
use crate::vitals::PLAYER_BASE;
use bevy::prelude::*;
use inventory_rules::{
    crime::{Crime, Law},
    person,
};

/// `IsGuardFaction`, to which all guards belong.
const GUARDS: u32 = 0x8_6EEE;

/// The player did something that is forbidden. Whether anybody noticed it is not said.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct Offence {
    pub crime: Crime,
    /// The person or the faction that was wronged.
    pub against: u32,
    /// Somebody who was killed, and cannot tell it.
    pub silent: Option<Entity>,
}

impl Things {
    /// Whether something belongs to somebody else than the player.
    pub(super) fn is_of_others(&self, owner: Option<u32>) -> bool {
        owner.is_some_and(|owner| !self.is_or_serves(PLAYER_BASE, owner))
    }

    /// The theft of these forms, each with its count.
    pub(super) fn theft(&self, owner: u32, got: &[(u32, u32)]) -> Offence {
        let values = got.iter().map(|(form, count)| {
            // silent-ok: what is no thing has no value.
            let value = self.item(*form).map_or(0, |item| item.value);
            value.saturating_mul(*count)
        });
        let value = values.fold(0, u32::saturating_add).max(1);
        Offence {
            crime: Crime::Theft(value),
            against: owner,
            silent: None,
        }
    }

    /// Whether somebody is this person, or belongs to this faction.
    pub fn is_or_serves(&self, base: u32, owner: u32) -> bool {
        base == owner || person::factions(self, base).contains(&owner)
    }

    pub fn is_guard(&self, base: u32) -> bool {
        person::factions(self, base).contains(&GUARDS)
    }

    /// The faction that hears of crimes against somebody.
    pub fn law_of(&self, base: u32) -> Option<u32> {
        person::law(self, base)
    }

    pub fn law(&self, faction: u32) -> Option<&Law> {
        self.laws.get(&faction).map(|(law, _)| law)
    }

    /// The name of a faction, as messages about a bounty have it.
    pub fn law_name(&self, faction: u32) -> &str {
        self.laws.get(&faction).map_or("", |(_, name)| name)
    }

    /// Whether the people of one faction care about crimes against the other one.
    pub fn share_crimes(&self, one: u32, other: u32) -> bool {
        let group = || self.form_lists.get(&self.law(other)?.group?);
        one == other || group().is_some_and(|group| group.contains(&one) && group.contains(&other))
    }

    /// All factions that keep account of crimes.
    pub fn courts(&self) -> impl Iterator<Item = u32> {
        let courts = self.laws.iter();
        courts.filter_map(|(id, (law, _))| law.keeps_account().then_some(*id))
    }

    /// Gives somebody a crime faction, for tests.
    #[cfg(test)]
    pub(crate) fn add_law(&mut self, base: u32, faction: u32, fields: &[(&[u8], &[u8])]) {
        let form = faction.to_le_bytes();
        let person = [(&b"CRIF"[..], &form[..])];
        self.people.insert(base, person::Person::read(person));
        let law = Law::read(fields.iter().copied());
        self.laws.insert(faction, (law, "Testhold".to_owned()));
    }
}
