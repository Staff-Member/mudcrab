//! The map: M shows the land from above with the places that the player knows, and a click or E on one
//! of them asks whether to travel there.
//!
//! The camera of the game stays where the player is, as what is loaded follows it. The map has its
//! own camera and its own land, and the world stands still meanwhile.
//!
//! STAND-IN(#1321): there is no local map, no mark of the player's own, no target of a quest, and no
//! clouds at the edge. How fast the map moves is this engine's own.

pub mod land;

use crate::{
    interface::{MAP, Pointer},
    messages::{Answer, MessageKeys, Question, Windows},
    physics::PlayerInput,
    places::{self, Outside, Places, Shown},
    streaming::ActiveSpace,
    sun::GameClock,
    things::{Above, Bag, Things},
    waiting::date_of,
    world::components::StreamingCamera,
};
use bevy::{
    asset::embedded_asset,
    camera::visibility::RenderLayers,
    core_pipeline::tonemapping::Tonemapping,
    input::{InputSystems, mouse::AccumulatedMouseMotion},
    prelude::*,
    window::PrimaryWindow,
};
use land::{Land, LandPlugin, Loads, place};
use map_rules::{Chart, picture};
use ui::{Layer, Screen, ShowInterface, ShowsInterface, movie::raster::view};

/// Over the HUD, and below the windows that ask something.
const DEPTH: i32 = 3;
/// The number of our question. Those of the scripts count from the bottom.
const QUESTION: u32 = u32::MAX;
const YES: i32 = 1;
/// The height of the picture that the camera sees, in degrees.
const VIEW: f32 = 50.0;
/// The part of its height that the camera moves in a second, and in a step of the wheel.
const PACE: f32 = 0.9;
const STEP: f32 = 0.08;
/// So near a mark has to be to be chosen, in pixels of the stage.
const REACH: f32 = 26.0;
/// The size of the pictures. The movie has 0.4 for its own marks, and the game's window makes them
/// larger again.
const SIZE: f32 = 1.0;
/// Below this line of the stage are the keys.
const BAR: f32 = 660.0;
/// The bar at the bottom, and its parts that have nothing to say yet.
const BOTTOM: &str = "Bottom";
const HIDDEN: [&str; 3] = [
    "LocalMapFader",
    "Bottom.LocalMapButton",
    "Bottom.JournalButton",
];
const HINTS: [(&str, &str); 3] = [
    ("LeftButton", "E  Travel"),
    ("PlayerLocButton", "Space  Your Place"),
    ("RightButton", "Tab  Exit"),
];
const LABEL: &str = "Label";
/// The frame in which the movie has the words of a chosen mark fully shown.
const CHOSEN: usize = 19;
const PLAYER: &str = "Player";

/// What the map shows while it is open.
#[derive(Debug)]
struct Open {
    chart: Chart,
    /// The point that the camera looks at, and how high it flies.
    at: [f32; 2],
    height: f32,
    player: Option<[f32; 3]>,
    places: Vec<Shown>,
    marked: Option<usize>,
    /// Where the game asks whether to travel.
    asks: Option<u32>,
    /// Whether the time stands still because of the map.
    pauses: bool,
}

impl Open {
    fn view(&self) -> Transform {
        let [east, north] = self.at;
        let south = north - self.chart.back(self.height);
        Transform::from_translation(place([east, south, self.height]))
            .looking_at(place([east, north, 0.0]), Vec3::Y)
    }

    fn go(&mut self, east: f32, north: f32) {
        self.at = self.chart.hold([self.at[0] + east, self.at[1] + north]);
    }

    fn rise(&mut self, steps: f32) {
        let [low, high] = self.chart.heights;
        self.height = (self.height * (1.0 + STEP * steps)).clamp(low, high);
    }
}

#[derive(Resource, Debug, Default)]
pub struct WorldMap {
    open: Option<Open>,
    /// The key that closed it must not do anything else, so the input goes back a frame later.
    closing: bool,
}

impl WorldMap {
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }
}

#[derive(Component)]
struct MapCamera;

pub struct WorldMapPlugin;

impl Plugin for WorldMapPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "shaders/world_map.wgsl");
        app.init_resource::<WorldMap>()
            .add_plugins(LandPlugin)
            .add_message::<Answer>()
            .add_message::<Question>()
            .add_systems(
                PreUpdate,
                (answer, use_keys)
                    .chain()
                    .after(InputSystems)
                    .before(MessageKeys)
                    .before(crate::conversation::ConversationInputSet)
                    .run_if(resource_exists::<Places>),
            )
            .add_systems(
                PostUpdate,
                (
                    fly.before(TransformSystems::Propagate),
                    draw.after(TransformSystems::Propagate)
                        .before(ShowInterface),
                )
                    .run_if(resource_exists::<Screen>),
            );
    }
}

/// Opens the map of the world where the player is, or was before they went into a house.
fn open(world: &mut World) {
    let outside = world
        .get_resource::<Outside>()
        .and_then(|outside| outside.0);
    let space = world.get_resource::<ActiveSpace>().copied();
    let here = outside.map(|(world, _)| world);
    let Some(here) = here.or_else(|| space?.worldspace_id) else {
        debug!("there is no map: it is not known where the player is");
        return;
    };
    let places = world.resource::<Places>();
    let root = places.root(here);
    let Some(charted) = places.charted(root) else {
        debug!("the world {root:08X} has no map");
        return;
    };
    let (chart, pieces) = (charted.chart, charted.land.clone());
    let player = outside.map(|(_, at)| at);
    let at = player.map_or_else(|| chart.middle(), |[east, north, _]| [east, north]);
    let shown = places::shown(world, root);
    let mut time = world.resource_mut::<Time<Virtual>>();
    let pauses = !time.is_paused();
    time.pause();
    info!("the map of {root:08X} with {} places", shown.len());
    world.resource_mut::<WorldMap>().open = Some(Open {
        chart,
        at: chart.hold(at),
        height: chart.heights[0],
        player,
        places: shown,
        marked: None,
        asks: None,
        pauses,
    });
    let server = world.resource::<AssetServer>().clone();
    world.resource_scope(|world, mut land: Mut<Land>| {
        land.open(&mut world.commands(), &server, &pieces);
    });
}

fn close(map: &mut WorldMap, time: &mut Time<Virtual>) {
    map.closing = true;
    if map.open.take().is_some_and(|open| open.pauses) {
        time.unpause();
    }
}

fn use_keys(
    mut commands: Commands,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    (motion, mut pointer): (Res<AccumulatedMouseMotion>, Pointer),
    (mut time, real): (ResMut<Time<Virtual>>, Res<Time<Real>>),
    ((console, menu, talks), bag, windows): (Above, Option<Res<Bag>>, Option<Res<Windows>>),
    mut map: ResMut<WorldMap>,
    mut input: PlayerInput,
) {
    let turned = pointer.turned();
    if map.closing {
        map.closing = false;
        input.give_back();
    }
    if console.is_some_and(|console| console.has_keys())
        || menu.is_some_and(|menu| menu.blocks_gameplay())
        || talks.is_some_and(|talks| talks.blocks_gameplay())
        || bag.is_some_and(|bag| bag.has_keys())
        || windows.is_some_and(|windows| windows.are_open())
    {
        return;
    }
    if !map.is_open() {
        if keys.just_pressed(KeyCode::KeyM) && input.moves_player() && !time.is_paused() {
            input.take();
            commands.queue(|world: &mut World| {
                open(world);
                let mut map = world.resource_mut::<WorldMap>();
                // Without a map the player goes on.
                map.closing = !map.is_open();
            });
        }
        return;
    }
    if keys.any_just_pressed([KeyCode::Escape, KeyCode::Tab, KeyCode::KeyM]) {
        // The settings must not open with the same key.
        keys.clear_just_pressed(KeyCode::Escape);
        close(&mut map, &mut time);
        return;
    }
    let Some(open) = map.open.as_mut() else {
        return;
    };
    let held = |codes: [KeyCode; 2]| f32::from(u8::from(keys.any_pressed(codes)));
    let east =
        held([KeyCode::KeyD, KeyCode::ArrowRight]) - held([KeyCode::KeyA, KeyCode::ArrowLeft]);
    let north = held([KeyCode::KeyW, KeyCode::ArrowUp]) - held([KeyCode::KeyS, KeyCode::ArrowDown]);
    let way = open.height * PACE * real.delta_secs().min(0.1);
    open.go(east * way, north * way);
    if buttons.pressed(MouseButton::Right) {
        // The land goes along with the mouse.
        let each = open.height * 0.0015;
        open.go(-motion.delta.x * each, motion.delta.y * each);
    }
    #[allow(clippy::cast_precision_loss, reason = "the wheel turns by one step")]
    open.rise(turned as f32);
    if keys.just_pressed(KeyCode::Space)
        && let Some([east, north, _]) = open.player
    {
        open.at = open.chart.hold([east, north]);
    }
    let chooses = keys.any_just_pressed([KeyCode::KeyE, KeyCode::Enter]) || pointer.clicks();
    if let Some(place) = open.marked.filter(|_| chooses) {
        let place = open.places[place].clone();
        commands.queue(move |world: &mut World| ask(world, &place));
    }
}

/// Asks whether to travel to a place, or says why that is not possible.
fn ask(world: &mut World, place: &Shown) {
    let word = |world: &World, name: &str| {
        let things = world.get_resource::<Things>();
        things.map_or(name, |things| things.word(name)).to_owned()
    };
    let refused = if place.can_travel {
        places::refused(world)
    } else {
        Some(word(world, "sNoFastTravelUndiscovered"))
    };
    let question = match refused {
        Some(reason) => {
            info!("no journey to {}: {reason}", place.name);
            Question::new(QUESTION, reason, Vec::new())
        }
        None => {
            if let Some(open) = &mut world.resource_mut::<WorldMap>().open {
                open.asks = Some(place.id);
            }
            let words = word(world, "sFastTravelConfirm").replace("%s", &place.name);
            let buttons = vec![(YES, word(world, "sYes")), (0, word(world, "sNo"))];
            Question::new(QUESTION, words, buttons)
        }
    };
    world.write_message(question);
}

/// Travels when the player has said yes.
fn answer(
    mut commands: Commands,
    mut answers: MessageReader<Answer>,
    mut map: ResMut<WorldMap>,
    mut time: ResMut<Time<Virtual>>,
) {
    for answer in answers.read().filter(|answer| answer.number == QUESTION) {
        let place = map.open.as_mut().and_then(|open| open.asks.take());
        let Some(place) = place.filter(|_| answer.button == YES) else {
            continue;
        };
        close(&mut map, &mut time);
        commands.queue(
            move |world: &mut World| match places::travel(world, place) {
                Ok(words) => info!("{words}"),
                Err(error) => warn!("nobody travels: {error}"),
            },
        );
    }
}

/// The camera of the game, which rests while the map is open.
type GameCamera = (With<StreamingCamera>, Without<MapCamera>);

/// Lets the camera of the map come, fly and go.
fn fly(
    mut commands: Commands,
    map: Res<WorldMap>,
    mut land: ResMut<Land>,
    pieces: Query<(Entity, &Loads)>,
    mut cameras: Query<(Entity, &mut Transform), With<MapCamera>>,
    mut others: Query<(Entity, &mut Camera), GameCamera>,
    mut is_open: Local<bool>,
) {
    let Some(open) = &map.open else {
        if std::mem::take(&mut *is_open) {
            land.close(&mut commands, &pieces);
            for (camera, _) in &cameras {
                commands.entity(camera).despawn();
            }
            for (entity, mut camera) in &mut others {
                camera.is_active = true;
                commands.entity(entity).insert(IsDefaultUiCamera);
            }
        }
        return;
    };
    // The game makes its camera anew with some settings, so this is looked at each time.
    for (entity, mut camera) in &mut others {
        if camera.is_active {
            camera.is_active = false;
            commands.entity(entity).remove::<IsDefaultUiCamera>();
        }
    }
    if let Some((_, mut camera)) = cameras.iter_mut().next() {
        camera.set_if_neq(open.view());
    } else if !std::mem::replace(&mut *is_open, true) {
        let [red, green, blue] = land::FAR;
        commands.spawn((
            MapCamera,
            Camera3d::default(),
            Camera {
                clear_color: ClearColorConfig::Custom(Color::srgb(red, green, blue)),
                ..default()
            },
            Projection::Perspective(PerspectiveProjection {
                fov: VIEW.to_radians(),
                near: 1_000.0,
                far: 900_000.0,
                ..default()
            }),
            Tonemapping::None,
            Msaa::Sample4,
            RenderLayers::layer(land::LAYER),
            IsDefaultUiCamera,
            ShowsInterface,
            open.view(),
        ));
    }
}

/// A mark on the stage: the picture, and where it lies.
struct Mark {
    place: usize,
    at: [f32; 2],
}

fn draw(
    mut map: ResMut<WorldMap>,
    clock: Option<Res<GameClock>>,
    cameras: Query<(&Camera, &GlobalTransform), With<MapCamera>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut screen: ResMut<Screen>,
    mut is_open: Local<bool>,
) {
    let Some(open) = map.bypass_change_detection().open.as_mut() else {
        if std::mem::take(&mut *is_open) {
            screen.close(MAP);
        }
        return;
    };
    let screen = screen.bypass_change_detection();
    if !*is_open {
        let Some(layer) = screen.open(MAP, DEPTH) else {
            warn_once!("the map has no marks: the game has no {MAP}");
            return;
        };
        prepare(layer, clock.as_deref());
        *is_open = true;
    }
    let (Some(layer), Ok((camera, view_from)), Some(window)) = (
        screen.layer_mut(MAP),
        cameras.single(),
        windows.iter().next(),
    ) else {
        return;
    };
    let size = window.physical_size().to_array().map(|side| side as usize);
    let Some(stage) = view(layer.player().movie().stage, size).back() else {
        return;
    };
    let mouse = window.physical_cursor_position();
    let mouse = mouse.map(|mouse| stage.apply(mouse.to_array()));
    let on_stage = |at: [f32; 3]| {
        // silent-ok: what lies behind the camera has no place on the stage.
        let at = camera.world_to_viewport(view_from, place(at)).ok()?;
        // Between two pixels each picture would be painted anew.
        let at = (at * window.scale_factor()).round();
        let at = stage.apply(at.to_array());
        ((-20.0..1_300.0).contains(&at[0]) && (-20.0..BAR).contains(&at[1])).then_some(at)
    };
    let mut marks = Vec::new();
    for (number, shown) in open.places.iter().enumerate() {
        let name = format!("Place{number}");
        let at = on_stage(shown.at);
        let Some((at, part)) = at.zip(part(shown)) else {
            if layer.player().find(&name).is_some() {
                layer.set_visible(&name, false);
            }
            continue;
        };
        put(layer, &name, &part, at);
        marks.push(Mark { place: number, at });
    }
    if let Some(at) = open.player.and_then(on_stage) {
        put(layer, PLAYER, "YouAreHereMarker", at);
    } else {
        layer.set_visible(PLAYER, false);
    }
    // Without a mouse the middle of the map chooses.
    let (from, reach) = mouse.map_or(([640.0, 360.0], REACH * 3.0), |mouse| (mouse, REACH));
    let marked = nearest(&marks, from, reach);
    open.marked = marked.map(|mark| mark.place);
    label(
        layer,
        marked.map(|mark| (&open.places[mark.place], mark.at)),
    );
}

/// The name of the picture of a place. Those that were only heard of have one of their own.
fn part(shown: &Shown) -> Option<String> {
    let picture = picture(shown.kind)?;
    Some(match shown.can_travel {
        true => picture.to_owned(),
        false => format!("{picture}Undiscovered"),
    })
}

fn nearest(marks: &[Mark], from: [f32; 2], reach: f32) -> Option<&Mark> {
    let far = |mark: &Mark| (mark.at[0] - from[0]).hypot(mark.at[1] - from[1]);
    let near = marks.iter().filter(|mark| far(mark) <= reach);
    near.min_by(|one, other| far(one).total_cmp(&far(other)))
}

/// Writes what stays the same while the map is open.
fn prepare(layer: &mut Layer, clock: Option<&GameClock>) {
    for part in HIDDEN {
        layer.set_visible(part, false);
    }
    for (button, words) in HINTS {
        layer.say(&format!("{BOTTOM}.{button}.textField"), words);
        layer.set_visible(&format!("{BOTTOM}.{button}.border"), false);
    }
    if let Some(clock) = clock {
        layer.say(&format!("{BOTTOM}.DateText"), &date_of(clock));
    }
}

/// Puts a picture on the map, or moves it.
fn put(layer: &mut Layer, name: &str, part: &str, at: [f32; 2]) {
    if layer.player().find(name).is_none() {
        if !layer.attach("", part, name) {
            debug!("the movie of the map has no {part}");
            return;
        }
        if let Some(node) = layer.change().find_mut(name) {
            let matrix = &mut node.take().matrix.0;
            (matrix[0], matrix[3]) = (SIZE, SIZE);
        }
    }
    layer.set_visible(name, true);
    layer.set_x(name, at[0]);
    layer.set_y(name, at[1]);
}

/// Writes the name of the chosen place beside it.
fn label(layer: &mut Layer, chosen: Option<(&Shown, [f32; 2])>) {
    let Some((shown, at)) = chosen else {
        layer.set_visible(LABEL, false);
        return;
    };
    if layer.player().find(LABEL).is_none() {
        if !layer.attach("", "MarkerButton", LABEL) {
            return;
        }
        layer.change().go_to_frame(LABEL, CHOSEN, false);
        // Only its words are used: the picture is there already.
        for part in ["ButtonArt", "Icon", "HitAreaClip"] {
            layer.set_visible(&format!("{LABEL}.{part}"), false);
        }
    }
    layer.set_visible(LABEL, true);
    layer.say(&format!("{LABEL}.TextClip.MarkerNameField"), &shown.name);
    layer.set_x(LABEL, at[0]);
    layer.set_y(LABEL, at[1]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened() -> Open {
        let chart = Chart {
            least: [-30.0, -40.0],
            most: [40.0, 15.0],
            heights: [50_000.0, 80_000.0],
            pitch: 50.0,
        };
        Open {
            chart,
            at: [0.0; 2],
            height: 50_000.0,
            player: None,
            places: Vec::new(),
            marked: None,
            asks: None,
            pauses: true,
        }
    }

    /// A system that asks for the same thing twice ends the game at its start.
    #[test]
    fn every_system_of_the_map_can_start() {
        let mut world = World::new();
        IntoSystem::into_system(answer).initialize(&mut world);
        IntoSystem::into_system(use_keys).initialize(&mut world);
        IntoSystem::into_system(fly).initialize(&mut world);
        IntoSystem::into_system(draw).initialize(&mut world);
        land::start_systems(&mut world);
    }

    #[test]
    fn the_camera_looks_north_and_down() {
        let ahead = opened().view().forward();
        assert!(ahead.x.abs() < 1e-4 && ahead.z < 0.0);
        assert!((ahead.y.asin().to_degrees() + 50.0).abs() < 0.1);
    }

    #[test]
    fn the_camera_stays_over_the_map() {
        let mut open = opened();
        open.go(1.0e9, -1.0e9);
        assert_eq!(open.at, [40.0 * 4_096.0, -40.0 * 4_096.0]);
        open.rise(100.0);
        assert_eq!(open.height, 80_000.0);
        open.rise(-100.0);
        assert_eq!(open.height, 50_000.0);
    }

    #[test]
    fn the_nearest_mark_is_chosen() {
        let mark = |place, x| Mark {
            place,
            at: [x, 0.0],
        };
        let marks = [mark(0, 30.0), mark(1, 12.0)];
        assert_eq!(nearest(&marks, [0.0; 2], 26.0).unwrap().place, 1);
        assert!(nearest(&marks, [200.0, 0.0], 26.0).is_none());
    }

    #[test]
    fn a_place_that_was_only_heard_of_looks_different() {
        let mut shown = Shown {
            id: 1,
            at: [0.0; 3],
            name: "Riverwood".into(),
            kind: 2,
            can_travel: true,
        };
        assert_eq!(part(&shown).as_deref(), Some("TownMarker"));
        shown.can_travel = false;
        assert_eq!(part(&shown).as_deref(), Some("TownMarkerUndiscovered"));
    }
}
