//! Saves the game and loads it again.
//!
//! A saved game holds only what differs from a new one. Each system says with
//! [`AppSavingExt::add_saved`] what of its own belongs in there; this module writes it all into one
//! file and gives it back. F5 and F9, the console and each way through a door use it.
//!
//! STAND-IN(#1321): people stand where their day has them and not where they stood. Other plugins
//! than those of the saved game may only come after them, because nothing renumbers the forms.

use crate::{
    config::EngineConfig,
    console::{AppConsoleExt, ConsoleCommand},
    conversation::Conversation,
    door_crossing::{DoorCrossing, player_destination, travel_through},
    doors::{DoorDestination, LoadDoor},
    objectives::ObjectiveNotice,
    physics::{CursorCapture, LookIntent},
    sun::{GameClock, is_frozen_run},
    things::Things,
    vitals::Vitals,
};
use bevy::prelude::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    mem,
    path::{Path, PathBuf},
    thread::JoinHandle,
};

const FORMAT: u32 = 1;
/// How many games the player's travels keep (`iAutoSaveCount`).
const AUTOMATIC: u32 = 3;
/// Seconds that a save waits for scripts to come to an end.
const PATIENCE: f32 = 3.0;
const EXTENSION: &str = "json";

/// Maps whose keys are no text, as lists of pairs.
pub mod pairs {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::{
        collections::{BTreeMap, HashMap},
        hash::{BuildHasher, Hash},
    };

    pub trait Pairs: FromIterator<(Self::Key, Self::Value)> {
        type Key;
        type Value;
        fn pairs(&self) -> impl Iterator<Item = (&Self::Key, &Self::Value)>;
    }

    impl<K: Eq + Hash, V, H: BuildHasher + Default> Pairs for HashMap<K, V, H> {
        type Key = K;
        type Value = V;
        fn pairs(&self) -> impl Iterator<Item = (&K, &V)> {
            self.iter()
        }
    }

    impl<K: Ord, V> Pairs for BTreeMap<K, V> {
        type Key = K;
        type Value = V;
        fn pairs(&self) -> impl Iterator<Item = (&K, &V)> {
            self.iter()
        }
    }

    pub fn serialize<M, S>(map: &M, serializer: S) -> Result<S::Ok, S::Error>
    where
        M: Pairs<Key: Serialize, Value: Serialize>,
        S: Serializer,
    {
        serializer.collect_seq(map.pairs())
    }

    pub fn deserialize<'de, M, D>(deserializer: D) -> Result<M, D::Error>
    where
        M: Pairs<Key: Deserialize<'de>, Value: Deserialize<'de>>,
        D: Deserializer<'de>,
    {
        let pairs = Vec::<(M::Key, M::Value)>::deserialize(deserializer)?;
        Ok(pairs.into_iter().collect())
    }
}

type Put = Box<dyn FnOnce(&mut World)>;
type Take = Box<dyn Fn(&mut World) -> Result<Value, String> + Send + Sync>;
type Read = Box<dyn Fn(Option<Value>) -> Result<Put, String> + Send + Sync>;

/// What one system keeps in a saved game.
struct Part {
    name: &'static str,
    take: Take,
    /// Reads what was saved, and changes nothing before all of it could be read.
    read: Read,
}

#[derive(Resource, Default)]
struct Parts {
    known: Vec<Part>,
    /// What the loaded game holds of systems that do not run now. It goes into the next one again.
    others: BTreeMap<String, Value>,
}

pub trait AppSavingExt {
    /// Keep something in saved games. A game without it gives the default of `T` back, as a new
    /// game would.
    fn add_saved<T>(
        &mut self,
        name: &'static str,
        take: fn(&mut World) -> T,
        put: fn(&mut World, T),
    ) -> &mut Self
    where
        T: Serialize + DeserializeOwned + Default + 'static;

    /// The same for something that cannot always be taken. Then the game is not saved, and the
    /// file from before stays.
    fn try_add_saved<T>(
        &mut self,
        name: &'static str,
        take: impl Fn(&mut World) -> Result<T, String> + Send + Sync + 'static,
        put: fn(&mut World, T),
    ) -> &mut Self
    where
        T: Serialize + DeserializeOwned + Default + 'static;
}

impl AppSavingExt for App {
    fn add_saved<T>(
        &mut self,
        name: &'static str,
        take: fn(&mut World) -> T,
        put: fn(&mut World, T),
    ) -> &mut Self
    where
        T: Serialize + DeserializeOwned + Default + 'static,
    {
        self.try_add_saved(name, move |world| Ok(take(world)), put)
    }

    fn try_add_saved<T>(
        &mut self,
        name: &'static str,
        take: impl Fn(&mut World) -> Result<T, String> + Send + Sync + 'static,
        put: fn(&mut World, T),
    ) -> &mut Self
    where
        T: Serialize + DeserializeOwned + Default + 'static,
    {
        let read = move |value: Option<Value>| -> Result<Put, String> {
            let value: T = match value {
                None => T::default(),
                Some(value) => serde_json::from_value(value).map_err(|error| error.to_string())?,
            };
            Ok(Box::new(move |world| put(world, value)))
        };
        let part = Part {
            name,
            take: Box::new(move |world| {
                let value =
                    serde_json::to_value(take(world)?).map_err(|error| error.to_string())?;
                // A number that is none can be written and not read. Better no game than a broken one.
                drop(read(Some(value.clone()))?);
                Ok(value)
            }),
            read: Box::new(read),
        };
        let mut parts = self.world_mut().get_resource_or_init::<Parts>();
        parts.known.push(part);
        self
    }
}

/// The file of a saved game.
#[derive(Serialize, Deserialize)]
struct SavedGame {
    format: u32,
    /// The plugins in their order. They decide about the numbers of all forms.
    plugins: Vec<String>,
    parts: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Slot {
    Quick,
    Automatic,
    Named(String),
    /// The game that was saved last, whatever its name.
    Newest,
}

/// What is to be saved or loaded as soon as that can be.
#[derive(Resource, Default)]
struct Wishes {
    save: Option<Slot>,
    /// Seconds that the save has waited.
    waited: f32,
    load: Option<Slot>,
    /// The way through a door that is under way belongs to a loaded game.
    arriving: bool,
}

/// Where the saved games are, and the one that is being written.
#[derive(Resource)]
struct Folder {
    path: PathBuf,
    writing: Option<JoinHandle<Result<(), String>>>,
}

impl Folder {
    /// Waits for the game that is being written.
    fn finish(&mut self) -> Result<(), String> {
        match self.writing.take().map(JoinHandle::join) {
            None => Ok(()),
            Some(Ok(result)) => result,
            Some(Err(_)) => Err("the thread that writes it ended early".to_owned()),
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name).with_extension(EXTENSION)
    }

    /// The automatic save that is missing or the oldest.
    fn next_automatic(&self) -> PathBuf {
        let files = (1..=AUTOMATIC).map(|number| self.file(&format!("autosave{number}")));
        // silent-ok: a file without a time counts as missing, so it is the next one.
        let age = |file: &PathBuf| fs::metadata(file).and_then(|data| data.modified()).ok();
        files
            .min_by_key(age)
            .unwrap_or_else(|| self.file("autosave1"))
    }

    fn of(&self, slot: &Slot) -> PathBuf {
        match slot {
            Slot::Quick => self.file("quicksave"),
            Slot::Automatic => self.next_automatic(),
            Slot::Named(name) => self.file(&format!("save-{name}")),
            // silent-ok: without any, the quick save is told to be missing.
            Slot::Newest => self.newest().unwrap_or_else(|| self.file("quicksave")),
        }
    }

    fn newest(&self) -> Option<PathBuf> {
        // silent-ok: without the folder nothing has been saved.
        let files = fs::read_dir(&self.path).ok()?.filter_map(Result::ok);
        let saves = files.filter_map(|file| {
            let path = file.path();
            let is_save = path.extension().is_some_and(|ending| ending == EXTENSION);
            // silent-ok: a file without a time cannot be the newest.
            let time = file.metadata().and_then(|data| data.modified()).ok()?;
            is_save.then_some((time, path))
        });
        saves.max().map(|(_, path)| path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        // The game can end right after it was saved.
        if let Err(error) = self.finish() {
            error!("the game is not saved: {error}");
        }
    }
}

/// Register after [`crate::things::ThingsPlugin`] and the systems that keep something.
pub struct SavingPlugin;

impl Plugin for SavingPlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>();
        // Pictures and measurements always begin anew.
        if !config.loads_world() || is_frozen_run(config) {
            return;
        }
        let in_background = config.runs_unseen();
        let given = std::env::var_os("MUDCRAB_SAVES").map(PathBuf::from);
        let Some(path) = given.or_else(|| Some(crate::settings::user_folder()?.join("saves")))
        else {
            warn!("the game cannot be saved: there is no folder for it");
            return;
        };
        app.insert_resource(Folder {
            path,
            writing: None,
        })
        .init_resource::<Wishes>()
        .add_message::<ObjectiveNotice>()
        .add_saved("clock", GameClock::kept, GameClock::give_back)
        .add_saved("player", take_player, put_player)
        .add_console_command(command("SaveGame", "save", "save the game", |name| {
            |wishes: &mut Wishes| wishes.save = Some(Slot::Named(name))
        }))
        .add_console_command(command("LoadGame", "load", "load a saved game", |name| {
            |wishes: &mut Wishes| wishes.load = Some(Slot::Named(name))
        }))
        .add_systems(Update, keys)
        .add_systems(Last, (report, carry_out.run_if(has_wish)).chain());
        // A game that runs without the player would push their own automatic saves out.
        if !in_background {
            app.add_systems(Update, save_after_travel);
        }
    }
}

fn command<W: FnOnce(&mut Wishes)>(
    name: &'static str,
    short: &'static str,
    help: &'static str,
    wish: impl Fn(String) -> W + Send + Sync + 'static,
) -> ConsoleCommand {
    let run = move |world: &mut World, args: &[&str]| {
        let name = args.join(" ");
        let plain = |letter: char| letter.is_alphanumeric() || matches!(letter, ' ' | '-' | '_');
        if name.is_empty() || name.chars().count() > 60 || !name.chars().all(plain) {
            return Err("give a name of letters, digits, spaces, - and _".to_owned());
        }
        let wishes = world.get_resource_mut::<Wishes>();
        wish(name)(&mut *wishes.ok_or("nothing can be saved in this run")?);
        Ok("as soon as the console is closed".to_owned())
    };
    ConsoleCommand::new(name, "<name>", help, run).with_short(short)
}

fn keys(
    keyboard: Res<ButtonInput<KeyCode>>,
    capture: Res<CursorCapture>,
    time: Res<Time<Virtual>>,
    mut wishes: ResMut<Wishes>,
) {
    if *capture != CursorCapture::Captured || time.is_paused() {
        return;
    }
    if keyboard.just_pressed(KeyCode::F5) {
        wishes.save = Some(Slot::Quick);
    }
    if keyboard.just_pressed(KeyCode::F9) {
        wishes.load = Some(Slot::Quick);
    }
}

/// Saves when the player has arrived behind a door (`bSaveOnTravel`).
fn save_after_travel(
    crossing: Option<Res<DoorCrossing>>,
    mut wishes: ResMut<Wishes>,
    mut before: Local<bool>,
) {
    let now = crossing.is_some_and(|crossing| crossing.is_active());
    if mem::replace(&mut *before, now) && !now && !mem::take(&mut wishes.arriving) {
        wishes.save.get_or_insert(Slot::Automatic);
    }
}

/// Loads the game that was saved last. Answers `false` if there is none.
pub fn forget_load(world: &mut World) {
    if let Some(mut wishes) = world.get_resource_mut::<Wishes>() {
        wishes.load = None;
    }
}

pub fn load_newest(world: &mut World) -> bool {
    let newest = world.get_resource_mut::<Folder>().and_then(|mut folder| {
        if let Err(error) = folder.finish() {
            warn!("the game before is not saved: {error}");
        }
        folder.newest()
    });
    let Some(mut wishes) = world.get_resource_mut::<Wishes>() else {
        return false;
    };
    if newest.is_some() {
        wishes.load = Some(Slot::Newest);
    }
    newest.is_some()
}

fn has_wish(wishes: Res<Wishes>) -> bool {
    wishes.save.is_some() || wishes.load.is_some()
}

/// Says when a game could not be written.
fn report(
    mut folder: ResMut<Folder>,
    things: Option<Res<Things>>,
    mut notices: MessageWriter<ObjectiveNotice>,
) {
    let ended = (folder.writing.as_ref()).is_some_and(JoinHandle::is_finished);
    if ended && let Err(error) = folder.finish() {
        error!("the game is not saved: {error}");
        notices.write(words(things.as_deref(), "sSaveFailed"));
    }
}

fn words(things: Option<&Things>, name: &str) -> ObjectiveNotice {
    ObjectiveNotice::words(things.map_or(name, |things| things.word(name)).to_owned())
}

fn say(world: &mut World, name: &str) {
    let notice = words(world.get_resource::<Things>(), name);
    world.write_message(notice);
}

/// Saves or loads, once nothing is in the way.
fn carry_out(world: &mut World) {
    // What the player holds comes with the things, a moment after the start.
    let ready = world.contains_resource::<Things>()
        && !world.resource::<Time<Virtual>>().is_paused()
        && !(world.get_resource::<DoorCrossing>()).is_some_and(DoorCrossing::is_active);
    if !ready {
        return;
    }
    let talks = (world.get_resource::<Conversation>())
        .is_some_and(|conversation| conversation.speaker().is_some());
    // The answer of the thread belongs to this game and can change it. It comes in a moment.
    let ends = (world.get_resource::<Conversation>()).is_some_and(Conversation::says_farewell);
    if ends && !talks {
        return;
    }
    if let Some(slot) = world.resource_mut::<Wishes>().load.take() {
        if talks {
            return say(world, "sCantQuickLoad");
        }
        // A save that still waits belongs to the game that ends now.
        let mut wishes = world.resource_mut::<Wishes>();
        (wishes.save, wishes.waited) = (None, 0.0);
        if let Err((notice, error)) = load(world, &slot) {
            warn!("the game is not loaded: {error}");
            say(world, notice);
        }
        return;
    }
    let is_dead = (world.get_resource::<Vitals>()).is_some_and(Vitals::player_is_dead);
    let seconds = world.resource::<Time<Real>>().delta_secs();
    let mut wishes = world.resource_mut::<Wishes>();
    let Some(slot) = wishes.save.clone() else {
        return;
    };
    if is_dead || talks {
        if slot != Slot::Automatic {
            (wishes.save, wishes.waited) = (None, 0.0);
            say(world, "sCantSaveNow");
        }
        return;
    }
    wishes.waited += seconds;
    let waited = wishes.waited;
    if crate::papyrus_plugin::scripts_have_unfinished_work(world) {
        if waited < PATIENCE {
            return;
        }
        warn!("a script still waits; the saved game does not know of it");
    }
    let mut wishes = world.resource_mut::<Wishes>();
    (wishes.save, wishes.waited) = (None, 0.0);
    match save(world, &slot) {
        Ok(()) => say(
            world,
            if slot == Slot::Automatic {
                "sAutoSaving"
            } else {
                "sQuickSaving"
            },
        ),
        Err(error) => {
            error!("the game is not saved: {error}");
            say(world, "sSaveFailed");
        }
    }
}

/// The names of the plugins of this game, in their order.
fn plugins(world: &World) -> Result<Vec<String>, String> {
    let config = world.resource::<EngineConfig>();
    let database = config.assets_dir().join("skyrim_world.db");
    let read = || -> color_eyre::Result<Vec<String>> {
        let tables = world_data::tables::open(&database)?;
        let mut plugins = tables.table("plugins")?.read("priority, name", |row| {
            Ok((row.get::<i64>(0)?, row.get::<&str>(1)?.to_owned()))
        })?;
        plugins.sort_unstable();
        Ok(plugins.into_iter().map(|(_, name)| name).collect())
    };
    read().map_err(|error| format!("the plugins are unknown: {error:#}"))
}

fn save(world: &mut World, slot: &Slot) -> Result<(), String> {
    let game = SavedGame {
        format: FORMAT,
        plugins: plugins(world)?,
        parts: collect(world)?,
    };
    let mut folder = world.resource_mut::<Folder>();
    // Two at once could write into the same file.
    folder.finish()?;
    let file = folder.of(slot);
    info!("saving the game as {}", file.display());
    let write = move || write(&file, &game);
    let thread = std::thread::Builder::new().name("save".into()).spawn(write);
    folder.writing = Some(thread.map_err(|error| error.to_string())?);
    Ok(())
}

/// What all systems have to keep.
fn collect(world: &mut World) -> Result<BTreeMap<String, Value>, String> {
    let parts = mem::take(&mut *world.resource_mut::<Parts>());
    let taken = (parts.known.iter())
        .map(|part| {
            let value = (part.take)(world).map_err(|error| format!("{}: {error}", part.name))?;
            Ok((part.name.to_owned(), value))
        })
        .collect::<Result<BTreeMap<_, _>, String>>();
    let mut all = parts.others.clone();
    world.insert_resource(parts);
    all.extend(taken?);
    Ok(all)
}

/// Writes beside the old file and then puts the new one in its place, so that one of them is always
/// whole.
fn write(file: &Path, game: &SavedGame) -> Result<(), String> {
    let write = || -> std::io::Result<()> {
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        let new = file.with_extension("new");
        let text = serde_json::to_vec(game)?;
        let mut target = fs::File::create(&new)?;
        std::io::Write::write_all(&mut target, &text)?;
        target.sync_all()?;
        drop(target);
        fs::rename(&new, file)
    };
    write().map_err(|error| format!("{}: {error}", file.display()))
}

/// Loads a game. An error comes with the name of the words for the player.
fn load(world: &mut World, slot: &Slot) -> Result<(), (&'static str, String)> {
    const CORRUPT: &str = "sSaveGameIsCorrupt";
    let mut folder = world.resource_mut::<Folder>();
    if let Err(error) = folder.finish() {
        warn!("the game before is not saved: {error}");
    }
    let file = folder.of(slot);
    let bytes = fs::read(&file).map_err(|error| {
        let missing = error.kind() == ErrorKind::NotFound;
        let notice = if missing {
            "sSaveNotAvailable"
        } else {
            CORRUPT
        };
        (notice, format!("{}: {error}", file.display()))
    })?;
    let game: SavedGame =
        serde_json::from_slice(&bytes).map_err(|error| (CORRUPT, error.to_string()))?;
    if game.format != FORMAT {
        let error = format!("its format is {} and not {FORMAT}", game.format);
        return Err((CORRUPT, error));
    }
    let plugins = plugins(world).map_err(|error| (CORRUPT, error))?;
    if !plugins.starts_with(&game.plugins) {
        let error = format!(
            "it was made with other plugins: {}",
            game.plugins.join(", ")
        );
        return Err((CORRUPT, error));
    }
    info!("loading the game {}", file.display());
    give_back(world, game.parts).map_err(|error| (CORRUPT, error))?;
    world.resource_mut::<Wishes>().arriving = true;
    Ok(())
}

/// Gives each system what it kept. An error leaves all of them as they are.
fn give_back(world: &mut World, mut saved: BTreeMap<String, Value>) -> Result<(), String> {
    let mut parts = world.resource_mut::<Parts>();
    let puts = (parts.known.iter())
        .map(|part| {
            // A part that the game lacks begins as in a new game.
            let value = saved.remove(part.name);
            (part.read)(value).map_err(|error| format!("{}: {error}", part.name))
        })
        .collect::<Result<Vec<_>, _>>()?;
    parts.others = saved;
    for put in puts {
        put(world);
    }
    Ok(())
}

/// Where the player stands and looks.
#[derive(Serialize, Deserialize)]
struct SavedPlayer {
    place: DoorDestination,
    pitch: f32,
}

fn take_player(world: &mut World) -> Option<SavedPlayer> {
    let place = player_destination(world).inspect_err(|error| {
        warn!("the saved game does not know where the player is: {error}");
    });
    // silent-ok: the line above says it.
    let place = place.ok()?;
    let pitch = world.get_resource::<LookIntent>()?.pitch;
    Some(SavedPlayer { place, pitch })
}

fn put_player(world: &mut World, saved: Option<SavedPlayer>) {
    let Some(saved) = saved else {
        return;
    };
    LookIntent::raise(world, saved.pitch);
    if let Err(error) = travel_through(world, LoadDoor::unplaced(saved.place, "")) {
        warn!("the player stays where they are: {error}");
    }
}

#[cfg(test)]
mod tests;
