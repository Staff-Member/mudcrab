//! Things that move on their own: banners, wheels and pots over a fire, and the textures of water,
//! fire and mist that flow over their shapes.
//!
//! The game's own models say how ([`game_files::motion::own`]). Each model is read when it is seen
//! for the first time. What is far away or not in the picture stands still, as nobody sees it.
//!
//! STAND-IN(#1321): models with a behaviour file, such as traps and gates, do not move. Neither do
//! brightness and clearness change, and the shape in which a moving thing is solid stays.

use crate::{
    config::EngineConfig, nif_material::EffectPaletteMaterial, streaming::PendingAssetProfile,
    world::components::StreamingCamera,
};
use bevy::{
    math::Affine2,
    platform::collections::{HashMap, HashSet},
    prelude::*,
    world_serialization::{WorldAssetRoot, WorldInstanceReady},
};
use color_eyre::eyre::{Result, eyre};
use crossbeam_channel::{Receiver, Sender, unbounded};
use game_files::{
    files::{GameFiles, model_key},
    motion::{Own, Shift, own},
};
use std::sync::Arc;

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
                    receive,
                    turn,
                    flow::<StandardMaterial>,
                    flow::<EffectPaletteMaterial>,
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
                while let Ok(key) = asked.recv() {
                    let read = files
                        .read(&key)
                        .map(|file| file.and_then(|file| own(&file)));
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
                "{key} moves: {} parts, {} textures",
                own.parts.len(),
                own.flows.len()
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
        let mut parts = Vec::new();
        for entity in self.children.iter_descendants(thing) {
            let Ok((name, place)) = self.nodes.get(entity) else {
                continue;
            };
            let here = own.parts.iter().enumerate();
            let here = here.filter(|(_, (part, _))| part.node == name.as_str());
            parts.extend(here.map(|(number, _)| (number, entity, *place)));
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
            let pose = part.at(clock.at(now));
            let next = Transform {
                translation: pose.place.map_or(rest.translation, Vec3::from),
                rotation: pose.turn.map_or(rest.rotation, Quat::from_array),
                scale: pose.size.map_or(rest.scale, Vec3::splat),
            };
            place.set_if_neq(next);
        }
    }
}

/// A material with a texture that can be moved.
trait Flowing: Material {
    fn base(&mut self) -> &mut StandardMaterial;
}

impl Flowing for StandardMaterial {
    fn base(&mut self) -> &mut StandardMaterial {
        self
    }
}

impl Flowing for EffectPaletteMaterial {
    fn base(&mut self) -> &mut StandardMaterial {
        &mut self.base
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
        let Some(mut look) = looks.get_mut(look.id()) else {
            continue;
        };
        let look = look.base();
        for flow in flows.flows.iter().filter_map(|at| flows.own.flows.get(*at)) {
            if let Some(value) = flow.at(now) {
                shift(&mut look.uv_transform, flow.shift, value);
            }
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
    fn a_shift_moves_only_its_own_side() {
        let mut now = Affine2::IDENTITY;
        shift(&mut now, Shift::Place(1), 0.25);
        shift(&mut now, Shift::Repeat(0), 2.0);
        assert_eq!(now.transform_point2(Vec2::ONE), Vec2::new(2.0, 1.25));
    }
}
