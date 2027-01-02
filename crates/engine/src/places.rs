//! The places of the world map: reads their markers, and says when the player finds one.
//!
//! STAND-IN(#1321): the words come in the corner and not as the large title of the game, without a
//! sound and without experience. What else switches a marker on or off together with it is not asked.

mod journey;

use crate::{
    config::EngineConfig,
    console::{AppConsoleExt, ConsoleCommand},
    coordinates::skyrim_place,
    doors::DoorDestination,
    objectives::ObjectiveNotice,
    papyrus_plugin::switched,
    physics::PlayerBody,
    saving::AppSavingExt,
    startup_cover::startup_uncovered,
    streaming::{ActiveSpace, RenderOrigin},
    things::{Things, decode},
    world_map::land::Piece,
};
use bevy::{prelude::*, time::common_conditions::on_timer};
use color_eyre::Result;
use crossbeam_channel::{Receiver, TryRecvError, bounded};
pub use journey::{refused, travel};
use map_rules::{Atlas, Chart, Comes, Known, Marker, Place, uses_parents_map};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    time::Duration,
};
use world_data::tables::{Table, WorldTables};

/// How often the player is looked for among the places.
const LOOK: Duration = Duration::from_millis(250);
/// The flag of a reference that is switched off at the start of the game.
const STARTS_OFF: u32 = 0x800;

/// A place as the map shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Sight {
    pub place: Place,
    pub name: String,
    /// Which picture it has.
    pub kind: u8,
    /// Where somebody who travels here arrives.
    arrival: Option<DoorDestination>,
    starts_off: bool,
}

/// The flag of a world that nobody can travel away from.
const NO_TRAVEL: u32 = 0x2;
/// The flag of a house that the player can travel away from.
const LETS_TRAVEL: u32 = 0x4;
const INSIDE: u32 = 0x1;

/// A world that has a map of its own.
#[derive(Debug)]
pub struct Charted {
    pub chart: Chart,
    pub land: Vec<Piece>,
}

/// All places with a marker, by the worldspace that they are in. Cities with walls have their own.
#[derive(Resource, Default)]
pub struct Places {
    sights: HashMap<u32, Vec<Sight>>,
    charts: HashMap<u32, Charted>,
    /// The world whose map is shown in a world, where it is another one.
    shown_in: HashMap<u32, u32>,
    /// The worlds that nobody can travel away from, and the houses where it is possible.
    closed: HashSet<u32>,
    open_houses: HashSet<u32>,
}

impl Places {
    /// Only what has a marker is decoded, so this takes a moment and no more.
    fn read(database: &Path) -> Result<Self> {
        let tables = world_data::tables::open(database)?;
        let (details, references) = (
            tables.table("reference_details")?,
            tables.table("references")?,
        );
        let records = tables.table("records")?;
        let mut places = Self::default();
        for row in details.rows() {
            if row.get::<Option<i64>>("map_marker")? != Some(1) {
                continue;
            }
            let id = row.get::<u32>("reference_id")?;
            let Some(placed) = references.first("id", id)? else {
                continue;
            };
            // A marker in a house stands for nothing on the map.
            let Some(world) = placed.get::<Option<u32>>("worldspace_id")? else {
                continue;
            };
            let data = records.only("form_id", id)?.get::<&[u8]>("data")?;
            let data = decode(data)?;
            let fields = data.subrecords.iter();
            let marker = Marker::read(fields.map(|field| (field.tag, field.data.as_slice())));
            let Some(marker) = marker else { continue };
            let arrival = |id| match arrival(&references, id) {
                Ok(arrival) => arrival,
                Err(error) => {
                    warn!("nobody can arrive at {id:08X}: {error:#}");
                    None
                }
            };
            let name = String::from_utf8_lossy(&marker.name);
            let flags = placed.get::<Option<u32>>("header_flags")?;
            places.sights.entry(world).or_default().push(Sight {
                place: Place {
                    id,
                    at: [
                        placed.get("pos_x")?,
                        placed.get("pos_y")?,
                        placed.get("pos_z")?,
                    ],
                    radius: marker.radius,
                    known: Known {
                        is_visible: marker.is_visible,
                        can_travel: marker.can_travel,
                    },
                },
                name: name.trim_end_matches('\0').to_owned(),
                kind: marker.kind,
                arrival: marker.arrival.and_then(arrival),
                starts_off: flags.is_some_and(|flags| flags & STARTS_OFF != 0),
            });
        }
        places.read_worlds(&tables)?;
        Ok(places)
    }

    /// The places of a worldspace.
    pub fn of(&self, world: u32) -> &[Sight] {
        self.sights.get(&world).map_or(&[], Vec::as_slice)
    }

    fn sight(&self, place: u32) -> Option<&Sight> {
        let mut sights = self.sights.values().flatten();
        sights.find(|sight| sight.place.id == place)
    }

    fn read_worlds(&mut self, tables: &WorldTables) -> Result<()> {
        let records = tables.table("records")?;
        for row in tables.table("worldspaces")?.rows() {
            let id = row.get::<u32>("id")?;
            let Some(record) = records.first("form_id", id)? else {
                continue;
            };
            let record = decode(record.get::<&[u8]>("data")?)?;
            let field = |tag: &[u8; 4]| {
                let mut fields = record.subrecords.iter();
                let field = fields.find(|field| field.tag == *tag);
                field.map(|field| field.data.as_slice())
            };
            let parent = row.get::<Option<u32>>("parent_world")?;
            if let (Some(parent), true) = (parent, field(b"PNAM").is_some_and(uses_parents_map)) {
                self.shown_in.insert(id, parent);
            } else if let Some(chart) = field(b"MNAM").and_then(Chart::read) {
                let land = Piece::read(tables, id, &chart)?;
                self.charts.insert(id, Charted { chart, land });
            }
        }
        for row in tables.table("worldspace_environment")?.rows() {
            let flags = row.get::<Option<u32>>("data_flags")?;
            if flags.is_some_and(|flags| flags & NO_TRAVEL != 0) {
                self.closed.insert(row.get("worldspace_id")?);
            }
        }
        for row in tables.table("cell_environment")?.rows() {
            let flags = row.get::<Option<u32>>("data_flags")?;
            if flags.is_some_and(|flags| flags & (INSIDE | LETS_TRAVEL) == INSIDE | LETS_TRAVEL) {
                self.open_houses.insert(row.get("cell_id")?);
            }
        }
        Ok(())
    }

    /// The world whose map is shown in this one.
    pub fn root(&self, world: u32) -> u32 {
        let mut root = world;
        // A ring of worlds would never end.
        for _ in 0..8 {
            match self.shown_in.get(&root) {
                Some(parent) => root = *parent,
                None => break,
            }
        }
        root
    }

    pub fn charted(&self, root: u32) -> Option<&Charted> {
        self.charts.get(&root)
    }

    /// The worlds with places on the map of this one.
    fn worlds_on(&self, root: u32) -> Vec<u32> {
        let worlds = self.sights.keys().copied();
        worlds.filter(|world| self.root(*world) == root).collect()
    }

    /// `world` is the one that the game begins in.
    fn forbids_travel(&self, space: &ActiveSpace, world: u32) -> bool {
        match space.interior_cell() {
            Some(cell) => !self.open_houses.contains(&cell),
            None => self.closed.contains(&space.exterior_worldspace(world)),
        }
    }
}

/// The point of a reference that stands outside.
fn arrival(references: &Table, id: u32) -> Result<Option<DoorDestination>> {
    let Some(placed) = references.first("id", id)? else {
        return Ok(None);
    };
    let Some(world) = placed.get::<Option<u32>>("worldspace_id")? else {
        return Ok(None);
    };
    let three = |names: [&str; 3]| -> Result<[f32; 3]> {
        let [x, y, z] = names;
        Ok([placed.get(x)?, placed.get(y)?, placed.get(z)?])
    };
    let position = three(["pos_x", "pos_y", "pos_z"])?;
    let rotation = three(["rot_x", "rot_y", "rot_z"])?;
    Ok(Some(DoorDestination::outside(world, position, rotation)))
}

fn travel_command(world: &mut World, args: &[&str]) -> Result<String, String> {
    let [place] = args else {
        return Err("usage: Travel <map marker ID>".into());
    };
    let place = u32::from_str_radix(place, 16).map_err(|error| format!("{place}: {error}"))?;
    travel(world, place)
}

/// A place around the player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    pub at: [f32; 3],
    pub kind: u8,
    pub is_known: bool,
}

/// The places around the player, the nearest first. Inside a house there are none.
#[derive(Resource, Debug, Default, PartialEq)]
pub struct Near(pub Vec<Mark>);

/// What the player found.
#[derive(Resource, Default)]
pub struct Found(pub Atlas);

/// The world and the place where the player was outside for the last time.
#[derive(Resource, Debug, Clone, Copy, Default)]
pub struct Outside(pub Option<(u32, [f32; 3])>);

/// A place that the player sees on the map.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub id: u32,
    pub at: [f32; 3],
    pub name: String,
    pub kind: u8,
    pub can_travel: bool,
}

/// What the player sees on the map of a world.
pub fn shown(world: &World, root: u32) -> Vec<Shown> {
    let places = world.resource::<Places>();
    let found = &world.resource::<Found>().0;
    let mut shown = Vec::new();
    for worldspace in places.worlds_on(root) {
        let sights = places.of(worldspace).iter();
        let sights: HashMap<u32, &Sight> = sights.map(|it| (it.place.id, it)).collect();
        shown.extend(here(world, worldspace).iter().filter_map(|place| {
            let (known, sight) = (found.known(place), sights.get(&place.id)?);
            (known.is_visible || known.can_travel).then(|| Shown {
                id: place.id,
                at: place.at,
                name: sight.name.clone(),
                kind: sight.kind,
                can_travel: known.can_travel,
            })
        }));
    }
    // Each time in the same order, so that the same ones lie above others.
    shown.sort_by_key(|place| place.id);
    shown
}

/// Shows all places on the map, as `tmm` does in the game.
fn show_all(world: &mut World, args: &[&str]) -> Result<String, String> {
    let known = match args {
        ["0"] => Known::default(),
        ["1"] => Known {
            is_visible: true,
            can_travel: true,
        },
        _ => return Err("usage: tmm <0|1>".into()),
    };
    let places = world.get_resource::<Places>();
    let places = places.ok_or("the places are not read yet")?;
    let ids = places.sights.values().flatten().map(|sight| sight.place.id);
    let changed: BTreeMap<u32, Known> = ids.map(|id| (id, known)).collect();
    let count = changed.len();
    world.resource_mut::<Found>().0 = Atlas::with(changed);
    Ok(format!("{count} places changed"))
}

#[derive(Resource)]
struct Reading(Receiver<Result<Places>>);

pub struct PlacesPlugin;

impl Plugin for PlacesPlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>();
        if !config.loads_world() {
            return;
        }
        let database = config.assets_dir().join("skyrim_world.db");
        let (answer, reading) = bounded(1);
        let started = std::thread::Builder::new()
            .name("places".into())
            .spawn(move || answer.send(Places::read(&database)).is_ok());
        if let Err(error) = started {
            warn!("no place can be found: {error}");
            return;
        }
        app.insert_resource(Reading(reading))
            .init_resource::<Found>()
            .init_resource::<Near>()
            .init_resource::<Outside>()
            .add_message::<ObjectiveNotice>()
            .add_message::<crate::sun::HourPasses>()
            .add_saved("places", saved, put)
            .add_saved(
                "outside",
                |world| world.resource::<Outside>().0,
                |world, outside: Option<(u32, [f32; 3])>| {
                    world.insert_resource(Outside(outside));
                },
            )
            .add_console_command(ConsoleCommand::new(
                "tmm",
                "tmm <0|1>",
                "forget all places of the map, or know them all",
                show_all,
            ))
            .add_console_command(ConsoleCommand::new(
                "Travel",
                "Travel <map marker ID in hexadecimal>",
                "bring the player to a place of the map",
                travel_command,
            ))
            .add_systems(
                Update,
                (
                    receive.run_if(resource_exists::<Reading>),
                    // Before that it is not known in which space the player is.
                    look.run_if(
                        resource_exists::<Places>
                            .and_then(startup_uncovered)
                            .and_then(on_timer(LOOK)),
                    ),
                ),
            );
    }
}

/// Each place that differs from a new game: whether it is on the map, and can be travelled to.
type Saved = BTreeMap<u32, [bool; 2]>;

fn saved(world: &mut World) -> Saved {
    let found = world.resource::<Found>().0.changed.iter();
    found
        .map(|(id, known)| (*id, [known.is_visible, known.can_travel]))
        .collect()
}

fn put(world: &mut World, saved: Saved) {
    let changed = saved.into_iter().map(|(id, [is_visible, can_travel])| {
        let known = Known {
            is_visible,
            can_travel,
        };
        (id, known)
    });
    world.resource_mut::<Found>().0 = Atlas::with(changed.collect());
}

fn receive(mut commands: Commands, reading: Res<Reading>) {
    match reading.0.try_recv() {
        Ok(Ok(places)) => {
            let count: usize = places.sights.values().map(Vec::len).sum();
            info!("{count} places have a marker");
            commands.insert_resource(places);
        }
        Ok(Err(error)) => warn!("no place can be found: {error:#}"),
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => warn!("no place can be found: the reader is gone"),
    }
    commands.remove_resource::<Reading>();
}

/// The places here that are switched on.
fn here(world: &World, worldspace: u32) -> Vec<Place> {
    let scripts = switched(world);
    let is_on = |sight: &&Sight| {
        let id = sight.place.id;
        let changed = |on: bool| {
            let scripts = scripts.as_ref()?;
            let changed = if on {
                &scripts.enabled
            } else {
                &scripts.disabled
            };
            Some(changed.contains(&id))
        };
        changed(false) != Some(true) && (!sight.starts_off || changed(true) == Some(true))
    };
    let sights = world.resource::<Places>().of(worldspace).iter();
    sights.filter(is_on).map(|sight| sight.place).collect()
}

/// The places that the compass can show from here. It reaches less far than this.
const REACH: f32 = 15_000.0;

fn near(world: &World, worldspace: u32, player: [f32; 3], places: &[Place]) -> Near {
    let found = &world.resource::<Found>().0;
    let sights = world.resource::<Places>().of(worldspace).iter();
    let kinds: HashMap<u32, u8> = sights.map(|sight| (sight.place.id, sight.kind)).collect();
    let far = |place: &Place| (place.at[0] - player[0]).hypot(place.at[1] - player[1]);
    let mut near: Vec<_> = places.iter().map(|place| (far(place), place)).collect();
    near.retain(|(far, _)| *far < REACH);
    near.sort_by(|(one, _), (other, _)| one.total_cmp(other));
    let marks = near.into_iter().filter_map(|(_, place)| {
        Some(Mark {
            at: place.at,
            kind: *kinds.get(&place.id)?,
            is_known: found.known(place).can_travel,
        })
    });
    Near(marks.collect())
}

/// Says the name of the place that the player comes to.
fn look(world: &mut World) {
    let space = world.get_resource::<ActiveSpace>().copied();
    let space = space.unwrap_or_default(); // silent-ok: without doors the player is outside.
    if space.interior_cell().is_some() {
        world.resource_mut::<Near>().0.clear();
        return;
    }
    let mut players = world.query_filtered::<&Transform, With<PlayerBody>>();
    let Ok(player) = players.single(world) else {
        return;
    };
    // The place that follows from it is that of the last frame, maybe with another origin.
    let player = player.translation;
    let origin = world.get_resource::<RenderOrigin>();
    let origin = origin.map_or(IVec2::ZERO, |origin| origin.0);
    let player = skyrim_place(player, origin, None).map(|along| along as f32);
    let worldspace = space.exterior_worldspace(world.resource::<EngineConfig>().worldspace_id);
    world.resource_mut::<Outside>().0 = Some((worldspace, player));
    let places = here(world, worldspace);
    let comes = world.resource_mut::<Found>().0.look(player, &places);
    let near = near(world, worldspace, player, &places);
    world.resource_mut::<Near>().set_if_neq(near);
    for comes in comes {
        let (Comes::Discovers(id) | Comes::Returns(id)) = comes;
        let sights = world.resource::<Places>().of(worldspace);
        let Some(sight) = sights.iter().find(|sight| sight.place.id == id) else {
            continue;
        };
        let mut words = sight.name.clone();
        if words.is_empty() {
            continue;
        }
        if matches!(comes, Comes::Discovers(_)) {
            let things = world.get_resource::<Things>();
            let discovered = things.map_or("discovered", |things| things.word("sDiscoveredText"));
            words = format!("{words} {discovered}");
        }
        world.write_message(ObjectiveNotice::words(words));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "needs converted data: set MUDCRAB_TEST_PACK"]
    fn the_places_of_skyrim_are_read() {
        let pack = std::env::var("MUDCRAB_TEST_PACK").unwrap();
        let begin = std::time::Instant::now();
        let places = Places::read(&Path::new(&pack).join("skyrim_world.db")).unwrap();
        println!("read in {:?}", begin.elapsed());
        let named = |world: u32, name: &str| {
            let sights = places.of(world).iter();
            sights.filter(|sight| sight.name == name).count()
        };
        assert!(places.of(0x3C).len() > 300);
        assert_eq!(named(0x3C, "Riverwood"), 1);
        // A city with walls has its marker in its own world.
        assert_eq!(
            [named(0x3C, "Whiterun"), named(0x1_A26F, "Whiterun")],
            [0, 1]
        );
        // Who travels arrives beside the marker and not on it.
        let sights = places.sights.values().flatten();
        let arrivals = sights.filter(|sight| sight.arrival.is_some()).count();
        assert!(arrivals > 380, "{arrivals}");
        let mut sights = places.of(0x1_A26F).iter();
        let city = sights.find(|sight| sight.place.id == 0x1_62CE).unwrap();
        let arrival = city.arrival.as_ref().unwrap();
        assert_eq!(arrival.worldspace_id, Some(0x1_A26F));
        assert!((arrival.arrival_position[0] - 19_573.0).abs() < 1.0);
        // The cities are on the map of Skyrim, and Solstheim has its own.
        assert_eq!([places.root(0x1_A26F), places.root(0x3C)], [0x3C; 2]);
        let skyrim = places.charted(0x3C).unwrap();
        assert_eq!(skyrim.chart.heights, [50_000.0, 80_000.0]);
        assert!(places.charted(0x400_0800).is_some());
        for (root, charted) in &places.charts {
            println!(
                "map of {root:08X}: {:?}, {} pieces",
                charted.chart,
                charted.land.len()
            );
        }
        println!("on another map: {:X?}", places.shown_in);
        println!(
            "closed: {:X?}, open houses: {}",
            places.closed,
            places.open_houses.len()
        );
        assert!(!places.closed.is_empty() && !places.closed.contains(&0x3C));
        for sight in places.sights.values().flatten() {
            let picture = map_rules::picture(sight.kind);
            assert!(sight.kind == 0 || picture.is_some(), "{sight:?}");
        }
        assert_eq!(map_rules::picture(city.kind), Some("WhiterunCapitolMarker"));
    }
}
