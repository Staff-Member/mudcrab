//! Which weather comes next: the lists of the regions and of the climate, by chance.

use color_eyre::eyre::{Result, ensure};
use game_files::plugin::{Record, fields};

/// The kind of `RDAT` block that holds the weather of a region.
const WEATHER: u32 = 3;
/// Hours that a weather may last when the climate is as calm as can be, without the first one.
const CALM_HOURS: f64 = 22.0;

/// A weather and how likely it is among the others of its list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chance {
    pub weather: u32,
    pub chance: i32,
    /// A global variable that holds the chance instead.
    pub global: Option<u32>,
}

/// An area of a worldspace with weather of its own.
#[derive(Debug, Clone, PartialEq)]
pub struct Region {
    pub world: u32,
    /// Wins over a region without the mark, whatever their priorities are.
    pub overrides: bool,
    pub priority: u8,
    /// The outlines, each a closed polygon.
    pub areas: Vec<Vec<[f32; 2]>>,
    pub weathers: Vec<Chance>,
}

impl Region {
    /// `None` for a region that says nothing about the weather.
    pub fn read(record: &Record<'_>) -> Result<Option<Self>> {
        let body = record.body()?;
        let (mut world, mut block) = (None, None);
        let (mut areas, mut weathers) = (Vec::new(), Vec::new());
        let (mut overrides, mut priority) = (false, 0);
        for field in fields(&body) {
            let (kind, data) = field?;
            match &kind {
                b"WNAM" => {
                    world = data
                        .first_chunk()
                        .map(|id| record.form(u32::from_le_bytes(*id)))
                }
                b"RPLD" => {
                    let points = data
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|at| f32::from_le_bytes(*at));
                    let points: Vec<f32> = points.collect();
                    areas.push(points.as_chunks::<2>().0.to_vec());
                }
                b"RDAT" => {
                    ensure!(data.len() >= 6, "a region block has no head");
                    let of = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                    block = Some(of);
                    if of == WEATHER {
                        overrides = data[4] & 1 != 0;
                        priority = data[5];
                    }
                }
                b"RDWT" if block == Some(WEATHER) => {
                    for [weather, chance, global] in words(data) {
                        weathers.push(Chance {
                            weather: record.form(weather),
                            chance: chance.cast_signed(),
                            global: (global != 0).then(|| record.form(global)),
                        });
                    }
                }
                _ => {}
            }
        }
        Ok(world.filter(|_| !weathers.is_empty()).map(|world| Self {
            world,
            overrides,
            priority,
            areas,
            weathers,
        }))
    }

    fn holds(&self, at: [f32; 2]) -> bool {
        self.areas.iter().any(|area| inside(area, at))
    }
}

fn words(data: &[u8]) -> impl Iterator<Item = [u32; 3]> + '_ {
    let entries = data.as_chunks::<12>().0.iter();
    entries.map(|entry| {
        let mut words = entry
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word));
        [(); 3].map(|()| words.next().unwrap_or(0))
    })
}

/// Whether a point is in a polygon: a line from it to one side crosses an odd number of edges.
fn inside(area: &[[f32; 2]], at: [f32; 2]) -> bool {
    let Some(mut before) = area.last().copied() else {
        return false;
    };
    let mut odd = false;
    for &corner in area {
        if (corner[1] > at[1]) != (before[1] > at[1]) {
            let along = (at[1] - corner[1]) / (before[1] - corner[1]);
            if at[0] < corner[0] + along * (before[0] - corner[0]) {
                odd = !odd;
            }
        }
        before = corner;
    }
    odd
}

/// The region whose weather a place has, as its number in the list.
pub fn region_at(regions: &[Region], world: u32, at: [f32; 2]) -> Option<usize> {
    let here = regions.iter().enumerate();
    let here = here.filter(|(_, region)| region.world == world && region.holds(at));
    // Of equal ones the first counts.
    let here = here.rev();
    here.max_by_key(|(_, region)| (region.overrides, region.priority))
        .map(|(number, _)| number)
}

impl Chance {
    /// How likely it is now. The value of a global comes before the record's own number.
    pub fn now(&self, global: impl Fn(u32) -> Option<f32>) -> f32 {
        #[allow(clippy::cast_precision_loss, reason = "a chance is a small number")]
        match self.global {
            Some(id) => global(id).unwrap_or(0.0).max(0.0),
            None => self.chance.max(0) as f32,
        }
    }
}

/// Draws a weather. `roll` is at least 0 and below 1.
pub fn pick(list: &[Chance], global: impl Fn(u32) -> Option<f32>, roll: f32) -> Option<u32> {
    let chance = |entry: &Chance| entry.now(&global);
    let sum: f32 = list.iter().map(chance).sum();
    let mut left = roll * sum;
    let mut likely = list.iter().filter(|entry| chance(entry) > 0.0).peekable();
    while let Some(entry) = likely.next() {
        left -= chance(entry);
        if left < 0.0 || likely.peek().is_none() {
            return Some(entry.weather);
        }
    }
    None
}

/// How long a weather lasts, in hours of the game (`CLMT` volatility).
pub fn lasts(volatility: u8) -> f64 {
    CALM_HOURS * f64::from(255 - volatility) / 255.0 + 1.0
}

/// The weather that is there, and what the climate makes of it.
#[derive(Clone, Copy)]
pub struct Here {
    pub weather: u32,
    /// How many hours ago it came.
    pub age: f64,
    pub volatility: u8,
}

/// The weather that follows, if another one comes now. A weather stays until its time is over, and
/// then any other of the list comes. Only for somebody who enters a region can it end before: it
/// stays the more likely the younger it is, and not at all if the region does not know it. The
/// rolls are at least 0 and below 1.
pub fn follows(
    list: &[Chance],
    here: Here,
    enters: bool,
    global: impl Fn(u32) -> Option<f32>,
    rolls: [f32; 2],
) -> Option<u32> {
    let left = 1.0 - here.age / lasts(here.volatility);
    let next = if enters {
        let known = |entry: &Chance| entry.weather == here.weather && entry.now(&global) > 0.0;
        if list.iter().any(known) && f64::from(rolls[0]) < left {
            return None;
        }
        pick(list, &global, rolls[1])
    } else if left > 0.0 {
        None
    } else {
        let mut others = list.to_vec();
        others.retain(|entry| entry.weather != here.weather);
        pick(&others, &global, rolls[1])
    };
    next.filter(|next| *next != here.weather)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(weather: u32, chance: i32, global: Option<u32>) -> Chance {
        Chance {
            weather,
            chance,
            global,
        }
    }

    fn square(world: u32, from: f32, to: f32, overrides: bool, priority: u8) -> Region {
        Region {
            world,
            overrides,
            priority,
            areas: vec![vec![[from, from], [to, from], [to, to], [from, to]]],
            weathers: vec![entry(1, 100, None)],
        }
    }

    #[test]
    fn the_region_with_the_mark_and_the_priority_counts() {
        let regions = [
            square(60, 0.0, 100.0, false, 50),
            square(60, 50.0, 100.0, false, 60),
            square(60, 90.0, 100.0, true, 1),
            square(61, 0.0, 100.0, true, 99),
        ];
        let at = |at| region_at(&regions, 60, [at, at]);
        assert_eq!(
            [at(10.0), at(60.0), at(95.0), at(200.0)],
            [Some(0), Some(1), Some(2), None]
        );
    }

    #[test]
    fn a_weather_is_as_likely_as_its_chance() {
        let list = [
            entry(1, 25, None),
            entry(2, 0, None),
            entry(3, 75, None),
            entry(4, 9, Some(7)),
        ];
        let pick = |roll| pick(&list, |_| Some(0.0), roll);
        assert_eq!(
            [pick(0.0), pick(0.24), pick(0.26), pick(0.999)],
            [1, 1, 3, 3].map(Some)
        );
        assert_eq!(super::pick(&list, |_| Some(100.0), 0.6), Some(4));
        assert_eq!(super::pick(&list[1..2], |_| None, 0.5), None);
    }

    #[test]
    fn a_weather_lasts_its_time_and_then_another_comes() {
        assert!((lasts(255) - 1.0).abs() < 1e-9 && (lasts(0) - 23.0).abs() < 1e-9);
        let list = [entry(1, 99, None), entry(2, 1, None)];
        let next = |list: &[Chance], weather, age, enters, rolls| {
            let here = Here {
                weather,
                age,
                volatility: 255,
            };
            follows(list, here, enters, |_| None, rolls)
        };
        assert_eq!(next(&list, 1, 0.9, false, [0.99, 0.99]), None);
        assert_eq!(next(&list, 1, 1.0, false, [0.0, 0.0]), Some(2));
        assert_eq!(next(&list[..1], 1, 5.0, false, [0.0, 0.0]), None);
        // At the border of a region it may end early, or has to.
        assert_eq!(next(&list, 2, 0.5, true, [0.4, 0.0]), None);
        assert_eq!(next(&list, 2, 0.5, true, [0.6, 0.0]), Some(1));
        assert_eq!(next(&list[..1], 2, 0.0, true, [0.0, 0.0]), Some(1));
    }
}
