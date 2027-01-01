//! Reads the movies of the game's interface and lets the main camera show them.

use crate::{config::EngineConfig, world::components::StreamingCamera};
use bevy::prelude::*;
use color_eyre::eyre::{Result, eyre};
use crossbeam_channel::{Receiver, bounded};
use game_files::files::{GameFiles, interface_key};
use std::sync::Arc;
use ui::{InterfacePlugin, Library, Screen, ShowsInterface};

/// The movies that the engine opens so far. What they need themselves comes with them.
const MOVIES: [&str; 2] = [crate::hud::MOVIE, crate::conversation::MOVIE];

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
            .spawn(move || answer.send(read(&config)));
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
    let files = GameFiles::open(&sources, interface_key)?;
    Ok(Library::load(&MOVIES, |name| {
        let file = files.read(&format!("interface/{name}"));
        let file = file.ok_or_else(|| format!("no archive has interface/{name}"))?;
        file.map_err(|error| format!("{error:#}"))
    }))
}

fn take_movies(mut commands: Commands, reading: Option<Res<Reading>>, mut screen: ResMut<Screen>) {
    let Some(movies) = reading.and_then(|reading| reading.0.try_recv().ok()) else {
        return;
    };
    commands.remove_resource::<Reading>();
    match movies {
        Ok((library, problems)) => {
            for problem in problems {
                warn!("a part of the game's interface is missing: {problem}");
            }
            screen.set_library(Arc::new(library));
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
