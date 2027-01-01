//! What a container and the player hold, as two lists between which things move.
//!
//! STAND-IN(#563): a plain panel. The look of the game's own menus comes with them.

use super::{
    Holders, PlayerMoved, Things,
    pages::{Pages, PagesPlugin},
};
use crate::{
    console::ConsoleState,
    papyrus_host::{ItemsMoved, PLAYER_REFERENCE},
    physics::PlayerInput,
    settings_ui::SettingsMenuState,
    sound::Hear,
};
use bevy::{input::InputSystems, prelude::*};
use inventory_rules::inventory::{Inventory, Stack};

const PANEL: Color = Color::srgba(0.03, 0.035, 0.045, 0.9);
const CHOSEN: Color = Color::srgba(0.45, 0.7, 1.0, 0.25);
const TEXT: Color = Color::srgb(0.9, 0.92, 0.95);
const TEXT_MUTED: Color = Color::srgb(0.58, 0.63, 0.7);
/// Lines of a list that fit.
const SHOWN: usize = 18;

/// The open panel. Without a container it shows what the player has.
#[derive(Resource, Debug, Default)]
pub struct Bag {
    shows: Option<Shows>,
    /// The key that closed it must not do anything else, so the input goes back a frame later.
    closing: bool,
}

#[derive(Debug)]
struct Shows {
    container: Option<(u32, String, Option<u32>)>,
    /// Whether the list is the player's.
    own: bool,
    marked: usize,
}

impl Bag {
    pub fn open(&mut self, reference: u32, name: String, closes: Option<u32>) {
        self.shows = Some(Shows {
            container: Some((reference, name, closes)),
            own: false,
            marked: 0,
        });
    }

    /// Whether Escape is for the lists, and not for the settings.
    pub fn has_escape(&self) -> bool {
        self.is_open() || self.closing
    }

    pub fn is_open(&self) -> bool {
        self.shows.is_some()
    }
}

/// The keys of the panel, before those of the menus.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct BagInputSet;

pub struct BagPlugin;

impl Plugin for BagPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(PagesPlugin)
            .init_resource::<Bag>()
            .add_systems(Startup, spawn_panel)
            .add_systems(
                PreUpdate,
                keys.after(InputSystems)
                    .in_set(BagInputSet)
                    .run_if(resource_exists::<Things>),
            )
            .add_systems(
                PostUpdate,
                draw.run_if(resource_exists::<Things>)
                    .run_if(resource_changed::<Bag>.or_else(resource_changed::<Holders>))
                    .before(bevy::ui::UiSystems::Content),
            );
    }
}

/// The stacks that the player may see, by kind and name.
fn listed(things: &Things, holds: &Inventory) -> Vec<Stack> {
    let named = |stack: &&Stack| {
        things
            .item(stack.form)
            .is_some_and(|item| !item.name.is_empty())
    };
    let mut stacks: Vec<_> = holds.stacks().iter().filter(named).copied().collect();
    stacks.sort_by(|a, b| {
        let order = |stack: &Stack| {
            let item = things.item(stack.form);
            item.map(|item| (item.kind, item.name.as_str()))
        };
        order(a).cmp(&order(b)).then(a.form.cmp(&b.form))
    });
    stacks
}

impl Shows {
    fn list<'a>(&self, holders: &'a Holders) -> Option<&'a Inventory> {
        match &self.container {
            Some((reference, ..)) if !self.own => holders.containers.get(reference),
            _ => Some(&holders.player),
        }
    }

    /// Moves `count` of a stack to the other side. What the player puts away stays the property of
    /// whom it was stolen from.
    fn give(&self, holders: &mut Holders, stack: Stack, count: u32) -> Option<PlayerMoved> {
        let (reference, ..) = self.container.as_ref()?;
        let Holders {
            player, containers, ..
        } = holders;
        let container = containers.get_mut(reference)?;
        let (from, to) = if self.own {
            (player, container)
        } else {
            (container, player)
        };
        let count = from.take(stack.form, count, stack.owner);
        to.add(stack.form, count, stack.owner);
        let (from, to) = if self.own {
            (PLAYER_REFERENCE, *reference)
        } else {
            (*reference, PLAYER_REFERENCE)
        };
        Some(PlayerMoved(ItemsMoved::between(
            Some(from),
            Some(to),
            stack.form,
            count,
        )))
    }
}

#[allow(clippy::too_many_arguments)]
fn keys(
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Virtual>>,
    mut bag: ResMut<Bag>,
    mut holders: ResMut<Holders>,
    mut input: PlayerInput,
    things: Res<Things>,
    (console, menu): (Option<Res<ConsoleState>>, Option<Res<SettingsMenuState>>),
    (mut hear, mut moved): (MessageWriter<Hear>, MessageWriter<PlayerMoved>),
    mut pages: ResMut<Pages>,
) {
    if console.is_some_and(|console| console.has_keys())
        || menu.is_some_and(|menu| menu.blocks_gameplay())
    {
        return;
    }
    if bag.closing {
        bag.closing = false;
        input.give_back();
    }
    if !bag.is_open() {
        if keys.just_pressed(KeyCode::KeyI) && input.moves_player() && !time.is_paused() {
            bag.shows = Some(Shows {
                container: None,
                own: true,
                marked: 0,
            });
            input.take();
        }
        return;
    }
    let pressed = |codes: [KeyCode; 2]| keys.any_just_pressed(codes);
    // Reading it must not count as a change, which would draw the panel in every frame.
    let Some(shows) = &bag.bypass_change_detection().shows else {
        return;
    };
    if pressed([KeyCode::Escape, KeyCode::Tab])
        || (shows.container.is_none() && keys.just_pressed(KeyCode::KeyI))
    {
        let closes = shows.container.as_ref().and_then(|(.., sound)| *sound);
        hear.write_batch(closes.map(Hear::near));
        bag.shows = None;
        bag.closing = true;
        return;
    }
    let stacks = shows.list(&holders).map(|list| listed(&things, list));
    let stacks = stacks.unwrap_or_default(); // silent-ok: a container that has gone is empty.
    let (own, marked) = (shows.own, shows.marked.min(stacks.len().saturating_sub(1)));
    if keys.just_pressed(KeyCode::KeyR) && !own {
        for stack in &stacks {
            moved.write_batch(shows.give(&mut holders, *stack, stack.count));
        }
        let first = stacks.first().and_then(|stack| things.item(stack.form));
        hear.write_batch(first.and_then(|item| item.taken).map(Hear::near));
    } else if pressed([KeyCode::KeyE, KeyCode::Enter])
        && shows.container.is_none()
        && let Some(stack) = stacks.get(marked)
        && things.books.contains_key(&stack.form)
    {
        pages.open(&things, &mut holders, stack.form, None);
    } else if pressed([KeyCode::KeyE, KeyCode::Enter])
        && shows.container.is_some()
        && let Some(stack) = stacks.get(marked)
    {
        let all = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
        // Gold never moves piece by piece.
        let all = all || stack.form == inventory_rules::inventory::GOLD;
        let count = if all { stack.count } else { 1 };
        moved.write_batch(shows.give(&mut holders, *stack, count));
        let item = things.item(stack.form);
        let sound = item.and_then(|item| if own { item.put } else { item.taken });
        hear.write_batch(sound.map(Hear::near));
    }
    let turns = shows.container.is_some()
        && keys.any_just_pressed([
            KeyCode::ArrowLeft,
            KeyCode::ArrowRight,
            KeyCode::KeyA,
            KeyCode::KeyD,
        ]);
    let line = if pressed([KeyCode::ArrowDown, KeyCode::KeyS]) {
        (marked + 1).min(stacks.len().saturating_sub(1))
    } else if pressed([KeyCode::ArrowUp, KeyCode::KeyW]) {
        marked.saturating_sub(1)
    } else {
        marked
    };
    if (turns || line != shows.marked)
        && let Some(shows) = &mut bag.shows
    {
        shows.marked = if turns { 0 } else { line };
        shows.own ^= turns;
    }
}

#[derive(Component)]
struct BagPanel;

fn spawn_panel(mut commands: Commands) {
    commands.spawn((
        BagPanel,
        Node {
            position_type: PositionType::Absolute,
            flex_direction: FlexDirection::Column,
            display: Display::None,
            left: percent(8),
            top: percent(12),
            width: percent(40),
            padding: UiRect::all(px(14)),
            row_gap: px(2),
            ..default()
        },
        BackgroundColor(PANEL),
        GlobalZIndex(20),
    ));
}

fn label(text: impl Into<String>, size: f32, color: Color) -> impl Bundle {
    (
        Text::new(text),
        TextFont::from_font_size(size),
        TextColor(color),
    )
}

fn draw(
    mut commands: Commands,
    bag: Res<Bag>,
    holders: Res<Holders>,
    things: Res<Things>,
    mut panel: Query<(Entity, &mut Node), With<BagPanel>>,
) {
    let Ok((panel, mut node)) = panel.single_mut() else {
        return;
    };
    let shown = bag.shows.as_ref();
    let display = if shown.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    if node.display != display {
        node.display = display;
    }
    commands.entity(panel).despawn_children();
    let Some((shows, list)) = shown.and_then(|shows| Some((shows, shows.list(&holders)?))) else {
        return;
    };
    let stacks = listed(&things, list);
    let marked = shows.marked.min(stacks.len().saturating_sub(1));
    let title = match &shows.container {
        Some((_, name, _)) if !shows.own => name.as_str(),
        _ => "Inventory",
    };
    let gold = holders.player.count(inventory_rules::inventory::GOLD);
    let held = holders.player.weight(|form| things.weight(form));
    let limit = match things.limit {
        Some(limit) => format!("/{limit:.0}"),
        None => String::new(),
    };
    commands.entity(panel).with_children(|parent| {
        parent.spawn(label(title, 22.0, TEXT));
        if stacks.is_empty() {
            parent.spawn(label("Empty", 16.0, TEXT_MUTED));
        }
        // The marked line stays in sight.
        let first = (marked + 1).saturating_sub(SHOWN);
        for (at, stack) in stacks.iter().enumerate().skip(first).take(SHOWN) {
            let Some(item) = things.item(stack.form) else {
                continue;
            };
            let count = match stack.count {
                1 => String::new(),
                count => format!(" ({count})"),
            };
            let stolen = match stack.owner {
                Some(_) => "  Stolen",
                None => "",
            };
            let color = if at == marked { CHOSEN } else { Color::NONE };
            let line = Node {
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(px(10), px(3)),
                ..default()
            };
            parent
                .spawn((line, BackgroundColor(color)))
                .with_children(|line| {
                    line.spawn(label(format!("{}{count}{stolen}", item.name), 17.0, TEXT));
                    let worth = format!("{}   {:.1}", item.value, things.weight(stack.form));
                    line.spawn(label(worth, 15.0, TEXT_MUTED));
                });
        }
        let below = stacks.len().saturating_sub(first + SHOWN);
        if below > 0 {
            parent.spawn(label(format!("{below} more below"), 13.0, TEXT_MUTED));
        }
        parent.spawn(label(
            format!("Gold {gold}    Weight {held:.0}{limit}"),
            14.0,
            TEXT_MUTED,
        ));
        let help = match (&shows.container, shows.own) {
            (None, _) => "E read a book    Tab close",
            (Some(_), true) => "E put in    Shift+E all of it    A/D other side    Tab close",
            (Some(_), false) => {
                "E take    Shift+E all of it    R take all    A/D other side    Tab close"
            }
        };
        parent.spawn(label(help, 13.0, TEXT_MUTED));
    });
}
