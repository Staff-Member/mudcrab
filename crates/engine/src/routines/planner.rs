//! Works out on a thread of its own where everybody should be, and the ways there.

use super::doors::{Door, Doors};
use super::orders::{Order, orders};
use super::seats::{Folk, Furniture, Reading, Taken, Use, folk};
use super::staged::Staged;
use crate::conditions::{ConditionList, FactSources, Moment, load_lists};
use crate::papyrus_host::PLAYER_REFERENCE;
use ai_rules::{
    choice::{Now, Person, choose, packages_of},
    package::{At, Input, Package, Procedure, What},
    walk_map::{Place as Ground, WalkMap},
    way::{Maps, SearchFailure, Spot, nearest, search},
};
use bevy::log::{debug, warn};
use color_eyre::eyre::{Result, WrapErr, eyre};
use condition_rules::{FormId, GameState as _, Scope, Verdict};
use game_files::plugin::{Plugins, Record, fields};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};
use world_data::{
    areas::{ACTOR_STARTS_DEAD, CellKey, ReferenceRow},
    packed::Areas,
};

const CELL: f32 = 4096.0;
/// Nobody looks further than this for a chair or a bed.
const LOOK_AROUND: f32 = 2_048.0;
/// Minutes of the game that somebody who passes the time stays at one place.
const STAY: u32 = 40;
/// Nobody is spread out further than this from the middle of a place.
const SPREAD: f32 = 700.0;
/// How far a patrol comes in a minute of the game, a little less than people walk.
const PATROL: f32 = 210.0;
/// The fewest minutes for one marker: nobody is told a new place more often.
const AT_MARKER: u32 = 4;
/// A chain of markers that has more than this is one that never comes back to its start.
const MOST_MARKERS: usize = 64;
/// The flag of a reference that is deleted.
const DELETED: u32 = 0x20;
/// How far a marker may be from the ground that people walk on.
const TO_GROUND: f32 = 300.0;
/// How far people keep from walls.
const BODY: f32 = 20.0;
/// Walk maps to keep unpacked. A town has about a hundred.
const KEPT_MAPS: usize = 1_500;
const DAYS_OF_MONTHS: [u32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
/// The game begins on Sundas, the 17th of Last Seed.
const FIRST_MONTH: usize = 7;
const FIRST_DATE: u32 = 17;
/// The flag of a package whose owner sells, trains or rents out rooms meanwhile.
const OFFERS_SERVICES: u32 = 1;

/// A point in an interior cell or a worldspace.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stand {
    pub space: Space,
    pub at: [f32; 3],
    /// The turn around the vertical axis. `None` leaves it to the actor.
    pub heading: Option<f32>,
    /// The marker or the furniture that the place belongs to, or 0.
    pub reference: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Space {
    Interior(u32),
    World(u32),
}

impl Stand {
    pub fn cell(&self) -> CellKey {
        match self.space {
            Space::Interior(cell) => CellKey::Interior(cell),
            Space::World(worldspace_id) => {
                let [x, y, _] = self.at.map(|along| (along / CELL).floor() as i32);
                CellKey::Exterior {
                    worldspace_id,
                    grid_x: x,
                    grid_y: y,
                }
            }
        }
    }
}

/// Where somebody should be now, and why.
#[derive(Debug, Clone, PartialEq)]
pub struct Errand {
    pub package: u32,
    pub stand: Stand,
    pub runs: bool,
    pub seat: Option<Use>,
}

/// Where everybody should be.
#[derive(Debug, Default)]
pub struct Table {
    pub people: HashMap<u32, Errand>,
    /// Who offers services meanwhile, such as the goods of a shop.
    pub serving: HashSet<u32>,
    /// Who is in a cell without having been placed there, or comes back to it.
    pub visitors: HashMap<CellKey, Vec<ReferenceRow>>,
    /// Who has gone to another place since the last list, and where they come out.
    pub arrivals: HashMap<u32, Option<Stand>>,
    /// Who goes somewhere for a scene.
    pub staged: Vec<Staged>,
}

struct Resident {
    id: u32,
    base: u32,
    home: Stand,
    folk: Folk,
}

/// Packages come from the immutable pack. Keep only their own condition list,
/// never an actor's verdict. A failed read can be retried on the next request.
#[derive(Default)]
struct PackageConditions(HashMap<u32, Option<ConditionList>>);

impl PackageConditions {
    fn get(
        &mut self,
        id: u32,
        read: impl FnOnce() -> Result<Vec<ConditionList>, String>,
    ) -> Result<Option<&ConditionList>, String> {
        use std::collections::hash_map::Entry;
        let selected = match self.0.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let own = read()?.into_iter().find(|list| {
                    list.after
                        .as_ref()
                        .is_some_and(|(tag, _)| matches!(tag.as_str(), "PSDT" | "PKDT"))
                });
                entry.insert(own)
            }
        };
        Ok(selected.as_ref())
    }
}

pub struct Planner {
    facts: FactSources,
    areas: Areas,
    packages: HashMap<u32, Package>,
    conditions: RefCell<PackageConditions>,
    /// What each kind of person may do, by the base record.
    choices: HashMap<u32, Vec<u32>>,
    /// What quests want, the most important first.
    orders: Vec<Order>,
    residents: Vec<Resident>,
    ground: WalkMaps,
    furniture: Furniture,
    doors: Doors,
    /// The markers of each patrol by the first one.
    patrols: RefCell<HashMap<u32, Arc<Patrol>>>,
    /// Where everybody was in the last list.
    before: HashMap<u32, Stand>,
    /// The placed data of those who were away from their cell before.
    rows: HashMap<u32, ReferenceRow>,
}

/// Markers that lead from one to the next, and the minute of the round at which somebody sets out
/// for the one after.
#[derive(Debug, Default)]
struct Patrol {
    markers: Vec<(Stand, u32)>,
}

impl Patrol {
    fn new(markers: &[Stand]) -> Self {
        let mut minute = 0;
        let before = markers.iter().cycle().skip(markers.len().saturating_sub(1));
        let markers = before.zip(markers).map(|(from, to)| {
            let way: f32 = (0..3)
                .map(|axis| (to.at[axis] - from.at[axis]).powi(2))
                .sum();
            minute += AT_MARKER.max((way.sqrt() / PATROL).ceil() as u32);
            (*to, minute)
        });
        Self {
            markers: markers.collect(),
        }
    }

    /// The marker that somebody is on the way to, or stands at.
    fn at(&self, minute: u32) -> Option<Stand> {
        let (_, round) = self.markers.last()?;
        let minute = minute % round;
        let at = self.markers.partition_point(|(_, until)| *until <= minute);
        self.markers.get(at).map(|(stand, _)| *stand)
    }
}

struct WalkMaps {
    records: HashMap<u32, Record<'static>>,
    places: HashMap<Ground, Vec<u32>>,
    unpacked: RefCell<HashMap<u32, Option<Arc<WalkMap>>>>,
}

impl Maps for WalkMaps {
    fn map(&self, id: u32) -> Option<Arc<WalkMap>> {
        if let Some(map) = self.unpacked.borrow().get(&id) {
            return map.clone();
        }
        let map = self.records.get(&id).and_then(|record| {
            read_map(record)
                .inspect_err(|error| warn!("nobody walks on the map {id:08X}: {error:#}"))
                // silent-ok: it is logged above.
                .ok()
        });
        let mut unpacked = self.unpacked.borrow_mut();
        if unpacked.len() >= KEPT_MAPS {
            unpacked.clear();
        }
        let map = map.map(Arc::new);
        unpacked.insert(id, map.clone());
        map
    }
}

fn read_map(record: &Record) -> Result<WalkMap> {
    let body = record.body()?;
    for field in fields(&body) {
        let (kind, value) = field?;
        if &kind == b"NVNM" {
            return WalkMap::read(value, &|id| record.form(id));
        }
    }
    Err(eyre!("it is empty"))
}

impl WalkMaps {
    fn open(records: HashMap<u32, Record<'static>>) -> Self {
        let mut places: HashMap<Ground, Vec<u32>> = HashMap::new();
        for (id, record) in &records {
            match ground_of(record) {
                Ok(ground) => places.entry(ground).or_default().push(*id),
                Err(error) => debug!("the map {id:08X} has no place: {error:#}"),
            }
        }
        places.values_mut().for_each(|maps| maps.sort_unstable());
        Self {
            records,
            places,
            unpacked: RefCell::default(),
        }
    }

    /// The maps around a point.
    fn near(&self, stand: &Stand) -> Vec<(u32, Arc<WalkMap>)> {
        let ids: Vec<u32> = match stand.space {
            Space::Interior(cell) => self.places.get(&Ground::Interior(cell)).cloned(),
            Space::World(world) => {
                let [x, y, _] = stand.at.map(|along| (along / CELL).floor() as i16);
                let beside = (-1..=1).flat_map(|east| (-1..=1).map(move |north| (east, north)));
                let places = beside.filter_map(|(east, north)| {
                    let (x, y) = (x.checked_add(east)?, y.checked_add(north)?);
                    self.places.get(&Ground::Exterior { world, x, y })
                });
                Some(places.flatten().copied().collect())
            }
        }
        // silent-ok: many small cells have no walk map, and nobody walks in them.
        .unwrap_or_default();
        ids.into_iter()
            .filter_map(|id| Some((id, self.map(id)?)))
            .collect()
    }

    fn spot(&self, stand: &Stand, reach: f32) -> Option<Spot> {
        let near = self.near(stand);
        nearest(near.iter().map(|(id, map)| (*id, &**map)), stand.at, reach)
    }

    /// A place near a point for one of many, always the same one for the same number.
    fn spread(&self, stand: &Stand, radius: f32, number: u32) -> Option<[f32; 3]> {
        let middle = self.spot(stand, TO_GROUND)?;
        let radius = radius.min(SPREAD);
        let mut free = Vec::new();
        for (_, map) in self.near(stand) {
            for triangle in &map.triangles {
                let corners = triangle.points.map(|point| map.points[usize::from(point)]);
                let at =
                    [0, 1, 2].map(|axis| corners.iter().map(|corner| corner[axis] / 3.0).sum());
                let at: [f32; 3] = at;
                let flat = (at[0] - middle.at[0]).hypot(at[1] - middle.at[1]);
                // The same floor.
                if flat <= radius && (at[2] - middle.at[2]).abs() < 100.0 && !triangle.water {
                    free.push(at);
                }
            }
        }
        if free.is_empty() {
            return Some(middle.at);
        }
        Some(free[mix(number) as usize % free.len()])
    }
}

/// The start of the record is enough, and saves unpacking all of them.
fn ground_of(record: &Record) -> Result<Ground> {
    let start = record.start(64)?;
    let field = match start.get(..4) {
        Some(b"NVNM") => start.get(6..),
        Some(b"XXXX") => start.get(16..),
        _ => None,
    };
    match field {
        Some(field) => WalkMap::place(field, &|id| record.form(id)),
        None => Ok(read_map(record)?.place),
    }
}

fn mix(number: u32) -> u32 {
    let mut number = number.wrapping_mul(0x9e37_79b1);
    number ^= number >> 15;
    number.wrapping_mul(0x85eb_ca77) >> 4
}

impl Planner {
    /// `names` is the load order of the converted data.
    pub fn open(data: &Path, pack: &Path, names: &[String]) -> Result<Self> {
        // The records of the game stay in use until it ends.
        let plugins: &'static Plugins = Box::leak(Box::new(Plugins::open(data, names)?));
        let facts = FactSources::open(pack).map_err(|error| eyre!(error))?;
        let (mut packages, mut people) = (HashMap::new(), HashMap::new());
        let (mut lists, mut maps) = (HashMap::new(), HashMap::new());
        let (mut races, mut race_of) = (HashMap::new(), HashMap::new());
        let mut reading = Reading::default();
        let mut wanted = Vec::new();
        let mut kinds = vec![*b"PACK", *b"NPC_", *b"FLST", *b"NAVM", *b"RACE", *b"QUST"];
        kinds.extend(Reading::KINDS);
        for (id, record) in plugins.records(&kinds)? {
            if record.kind == *b"NAVM" {
                maps.insert(id, record);
                continue;
            }
            if Reading::KINDS.contains(&record.kind) {
                if let Err(error) = reading.read(id, &record) {
                    warn!("furniture or its use is not read: {id:08X}: {error:#}");
                }
                continue;
            }
            let body = record.body()?;
            let form = |id| record.form(id);
            let read = match &record.kind {
                b"PACK" => Package::read(fields(&body), &form).map(|package| {
                    packages.insert(id, package);
                }),
                b"NPC_" => Person::read(fields(&body), &form).map(|person| {
                    people.insert(id, person);
                    race_of.insert(id, race(&body, &form));
                }),
                b"QUST" => orders(id, fields(&body), &form).map(|orders| wanted.extend(orders)),
                b"RACE" => folk(&record).map(|folk| {
                    races.insert(id, folk);
                }),
                _ => members(&body, &form).map(|members| {
                    lists.insert(id, members);
                }),
            };
            if let Err(error) = read {
                warn!("a record about daily routines is not used: {id:08X}: {error:#}");
            }
        }
        wanted.sort_by_key(|order: &Order| (std::cmp::Reverse(order.priority), order.quest));
        // silent-ok: most lists of other things and no list at all are both empty here.
        let list = |id| lists.get(&id).cloned().unwrap_or_default();
        let choices = people
            .keys()
            .map(|npc| (*npc, packages_of(*npc, &people, list, |_| None)))
            .filter(|(_, packages)| !packages.is_empty())
            .collect();
        let areas = Areas::open(&pack.join("skyrim_world.db"))?;
        let records = facts.records();
        let start = Moment::default();
        let at_start = facts.facts(&start);
        // Nobody uses what is not drawn, and who is not there takes no seat from others.
        let is_there = |id: u32, flags: Option<u32>, gone: u32| {
            flags.is_some_and(|flags| flags & gone == 0) && at_start.starts_enabled(id)
        };
        let mut furniture = reading.finish(data);
        let mut doors = Doors::default();
        let of_door = records.of_type(*b"DOOR").map_err(|error| eyre!(error))?;
        let of_door: HashSet<u32> = of_door.into_iter().collect();
        for id in records.of_type(*b"REFR").map_err(|error| eyre!(error))? {
            let placed = records.placed(id).map_err(|error| eyre!(error))?;
            let Some(placed) = placed else { continue };
            if placed.base.is_some_and(|base| of_door.contains(&base))
                && is_there(id, placed.header_flags, DELETED)
                && let Some(at) = stand(&placed)
                && let Some(row) = areas.reference(id)?
                && let Some(link) = row.door
                && let Some(leads_to) = comes_out(&link)
            {
                doors.add(Door { at, leads_to });
                continue;
            }
            if let Some(base) = placed.base.filter(|base| furniture.is_base(*base))
                && is_there(id, placed.header_flags, DELETED)
                && let Some(stand) = stand(&placed)
            {
                furniture.place(id, base, stand);
            }
        }
        let mut residents = Vec::new();
        for id in records.of_type(*b"ACHR").map_err(|error| eyre!(error))? {
            let placed = records.placed(id).map_err(|error| eyre!(error))?;
            let Some((base, home, flags)) = placed
                .and_then(|placed| Some((placed.base?, stand(&placed)?, placed.header_flags)))
            else {
                continue;
            };
            if !is_there(id, flags, DELETED | ACTOR_STARTS_DEAD) {
                continue;
            }
            // silent-ok: an actor of a race that was not read uses no furniture.
            let folk = race_of.get(&base).and_then(|race| races.get(race)).copied();
            let folk = folk.unwrap_or_default();
            residents.push(Resident {
                id,
                base,
                home,
                folk,
            });
        }
        drop(at_start);
        Ok(Self {
            facts,
            areas,
            packages,
            conditions: RefCell::default(),
            choices,
            orders: wanted,
            residents,
            ground: WalkMaps::open(maps),
            furniture,
            doors,
            patrols: RefCell::default(),
            before: HashMap::new(),
            rows: HashMap::new(),
        })
    }

    /// Where everybody should be at this moment.
    pub fn table(&mut self, moment: &Moment, hour: f64, days: f64) -> Table {
        let now = calendar(hour, days);
        let facts = self.facts.facts(moment);
        let mut table = Table::default();
        let mut away = Vec::new();
        let mut taken = HashSet::new();
        // The list before counts for everybody until this one is done.
        let mut stands = Vec::new();
        let minutes = days.max(0.0) as u32 * 1_440 + now.minute;
        let mut ordered: HashMap<u32, Vec<&Order>> = HashMap::new();
        for order in &self.orders {
            let quest = FormId(order.quest);
            if facts.is_quest_running(quest) == Some(true)
                && let Some(Some(person)) = facts.alias_reference(quest, order.alias.into())
            {
                ordered.entry(person.0).or_default().push(order);
            }
        }
        // A scene comes before all other orders.
        let mut staged: HashMap<u32, Vec<_>> = HashMap::new();
        for (over, quest, alias, packages) in moment.scene_orders() {
            match facts.alias_reference(FormId(quest), alias.into()) {
                Some(Some(person)) => {
                    let orders = staged.entry(person.0).or_default();
                    orders.push((over, quest, packages));
                }
                _ => table.staged.push(Staged { over, goes: None }),
            }
        }
        for resident in &self.residents {
            let holds = |id: u32, of: Option<u32>| {
                let mut conditions = self.conditions.borrow_mut();
                let own = match conditions.get(id, || load_lists(self.facts.records(), id)) {
                    Ok(own) => own,
                    Err(error) => {
                        debug!("{error}");
                        return false;
                    }
                };
                let quest = Some(self.packages[&id].owner_quest).filter(|quest| *quest != 0);
                let scope = Scope {
                    quest: of.or(quest).map(FormId),
                    subject: Some(FormId(resident.id)),
                    target: None,
                    package: Some(FormId(id)),
                };
                // A question without an answer does not send anybody away.
                own.is_some_and(|list| list.verdict(scope, &facts) == Verdict::True)
            };
            let in_alias = |quest: u32, alias: u32| {
                let alias = i32::try_from(alias).ok()?; // silent-ok: no alias has such a number.
                facts.alias_reference(FormId(quest), alias)?
            };
            let mut of_scene = None;
            for (over, quest, packages) in staged.remove(&resident.id).into_iter().flatten() {
                if of_scene.is_none() {
                    let holds = |id| holds(id, Some(quest));
                    let package = choose(packages, &self.packages, now, holds);
                    let alias = |alias| in_alias(quest, alias).map(|it| it.0);
                    of_scene = package.and_then(|package| {
                        self.errand(resident, package, minutes, &mut taken, Some(&alias))
                    });
                }
                let goes = of_scene.as_ref().map(|errand| (resident.id, errand.stand));
                table.staged.push(Staged { over, goes });
            }
            let orders = ordered.get(&resident.id).into_iter().flatten();
            let mut orders = orders.filter_map(|order| {
                let quest = order.quest;
                let holds = |id| holds(id, Some(quest));
                let package = choose(&order.packages, &self.packages, now, holds)?;
                let alias = |alias| in_alias(quest, alias).map(|it| it.0);
                self.errand(resident, package, minutes, &mut taken, Some(&alias))
            });
            let errand = of_scene.or_else(|| orders.next()).or_else(|| {
                let choices = self.choices.get(&resident.base)?;
                let package = choose(choices, &self.packages, now, |id| holds(id, None))?;
                self.errand(resident, package, minutes, &mut taken, None)
            });
            let Some(errand) = errand else {
                continue;
            };
            let package = errand.package;
            stands.push((resident.id, errand.stand));
            if let Some(before) = self.before.get(&resident.id).copied()
                && before.cell() != errand.stand.cell()
            {
                let door = (before.space != errand.stand.space)
                    .then(|| self.doors.last(&before, errand.stand.space))
                    .flatten();
                table
                    .arrivals
                    .insert(resident.id, door.map(|door| door.leads_to));
            }
            // Who was away once has a row, and may come back while the cell is loaded.
            if errand.stand.cell() != resident.home.cell() || self.rows.contains_key(&resident.id) {
                away.push((resident.id, errand.stand));
            }
            if self.packages[&package].flags & OFFERS_SERVICES != 0 {
                table.serving.insert(resident.id);
            }
            table.people.insert(resident.id, errand);
        }
        self.before.extend(stands);
        for (over, ..) in staged.into_values().flatten() {
            table.staged.push(Staged { over, goes: None });
        }
        for fault in facts.take_faults() {
            debug!("daily routines: {fault}");
        }
        for (id, stand) in away {
            let row = match self.rows.get(&id) {
                Some(row) => Some(row.clone()),
                None => match self.areas.reference(id) {
                    Ok(row) => row.inspect(|row| {
                        self.rows.insert(id, row.clone());
                    }),
                    Err(error) => {
                        warn!("{id:08X} cannot leave home: {error:#}");
                        None
                    }
                },
            };
            if let Some(mut row) = row {
                put(&mut row, &stand);
                table.visitors.entry(stand.cell()).or_default().push(row);
            }
        }
        table
    }

    fn errand(
        &self,
        resident: &Resident,
        id: u32,
        minutes: u32,
        taken: &mut HashSet<(u32, u8)>,
        of_quest: Option<&dyn Fn(u32) -> Option<u32>>,
    ) -> Option<Errand> {
        let package = self.packages.get(&id)?;
        let template = self.packages.get(&package.template);
        let steps = package.steps.as_ref();
        let steps = steps.or_else(|| template?.steps.as_ref())?;
        let input = |number: &u8| {
            let given = package.inputs.get(number);
            given.or_else(|| template.and_then(|template| template.inputs.get(number)))
        };
        let procedures = steps.procedures();
        let goal = procedures
            .iter()
            .find_map(|procedure| self.goal(resident, procedure, input, of_quest));
        // STAND-IN(#1321): an order without a place that is known, like following somebody, is left
        // out, and the next one counts.
        if of_quest.is_some() && goal.is_none() {
            return None;
        }
        // silent-ok: a package without a place of its own keeps people where they were placed.
        let (mut stand, radius) = goal.unwrap_or((resident.home, 0.0));
        let runs = package.speed == Some(ai_rules::package::Speed::Run);
        let named = |name: &str| procedures.iter().find(|procedure| procedure.name == name);
        if let Some(patrol) = named("Patrol")
            && let Some((first, _)) = self.goal(resident, patrol, input, of_quest)
            && let Some(marker) = self
                .patrol(first)
                // Two people on one round do not walk in step.
                .at(minutes.wrapping_add(mix(resident.id) % 1_440))
        {
            return Some(self.at_marker(resident, id, marker, runs, taken));
        }
        // The switches of somebody who passes the time come in the same order everywhere.
        let allows = |number: usize| {
            let sandbox = named("Sandbox");
            let given = sandbox.and_then(|sandbox| input(sandbox.inputs.get(number)?));
            matches!(given, Some(Input::Bool(true)))
        };
        let (sits, wanders) = (allows(5), allows(6));
        // Each one changes places at another minute.
        let since = (minutes + mix(resident.id) % STAY) / STAY;
        let chance = mix(resident.id ^ since.wrapping_mul(0x01f1_23bb)) % 100;
        let seat = if let Some(furniture) = self.furniture.find(stand.reference, stand.cell()) {
            self.sit(&[furniture], 0, resident.folk, taken)
        } else {
            let sleeps = named("Sleep").is_some();
            let seeks = sleeps || named("Find").is_some() || (sits && chance < 50);
            let reach = radius.clamp(if seeks && !sits { TO_GROUND } else { 0.0 }, LOOK_AROUND);
            let near = match seeks && reach > 0.0 {
                true => self.furniture.near(&stand, reach, sleeps),
                false => Vec::new(),
            };
            // Who sleeps or eats has the same place every day.
            let first = if sleeps {
                mix(resident.id)
            } else {
                mix(resident.id ^ since)
            };
            self.sit(&near, first, resident.folk, taken)
        };
        if let Some(seat) = seat {
            return Some(Errand {
                package: id,
                stand: seat.stand,
                runs,
                seat: Some(seat.how),
            });
        }
        let to_home = (stand.at[0] - resident.home.at[0]).hypot(stand.at[1] - resident.home.at[1]);
        let at_home = stand.space == resident.home.space && to_home <= radius.max(1.0);
        if at_home && !(wanders && chance >= 75) {
            // The people who made the game placed them where they look right.
            stand = resident.home;
        } else if radius > 0.0 {
            let number = if wanders { since } else { 0 };
            stand.at = self
                .ground
                .spread(&stand, radius, resident.id ^ id ^ mix(number))?;
            stand.heading = None;
        }
        Some(Errand {
            package: id,
            stand,
            runs,
            seat: None,
        })
    }

    /// Whoever comes to furniture on a patrol uses it.
    fn at_marker(
        &self,
        resident: &Resident,
        package: u32,
        marker: Stand,
        runs: bool,
        taken: &mut HashSet<(u32, u8)>,
    ) -> Errand {
        let furniture = self.furniture.find(marker.reference, marker.cell());
        let seat = furniture.and_then(|it| self.sit(&[it], 0, resident.folk, taken));
        let (stand, seat) = match seat {
            Some(seat) => (seat.stand, Some(seat.how)),
            None => (marker, None),
        };
        Errand {
            package,
            stand,
            runs,
            seat,
        }
    }

    /// The round that begins at a marker.
    ///
    /// STAND-IN(#1321): who comes to the end of a chain begins again at its start, also where the
    /// game ends the patrol there. Waiting times of markers and their gestures are left out.
    fn patrol(&self, first: Stand) -> Arc<Patrol> {
        // A place without a marker is that of one person only, and there is no chain.
        if first.reference == 0 {
            return Arc::new(Patrol::new(&[first]));
        }
        if let Some(patrol) = self.patrols.borrow().get(&first.reference) {
            return patrol.clone();
        }
        let mut markers = vec![first];
        let mut last = first.reference;
        while markers.len() < MOST_MARKERS {
            let records = self.facts.records();
            let next = known(records.link(last, None)).and_then(|link| link.linked);
            let Some(next) = next.filter(|next| markers.iter().all(|it| it.reference != *next))
            else {
                break;
            };
            let placed = known(records.placed(next));
            let Some(stand) = placed.and_then(|placed| stand(&placed)) else {
                break;
            };
            // Nobody patrols through doors.
            if stand.space != first.space {
                break;
            }
            last = next;
            markers.push(Stand {
                reference: next,
                ..stand
            });
        }
        let patrol = Arc::new(Patrol::new(&markers));
        let mut patrols = self.patrols.borrow_mut();
        patrols.insert(first.reference, patrol.clone());
        patrol
    }

    /// Takes the first free seat, beginning at the one with this number.
    fn sit(
        &self,
        near: &[(u32, u32, Stand)],
        first: u32,
        folk: Folk,
        taken: &mut HashSet<(u32, u8)>,
    ) -> Option<Taken> {
        let first = first as usize % near.len().max(1);
        let (before, after) = near.split_at(first.min(near.len()));
        let free = |furniture, seat| !taken.contains(&(furniture, seat));
        let mut seats = after.iter().chain(before);
        let found = seats.find_map(|furniture| self.furniture.seat(*furniture, folk, free))?;
        taken.insert(found.how.place);
        Some(found)
    }

    /// The place of a step and how far around it somebody may be.
    fn goal<'a>(
        &self,
        resident: &Resident,
        procedure: &Procedure,
        input: impl Fn(&u8) -> Option<&'a Input>,
        of_quest: Option<&dyn Fn(u32) -> Option<u32>>,
    ) -> Option<(Stand, f32)> {
        let records = self.facts.records();
        let reference = |id: u32| {
            let placed = known(records.placed(id))?;
            Some(Stand {
                reference: id,
                ..stand(&placed)?
            })
        };
        let linked = |keyword: u32| {
            let keyword = (keyword != 0).then_some(keyword);
            let link = known(records.link(resident.id, keyword))?;
            reference(link.linked?)
        };
        // Somebody is where the last list sent them. Nobody knows yet where the player is.
        let in_alias = |alias: u32| {
            let id = of_quest?(alias).filter(|id| *id != PLAYER_REFERENCE)?;
            self.before.get(&id).copied().or_else(|| reference(id))
        };
        procedure
            .inputs
            .iter()
            .filter_map(input)
            .find_map(|input| match input {
                Input::Place(place) => {
                    let at = match place.at {
                        At::Reference(id) => reference(id)?,
                        At::Linked(keyword) => linked(keyword)?,
                        At::Cell(cell) => self.middle_of(resident, cell)?,
                        At::Alias(alias) if of_quest.is_some() => in_alias(alias)?,
                        At::AliasPlace(_) | At::Other(..) if of_quest.is_some() => return None,
                        _ => resident.home,
                    };
                    Some((at, place.radius as f32))
                }
                Input::Target(target) => match target.what {
                    What::Reference(id) => Some((reference(id)?, 0.0)),
                    What::Linked(keyword) => Some((linked(keyword)?, 0.0)),
                    What::Alias(alias) => Some((in_alias(alias)?, 0.0)),
                    _ => None,
                },
                _ => None,
            })
    }

    /// Anywhere in an interior will do; whoever lives there stays where they were placed.
    fn middle_of(&self, resident: &Resident, cell: u32) -> Option<Stand> {
        let space = Space::Interior(cell);
        if resident.home.space == space {
            return Some(resident.home);
        }
        let maps = self.ground.places.get(&Ground::Interior(cell))?;
        let maps = maps.iter().filter_map(|id| self.ground.map(*id));
        let map = maps.max_by_key(|map| map.triangles.len())?;
        let triangle = map
            .triangles
            .get(mix(resident.id) as usize % map.triangles.len().max(1))?;
        let corners = triangle.points.map(|point| map.points[usize::from(point)]);
        let at = [0, 1, 2].map(|axis| corners.iter().map(|corner| corner[axis] / 3.0).sum());
        Some(Stand {
            space,
            at,
            heading: None,
            reference: 0,
        })
    }

    /// The way along the ground, and whether it ends at a door that leads on to another place.
    pub fn way(&self, from: &Stand, to: &Stand) -> Result<(Vec<[f32; 3]>, bool), SearchFailure> {
        if from.space != to.space {
            let door = self
                .doors
                .first(from, to.space)
                .ok_or(SearchFailure::Missing)?;
            return Ok((self.way(from, &door.at)?.0, true));
        }
        let start = self
            .ground
            .spot(from, TO_GROUND)
            .ok_or(SearchFailure::Missing)?;
        let goal = self
            .ground
            .spot(to, TO_GROUND)
            .ok_or(SearchFailure::Missing)?;
        Ok((search(&self.ground, start, goal, BODY)?, false))
    }
}

/// What a record says. One that cannot be read says nothing, and the log tells of it.
fn known<T>(answer: Result<Option<T>, String>) -> Option<T> {
    answer.unwrap_or_else(|error| {
        warn!("a place of the daily routines is not known: {error}");
        None
    })
}

/// The race of a person, or 0.
fn race(body: &[u8], form: &dyn Fn(u32) -> u32) -> u32 {
    // silent-ok: `Person::read` has gone through the same fields and reports a bad one.
    let mut fields = fields(body).filter_map(Result::ok);
    let race = fields.find(|(kind, _)| kind == b"RNAM");
    race.and_then(|(_, value)| value.first_chunk().copied())
        .map_or(0, |id| form(u32::from_le_bytes(id)))
}

fn members(body: &[u8], form: &dyn Fn(u32) -> u32) -> Result<Vec<u32>> {
    let mut members = Vec::new();
    for field in fields(body) {
        let (kind, value) = field?;
        if &kind == b"LNAM" {
            let id = value.try_into().wrap_err("a member of a list is cut")?;
            members.push(form(u32::from_le_bytes(id)));
        }
    }
    Ok(members)
}

fn stand(placed: &world_data::records::Placed) -> Option<Stand> {
    let space = match placed.is_exterior? {
        true => Space::World(placed.worldspace?),
        false => Space::Interior(placed.cell?),
    };
    let [x, y, z] = placed.position;
    Some(Stand {
        space,
        at: [x?, y?, z?],
        heading: placed.rotation[2],
        reference: 0,
    })
}

/// Where somebody stands who has come through a door.
fn comes_out(link: &world_data::areas::DoorLinkRow) -> Option<Stand> {
    // The data has a zero for what a door does not lead to.
    let is_set = |id: &u32| *id != 0;
    let space = match link.destination_worldspace_id.filter(is_set) {
        Some(world) => Space::World(world),
        None => Space::Interior(link.destination_cell_id.filter(is_set)?),
    };
    Some(Stand {
        space,
        at: link.arrival_position,
        heading: Some(link.arrival_rotation[2]),
        reference: link.destination_ref_id,
    })
}

/// Puts a person somewhere else than where they were placed.
pub fn put(row: &mut ReferenceRow, stand: &Stand) {
    row.position = stand.at;
    if let Some(heading) = stand.heading {
        row.rotation = [0.0, 0.0, heading];
    }
}

fn calendar(hour: f64, days: f64) -> Now {
    let whole = days.max(0.0) as u32;
    let (mut month, mut date) = (FIRST_MONTH, FIRST_DATE + whole % 365);
    while date > DAYS_OF_MONTHS[month] {
        date -= DAYS_OF_MONTHS[month];
        month = (month + 1) % 12;
    }
    Now {
        month: month as u8,
        date: date as u8,
        weekday: (whole % 7) as u8,
        minute: (hour.clamp(0.0, 23.999) * 60.0) as u32,
        last_month: DAYS_OF_MONTHS[(month + 11) % 12] as u8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_door_leads_where_its_data_has_no_zero() {
        let leads = |cell, world| {
            let link = world_data::areas::DoorLinkRow {
                destination_ref_id: 7,
                destination_cell_id: cell,
                destination_worldspace_id: world,
                arrival_position: [1.0, 2.0, 3.0],
                arrival_rotation: [0.0; 3],
                reference_flags: None,
                base_flags: None,
                destination_name: None,
            };
            comes_out(&link).map(|stand| stand.space)
        };
        assert_eq!(leads(Some(99), Some(0)), Some(Space::Interior(99)));
        assert_eq!(leads(Some(99), Some(60)), Some(Space::World(60)));
        assert_eq!(leads(Some(0), None), None);
    }

    #[test]
    fn package_lists_are_decoded_once_but_read_errors_can_recover() {
        let mut cache = PackageConditions::default();
        let list = |tag: &str, index| ConditionList {
            owner_kind: "PACK".into(),
            index,
            after: Some((tag.into(), 0)),
            items: Some(Vec::new()),
        };
        assert!(cache.get(1, || Err("read failed".into())).is_err());
        let own = cache
            .get(1, || {
                Ok(vec![list("POBA", 0), list("PSDT", 1), list("PKDT", 2)])
            })
            .unwrap();
        assert_eq!(own.unwrap().index, 1);
        let cached = cache.get(1, || panic!("already decoded")).unwrap();
        assert_eq!(cached.unwrap().index, 1);
        assert!(
            cache
                .get(2, || Ok(vec![list("POBA", 0)]))
                .unwrap()
                .is_none()
        );
        assert!(cache.get(2, || panic!("known absent")).unwrap().is_none());
        let other = cache.get(3, || Ok(vec![list("PKDT", 3)])).unwrap();
        assert_eq!(other.unwrap().index, 3);
    }

    #[test]
    fn a_patrol_goes_around() {
        let marker = |reference, x| Stand {
            space: Space::World(60),
            at: [x, 0.0, 0.0],
            heading: None,
            reference,
        };
        // Ten minutes from the first to the second, and as many back.
        let patrol = Patrol::new(&[marker(1, 0.0), marker(2, 2_100.0)]);
        let at = |minute| patrol.at(minute).map(|stand| stand.reference);
        assert_eq!(
            [at(0), at(9), at(10), at(19), at(20)],
            [1, 1, 2, 2, 1].map(Some)
        );
        assert_eq!(Patrol::new(&[]).at(5), None);
        // Who has one marker stays there.
        let post = Patrol::new(&[marker(3, 50.0)]);
        assert_eq!(post.at(1_000).map(|stand| stand.reference), Some(3));
    }

    #[test]
    fn the_calendar_goes_on_from_the_first_day() {
        let day = |days| {
            let now = calendar(6.5, days);
            (now.month, now.date, now.weekday, now.minute)
        };
        assert_eq!(day(0.0), (7, 17, 0, 390));
        assert_eq!(day(14.0), (7, 31, 0, 390));
        assert_eq!(day(15.0), (8, 1, 1, 390));
        assert_eq!(day(365.0), (7, 17, 1, 390));
    }

    #[test]
    #[ignore = "needs an installed Skyrim and converted data"]
    fn the_people_of_skyrim_are_where_they_belong() {
        let pack = std::env::var_os("MUDCRAB_TEST_PACK").map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../modern_assets"),
            std::path::PathBuf::from,
        );
        let start = Instant::now();
        let names = crate::routines::load_order(&pack.join("skyrim_world.db")).unwrap();
        let data = game_files::detection::find_skyrim_data_dir().unwrap();
        let mut planner = Planner::open(&data, &pack, &names).unwrap();
        println!(
            "read in {:?}: {} people",
            start.elapsed(),
            planner.residents.len()
        );
        let moment = Moment::default();
        // From Ysolda's bed to the market of Whiterun, and on to the inn.
        let stand = |space, at| Stand {
            space,
            at,
            heading: None,
            reference: 0,
        };
        let bed = stand(Space::Interior(0x1_65ac), [186.0, 12.0, 64.0]);
        let market = stand(Space::World(0x1_a26f), [24_480.0, -7_898.0, -3_392.0]);
        let inn = stand(Space::Interior(0x1_605e), [-353.0, -970.0, 68.0]);
        for (from, to) in [(bed, market), (market, inn), (inn, bed)] {
            let start = Instant::now();
            let (way, door) = planner.way(&from, &to).unwrap();
            let out = planner.doors.last(&from, to.space).unwrap().leads_to;
            let (then, _) = planner.way(&out, &to).unwrap();
            println!(
                "{} points to the door, out at {:?}, then {} points, in {:?}",
                way.len(),
                out.at,
                then.len(),
                start.elapsed()
            );
            assert!(door);
        }
        for hour in [3.0, 12.0, 21.0] {
            let start = Instant::now();
            let table = planner.table(&moment, hour, 0.0);
            let visitors: usize = table.visitors.values().map(Vec::len).sum();
            println!(
                "{hour}: {} have something to do, {visitors} of them away from home, in {:?}",
                table.people.len(),
                start.elapsed()
            );
            // Ysolda, Belethor, Adrianne, Nazeem and Hulda of Whiterun.
            for base in [0x1_3bab, 0x1_3ba1, 0x1_3bb9, 0x1_3bbf, 0x1_3ba3] {
                let mut of_base = planner.residents.iter().filter(|who| who.base == base);
                let who = of_base.next().unwrap();
                println!(
                    "  {base:x} lives at {:?}, now {:x?}",
                    who.home,
                    table.people.get(&who.id)
                );
            }
            let mut uses = HashMap::<&str, u32>::new();
            for errand in table.people.values() {
                if let Some(how) = &errand.seat {
                    *uses.entry(&*how.enter).or_default() += 1;
                }
            }
            let mut uses: Vec<_> = uses.into_iter().collect();
            uses.sort_unstable_by_key(|(_, count)| std::cmp::Reverse(*count));
            println!("  seats: {:?}", &uses[..uses.len().min(14)]);
            assert!(table.people.len() > 3_000);
        }
    }
}
