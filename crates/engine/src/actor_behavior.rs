//! People move by the game's own animation rules.
//!
//! The behaviour files say which clips play and how they blend ([`animation_rules::player`]). Both
//! come straight from the game's archive; a clip is decoded the first time that somebody needs it.
//! Until the rules are read, and without the game's files, people keep the converted idle, walk
//! and run clips of [`crate::actor_animation`].
//!
//! Not done yet: archives and loose files of mods, creatures, additive clips, and the parts that
//! [`Player::skipped`] names. A woman takes the clip of the `female` folder where the rules name one
//! in `male`; which file of the game says so is not read yet.

use crate::{
    actor_animation::{ActorBodyReady, ActorClips, animation_targets, idle_start},
    actor_drive::{ActorDrive, ActorGait, ActorGaitNodes},
    actors::{Actor, ActorSex},
    config::EngineConfig,
    world::components::FormId,
};
use animation_rules::{
    behavior::{Behavior, Part},
    clip::{AnimationClip, decode_clip, decode_skeleton},
    graph::Graph,
    player::{Player, Rules},
    pose::{Layer, pose},
};
use bevy::{
    animation::prelude::{AnimationGraphHandle, AnimationTransitions},
    prelude::*,
    tasks::AsyncComputeTaskPool,
};
use color_eyre::eyre::{Result, WrapErr, eyre};
use game_files::{
    bsa::{BsaEntry, read_entries},
    detection,
    source::ArchiveSource,
};
use std::{
    collections::HashMap,
    fs::File,
    path::{Path, PathBuf},
    sync::{Arc, PoisonError, RwLock},
    thread::JoinHandle,
};

const PERSON: &str = "meshes\\actors\\character\\";
const FIRST_FILE: &str = "Behaviors\\0_Master.hkx";
const SKELETON: &str = "character assets\\skeleton.hkx";

/// The animation files of the game.
struct Files {
    archive: File,
    entries: HashMap<String, BsaEntry>,
}

impl Files {
    fn open(data: &Path) -> Result<Self> {
        let path = data.join("Skyrim - Animations.bsa");
        let open = || File::open(&path).wrap_err_with(|| format!("{}", path.display()));
        let entries = read_entries(&ArchiveSource::from_file(open()?)?)?;
        Ok(Self {
            archive: open()?,
            entries: entries
                .into_iter()
                .map(|entry| (plain(&entry.name), entry))
                .collect(),
        })
    }

    /// A file of people, by the path that a behaviour file names.
    fn read(&self, path: &str) -> Result<Vec<u8>> {
        let path = plain(&format!("{PERSON}{path}"));
        let entry = self.entries.get(&path);
        entry
            .ok_or_else(|| eyre!("the game has no {path}"))?
            .read_from(&self.archive)
    }

    fn has(&self, path: &str) -> bool {
        self.entries
            .contains_key(&plain(&format!("{PERSON}{path}")))
    }
}

fn plain(path: &str) -> String {
    path.to_lowercase().replace('/', "\\")
}

enum Stored {
    Loading,
    Ready(Arc<AnimationClip>),
    Missing,
}

/// What all people share.
struct People {
    rules: Rules,
    bones: Vec<String>,
    files: Files,
    clips: RwLock<HashMap<String, Stored>>,
    variables: Variables,
    events: Events,
}

struct Variables {
    speed: u32,
    is_player: u32,
    is_npc: u32,
}

struct Events {
    move_start: u32,
    move_stop: u32,
}

#[derive(Resource, Clone)]
struct SharedPeople(Arc<People>);

impl People {
    fn read(data: &Path) -> Result<Self> {
        let files = Files::open(data)?;
        let graph = Graph::join(FIRST_FILE, |path| Behavior::read(&files.read(path)?))?;
        let rules = Rules::new(graph);
        for refused in &rules.refused {
            warn!("an animation rule of people is left out: {refused}");
        }
        let variable = |name: &str| {
            let at = rules.graph.variable(name);
            at.ok_or_else(|| eyre!("the rules have no variable {name}"))
        };
        let event = |name: &str| {
            let at = rules.graph.event(name);
            at.ok_or_else(|| eyre!("the rules have no event {name}"))
        };
        Ok(Self {
            variables: Variables {
                speed: variable("Speed")?,
                is_player: variable("IsPlayer")?,
                is_npc: variable("IsNPC")?,
            },
            events: Events {
                move_start: event("moveStart")?,
                move_stop: event("moveStop")?,
            },
            bones: decode_skeleton(&files.read(SKELETON)?)?.bone_names,
            clips: RwLock::default(),
            rules,
            files,
        })
    }

    /// The file of a clip for a person of this sex.
    fn clip_path(&self, path: &str, sex: ActorSex) -> String {
        let path = plain(path);
        if sex == ActorSex::Female {
            let female = path.replace("\\male\\", "\\female\\");
            if female != path && self.files.has(&female) {
                return female;
            }
        }
        path
    }

    /// A clip that is read already. The first call for a clip starts reading it.
    fn clip(self: &Arc<Self>, path: &str) -> Option<Arc<AnimationClip>> {
        match self.stored().get(path) {
            Some(Stored::Ready(clip)) => return Some(clip.clone()),
            Some(Stored::Loading | Stored::Missing) => return None,
            None => {}
        }
        let before = self.store(path, Stored::Loading);
        if before.is_none() {
            let (people, path) = (self.clone(), path.to_owned());
            let read = async move {
                let clip = people.files.read(&path).and_then(|file| decode_clip(&file));
                let stored = match clip {
                    Ok(clip) => Stored::Ready(Arc::new(clip)),
                    Err(error) => {
                        warn!("people do without the clip {path}: {error:#}");
                        Stored::Missing
                    }
                };
                people.store(&path, stored);
            };
            AsyncComputeTaskPool::get().spawn(read).detach();
        }
        None
    }

    // A clip is put in whole, so the list is good even if a thread stopped while it held the lock.
    fn stored(&self) -> std::sync::RwLockReadGuard<'_, HashMap<String, Stored>> {
        self.clips.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn store(&self, path: &str, stored: Stored) -> Option<Stored> {
        let mut clips = self.clips.write().unwrap_or_else(PoisonError::into_inner);
        clips.insert(path.to_owned(), stored)
    }
}

/// A person whose bones follow the rules.
#[derive(Component)]
pub(crate) struct Behaving {
    player: Player,
    sex: ActorSex,
    /// The entity of each bone of the skeleton that the body has.
    bones: Vec<Option<Entity>>,
    placed: Vec<(Entity, Transform)>,
    moves: bool,
    /// Seconds to skip at the start, so that people who appear together do not move in step.
    ahead: f32,
}

#[derive(Resource)]
struct ReadingPeople(Option<JoinHandle<Result<People>>>);

/// Register after `EngineConfig` is inserted.
pub struct ActorBehaviorPlugin;

impl Plugin for ActorBehaviorPlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>();
        if !config.loads_world() {
            return;
        }
        let given = config.texture_folders().1.map(Path::to_owned);
        let read = move || {
            let data: PathBuf = given
                .or_else(detection::find_skyrim_data_dir)
                .ok_or_else(|| eyre!("the game is not found"))?;
            People::read(&data)
        };
        app.insert_resource(ReadingPeople(Some(std::thread::spawn(read))))
            .add_systems(
                Update,
                (
                    receive_people.run_if(resource_exists::<ReadingPeople>),
                    (take_over, animate_people, place_bones)
                        .chain()
                        .run_if(resource_exists::<SharedPeople>),
                )
                    .chain()
                    .before(crate::actor_animation::start_actor_animations),
            );
    }
}

fn receive_people(mut commands: Commands, mut reading: ResMut<ReadingPeople>) {
    let Some(worker) = reading.0.take_if(|worker| worker.is_finished()) else {
        return;
    };
    commands.remove_resource::<ReadingPeople>();
    match worker.join() {
        Ok(Ok(people)) => {
            info!(
                "people follow the game's animation rules: {} parts",
                people.rules.graph.nodes.len()
            );
            commands.insert_resource(SharedPeople(Arc::new(people)));
        }
        Ok(Err(error)) => warn!("people keep the converted clips: {error:#}"),
        Err(_) => error!("people keep the converted clips: reading the rules panicked"),
    }
}

type ReadyPeople<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static Actor, Option<&'static FormId>),
    (With<ActorDrive>, With<ActorBodyReady>, Without<Behaving>),
>;

/// Everything that would move the same bones.
type ConvertedClips = (
    ActorClips,
    ActorGait,
    ActorGaitNodes,
    AnimationPlayer,
    AnimationGraphHandle,
    AnimationTransitions,
);

fn take_over(
    mut commands: Commands,
    people: Res<SharedPeople>,
    ready: ReadyPeople,
    names: Query<&Name>,
    children: Query<&Children>,
) {
    let people = &people.0;
    for (entity, actor, reference) in &ready {
        // `start_actor_animations` reports a body without an animation root.
        let Ok(targets) = animation_targets(entity, &names, &children) else {
            continue;
        };
        let mut known = HashMap::new();
        for target in targets {
            if let Ok(name) = names.get(target.entity) {
                known.entry(name.to_lowercase()).or_insert(target.entity);
            }
        }
        let bones = people.bones.iter();
        let bones = bones.map(|bone| known.get(&bone.to_lowercase()).copied());
        let mut player = Player::new(&people.rules);
        player.set(people.variables.is_player, 0.0);
        player.set(people.variables.is_npc, 1.0);
        commands
            .entity(entity)
            .remove::<ConvertedClips>()
            .insert(Behaving {
                player,
                sex: actor.sex,
                bones: bones.collect(),
                placed: Vec::new(),
                moves: false,
                // Longer than the longest idle that people start with.
                ahead: reference.map_or(0.0, |reference| idle_start(reference.0, 10.0)),
            });
    }
}

fn animate_people(
    people: Res<SharedPeople>,
    time: Res<Time>,
    mut actors: Query<(&ActorDrive, &mut Behaving)>,
) {
    let people = &people.0;
    let seconds = time.delta_secs();
    actors.par_iter_mut().for_each(|(drive, mut behaving)| {
        behaving.step(people, drive.animation_speed().unwrap_or(0.0), seconds);
    });
}

impl Behaving {
    fn step(&mut self, people: &Arc<People>, speed: f32, seconds: f32) {
        self.player.set(people.variables.speed, speed);
        let moves = speed > 0.0;
        if moves != self.moves {
            self.moves = moves;
            self.player.send(if moves {
                people.events.move_start
            } else {
                people.events.move_stop
            });
        }
        let sex = self.sex;
        let clip = |path: &str| people.clip(&people.clip_path(path, sex));
        let update = self
            .player
            .update(&people.rules, seconds + self.ahead, |path| {
                clip(path).map(|clip| clip.duration_seconds)
            });
        self.placed.clear();
        // Until the first clips are read, the body keeps its pose.
        if update.clips.is_empty() {
            return;
        }
        self.ahead = 0.0;
        let graph = &people.rules.graph;
        let mut playing = Vec::new();
        for layer in &update.clips {
            if let Part::Clip(part) = &graph.node(layer.node).part
                && let Some(clip) = clip(&part.path)
            {
                playing.push((clip, layer));
            }
        }
        let layers: Vec<_> = playing
            .iter()
            .map(|(clip, layer)| Layer {
                clip,
                time: layer.time,
                weight: layer.weight,
                masks: layer
                    .masks
                    .iter()
                    .filter_map(|(blend, child)| match &graph.node(*blend).part {
                        Part::Blend(blend) => {
                            Some(blend.children[usize::from(*child)].bones.as_slice())
                        }
                        _ => None,
                    })
                    .collect(),
            })
            .collect();
        let placed = pose(&layers, self.bones.len());
        for (bone, placed) in self.bones.iter().zip(placed) {
            if let (Some(bone), Some(placed)) = (bone, placed) {
                let transform = Transform {
                    translation: Vec3::from_array(placed.translation),
                    rotation: Quat::from_array(placed.rotation),
                    scale: Vec3::from_array(placed.scale),
                };
                self.placed.push((*bone, transform));
            }
        }
    }
}

fn place_bones(actors: Query<&Behaving, With<ActorDrive>>, mut transforms: Query<&mut Transform>) {
    for behaving in &actors {
        for (bone, placed) in &behaving.placed {
            if let Ok(mut transform) = transforms.get_mut(*bone) {
                transform.set_if_neq(*placed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::tasks::TaskPool;
    use std::time::Instant;

    #[test]
    #[ignore = "needs an installed Skyrim"]
    fn a_person_of_the_game_steps_with_both_legs() {
        AsyncComputeTaskPool::get_or_init(TaskPool::new);
        let start = Instant::now();
        let people = People::read(&detection::find_skyrim_data_dir().unwrap()).unwrap();
        println!("read in {:?}", start.elapsed());
        let people = Arc::new(people);
        let mut person = Behaving {
            player: Player::new(&people.rules),
            sex: ActorSex::Female,
            bones: (0..people.bones.len() as u32)
                .map(|at| Entity::from_raw_u32(at + 1))
                .collect(),
            placed: Vec::new(),
            moves: false,
            ahead: 0.0,
        };
        person.player.set(people.variables.is_player, 0.0);
        person.player.set(people.variables.is_npc, 1.0);
        let thigh = |side: &str| {
            let bone = people.bones.iter().position(|bone| bone.contains(side));
            Entity::from_raw_u32(bone.unwrap() as u32 + 1).unwrap()
        };
        let legs = [thigh("L Thigh"), thigh("R Thigh")];
        // How far each leg swings in three seconds, and how often the other one is in front.
        let mut swing = |speed: f32| {
            let mut angles = Vec::new();
            let mut spent = std::time::Duration::ZERO;
            for frame in 0..240 {
                let start = Instant::now();
                person.step(&people, speed, 1.0 / 60.0);
                spent += start.elapsed();
                if frame < 60 {
                    // The clips are read meanwhile.
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                }
                assert!(person.placed.iter().all(|(_, placed)| placed.is_finite()));
                let turn = |leg| {
                    let placed = person.placed.iter().find(|(bone, _)| *bone == leg);
                    placed.expect("the leg is placed").1.rotation
                };
                angles.push(legs.map(turn));
            }
            let wide = [0, 1].map(|leg| {
                let from = angles[0][leg];
                angles
                    .iter()
                    .map(|turns| turns[leg].angle_between(from))
                    .fold(0.0, f32::max)
            });
            println!(
                "speed {speed}: legs swing {wide:?}; {:?} a step",
                spent / 240
            );
            wide
        };
        let [stand, walk, run] = [0.0, 80.0, 370.0].map(&mut swing);
        let stop = swing(0.0);
        for leg in [0, 1] {
            assert!(stand[leg] < 0.15 && stop[leg] < 0.15, "{stand:?} {stop:?}");
            assert!(walk[leg] > 0.4, "{walk:?}");
            assert!(run[leg] > walk[leg], "{run:?}");
        }
        println!("not run: {:#?}", person.player.skipped);
    }
}
