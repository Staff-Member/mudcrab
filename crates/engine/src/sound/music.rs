//! Music: the pieces of a fight, or of the place where the player is, one after another.
//!
//! STAND-IN(#891): a cell's own music comes before that of its region, and that before the world's;
//! the music of locations, and that of bosses, discoveries and scripts, is not played. What a
//! palette does with its short pieces is not known either: here they follow one another.

use super::{
    ambience::{Library, value_of},
    roll,
};
use crate::{
    capture_frame::absolute_creation_position,
    config::EngineConfig,
    fight::Foe,
    streaming::{ActiveSpace, RenderOrigin},
    sun::GameClock,
    weather::Airing,
    world::components::StreamingCamera,
};
use bevy::{audio::Volume, prelude::*};
use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use game_files::{
    files::GameFiles,
    music::{Piece, file_names},
};
use std::sync::Arc;

/// Seconds between two looks at where the player is.
const LOOK: f32 = 1.0;
/// Seconds that a place has to last before its music starts. Who only passes a border keeps theirs.
const SETTLE: f32 = 3.0;
/// The list of fights, which the default objects of the game name as `BTMS`.
const FIGHT: u32 = 0x0003_418E;
/// The question of the pieces of fights, whether the foe has the keyword of dragons.
/// STAND-IN(#1321): no dragon fights yet.
const FIGHTS_A_DRAGON: u16 = 707;
/// The fade of a list that names none.
const FADE: f32 = 2.0;

/// The thread that unpacks pieces.
#[derive(Resource)]
pub(super) struct Player {
    ask: Sender<String>,
    answers: Receiver<(String, Option<Arc<[u8]>>)>,
    look: f32,
    /// The list that plays, and the one of the place where the player has been for some seconds.
    plays: Option<u32>,
    place: (Option<u32>, f32),
    /// The piece that is being unpacked.
    unpacks: Option<String>,
    /// Seconds of silence that are left.
    silence: f32,
    last: Option<u32>,
    /// The last piece out of a palette. The list goes on after the palette itself.
    last_in_palette: Option<u32>,
    /// The short pieces of a palette and the seconds that are left for them.
    palette: Option<(Vec<u32>, f32)>,
    /// Nothing more comes until the place changes.
    done: bool,
}

/// A piece that plays.
#[derive(Component, Debug)]
pub(super) struct Playing {
    loudness: f32,
    /// How loud it still is, from 1 to 0, and how much of that it loses in a second.
    left: f32,
    goes: f32,
}

impl Player {
    pub fn start(files: Arc<GameFiles>) -> std::io::Result<Self> {
        let (ask, asked) = unbounded::<String>();
        let (answer, answers) = unbounded();
        std::thread::Builder::new()
            .name("music".into())
            .spawn(move || {
                while let Ok(key) = asked.recv() {
                    let file = file_names(&key)
                        .iter()
                        .find_map(|name| files.read(name))
                        .map(|file| file.and_then(super::xwma::to_wave));
                    let music = match file {
                        Some(Ok(music)) => Some(Arc::from(music)),
                        Some(Err(error)) => {
                            warn!("the music {key} is not heard: {error:#}");
                            None
                        }
                        None => {
                            debug!("the game has no music {key}");
                            None
                        }
                    };
                    if answer.send((key, music)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            ask,
            answers,
            look: LOOK,
            plays: None,
            place: (None, SETTLE),
            unpacks: None,
            silence: 0.0,
            last: None,
            last_in_palette: None,
            palette: None,
            done: false,
        })
    }

    /// Goes over to another list, or to none.
    fn change(&mut self, list: Option<u32>) {
        self.plays = list;
        self.unpacks = None;
        self.silence = 0.0;
        self.last = None;
        self.last_in_palette = None;
        self.palette = None;
        self.done = false;
    }

    /// What comes next out of some pieces: in their order, or by chance but not twice in a row.
    fn next(&self, pieces: &[u32], in_order: bool) -> Option<u32> {
        let played = if self.palette.is_some() {
            self.last_in_palette
        } else {
            self.last
        };
        let last = pieces.iter().position(|piece| Some(*piece) == played);
        if in_order {
            let next = last.map_or(0, |last| (last + 1) % pieces.len());
            return pieces.get(next).copied();
        }
        let others: Vec<u32> = pieces
            .iter()
            .copied()
            .filter(|piece| Some(*piece) != played)
            .collect();
        let from = if others.is_empty() { pieces } else { &others };
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "a list has a few pieces"
        )]
        let number = (roll() * from.len() as f32) as usize;
        from.get(number).copied()
    }
}

/// What decides which music plays.
type Surroundings<'w> = (
    Option<Res<'w, GameClock>>,
    Option<Res<'w, Airing>>,
    Option<Res<'w, ActiveSpace>>,
    Option<Res<'w, RenderOrigin>>,
    Res<'w, EngineConfig>,
    Option<Res<'w, Foe>>,
);

/// Plays the music of the place.
#[allow(clippy::too_many_arguments)]
pub(super) fn play(
    mut commands: Commands,
    mut player: ResMut<Player>,
    mut sources: ResMut<Assets<AudioSource>>,
    library: Res<Library>,
    time: Res<Time<Real>>,
    (clock, airing, space, origin, config, foe): Surroundings,
    ears: Query<&GlobalTransform, With<StreamingCamera>>,
    mut playing: Query<(Entity, &mut Playing, Option<&mut AudioSink>)>,
) {
    let player = &mut *player;
    let seconds = time.delta_secs();
    for (entity, mut piece, sink) in &mut playing {
        piece.left = (piece.left - piece.goes * seconds).max(0.0);
        if piece.left <= 0.0 {
            commands.entity(entity).despawn();
        } else if let Some(mut sink) = sink {
            sink.set_volume(Volume::Linear(piece.loudness * piece.left));
        }
    }

    player.look += seconds;
    if player.look >= LOOK
        && let (Some(space), Some(origin), Ok(ears)) = (&space, &origin, ears.single())
    {
        player.look = 0.0;
        let here = absolute_creation_position(ears.translation(), origin.0);
        let world = space.exterior_worldspace(config.worldspace_id());
        let (music, seconds) = match foe.is_some_and(|foe| foe.is_there()) {
            // A fight does not wait.
            true => (Some(FIGHT), SETTLE),
            false => (library.music_at(space.interior_cell(), world, here), 0.0),
        };
        if music != player.place.0 {
            player.place = (music, seconds);
        }
    }
    player.place.1 += seconds;
    if player.place.0 != player.plays && player.place.1 >= SETTLE {
        let next = player.place.0;
        let lists = [player.plays, next].map(|list| library.music.playlist(list?));
        let abrupt = lists[1].is_some_and(|list| list.is_abrupt());
        let fade = lists[0].map_or(0.0, |list| list.fade);
        let fade = if abrupt {
            0.1
        } else if fade > 0.0 {
            fade
        } else {
            FADE
        };
        for (_, mut piece, _) in &mut playing {
            piece.goes = piece.goes.max(1.0 / fade);
        }
        player.change(next);
    }

    loop {
        let (key, music) = match player.answers.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                player.done = true;
                break;
            }
        };
        // One that was asked for in another place is not wanted any more.
        if player.unpacks.as_ref() != Some(&key) {
            continue;
        }
        player.unpacks = None;
        let Some(bytes) = music else {
            // A list whose files are all missing must not ask for them in every frame.
            player.silence = player.silence.max(5.0);
            continue;
        };
        debug!("music: {key}");
        commands.spawn((
            Name::new("Music"),
            Playing {
                loudness: library.sounds.group_loudness(MUSIC),
                left: 1.0,
                goes: 0.0,
            },
            AudioPlayer::new(sources.add(AudioSource { bytes })),
            PlaybackSettings {
                volume: Volume::Linear(0.0),
                ..PlaybackSettings::DESPAWN
            },
        ));
        return;
    }

    if let Some((_, left)) = &mut player.palette {
        *left -= seconds;
    }
    player.silence = (player.silence - seconds).max(0.0);
    let waits = player.done || player.unpacks.is_some() || player.silence > 0.0;
    if waits || playing.iter().any(|(_, piece, _)| piece.goes <= 0.0) {
        return;
    }
    let Some(list) = player.plays.and_then(|list| library.music.playlist(list)) else {
        return;
    };
    let hour = clock.as_ref().map(|clock| clock.hour());
    let outside = space.is_some_and(|space| space.interior_cell().is_none());
    let value = |function| match function {
        FIGHTS_A_DRAGON => Some(0.0),
        _ => value_of(function, hour, airing.as_deref(), outside),
    };
    player.palette = player.palette.take().filter(|(_, left)| *left > 0.0);
    let (pieces, in_order) = match &player.palette {
        Some((pieces, _)) => (library.music.playable(pieces, value), false),
        None if list.plays_once() && player.last.is_some() => {
            player.done = true;
            return;
        }
        None => (
            library.music.playable(&list.tracks, value),
            list.keeps_order(),
        ),
    };
    let Some(next) = player.next(&pieces, in_order) else {
        // The hour may allow one later.
        player.silence = 10.0;
        return;
    };
    if player.palette.is_some() {
        player.last_in_palette = Some(next);
    } else {
        player.last = Some(next);
    }
    match library.music.piece(next) {
        Some(Piece::File(key)) => {
            if player.ask.send(key.clone()).is_ok() {
                player.unpacks = Some(key.clone());
            } else {
                player.done = true;
            }
        }
        // One palette does not hold another.
        Some(Piece::Palette { pieces, seconds }) if player.palette.is_none() => {
            player.palette = Some((pieces.clone(), *seconds));
        }
        Some(Piece::Silence(seconds)) => player.silence = seconds.max(1.0),
        Some(Piece::Palette { .. }) | None => player.silence = 1.0,
    }
}

/// The group of sounds (`SNCT`) whose loudness music has.
const MUSIC: &str = "AudioCategoryMUS";

#[cfg(test)]
mod tests {
    use super::*;

    fn player() -> Player {
        let (ask, _) = unbounded();
        let (_, answers) = unbounded();
        Player {
            ask,
            answers,
            look: 0.0,
            plays: None,
            place: (None, 0.0),
            unpacks: None,
            silence: 0.0,
            last: None,
            last_in_palette: None,
            palette: None,
            done: false,
        }
    }

    #[test]
    fn no_piece_comes_twice_in_a_row() {
        let mut player = player();
        assert_eq!(player.next(&[], false), None);
        assert_eq!(player.next(&[7], false), Some(7));
        player.last = Some(7);
        assert_eq!(player.next(&[7], false), Some(7));
        for _ in 0..50 {
            assert_ne!(player.next(&[7, 8, 9], false), Some(7));
        }
    }

    #[test]
    fn a_list_can_keep_its_order() {
        let mut player = player();
        assert_eq!(player.next(&[], true), None);
        assert_eq!(player.next(&[4, 5], true), Some(4));
        player.last = Some(4);
        assert_eq!(player.next(&[4, 5], true), Some(5));
        player.last = Some(5);
        // What a palette plays in between does not move the list on.
        player.palette = Some((vec![8], 1.0));
        player.last_in_palette = Some(8);
        assert_eq!(player.next(&[8], false), Some(8));
        player.palette = None;
        assert_eq!(player.next(&[4, 5], true), Some(4));
    }
}
