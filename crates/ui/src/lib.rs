//! Shows the movies of the game's interface on the screen.
//!
//! [`Screen`] holds what is open. Everything in it is split into small pictures, which are painted
//! once and kept on the graphics card. They are laid over each other into one picture of the size
//! of the window, and only when something has changed. That picture goes over the finished frame.

mod pages;
mod pass;
mod rows;
#[cfg(test)]
mod tests;

use bevy::{
    camera::{RenderTarget, visibility::VisibilitySystems},
    prelude::*,
    render::extract_component::ExtractComponent,
    window::{PrimaryWindow, WindowRef},
};
use pages::Pages;
pub use rows::Rows;
use std::sync::Arc;
pub use ui_movie as movie;
pub use ui_movie::Library;
use ui_movie::{Player, pieces, player::Node, raster};

/// The camera over whose picture the interface is laid.
#[derive(Component, Clone, Copy, Debug, Default, ExtractComponent)]
pub struct ShowsInterface;

/// The most frames of a movie that go by at once after a long wait.
const MOST_FRAMES: u8 = 4;

/// One open movie.
pub struct Layer {
    pub name: String,
    /// Higher ones lie over lower ones.
    pub depth: i32,
    player: Player,
    is_visible: bool,
    /// Whether it hides the world and every movie below it.
    covers: bool,
    /// Seconds that have passed since the last frame of the movie.
    waited: f32,
    has_changed: bool,
}

impl Layer {
    pub fn player(&self) -> &Player {
        &self.player
    }

    /// To change it. What is shown is made anew afterwards, so ask only when there is a reason.
    pub fn change(&mut self) -> &mut Player {
        self.has_changed = true;
        &mut self.player
    }

    /// Hides the world and every movie below behind black.
    pub fn cover(&mut self) {
        self.has_changed |= !self.covers;
        self.covers = true;
    }

    pub fn is_visible(&self) -> bool {
        self.is_visible
    }

    pub fn show(&mut self, is_visible: bool) {
        self.has_changed |= self.is_visible != is_visible;
        self.is_visible = is_visible;
    }

    /// Changes one thing in it. Answers `false`, and shows nothing anew, if it is not there or is
    /// so already.
    fn set(&mut self, path: &str, set: impl FnOnce(&mut Node) -> bool) -> bool {
        let is_new = self.player.find_mut(path).is_some_and(set);
        self.has_changed |= is_new;
        is_new
    }

    /// Lets a text field say something.
    pub fn say(&mut self, path: &str, words: &str) -> bool {
        self.set(path, |node| node.say(words))
    }

    /// The same for text with marks for its looks.
    pub fn say_marked(&mut self, path: &str, marked: &str) -> bool {
        self.set(path, |node| {
            let is_new = node.text.as_deref() != Some(marked);
            if is_new {
                node.text = Some(marked.to_owned());
            }
            is_new
        })
    }

    pub fn set_visible(&mut self, path: &str, is_visible: bool) -> bool {
        self.set(path, |node| {
            let node = node.take();
            std::mem::replace(&mut node.is_visible, is_visible) != is_visible
        })
    }

    /// How much a part covers what is behind it, from 0 to 1.
    pub fn set_opacity(&mut self, path: &str, opacity: f32) -> bool {
        self.set(path, |node| {
            std::mem::replace(&mut node.take().tint.times[3], opacity) != opacity
        })
    }

    /// Moves something to the side, in pixels of the stage.
    pub fn set_x(&mut self, path: &str, x: f32) -> bool {
        self.set(path, |node| {
            std::mem::replace(&mut node.take().matrix.0[4], x) != x
        })
    }

    /// Moves something up or down.
    pub fn set_y(&mut self, path: &str, y: f32) -> bool {
        self.set(path, |node| {
            std::mem::replace(&mut node.take().matrix.0[5], y) != y
        })
    }

    /// Moves something down from its own place.
    pub fn move_down(&mut self, path: &str, by: f32) -> bool {
        self.set(path, |node| node.move_down(by))
    }

    /// Lets a clip stand between two labels, as a meter between empty and full.
    pub fn set_part(&mut self, path: &str, labels: [&str; 2], part: f32) -> bool {
        let is_new = self.player.go_between(path, labels, part);
        self.has_changed |= is_new;
        is_new
    }

    /// Puts a part that the movie knows by name into a clip, over all that is there.
    pub fn attach(&mut self, path: &str, part: &str, name: &str) -> bool {
        self.change().attach(path, part, name).is_some()
    }

    /// Takes something away.
    pub fn detach(&mut self, path: &str) -> bool {
        self.change().detach(path)
    }

    /// What nobody sees waits, so that no message is over before it was seen.
    fn advance(&mut self, seconds: f32) {
        if !self.is_visible {
            return;
        }
        let each = 1.0 / self.player.movie().frames_per_second.max(1.0);
        self.waited = (self.waited + seconds).min(each * f32::from(MOST_FRAMES));
        while self.waited >= each {
            self.waited -= each;
            self.has_changed |= self.player.advance();
        }
    }
}

/// Everything that is open, from the lowest to the highest.
#[derive(Resource, Default)]
pub struct Screen {
    library: Arc<Library>,
    layers: Vec<Layer>,
    has_changed: bool,
}

impl Screen {
    /// Sets the movies that can be opened, and closes everything.
    pub fn set_library(&mut self, library: Arc<Library>) {
        *self = Self {
            library,
            layers: Vec::new(),
            has_changed: true,
        };
    }

    pub fn library(&self) -> &Arc<Library> {
        &self.library
    }

    /// Opens a movie. `None` if there is no such one.
    pub fn open(&mut self, name: &str, depth: i32) -> Option<&mut Layer> {
        let movie = self.library.movie(name)?;
        let player = Player::new(self.library.clone(), movie);
        let layer = Layer {
            name: name.to_owned(),
            depth,
            player,
            is_visible: true,
            covers: false,
            waited: 0.0,
            has_changed: true,
        };
        let place = self.layers.partition_point(|other| other.depth <= depth);
        self.layers.insert(place, layer);
        self.layers.get_mut(place)
    }

    pub fn close(&mut self, name: &str) {
        let count = self.layers.len();
        self.layers.retain(|layer| layer.name != name);
        self.has_changed |= self.layers.len() != count;
    }

    pub fn layer(&self, name: &str) -> Option<&Layer> {
        self.layers.iter().find(|layer| layer.name == name)
    }

    pub fn layer_mut(&mut self, name: &str) -> Option<&mut Layer> {
        self.layers.iter_mut().find(|layer| layer.name == name)
    }

    fn take_change(&mut self) -> bool {
        let layers = self.layers.iter_mut();
        layers.fold(std::mem::take(&mut self.has_changed), |changed, layer| {
            changed | std::mem::take(&mut layer.has_changed)
        })
    }
}

pub struct InterfacePlugin;

impl Plugin for InterfacePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Screen>()
            .init_resource::<Pages>()
            .add_systems(
                PostUpdate,
                (play, lay_out)
                    .chain()
                    .in_set(ShowInterface)
                    .before(VisibilitySystems::CheckVisibility),
            )
            .add_plugins(pass::InterfacePassPlugin);
    }
}

/// When the movies go on and are split. Whoever changes them in the same frame comes before.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct ShowInterface;

fn play(time: Res<Time<Real>>, mut screen: ResMut<Screen>) {
    let seconds = time.delta_secs();
    for layer in &mut screen.bypass_change_detection().layers {
        layer.advance(seconds);
    }
}

/// How many pixels the picture under the interface has.
fn target_size(
    target: Option<&RenderTarget>,
    primary: Option<Entity>,
    windows: &Query<&Window>,
    images: Option<&Assets<Image>>,
) -> Option<UVec2> {
    match target {
        None | Some(RenderTarget::Window(WindowRef::Primary)) => {
            windows.get(primary?).ok().map(Window::physical_size)
        }
        Some(RenderTarget::Window(WindowRef::Entity(window))) => {
            windows.get(*window).ok().map(Window::physical_size)
        }
        Some(RenderTarget::Image(image)) => Some(images?.get(&image.handle)?.size()),
        Some(_) => None,
    }
}

fn lay_out(
    mut screen: ResMut<Screen>,
    mut pages: ResMut<Pages>,
    cameras: Query<Option<&RenderTarget>, With<ShowsInterface>>,
    primary: Query<Entity, With<PrimaryWindow>>,
    windows: Query<&Window>,
    images: Option<Res<Assets<Image>>>,
) {
    let size = cameras.iter().next().and_then(|target| {
        let primary = primary.iter().next();
        target_size(target, primary, &windows, images.as_deref())
    });
    let Some(size) = size.filter(|size| size.min_element() > 0) else {
        return;
    };
    let has_changed = screen.bypass_change_detection().take_change();
    if !has_changed && pages.size() == size {
        return;
    }
    add_all(&screen, &mut pages, size);
    if pages.is_full() {
        pages.forget();
        add_all(&screen, &mut pages, size);
        if pages.is_full() {
            let most = pages::MOST_PAGES;
            warn_once!("the interface needs more than {most} pages, a part is missing");
        }
    }
    pages.end();
}

fn add_all(screen: &Screen, pages: &mut Pages, size: UVec2) {
    let pixels = size.to_array().map(|side| side as usize);
    let cover = (screen.layers.iter()).rposition(|layer| layer.is_visible && layer.covers);
    pages.begin(size, cover.is_some());
    let seen = screen.layers.iter().skip(cover.unwrap_or(0)); // silent-ok: nothing hides any.
    for layer in seen.filter(|layer| layer.is_visible) {
        let view = raster::view(layer.player.movie().stage, pixels);
        let draws = layer.player.draws();
        let pieces = pieces::split(&screen.library, &draws, &view, pixels);
        pages.add(&screen.library, &pieces);
    }
}
