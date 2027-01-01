//! Chooses what an actor does now: the first package of its list that the time and its conditions
//! allow.

use crate::package::{Day, Forms, Package, Schedule};
use color_eyre::eyre::{Result, eyre};
use std::collections::HashMap;

const MINUTES_OF_A_DAY: u32 = 24 * 60;
/// Of an NPC with a template: its packages are those of the template.
const TEMPLATE_PACKAGES: u16 = 0x20;
/// How many templates may stand behind each other.
const DEEPEST: usize = 16;

/// The time in the game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    /// From 0.
    pub month: u8,
    /// From 1.
    pub date: u8,
    /// From 0 for Sundas.
    pub weekday: u8,
    /// Since midnight.
    pub minute: u32,
    /// How many days the month before this one has.
    pub last_month: u8,
}

impl Now {
    fn yesterday(self) -> Self {
        let first = self.date <= 1;
        Self {
            month: if first {
                (self.month + 11) % 12
            } else {
                self.month
            },
            date: if first {
                self.last_month
            } else {
                self.date - 1
            },
            weekday: (self.weekday + 6) % 7,
            minute: self.minute + MINUTES_OF_A_DAY,
            ..self
        }
    }
}

impl Schedule {
    /// A package that began before midnight belongs to the day before.
    pub fn allows(&self, now: Now) -> bool {
        let Some(hour) = self.hour else {
            return self.is_day(now);
        };
        let start = u32::from(hour) * 60 + u32::from(self.minute.unwrap_or(0));
        [now, now.yesterday()].into_iter().any(|now| {
            let since = now.minute.checked_sub(start);
            since.is_some_and(|since| since < self.minutes) && self.is_day(now)
        })
    }

    fn is_day(&self, now: Now) -> bool {
        let weekday = self.day.is_none_or(|day| match day {
            Day::Week(day) => now.weekday == day,
            Day::Weekdays => (1..=5).contains(&now.weekday),
            Day::Weekends => matches!(now.weekday, 0 | 6),
            Day::MondayWednesdayFriday => matches!(now.weekday, 1 | 3 | 5),
            Day::TuesdayThursday => matches!(now.weekday, 2 | 4),
        });
        weekday
            && self.month.is_none_or(|month| now.month == month)
            && self.date.is_none_or(|date| now.date == date)
    }
}

/// The first package of `list` that fits. Conditions are only asked for when the time is right.
pub fn choose(
    list: &[u32],
    packages: &HashMap<u32, Package>,
    now: Now,
    mut conditions: impl FnMut(u32) -> bool,
) -> Option<u32> {
    list.iter().copied().find(|id| {
        packages.get(id).is_some_and(|package| {
            package.schedule.allows(now) && (package.conditions == 0 || conditions(*id))
        })
    })
}

/// The list for everybody whose record names none. Its plugin is always the first one.
const DEFAULT_LIST: u32 = 0x0002_1e81;

/// What the record of an NPC says about its packages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Person {
    packages: Vec<u32>,
    /// A list of packages that come after its own, where the record names one.
    default_list: Option<u32>,
    template: u32,
}

impl Person {
    pub fn read<'a>(
        fields: impl Iterator<Item = Result<([u8; 4], &'a [u8])>>,
        forms: Forms,
    ) -> Result<Self> {
        let mut person = Self::default();
        let mut of_template = false;
        for field in fields {
            let (kind, value) = field?;
            let form = || {
                let id = value.first_chunk().ok_or_else(|| eyre!("a link is cut"))?;
                Ok::<_, color_eyre::Report>(forms(u32::from_le_bytes(*id)))
            };
            match &kind {
                b"PKID" => person.packages.push(form()?),
                b"DPLT" => person.default_list = Some(form()?),
                b"TPLT" => person.template = form()?,
                b"ACBS" => {
                    let flags = value
                        .get(18..20)
                        .ok_or_else(|| eyre!("the settings are cut"))?;
                    let flags = u16::from_le_bytes([flags[0], flags[1]]);
                    of_template = flags & TEMPLATE_PACKAGES != 0;
                }
                _ => {}
            }
        }
        if !of_template {
            person.template = 0;
        }
        Ok(person)
    }
}

/// Every package that an NPC may run, the first ones first. `list` gives the members of a form
/// list, `resolve` the NPC that a levelled list stands for.
pub fn packages_of(
    npc: u32,
    people: &HashMap<u32, Person>,
    list: impl Fn(u32) -> Vec<u32>,
    resolve: impl Fn(u32) -> Option<u32>,
) -> Vec<u32> {
    let mut id = npc;
    for _ in 0..DEEPEST {
        let Some(person) = people.get(&id).or_else(|| people.get(&resolve(id)?)) else {
            return Vec::new();
        };
        if person.template == 0 {
            let mut all = person.packages.clone();
            all.extend(list(person.default_list.unwrap_or(DEFAULT_LIST)));
            return all;
        }
        id = person.template;
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(weekday: u8, hour: u32) -> Now {
        Now {
            month: 7,
            date: 17,
            weekday,
            minute: hour * 60,
            last_month: 31,
        }
    }

    fn hours(hour: u8, hours: u32) -> Schedule {
        Schedule {
            hour: Some(hour),
            minutes: hours * 60,
            ..Default::default()
        }
    }

    #[test]
    fn a_night_goes_on_after_midnight() {
        let night = hours(22, 8);
        let awake: Vec<_> = (0..24).filter(|hour| !night.allows(at(0, *hour))).collect();
        assert_eq!(awake, (6..22).collect::<Vec<_>>());
        assert!(Schedule::default().allows(at(0, 3)));
        assert!((0..24).all(|hour| hours(6, 24).allows(at(0, hour))));
    }

    #[test]
    fn the_night_belongs_to_the_day_it_began_on() {
        let party = Schedule {
            day: Some(Day::Weekends),
            ..hours(20, 8)
        };
        assert!(party.allows(at(0, 21)) && party.allows(at(1, 2)));
        assert!(!party.allows(at(6, 2)) && !party.allows(at(1, 21)));
        let last_day = Schedule {
            month: Some(6),
            date: Some(31),
            ..hours(20, 8)
        };
        let first = Now {
            date: 1,
            ..at(3, 1)
        };
        assert!(last_day.allows(first) && !last_day.allows(at(3, 1)));
    }

    fn package(schedule: Schedule, conditions: usize) -> Package {
        let fields = [(*b"PKCU", &[0; 12][..]), (*b"XNAM", &[0])].map(Ok);
        let package = Package::read(fields.into_iter(), &|id| id).unwrap();
        Package {
            schedule,
            conditions,
            ..package
        }
    }

    #[test]
    fn the_first_package_that_fits_is_chosen() {
        let packages = HashMap::from([
            (1, package(hours(8, 12), 0)),
            (2, package(Schedule::default(), 1)),
            (3, package(Schedule::default(), 0)),
        ]);
        let choose = |hour, holds| choose(&[9, 1, 2, 3], &packages, at(2, hour), |_| holds);
        assert_eq!(choose(9, false), Some(1));
        assert_eq!(choose(21, true), Some(2));
        assert_eq!(choose(21, false), Some(3));
    }

    #[test]
    fn packages_come_from_the_template_and_then_the_default_list() {
        let person = |packages: &[u32], default_list, template| Person {
            packages: packages.to_vec(),
            default_list,
            template,
        };
        let people = HashMap::from([
            (1, person(&[5], None, 20)),
            (2, person(&[6, 7], Some(30), 0)),
            (3, person(&[], None, 3)),
            (5, person(&[4], None, 0)),
        ]);
        let list = |id| match id {
            30 => vec![8],
            DEFAULT_LIST => vec![9],
            _ => Vec::new(),
        };
        let of = |npc| packages_of(npc, &people, list, |id| (id == 20).then_some(2));
        assert_eq!(of(1), [6, 7, 8]);
        assert_eq!(of(5), [4, 9]);
        assert!(of(3).is_empty() && of(4).is_empty());
    }

    #[test]
    fn only_some_templates_give_their_packages() {
        let read = |flags: u16| {
            let mut settings = [0; 24];
            settings[18..20].copy_from_slice(&flags.to_le_bytes());
            let fields: [([u8; 4], &[u8]); 3] = [
                (*b"ACBS", &settings),
                (*b"TPLT", &[9, 0, 0, 0]),
                (*b"PKID", &[5, 0, 0, 0]),
            ];
            Person::read(fields.into_iter().map(Ok), &|id| id).unwrap()
        };
        assert_eq!((read(TEMPLATE_PACKAGES).template, read(1).template), (9, 0));
        assert_eq!(read(1).packages, [5]);
    }
}
