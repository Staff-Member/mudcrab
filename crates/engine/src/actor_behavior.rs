//! People and animals move by the game's own animation rules.
//!
//! The behaviour files say which clips play and how they blend ([`animation_rules::player`]). Both
//! come straight from the game's archive; a clip is decoded the first time that somebody needs it.
//! The race of an actor names its project, which leads to all of its files; the first actor of a
//! project starts reading them. Until then, and without the game's files, actors keep the converted
//! clips of [`crate::actor_animation`].
//!
//! Not done yet: archives and loose files of mods, additive clips, and the parts that
//! [`Player::skipped`] names.

use crate::{
    actor_animation::{
        ActorBodyReady, ActorClips, ActorIdleLibrary, IdleSequence, animation_targets, idle_start,
    },
    actor_drive::{ActorDrive, ActorGait, ActorGaitNodes},
    actors::{Actor, ActorSex},
    config::EngineConfig,
    world::components::FormId,
};
use animation_rules::{
    behavior::{Behavior, NodeId, Part, Playback, Value},
    character::{Character, plain, read_project},
    clip::{AnimationClip, SkeletonBones, decode_clip, decode_skeleton},
    graph::Graph,
    player::{Player, Rules},
    pose::{Layer, pose},
};
use bevy::{
    animation::prelude::{AnimationGraphHandle, AnimationTransitions},
    ecs::query::QueryData,
    prelude::*,
    tasks::AsyncComputeTaskPool,
};
use color_eyre::eyre::{Result, WrapErr, ensure, eyre};
use game_files::{
    bsa::{BsaEntry, read_entries},
    detection,
    source::ArchiveSource,
};
use std::{
    collections::HashMap,
    fs::File,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, PoisonError, RwLock},
    thread::JoinHandle,
};

/// The animation files of the game.
struct Files {
    archive: File,
    entries: HashMap<String, BsaEntry>,
    clips: RwLock<HashMap<String, Stored>>,
}

enum Stored {
    Loading,
    Ready(Arc<AnimationClip>),
    Missing,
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
            clips: RwLock::default(),
        })
    }

    fn read(&self, path: &str) -> Result<Vec<u8>> {
        let path = plain(path);
        let entry = self.entries.get(&path);
        entry
            .ok_or_else(|| eyre!("the game has no {path}"))?
            .read_from(&self.archive)
    }

    /// A clip that is read already. The first call for a clip starts reading it.
    ///
    /// A clip moves bones by their number in the `skeleton`. One that was made for two actors at
    /// once counts from another root, so it would move the wrong bones.
    fn clip(self: &Arc<Self>, path: &str, skeleton: &str) -> Option<Arc<AnimationClip>> {
        match self.stored().get(path) {
            Some(Stored::Ready(clip)) => return Some(clip.clone()),
            Some(Stored::Loading | Stored::Missing) => return None,
            None => {}
        }
        let before = self.store(path, Stored::Loading);
        if before.is_none() {
            let (files, path) = (self.clone(), path.to_owned());
            let skeleton = skeleton.to_owned();
            let read = async move {
                let clip = files.read(&path).and_then(|file| {
                    let clip = decode_clip(&file)?;
                    let named = &clip.original_skeleton_name;
                    // Some clips of people name "NPC Root [Root] Male", which has the same bones.
                    ensure!(
                        named.starts_with(&skeleton),
                        "it is made for the skeleton {named:?}"
                    );
                    Ok(clip)
                });
                let stored = match clip {
                    Ok(clip) => Stored::Ready(Arc::new(clip)),
                    Err(error) => {
                        warn!("actors do without the clip {path}: {error:#}");
                        Stored::Missing
                    }
                };
                files.store(&path, stored);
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
        let before = clips.insert(path.to_owned(), stored);
        // Two actors can ask for a new clip at once, and one of them may have read it already.
        match before {
            Some(Stored::Ready(clip)) => {
                clips.insert(path.to_owned(), Stored::Ready(clip));
                Some(Stored::Loading)
            }
            before => before,
        }
    }
}

/// What all actors of one project share.
struct Kind {
    files: Arc<Files>,
    rules: Rules,
    skeleton: SkeletonBones,
    /// The file of each clip that the rules name.
    clips: HashMap<String, String>,
    // Not every creature has all of them; a sphere has no variable for people.
    speed: Option<u32>,
    is_player: Option<u32>,
    is_npc: Option<u32>,
    /// Chooses the movements of arms that are seen from the eyes. It is on in the files.
    from_the_eyes: Option<u32>,
    move_start: Option<u32>,
    move_stop: Option<u32>,
}

impl Kind {
    /// `others` are the projects of the same folder. One of them can be the one whose clips the
    /// shared rules name.
    fn read(files: &Arc<Files>, project: &str, others: &[String]) -> Result<Self> {
        let project = plain(project);
        let (folder, _) = project
            .rsplit_once('\\')
            .ok_or_else(|| eyre!("{project} is in no folder"))?;
        let below = |path: &str| format!("{folder}\\{path}");
        let character = |project: &str| -> Result<Character> {
            let names = read_project(&files.read(project)?)?;
            let name = names
                .first()
                .ok_or_else(|| eyre!("{project} names no character"))?;
            Character::read(&files.read(&below(name))?)
        };
        let own = character(&project)?;
        let mut graph = Graph::join(&own.behavior, |path| {
            Behavior::read(&files.read(&below(path))?)
        })?;
        let skeleton = decode_skeleton(&files.read(&below(&own.skeleton))?)?;
        graph.equip(&own, skeleton.bone_names.len());
        let mut instead = HashMap::new();
        for other in others.iter().filter(|other| **other != project) {
            let other = character(other)?;
            if plain(&other.behavior) == plain(&own.behavior) {
                instead.extend(own.stand_for(&other));
            }
        }
        let clips = graph.nodes.iter().filter_map(|node| match &node.part {
            Part::Clip(clip) => {
                let named = plain(&clip.path);
                let file = instead.get(&named).unwrap_or(&named);
                Some((clip.path.clone(), plain(&below(file))))
            }
            _ => None,
        });
        let clips = clips.collect();
        let rules = Rules::new(graph);
        for refused in &rules.refused {
            debug!("{project} does without a rule: {refused}");
        }
        Ok(Self {
            speed: rules.graph.variable("Speed"),
            is_player: rules.graph.variable("IsPlayer"),
            is_npc: rules.graph.variable("IsNPC"),
            from_the_eyes: rules.graph.variable("i1stPerson"),
            move_start: rules.graph.event("moveStart"),
            move_stop: rules.graph.event("moveStop"),
            skeleton,
            files: files.clone(),
            clips,
            rules,
        })
    }

    fn clip(&self, path: &str) -> Option<Arc<AnimationClip>> {
        self.files.clip(self.clips.get(path)?, &self.skeleton.name)
    }

    fn player(&self) -> Player {
        let mut player = Player::new(&self.rules);
        let values = [
            (self.is_player, 0.0),
            (self.is_npc, 1.0),
            (self.from_the_eyes, 0.0),
        ];
        for (variable, value) in values {
            if let Some(variable) = variable {
                player.set(variable, value);
            }
        }
        player
    }
}

/// `None` inside stands for a project that cannot be read.
type Slot = Arc<OnceLock<Option<Arc<Kind>>>>;

/// The game's files and the projects of all races.
#[derive(Resource)]
struct Kinds {
    files: Arc<Files>,
    projects: HashMap<(u32, ActorSex), String>,
    slots: HashMap<String, Slot>,
}

impl Kinds {
    fn open(data: &Path, database: &Path) -> Result<Self> {
        let tables = world_data::tables::open(database)?;
        let races = tables.table("race_animation_sources")?;
        let rows = races.read("race_id, sex, project_hkx", |row| {
            let sex = match row.get(1)? {
                "female" => ActorSex::Female,
                _ => ActorSex::Male,
            };
            let project: Option<&str> = row.get(2)?;
            Ok(((row.get(0)?, sex), project.map(plain)))
        })?;
        let projects = rows
            .into_iter()
            .filter_map(|(actor, project)| Some((actor, project?)))
            .collect();
        Ok(Self {
            projects,
            files: Arc::new(Files::open(data)?),
            slots: HashMap::new(),
        })
    }

    /// The first call for a project starts reading it.
    fn of(&mut self, actor: &Actor) -> Option<Slot> {
        let project = self.projects.get(&(actor.race_id, actor.sex))?.clone();
        Some(self.project(&project))
    }

    fn project(&mut self, project: &str) -> Slot {
        if let Some(slot) = self.slots.get(project) {
            return slot.clone();
        }
        let slot = Slot::default();
        self.slots.insert(project.to_owned(), slot.clone());
        let folder = |project: &str| {
            project
                .rsplit_once('\\')
                .map(|(folder, _)| folder.to_owned())
        };
        let mut others: Vec<_> = (self.projects.values())
            .filter(|other| folder(other) == folder(project))
            .cloned()
            .collect();
        others.sort();
        others.dedup();
        let (files, project, result) = (self.files.clone(), project.to_owned(), slot.clone());
        let read = async move {
            let kind = match Kind::read(&files, &project, &others) {
                Ok(kind) => Some(Arc::new(kind)),
                Err(error) => {
                    warn!("the actors of {project} keep their converted clips: {error:#}");
                    None
                }
            };
            // silent-ok: nobody else fills this slot.
            let _ = result.set(kind);
        };
        AsyncComputeTaskPool::get().spawn(read).detach();
        slot
    }
}

/// An actor that was not placed dead.
#[derive(Component)]
pub struct Lives;

/// A thing that the rules of a project move, such as a lever. The path is below `meshes/`.
#[derive(Component, Debug)]
pub struct Contraption(pub String);

/// Seconds without a movement after which a contraption rests until it is told something.
const RESTS: f32 = 1.0;

/// Lets the game's rules move an actor.
pub fn let_live(actor: &mut EntityCommands) {
    actor.insert(Lives);
}

/// An actor whose bones follow the rules.
#[derive(Component)]
pub struct Behaving {
    kind: Arc<Kind>,
    player: Player,
    /// The entity of each bone of the skeleton that the body has.
    bones: Vec<Option<Entity>>,
    placed: Vec<(Entity, Transform)>,
    moves: bool,
    /// Seconds to skip at the start, so that people who appear together do not move in step.
    ahead: f32,
    /// Where each clip was in the last frame.
    clocks: HashMap<NodeId, f32>,
    moments: Vec<String>,
    /// The events that the rules sent in this frame.
    sent: Vec<u32>,
    /// What was told to these rules, for others that do the same. Only the player's arms keep it.
    told: Option<Told>,
    /// Seconds since something last moved.
    still: f32,
}

/// What somebody was told to do.
#[derive(Debug, Default)]
pub(crate) struct Told {
    /// Every value that was set, with its latest number.
    pub(crate) values: HashMap<String, f32>,
    /// The values and events since they were last asked for, in their order.
    pub(crate) orders: Vec<Order>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Order {
    Set(String, f32),
    Send(String),
}

/// The player's own arms. They have the rules of the first person, and bones once their model is
/// there.
#[derive(Component)]
pub struct OwnArms;

const OWN_ARMS: &str = "meshes\\actors\\character\\_1stperson\\firstperson.hkx";

fn raise_arms(
    mut commands: Commands,
    mut kinds: ResMut<Kinds>,
    arms: Query<(), With<OwnArms>>,
    mut slot: Local<Option<Slot>>,
) {
    if !arms.is_empty() {
        return;
    }
    let slot = slot.get_or_insert_with(|| kinds.project(OWN_ARMS));
    if let Some(Some(kind)) = slot.get() {
        let mut behaving = Behaving::new(kind.clone(), Vec::new(), 0.0);
        // Before it is told to the body, which is seen from behind.
        behaving.set("i1stPerson", 1.0);
        behaving.told = Some(Told::default());
        behaving.set("IsPlayer", 1.0);
        behaving.set("IsNPC", 0.0);
        commands.spawn((OwnArms, Lives, ActorDrive::default(), behaving));
    }
}

#[derive(Resource)]
struct ReadingKinds(Option<JoinHandle<Result<Kinds>>>);

/// When actors move. What they do in a frame is known after it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct ActorsMove;

/// When the parts of bodies and contraptions are where their movements have them.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct BonesPlaced;

/// Where the parts of a contraption were before it moved.
#[derive(Component, Debug)]
pub struct AtRest(HashMap<Entity, Transform>);

impl AtRest {
    pub fn place(&self, part: Entity) -> Option<&Transform> {
        self.0.get(&part)
    }
}

/// Register after `EngineConfig` is inserted.
pub struct ActorBehaviorPlugin;

impl Plugin for ActorBehaviorPlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>();
        if !config.loads_world() {
            return;
        }
        let given = config.texture_folders().1.map(Path::to_owned);
        let database = config.assets_dir().join("skyrim_world.db");
        let read = move || {
            let data: PathBuf = given
                .or_else(detection::find_skyrim_data_dir)
                .ok_or_else(|| eyre!("the game is not found"))?;
            Kinds::open(&data, &database)
        };
        app.insert_resource(ReadingKinds(Some(std::thread::spawn(read))))
            .add_systems(
                Update,
                (
                    receive_kinds.run_if(resource_exists::<ReadingKinds>),
                    (
                        take_over,
                        start_contraptions,
                        raise_arms,
                        animate_actors.in_set(ActorsMove),
                        leave_converted_clips,
                        place_bones.in_set(BonesPlaced),
                    )
                        .chain()
                        .run_if(resource_exists::<Kinds>),
                )
                    .chain()
                    .before(crate::actor_animation::start_actor_animations),
            );
    }
}

fn receive_kinds(mut commands: Commands, mut reading: ResMut<ReadingKinds>) {
    let Some(worker) = reading.0.take_if(|worker| worker.is_finished()) else {
        return;
    };
    commands.remove_resource::<ReadingKinds>();
    match worker.join() {
        Ok(Ok(kinds)) => {
            info!(
                "actors follow the game's animation rules: {} races",
                kinds.projects.len()
            );
            commands.insert_resource(kinds);
        }
        Ok(Err(error)) => warn!("actors keep the converted clips: {error:#}"),
        Err(_) => error!("actors keep the converted clips: reading the game's files panicked"),
    }
}

/// An actor that the rules cannot move.
#[derive(Component)]
struct Unruled;

type ReadyActors<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static Actor, Option<&'static FormId>),
    (
        With<Lives>,
        With<ActorBodyReady>,
        Without<Behaving>,
        Without<Unruled>,
    ),
>;

/// Everything that would move the same bones.
type ConvertedClips = (
    ActorClips,
    ActorIdleLibrary,
    IdleSequence,
    ActorGait,
    ActorGaitNodes,
    AnimationPlayer,
    AnimationGraphHandle,
    AnimationTransitions,
);

/// What makes an actor move.
pub(crate) type Moving = (Lives, Behaving);

fn take_over(
    mut commands: Commands,
    mut kinds: ResMut<Kinds>,
    ready: ReadyActors,
    names: Query<&Name>,
    children: Query<&Children>,
) {
    for (entity, actor, reference) in &ready {
        let kind = match kinds.of(actor).as_deref().map(OnceLock::get) {
            // Its files are being read.
            Some(None) => continue,
            Some(Some(Some(kind))) => kind.clone(),
            Some(Some(None)) | None => {
                commands.entity(entity).insert(Unruled);
                continue;
            }
        };
        // `start_actor_animations` reports a body without an animation root.
        let Ok(targets) = animation_targets(entity, &names, &children) else {
            commands.entity(entity).insert(Unruled);
            continue;
        };
        let mut known = HashMap::new();
        for target in targets {
            if let Ok(name) = names.get(target.entity) {
                known.entry(name.to_lowercase()).or_insert(target.entity);
            }
        }
        let bones = kind.skeleton.bone_names.iter();
        let bones = bones.map(|bone| known.get(&bone.to_lowercase()).copied());
        let bones: Vec<_> = bones.collect();
        if bones.iter().all(Option::is_none) {
            warn!(
                "actor base {:08X} keeps its converted clips: its body has none of the bones",
                actor.base_form_id
            );
            commands.entity(entity).insert(Unruled);
            continue;
        }
        commands.entity(entity).insert((
            StillConverted,
            Behaving::new(
                kind,
                bones,
                // Longer than the longest idle that people start with.
                reference.map_or(0.0, |reference| idle_start(reference.0, 10.0)),
            ),
        ));
    }
}

/// The size of a model is checked first, and that is the size at rest.
type NewContraptions<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static Contraption),
    (
        Without<Behaving>,
        Without<Unruled>,
        Without<crate::streaming::PendingAssetProfile>,
    ),
>;

/// Lets the rules move the things that have some.
fn start_contraptions(
    mut commands: Commands,
    mut kinds: ResMut<Kinds>,
    things: NewContraptions,
    names: Query<&Name>,
    places: Query<&Transform>,
    children: Query<&Children>,
) {
    for (entity, contraption) in &things {
        let path = plain(&contraption.0);
        let project = match path.starts_with("meshes\\") {
            true => path,
            false => format!("meshes\\{path}"),
        };
        let kind = match kinds.project(&project).get() {
            None => continue,
            Some(Some(kind)) => kind.clone(),
            Some(None) => {
                commands.entity(entity).insert(Unruled);
                continue;
            }
        };
        let mut known = HashMap::new();
        for node in children.iter_descendants(entity) {
            if let Ok(name) = names.get(node) {
                known.entry(name.to_lowercase()).or_insert(node);
            }
        }
        let mut behaving = Behaving::new(kind, Vec::new(), 0.0);
        behaving.take_bones(&known);
        if behaving.bones.iter().all(Option::is_none) {
            debug!("{project} moves no part of its model");
            commands.entity(entity).insert(Unruled);
            continue;
        }
        let parts = children.iter_descendants(entity);
        let rest = parts.filter_map(|part| Some((part, *places.get(part).ok()?))); // silent-ok: a part without a place does not move.
        let rest = AtRest(rest.collect());
        commands.entity(entity).insert((behaving, rest));
    }
}

/// An actor that plays its converted clips until the rules have their first pose. That takes until
/// the first clips of the game are read, and never happens if they cannot be.
#[derive(Component)]
struct StillConverted;

fn leave_converted_clips(
    mut commands: Commands,
    actors: Query<(Entity, &Behaving), With<StillConverted>>,
) {
    for (entity, behaving) in &actors {
        if !behaving.placed.is_empty() {
            commands
                .entity(entity)
                .remove::<(StillConverted, ConvertedClips)>();
        }
    }
}

type Movers = (
    Option<&'static ActorDrive>,
    &'static mut Behaving,
    Has<Contraption>,
);

fn animate_actors(time: Res<Time>, mut actors: Query<Movers>) {
    let seconds = time.delta_secs();
    actors
        .par_iter_mut()
        .for_each(|(drive, mut behaving, is_thing)| {
            if is_thing && behaving.rests() {
                behaving.bypass_change_detection().moments.clear();
                behaving.bypass_change_detection().sent.clear();
                return;
            }
            let speed = drive.and_then(ActorDrive::animation_speed);
            behaving.step(speed.unwrap_or(0.0), seconds);
        });
}

/// The door for other systems to the rules of an actor. They can send events and set values, and
/// change nothing else.
#[derive(QueryData)]
#[query_data(mutable)]
pub struct Moves {
    behaving: &'static mut Behaving,
}

impl MovesItem<'_, '_> {
    /// Sends an event of the game's data. Rules that do not know it do nothing.
    pub fn send(&mut self, event: &str) {
        self.behaving.send(event);
    }

    /// Sets a value of the game's data. Rules that do not have it do nothing.
    pub fn set(&mut self, variable: &str, value: f32) {
        self.behaving.set(variable, value);
    }

    /// Whether the rules or a clip said this in this frame.
    pub fn has(&self, word: &str) -> bool {
        self.behaving.has(word)
    }

    /// The words that the clips passed in this frame.
    pub fn words(&self) -> &[String] {
        self.behaving.moments()
    }

    /// What these rules were told, for a body that follows them.
    pub(crate) fn told(&mut self) -> Option<&mut Told> {
        self.behaving.bypass_change_detection().told()
    }

    /// Does what others were told.
    pub(crate) fn obey(&mut self, order: &Order) {
        self.behaving.obey(order);
    }

    /// Whether the rules are new in this frame.
    pub fn is_new(&self) -> bool {
        self.behaving.is_added()
    }

    /// The bones that the rules move, each with the one above it.
    pub fn bones_of_rules(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.behaving.bones_of_rules()
    }

    /// Binds the rules to the bones of a body.
    pub fn take_bones(&mut self, known: &HashMap<String, Entity>) {
        self.behaving.take_bones(known);
    }
}

impl Behaving {
    fn new(kind: Arc<Kind>, bones: Vec<Option<Entity>>, ahead: f32) -> Self {
        Self {
            player: kind.player(),
            kind,
            bones,
            placed: Vec::new(),
            moves: false,
            ahead,
            clocks: HashMap::new(),
            moments: Vec::new(),
            sent: Vec::new(),
            told: None,
            still: 0.0,
        }
    }

    /// Whether nothing moves, and nothing is about to.
    fn rests(&self) -> bool {
        self.still > RESTS && !self.player.has_news()
    }

    /// What these rules were told.
    pub(crate) fn told(&mut self) -> Option<&mut Told> {
        self.told.as_mut()
    }

    /// Does what others were told.
    pub(crate) fn obey(&mut self, order: &Order) {
        match order {
            Order::Set(variable, value) => self.set(variable, *value),
            Order::Send(event) => self.send(event),
        }
    }

    /// Moves these bones from now on. Their names are in small letters.
    pub(crate) fn take_bones(&mut self, known: &HashMap<String, Entity>) {
        let bones = self.kind.skeleton.bone_names.iter();
        let bones = bones.map(|bone| known.get(&bone.to_lowercase()).copied());
        self.bones = bones.collect();
    }

    /// The names of all bones that the animations move, each with the one to which it belongs. That
    /// one comes before it.
    pub(crate) fn bones_of_rules(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        let skeleton = &self.kind.skeleton;
        let names = skeleton.bone_names.iter().zip(&skeleton.parent_indices);
        names.map(|(name, above)| {
            // silent-ok: the first bone belongs to none.
            let above = usize::try_from(*above).ok();
            let above = above.and_then(|above| skeleton.bone_names.get(above));
            (name.as_str(), above.map(String::as_str))
        })
    }

    /// Whether the rules or a clip said this in this frame.
    pub fn has(&self, word: &str) -> bool {
        let event = self.kind.rules.graph.event(word);
        event.is_some_and(|event| self.sent.contains(&event))
            || self
                .moments
                .iter()
                .any(|moment| moment.eq_ignore_ascii_case(word))
    }

    /// Sets a value of the game's data. Rules that do not have it do nothing.
    pub(crate) fn set(&mut self, variable: &str, value: f32) {
        if let Some(told) = &mut self.told {
            told.values.insert(variable.to_owned(), value);
            told.orders.push(Order::Set(variable.to_owned(), value));
        }
        if let Some(variable) = self.kind.rules.graph.variable(variable) {
            self.player.set(variable, value);
        }
    }

    /// The state that the rules are in, as movement types are named: `NPCSneaking`, for instance.
    pub(crate) fn state(&self) -> Option<&str> {
        const NUMBER: &str = "iState";
        let graph = &self.kind.rules.graph;
        let now = self.player.value(graph.variable(NUMBER)?);
        graph.variables.iter().find_map(|variable| {
            let name = variable.name.strip_prefix(NUMBER)?.strip_prefix('_')?;
            let Value::Int(number) = variable.start else {
                return None;
            };
            (number as f32 == now).then_some(name)
        })
    }

    /// The words that the clips passed in this frame, such as `FootLeft`.
    pub fn moments(&self) -> &[String] {
        &self.moments
    }

    /// Sends an event of the game's data. Rules that do not know it do nothing.
    pub(crate) fn send(&mut self, event: &str) {
        if let Some(told) = &mut self.told {
            told.orders.push(Order::Send(event.to_owned()));
        }
        match self.kind.rules.graph.event(event) {
            Some(event) => {
                self.player.send(event);
                // It stays awake until the clip for it is read.
                self.still = 0.0;
            }
            None => debug!("an actor does not know the event {event}"),
        }
    }

    fn step(&mut self, speed: f32, seconds: f32) {
        let kind = &self.kind;
        if let Some(variable) = kind.speed {
            self.player.set(variable, speed);
        }
        let moves = speed > 0.0;
        if moves != self.moves {
            self.moves = moves;
            let event = if moves {
                kind.move_start
            } else {
                kind.move_stop
            };
            if let Some(event) = event {
                self.player.send(event);
            }
        }
        self.moments.clear();
        let starts = self.ahead > 0.0;
        let update = self
            .player
            .update(&kind.rules, seconds + self.ahead, |path| {
                kind.clip(path).map(|clip| clip.duration_seconds)
            });
        self.sent.clear();
        self.sent.extend(update.sent.iter().map(|sent| sent.event));
        let before = std::mem::take(&mut self.placed);
        // Until the first clips are read, the body keeps its pose.
        if update.clips.is_empty() {
            self.clocks.clear();
            return;
        }
        self.ahead = 0.0;
        let graph = &kind.rules.graph;
        let mut playing = Vec::new();
        for layer in &update.clips {
            if let Part::Clip(part) = &graph.node(layer.node).part
                && let Some(clip) = kind.clip(&part.path)
            {
                playing.push((clip, layer, part));
            }
        }
        // Blended clips step together. The one that counts most tells when.
        let loudest = playing
            .iter()
            .filter(|(clip, ..)| !clip.notes.is_empty())
            .max_by(|(_, a, _), (_, b, _)| a.weight.total_cmp(&b.weight));
        if let Some((clip, layer, part)) = loudest
            && let Some(before) = self.clocks.get(&layer.node)
            && !starts
        {
            let end = clip.duration_seconds - part.crop_end;
            let plays = part.crop_start..=end;
            let turns = part.mode == Playback::PingPong;
            self.moments = passed(&clip.notes, plays, turns, *before, layer.time).collect();
        }
        self.clocks.clear();
        let clocks = playing.iter().map(|(_, layer, _)| (layer.node, layer.time));
        self.clocks.extend(clocks);
        let layers: Vec<_> = playing
            .iter()
            .map(|(clip, layer, _)| Layer {
                clip,
                time: layer.time,
                weight: layer.weight,
                masks: layer
                    .masks
                    .iter()
                    .map(|mask| &update.shares[mask])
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
        if self.placed == before {
            self.still += seconds;
        } else {
            self.still = 0.0;
        }
    }
}

/// The words between two moments of a clip, as far as it plays. One that starts again passes its
/// end and its start. One that `turns` runs back instead.
fn passed(
    notes: &[(f32, String)],
    plays: RangeInclusive<f32>,
    turns: bool,
    before: f32,
    now: f32,
) -> impl Iterator<Item = String> + '_ {
    let between = move |time: f32| {
        if !plays.contains(&time) {
            false
        } else if before <= now {
            before < time && time <= now
        } else if turns {
            now <= time && time < before
        } else {
            before < time || time <= now
        }
    };
    let notes = notes.iter().filter(move |(time, _)| between(*time));
    notes.map(|(_, word)| word.clone())
}

/// Who was not placed dead, and the things with rules.
type Ruled = Or<(With<Lives>, With<Contraption>)>;

fn place_bones(actors: Query<&Behaving, Ruled>, mut transforms: Query<&mut Transform>) {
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
    fn a_clip_that_starts_again_passes_its_end_and_its_start() {
        let notes = [(0.1, "FootLeft".to_owned()), (0.6, "FootRight".to_owned())];
        let all = |plays, turns, before, now| {
            passed(&notes, plays, turns, before, now).collect::<Vec<_>>()
        };
        let words = |before, now| all(0.0..=1.0, false, before, now);
        assert_eq!(words(0.0, 0.1), ["FootLeft"]);
        assert!(words(0.1, 0.5).is_empty());
        assert_eq!(words(0.5, 0.7), ["FootRight"]);
        assert_eq!(words(0.9, 0.2), ["FootLeft"]);
        assert!(words(0.7, 0.05).is_empty());
        // What is cut off is not heard, and a clip that runs back passes what is in between.
        assert!(all(0.3..=1.0, false, 0.9, 0.35).is_empty());
        assert_eq!(all(0.0..=1.0, true, 0.7, 0.5), ["FootRight"]);
    }

    #[test]
    #[ignore = "needs an installed Skyrim"]
    fn a_woman_of_the_game_steps_with_both_legs() {
        AsyncComputeTaskPool::get_or_init(TaskPool::new);
        let start = Instant::now();
        let files = Files::open(&detection::find_skyrim_data_dir().unwrap()).unwrap();
        let folder = "meshes\\actors\\character";
        let projects = ["female", "male"].map(|sex| format!("{folder}\\default{sex}.hkx"));
        let kind = Kind::read(&Arc::new(files), &projects[0], &projects).unwrap();
        println!("read in {:?}", start.elapsed());
        assert!(kind.clips["Animations\\male\\MT_Idle.HKX"].ends_with("female\\mt_idle.hkx"));
        let kind = Arc::new(kind);
        let bones = 1..=kind.skeleton.bone_names.len() as u32;
        let bones = bones.map(Entity::from_raw_u32).collect();
        let mut person = Behaving::new(kind.clone(), bones, 0.0);
        let thigh = |side: &str| {
            let bone = kind
                .skeleton
                .bone_names
                .iter()
                .position(|bone| bone.contains(side));
            Entity::from_raw_u32(bone.unwrap() as u32 + 1).unwrap()
        };
        let legs = [thigh("L Thigh"), thigh("R Thigh")];
        // How far each leg swings in three seconds, and how often the other one is in front.
        let mut swing = |speed: f32| {
            let mut angles = Vec::new();
            let mut spent = std::time::Duration::ZERO;
            for frame in 0..240 {
                let start = Instant::now();
                person.step(speed, 1.0 / 60.0);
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

    #[test]
    #[ignore = "needs an installed Skyrim"]
    fn whoever_sneaks_crouches_also_with_fists_up() {
        AsyncComputeTaskPool::get_or_init(TaskPool::new);
        let files = Files::open(&detection::find_skyrim_data_dir().unwrap()).unwrap();
        let folder = "meshes\\actors\\character";
        let projects = ["male", "female"].map(|sex| format!("{folder}\\default{sex}.hkx"));
        let kind = Arc::new(Kind::read(&Arc::new(files), &projects[0], &projects).unwrap());
        let names = &kind.skeleton.bone_names;
        let middle = names.iter().position(|bone| bone.contains("COM")).unwrap();
        let middle = Entity::from_raw_u32(middle as u32 + 1).unwrap();
        let height = |orders: &[&str]| {
            let bones = 1..=names.len() as u32;
            let bones = bones.map(Entity::from_raw_u32).collect();
            let mut person = Behaving::new(kind.clone(), bones, 0.0);
            let mut heights = Vec::new();
            for order in [&["", ""], orders].concat() {
                match order {
                    "" => {}
                    "SneakStart" => {
                        person.set("iIsInSneak", 1.0);
                        person.set("IsSneaking", 1.0);
                        person.send(order);
                    }
                    _ => person.send(order),
                }
                for _ in 0..90 {
                    person.step(0.0, 1.0 / 60.0);
                    std::thread::sleep(std::time::Duration::from_millis(3));
                }
                let placed = person.placed.iter().find(|(bone, _)| *bone == middle);
                heights.push(placed.unwrap().1.translation);
            }
            println!("{orders:?}: {heights:?}");
            heights
        };
        let ways: [&[&str]; 4] = [
            &["SneakStart"],
            &["WeapEquip", "SneakStart"],
            &["SneakStart", "WeapEquip"],
            &["WeapEquip", "attackStart", "SneakStart"],
        ];
        for way in ways {
            let heights = height(way);
            let (first, last) = (heights[1], heights[heights.len() - 1]);
            assert!((first - last).length() > 8.0, "{way:?}");
        }
    }

    /// What scripts send to each thing, and the word that they wait for.
    const THINGS: [(&str, &[(&str, &str)]); 6] = [
        (
            "dungeons\\nordic\\levers\\ruinslever01\\norlever01.hkx",
            &[("FullPush", "FullPushedUp"), ("FullPull", "FullPulledDown")],
        ),
        (
            "dungeons\\dwemer\\levers\\ruinslever02\\dwelever02.hkx",
            &[("FullPush", "FullPushedUp"), ("FullPull", "FullPulledDown")],
        ),
        (
            "dungeons\\imperial\\portculliskit\\portimpgate01.hkx",
            &[("Open", "Opening"), ("Close", "Closing")],
        ),
        (
            "dungeons\\nordic\\levers\\pullchain\\norpullchain01.hkx",
            &[("Pull", "Reset")],
        ),
        (
            "traps\\pressureplate\\trapstonepressureplate01.hkx",
            &[("Down", "TransDown"), ("Up", "TransUp")],
        ),
        (
            "clutter\\ruins\\pillar\\ruinspuzzlepillar01.hkx",
            &[("Trigger01", "Turned01"), ("Trigger02", "Turned02")],
        ),
    ];

    #[test]
    #[ignore = "needs an installed Skyrim"]
    fn levers_and_gates_move_and_say_when_they_are_done() {
        AsyncComputeTaskPool::get_or_init(TaskPool::new);
        let files = Files::open(&detection::find_skyrim_data_dir().unwrap()).unwrap();
        let files = Arc::new(files);
        let mut lacks = Vec::new();
        for (path, orders) in THINGS {
            let kind = Kind::read(&files, &format!("meshes\\{path}"), &[]);
            let kind = Arc::new(kind.unwrap_or_else(|error| panic!("{path}: {error:#}")));
            println!("{path}: {:?}", kind.rules.graph.events);
            let events = kind.rules.graph.events.clone();
            let bones = 1..=kind.skeleton.bone_names.len() as u32;
            let bones = bones.map(Entity::from_raw_u32).collect();
            let mut thing = Behaving::new(kind, bones, 0.0);
            // The clips are read meanwhile.
            for _ in 0..40 {
                thing.step(0.0, 1.0 / 60.0);
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
            for (event, word) in orders {
                let before = thing.placed.clone();
                thing.send(event);
                let (mut said, mut moved) = (None, false);
                let mut all = Vec::new();
                for frame in 0..400 {
                    thing.step(0.0, 1.0 / 60.0);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    moved |= thing.placed != before;
                    let sent = thing.sent.iter().map(|id| events[*id as usize].clone());
                    all.extend(sent.chain(thing.moments.clone()).map(|it| (frame, it)));
                    if said.is_none() && thing.has(word) {
                        said = Some(frame);
                    }
                }
                println!("  {event} says {all:?}");
                println!("  {event}: {word} after {said:?}, moved {moved}");
                if said.is_none() || !moved {
                    lacks.push(format!("{path}: {event}"));
                }
            }
            println!("  not run: {:?}", thing.player.skipped);
        }
        assert!(lacks.is_empty(), "{lacks:#?}");
    }
}
