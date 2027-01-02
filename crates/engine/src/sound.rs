//! Sound: one place plays everything that is heard.
//!
//! Others say what sounds: [`Hear`] plays a sound once. What goes on sounding, such as rain, the
//! wind of a region, the hum of a room and the sounds that are placed in the world, is worked out
//! here from the records (`ambience.rs`).
//!
//! The files are read from the game's archives on a thread of their own. A sound that is nowhere
//! near is never started, so a world full of them costs nothing.
//!
//! STAND-IN(#891): echoes of rooms and the turns of a sound's output over several
//! speakers are not done.

mod ambience;
mod ground;
mod music;
mod steps;
mod voices;
mod xwma;

use crate::{config::EngineConfig, sun::is_frozen_run, world::components::StreamingCamera};
use ambience::{Ambience, Library};
use bevy::{
    audio::{PlaybackMode, SpatialScale, Volume},
    prelude::*,
};
use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded, unbounded};
use game_files::{files::GameFiles, sounds::Output};
use std::{
    collections::{HashMap, HashSet},
    hash::{BuildHasher, Hasher, RandomState},
    sync::Arc,
};
pub use voices::{Says, Sentence, Spoke};

/// Sounds at once, and the same sound at once.
const MOST: usize = 64;
const MOST_SAME: usize = 6;
/// A sound that could not start within this many seconds of its moment is not played any more.
const LATE: f32 = 0.3;
/// Seconds in which a lasting sound comes and goes.
const FADE: f32 = 1.5;
/// Bytes of sound files that stay in memory while nothing plays them.
const KEPT: usize = 64 * 1024 * 1024;
/// Distances in the world as the ears get them. They only tell left from right by them, and for
/// that every place has to be nearer than 1.
const NEAR: f32 = 1.0e-5;
/// Units between the ears.
const EARS: f32 = 14.0;

/// Plays a sound once.
#[derive(Message, Debug, Clone, Copy)]
pub struct Hear {
    /// The form ID of a `SNDR` or a `SOUN`.
    pub sound: u32,
    /// Where it is in the world. `None` is at the player.
    pub at: Option<Vec3>,
    /// From 0 to 1, on top of its own loudness.
    pub loudness: f32,
}

impl Hear {
    /// A sound of what the player does, in full.
    pub fn near(sound: u32) -> Self {
        Self {
            sound,
            at: None,
            loudness: 1.0,
        }
    }

    /// A sound in full at a place in the world.
    pub fn from(sound: u32, place: Vec3) -> Self {
        Self {
            at: Some(place),
            ..Self::near(sound)
        }
    }
}

/// Plays a sound once by the name of its record, as the models of the game name it.
#[derive(Message, Debug, Clone)]
pub struct HearNamed {
    sound: String,
    at: Vec3,
}

impl HearNamed {
    pub fn new(sound: &str, at: Vec3) -> Self {
        Self {
            sound: sound.to_owned(),
            at,
        }
    }
}

/// What is heard as long as it is asked for.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Lasting {
    source: Source,
    sound: u32,
    at: Option<Vec3>,
    loudness: f32,
}

/// Who asks for a lasting sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    Weather(u32),
    Region(u32),
    Room(u32),
    /// A placed reference.
    Placed(u32),
}

/// A sound that plays.
#[derive(Component, Debug)]
struct Voice {
    sound: u32,
    /// The one that asked for it, if it lasts.
    source: Option<Source>,
    at: Option<Vec3>,
    output: Output,
    /// Its own loudness, and the one that it is asked for with.
    loudness: f32,
    asked: f32,
    /// How far it has come, from 0 to 1, and whether it goes.
    fade: f32,
    ends: bool,
}

impl Voice {
    fn heard(&self, ears: Vec3) -> f32 {
        let distance = self.at.map_or(0.0, |at| at.distance(ears));
        self.loudness * self.asked * self.fade * self.output.loudness(distance)
    }
}

/// A file that is asked for, and what it holds.
type Loaded = (String, Option<Arc<[u8]>>);

/// The thread that reads files, and what it has read.
#[derive(Resource)]
struct Files {
    ask: Sender<String>,
    answers: Receiver<Loaded>,
    asked: HashSet<String>,
    /// `None` for a file that no archive has.
    known: HashMap<String, Option<Handle<AudioSource>>>,
    bytes: usize,
}

impl Files {
    /// Forgets the files once there are too many. What plays holds its file itself. This comes
    /// before new ones are taken in, so that each is there for at least one frame: a file that is
    /// too large on its own would never be heard otherwise.
    fn make_room(&mut self) {
        if self.bytes > KEPT {
            self.known.clear();
            self.bytes = 0;
        }
    }

    fn start(files: Arc<GameFiles>) -> std::io::Result<Self> {
        let (ask, asked) = unbounded::<String>();
        let (answer, answers) = unbounded();
        std::thread::Builder::new()
            .name("sound files".into())
            .spawn(move || {
                while let Ok(key) = asked.recv() {
                    let read = match files.read(&key) {
                        Some(Ok(bytes)) if key.ends_with(".fuz") => Some(voices::unpack(&bytes)),
                        read => read,
                    };
                    let bytes = match read {
                        Some(Ok(bytes)) => Some(Arc::from(bytes)),
                        Some(Err(error)) => {
                            warn!("a sound is not heard: {error:#}");
                            None
                        }
                        None => {
                            debug!("the game has no sound {key}");
                            None
                        }
                    };
                    if answer.send((key, bytes)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            ask,
            answers,
            asked: HashSet::new(),
            known: HashMap::new(),
            bytes: 0,
        })
    }

    /// The file, when it is there. `Some(None)` when there is none.
    fn get(&mut self, key: &str) -> Option<Option<Handle<AudioSource>>> {
        if let Some(known) = self.known.get(key) {
            return Some(known.clone());
        }
        if self.asked.insert(key.to_owned()) && self.ask.send(key.to_owned()).is_err() {
            // The thread is gone, and so is the sound.
            return Some(None);
        }
        None
    }
}

/// Sounds that wait for their file, with the seconds they have waited and the file.
#[derive(Resource, Default)]
struct Waiting(Vec<(Hear, f32, String)>);

/// What should sound now. `ambience.rs` fills it.
#[derive(Resource, Default)]
struct Wanted(Vec<Lasting>);

/// What the game's files say, as soon as they are read.
#[derive(Resource)]
struct Reading(Receiver<color_eyre::Result<(Library, GameFiles)>>);

pub struct SoundPlugin;

impl Plugin for SoundPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<Hear>()
            .add_message::<HearNamed>()
            .add_message::<Spoke>()
            .add_message::<Says>();
        let config = app.world().resource::<EngineConfig>();
        // Pictures, measurements and runs that nobody sees are silent.
        let wanted = std::env::var_os("MUDCRAB_SOUND").is_some();
        if !config.loads_world() || (!wanted && (is_frozen_run(config) || config.is_unseen())) {
            return;
        }
        let config = config.clone();
        let (answer, reading) = bounded(1);
        let started = std::thread::Builder::new()
            .name("sounds".into())
            .spawn(move || answer.send(Library::read(&config)).is_ok());
        if let Err(error) = started {
            warn!("there is no sound: {error}");
            return;
        }
        app.insert_resource(Reading(reading))
            .init_resource::<Waiting>()
            .init_resource::<Wanted>()
            .init_resource::<voices::Speech>()
            .init_resource::<Ambience>()
            .add_systems(Update, receive.run_if(resource_exists::<Reading>))
            .add_systems(
                Update,
                (
                    give_ears,
                    (
                        by_name,
                        ambience::listen,
                        ambience::listen_to_doors,
                        steps::listen_to_actors.after(crate::actor_behavior::ActorsMove),
                        steps::listen_to_player,
                    ),
                    start,
                    voices::talk,
                    last,
                    mix,
                    music::play.run_if(resource_exists::<music::Player>),
                )
                    .chain()
                    .run_if(resource_exists::<Library>)
                    .after(receive),
            );
    }
}

fn receive(mut commands: Commands, reading: Res<Reading>) {
    let read = match reading.0.try_recv() {
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err(color_eyre::eyre::eyre!("reading them failed")),
        Ok(read) => read,
    };
    commands.remove_resource::<Reading>();
    let started = read.and_then(|(library, files)| {
        let files = Arc::new(files);
        Ok((library, Files::start(files.clone())?, files))
    });
    match started {
        Ok((library, files, all)) => {
            info!("{library}");
            match music::Player::start(all) {
                Ok(player) => commands.insert_resource(player),
                Err(error) => warn!("there is no music: {error}"),
            }
            commands.insert_resource(library);
            commands.insert_resource(files);
        }
        Err(error) => warn!("there is no sound: {error:#}"),
    }
}

fn give_ears(
    mut commands: Commands,
    cameras: Query<Entity, (With<StreamingCamera>, Without<SpatialListener>)>,
) {
    for camera in &cameras {
        commands.entity(camera).insert(SpatialListener::new(EARS));
    }
}

fn by_name(
    library: Res<Library>,
    mut named: MessageReader<HearNamed>,
    mut hear: MessageWriter<Hear>,
) {
    for wanted in named.read() {
        let Some(sound) = library.sounds.named(&wanted.sound) else {
            debug!("the game has no sound {}", wanted.sound);
            continue;
        };
        hear.write(Hear {
            sound,
            at: Some(wanted.at),
            loudness: 1.0,
        });
    }
}

/// At least 0 and below 1.
fn roll() -> f32 {
    let bits = RandomState::new().build_hasher().finish();
    f32::from(u16::try_from(bits >> 48).unwrap_or(0)) / 65_536.0
}

/// From -1 to 1.
fn swing() -> f32 {
    2.0 * roll() - 1.0
}

/// One of a sound's files.
fn pick(files: &[String]) -> Option<&String> {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "a sound has a few files"
    )]
    let number = (roll() * files.len() as f32) as usize;
    files.get(number)
}

/// The place of a sound. One at the player needs none.
fn stand(at: Option<Vec3>) -> Transform {
    at.map_or(Transform::IDENTITY, Transform::from_translation)
}

/// Lets a sound play, silent at first: `mix` gives it its loudness in the same frame.
fn speak(
    commands: &mut Commands,
    library: &Library,
    file: Handle<AudioSource>,
    hear: Hear,
    source: Option<Source>,
) {
    let Some(sound) = library.sounds.sound(hear.sound) else {
        return;
    };
    let quieter = sound.quieter_range * swing();
    let percent = f32::from(sound.shift) + f32::from(sound.shift_range) * swing();
    let output = library.sounds.output(sound);
    let voice = Voice {
        sound: hear.sound,
        source,
        at: hear.at,
        output,
        loudness: library.sounds.loudness(sound) * 10.0_f32.powf(-quieter / 20.0),
        asked: hear.loudness,
        fade: if source.is_some() { 0.0 } else { 1.0 },
        ends: false,
    };
    let settings = PlaybackSettings {
        mode: if source.is_some() {
            PlaybackMode::Loop
        } else {
            PlaybackMode::Despawn
        },
        volume: Volume::Linear(0.0),
        speed: (1.0 + percent / 100.0).clamp(0.25, 4.0),
        spatial: output.reach.is_some() && hear.at.is_some(),
        spatial_scale: Some(SpatialScale::new(NEAR)),
        ..PlaybackSettings::ONCE
    };
    commands.spawn((
        Name::new("Sound"),
        voice,
        AudioPlayer::new(file),
        settings,
        stand(hear.at),
    ));
}

/// Starts the sounds of the moment.
#[allow(clippy::too_many_arguments)]
fn start(
    mut commands: Commands,
    mut heard: MessageReader<Hear>,
    mut waiting: ResMut<Waiting>,
    mut files: ResMut<Files>,
    mut sources: ResMut<Assets<AudioSource>>,
    library: Res<Library>,
    time: Res<Time<Real>>,
    ears: Query<&GlobalTransform, With<StreamingCamera>>,
    voices: Query<&Voice>,
    surroundings: ambience::Surroundings,
) {
    files.make_room();
    while let Ok((key, bytes)) = files.answers.try_recv() {
        files.asked.remove(&key);
        files.bytes += bytes.as_ref().map_or(0, |bytes| bytes.len());
        let handle = bytes.map(|bytes| sources.add(AudioSource { bytes }));
        files.known.insert(key, handle);
    }
    let Ok(ears) = ears.single().map(GlobalTransform::translation) else {
        return;
    };
    for hear in heard.read() {
        let Some(sound) = library.sounds.sound(hear.sound) else {
            continue;
        };
        if !sound.may_play(|function| surroundings.value(function)) {
            continue;
        }
        let distance = hear.at.map_or(0.0, |at| at.distance(ears));
        if library.sounds.output(sound).loudness(distance) <= 0.0 {
            continue;
        }
        if let Some(file) = pick(&sound.files) {
            waiting.0.push((*hear, 0.0, file.clone()));
        }
    }
    let (mut all, mut same) = (0, HashMap::<u32, usize>::new());
    for voice in voices.iter().filter(|voice| voice.source.is_none()) {
        all += 1;
        *same.entry(voice.sound).or_default() += 1;
    }
    let seconds = time.delta_secs();
    waiting.0.retain_mut(|(hear, waited, file)| {
        let Some(file) = files.get(file) else {
            *waited += seconds;
            return *waited < LATE;
        };
        let same = same.entry(hear.sound).or_default();
        if let Some(file) = file
            && all < MOST
            && *same < MOST_SAME
        {
            (all, *same) = (all + 1, *same + 1);
            speak(&mut commands, &library, file, *hear, None);
        }
        false
    });
}

/// Starts and ends what lasts.
fn last(
    mut commands: Commands,
    wanted: Res<Wanted>,
    library: Res<Library>,
    mut files: ResMut<Files>,
    mut voices: Query<(&mut Voice, &mut Transform)>,
) {
    let mut sounding = HashSet::new();
    for (mut voice, mut transform) in &mut voices {
        let Some(source) = voice.source else {
            continue;
        };
        let now = wanted.0.iter().find(|wanted| {
            (wanted.source, wanted.sound) == (source, voice.sound) && wanted.loudness > 0.0
        });
        voice.ends = now.is_none();
        if let Some(now) = now {
            voice.asked = now.loudness;
            // The middle of the world may have moved.
            voice.at = now.at;
            transform.set_if_neq(stand(now.at));
        }
        sounding.insert((source, voice.sound));
    }
    for lasting in &wanted.0 {
        if lasting.loudness <= 0.0 || sounding.contains(&(lasting.source, lasting.sound)) {
            continue;
        }
        let Some(sound) = library.sounds.sound(lasting.sound) else {
            continue;
        };
        // A lasting sound has one file. The first of several keeps it the same while it loads.
        let Some(Some(file)) = sound.files.first().and_then(|file| files.get(file)) else {
            continue;
        };
        let hear = Hear {
            sound: lasting.sound,
            at: lasting.at,
            loudness: lasting.loudness,
        };
        speak(&mut commands, &library, file, hear, Some(lasting.source));
        // It is there from the next frame on. A second wish for it in this one starts no other.
        sounding.insert((lasting.source, lasting.sound));
    }
}

/// Gives every sound the loudness that it has at the player.
fn mix(
    mut commands: Commands,
    time: Res<Time<Real>>,
    ears: Query<&GlobalTransform, With<StreamingCamera>>,
    mut voices: Query<(
        Entity,
        &mut Voice,
        Option<&mut AudioSink>,
        Option<&mut SpatialAudioSink>,
    )>,
) {
    let Ok(ears) = ears.single().map(GlobalTransform::translation) else {
        return;
    };
    let step = time.delta_secs() / FADE;
    for (entity, mut voice, flat, placed) in &mut voices {
        if voice.source.is_some() {
            // Only what the card already plays moves on.
            if flat.is_some() || placed.is_some() {
                let step = if voice.ends { -step } else { step };
                voice.fade = (voice.fade + step).clamp(0.0, 1.0);
            }
            if voice.ends && voice.fade <= 0.0 {
                commands.entity(entity).despawn();
                continue;
            }
        }
        let volume = Volume::Linear(voice.heard(ears));
        if let Some(mut sink) = flat {
            sink.set_volume(volume);
        }
        if let Some(mut sink) = placed {
            sink.set_volume(volume);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_voice_is_as_loud_as_its_distance_lets_it() {
        let voice = Voice {
            sound: 1,
            source: None,
            at: Some(Vec3::new(300.0, 0.0, 0.0)),
            output: Output {
                reach: Some((100.0, 500.0)),
                curve: [100, 50, 20, 5, 0],
            },
            loudness: 0.5,
            asked: 1.0,
            fade: 1.0,
            ends: false,
        };
        assert!((voice.heard(Vec3::ZERO) - 0.1).abs() < 1e-6);
        assert_eq!(voice.heard(Vec3::new(-900.0, 0.0, 0.0)), 0.0);
        let near = Voice { at: None, ..voice };
        assert_eq!(near.heard(Vec3::new(-900.0, 0.0, 0.0)), 0.5);
    }

    #[test]
    fn files_are_forgotten_only_when_there_are_too_many() {
        let mut files = Files {
            ask: unbounded().0,
            answers: unbounded().1,
            asked: HashSet::new(),
            known: HashMap::from([("a".to_owned(), None)]),
            bytes: KEPT,
        };
        files.make_room();
        assert_eq!((files.known.len(), files.bytes), (1, KEPT));
        files.bytes += 1;
        files.make_room();
        assert_eq!((files.known.len(), files.bytes), (0, 0));
    }

    #[test]
    fn one_of_the_files_is_picked() {
        let files = ["a", "b", "c"].map(str::to_owned);
        let mut seen = HashSet::new();
        for _ in 0..200 {
            seen.insert(pick(&files).unwrap().clone());
        }
        assert_eq!(seen.len(), 3);
        assert_eq!(pick(&[]), None);
    }
}
