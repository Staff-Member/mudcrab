//! What a crime costs, and which faction wants the gold for it.

use crate::item::long;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Something that the law forbids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Crime {
    /// Taking things of this value, all of them together.
    Theft(u32),
    Pickpocketing,
    Trespass,
    Assault,
    Murder,
    Escape,
}

impl Crime {
    /// Whether it counts among the violent ones.
    pub fn is_violent(self) -> bool {
        matches!(self, Self::Assault | Self::Murder)
    }

    /// The flag of a faction that lets this pass.
    fn let_pass(self) -> u32 {
        match self {
            Self::Murder => 0x80,
            Self::Assault => 0x100,
            Self::Theft(_) => 0x200,
            Self::Trespass => 0x400,
            Self::Pickpocketing => 0x2000,
            Self::Escape => 0,
        }
    }
}

/// How a faction answers crimes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Law {
    flags: u32,
    /// Its guards arrest somebody.
    pub arrests: bool,
    /// Its guards attack a criminal at once.
    pub attacks_on_sight: bool,
    murder: u16,
    assault: u16,
    trespass: u16,
    pickpocketing: u16,
    /// What a theft costs for each gold of its value.
    theft: f32,
    escape: u16,
    /// The list of the factions that tell each other of crimes.
    pub group: Option<u32>,
    /// Where the prison is, and where its stolen things and those of the prisoners are kept.
    pub jail: Option<u32>,
    pub stolen: Option<u32>,
    pub belongings: Option<u32>,
}

impl Law {
    /// Reads the fields of a `FACT` record.
    pub fn read<'a>(fields: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) -> Self {
        let mut law = Self::default();
        let form = |data: &[u8]| long(data, 0).filter(|form| *form != 0);
        for (tag, data) in fields {
            match tag {
                // silent-ok: a faction without flags does nothing about crimes.
                b"DATA" => law.flags = long(data, 0).unwrap_or_default(),
                b"CRVA" => law.fines(data),
                b"CRGR" => law.group = form(data),
                b"JAIL" => law.jail = form(data),
                b"STOL" => law.stolen = form(data),
                b"PLCN" => law.belongings = form(data),
                _ => {}
            }
        }
        law
    }

    /// Old records end before the last numbers, which then are zero.
    fn fines(&mut self, data: &[u8]) {
        let short = |at: usize| {
            let bytes = data.get(at..).and_then(|data| data.first_chunk());
            // silent-ok: see above.
            bytes.map_or(0, |bytes| u16::from_le_bytes(*bytes))
        };
        let flag = |at: usize| data.get(at).is_some_and(|flag| *flag != 0);
        (self.arrests, self.attacks_on_sight) = (flag(0), flag(1));
        (self.murder, self.assault) = (short(2), short(4));
        (self.trespass, self.pickpocketing) = (short(6), short(8));
        // silent-ok: see above.
        self.theft = long(data, 12).map_or(0.0, f32::from_bits);
        self.escape = short(16);
    }

    /// Whether it keeps account of crimes at all.
    pub fn keeps_account(&self) -> bool {
        self.flags & 0x40 != 0
    }

    /// Whether its people let this crime pass.
    pub fn lets_pass(&self, crime: Crime) -> bool {
        self.flags & crime.let_pass() != 0
    }

    /// The gold that it wants for a crime.
    pub fn fine(&self, crime: Crime) -> u32 {
        match crime {
            Crime::Theft(_) if self.theft <= 0.0 => 0,
            Crime::Theft(value) => share(value, self.theft).max(1),
            Crime::Pickpocketing => self.pickpocketing.into(),
            Crime::Trespass => self.trespass.into(),
            Crime::Assault => self.assault.into(),
            Crime::Murder => self.murder.into(),
            Crime::Escape => self.escape.into(),
        }
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "a value is a small number that is not below zero"
)]
fn share(value: u32, part: f32) -> u32 {
    (value as f32 * part) as u32
}

/// What one faction wants from the player.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounty {
    pub violent: u32,
    pub nonviolent: u32,
}

impl Bounty {
    pub fn sum(self) -> u32 {
        self.violent.saturating_add(self.nonviolent)
    }
}

/// Gold for each day in jail, and the most days.
///
/// STAND-IN(#1321): both numbers are unverified. The game has them in settings that its files leave
/// as they are.
const A_DAY: u32 = 100;
const MOST_DAYS: u32 = 7;

/// A time in jail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sentence {
    /// The faction whose jail it is.
    pub law: u32,
    pub days: u32,
}

/// The crimes of the player that somebody knows of, and those that nobody saw.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    bounties: HashMap<u32, Bounty>,
    /// The value of what was stolen without a witness.
    pub unseen: u32,
    /// While the player is in jail.
    pub sentence: Option<Sentence>,
}

impl Record {
    /// What a faction wants. Nothing from one that knows of no crime.
    pub fn of(&self, faction: u32) -> Bounty {
        // silent-ok: see above.
        self.bounties.get(&faction).copied().unwrap_or_default()
    }

    /// Every faction that wants something.
    pub fn all(&self) -> impl Iterator<Item = (u32, Bounty)> {
        let all = self.bounties.iter();
        all.map(|(faction, bounty)| (*faction, *bounty))
    }

    /// Adds the fine for a crime, and answers how much it is.
    pub fn charge(&mut self, faction: u32, law: &Law, crime: Crime) -> u32 {
        let fine = law.fine(crime);
        if fine == 0 || !law.keeps_account() || law.lets_pass(crime) {
            return 0;
        }
        let bounty = self.bounties.entry(faction).or_default();
        let sum = if crime.is_violent() {
            &mut bounty.violent
        } else {
            &mut bounty.nonviolent
        };
        *sum = sum.saturating_add(fine);
        fine
    }

    /// Changes the gold for the violent crimes or for the others. A script does it.
    pub fn set(&mut self, faction: u32, is_violent: bool, change: impl FnOnce(u32) -> u32) {
        let bounty = self.bounties.entry(faction).or_default();
        let sum = if is_violent {
            &mut bounty.violent
        } else {
            &mut bounty.nonviolent
        };
        *sum = change(*sum);
        if bounty.sum() == 0 {
            self.bounties.remove(&faction);
        }
    }

    /// Puts the player into the jail of a faction, for as long as the crimes ask for.
    pub fn imprison(&mut self, law: u32) -> Sentence {
        let days = (self.of(law).sum() / A_DAY).clamp(1, MOST_DAYS);
        *self.sentence.insert(Sentence { law, days })
    }

    /// Forgets what a faction wants, and answers how much it was.
    pub fn clear(&mut self, faction: u32) -> u32 {
        // silent-ok: a faction that knows of no crime wants nothing.
        self.bounties.remove(&faction).unwrap_or_default().sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITERUN: u32 = 0x267EA;

    /// The faction of Whiterun as the game has it.
    fn whiterun(flags: u32) -> Law {
        let flags = flags.to_le_bytes();
        let fines = [
            1, 1, 0xE8, 3, 0x28, 0, 5, 0, 0x19, 0, 0, 0x3F, 0, 0, 0, 0x3F, 0x64, 0, 0xE8, 3,
        ];
        let fields: [(&[u8], &[u8]); 4] = [
            (b"DATA", &flags),
            (b"JAIL", &[0xE5, 0x67, 2, 0]),
            (b"CRVA", &fines),
            (b"CRGR", &[0x53, 0x69, 2, 0]),
        ];
        Law::read(fields)
    }

    #[test]
    fn the_fines_are_those_of_the_game() {
        let law = whiterun(0x9040);
        let crimes = [
            (Crime::Murder, 1_000),
            (Crime::Assault, 40),
            (Crime::Trespass, 5),
            (Crime::Pickpocketing, 25),
            (Crime::Escape, 100),
            (Crime::Theft(101), 50),
            (Crime::Theft(1), 1),
        ];
        for (crime, fine) in crimes {
            assert_eq!(law.fine(crime), fine, "{crime:?}");
        }
        assert!(law.arrests && law.attacks_on_sight && law.keeps_account());
        assert_eq!((law.group, law.jail), (Some(0x26953), Some(0x267E5)));
    }

    #[test]
    fn a_short_record_has_no_fine_for_theft() {
        let fields: [(&[u8], &[u8]); 1] =
            [(b"CRVA", &[1, 1, 0xE8, 3, 0x28, 0, 5, 0, 0x19, 0, 0, 0])];
        let law = Law::read(fields);
        assert_eq!(law.fine(Crime::Theft(500)), 0);
        assert_eq!(law.fine(Crime::Murder), 1_000);
    }

    #[test]
    fn bounties_add_up_until_they_are_cleared() {
        let law = whiterun(0x9040);
        let mut record = Record::default();
        assert_eq!(record.charge(WHITERUN, &law, Crime::Assault), 40);
        assert_eq!(record.charge(WHITERUN, &law, Crime::Theft(20)), 10);
        let bounty = record.of(WHITERUN);
        assert_eq!((bounty.violent, bounty.nonviolent), (40, 10));
        assert_eq!(record.of(1), Bounty::default());
        assert_eq!(record.clear(WHITERUN), 50);
        assert_eq!(record, Record::default());
    }

    #[test]
    fn scripts_change_bounties_and_days_follow_from_them() {
        let mut record = Record::default();
        record.set(WHITERUN, true, |gold| gold + 1_040);
        record.set(WHITERUN, false, |_| 10);
        assert_eq!(record.of(WHITERUN).sum(), 1_050);
        assert_eq!(record.imprison(WHITERUN).days, 7);
        record.set(WHITERUN, true, |_| 0);
        assert_eq!(record.imprison(WHITERUN).days, 1);
        record.set(WHITERUN, false, |_| 0);
        assert_eq!(record.all().count(), 0);
    }

    #[test]
    fn some_factions_let_crimes_pass_or_keep_no_account() {
        let mut record = Record::default();
        assert_eq!(
            record.charge(1, &whiterun(0x40 | 0x200), Crime::Theft(20)),
            0
        );
        assert_eq!(record.charge(1, &whiterun(0), Crime::Murder), 0);
        assert_eq!(record, Record::default());
    }
}
