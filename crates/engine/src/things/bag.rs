//! What a container and the player hold, as lists between which things move.
//!
//! STAND-IN(#563): nothing can be a favourite yet.

mod screen;
mod shelves;

use super::{
    Holders, Learns, Offence, PlayerMoved, Things,
    craft::Made,
    pages::{Pages, PagesPlugin},
    shop::{Deal, SPEECH},
};
use crate::{
    console::ConsoleState,
    conversation::Conversation,
    interface::{MoviesAreHere, Pointer},
    objectives::ObjectiveNotice,
    papyrus_host::{ItemsMoved, PLAYER_REFERENCE},
    physics::PlayerInput,
    settings_ui::SettingsMenuState,
    sound::Hear,
    vitals::{PLAYER_BASE, Vitals},
};
use bevy::{
    input::{InputSystems, mouse::MouseWheel},
    prelude::*,
};
use inventory_rules::{
    crime::Crime,
    inventory::{GOLD, Inventory, Stack},
    worn::Places,
};
use shelves::{Shelf, View, listed};
use ui::ShowInterface;

/// The open lists. Without a container they show what the player has.
#[derive(Resource, Debug, Default)]
pub struct Bag {
    shows: Option<Shows>,
    /// The key that closed it must not do anything else, so the input goes back a frame later.
    closing: bool,
}

#[derive(Debug)]
struct Shows {
    container: Option<(u32, String, Option<u32>)>,
    /// The container is a shop.
    deal: Option<Deal>,
    /// It is a bench with this record, and its things are those that can be made.
    craft: Option<u32>,
    /// These are the pockets of somebody with this record.
    pocket: Option<u32>,
    shelf: Shelf,
    /// Whether the keys move through the shelves, and not through the things.
    on_shelves: bool,
    marked: usize,
}

impl Bag {
    pub fn open(&mut self, reference: u32, name: String, closes: Option<u32>) {
        self.shows = Some(Shows {
            container: Some((reference, name, closes)),
            deal: None,
            craft: None,
            pocket: None,
            shelf: Shelf::all(false),
            on_shelves: false,
            marked: 0,
        });
    }

    pub(super) fn trade(&mut self, (chest, name): (u32, String), deal: Deal) {
        self.open(chest, name, None);
        if let Some(shows) = &mut self.shows {
            shows.deal = Some(deal);
        }
    }

    pub(super) fn rob(&mut self, (reference, name): (u32, String), base: u32) {
        self.open(reference, name, None);
        if let Some(shows) = &mut self.shows {
            shows.pocket = Some(base);
        }
    }

    pub(super) fn craft(&mut self, reference: u32, name: String, base: u32) {
        self.open(reference, name, None);
        if let Some(shows) = &mut self.shows {
            shows.craft = Some(base);
        }
    }

    /// Whether the keys belong to the lists, also in the moment in which they close.
    pub fn has_keys(&self) -> bool {
        self.is_open() || self.closing
    }

    /// The container that stands open.
    pub fn container(&self) -> Option<u32> {
        let (reference, ..) = self.shows.as_ref()?.container.as_ref()?;
        Some(*reference)
    }

    pub fn is_open(&self) -> bool {
        self.shows.is_some()
    }
}

/// What the player wants to do with the lists.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wish {
    Close,
    /// Take everything out of a container, or put one of the own things down.
    TakeAll,
    /// Take, put away or read the chosen thing. `true` for the whole stack.
    Use(bool),
    Move(isize),
    Open(Shelf),
    ToShelves,
    ToThings,
}

/// The keys of the panel, before those of the menus.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct BagInputSet;

pub struct BagPlugin;

impl Plugin for BagPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(PagesPlugin)
            .init_resource::<Bag>()
            .add_message::<MouseWheel>()
            .add_systems(
                PreUpdate,
                keys.after(InputSystems)
                    .in_set(BagInputSet)
                    .run_if(resource_exists::<Things>),
            )
            .add_systems(
                PostUpdate,
                screen::draw
                    .run_if(resource_exists::<Things>)
                    .run_if(
                        resource_changed::<Bag>
                            .or_else(resource_changed::<Holders>)
                            .or_else(resource_added::<MoviesAreHere>),
                    )
                    .before(ShowInterface),
            );
    }
}

impl Shows {
    fn list<'a>(&self, own: bool, holders: &'a Holders) -> Option<&'a Inventory> {
        match &self.container {
            Some((reference, ..)) if !own => holders.containers.get(reference),
            _ => Some(&holders.player),
        }
    }

    /// Whose container the player robs. Shops and benches are none.
    fn robs(&self, things: &Things, holders: &Holders) -> Option<u32> {
        if self.deal.is_some() || self.craft.is_some() {
            return None;
        }
        let (reference, ..) = self.container.as_ref()?;
        let owner = things.lies(holders, *reference)?.owner;
        owner.filter(|_| things.is_of_others(owner))
    }

    /// Moves `count` of a stack to the other side. What the player puts away stays the property of
    /// whom it was stolen from.
    fn give(
        &self,
        holders: &mut Holders,
        own: bool,
        stack: Stack,
        count: u32,
    ) -> Option<PlayerMoved> {
        let (reference, ..) = self.container.as_ref()?;
        let Holders {
            player,
            containers,
            worn,
            ..
        } = holders;
        let container = containers.get_mut(reference)?;
        let (from, to) = if own {
            (player, container)
        } else {
            (container, player)
        };
        let count = from.take(stack.form, count, stack.owner);
        worn.keep(if own { from } else { to });
        to.add(stack.form, count, stack.owner);
        let (from, to) = if own {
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

/// What the keys and the mouse ask for.
fn wish(
    keys: &ButtonInput<KeyCode>,
    pointer: &Pointer,
    turned: isize,
    shows: &Shows,
    view: &View,
) -> Option<(Wish, usize)> {
    let marked = view.marked;
    let pressed = |codes: &[KeyCode]| keys.any_just_pressed(codes.iter().copied());
    let all = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let is_own = shows.container.is_none();
    if pressed(&[KeyCode::Escape, KeyCode::Tab])
        || (is_own && pressed(&[KeyCode::KeyI, KeyCode::KeyP]))
    {
        return Some((Wish::Close, marked));
    }
    let movie = screen::movie_of(shows);
    if let Some(row) = pointer.clicked(movie, &screen::SHELVES) {
        let line = screen::SHELVES.line(row, view.at, view.shelves.len())?;
        let shelf = view.shelves.get(line).copied().flatten()?;
        return Some((Wish::Open(shelf), 0));
    }
    if let Some(row) = pointer.clicked(movie, &screen::THINGS) {
        let line = screen::THINGS.line(row, marked, view.stacks.len())?;
        return Some((Wish::Use(all), line));
    }
    let uses = pressed(&[KeyCode::KeyE, KeyCode::Enter]);
    let wish = if pressed(&[KeyCode::KeyR]) {
        Wish::TakeAll
    } else if view.on_shelves && (uses || pressed(&[KeyCode::ArrowRight, KeyCode::KeyD])) {
        Wish::ToThings
    } else if uses {
        Wish::Use(all)
    } else if pressed(&[KeyCode::ArrowLeft, KeyCode::KeyA]) {
        Wish::ToShelves
    } else if pressed(&[KeyCode::ArrowDown, KeyCode::KeyS]) {
        Wish::Move(1)
    } else if pressed(&[KeyCode::ArrowUp, KeyCode::KeyW]) {
        Wish::Move(-1)
    } else if turned != 0 {
        Wish::Move(turned)
    } else {
        return None;
    };
    Some((wish, marked))
}

#[allow(clippy::too_many_arguments)]
fn keys(
    (keys, mut pointer): (Res<ButtonInput<KeyCode>>, Pointer),
    time: Res<Time<Virtual>>,
    mut bag: ResMut<Bag>,
    mut holders: ResMut<Holders>,
    mut input: PlayerInput,
    things: Res<Things>,
    (console, menu, talks): (
        Option<Res<ConsoleState>>,
        Option<Res<SettingsMenuState>>,
        Option<Res<Conversation>>,
    ),
    mut vitals: Option<ResMut<Vitals>>,
    (mut hear, mut moved): (MessageWriter<Hear>, MessageWriter<PlayerMoved>),
    (mut learns, mut offences): (MessageWriter<Learns>, MessageWriter<Offence>),
    mut notices: MessageWriter<ObjectiveNotice>,
    mut pages: ResMut<Pages>,
) {
    let turned = pointer.turned();
    if console.is_some_and(|console| console.has_keys())
        || menu.is_some_and(|menu| menu.blocks_gameplay())
    {
        return;
    }
    if bag.closing {
        bag.closing = false;
        if !talks.is_some_and(|talks| talks.blocks_gameplay()) {
            input.give_back();
        }
    }
    if !bag.is_open() {
        let shelf = if keys.just_pressed(KeyCode::KeyI) {
            Some(Shelf::all(true))
        } else {
            keys.just_pressed(KeyCode::KeyP).then(Shelf::spells)
        };
        if let Some(shelf) = shelf.filter(|_| input.moves_player() && !time.is_paused()) {
            bag.shows = Some(Shows {
                container: None,
                deal: None,
                craft: None,
                pocket: None,
                shelf,
                on_shelves: true,
                marked: 0,
            });
            input.take();
        }
        return;
    }
    // Sorting the lists is only worth it when the player does something.
    if keys.get_just_pressed().next().is_none() && !pointer.clicks() && turned == 0 {
        return;
    }
    // Reading it must not count as a change, which would draw the lists in every frame.
    let Some(shows) = &bag.bypass_change_detection().shows else {
        return;
    };
    let view = View::new(shows, &things, &holders);
    let Some((wish, marked)) = wish(&keys, &pointer, turned, shows, &view) else {
        return;
    };
    let own = view.shelf().own;
    let mut next = (view.shelf(), view.on_shelves, marked);
    match wish {
        Wish::Close => {
            let closes = shows.container.as_ref().and_then(|(.., sound)| *sound);
            hear.write_batch(closes.map(Hear::near));
            if let (Some(_), Some((bench, ..))) = (shows.craft, &shows.container) {
                holders.containers.remove(bench);
            }
            bag.shows = None;
            bag.closing = true;
            return;
        }
        Wish::TakeAll
            if shows.deal.is_some() || shows.craft.is_some() || shows.pocket.is_some() =>
        {
            return;
        }
        Wish::TakeAll if !own => {
            let list = shows.list(false, &holders);
            // silent-ok: a container that has gone is empty.
            let stacks = list.map(|list| listed(&things, list)).unwrap_or_default();
            let owner = shows.robs(&things, &holders);
            let got: Vec<_> = (stacks.iter().map(|stack| (stack.form, stack.count))).collect();
            let owner = owner.filter(|_| !got.is_empty());
            offences.write_batch(owner.map(|owner| things.theft(owner, &got)));
            for stack in &stacks {
                moved.write_batch(shows.give(&mut holders, false, *stack, stack.count));
            }
            let first = stacks.first().and_then(|stack| things.item(stack.form));
            hear.write_batch(first.and_then(|item| item.taken).map(Hear::near));
        }
        Wish::TakeAll if shows.container.is_none() && !view.shelf().magic => {
            let Some(stack) = view.stack().filter(|_| !view.on_shelves) else {
                return;
            };
            // Gold goes as a whole.
            let all = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
            let count = if all || stack.form == GOLD {
                stack.count
            } else {
                1
            };
            let count = holders.player.take(stack.form, count, stack.owner);
            let Holders { player, worn, .. } = &mut *holders;
            worn.keep(player);
            holders.drops.let_go(Stack { count, ..stack });
            let gone = ItemsMoved::between(Some(PLAYER_REFERENCE), None, stack.form, count);
            moved.write(PlayerMoved(gone));
            let item = things.item(stack.form);
            hear.write_batch(item.and_then(|item| item.put).map(Hear::near));
            let left = view.stacks.len() - usize::from(stack.count <= count);
            next.2 = marked.min(left.saturating_sub(1));
        }
        Wish::TakeAll => return,
        Wish::Use(all) => {
            next.1 = false;
            let Some(stack) = view.stacks.get(marked).copied() else {
                return;
            };
            if view.shelf().magic {
                if holders.worn.has(stack.form) {
                    holders.worn.take_off(stack.form);
                } else {
                    holders.worn.put_on(stack.form, Places::SPELL);
                }
            } else if shows.container.is_none() {
                if let Some(spell) = things.learn(&mut holders, stack.form) {
                    let words = format!("{}: {spell}", things.word("sSpellAdded"));
                    notices.write(ObjectiveNotice::words(words));
                    holders.player.take(stack.form, 1, stack.owner);
                    let gone = ItemsMoved::between(Some(PLAYER_REFERENCE), None, stack.form, 1);
                    moved.write(PlayerMoved(gone));
                    let left = view.stacks.len() - usize::from(stack.count <= 1);
                    next.2 = marked.min(left.saturating_sub(1));
                } else if things.books.contains_key(&stack.form) {
                    learns.write_batch(things.lesson(&holders, stack.form));
                    pages.open(&things, &mut holders, stack.form, None);
                } else if let Some((item, changes)) = things
                    .item(stack.form)
                    .and_then(|item| Some((item, things.changes(item)?)))
                {
                    let Some(vitals) = &mut vitals else { return };
                    let player = (PLAYER_REFERENCE, PLAYER_BASE);
                    for change in &changes {
                        vitals.change(&things, player, change);
                    }
                    holders.player.take(stack.form, 1, stack.owner);
                    let gone = ItemsMoved::between(Some(PLAYER_REFERENCE), None, stack.form, 1);
                    moved.write(PlayerMoved(gone));
                    hear.write_batch(item.used.map(Hear::near));
                    let left = view.stacks.len() - usize::from(stack.count <= 1);
                    next.2 = marked.min(left.saturating_sub(1));
                } else if let Some(item) = things.item(stack.form) {
                    let off = holders.worn.has(stack.form);
                    if off {
                        holders.worn.take_off(stack.form);
                    } else if !holders.worn.put_on(stack.form, item.places) {
                        return;
                    }
                    let sound = if off { item.put } else { item.taken };
                    hear.write_batch(sound.map(Hear::near));
                }
            } else if let (Some(base), Some((bench, ..))) = (shows.craft, &shows.container) {
                match things.make(&mut holders, base, stack.form) {
                    Made::Nothing => return,
                    Made::Lacks => {
                        let words = things.word("sLackRequiredToCreate").to_owned();
                        notices.write(ObjectiveNotice::words(words));
                        return;
                    }
                    Made::Thing(words, went, lesson) => {
                        notices.write(ObjectiveNotice::words(words));
                        moved.write_batch(went);
                        learns.write_batch(lesson);
                        let taken = things.item(stack.form).and_then(|item| item.taken);
                        hear.write_batch(taken.map(Hear::near));
                    }
                }
                // The materials may have been the last ones.
                let list = things.makeable(base, &holders.player);
                holders.containers.insert(*bench, list);
            } else {
                // Gold never moves piece by piece.
                let all = all || stack.form == GOLD;
                let mut count = if all { stack.count } else { 1 };
                if let (Some(deal), Some((chest, ..))) = (&shows.deal, &shows.container) {
                    let what = (stack.form, own, count);
                    let gold;
                    (count, gold) = deal.pay(&things, &mut holders, *chest, what);
                    if count == 0 {
                        let words = things.word("sNotEnoughGold").to_owned();
                        notices.write(ObjectiveNotice::words(words));
                        return;
                    }
                    if gold > 0 {
                        let sides = [Some(*chest), Some(PLAYER_REFERENCE)];
                        let [from, to] = if own { sides } else { [sides[1], sides[0]] };
                        moved.write(PlayerMoved(ItemsMoved::between(from, to, GOLD, gold)));
                    }
                    let price = deal.price(&things, stack.form, own).saturating_mul(count);
                    #[allow(clippy::cast_precision_loss, reason = "it is only practice")]
                    learns.write(Learns::Use(SPEECH, price as f32));
                }
                if let (Some(base), Some((reference, ..))) = (shows.pocket, &shows.container) {
                    if own {
                        let words = things.word("sInvalidPickpocket").to_owned();
                        notices.write(ObjectiveNotice::words(words));
                        return;
                    }
                    let Some(lesson) = things.slips_out(base, stack, count) else {
                        holders.wary.insert(*reference);
                        let words = things.word("sPickpocketFail").to_owned();
                        notices.write(ObjectiveNotice::words(words));
                        offences.write(Offence {
                            crime: Crime::Pickpocketing,
                            against: base,
                            silent: None,
                        });
                        bag.shows = None;
                        bag.closing = true;
                        return;
                    };
                    learns.write(lesson);
                }
                let owner = shows.robs(&things, &holders).filter(|_| !own);
                let theft = owner.map(|owner| things.theft(owner, &[(stack.form, count)]));
                offences.write_batch(theft);
                moved.write_batch(shows.give(&mut holders, own, stack, count));
                let item = things.item(stack.form);
                let sound = item.and_then(|item| if own { item.put } else { item.taken });
                hear.write_batch(sound.map(Hear::near));
            }
        }
        Wish::Move(step) if view.on_shelves => match view.neighbour(step) {
            Some(shelf) => next = (shelf, true, 0),
            None => return,
        },
        Wish::Move(step) => {
            let last = view.stacks.len().saturating_sub(1);
            next.2 = marked.saturating_add_signed(step).min(last);
        }
        Wish::Open(shelf) => next = (shelf, false, 0),
        Wish::ToShelves => next.1 = true,
        Wish::ToThings => next.1 = false,
    }
    if let Some(shows) = &mut bag.shows {
        (shows.shelf, shows.on_shelves, shows.marked) = next;
    }
}
