//! The weather changes: which one it is follows from the region and the climate, and one turns
//! slowly into the next. Everything that shows weather reads the record of the moment from
//! [`EnvironmentCatalog::shown_weather`] and [`SceneGradeSource::weather`].
//!
//! Not done yet: weather that scripts ask for.

mod choice;

use crate::{
    color_pipeline::SceneGradeSource,
    config::EngineConfig,
    console::{AppConsoleExt, ConsoleCommand},
    precipitation::{Fall, Falling, Particles, coming, going},
    retail_image_space::RetailImageSpaceInputs,
    saving::AppSavingExt,
    streaming::{ActiveSpace, RenderOrigin},
    sun::{GameClock, is_frozen_run},
    weather_sky::WeatherSky,
    world::{
        components::{CELL_SIZE, StreamingCamera},
        environment::{EnvironmentCatalog, ShownWeather, Weather},
    },
};
use bevy::prelude::*;
use choice::{Chance, Here, Region, follows, pick, region_at};
use color_eyre::eyre::{Result, eyre};
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use game_files::{
    detection,
    plugin::{Plugins, fields},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    hash::{BuildHasher, Hasher, RandomState},
    mem,
    path::{Path, PathBuf},
};

/// The shortest and the longest change of weather, in hours of the game (`fWeatherTransMin`,
/// `fWeatherTransMax`).
const CHANGE: (f64, f64) = (0.01, 0.25);
/// Hours of the game between two looks whether the time of the weather is over.
const ASK: f64 = 0.25;
/// Seconds that lightning lights the sky (`fWeatherFlashDuration`).
const FLASH: f32 = 0.25;
/// Seconds between two questions whether it strikes.
const STRIKE: f32 = 0.03;
/// STAND-IN(#891): a thunder does not start while its sound still plays. This many seconds stand
/// for the sound.
const THUNDER: f32 = 6.0;

pub struct WeatherPlugin;

impl Plugin for WeatherPlugin {
    fn build(&self, app: &mut App) {
        app.add_console_command(command("ForceWeather", "fw", true))
            .add_console_command(command("SetWeather", "sw", false));
        let config = app.world().resource::<EngineConfig>();
        // Pictures and measurements keep one weather.
        if !config.loads_world() || is_frozen_run(config) {
            return;
        }
        let given = config.texture_folders().1.map(Path::to_owned);
        let pack = config.assets_dir().to_owned();
        let (answer, lists) = bounded(1);
        let started = std::thread::Builder::new()
            .name("weather".into())
            .spawn(move || answer.send(Lists::read(given, &pack)).is_ok());
        if let Err(error) = started {
            warn!("the weather stays as it is: {error}");
            return;
        }
        app.insert_resource(Sky::new(Some(lists)))
            .init_resource::<Airing>()
            .add_saved("weather", take, put)
            .add_systems(Update, (choose, strike, turn, fall).chain());
    }
}

/// What the game files say about the choice.
#[derive(Default)]
struct Lists {
    regions: Vec<Region>,
    volatility: HashMap<u32, u8>,
    globals: HashMap<u32, f32>,
    /// What can fall, by its record.
    particles: HashMap<u32, Particles>,
    /// How many sounds of thunder a weather has.
    thunders: HashMap<u32, u16>,
}

impl Lists {
    fn read(given: Option<PathBuf>, pack: &Path) -> Result<Self> {
        let data = given
            .or_else(detection::find_skyrim_data_dir)
            .ok_or_else(|| eyre!("the game is not found"))?;
        let names = crate::routines::load_order(&pack.join("skyrim_world.db"))?;
        let plugins = Plugins::open(&data, &names)?;
        let mut lists = Self::default();
        let mut records: Vec<_> = plugins
            .records(&[*b"REGN", *b"CLMT", *b"GLOB", *b"SPGD", *b"WTHR"])?
            .into_iter()
            .collect();
        records.sort_unstable_by_key(|(id, _)| *id);
        for (id, record) in records {
            if record.kind == *b"REGN" {
                lists.regions.extend(Region::read(&record)?);
                continue;
            }
            if record.kind == *b"SPGD" {
                let body = record.body()?;
                let (mut data, mut texture) = (&[][..], &[][..]);
                for field in fields(&body) {
                    match field? {
                        (kind, value) if kind == *b"DATA" => data = value,
                        (kind, value) if kind == *b"ICON" => texture = value,
                        _ => {}
                    }
                }
                // One bad record of a mod must not stop all weather.
                match Particles::read(data, texture) {
                    Ok(particles) => {
                        lists.particles.insert(id, particles);
                    }
                    Err(error) => warn!("nothing falls for {id:08X}: {error}"),
                }
                continue;
            }
            for field in fields(&record.body()?) {
                match field? {
                    (kind, data) if kind == *b"TNAM" && record.kind == *b"CLMT" => {
                        lists.volatility.extend(data.get(4).map(|byte| (id, *byte)));
                    }
                    (kind, data) if kind == *b"SNAM" && record.kind == *b"WTHR" => {
                        // A sound and its type.
                        if data.get(4) == Some(&3) {
                            *lists.thunders.entry(id).or_default() += 1;
                        }
                    }
                    (kind, data) if kind == *b"FLTV" && record.kind == *b"GLOB" => {
                        let value = data.first_chunk().map(|value| f32::from_le_bytes(*value));
                        lists.globals.extend(value.map(|value| (id, value)));
                    }
                    _ => {}
                }
            }
        }
        Ok(lists)
    }
}

/// Whose list counts: the worldspace, and the region in it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    world: u32,
    region: Option<usize>,
}

/// One weather turning into another.
struct Turn {
    from: (u32, Weather),
    /// Hours of the game since the start.
    began: f64,
    hours: f64,
}

impl Turn {
    /// How far it is, from 0 to 1.
    #[allow(clippy::cast_possible_truncation, reason = "a share is at most 1")]
    fn share(&self, now: f64) -> f32 {
        ((now - self.began) / self.hours).clamp(0.0, 1.0) as f32
    }
}

/// The weather and its changes.
#[derive(Resource)]
struct Sky {
    reading: Option<Receiver<Result<Lists>>>,
    lists: Lists,
    began: f64,
    next_look: f64,
    place: Option<Place>,
    turn: Option<Turn>,
    /// The next weather, and whether it comes at once.
    wish: Option<(u32, bool)>,
    /// Seconds since lightning struck last.
    struck: f32,
    /// The wind's turn away from the angle of its weather, in degrees, and of which weather.
    sway: (u32, f32),
    /// The weather comes from a saved game, and the first look at the place leaves it as it is.
    kept: bool,
}

impl Sky {
    fn new(reading: Option<Receiver<Result<Lists>>>) -> Self {
        Self {
            reading,
            lists: Lists::default(),
            began: 0.0,
            next_look: 0.0,
            place: None,
            turn: None,
            wish: None,
            struck: f32::MAX,
            sway: (0, 0.0),
            kept: false,
        }
    }

    /// The weather to turn to now. While the weather changes, another change waits for the end of
    /// the first one, and only the newest of them comes. One without a change does not wait.
    fn take_wish(&mut self, now: f64) -> Option<(u32, bool)> {
        let (_, at_once) = self.wish?;
        // The time can have jumped back, to that of a saved game.
        let is_turning =
            (self.turn.as_ref()).is_some_and(|turn| now >= turn.began && turn.share(now) < 1.0);
        if is_turning && !at_once {
            return None;
        }
        self.wish.take()
    }

    /// How strongly lightning lights the sky now.
    fn flash(&self) -> f32 {
        if self.turn.is_some() {
            return 0.0;
        }
        (1.0 - self.struck / FLASH).max(0.0)
    }
}

/// A weather that is in the air.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Air {
    pub id: u32,
    /// How much of it there is, and how densely its rain or snow falls, each from 0 to 1.
    pub share: f32,
    pub falling: f32,
}

/// What the weather lets be heard: the weather of now first, then the one that goes.
#[derive(Resource, Debug, Default, PartialEq)]
pub struct Airing {
    pub weathers: Vec<Air>,
    /// Lightning strikes in this frame.
    pub struck: bool,
}

impl Airing {
    /// Whether rain or snow falls.
    pub fn falls(&self) -> bool {
        self.weathers.iter().any(|air| air.falling > 0.0)
    }
}

/// Hours of the game since the start.
/// The weather in a saved game.
#[derive(Serialize, Deserialize)]
struct SavedWeather {
    weather: u32,
    /// The hour of the game when it came.
    began: f64,
}

fn take(world: &mut World) -> Option<SavedWeather> {
    let sky = world.get_resource::<Sky>()?;
    let catalog = world.get_resource::<EnvironmentCatalog>()?;
    // silent-ok: nothing is on its way, so the weather that is there counts.
    let wished = sky.wish.map(|(wished, _)| wished);
    Some(SavedWeather {
        weather: wished.unwrap_or_else(|| catalog.shown_weather_id()),
        began: sky.began,
    })
}

fn put(world: &mut World, saved: Option<SavedWeather>) {
    if let (Some(saved), Some(mut sky)) = (saved, world.get_resource_mut::<Sky>()) {
        (sky.wish, sky.turn) = (Some((saved.weather, true)), None);
        (sky.began, sky.next_look, sky.kept) = (saved.began, 0.0, true);
    }
}

fn hours(clock: &GameClock) -> f64 {
    clock.days() * 24.0 + clock.hour()
}

/// At least 0 and below 1.
fn roll() -> f32 {
    let bits = RandomState::new().build_hasher().finish();
    f32::from(u16::try_from(bits >> 48).unwrap_or(0)) / 65_536.0
}

/// Decides on the next weather.
fn choose(
    mut sky: ResMut<Sky>,
    clock: Option<Res<GameClock>>,
    space: Option<Res<ActiveSpace>>,
    config: Res<EngineConfig>,
    origin: Option<Res<RenderOrigin>>,
    catalog: Option<Res<EnvironmentCatalog>>,
    camera: Query<&GlobalTransform, With<StreamingCamera>>,
) {
    match sky.reading.as_ref().map(Receiver::try_recv) {
        None => {}
        Some(Err(TryRecvError::Empty)) => return,
        Some(Ok(Ok(lists))) => {
            debug!("{} regions have weather of their own", lists.regions.len());
            (sky.lists, sky.reading) = (lists, None);
        }
        Some(Ok(Err(error))) => {
            warn!("only the climate decides about the weather: {error:#}");
            sky.reading = None;
        }
        Some(Err(TryRecvError::Disconnected)) => sky.reading = None,
    }
    let (Some(clock), Some(space), Some(origin), Some(catalog)) = (clock, space, origin, catalog)
    else {
        return;
    };
    // In a building the weather outside goes on as it is.
    if space.interior_cell().is_some() {
        return;
    }
    let Ok(camera) = camera.single() else {
        return;
    };
    let world = space.exterior_worldspace(config.worldspace_id());
    let at = camera.translation();
    #[allow(clippy::cast_precision_loss, reason = "a grid number is small")]
    let at = [
        origin.0.x as f32 * CELL_SIZE + at.x,
        origin.0.y as f32 * CELL_SIZE - at.z,
    ];
    let place = Place {
        world,
        region: region_at(&sky.lists.regions, world, at),
    };
    let now = hours(&clock);
    let before = sky.place.replace(place);
    if before == Some(place) && now < sky.next_look {
        return;
    }
    // While one weather turns into another, no third one comes, and a border crossed then counts as
    // crossed.
    let same_world = before.is_some_and(|before| before.world == world);
    if same_world && sky.turn.is_some() {
        return;
    }
    sky.next_look = now + ASK;
    if mem::take(&mut sky.kept) {
        return;
    }
    let climate = catalog.worldspace_climate(world);
    let list: Vec<Chance> = match place.region {
        Some(region) => sky.lists.regions[region].weathers.clone(),
        None => climate
            .map_or(&[][..], |climate| catalog.climate_weathers(climate))
            .iter()
            .filter_map(|entry| {
                Some(Chance {
                    weather: entry.weather?,
                    chance: entry.chance,
                    global: entry.chance_global,
                })
            })
            .collect(),
    };
    let shown = catalog.shown_weather_id();
    // silent-ok: without the byte the climate is as calm as can be.
    let volatility = climate.and_then(|climate| sky.lists.volatility.get(&climate).copied());
    let global = |id: u32| sky.lists.globals.get(&id).copied();
    let next = match before {
        Some(before) => {
            let here = Here {
                weather: shown,
                age: now - sky.began,
                volatility: volatility.unwrap_or(0),
            };
            follows(&list, here, before != place, global, [roll(), roll()])
        }
        None => pick(&list, global, roll()),
    };
    // Whoever comes from another world finds the weather there as it is.
    let at_once = before.is_none_or(|before| before.world != world);
    if let Some(next) = next {
        sky.began = now;
        sky.wish = Some((next, at_once));
    } else if at_once {
        // The same weather has other times of sunrise and sunset there.
        sky.wish = Some((shown, true));
    }
}

/// Lets lightning strike in a storm (SPEC-4 section 8.9).
fn strike(
    mut sky: ResMut<Sky>,
    time: Res<Time>,
    clock: Option<Res<GameClock>>,
    catalog: Option<Res<EnvironmentCatalog>>,
) {
    let (Some(clock), Some(catalog)) = (clock, catalog) else {
        return;
    };
    let seconds = time.delta_secs();
    sky.struck = (sky.struck + seconds).min(f32::MAX);
    let id = catalog.shown_weather_id();
    let thunders = sky.lists.thunders.get(&id).copied().unwrap_or(0);
    let Some((begin, rarity)) = catalog.weather(id).and_then(Weather::thunder) else {
        return;
    };
    // While the weather changes, thunder is heard and no lightning is seen.
    let share = (sky.turn.as_ref()).map_or(1.0, |turn| turn.share(hours(&clock)));
    if thunders == 0 || coming(share, begin) <= 0.0 || sky.struck < THUNDER {
        return;
    }
    let chance = 1.0 / (f32::from(rarity) * f32::from(thunders));
    if roll() < 1.0 - (1.0 - chance).powf(seconds / STRIKE) {
        debug!("lightning strikes");
        sky.struck = 0.0;
    }
}

/// How far the wind turns from the angle of its weather: the smallest of four tries.
fn sway(range: f32) -> f32 {
    let tries = [(); 4].map(|()| (2.0 * roll() - 1.0) * range);
    tries
        .into_iter()
        .min_by(|a, b| a.abs().total_cmp(&b.abs()))
        .unwrap_or(0.0)
}

/// Shows the weather of the moment.
#[allow(clippy::too_many_arguments)]
fn turn(
    mut sky: ResMut<Sky>,
    clock: Option<Res<GameClock>>,
    mut shown: ShownWeather,
    source: Option<ResMut<SceneGradeSource>>,
    image_space: Option<ResMut<RetailImageSpaceInputs>>,
    space: Option<Res<ActiveSpace>>,
    config: Res<EngineConfig>,
    mut lit: Local<bool>,
) {
    let (Some(clock), Some(mut source), Some(space)) = (clock, source, space) else {
        return;
    };
    // One more look after a flash takes its light away.
    let flash = sky.flash();
    let was_lit = flash > 0.0 || mem::take(&mut *lit);
    *lit = flash > 0.0;
    if sky.wish.is_none() && sky.turn.is_none() && !was_lit {
        return;
    }
    let now = hours(&clock);
    let world = space.exterior_worldspace(config.worldspace_id());
    let timing_of = |catalog: &EnvironmentCatalog| {
        let climate = catalog.worldspace_climate(world)?;
        catalog.sun_timing(climate)
    };
    if let Some((id, at_once)) = sky.take_wish(now) {
        let Some(catalog) = shown.catalog() else {
            return;
        };
        let Some(next) = catalog.weather(id) else {
            warn!("there is no weather {id:08X}");
            return;
        };
        let before = catalog.shown_weather_id();
        // It is there, or on its way already.
        if id == before && !at_once {
            return;
        }
        // Before anything changes, so that the sky and its clouds stay of one weather.
        let Some(timing) = timing_of(catalog) else {
            warn!("the sky keeps its look, its climate has no times of the sun");
            return;
        };
        if let Err(error) = WeatherSky::from_weather(id, next, timing) {
            warn!("the sky keeps its look, {id:08X} cannot be shown: {error}");
            return;
        }
        // silent-ok: a weather without the byte changes as fast as can be.
        let pace = f64::from(next.data.transition_delta.unwrap_or(0)) / 255.0;
        info!(
            "the weather turns to {}",
            next.editor_id.as_deref().unwrap_or("one without a name")
        );
        // A change waits for the one before, so that one is over. What is shown can still be a mix
        // of it, or lit by a flash.
        sky.turn = catalog
            .weather(before)
            .filter(|_| !at_once)
            .map(|from| Turn {
                from: (before, from.clone()),
                began: now,
                hours: CHANGE.0 + (CHANGE.1 - CHANGE.0) * pace,
            });
        shown.show(id, None);
    }
    let Some(catalog) = shown.catalog() else {
        return;
    };
    let id = catalog.shown_weather_id();
    let Some(next) = catalog.weather(id).cloned() else {
        return;
    };
    let Some(timing) = timing_of(catalog) else {
        return;
    };
    let share = sky.turn.as_ref().map_or(1.0, |turn| turn.share(now));
    let from = sky.turn.as_ref().filter(|_| share < 1.0);
    let mixed = match from {
        Some(turn) => Some(turn.from.1.turning_to(&next, share)),
        None if flash > 0.0 => Some(next.lit_by_lightning(flash)),
        None => None,
    };
    match WeatherSky::from_weather(id, mixed.as_ref().unwrap_or(&next), timing) {
        Ok(look) => source.weather = Some(look),
        Err(error) => warn!("the sky keeps its look: {error}"),
    }
    let before =
        // silent-ok: a look that cannot be read was never shown, and nothing fades out.
        from.and_then(|turn| WeatherSky::from_weather(turn.from.0, &turn.from.1, timing).ok());
    let before = before.map(|before| (before, share));
    if let Some(mut image_space) = image_space {
        image_space.weather_transition = before.clone();
    }
    source.turning = before;
    shown.show(id, mixed);
    if share >= 1.0 {
        sky.turn = None;
    }
}

/// Lets rain and snow fall as the weather says (SPEC-4 section 8.7).
fn fall(
    mut sky: ResMut<Sky>,
    clock: Option<Res<GameClock>>,
    catalog: Option<Res<EnvironmentCatalog>>,
    mut falling: ResMut<Falling>,
    mut airing: ResMut<Airing>,
) {
    let (Some(clock), Some(catalog)) = (clock, catalog) else {
        return;
    };
    let shown = catalog.shown_weather_id();
    if sky.sway.0 != shown {
        let range = catalog.weather(shown).and_then(Weather::wind_range);
        sky.sway = (shown, sway(range.unwrap_or(0.0)));
    }
    let turn = sky.turn.as_ref();
    let share = turn.map_or(1.0, |turn| turn.share(hours(&clock)));
    let mut falls: Vec<Fall> = Vec::new();
    let mut add = |weather: Option<&Weather>, amount: fn(f32, [f32; 2]) -> f32| {
        let Some((weather, (id, shares))) =
            weather.and_then(|weather| Some((weather, weather.precipitation()?)))
        else {
            return;
        };
        let amount = amount(share, shares);
        if amount <= 0.0 {
            return;
        }
        let wind = (
            weather.wind_speed().unwrap_or(0.0),
            weather.wind_angle().unwrap_or(0.0) + sky.sway.1,
        );
        // The same rain before and after is drawn once, as densely as both together.
        if let Some(known) = falls.iter_mut().find(|fall| fall.id == id) {
            known.join(amount, wind);
        } else if let Some(particles) = sky.lists.particles.get(&id) {
            falls.push(Fall {
                id,
                particles: particles.clone(),
                amount,
                wind,
            });
        }
    };
    add(
        catalog.weather(catalog.shown_weather_id()),
        |share, [begin, _]| coming(share, begin),
    );
    add(turn.map(|turn| &turn.from.1), |share, [_, end]| {
        going(share, end)
    });
    falling.set_if_neq(Falling(falls));
    let dense = |weather: Option<&Weather>, amount: fn(f32, f32) -> f32, side: usize| {
        let falls = weather.and_then(Weather::precipitation);
        falls.map_or(0.0, |(_, shares)| amount(share, shares[side]))
    };
    let mut weathers = vec![Air {
        id: shown,
        share,
        falling: dense(catalog.weather(shown), coming, 0),
    }];
    weathers.extend(turn.map(|turn| Air {
        id: turn.from.0,
        share: 1.0 - share,
        falling: dense(Some(&turn.from.1), going, 1),
    }));
    let struck = sky.struck == 0.0;
    airing.set_if_neq(Airing { weathers, struck });
}

/// `fw` and `sw`: a weather by its number or its name.
fn command(name: &'static str, short: &'static str, at_once: bool) -> ConsoleCommand {
    let help = if at_once {
        "show a weather at once"
    } else {
        "turn slowly to a weather"
    };
    let run = move |world: &mut World, args: &[&str]| {
        let [wanted] = args else {
            return Err("name one weather by its form ID or editor ID".to_owned());
        };
        let catalog = world.get_resource::<EnvironmentCatalog>();
        let catalog = catalog.ok_or("there is no world with weather")?;
        let id = catalog
            .weather_named(wanted)
            .ok_or_else(|| format!("there is no weather {wanted}"))?;
        let now = world.get_resource::<GameClock>().map_or(0.0, hours);
        let sky = world.get_resource_mut::<Sky>();
        let mut sky = sky.ok_or("the weather does not change in this run")?;
        (sky.wish, sky.began) = (Some((id, at_once)), now);
        Ok(format!("the weather becomes {id:08X}"))
    };
    ConsoleCommand::new(name, "<weather: form ID or editor ID>", help, run).with_short(short)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::environment::{TimeOfDay, WeatherData};

    #[test]
    fn lightning_lights_the_sky_up_to_its_own_colour() {
        let key = |kind: &str| (kind.to_owned(), TimeOfDay::Night);
        let mut storm = Weather {
            data: WeatherData {
                lightning_color: Some([200, 255, 255]),
                ..WeatherData::default()
            },
            ..Weather::default()
        };
        storm.colors.insert(key("sky_upper"), [10, 20, 30]);
        storm.colors.insert(key("ambient"), [10, 20, 30]);
        assert_eq!(storm.lit_by_lightning(0.0), storm);
        let lit = storm.lit_by_lightning(0.5);
        assert_eq!(lit.colors[&key("sky_upper")], [138, 148, 158]);
        assert_eq!(lit.colors[&key("ambient")], [48, 58, 68]);
        let full = storm.lit_by_lightning(1.0);
        assert_eq!(full.colors[&key("sky_upper")], [200, 255, 255]);
    }

    #[test]
    fn a_change_waits_for_the_one_before() {
        let mut sky = Sky {
            turn: Some(Turn {
                from: (1, Weather::default()),
                began: 10.0,
                hours: 0.2,
            }),
            wish: Some((3, false)),
            ..Sky::new(None)
        };
        assert_eq!(sky.take_wish(10.1), None);
        assert_eq!(sky.take_wish(10.3), Some((3, false)));
        assert_eq!(sky.take_wish(10.3), None);
        // A weather that is there at once, and a time before the change.
        sky.wish = Some((4, true));
        assert_eq!(sky.take_wish(10.1), Some((4, true)));
        sky.wish = Some((5, false));
        assert_eq!(sky.take_wish(9.0), Some((5, false)));
    }

    #[test]
    fn the_wind_stays_in_its_range() {
        for _ in 0..100 {
            assert!(sway(30.0).abs() <= 30.0);
        }
        assert_eq!(sway(0.0).abs(), 0.0);
    }
}
