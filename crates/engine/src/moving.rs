//! Things that move on their own: banners, wheels and pots over a fire, and the textures of water,
//! fire and mist that flow over their shapes. The lid of a chest moves when the player looks inside.
//!
//! The game's own models say how ([`game_files::motion::own`]). Each model is read when it is seen
//! for the first time. What is far away or not in the picture stands still, as nobody sees it.
//!
//! Levers, gates and traps have rules of their own ([`contraptions`]).
//!
//! STAND-IN(#1321): brightness and clearness do not change, and the shape in which a banner or a
//! wheel is solid stays. A saved game does not know how far a gate was open.

use crate::{
    config::EngineConfig,
    nif_depth::NifDepthMaterial,
    nif_material::{EffectPaletteDepthMaterial, EffectPaletteMaterial},
    streaming::PendingAssetProfile,
    things::{Bag, decode},
    world::components::{FormId, StreamingCamera},
};
use bevy::{
    math::Affine2,
    pbr::{ExtendedMaterial, MaterialExtension},
    platform::collections::{HashMap, HashSet},
    prelude::*,
    world_serialization::{WorldAssetRoot, WorldInstanceReady},
};
use color_eyre::eyre::{Report, Result, eyre};
use crossbeam_channel::{Receiver, Sender, unbounded};
use game_files::{
    files::{GameFiles, model_key},
    motion::{Motion, Own, Part, Pose, Shift, own},
    particles::Emitter,
};
use std::sync::Arc;

mod contraptions;

/// Things farther away than this stand still.
const SEEN: f32 = 8_000.0;

type Read = (String, Option<Arc<Own>>);

/// The thread that reads models, and what it has read.
#[derive(Resource)]
struct Models {
    ask: Sender<String>,
    answers: Receiver<Read>,
    /// `None` for a model in which nothing moves.
    known: HashMap<String, Option<Arc<Own>>>,
    /// Who waits for a model that is being read.
    wait: HashMap<String, Vec<Entity>>,
}

/// A thing with parts that move.
#[derive(Component)]
struct Moves {
    own: Arc<Own>,
    /// Each part by its number, with its entity and its place at rest.
    parts: Vec<(usize, Entity, Transform)>,
}

/// A container with a lid.
#[derive(Component)]
struct Lid {
    own: Arc<Own>,
    /// What moves, with its name and its place at rest.
    parts: Vec<(Entity, Name, Transform)>,
    is_open: bool,
    /// Seconds into the movement. `None` at rest.
    moves: Option<f32>,
}

/// A thing that somebody else moves, as its model says.
#[derive(Component)]
pub struct Tool {
    own: Arc<Own>,
    /// What moves, with its name and its place at rest.
    parts: Vec<(Entity, Name, Transform)>,
}

impl Tool {
    /// Seconds that a movement takes. `None` when the model has none of that name.
    pub fn seconds(&self, motion: &str) -> Option<f32> {
        self.motion(motion).map(|motion| motion.seconds)
    }

    fn motion(&self, name: &str) -> Option<&Motion> {
        self.own.tools.iter().find(|motion| motion.name == name)
    }

    /// Puts the parts where they are so many seconds into a movement.
    pub fn place(&self, motion: &str, seconds: f32, places: &mut Query<&mut Transform>) {
        let Some(motion) = self.motion(motion) else {
            return;
        };
        for (entity, name, rest) in &self.parts {
            if let (Some(part), Ok(mut place)) = (part_of(motion, name), places.get_mut(*entity)) {
                place.set_if_neq(placed(&part.at(seconds.min(motion.seconds)), rest));
            }
        }
    }
}

/// A shape whose texture flows, by the numbers of the flows.
#[derive(Component)]
struct Flows {
    own: Arc<Own>,
    flows: Vec<usize>,
}

pub struct MovingPlugin;

impl Plugin for MovingPlugin {
    fn build(&self, app: &mut App) {
        let config = app.world().resource::<EngineConfig>();
        if !config.loads_world() || crate::sun::is_frozen_run(config) {
            return;
        }
        let models = match Models::start(config.clone()) {
            Ok(models) => models,
            Err(error) => {
                warn!("nothing moves on its own: {error:#}");
                return;
            }
        };
        app.insert_resource(models)
            .add_observer(appears)
            .add_systems(
                Update,
                (
                    contraptions::make_solid,
                    contraptions::carry,
                    contraptions::sound,
                )
                    .chain()
                    .after(crate::actor_behavior::BonesPlaced),
            )
            .add_systems(
                Update,
                (
                    receive,
                    turn,
                    lift.run_if(resource_exists::<Bag>),
                    flow::<StandardMaterial>,
                    flow::<EffectPaletteMaterial>,
                    // Flames and most of what light passes through are drawn with these.
                    flow::<NifDepthMaterial>,
                    flow::<EffectPaletteDepthMaterial>,
                )
                    .chain(),
            );
    }
}

impl Models {
    fn start(config: EngineConfig) -> Result<Self> {
        let (ask, asked) = unbounded::<String>();
        let (answer, answers) = unbounded();
        std::thread::Builder::new()
            .name("moving things".into())
            .spawn(move || {
                let files = match open(&config) {
                    Ok(files) => files,
                    Err(error) => {
                        warn!("nothing moves on its own: {error:#}");
                        return;
                    }
                };
                let mut effects = match Effects::read(&config) {
                    Ok(effects) => effects,
                    Err(error) => {
                        warn!("torches and candles have no flames: {error:#}");
                        Effects::default()
                    }
                };
                while let Ok(key) = asked.recv() {
                    let read = files.read(&key).map(|file| {
                        let mut own = own(&file?)?;
                        effects.put(&files, &mut own);
                        Ok::<_, Report>(own)
                    });
                    let moves = match read {
                        Some(Ok(moves)) => (!moves.is_empty()).then(|| Arc::new(moves)),
                        Some(Err(error)) => {
                            warn!("{key} does not move: {error:#}");
                            None
                        }
                        None => None,
                    };
                    if answer.send((key, moves)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            ask,
            answers,
            known: HashMap::default(),
            wait: HashMap::default(),
        })
    }
}

/// The effects that models can hold, such as the flame of a torch.
#[derive(Default)]
struct Effects {
    /// The model of each, by its number.
    models: HashMap<u32, String>,
    known: HashMap<u32, Vec<Emitter>>,
}

impl Effects {
    fn read(config: &EngineConfig) -> Result<Self> {
        let tables = world_data::tables::open(&config.assets_dir().join("skyrim_world.db"))?;
        let statics = tables.table("statics")?;
        let mut effects = Self::default();
        for row in tables.table("records")?.rows_where("record_type", "ADDN")? {
            let record = decode(row.get::<&[u8]>("data")?)?;
            let mut fields = record.subrecords.iter();
            let number = fields.find(|field| field.tag == *b"DATA");
            let number = number.and_then(|field| field.data.as_slice().first_chunk());
            let named = statics.first("id", row.get::<u32>("form_id")?)?;
            let model = match named {
                Some(named) => named.get::<Option<&str>>("model_path")?,
                None => None,
            };
            let key = model.and_then(|model| model_key(&format!("meshes/{model}")));
            if let (Some(number), Some(key)) = (number, key) {
                effects.models.insert(u32::from_le_bytes(*number), key);
            }
        }
        Ok(effects)
    }

    /// Lets come out of a model what comes out of the effects that it holds.
    fn put(&mut self, files: &GameFiles, own: &mut Own) {
        for (number, place) in std::mem::take(&mut own.holds) {
            let Some(key) = self.models.get(&number) else {
                debug!("there is no effect with the number {number}");
                continue;
            };
            let gives = self.known.entry(number).or_insert_with(|| {
                let read = files
                    .read(key)
                    .ok_or_else(|| eyre!("there is no such file"));
                match read.and_then(|file| game_files::motion::own(&file?)) {
                    Ok(effect) => effect.emitters,
                    Err(error) => {
                        warn!("the effect {key} is not seen: {error:#}");
                        Vec::new()
                    }
                }
            });
            let gives = gives.iter().cloned();
            own.emitters
                .extend(gives.map(|emitter| emitter.held_at(&place)));
        }
    }
}

fn open(config: &EngineConfig) -> Result<GameFiles> {
    let sources = crate::game_textures::sources(config)?;
    let sources = sources.ok_or_else(|| eyre!("the game is not found"))?;
    GameFiles::open(&sources, &["meshes"], model_key)
}

/// A model has come into the world.
fn appears(
    ready: On<WorldInstanceReady>,
    roots: Query<&WorldAssetRoot>,
    mut models: ResMut<Models>,
    mut commands: Commands,
    below: Below,
) {
    let Ok(root) = roots.get(ready.entity) else {
        return;
    };
    let key = root.0.path().and_then(|path| {
        let path = path.path().with_extension("nif");
        model_key(path.to_str()?)
    });
    let Some(key) = key.filter(|key| !key.contains("/actors/")) else {
        return;
    };
    match models.known.get(&key) {
        Some(Some(own)) => below.fit(&mut commands, ready.entity, own),
        Some(None) => {}
        None => {
            let waiting = models.wait.entry(key.clone()).or_default();
            waiting.push(ready.entity);
            if waiting.len() == 1 && models.ask.send(key).is_err() {
                // The thread has said why it ended.
                models.wait.clear();
            }
        }
    }
}

fn receive(mut models: ResMut<Models>, mut commands: Commands, below: Below) {
    while let Ok((key, own)) = models.answers.try_recv() {
        let waiting = models.wait.remove(&key);
        if let Some(own) = &own {
            debug!(
                "{key} moves: {} parts, {} textures, a lid: {}, particles: {}",
                own.parts.len(),
                own.flows.len(),
                own.lid.is_some(),
                own.emitters.len()
            );
            for entity in waiting.into_iter().flatten() {
                below.fit(&mut commands, entity, own);
            }
        }
        models.known.insert(key, own);
    }
}

/// What hangs below a thing.
#[derive(bevy::ecs::system::SystemParam)]
struct Below<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    nodes: Query<'w, 's, (&'static Name, &'static Transform)>,
}

impl Below<'_, '_> {
    /// Ties the movements of the model to the entities of this one. It can be gone by now.
    fn fit(&self, commands: &mut Commands, thing: Entity, own: &Arc<Own>) {
        let (mut parts, mut lid, mut tool) = (Vec::new(), Vec::new(), Vec::new());
        for entity in self.children.iter_descendants(thing) {
            let Ok((name, place)) = self.nodes.get(entity) else {
                continue;
            };
            let here = own.parts.iter().enumerate();
            let here = here.filter(|(_, (part, _))| part.node == name.as_str());
            parts.extend(here.map(|(number, _)| (number, entity, *place)));
            let lids = own.lid.iter().flat_map(|both| both.iter());
            if lids.clone().any(|motion| part_of(motion, name).is_some()) {
                lid.push((entity, name.clone(), *place));
            }
            if own
                .tools
                .iter()
                .any(|motion| part_of(motion, name).is_some())
            {
                tool.push((entity, name.clone(), *place));
            }
            let flows = own.flows.iter().enumerate();
            let flows = flows.filter(|(_, flow)| flow.shape == name.as_str());
            let flows: Vec<usize> = flows.map(|(number, _)| number).collect();
            if flows.is_empty() {
                continue;
            }
            // The shape itself is below the node with its name.
            for shape in std::iter::once(entity).chain(self.children.iter_descendants(entity)) {
                commands.entity(shape).try_insert(Flows {
                    own: own.clone(),
                    flows: flows.clone(),
                });
            }
        }
        if !own.emitters.is_empty() {
            let gives = crate::particles::Gives(own.clone());
            commands.entity(thing).try_insert(gives);
        }
        if !lid.is_empty() {
            commands.entity(thing).try_insert(Lid {
                own: own.clone(),
                parts: lid,
                is_open: false,
                moves: None,
            });
        }
        if let Some(project) = &own.project {
            let moves = crate::actor_behavior::Contraption(project.clone());
            commands.entity(thing).try_insert(moves);
        }
        if !tool.is_empty() {
            commands.entity(thing).try_insert(Tool {
                own: own.clone(),
                parts: tool,
            });
        }
        if !parts.is_empty() {
            let own = own.clone();
            commands.entity(thing).try_insert(Moves { own, parts });
        }
    }
}

fn turn(
    time: Res<Time<Virtual>>,
    eyes: Query<&GlobalTransform, With<StreamingCamera>>,
    // The size of a model is checked first, and that is the size at rest.
    things: Query<(&Moves, &GlobalTransform), Without<PendingAssetProfile>>,
    mut places: Query<&mut Transform>,
) {
    let Ok(eyes) = eyes.single() else { return };
    if time.is_paused() {
        return;
    }
    let (eyes, now) = (eyes.translation(), time.elapsed_secs());
    for (moves, place) in &things {
        if place.translation().distance_squared(eyes) > SEEN * SEEN {
            continue;
        }
        for (number, entity, rest) in &moves.parts {
            let (Some((part, clock)), Ok(mut place)) =
                (moves.own.parts.get(*number), places.get_mut(*entity))
            else {
                continue;
            };
            place.set_if_neq(placed(&part.at(clock.at(now)), rest));
        }
    }
}

fn placed(pose: &Pose, rest: &Transform) -> Transform {
    Transform {
        translation: pose.place.map_or(rest.translation, Vec3::from),
        rotation: pose.turn.map_or(rest.rotation, Quat::from_array),
        scale: pose.size.map_or(rest.scale, Vec3::splat),
    }
}

fn part_of<'a>(motion: &'a Motion, name: &Name) -> Option<&'a Part> {
    motion.parts.iter().find(|part| part.node == name.as_str())
}

/// The lid of what the player looks into is open.
fn lift(
    time: Res<Time<Real>>,
    bag: Res<Bag>,
    mut lids: Query<(&FormId, &mut Lid)>,
    mut places: Query<&mut Transform>,
    mut before: Local<Option<u32>>,
) {
    let now = bag.container();
    if *before != now {
        for (id, mut lid) in &mut lids {
            let is_open = now == Some(id.0);
            if lid.is_open != is_open {
                (lid.is_open, lid.moves) = (is_open, Some(0.0));
            }
        }
        *before = now;
    }
    for (_, mut lid) in &mut lids {
        let Some(since) = lid.moves else { continue };
        let Some([open, close]) = lid.own.lid.as_deref() else {
            continue;
        };
        let motion = if lid.is_open { open } else { close };
        let since = since + time.delta_secs();
        for (entity, name, rest) in &lid.parts {
            if let (Some(part), Ok(mut place)) = (part_of(motion, name), places.get_mut(*entity)) {
                *place = placed(&part.at(since.min(motion.seconds)), rest);
            }
        }
        let next = (since < motion.seconds).then_some(since);
        lid.moves = next;
    }
}

/// A material with a texture that can be moved. One made on top of another moves that one, so no
/// kind can be forgotten (as upstream's pull request 484 has it).
trait Flowing: Material {
    fn base(&self) -> &StandardMaterial;
    fn base_mut(&mut self) -> &mut StandardMaterial;
}

impl Flowing for StandardMaterial {
    fn base(&self) -> &StandardMaterial {
        self
    }

    fn base_mut(&mut self) -> &mut StandardMaterial {
        self
    }
}

impl<B: Flowing, E: MaterialExtension> Flowing for ExtendedMaterial<B, E> {
    fn base(&self) -> &StandardMaterial {
        self.base.base()
    }

    fn base_mut(&mut self) -> &mut StandardMaterial {
        self.base.base_mut()
    }
}

/// Moves the textures of what is in the picture. Many things share one look, which moves once.
fn flow<M: Flowing>(
    time: Res<Time<Virtual>>,
    shapes: Query<(&Flows, &MeshMaterial3d<M>, &ViewVisibility)>,
    mut looks: ResMut<Assets<M>>,
    mut done: Local<HashSet<AssetId<M>>>,
) {
    if time.is_paused() {
        return;
    }
    done.clear();
    let now = time.elapsed_secs();
    for (flows, look, seen) in &shapes {
        if !seen.get() || !done.insert(look.id()) {
            continue;
        }
        let Some(rest) = looks.get(look.id()).map(|look| look.base().uv_transform) else {
            continue;
        };
        let mut place = rest;
        for flow in flows.flows.iter().filter_map(|at| flows.own.flows.get(*at)) {
            if let Some(value) = flow.at(now) {
                shift(&mut place, flow.shift, value);
            }
        }
        // A look that is taken to be changed is sent to the graphics card again.
        if place != rest
            && let Some(mut look) = looks.get_mut(look.id())
        {
            look.base_mut().uv_transform = place;
        }
    }
}

fn shift(now: &mut Affine2, what: Shift, value: f32) {
    match what {
        Shift::Place(axis) => now.translation[axis] = value,
        Shift::Repeat(axis) => now.matrix2.col_mut(axis)[axis] = value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_looks_of_flames_have_a_texture_that_moves() {
        // Flames are drawn with the last two, which were forgotten once.
        fn is_moved<M: Flowing>() {}
        is_moved::<EffectPaletteMaterial>();
        is_moved::<NifDepthMaterial>();
        is_moved::<EffectPaletteDepthMaterial>();
        let mut look = StandardMaterial::default();
        shift(&mut look.base_mut().uv_transform, Shift::Place(1), 0.5);
        assert_eq!(look.base().uv_transform.translation, Vec2::new(0.0, 0.5));
    }

    #[test]
    fn a_shift_moves_only_its_own_side() {
        let mut now = Affine2::IDENTITY;
        shift(&mut now, Shift::Place(1), 0.25);
        shift(&mut now, Shift::Repeat(0), 2.0);
        assert_eq!(now.transform_point2(Vec2::ONE), Vec2::new(2.0, 1.25));
    }
}
