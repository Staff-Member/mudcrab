//! The open book, note or journal.
//!
//! STAND-IN(#563): a plain page. The book itself, its letters and its pictures come with the game's
//! own menus.

use super::{
    Holders, Things,
    bag::{Bag, BagInputSet},
};
use crate::{
    console::ConsoleState, physics::PlayerInput, settings_ui::SettingsMenuState,
    world::components::FormId,
};
use bevy::{input::InputSystems, prelude::*};
use inventory_rules::book::{Page, Side, fit};

const PAPER: Color = Color::srgba(0.82, 0.76, 0.62, 0.97);
const INK: Color = Color::srgb(0.13, 0.09, 0.06);
const INK_MUTED: Color = Color::srgb(0.38, 0.31, 0.23);
/// Letters that fit beside each other, and lines that fit below each other.
const COLUMNS: usize = 62;
const ROWS: usize = 24;
const LETTERS: f32 = 18.0;
/// The size that the texts of the game have without asking for another.
const USUAL_SIZE: f32 = 20.0;

/// What the player reads.
#[derive(Resource, Debug, Default)]
pub struct Pages {
    shows: Option<Open>,
    /// A thing in the world that the player takes after reading it.
    take: Option<FormId>,
    closing: bool,
}

#[derive(Debug)]
struct Open {
    /// `None` for one that the player has already.
    reference: Option<FormId>,
    name: String,
    pages: Vec<Page>,
    at: usize,
}

impl Pages {
    /// Opens a book. `false` if it is not one or has no words.
    pub fn open(
        &mut self,
        things: &Things,
        holders: &mut Holders,
        form: u32,
        reference: Option<u32>,
    ) -> bool {
        let Some(book) = things.books.get(&form) else {
            return false;
        };
        let pages = fit(book.pages(), COLUMNS, ROWS);
        if pages.is_empty() {
            return false;
        }
        holders.read.insert(form);
        self.shows = Some(Open {
            reference: reference.map(FormId),
            name: things
                .item(form)
                .map_or_else(String::new, |item| item.name.clone()),
            pages,
            at: 0,
        });
        true
    }

    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.shows.is_some()
    }

    /// The reference that the player took out of a book just closed.
    pub fn taken(&mut self) -> Option<u32> {
        self.take.take().map(|id| id.0)
    }
}

pub struct PagesPlugin;

impl Plugin for PagesPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Pages>()
            .add_systems(Startup, spawn_page)
            .add_systems(
                PreUpdate,
                keys.after(InputSystems)
                    .before(BagInputSet)
                    .run_if(resource_exists::<Things>),
            )
            .add_systems(
                PostUpdate,
                draw.run_if(resource_changed::<Pages>)
                    .before(bevy::ui::UiSystems::Content),
            );
    }
}

fn keys(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut pages: ResMut<Pages>,
    bag: Res<Bag>,
    mut input: PlayerInput,
    (console, menu): (Option<Res<ConsoleState>>, Option<Res<SettingsMenuState>>),
) {
    if console.is_some_and(|console| console.has_keys())
        || menu.is_some_and(|menu| menu.blocks_gameplay())
    {
        return;
    }
    if pages.closing {
        pages.closing = false;
        if !bag.is_open() {
            input.give_back();
        }
    }
    // Reading it must not count as a change, which would draw the page in every frame.
    let quiet = pages.bypass_change_detection();
    let Some(open) = &mut quiet.shows else {
        return;
    };
    let last = open.pages.len() - 1;
    let at = if keys.any_just_pressed([KeyCode::ArrowRight, KeyCode::KeyD]) {
        (open.at + 1).min(last)
    } else if keys.any_just_pressed([KeyCode::ArrowLeft, KeyCode::KeyA]) {
        open.at.saturating_sub(1)
    } else {
        open.at
    };
    let takes = keys.just_pressed(KeyCode::KeyE);
    let closes = takes || keys.any_just_pressed([KeyCode::Escape, KeyCode::Tab]);
    let turns = at != open.at;
    open.at = at;
    if closes {
        let open = pages.shows.take();
        pages.take = open.and_then(|open| open.reference).filter(|_| takes);
        pages.closing = true;
    } else if turns {
        pages.set_changed();
    }
    // Whatever lies below the page hears nothing of it.
    keys.clear();
}

#[derive(Component)]
struct PagePanel;

fn spawn_page(mut commands: Commands) {
    commands.spawn((
        PagePanel,
        Node {
            position_type: PositionType::Absolute,
            flex_direction: FlexDirection::Column,
            display: Display::None,
            left: percent(30),
            top: percent(8),
            width: percent(40),
            min_height: percent(80),
            padding: UiRect::all(px(28)),
            row_gap: px(2),
            ..default()
        },
        BackgroundColor(PAPER),
        GlobalZIndex(25),
    ));
}

fn draw(
    mut commands: Commands,
    pages: Res<Pages>,
    mut panel: Query<(Entity, &mut Node), With<PagePanel>>,
) {
    let Ok((panel, mut node)) = panel.single_mut() else {
        return;
    };
    commands.entity(panel).despawn_children();
    let Some(open) = &pages.shows else {
        node.display = Display::None;
        return;
    };
    node.display = Display::Flex;
    commands.entity(panel).with_children(|paper| {
        for line in open.pages.get(open.at).into_iter().flatten() {
            let side = match line.side {
                Side::Left => Justify::Left,
                Side::Middle => Justify::Center,
                Side::Right => Justify::Right,
            };
            // An empty line is as high as one with a letter.
            let first = if line.parts.is_empty() { " " } else { "" };
            paper
                .spawn((
                    Text::new(first),
                    TextLayout::justify(side),
                    TextFont::from_font_size(LETTERS),
                    TextColor(INK),
                ))
                .with_children(|words| {
                    for part in &line.parts {
                        let size = part.size.map_or(USUAL_SIZE, f32::from);
                        let size =
                            (LETTERS * size / USUAL_SIZE).clamp(LETTERS * 0.7, LETTERS * 2.0);
                        words.spawn((
                            TextSpan::new(part.words.clone()),
                            TextFont::from_font_size(size),
                            TextColor(INK),
                        ));
                    }
                });
        }
        let take = if open.reference.is_some() {
            "E take    "
        } else {
            ""
        };
        paper.spawn((
            Text::new(format!(
                "{}    {} / {}    A/D turn the page    {take}Tab close",
                open.name,
                open.at + 1,
                open.pages.len()
            )),
            TextFont::from_font_size(13.0),
            TextColor(INK_MUTED),
        ));
    });
}
