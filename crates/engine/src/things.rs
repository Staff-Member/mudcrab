//! Things that lie in the world or in a container, and who has them.
//!
//! E takes a thing that the player looks at, and opens a container. What was taken stays away, and
//! what a container holds stays as it was left, also in a saved game.
//!
//! STAND-IN(#563): a taken book cannot be read yet, and a lock opens with its key only. The dead keep the looks of clothes that were taken from them. A picked
//! plant still looks as before.

mod bag;
mod commands;
mod craft;
mod drops;
mod law;
mod levels;
mod pages;
mod perks;
mod picks;
mod pockets;
mod shop;
mod skills;

pub use bag::{Bag, BagPlugin};
pub use law::{Justice, Ledger, Offence};
pub use levels::LevelGained;
pub use perks::Perks;
pub use picks::Picks;
use picks::PicksPlugin;
pub use pockets::PicksPocket;
pub use shop::WantsTrade;
pub use skills::{Learned, Learns};

use crate::{
    config::EngineConfig,
    console::ConsoleState,
    conversation::Conversation,
    conversation::ConversationStartSet,
    door_crossing::{DoorTarget, no_door_crossing, ray_hits_door},
    objectives::ObjectiveNotice,
    papyrus_host::{ItemsMoved, PLAYER_REFERENCE},
    papyrus_plugin::ScriptDisabled,
    physics::{GROUP_WORLD, PlayerInput, Speeds, behind::Eyes, speeds_by_state},
    saving::AppSavingExt,
    settings_ui::SettingsMenuState,
    sound::Hear,
    swing_doors::SwingTarget,
    vitals::strength,
    world::{
        components::{ExpectedModelBounds, FormId},
        database::ACTOR_STARTS_DEAD,
    },
};
use bevy::{ecs::system::SystemParam, prelude::*};
use bevy_rapier3d::prelude::{
    Collider, ColliderDisabled, CollisionGroups, Group, QueryFilter, ReadRapierContext,
};
use color_eyre::eyre::{Result, eyre};
use combat_rules::{
    actor::{Class, Race, SKILLS, Three},
    flight::{Ammo, Flight},
    hit::{Guard, Striker},
    side::{self, Faction, Stance, Temper},
    style::Style,
    weapon::{Attack, Hold, Weapon},
};
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use inventory_rules::{
    book::{Book, Teaches},
    container::Container,
    crime::{Law, Record},
    effect::{Change, Effect, MagicEffect},
    growth::{CARRIES, Course, GAINS, Growth},
    inventory::Inventory,
    item::{Item, Kind, Strength},
    perk::{self, Node, Perk, tree},
    person::{self, Person},
    plant::Plant,
    recipe::Recipe,
    spell::{self, Spell},
    trade::Shop,
    worn::Worn,
};
use serde::{Deserialize, Serialize};
use shared::{leveled::LeveledList, records::ArchivedRecordData};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
    sync::Arc,
};
use world_data::tables::WorldTables;

/// What can have the keys instead of the player: a conversation, the lists and a lock.
pub type KeyTakers<'w> = (
    Option<Res<'w, Conversation>>,
    Option<Res<'w, Bag>>,
    Option<Res<'w, Picks>>,
);

/// What comes before the lists of things.
pub type Above<'w> = (
    Option<Res<'w, ConsoleState>>,
    Option<Res<'w, SettingsMenuState>>,
    Option<Res<'w, Conversation>>,
);

/// How far the player reaches.
const REACH: f32 = 180.0;
/// How far the middle of a thing in reach can be.
const NEAR: f32 = 600.0;
/// What a thing lies on may reach this far into its box.
const SLACK: f32 = 12.0;
/// STAND-IN(#597): nobody has a level yet, so lists give what they give a beginner.
const PLAYER_LEVEL: u16 = 1;
/// The record of the player.
const PLAYER: u32 = 0x7;
/// Where the data of a race has what its people carry.
const CARRIED_WEIGHT: usize = 48;
const LOCKPICK: u32 = 0xA;
/// Opens locks as a pick that never breaks.
const SKELETON_KEY: u32 = 0x3A070;

/// A thing or a container in its place.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Lies {
    base: u32,
    /// How many of a thing lie there as one.
    count: u32,
    owner: Option<u32>,
}

/// A lock on a container or a door.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Lock {
    /// 255 needs a key.
    level: u8,
    key: Option<u32>,
    /// Whom the door or the container belongs to. That of its cell does not count.
    owner: Option<u32>,
}

impl Lock {
    /// The setting with the name of its level.
    fn level_name(self) -> &'static str {
        level_name(self.level)
    }
}

fn level_name(level: u8) -> &'static str {
    match level {
        0..25 => "sLockLevelNameVeryEasy",
        25..50 => "sLockLevelNameEasy",
        50..75 => "sLockLevelNameAverage",
        75..100 => "sLockLevelNameHard",
        100..=254 => "sLockLevelNameVeryHard",
        255 => "sLockLevelNameImpossible",
    }
}

/// The function of a condition that only asks for luck (`GetRandomPercent`).
const CHANCE: u16 = 77;

/// The player wants to sleep in the bed that they look at.
#[derive(Message, Debug, Clone, Copy)]
pub struct GoesToBed;

/// Whether the marks of a piece of furniture say that somebody lies there, and can choose to.
fn is_bed(marks: u32) -> bool {
    const LIES: u32 = 1 << 31;
    const NOT_USED: u32 = 1 << 25;
    marks & LIES != 0 && marks & NOT_USED == 0
}

/// The words of the game that are needed here, by the names of their settings, and what stands in
/// for them without the setting.
const WORDS: &[(&str, &str)] = &[
    ("sActivate", "Activate"),
    (
        "sNoSleepHostileActorsNear",
        "You cannot sleep with enemies nearby.",
    ),
    ("sNoSleepInOwnedBed", "You cannot sleep in an owned bed."),
    ("sFurnitureSleep", "Sleep"),
    (
        "sNoWaitHostileActorsNear",
        "You cannot wait when enemies are nearby.",
    ),
    ("sOk", "OK"),
    ("sDiscoveredText", "discovered"),
    ("sYes", "Yes"),
    ("sNo", "No"),
    ("sFastTravelConfirm", "Fast travel to %s?"),
    (
        "sNoFastTravelUndiscovered",
        "You have not discovered this location yet.",
    ),
    (
        "sNoFastTravelHostileActorsNear",
        "You cannot fast travel when enemies are nearby.",
    ),
    (
        "sNoFastTravelAlarm",
        "You cannot fast travel while guards are pursuing you.",
    ),
    (
        "sNoFastTravelOverencumbered",
        "You cannot fast travel while overencumbered.",
    ),
    (
        "sFastTravelNoTravelHealthDamage",
        "You can't fast travel while taking health damage.",
    ),
    (
        "sNoFastTravelScriptBlock",
        "Fast travel is currently unavailable from this location.",
    ),
    (
        "sNoFastTravelInAir",
        "You cannot fast travel while jumping or falling.",
    ),
    (
        "sNoFastTravelDefault",
        "You cannot fast travel at this time.",
    ),
    (
        "sNoFastTravelCell",
        "You cannot fast travel from this location.",
    ),
    ("sCancel", "Cancel"),
    (
        "sLackRequiredToCreate",
        "You lack the required components to create this item",
    ),
    ("sHealth", "Health"),
    ("sMagicka", "Magicka"),
    ("sStamina", "Stamina"),
    ("sChooseLevel", "Choose an attribute to improve."),
    ("sSkillIncreased", "%s increased to %i"),
    ("sLevelUpAvailable", "LEVEL UP"),
    ("sGold", "gold"),
    ("sNotEnoughGold", "You do not have enough gold."),
    ("sAlteration", "Alteration"),
    ("sConjuration", "Conjuration"),
    ("sDestruction", "Destruction"),
    ("sIllusion", "Illusion"),
    ("sRestoration", "Restoration"),
    ("sPowers", "Powers"),
    ("sSpellAdded", "New Spell Learned"),
    ("sOutOfLockpicks", "You are out of lockpicks."),
    ("sSneakHidden", "HIDDEN"),
    ("sSneakDetected", "DETECTED"),
    ("sSneakCaution", "CAUTION"),
    ("sSneakDanger", "DANGER"),
    ("sSuccessfulSneakAttackMain", "Sneak attack for "),
    ("sSuccessfulSneakAttackEnd", "x damage!"),
    ("sAll", "All"),
    ("sWeapons", "Weapons"),
    ("sApparel", "Apparel"),
    ("sPotions", "Potions"),
    ("sScrolls", "Scrolls"),
    ("sFood", "Food"),
    ("sIngredients", "Ingredients"),
    ("sBooks", "Books"),
    ("sKeys", "Keys"),
    ("sMisc", "Misc"),
    ("sPlace", "Place"),
    ("sRead", "Read"),
    ("sTakeAll", "Take All"),
    ("sQuickSaving", "Quicksaving..."),
    ("sAutoSaving", "Autosaving..."),
    ("sSaveFailed", "Save failed."),
    ("sCantSaveNow", "You cannot save right now."),
    (
        "sCantQuickLoad",
        "You can't Quickload while the game is paused.",
    ),
    ("sSaveNotAvailable", "No valid save game found."),
    (
        "sSaveGameIsCorrupt",
        "The save game is corrupt.  Returning to game.",
    ),
    (
        "sOverEncumbered",
        "You are carrying too much to be able to run.",
    ),
    ("sHarvest", "Harvest"),
    ("sTake", "Take"),
    ("sBuy", "Buy"),
    ("sSell", "Sell"),
    ("sCreate", "Create"),
    ("sSteal", "Steal"),
    ("sSearch", "Search"),
    ("sStealFrom", "Steal from"),
    ("sUnlock", "Unlock"),
    ("sAddItemtoInventory", "Added"),
    ("sAddCrimeGold", " bounty added to "),
    ("sRemoveCrimeGold", " bounty removed from "),
    ("sPickpocketFail", "You've been caught pickpocketing."),
    ("sNoPickPocketAgain", " has already caught you."),
    (
        "sInvalidPickpocket",
        "You cannot place items in a container while pickpocketing.",
    ),
    ("sRemoveItemfromInventory", "Removed"),
    ("sOpenWithKey", "Unlocked with %s."),
    (
        "sImpossibleLock",
        "This lock cannot be picked. It requires a key to open.",
    ),
    ("sLockLevelNameVeryEasy", "Novice"),
    ("sLockLevelNameEasy", "Apprentice"),
    ("sLockLevelNameAverage", "Adept"),
    ("sLockLevelNameHard", "Expert"),
    ("sLockLevelNameVeryHard", "Master"),
    ("sLockLevelNameImpossible", "Requires Key"),
];

/// All things and containers of the game.
#[derive(Resource, Debug, Default)]
pub struct Things {
    /// How fast one is in each state of the animations.
    speeds: HashMap<String, Speeds>,
    items: HashMap<u32, Item>,
    containers: HashMap<u32, Container>,
    lists: HashMap<u32, LeveledList>,
    people: HashMap<u32, Person>,
    plants: HashMap<u32, Plant>,
    books: HashMap<u32, Book>,
    magic: HashMap<u32, MagicEffect>,
    spells: HashMap<u32, Spell>,
    /// What things look like when they lie somewhere, with the box around them.
    looks: HashMap<u32, (Option<String>, Option<ExpectedModelBounds>)>,
    /// What a race gives to all of its people.
    gifts: HashMap<u32, Vec<u32>>,
    factions: HashMap<u32, Faction>,
    /// How factions answer crimes, and what they are called.
    laws: HashMap<u32, (Law, String)>,
    law_by_person: Arc<HashMap<u32, u32>>,
    jails: HashMap<u32, law::Jail>,
    homes: HashMap<u32, law::Home>,
    /// How skills grow, and their names, by their place among the skills.
    courses: HashMap<usize, Course>,
    skill_names: HashMap<usize, String>,
    /// What the player has learned so far.
    growth: Growth,
    perks: HashMap<u32, perks::Told>,
    /// The perks of each skill, by its place among the skills.
    trees: HashMap<usize, Vec<Node>>,
    /// The perks that the player has.
    owned: Vec<u32>,
    recipes: Vec<Recipe>,
    benches: HashMap<u32, craft::Bench>,
    /// The beds by their names.
    beds: HashMap<u32, String>,
    /// What the loading screens say that can come anywhere.
    tips: Vec<String>,
    /// The factions of merchants.
    shops: Arc<HashMap<u32, Shop>>,
    /// Those of the things.
    keywords: HashMap<u32, Vec<u32>>,
    form_lists: HashMap<u32, Vec<u32>>,
    arrows: HashMap<u32, Ammo>,
    flights: HashMap<u32, (Flight, String)>,
    people_lists: HashMap<u32, LeveledList>,
    outfits: HashMap<u32, Vec<u32>>,
    races: HashMap<u32, Race>,
    /// How people fight.
    styles: HashMap<u32, Style>,
    classes: HashMap<u32, Class>,
    /// By the races.
    attacks: HashMap<u32, Vec<Attack>>,
    weapons: HashMap<u32, Weapon>,
    /// What weapons look like to others and in the own hand.
    models: HashMap<u32, [String; 2]>,
    fight: combat_rules::Settings,
    /// By their references.
    placed: HashMap<u32, Lies>,
    /// Also those of doors.
    locks: HashMap<u32, Lock>,
    words: HashMap<&'static str, String>,
    /// What the player has at the start, and how much they can carry and still run.
    start: Inventory,
    limit: Option<f32>,
}

/// How bare hands strike.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unarmed {
    pub reach: f32,
    pub damage: f32,
}

#[derive(Resource)]
struct Reading(Receiver<Result<Things>>);

/// Who holds what, apart from containers that nobody opened yet.
#[derive(Resource, Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Holders {
    pub player: Inventory,
    /// What of it the player wears and holds.
    pub worn: Worn,
    /// By the references of the containers.
    containers: HashMap<u32, Inventory>,
    /// The references of things that are no longer where they were.
    taken: HashSet<u32>,
    /// The references of plants that gave what they had.
    picked: HashSet<u32>,
    /// The books that the player has opened.
    read: HashSet<u32>,
    /// The references whose locks were opened.
    unlocked: HashSet<u32>,
    /// The spells that the player learned from books.
    learned: BTreeSet<u32>,
    /// What the player put down.
    drops: drops::Drops,
    /// Whoever caught the player with a hand in their pocket.
    wary: HashSet<u32>,
    /// The crimes of the player.
    pub crimes: Record,
}

/// What the player took or put away, for the scripts.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerMoved(pub ItemsMoved);

/// What a script gave or took.
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptMoved(pub ItemsMoved);

/// What the player can take or open.
#[derive(Component, Debug)]
struct Usable;

/// Whether the player carries too much to run.
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct Overloaded(pub bool);

/// The usable thing that the player looks at, and what E does with it.
#[derive(Resource, Debug, Default, PartialEq)]
pub struct ThingTarget(Option<Looked>);

#[derive(Debug, Clone, PartialEq)]
struct Looked {
    entity: Entity,
    reference: u32,
    action: String,
    name: String,
}

impl ThingTarget {
    /// The lines of the prompt.
    pub fn prompt(&self) -> Option<[&str; 2]> {
        let looked = self.0.as_ref()?;
        Some([&looked.action, &looked.name])
    }
}

/// Register after the plugins that fill [`DoorTarget`] and [`SwingTarget`].
pub struct ThingsPlugin;

impl Plugin for ThingsPlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>();
        if !config.loads_world() {
            return;
        }
        let database = config.assets_dir().join("skyrim_world.db");
        let (answer, reading) = bounded(1);
        let started = std::thread::Builder::new()
            .name("things".into())
            .spawn(move || answer.send(Things::open(&database)).is_ok());
        if let Err(error) = started {
            warn!("nothing can be taken: {error}");
            return;
        }
        commands::register(app);
        app.insert_resource(Reading(reading))
            .init_resource::<ThingTarget>()
            .init_resource::<Holders>()
            .init_resource::<Overloaded>()
            .add_message::<ArrowShot>()
            .add_message::<ObjectiveNotice>()
            .add_message::<PlayerMoved>()
            .add_message::<ScriptMoved>()
            .add_message::<WantsTrade>()
            .add_message::<PicksPocket>()
            .add_message::<Learns>()
            .add_message::<Offence>()
            .add_message::<Justice>()
            .init_resource::<Learned>()
            .add_saved(
                "skills",
                |world| world.resource::<Learned>().clone(),
                |world, learned| *world.resource_mut::<Learned>() = learned,
            )
            .add_plugins((
                BagPlugin,
                PicksPlugin,
                levels::LevelsPlugin,
                perks::PerksPlugin,
            ))
            .add_saved(
                "things",
                |world| world.resource::<Holders>().clone(),
                |world, holders| {
                    *world.resource_mut::<Holders>() = holders;
                    // The lock that was being picked belongs to the game before.
                    if let Some(mut picks) = world.get_resource_mut::<Picks>() {
                        picks.stop();
                    }
                },
            )
            .add_systems(
                Update,
                (
                    receive.run_if(resource_exists::<Reading>),
                    (
                        begin.run_if(resource_added::<Things>),
                        follow_scripts,
                        spend_arrows,
                        weigh.run_if(
                            resource_changed::<Holders>
                                .or_else(resource_exists_and_changed::<Learned>),
                        ),
                        (
                            drops::fall,
                            drops::show,
                            shop::trade,
                            pockets::reach,
                            skills::learn,
                        )
                            .chain(),
                        mark,
                        keep_taken_away,
                        look,
                        use_thing
                            .run_if(no_door_crossing)
                            .after(ConversationStartSet),
                    )
                        .chain()
                        .run_if(resource_exists::<Things>),
                )
                    .chain(),
            );
    }
}

fn fields(record: &ArchivedRecordData) -> impl Iterator<Item = (&[u8], &[u8])> + Clone {
    let fields = record.subrecords.iter();
    fields.map(|field| (field.tag.as_slice(), field.data.as_slice()))
}

fn number(record: &ArchivedRecordData, tag: &[u8; 4]) -> Option<u32> {
    let (_, data) = fields(record).find(|(found, _)| found == tag)?;
    data.first_chunk().copied().map(u32::from_le_bytes)
}

/// The converted model of a record.
/// The forms that stand one after the other in a field.
fn forms_in(data: &[u8]) -> Vec<u32> {
    let forms = data.as_chunks::<4>().0.iter();
    forms.map(|form| u32::from_le_bytes(*form)).collect()
}

/// The model of a thing that lies somewhere. Clothes have one of their own for it.
fn ground_model(record: &ArchivedRecordData) -> Option<String> {
    let clothes = || fields(record).find(|(tag, _)| *tag == b"MOD2");
    model(record).or_else(|| converted(clothes()?.1))
}

/// The box around a thing, in the space that is drawn.
fn bounds(record: &ArchivedRecordData) -> Option<ExpectedModelBounds> {
    let (_, data) = fields(record).find(|(tag, _)| *tag == b"OBND")?;
    let side = |at: usize| {
        let bytes = data.get(2 * at..)?.first_chunk()?;
        Some(f32::from(i16::from_le_bytes(*bytes)))
    };
    let [x, y, z, far_x, far_y, far_z] =
        [side(0)?, side(1)?, side(2)?, side(3)?, side(4)?, side(5)?];
    ExpectedModelBounds::new(Vec3::new(x, z, -far_y), Vec3::new(far_x, far_z, -y))
}

fn model(record: &ArchivedRecordData) -> Option<String> {
    let (_, data) = fields(record).find(|(tag, _)| *tag == b"MODL")?;
    converted(data)
}

fn converted(path: &[u8]) -> Option<String> {
    let path = String::from_utf8_lossy(path);
    let path = path
        .trim_end_matches('\0')
        .to_lowercase()
        .replace('\\', "/");
    let path = path.strip_prefix("meshes/").unwrap_or(&path);
    Some(format!("meshes/{}.glb", path.strip_suffix(".nif")?))
}

/// The door for a fight to the things: whoever has fallen can be searched.
#[derive(SystemParam)]
pub struct Ground<'w> {
    things: ResMut<'w, Things>,
}

impl Ground<'_> {
    /// Nothing else about the things changes, so nobody is told that they changed.
    pub fn lay_down(&mut self, commands: &mut Commands, entity: Entity, who: (u32, u32)) {
        let things = self.things.bypass_change_detection();
        things.lay_down(commands, entity, who);
    }
}

impl Things {
    fn open(database: &Path) -> Result<Self> {
        Self::read(&*world_data::tables::open(database)?)
    }

    fn read(tables: &WorldTables) -> Result<Self> {
        let mut things = Self::default();
        let records = tables.table("records")?;
        let each = |kind: &str, keep: &mut dyn FnMut(u32, &ArchivedRecordData)| -> Result<()> {
            for row in records.rows_where("record_type", kind)? {
                let id: u32 = row.get("form_id")?;
                match decode(row.get("data")?) {
                    Ok(record) => keep(id, &record),
                    Err(error) => warn!("{kind} {id:08X} is left out: {error}"),
                }
            }
            Ok(())
        };
        for kind in [
            "WEAP", "AMMO", "ARMO", "ALCH", "SCRL", "INGR", "BOOK", "KEYM", "SLGM", "LIGH", "MISC",
            "APPA",
        ] {
            each(kind, &mut |id, record| {
                if let Some(item) = Item::read(kind.as_bytes(), fields(record)) {
                    things.items.insert(id, item);
                    things
                        .looks
                        .insert(id, (ground_model(record), bounds(record)));
                    let words = fields(record).filter(|(tag, _)| *tag == b"KWDA");
                    let words = words.flat_map(|(_, data)| forms_in(data)).collect();
                    things.keywords.insert(id, words);
                }
            })?;
        }
        let mut own = Vec::new();
        each("WEAP", &mut |id, record| {
            let of = |tag: &[u8; 4]| fields(record).find(|(found, _)| found == tag);
            if let (Some((_, data)), Some((_, looks))) = (of(b"DATA"), of(b"DNAM")) {
                let critical = of(b"CRDT").map(|(_, data)| data);
                let weapon = Weapon::read(data, looks, critical);
                things.weapons.extend(weapon.map(|weapon| (id, weapon)));
            }
            if let Some(model) = model(record) {
                things.models.insert(id, [model.clone(), model]);
            }
            own.extend(number(record, b"WNAM").map(|own| (id, own)));
        })?;
        for (weapon, own) in own {
            let Some(row) = records.first("form_id", own)? else {
                continue;
            };
            let data = match decode(row.get("data")?) {
                Ok(data) => data,
                Err(error) => {
                    warn!("the own model of the weapon {weapon:08X} cannot be read: {error}");
                    continue;
                }
            };
            let model = model(&data);
            if let (Some(models), Some(model)) = (things.models.get_mut(&weapon), model) {
                models[1] = model;
            }
        }
        each("AMMO", &mut |id, record| {
            let data = fields(record).find(|(tag, _)| *tag == b"DATA");
            let arrow = data.and_then(|(_, data)| Ammo::read(data));
            things.arrows.extend(arrow.map(|arrow| (id, arrow)));
        })?;
        each("PROJ", &mut |id, record| {
            let data = fields(record).find(|(tag, _)| *tag == b"DATA");
            let flight = data.and_then(|(_, data)| Flight::read(data));
            if let (Some(flight), Some(model)) = (flight, model(record)) {
                things.flights.insert(id, (flight, model));
            }
        })?;
        each("CONT", &mut |id, record| {
            things
                .containers
                .insert(id, Container::read(fields(record)));
        })?;
        let mut globals = HashMap::new();
        each("GLOB", &mut |id, record| {
            globals.extend(number(record, b"FLTV").map(|value| (id, f32::from_bits(value))));
        })?;
        each("LVLI", &mut |id, record| {
            let list = LeveledList::read(fields(record), |id| globals.get(&id).copied());
            things.lists.insert(id, list);
        })?;
        each("MGEF", &mut |id, record| {
            things.magic.insert(id, MagicEffect::read(fields(record)));
        })?;
        each("SPEL", &mut |id, record| {
            things.spells.insert(id, Spell::read(fields(record)));
        })?;
        each("BOOK", &mut |id, record| {
            things.books.insert(id, Book::read(fields(record)));
        })?;
        for kind in ["FLOR", "TREE"] {
            each(kind, &mut |id, record| {
                things
                    .plants
                    .extend(Plant::read(fields(record)).map(|plant| (id, plant)));
            })?;
        }
        each("LVLN", &mut |id, record| {
            let list = LeveledList::read(fields(record), |id| globals.get(&id).copied());
            things.people_lists.insert(id, list);
        })?;
        each("OTFT", &mut |id, record| {
            let list = fields(record).filter(|(tag, _)| *tag == b"INAM");
            let (ids, _) = list
                .map(|(_, data)| data.as_chunks())
                .next()
                .unwrap_or_default(); // silent-ok: an outfit without clothes
            let ids = ids.iter().map(|id| u32::from_le_bytes(*id));
            things.outfits.insert(id, ids.collect());
        })?;
        each("RACE", &mut |id, record| {
            let data = fields(record).find(|(tag, _)| *tag == b"DATA");
            let race = data.and_then(|(_, data)| Race::read(data));
            things.races.extend(race.map(|race| (id, race)));
            let mut attacks = Vec::new();
            let mut looks = None;
            for (tag, data) in fields(record) {
                match tag {
                    b"ATKD" => looks = Some(data),
                    b"ATKE" => attacks.extend(looks.take().and_then(|it| Attack::read(it, data))),
                    _ => {}
                }
            }
            things.attacks.insert(id, attacks);
            let gifts = fields(record).filter(|(tag, _)| *tag == b"SPLO");
            let gifts = gifts.filter_map(|(_, data)| data.first_chunk());
            let gifts = gifts.map(|form| u32::from_le_bytes(*form)).collect();
            things.gifts.insert(id, gifts);
        })?;
        each("FACT", &mut |id, record| {
            things.factions.insert(id, Faction::read(fields(record)));
            let name = fields(record).find(|(tag, _)| *tag == b"FULL");
            let name = name.map_or_else(String::new, |(_, name)| {
                let name = String::from_utf8_lossy(name);
                name.trim_end_matches('\0').to_owned()
            });
            things.laws.insert(id, (Law::read(fields(record)), name));
            let shop = Shop::read(fields(record));
            Arc::make_mut(&mut things.shops).extend(shop.map(|shop| (id, shop)));
        })?;
        each("AVIF", &mut |id, record| {
            // The records of the skills stand one after the other.
            const ONE_HANDED: u32 = 0x44C;
            let skill = id
                .checked_sub(ONE_HANDED)
                // silent-ok: a place among the skills always fits.
                .and_then(|at| usize::try_from(at).ok());
            let field = |tag: &[u8; 4]| fields(record).find(|(found, _)| found == tag);
            let Some(skill) = skill.filter(|skill| *skill < SKILLS) else {
                return;
            };
            let course = field(b"AVSK").and_then(|(_, data)| Course::read(data));
            things.courses.extend(course.map(|course| (skill, course)));
            let name = field(b"FULL").map(|(_, data)| data.split(|byte| *byte == 0).next());
            let name = name.flatten().map(String::from_utf8_lossy);
            (things.skill_names).extend(name.map(|name| (skill, name.into_owned())));
            things.trees.insert(skill, tree(fields(record), |id| id));
        })?;
        each("PERK", &mut |id, record| {
            let text = |tag: &[u8; 4]| {
                let field = fields(record).find(|(found, _)| found == tag);
                // silent-ok: a perk that is never shown has no words.
                let words = field.map_or(&[][..], |(_, data)| data);
                // silent-ok: a split has at least one piece.
                let words = words.split(|byte| *byte == 0).next().unwrap_or_default();
                plain(&String::from_utf8_lossy(words))
            };
            let told = perks::Told {
                name: text(b"FULL"),
                words: text(b"DESC"),
                perk: Perk::read(fields(record), |id| id),
            };
            things.perks.insert(id, told);
        })?;
        each("FLST", &mut |id, record| {
            let forms = fields(record).filter(|(tag, _)| *tag == b"LNAM");
            let forms = forms.flat_map(|(_, data)| forms_in(data)).collect();
            things.form_lists.insert(id, forms);
        })?;
        each("COBJ", &mut |_, record| {
            things.recipes.extend(Recipe::read(fields(record)));
        })?;
        each("FURN", &mut |id, record| {
            let words = fields(record).filter(|(tag, _)| *tag == b"KWDA");
            let keywords = words.flat_map(|(_, data)| forms_in(data)).collect();
            let name = fields(record).find(|(tag, _)| *tag == b"FULL");
            // Who has no name cannot be used.
            if let Some((_, name)) = name {
                let name = String::from_utf8_lossy(name);
                let name = name.trim_end_matches('\0').to_owned();
                let marks = fields(record).find(|(tag, _)| *tag == b"MNAM");
                let marks = marks.and_then(|(_, data)| data.first_chunk().copied());
                if marks.is_some_and(|marks| is_bed(u32::from_le_bytes(marks))) {
                    things.beds.insert(id, name.clone());
                }
                things.add_bench(id, craft::Bench { name, keywords });
            }
        })?;
        each("LSCR", &mut |_, record| {
            // STAND-IN(#1321): those that ask for a place or a quest never come.
            let mut asks = fields(record).filter(|(tag, _)| *tag == b"CTDA");
            let by_chance = |data: &[u8]| data.get(8..10) == Some(&CHANCE.to_le_bytes()[..]);
            let text = fields(record).find(|(tag, _)| *tag == b"DESC");
            if let (true, Some((_, text))) = (asks.all(|(_, data)| by_chance(data)), text) {
                let text = String::from_utf8_lossy(text);
                things.tips.push(text.trim_end_matches('\0').to_owned());
            }
        })?;
        each("CLAS", &mut |id, record| {
            let data = fields(record).find(|(tag, _)| *tag == b"DATA");
            let class = data.and_then(|(_, data)| Class::read(data));
            things.classes.extend(class.map(|class| (id, class)));
        })?;
        each("CSTY", &mut |id, record| {
            let field = |wanted| fields(record).find(|(tag, _)| *tag == wanted);
            let both = field(&b"CSGD"[..]).zip(field(&b"CSME"[..]));
            let style = both.and_then(|((_, general), (_, melee))| Style::read(general, melee));
            things.styles.extend(style.map(|style| (id, style)));
        })?;
        each("NPC_", &mut |id, record| {
            things.people.insert(id, Person::read(fields(record)));
        })?;
        // silent-ok: a world without the record of the player gives nothing.
        if let Some(row) = records.first("form_id", PLAYER)? {
            let record = decode(row.get("data")?)?;
            let player = Container::read(fields(&record));
            let race = number(&record, b"RNAM");
            let race = race
                .map(|race| records.first("form_id", race))
                .transpose()?;
            if let Some(row) = race.flatten() {
                let race = decode(row.get("data")?)?;
                let (_, data) = fields(&race).find(|(tag, _)| *tag == b"DATA").unzip();
                let limit = data.and_then(|data| data.get(CARRIED_WEIGHT..)?.first_chunk());
                things.limit = limit.map(|bytes| f32::from_le_bytes(*bytes));
            }
            let lists = |id| things.lists.get(&id).cloned();
            things.start = player.fill(PLAYER, PLAYER_LEVEL, None, lists);
        }
        each("GMST", &mut |_, record| {
            let text = |tag: &[u8]| {
                let (_, data) = fields(record).find(|(found, _)| *found == tag)?;
                let data = data.split(|byte| *byte == 0).next()?;
                Some(String::from_utf8_lossy(data).into_owned())
            };
            let name = text(b"EDID");
            if let (Some(name), Some(value)) = (&name, number(record, b"DATA")) {
                // The first letter of the name says what the value is.
                match name.as_bytes().first() {
                    Some(b'f') => things.fight.set(name, f32::from_bits(value)),
                    Some(b'i') => things.fight.set(name, value.cast_signed() as f32),
                    _ => false,
                };
            }
            let known = WORDS
                .iter()
                .find(|(known, _)| Some(*known) == name.as_deref());
            if let Some(((name, _), words)) = known.zip(text(b"DATA")) {
                things.words.insert(name, plain(&words));
            }
        })?;
        things.speeds = speeds_by_state(tables)?;
        things.read_places(tables)?;
        things.read_jails(tables)?;
        things.read_homes(tables)?;
        things.note_laws();
        Ok(things)
    }

    fn read_places(&mut self, tables: &WorldTables) -> Result<()> {
        // A cell names the owner of all that lies in it.
        let mut owned_cells = HashMap::new();
        let has_owner = |data: &[u8]| data.windows(4).any(|tag| tag == b"XOWN");
        for (id, data) in tables.table("cells")?.read("id, data", |row| {
            Ok((row.get::<u32>(0)?, row.get::<Option<&[u8]>>(1)?))
        })? {
            if let Some(data) = data.filter(|data| has_owner(data))
                && let record = decode(data)?
                && let Some(owner) = number(&record, b"XOWN")
            {
                owned_cells.insert(id, owner);
                if !law::is_public(&record) {
                    self.homes.insert(id, law::Home::of(owner));
                }
            }
        }
        let details = tables.table("reference_details")?;
        let placed = tables.table("references")?;
        for (id, base, cell, data, flags) in
            placed.read("id, base_form_id, cell_id, data, header_flags", |row| {
                Ok((
                    row.get::<u32>(0)?,
                    row.get::<Option<u32>>(1)?,
                    row.get::<Option<u32>>(2)?,
                    row.get::<Option<&[u8]>>(3)?,
                    row.get::<u32>(4)?,
                ))
            })?
        {
            let known = |base: &u32| {
                self.items.contains_key(base)
                    || self.containers.contains_key(base)
                    || self.plants.contains_key(base)
                    || self.benches.contains_key(base)
                    || self.beds.contains_key(base)
                    || (flags & ACTOR_STARTS_DEAD != 0 && self.people.contains_key(base))
            };
            let Some(base) = base.filter(known) else {
                continue;
            };
            let owner = match details.first("reference_id", id)? {
                Some(row) => row.get::<Option<u32>>("owner_id")?,
                None => None,
            };
            let counts = |data: &&[u8]| data.windows(4).any(|tag| tag == b"XCNT");
            let count = match data.filter(counts) {
                Some(data) => number(&decode(data)?, b"XCNT"),
                None => None,
            };
            let lies = Lies {
                base,
                count: count.map_or(1, |count| count.cast_signed().max(1).unsigned_abs()),
                owner: owner.or_else(|| owned_cells.get(&cell?).copied()),
            };
            self.placed.insert(id, lies);
        }
        for row in details.rows() {
            if let Some(level) = row.get::<Option<i64>>("lock_level")? {
                let lock = Lock {
                    // silent-ok: a lock that no number fits needs its key.
                    level: u8::try_from(level).unwrap_or(u8::MAX),
                    key: row.get("lock_key_id")?,
                    owner: row.get("owner_id")?,
                };
                self.locks.insert(row.get("reference_id")?, lock);
            }
        }
        Ok(())
    }

    /// Whether a placed form is a container or somebody dead.
    fn holds(&self, base: u32) -> bool {
        self.containers.contains_key(&base) || self.people.contains_key(&base)
    }

    /// What one thing weighs. Arrows and lockpicks have a weight in their records, which counts in
    /// the survival mode only.
    fn weight(&self, form: u32) -> f32 {
        let item = self.items.get(&form);
        let item = item.filter(|item| item.kind != Kind::Ammo && form != LOCKPICK);
        item.map_or(0.0, |item| item.weight)
    }

    /// How much the player can carry and still run.
    fn carries(&self) -> Option<f32> {
        let more = f32::from(self.growth.chosen[2]) * CARRIES;
        self.limit.map(|limit| limit + more)
    }

    fn item(&self, form: u32) -> Option<&Item> {
        self.items.get(&form)
    }

    /// What a container holds when it is opened for the first time.
    fn fill(&self, reference: u32) -> Inventory {
        let Some(lies) = self.placed.get(&reference) else {
            return Inventory::default();
        };
        let Some(container) = self.containers.get(&lies.base) else {
            return person::belongings(self, lies.base);
        };
        let lists = |id| self.lists.get(&id).cloned();
        container.fill(reference, PLAYER_LEVEL, lies.owner, lists)
    }

    /// Health, magicka, stamina and the skills of somebody by their record.
    pub fn strength(&self, base: u32) -> Option<(Three, [f32; SKILLS])> {
        let stats = person::stats(self, base)?;
        let race = self.races.get(&stats.race?)?;
        let class = stats.class.and_then(|class| self.classes.get(&class));
        let is_player = base == PLAYER;
        let (mut three, mut skills) = strength(&stats, race, class, is_player, &self.fight);
        if is_player {
            for (at, skill) in skills.iter_mut().enumerate() {
                *skill += self.growth.risen(at);
            }
            for (most, chosen) in three.iter_mut().zip(self.growth.chosen) {
                *most += f32::from(chosen) * GAINS;
            }
        }
        Some((three, skills))
    }

    /// The skills of somebody as their record has them.
    fn first_skills(&self, base: u32) -> Option<[f32; SKILLS]> {
        let (_, mut skills) = self.strength(base)?;
        if base == PLAYER {
            for (at, skill) in skills.iter_mut().enumerate() {
                *skill -= self.growth.risen(at);
            }
        }
        Some(skills)
    }

    /// The parts of these three, in hundredths, that come back in a second.
    pub fn heals(&self, base: u32) -> Option<Three> {
        let race = person::stats(self, base)?.race?;
        self.races.get(&race).map(|race| race.heals)
    }

    /// The player and somebody else of one race, for tests. `flags` are those of the other one.
    #[cfg(test)]
    pub(crate) fn two_people(other: u32, flags: u32) -> Self {
        const RACE: u32 = 0xA0;
        let mut race = vec![0; 104];
        for (at, number) in [
            (36, 50.0_f32),
            (44, 50.0),
            (52, 1.0),
            (96, 4.0),
            (100, 77.0),
        ] {
            race[at..at + 4].copy_from_slice(&number.to_le_bytes());
        }
        let mut stats = vec![0; 24];
        stats[..4].copy_from_slice(&flags.to_le_bytes());
        stats[8] = 1;
        // Ready to attack whoever is no friend.
        let temper = [2; 20];
        let fields: [(&[u8], &[u8]); 3] = [
            (b"ACBS", &stats),
            (b"RNAM", &RACE.to_le_bytes()),
            (b"AIDT", &temper),
        ];
        let people = [PLAYER, other].map(|id| (id, Person::read(fields)));
        Self {
            races: Race::read(&race)
                .map(|race| (RACE, race))
                .into_iter()
                .collect(),
            people: people.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Adds a spell that takes this much of an actor value at once.
    #[cfg(test)]
    pub(crate) fn add_harmful_spell(&mut self, form: u32, value: u32, amount: f32) {
        // The effect does harm.
        let mut data = vec![0; 0x98];
        data[..4].copy_from_slice(&0x4u32.to_le_bytes());
        data[0x44..0x48].copy_from_slice(&value.to_le_bytes());
        let fields: [(&[u8], &[u8]); 1] = [(b"DATA", &data)];
        self.magic.insert(form, MagicEffect::read(fields));
        let numbers = [amount.to_bits(), 0, 0].map(u32::to_le_bytes).concat();
        let kind = form.to_le_bytes();
        let fields: [(&[u8], &[u8]); 2] = [(b"EFID", &kind), (b"EFIT", &numbers)];
        self.spells.insert(form, Spell::read(fields));
    }

    /// How fast somebody is in a state of the animations. `None` for the usual state.
    pub(crate) fn speeds_of(&self, state: &str) -> Option<Speeds> {
        if state == "NPCDefault" {
            return None;
        }
        self.speeds.get(state).copied()
    }

    /// The name of somebody, as the game shows it.
    pub fn person_name(&self, base: u32) -> String {
        person::name(self, base).to_owned()
    }

    /// The skills of somebody, and how their bare hands strike.
    pub fn fight_skills(&self, base: u32) -> Option<([f32; SKILLS], Unarmed)> {
        let (_, skills) = self.strength(base)?;
        let race = self.races.get(&person::stats(self, base)?.race?)?;
        let hands = Unarmed {
            reach: race.unarmed_reach,
            damage: race.unarmed_damage,
        };
        Some((skills, hands))
    }

    /// How heavy somebody is when a blow lets them reel.
    pub fn mass(&self, base: u32) -> Option<f32> {
        let race = person::stats(self, base)?.race?;
        self.races.get(&race).map(|race| race.mass)
    }

    /// Whether somebody can be killed by anybody, and whether nobody can kill them.
    pub fn may_die(&self, base: u32) -> (bool, bool) {
        let stats = person::stats(self, base);
        stats.map_or((true, false), |it| (!it.is_protected, it.is_essential))
    }

    /// The color of somebody's skin.
    pub fn skin(&self, base: u32) -> Option<[f32; 3]> {
        person::skin(self, base)
    }

    /// How ready for a fight somebody is.
    pub fn temper(&self, base: u32) -> Temper {
        // silent-ok: somebody without the field only defends themselves.
        Temper::read(person::temper(self, base)).unwrap_or_default()
    }

    /// How two people stand to each other by their factions.
    pub fn stance(&self, one: u32, other: u32) -> Stance {
        let [one, other] = [one, other].map(|base| person::factions(self, base));
        side::stance(one, other, &self.factions)
    }

    /// What one thing weighs, also arrows.
    pub fn weight_of(&self, form: u32) -> f32 {
        self.item(form).map_or(0.0, |item| item.weight)
    }

    pub fn weapon(&self, form: u32) -> Option<&Weapon> {
        self.weapons.get(&form)
    }

    /// The model of a weapon on somebody.
    pub fn model(&self, form: u32) -> Option<&str> {
        self.models.get(&form).map(|[model, _]| model.as_str())
    }

    /// The model of a weapon in the player's own hand.
    pub fn own_model(&self, form: u32) -> Option<&str> {
        self.models.get(&form).map(|[_, model]| model.as_str())
    }

    /// The best weapon among some things.
    pub fn best_weapon(&self, holds: &Inventory) -> Option<(u32, Weapon)> {
        let weapons = holds.stacks().iter();
        let weapons =
            weapons.filter_map(|stack| Some((stack.form, *self.weapons.get(&stack.form)?)));
        weapons
            .filter(|(_, weapon)| !weapon.hold.shoots() && weapon.hold != Hold::Hands)
            .max_by(|(_, a), (_, b)| a.damage.total_cmp(&b.damage))
    }

    /// The weapon that somebody fights with.
    pub fn own_weapon(&self, base: u32) -> Option<u32> {
        let holds = person::belongings(self, base);
        self.best_weapon(&holds).map(|(form, _)| form)
    }

    /// One of the blows of a race with this in the hand. `weight` is how likely each one is beside the
    /// others, and `dice` from 0 to 1.
    pub fn attack(
        &self,
        race: u32,
        hold: Option<Hold>,
        weight: impl Fn(&Attack) -> f32,
        dice: f32,
    ) -> Option<&Attack> {
        let all = self.attacks.get(&race)?;
        let has_fists = all.iter().any(|attack| attack.event.contains("h2h"));
        let fits = |attack: &&Attack| {
            // The blows with `_mc` are those on horseback.
            let other = ["sprint", "dual", "bow", "_mc"];
            let is_other = other.iter().any(|it| attack.event.contains(it));
            // Some races have other blows for each kind of weapon.
            let kinds = [
                (
                    "start1hm",
                    hold.is_some_and(|it| !it.is_big() && !it.shoots()),
                ),
                ("start2hm", hold == Some(Hold::GreatAxe)),
                ("startgs", hold == Some(Hold::GreatSword)),
            ];
            let is_wrong = kinds
                .iter()
                .any(|(it, fits)| attack.event.contains(it) && !fits);
            // A hand with a weapon knows nothing of the blows with the fist, and the other way round.
            let is_fist = attack.event.contains("h2h");
            let is_hand = if hold.is_none() {
                is_fist || !has_fists
            } else {
                !is_fist
            };
            !attack.is_bash && !attack.is_left && !is_other && !is_wrong && is_hand
        };
        let likely: Vec<_> = all.iter().filter(fits).map(|it| (it, weight(it))).collect();
        let whole: f32 = likely.iter().map(|(_, weight)| weight).sum();
        let mut left = dice * whole;
        for (attack, weight) in &likely {
            left -= weight;
            if left < 0.0 {
                return Some(attack);
            }
        }
        likely
            .iter()
            .rfind(|(_, weight)| *weight > 0.0)
            .map(|(attack, _)| *attack)
    }

    /// The name of the spell that a book teaches, if the player does not know it yet. They know it
    /// from now on, and the book is used up.
    fn learn(&self, holders: &mut Holders, book: u32) -> Option<&str> {
        let Some(Teaches::Spell(spell)) = self.books.get(&book)?.teaches else {
            return None;
        };
        let name = &self.spells.get(&spell)?.name;
        let learned = holders.learned.iter().copied();
        if self.castable(PLAYER, learned).contains(&spell) {
            return None;
        }
        holders.learned.insert(spell);
        Some(name)
    }

    /// What a book of skills teaches, the first time it is opened.
    fn lesson(&self, holders: &Holders, book: u32) -> Option<Learns> {
        let Some(Teaches::Skill(value)) = self.books.get(&book)?.teaches else {
            return None;
        };
        let skill = value.checked_sub(inventory_rules::growth::FIRST_SKILL)?;
        // silent-ok: a place among the skills always fits.
        let skill = usize::try_from(skill).ok()?;
        (!holders.read.contains(&book)).then_some(Learns::Rise(skill))
    }

    /// The spells that somebody can cast, in the order of their names. `learned` are those that they
    /// read in books.
    pub fn castable(&self, base: u32, learned: impl IntoIterator<Item = u32>) -> Vec<u32> {
        let all = self.all_spells(base).chain(learned);
        let named = all.filter_map(|form| {
            let spell = self.spells.get(&form)?;
            let is_cast = matches!(spell.kind, spell::Kind::Spell | spell::Kind::Power(_));
            (is_cast && !spell.name.is_empty()).then_some((&spell.name, form))
        });
        let named: BTreeSet<_> = named.collect();
        named.into_iter().map(|(_, form)| form).collect()
    }

    /// The spell that the player has in the hand.
    pub fn ready_spell(&self, holders: &Holders) -> Option<(u32, &Spell)> {
        let mut forms = holders.worn.forms();
        forms.find_map(|form| Some((form, self.spells.get(&form)?)))
    }

    pub fn spell(&self, form: u32) -> Option<&Spell> {
        self.spells.get(&form)
    }

    /// What a spell changes in whom it reaches. A lasting one does it in each second.
    /// They resist only what does harm.
    pub fn spell_changes(&self, form: u32, whom: u32) -> Vec<Change> {
        const ALL_MAGIC: u32 = 44;
        let effects = self.spells.get(&form).map(|spell| &spell.effects[..]);
        let effects = effects.into_iter().flatten();
        let changes = effects.filter_map(|effect| {
            let kind = self.magic.get(&effect.kind)?;
            let mut change = kind.change(effect)?;
            if change.amount < 0.0 {
                let own = kind.resisted_by.filter(|value| *value != ALL_MAGIC);
                let own = own.map_or(0.0, |value| self.resists(whom, value));
                change.amount *= spell::gets_through(self.resists(whom, ALL_MAGIC), own);
            }
            Some(change)
        });
        changes.collect()
    }

    /// How much somebody resists by their own abilities and those of their race, in hundredths.
    ///
    /// STAND-IN(#1321): enchanted things and potions do not count yet.
    fn resists(&self, whom: u32, value: u32) -> f32 {
        /// `fPlayerMaxResistance`
        const MOST_OF_PLAYER: f32 = 85.0;
        let spells = (self.all_spells(whom)).filter_map(|form| self.spells.get(&form));
        let abilities = spells.filter(|spell| spell.kind == spell::Kind::Trait);
        let effects = abilities.flat_map(|ability| &ability.effects);
        let adds = effects.filter_map(|effect| self.magic.get(&effect.kind)?.adds(effect));
        let sum: f32 = adds
            .filter(|add| add.value == value)
            .map(|add| add.amount)
            .sum();
        if whom == PLAYER {
            sum.min(MOST_OF_PLAYER)
        } else {
            sum
        }
    }

    /// The spells and abilities that somebody has from the start.
    fn all_spells(&self, base: u32) -> impl Iterator<Item = u32> + '_ {
        let race = person::stats(self, base).and_then(|stats| stats.race);
        let gifts = race.and_then(|race| self.gifts.get(&race));
        let own = person::spells(self, base).iter().copied();
        own.chain(gifts.into_iter().flatten().copied())
    }

    /// How a spell flies, and its model.
    pub fn spell_flight(&self, form: u32) -> Option<(&Flight, &str)> {
        let mut effects = self.spells.get(&form)?.effects.iter();
        effects.find_map(|effect| self.flight(self.magic.get(&effect.kind)?.projectile?))
    }

    /// How far a stream reaches.
    pub fn spell_range(&self, form: u32) -> f32 {
        // silent-ok: as far as a touch.
        (self.spell_flight(form)).map_or(256.0, |(flight, _)| flight.range)
    }

    /// The actor value of the school of a spell. `None` for a power.
    pub fn school(&self, form: u32) -> Option<u32> {
        let spell = self.spells.get(&form)?;
        let (_, skill) = spell.cost(|kind| self.magic.get(&kind), &spell::Rules::default());
        skill.filter(|_| spell.kind == spell::Kind::Spell)
    }

    /// What a spell costs somebody with these skills, as their magicka counts it.
    pub fn spell_cost(&self, form: u32, base: u32) -> Option<f32> {
        let rules = spell::Rules::default();
        let spell = self.spells.get(&form)?;
        let (mut cost, skill) = spell.cost(|kind| self.magic.get(&kind), &rules);
        if base == PLAYER {
            cost = self.with_perks(perk::SPELL_COST, cost, |question| {
                let by = question.about == spell.perk;
                (question.function == perk::SPELL_HAS_PERK).then(|| f32::from(u8::from(by)))
            });
        }
        let Some(skill) = skill else {
            return Some(cost);
        };
        let (skills, _) = self.fight_skills(base)?;
        let at = skill.checked_sub(6)? as usize;
        Some(rules.with_skill(cost, *skills.get(at)?, base == PLAYER))
    }

    /// How somebody fights. Whoever has no style of their own has the default one of the game.
    pub fn style(&self, base: u32) -> Option<&Style> {
        const USUAL: u32 = 0x3D;
        let own = person::style(self, base).and_then(|style| self.styles.get(&style));
        own.or_else(|| self.styles.get(&USUAL))
    }

    /// What somebody can block with while they hold this weapon. `None` for bare hands and bows.
    pub fn own_guard(&self, base: u32, weapon: Option<u32>) -> Option<Guard> {
        let holds = person::belongings(self, base);
        let weapon = weapon.and_then(|form| self.weapon(form));
        let is_free = weapon.is_none_or(|weapon| !weapon.hold.is_big() && !weapon.hold.shoots());
        let shield = holds.stacks().iter().filter(|_| is_free).find_map(|stack| {
            let item = self.item(stack.form).filter(|item| item.places.left)?;
            match item.strength {
                Some(Strength::Armor(armor)) => Some(Guard::Shield(armor)),
                _ => None,
            }
        });
        let weapon = weapon.filter(|weapon| !weapon.hold.shoots());
        shield.or_else(|| weapon.map(|weapon| Guard::Weapon(weapon.damage)))
    }

    /// The attack of somebody that the animations call this, whatever the letters' size.
    pub fn attack_called(&self, base: u32, event: &str) -> Option<&Attack> {
        let attacks = self.attacks.get(&person::stats(self, base)?.race?)?;
        attacks
            .iter()
            .find(|attack| attack.event.eq_ignore_ascii_case(event))
    }

    /// What the player can block with. `None` for bare hands.
    pub fn guard(&self, holders: &Holders) -> Option<Guard> {
        let shield = holders.worn.forms().find_map(|form| {
            let item = self.item(form).filter(|item| item.places.left)?;
            match item.strength {
                Some(Strength::Armor(armor)) => Some(Guard::Shield(armor)),
                _ => None,
            }
        });
        let weapon = || self.held_weapon(holders);
        let weapon = || weapon().map(|(_, weapon)| Guard::Weapon(weapon.damage));
        shield.or_else(weapon)
    }

    /// The weapon that the player holds. `None` for bare hands.
    pub fn held_weapon(&self, holders: &Holders) -> Option<(u32, Weapon)> {
        let mut weapons = holders.worn.forms();
        weapons.find_map(|form| Some((form, *self.weapons.get(&form)?)))
    }

    /// The arrow that the player shoots from a bow or crossbow: the one in use, or the first that
    /// fits.
    ///
    /// STAND-IN(#1321): which arrow the game takes when none is chosen is unverified.
    pub fn arrow_for(&self, holders: &Holders, hold: Hold) -> Option<(u32, Ammo)> {
        let fits = |form: u32| {
            let arrow = self.arrows.get(&form).copied()?;
            (arrow.is_bolt == (hold == Hold::Crossbow)).then_some((form, arrow))
        };
        let held = holders.player.stacks().iter().map(|stack| stack.form);
        let worn = holders.worn.forms();
        let worn = worn.filter(|form| holders.player.count(*form) > 0);
        worn.chain(held).find_map(fits)
    }

    /// How a projectile flies, and its model.
    pub fn flight(&self, projectile: u32) -> Option<(&Flight, &str)> {
        let (flight, model) = self.flights.get(&projectile)?;
        Some((flight, model))
    }

    /// The sentences about what a thing does to whoever eats, drinks or reads it.
    fn describe(&self, effects: &[Effect]) -> String {
        let words = effects
            .iter()
            .filter_map(|effect| self.magic.get(&effect.kind)?.describe(effect));
        words.collect::<Vec<_>>().join(" ")
    }

    /// What a potion or a meal changes in whoever takes it. `None` for other things, and for one
    /// that would do nothing, so that it is not wasted.
    ///
    /// STAND-IN(#1321): effects that end with their time, as more strength for a minute, do
    /// nothing, and poison cannot be put on a weapon.
    fn changes(&self, item: &Item) -> Option<Vec<Change>> {
        if item.kind != Kind::Potion || item.is_poison {
            return None;
        }
        let effects = item.effects.iter();
        let changes = effects.filter_map(|effect| self.magic.get(&effect.kind)?.change(effect));
        let changes = changes.collect::<Vec<_>>();
        (!changes.is_empty()).then_some(changes)
    }

    /// What a weapon in the hands of the player does before anything protects from it. `None` are
    /// the bare hands.
    pub fn own_damage(&self, held: Option<(u32, &Weapon)>) -> Option<f32> {
        let weapon = held.map(|(_, weapon)| weapon);
        let (skills, unarmed) = self.fight_skills(PLAYER)?;
        let skill = weapon.and_then(|weapon| skills.get(weapon.skill?.checked_sub(6)?));
        let striker = Striker {
            is_player: true,
            skill: skill.copied().unwrap_or(0.0), // silent-ok: bare hands have no skill.
            unarmed: unarmed.damage,
            critical: 0.0,
        };
        let damage = combat_rules::hit::damage(weapon, &striker, &self.fight);
        Some(damage * self.players_blow(held.map(|(form, _)| form)))
    }

    /// How much harder perks let the player strike with a weapon.
    pub fn players_blow(&self, weapon: Option<u32>) -> f32 {
        let keywords = weapon.and_then(|form| self.keywords.get(&form));
        self.with_perks(perk::DAMAGE, 1.0, |question| {
            let has = || keywords.is_some_and(|all| all.contains(&question.about));
            (question.function == perk::HAS_KEYWORD).then(|| f32::from(u8::from(has())))
        })
    }

    /// The armour that a few things give to the player.
    pub fn players_armor(&self, worn: impl Iterator<Item = u32>) -> Option<f32> {
        let (skills, _) = self.fight_skills(PLAYER)?;
        Some(self.armor(worn, &skills, true).0)
    }

    /// The armour that the player wears, and how many things protect.
    pub fn players_protection(&self, holders: &Holders) -> Option<(f32, u8)> {
        let (skills, _) = self.fight_skills(PLAYER)?;
        Some(self.armor(holders.worn.forms(), &skills, true))
    }

    /// The armour of some things with these skills, and how many of them protect.
    pub fn armor(
        &self,
        worn: impl Iterator<Item = u32>,
        skills: &[f32; SKILLS],
        is_player: bool,
    ) -> (f32, u8) {
        // Their places among the skills.
        const HEAVY: usize = 5;
        const LIGHT: usize = 6;
        let rated = worn.filter_map(|form| {
            let item = self.item(form)?;
            match item.strength {
                Some(Strength::Armor(armor)) if armor > 0.0 => Some((armor, item.is_heavy?)),
                _ => None,
            }
        });
        rated.fold((0.0, 0), |(whole, pieces), (armor, is_heavy)| {
            let skill = skills[if is_heavy { HEAVY } else { LIGHT }];
            let armor = combat_rules::hit::armor(armor, skill, is_player, &self.fight);
            (whole + armor, pieces + 1)
        })
    }

    /// The armour that somebody wears.
    ///
    /// STAND-IN(#1321): they wear everything that they can, the later thing in the place of an
    /// earlier one.
    pub fn own_armor(&self, base: u32, skills: &[f32; SKILLS]) -> (f32, u8) {
        let mut worn = Worn::default();
        for stack in person::belongings(self, base).stacks() {
            let item = self.item(stack.form);
            if let Some(item) = item.filter(|item| item.kind == Kind::Armor) {
                worn.put_on(stack.form, item.places);
            }
        }
        self.armor(worn.forms(), skills, false)
    }

    /// Lets somebody who died just now be searched.
    pub fn lay_down(
        &mut self,
        commands: &mut Commands,
        entity: Entity,
        (reference, base): (u32, u32),
    ) {
        commands.entity(entity).insert(Usable);
        let lies = Lies {
            base,
            count: 1,
            owner: None,
        };
        self.placed.entry(reference).or_insert(lies);
    }

    pub fn fight_settings(&self) -> &combat_rules::Settings {
        &self.fight
    }

    /// The words of one of the settings that are known here.
    pub fn word(&self, name: &str) -> &str {
        let given = self.words.get(name).map(String::as_str);
        let stands_in = || WORDS.iter().find(|(known, _)| *known == name);
        // silent-ok: every name asked for is in the list, so nothing is ever missing.
        given.or_else(|| Some(stands_in()?.1)).unwrap_or_default()
    }

    pub fn tips(&self) -> &[String] {
        &self.tips
    }

    /// The level of the player, and the part of the way to the next one.
    pub fn level(&self) -> (u16, f32) {
        (self.growth.level, self.growth.level_progress())
    }

    /// What lies somewhere, from the start or since the player put it there.
    fn lies(&self, holders: &Holders, reference: u32) -> Option<Lies> {
        let placed = self.placed.get(&reference).copied();
        placed.or_else(|| holders.drops.lies(reference))
    }

    fn look(&self, form: u32) -> Option<&str> {
        self.looks.get(&form)?.0.as_deref()
    }

    fn bounds(&self, form: u32) -> Option<ExpectedModelBounds> {
        self.looks.get(&form)?.1
    }

    /// The lock that is still shut.
    fn lock(&self, holders: &Holders, reference: u32) -> Option<Lock> {
        let lock = self.locks.get(&reference)?;
        (!holders.unlocked.contains(&reference)).then_some(*lock)
    }

    /// What E does with a placed thing, and its name.
    fn prompt(&self, holders: &Holders, reference: u32) -> Option<(String, String)> {
        let lies = self.lies(holders, reference)?;
        if let Some(container) = self.containers.get(&lies.base) {
            if let Some(lock) = self.lock(holders, reference) {
                let name = format!("{}\n{}", container.name, self.word(lock.level_name()));
                return Some((self.word("sUnlock").to_owned(), name));
            }
            let action = if self.is_of_others(lies.owner) {
                "sStealFrom"
            } else {
                "sSearch"
            };
            return Some((self.word(action).to_owned(), container.name.clone()));
        }
        if self.people.contains_key(&lies.base) {
            let name = person::name(self, lies.base).to_owned();
            return Some((self.word("sSearch").to_owned(), name));
        }
        if let Some(bench) = self.benches.get(&lies.base) {
            return Some((self.word("sActivate").to_owned(), bench.name.clone()));
        }
        if let Some(name) = self.beds.get(&lies.base) {
            return Some((self.word("sFurnitureSleep").to_owned(), name.clone()));
        }
        if let Some(plant) = self.plants.get(&lies.base) {
            let action = plant.action.as_deref().unwrap_or(self.word("sHarvest"));
            let prompt = (action.to_owned(), plant.name.clone());
            return (!holders.picked.contains(&reference)).then_some(prompt);
        }
        let item = self.items.get(&lies.base)?;
        let action = if self.is_of_others(lies.owner) {
            "sSteal"
        } else {
            "sTake"
        };
        let action = self.word(action).to_owned();
        let name = match lies.count {
            1 => item.name.clone(),
            count => format!("{} ({count})", item.name),
        };
        // A thing without a name is none that the player should see.
        (!item.name.is_empty()).then_some((action, name))
    }
}

impl person::World for Things {
    fn person(&self, id: u32) -> Option<&Person> {
        self.people.get(&id)
    }

    fn outfit(&self, id: u32) -> Option<&[u32]> {
        self.outfits.get(&id).map(Vec::as_slice)
    }

    fn things(&self, id: u32) -> Option<LeveledList> {
        self.lists.get(&id).cloned()
    }

    fn people(&self, id: u32) -> Option<LeveledList> {
        self.people_lists.get(&id).cloned()
    }
}

pub fn decode(data: &[u8]) -> Result<ArchivedRecordData> {
    rkyv::from_bytes::<ArchivedRecordData, rkyv::rancor::Error>(data)
        .map_err(|error| eyre!("{error}"))
}

/// Words without the marks of the game's menus, as `<font color='#FF0000'>`.
fn plain(words: &str) -> String {
    let mut inside = false;
    let shown = words.chars().filter(|letter| {
        inside |= *letter == '<';
        let shown = !inside;
        inside &= *letter != '>';
        shown
    });
    shown.collect()
}

/// Opens locks with the keys of the player, or lets them be picked.
#[derive(SystemParam)]
pub struct Locks<'w> {
    things: Option<Res<'w, Things>>,
    holders: Option<ResMut<'w, Holders>>,
    picks: Option<ResMut<'w, Picks>>,
    notices: MessageWriter<'w, ObjectiveNotice>,
}

impl Locks<'_> {
    /// Whether it is known what each lock needs. Until then a locked door stays shut.
    pub fn are_known(&self) -> bool {
        self.things.is_some()
    }

    /// Whether a door or a container can be opened now. Uses the key and says what happened. Without
    /// the key the player can try a lockpick.
    pub fn open(&mut self, reference: u32) -> bool {
        let (Some(things), Some(holders)) = (&self.things, &mut self.holders) else {
            return true;
        };
        let Some(lock) = things.lock(holders, reference) else {
            return true;
        };
        let key = lock.key.filter(|key| holders.player.count(*key) > 0);
        if key.is_none()
            && [LOCKPICK, SKELETON_KEY].map(|pick| holders.player.count(pick)) != [0, 0]
            && let Some(picks) = &mut self.picks
            && picks.begin(reference, lock.level)
        {
            return false;
        }
        let words = match key {
            Some(key) => {
                holders.unlocked.insert(reference);
                // silent-ok: a key without a name is still the key.
                let name = things.item(key).map_or("", |item| &item.name);
                things.word("sOpenWithKey").replace("%s", name)
            }
            None if lock.level == u8::MAX => things.word("sImpossibleLock").to_owned(),
            None => things.word("sOutOfLockpicks").to_owned(),
        };
        self.notices.write(say(words));
        key.is_some()
    }
}

/// A line in the corner of the screen.
fn say(words: String) -> ObjectiveNotice {
    ObjectiveNotice::words(words)
}

fn receive(mut commands: Commands, reading: Res<Reading>) {
    let things = match reading.0.try_recv() {
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err(eyre!("reading them failed")),
        Ok(things) => things,
    };
    commands.remove_resource::<Reading>();
    match things {
        Ok(things) => {
            let (items, containers) = (things.items.len(), things.containers.len());
            let placed = things.placed.len();
            info!("{items} things and {containers} containers are known, {placed} are placed");
            commands.insert_resource(things);
        }
        Err(error) => warn!("nothing can be taken: {error:#}"),
    }
}

/// A new game begins with what the record of the player has.
fn begin(things: Res<Things>, mut holders: ResMut<Holders>) {
    for stack in things.start.stacks() {
        holders.player.add(stack.form, stack.count, None);
    }
}

impl Holders {
    /// Spells added by reading books, separate from the actor and race records.
    pub(crate) fn learned_spells(&self) -> impl Iterator<Item = u32> + '_ {
        self.learned.iter().copied()
    }

    /// What a holder has now. A container is filled the first time.
    fn of(&mut self, things: &Things, holder: u32) -> Option<&mut Inventory> {
        if holder == PLAYER_REFERENCE {
            return Some(&mut self.player);
        }
        let lies = things.placed.get(&holder)?;
        if !things.holds(lies.base) {
            return None;
        }
        let held = self.containers.entry(holder);
        Some(held.or_insert_with(|| things.fill(holder)))
    }
}

/// The player shot an arrow with this form.
#[derive(Message, Debug, Clone, Copy)]
pub struct ArrowShot(pub u32);

/// Takes away what the player shot, whoever it belongs to.
fn spend_arrows(
    mut shots: MessageReader<ArrowShot>,
    mut holders: ResMut<Holders>,
    mut moved: MessageWriter<PlayerMoved>,
) {
    let holders = &mut *holders;
    for ArrowShot(form) in shots.read() {
        let mut stacks = holders.player.stacks().iter();
        let Some(stack) = stacks.find(|stack| stack.form == *form).copied() else {
            continue;
        };
        holders.player.take(stack.form, 1, stack.owner);
        holders.worn.keep(&holders.player);
        let gone = ItemsMoved::between(Some(PLAYER_REFERENCE), None, stack.form, 1);
        moved.write(PlayerMoved(gone));
    }
}

/// STAND-IN(#563): the limit is that of the race. Effects, perks and stamina do not change it yet.
fn weigh(
    things: Res<Things>,
    holders: Res<Holders>,
    mut overloaded: ResMut<Overloaded>,
    mut notices: MessageWriter<ObjectiveNotice>,
) {
    let held = holders.player.weight(|form| things.weight(form));
    let too_much = things.carries().is_some_and(|limit| held > limit);
    if overloaded.set_if_neq(Overloaded(too_much)) && too_much {
        notices.write(say(things.word("sOverEncumbered").to_owned()));
    }
}

/// STAND-IN(#563): what scripts give to or take from people other than the player is only known to
/// the scripts.
///
/// Each message is taken out, so this can run wherever the things have to be counted right.
pub fn follow_scripts(
    things: Res<Things>,
    mut commands: Commands,
    mut holders: ResMut<Holders>,
    mut moved: ResMut<Messages<ScriptMoved>>,
    references: Query<(Entity, &FormId)>,
) {
    if moved.is_empty() {
        return;
    }
    for ScriptMoved(moved) in moved.drain() {
        // A script can also name a thing that lies somewhere.
        let lies = things.placed.get(&moved.item);
        let form = lies.map_or(moved.item, |lies| lies.base);
        // What a script gives away lies there no longer.
        if lies.is_some() && moved.from.is_none() && holders.taken.insert(moved.item) {
            let here = references.iter().filter(|(_, id)| id.0 == moved.item);
            for (entity, _) in here {
                commands.entity(entity).insert(Taken).remove::<Usable>();
            }
        }
        if let Some(from) = moved.from.and_then(|from| holders.of(&things, from)) {
            from.remove(form, moved.count);
        }
        if let Some(to) = moved.to.and_then(|to| holders.of(&things, to)) {
            to.add(form, moved.count, None);
        }
    }
}

/// Finds the usable ones among the references that came.
fn mark(
    mut commands: Commands,
    things: Res<Things>,
    holders: Res<Holders>,
    fresh: Query<(Entity, &FormId), Added<FormId>>,
    all: Query<(Entity, &FormId)>,
) {
    let mut mark = |(entity, id): (Entity, &FormId)| {
        if holders.taken.contains(&id.0) {
            commands.entity(entity).insert(Taken);
        } else if things.prompt(&holders, id.0).is_some() {
            commands.entity(entity).insert(Usable);
        }
    };
    if things.is_added() {
        all.iter().for_each(&mut mark);
    } else {
        fresh.iter().for_each(&mut mark);
    }
}

/// A thing that is no longer there. Its cell still counts it, so it stays as an entity.
#[derive(Component)]
struct Taken;

/// A model that comes later brings its shapes and shows itself.
fn keep_taken_away(
    mut commands: Commands,
    mut taken: Query<(Entity, &mut Visibility), With<Taken>>,
    children: Query<&Children>,
    solid: Query<(), (With<Collider>, Without<ColliderDisabled>)>,
) {
    for (entity, mut visibility) in &mut taken {
        visibility.set_if_neq(Visibility::Hidden);
        for part in std::iter::once(entity).chain(children.iter_descendants(entity)) {
            if solid.contains(part) {
                commands.entity(part).insert(ColliderDisabled);
            }
        }
    }
}

type UsableFields = (
    Entity,
    &'static FormId,
    &'static GlobalTransform,
    Option<&'static ExpectedModelBounds>,
);
type StillThere = (With<Usable>, Without<Taken>, Without<ScriptDisabled>);

/// STAND-IN(#563): a box around the dead, whose bodies say nothing of their size.
fn lying() -> Option<ExpectedModelBounds> {
    ExpectedModelBounds::new(Vec3::new(-60.0, -20.0, -60.0), Vec3::new(60.0, 40.0, 60.0))
}

/// Finds what the player looks at.
fn look(
    eyes: Eyes,
    usable: Query<UsableFields, StillThere>,
    (door, swing): (Option<Res<DoorTarget>>, Option<Res<SwingTarget>>),
    physics: ReadRapierContext,
    parents: Query<&ChildOf>,
    (things, holders): (Res<Things>, Res<Holders>),
    mut target: ResMut<ThingTarget>,
) {
    let looked_at = || {
        // A door comes first.
        if door.is_some_and(|door| door.door().is_some())
            || swing.is_some_and(|swing| swing.door().is_some())
        {
            return None;
        }
        let view = eyes.view()?;
        let (from, way) = (view.translation, view.forward().as_vec3());
        let near =
            |place: &GlobalTransform| place.translation().distance_squared(from) < NEAR * NEAR;
        let hits = usable
            .iter()
            .filter(|(_, _, place, _)| near(place))
            .filter_map(|(entity, id, place, bounds)| {
                let bounds = bounds.copied().or_else(lying)?;
                let distance = ray_hits_door(from, way, place, &bounds, REACH)?;
                Some((entity, id.0, distance))
            });
        let (entity, reference, distance) = hits.min_by(|a, b| a.2.total_cmp(&b.2))?;
        let filter = QueryFilter::default().groups(CollisionGroups::new(Group::ALL, GROUP_WORLD));
        let physics = physics.single().ok(); // silent-ok: without solid things nothing hides it.
        let hit = physics.and_then(|physics| physics.cast_ray(from, way, distance, true, filter));
        let own = |hit| hit == entity || parents.iter_ancestors(hit).any(|above| above == entity);
        if hit.is_some_and(|(hit, at)| at < distance - SLACK && !own(hit)) {
            return None;
        }
        let (action, name) = things.prompt(&holders, reference)?;
        Some(Looked {
            entity,
            reference,
            action,
            name,
        })
    };
    let looked_at = looked_at();
    target.set_if_neq(ThingTarget(looked_at));
}

#[allow(clippy::too_many_arguments)]
fn use_thing(
    mut commands: Commands,
    (keyboard, time): (Res<ButtonInput<KeyCode>>, Res<Time<Virtual>>),
    mut input: PlayerInput,
    target: Res<ThingTarget>,
    mut locks: Locks,
    (mut bag, mut pages): (ResMut<bag::Bag>, ResMut<pages::Pages>),
    (mut hear, mut moved): (MessageWriter<Hear>, MessageWriter<PlayerMoved>),
    (mut learns, mut sleeps): (MessageWriter<Learns>, MessageWriter<GoesToBed>),
    (mut offences, mut justice): (MessageWriter<Offence>, MessageWriter<Justice>),
) {
    let uses = keyboard.just_pressed(KeyCode::KeyE) && input.moves_player();
    let from_page = pages.bypass_change_detection().taken();
    if time.is_paused() || !uses && from_page.is_none() {
        return;
    }
    let Some(looked) = &target.0 else {
        return;
    };
    // Whoever looked elsewhere meanwhile takes nothing.
    if from_page.is_some_and(|reference| reference != looked.reference) {
        return;
    }
    let may_open = locks.open(looked.reference);
    let Locks {
        things: Some(things),
        holders: Some(holders),
        notices,
        ..
    } = &mut locks
    else {
        return;
    };
    let Some(lies) = things.lies(holders, looked.reference) else {
        return;
    };
    if things.holds(lies.base) {
        if !may_open {
            return;
        }
        holders.of(things, looked.reference);
        let container = things.containers.get(&lies.base);
        let closes = container.and_then(|container| container.closes);
        bag.open(looked.reference, looked.name.clone(), closes);
        input.take();
        let opens = container.and_then(|container| container.opens);
        hear.write_batch(opens.map(Hear::near));
        return;
    }
    if things.beds.contains_key(&lies.base) {
        if holders.crimes.sentence.is_some() {
            justice.write(Justice::Serve);
            return;
        }
        if lies
            .owner
            .is_some_and(|owner| owner != crate::vitals::PLAYER_BASE)
        {
            notices.write(say(things.word("sNoSleepInOwnedBed").to_owned()));
        } else {
            sleeps.write(GoesToBed);
        }
        return;
    }
    if things.benches.contains_key(&lies.base) {
        let list = things.makeable(lies.base, &holders.player);
        holders.containers.insert(looked.reference, list);
        bag.craft(looked.reference, looked.name.clone(), lies.base);
        input.take();
        return;
    }
    if from_page.is_none() {
        learns.write_batch(things.lesson(holders, lies.base));
    }
    if from_page.is_none() && pages.open(things, holders, lies.base, Some(looked.reference)) {
        input.take();
        return;
    }
    let (got, sound) = if let Some(plant) = things.plants.get(&lies.base) {
        if !holders.picked.insert(looked.reference) {
            return;
        }
        let lists = |id| things.lists.get(&id).cloned();
        let got = plant.pick(looked.reference, PLAYER_LEVEL, lists);
        (got, plant.sound)
    } else {
        if !holders.drops.pick_up(looked.reference) {
            holders.taken.insert(looked.reference);
        }
        commands
            .entity(looked.entity)
            .insert((Taken, Visibility::Hidden));
        let item = things.item(lies.base);
        let sound = item.and_then(|item| item.taken);
        (vec![(lies.base, lies.count)], sound)
    };
    hear.write_batch(sound.map(Hear::near));
    let owner = lies.owner.filter(|_| things.is_of_others(lies.owner));
    offences.write_batch(owner.map(|owner| things.theft(owner, &got)));
    for (form, count) in got {
        holders.player.add(form, count, owner);
        if let Some(item) = things.item(form) {
            let number = match count {
                1 => String::new(),
                count => format!(" ({count})"),
            };
            let added = things.word("sAddItemtoInventory");
            notices.write(say(format!("{}{number} {added}", item.name)));
        }
        moved.write(PlayerMoved(ItemsMoved::between(
            None,
            Some(PLAYER_REFERENCE),
            form,
            count,
        )));
        info!("took {count} x {form:08X}");
    }
}

#[cfg(test)]
mod tests;
