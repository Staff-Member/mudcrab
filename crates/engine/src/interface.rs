//! Reads the movies of the game's interface and lets the main camera show them.

use crate::{config::EngineConfig, world::components::StreamingCamera};
use bevy::{ecs::system::SystemParam, input::mouse::MouseWheel, prelude::*, window::PrimaryWindow};
use color_eyre::eyre::{Result, eyre};
use crossbeam_channel::{Receiver, TryRecvError, bounded};
use game_files::files::{GameFiles, interface_key};
use std::sync::Arc;
use ui::{InterfacePlugin, Layer, Library, Rows, Screen, ShowsInterface, movie::raster::view};

/// The movies that the engine opens so far. What they need themselves comes with them.
const MOVIES: [&str; 14] = [
    HUD,
    CONVERSATION,
    INVENTORY,
    CONTAINER,
    LOCKPICKING,
    MAGIC,
    LEVEL_UP,
    SKILLS_MENU,
    JOURNAL,
    MAP,
    WAIT,
    MESSAGE,
    LOADING,
    START,
];
pub const HUD: &str = "hudmenu.swf";
pub const CONVERSATION: &str = "dialoguemenu.swf";
pub const INVENTORY: &str = "inventorymenu.swf";
pub const CONTAINER: &str = "containermenu.swf";
pub const LOCKPICKING: &str = "lockpickingmenu.swf";
pub const MAGIC: &str = "magicmenu.swf";
pub const LEVEL_UP: &str = "levelupmenu.swf";
pub const SKILLS_MENU: &str = "statsmenu.swf";
pub const JOURNAL: &str = "quest_journal.swf";
pub const MAP: &str = "map.swf";
pub const WAIT: &str = "sleepwaitmenu.swf";
pub const MESSAGE: &str = "messagebox.swf";
pub const LOADING: &str = "loadingmenu.swf";
pub const START: &str = "startmenu.swf";

/// The mouse over the menus.
#[derive(SystemParam)]
pub struct Pointer<'w, 's> {
    buttons: Option<Res<'w, ButtonInput<MouseButton>>>,
    wheel: MessageReader<'w, 's, MouseWheel>,
    windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    screen: Option<Res<'w, Screen>>,
}

impl Pointer<'_, '_> {
    /// By how many lines the wheel moves a list in this frame.
    pub fn turned(&mut self) -> isize {
        let turned: f32 = self.wheel.read().map(|turn| turn.y).sum();
        match turned {
            up if up > 0.0 => -1,
            down if down < 0.0 => 1,
            _ => 0,
        }
    }

    /// Whether the player has just clicked anywhere.
    pub fn clicks(&self) -> bool {
        let buttons = self.buttons.as_deref();
        buttons.is_some_and(|buttons| buttons.just_pressed(MouseButton::Left))
    }

    /// The row of a list that the player has just clicked on.
    pub fn clicked(&self, movie: &str, rows: &Rows) -> Option<usize> {
        self.clicked_on(movie, |layer, at| rows.at(layer, at))
    }

    /// What `find` finds at the place on the stage that the player has just clicked on.
    pub fn clicked_on(
        &self,
        movie: &str,
        find: impl FnOnce(&Layer, [f32; 2]) -> Option<usize>,
    ) -> Option<usize> {
        if !self.clicks() {
            return None;
        }
        let at = self.place(movie)?;
        find(self.screen.as_deref()?.layer(movie)?, at)
    }

    /// Where the mouse is on the stage of a movie. `None` outside the window.
    pub fn place(&self, movie: &str) -> Option<[f32; 2]> {
        let layer = self.screen.as_deref()?.layer(movie)?;
        let window = self.windows.iter().next()?;
        let cursor = window.physical_cursor_position()?;
        let size = window.physical_size().to_array().map(|side| side as usize);
        let stage = view(layer.player().movie().stage, size).back()?;
        Some(stage.apply(cursor.to_array()))
    }
}

/// The movies can be opened from now on. What was to be shown before has to be drawn again.
#[derive(Resource)]
pub struct MoviesAreHere;

type Movies = Result<(Library, Vec<String>)>;

#[derive(Resource)]
struct Reading(Receiver<Movies>);

pub struct GameInterfacePlugin;

impl Plugin for GameInterfacePlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>().clone();
        let (answer, reading) = bounded(1);
        let started = std::thread::Builder::new()
            .name("interface".into())
            .spawn(move || answer.send(read(&config)).is_ok());
        if let Err(error) = started {
            warn!("the game's interface is not shown: {error}");
            return;
        }
        app.insert_resource(Reading(reading))
            .add_plugins(InterfacePlugin)
            .add_systems(Update, (take_movies, show_on_camera));
    }
}

fn read(config: &EngineConfig) -> Movies {
    let sources = crate::game_textures::sources(config)?;
    let sources = sources.ok_or_else(|| eyre!("the pack does not name the game's archives"))?;
    let files = GameFiles::open(&sources, &["interface"], interface_key)?;
    Ok(Library::load(&MOVIES, |name| {
        let file = files.read(&format!("interface/{name}"));
        let file = file.ok_or_else(|| format!("no archive has interface/{name}"))?;
        file.map_err(|error| format!("{error:#}"))
    }))
}

fn take_movies(mut commands: Commands, reading: Option<Res<Reading>>, mut screen: ResMut<Screen>) {
    let movies = match reading.map(|reading| reading.0.try_recv()) {
        Some(Ok(movies)) => movies,
        Some(Err(TryRecvError::Disconnected)) => Err(eyre!("the thread that reads it has stopped")),
        Some(Err(TryRecvError::Empty)) | None => return,
    };
    commands.remove_resource::<Reading>();
    match movies {
        Ok((library, problems)) => {
            for problem in problems {
                warn!("a part of the game's interface is missing: {problem}");
            }
            screen.set_library(Arc::new(library));
            commands.insert_resource(MoviesAreHere);
        }
        Err(error) => warn!("the game's interface is not shown: {error:#}"),
    }
}

/// The camera of the player, until it has the mark.
type Unmarked = (
    With<StreamingCamera>,
    With<Camera3d>,
    Without<ShowsInterface>,
);

/// Gives the mark to the camera of the player, which is made anew with some settings.
fn show_on_camera(mut commands: Commands, cameras: Query<Entity, Unmarked>) {
    for camera in &cameras {
        commands.entity(camera).insert(ShowsInterface);
    }
}
