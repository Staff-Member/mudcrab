//! What the player does against the law, and who hears of it.

use super::{Holders, PlayerMoved, Things, fields};
use crate::{
    doors::DoorDestination,
    papyrus_host::{ItemsMoved, PLAYER_REFERENCE},
    vitals::PLAYER_BASE,
};
use bevy::{ecs::system::SystemParam, prelude::*};
use color_eyre::eyre::Result;
use combat_rules::actor::Class;
use inventory_rules::{
    crime::{Crime, Law, Record},
    inventory::GOLD,
    person,
};
use shared::records::ArchivedRecordData;
use std::{collections::HashMap, sync::Arc};
use world_data::tables::WorldTables;

/// `IsGuardFaction`, to which all guards belong.
const GUARDS: u32 = 0x8_6EEE;

/// What becomes of the crimes of the player. Scripts of the talk with a guard ask for it.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Justice {
    /// The player pays this faction. `stolen`: gives back what was stolen. `goes`: is led out.
    Pay { law: u32, stolen: bool, goes: bool },
    /// The player goes to the jail of this faction. `all`: everything is taken away.
    Jail { law: u32, all: bool },
    /// The gold that this faction wants is now this much, or this much more.
    Gold {
        law: u32,
        violent: bool,
        gold: i64,
        adds: bool,
    },
    /// The player does not let this guard arrest them.
    Resist(u32),
    /// Nobody fights the player any more.
    Calm,
    /// The player sleeps in the jail until the time is over.
    Serve,
}

/// The place in a jail and the one before its door.
#[derive(Debug, Clone, PartialEq)]
pub struct Jail {
    pub inside: DoorDestination,
    pub outside: DoorDestination,
}

/// A building that belongs to somebody and is not open to everybody.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Home {
    owner: u32,
    /// The locked doors that lead into it.
    doors: Vec<u32>,
}

impl Home {
    pub(super) fn of(owner: u32) -> Self {
        let doors = Vec::new();
        Self { owner, doors }
    }

    #[cfg(test)]
    pub(super) fn behind(owner: u32, door: u32) -> Self {
        let doors = vec![door];
        Self { owner, doors }
    }
}

/// Whether everybody may enter a cell (`DATA` flag).
pub(super) fn is_public(cell: &ArchivedRecordData) -> bool {
    let data = fields(cell).find(|(tag, _)| *tag == b"DATA");
    data.and_then(|(_, data)| data.first())
        .is_some_and(|flags| flags & 0x20 != 0)
}

/// The player did something that is forbidden. Whether anybody noticed it is not said.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct Offence {
    pub crime: Crime,
    /// The person or the faction that was wronged.
    pub against: u32,
    /// Somebody who was killed, and cannot tell it.
    pub silent: Option<Entity>,
}

impl Offence {
    pub fn new(crime: Crime, against: u32) -> Self {
        Self {
            crime,
            against,
            silent: None,
        }
    }

    /// The murder of somebody with this base record, who cannot tell it.
    pub fn murder(against: u32, victim: Entity) -> Self {
        Self {
            crime: Crime::Murder,
            against,
            silent: Some(victim),
        }
    }
}

/// The door for the law to what the player holds: their crimes, their gold, and what a jail keeps.
#[derive(SystemParam)]
pub struct Ledger<'w> {
    holders: ResMut<'w, Holders>,
}

impl Ledger<'_> {
    pub fn holders(&self) -> &Holders {
        &self.holders
    }

    pub fn crimes(&mut self) -> &mut Record {
        &mut self.holders.crimes
    }

    /// Takes gold from the player. Answers how much they had of it.
    pub fn take_gold(&mut self, gold: u32) -> u32 {
        self.holders.player.remove(GOLD, gold)
    }

    /// Moves what fits out of the bag of the player into a chest.
    pub fn take_away(
        &mut self,
        things: &Things,
        chest: u32,
        fits: impl Fn(Option<u32>) -> bool,
    ) -> Vec<PlayerMoved> {
        things.take_away(&mut self.holders, chest, fits)
    }

    /// Gives the player back what a chest keeps.
    pub fn give_back(&mut self, things: &Things, chest: u32) -> Vec<PlayerMoved> {
        things.give_back(&mut self.holders, chest)
    }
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

    /// Who is wronged when the player picks this lock. Nobody minds it in jail, where leaving is
    /// the crime.
    pub(super) fn breaks_in(&self, holders: &Holders, reference: u32) -> Option<Offence> {
        let owner = self.locks.get(&reference)?.owner?;
        let is_wrong = self.is_of_others(Some(owner)) && holders.crimes.sentence.is_none();
        is_wrong.then_some(Offence {
            crime: Crime::Trespass,
            against: owner,
            silent: None,
        })
    }

    /// Who is wronged while the player is in this building. Whoever came through an open door or
    /// has the key is a guest.
    pub fn intrudes(&self, holders: &Holders, cell: u32) -> Option<Offence> {
        let home = self.homes.get(&cell)?;
        let is_broken = |door: &u32| {
            let key = self.locks.get(door).and_then(|lock| lock.key);
            holders.unlocked.contains(door) && key.is_none_or(|key| holders.player.count(key) == 0)
        };
        let is_wrong = self.is_of_others(Some(home.owner))
            && holders.crimes.sentence.is_none()
            && home.doors.iter().any(is_broken);
        is_wrong.then_some(Offence {
            crime: Crime::Trespass,
            against: home.owner,
            silent: None,
        })
    }

    /// Finds the locked doors of the homes.
    pub(super) fn read_homes(&mut self, tables: &WorldTables) -> Result<()> {
        if self.homes.is_empty() || self.locks.is_empty() {
            return Ok(());
        }
        let links = tables.table("door_links")?;
        for door in self.locks.keys() {
            if let Some(link) = links.first("ref_id", *door)?
                && let Some(cell) = link.get::<Option<u32>>("destination_cell_id")?
                && let Some(home) = self.homes.get_mut(&cell)
            {
                home.doors.push(*door);
            }
        }
        Ok(())
    }

    /// Whether somebody is this person, or belongs to this faction.
    pub fn is_or_serves(&self, base: u32, owner: u32) -> bool {
        base == owner || person::factions(self, base).contains(&owner)
    }

    /// Whether somebody does the work of a guard. Commanders and soldiers can belong to the guards
    /// without the class for it, and then they have no words for an arrest.
    pub fn is_guard(&self, base: u32) -> bool {
        let class = person::stats(self, base).and_then(|stats| stats.class);
        let class = class.and_then(|class| self.classes.get(&class));
        class.is_some_and(Class::is_guard) && person::factions(self, base).contains(&GUARDS)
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

    /// Who hears of crimes against whom, for all people of the game.
    pub(super) fn note_laws(&mut self) {
        let laws = self.people.keys();
        let laws = laws.filter_map(|base| Some((*base, self.law_of(*base)?)));
        self.law_by_person = Arc::new(laws.collect());
    }

    pub fn law_by_person(&self) -> Arc<HashMap<u32, u32>> {
        self.law_by_person.clone()
    }

    /// The marker of a jail is a door from outside to inside, and that one leads back.
    pub(super) fn read_jails(&mut self, tables: &WorldTables) -> Result<()> {
        let wanted = self.laws.iter();
        let wanted = wanted.filter_map(|(id, (law, _))| Some((*id, law.jail?)));
        let wanted: Vec<_> = wanted.collect();
        if wanted.is_empty() {
            return Ok(());
        }
        let links = tables.table("door_links")?;
        let leads = |door: u32| -> Result<Option<DoorDestination>> {
            let Some(row) = links.first("ref_id", door)? else {
                return Ok(None);
            };
            let world = row.get::<Option<u32>>("destination_worldspace_id")?;
            let cell = row.get::<Option<u32>>("destination_cell_id")?;
            Ok(Some(DoorDestination::of_record(
                row.get("destination_ref_id")?,
                (cell.filter(|_| world.is_none()), world),
                [row.get("pos_x")?, row.get("pos_y")?, row.get("pos_z")?],
                [row.get("rot_x")?, row.get("rot_y")?, row.get("rot_z")?],
            )))
        };
        for (law, marker) in wanted {
            let Some(inside) = leads(marker)? else {
                continue;
            };
            if let Some(outside) = leads(inside.destination_ref_id)? {
                self.jails.insert(law, Jail { inside, outside });
            }
        }
        Ok(())
    }

    pub fn jail(&self, law: u32) -> Option<&Jail> {
        self.jails.get(&law)
    }

    /// Moves what fits out of the bag of the player into a chest.
    pub fn take_away(
        &self,
        holders: &mut Holders,
        chest: u32,
        fits: impl Fn(Option<u32>) -> bool,
    ) -> Vec<PlayerMoved> {
        if holders.of(self, chest).is_none() {
            warn!("the chest {chest:08X} of a jail is missing");
            return Vec::new();
        }
        let gone = holders.player.stacks().iter().copied();
        let gone: Vec<_> = gone.filter(|stack| fits(stack.owner)).collect();
        for stack in &gone {
            holders.player.take(stack.form, stack.count, stack.owner);
            if let Some(into) = holders.containers.get_mut(&chest) {
                into.add(stack.form, stack.count, stack.owner);
            }
        }
        let Holders { player, worn, .. } = holders;
        worn.keep(player);
        let moved = gone.iter().map(|stack| {
            let (from, to) = (Some(PLAYER_REFERENCE), Some(chest));
            PlayerMoved(ItemsMoved::between(from, to, stack.form, stack.count))
        });
        moved.collect()
    }

    /// Gives the player back what a chest keeps.
    pub fn give_back(&self, holders: &mut Holders, chest: u32) -> Vec<PlayerMoved> {
        let kept = holders.containers.get_mut(&chest).map(std::mem::take);
        // silent-ok: a chest that was never opened keeps nothing of the player.
        let kept = kept.unwrap_or_default();
        let moved = kept.stacks().iter().map(|stack| {
            holders.player.add(stack.form, stack.count, stack.owner);
            let (from, to) = (Some(chest), Some(PLAYER_REFERENCE));
            PlayerMoved(ItemsMoved::between(from, to, stack.form, stack.count))
        });
        moved.collect()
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
