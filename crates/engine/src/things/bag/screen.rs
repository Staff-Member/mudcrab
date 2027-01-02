//! Shows the lists of things with the game's own movies, `inventorymenu.swf` and
//! `containermenu.swf`. Both have the same parts: the shelves, the things on the open one, a card
//! for the chosen thing, and a bar with the keys, the weight and the gold.
//!
//! STAND-IN(#569): the chosen thing is not shown in space, the bar does not
//! tell what a change of weapon or armour would do, and shelves without things are left out. The places of the keys in the
//! bar are this engine's own.

use super::{
    Bag, Holders, Shows, Things,
    shelves::{Shelf, View},
};
use crate::{
    interface::{CONTAINER, INVENTORY, MAGIC},
    papyrus_host::PLAYER_REFERENCE,
    vitals::{PLAYER_BASE, Vital, Vitals},
};
use bevy::prelude::*;
use inventory_rules::{
    inventory::{GOLD, Stack},
    item::{Kind, Strength},
    spell::{self, Casting, Spell},
    worn::Places,
};
use ui::{Layer, Library, Rows, Screen};

/// Over the HUD and below the console.
const DEPTH: i32 = 3;

const LISTS: &str = "Menu_mc.InventoryLists_mc";
const TITLE: &str = "Menu_mc.InventoryLists_mc.CategoriesListHolder.CategoryLabel.textField";
pub(super) const SHELVES: Rows = Rows {
    list: "Menu_mc.InventoryLists_mc.CategoriesListHolder.List_mc",
    count: 15,
    chosen: 7,
};
pub(super) const THINGS: Rows = Rows {
    list: "Menu_mc.InventoryLists_mc.ItemsListHolder.List_mc",
    count: 16,
    chosen: 9,
};
const CARD_HOLDER: &str = "Menu_mc.ItemCardFadeHolder_mc";
const CARD: &str = "Menu_mc.ItemCardFadeHolder_mc.ItemCard_mc";
const STEALS: &str = "Menu_mc.ItemCardFadeHolder_mc.StealTextInstance";
const BAR: &str = "Menu_mc.BottomBar_mc";
/// The notes for translators in the movie of containers.
const NOTES: &str = "TranslationBass";
const BUTTONS: usize = 4;
/// How far the picture of a key lies left of its words, and how far the next key is, on the stage.
const KEY_WIDTH: f32 = 28.0;
const BUTTON_GAP: f32 = 20.0;

/// What of the movie is open.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Open {
    movie: &'static str,
    on_shelves: bool,
}

pub(super) fn movie_of(shows: &Shows) -> &'static str {
    match shows.container {
        Some(_) => CONTAINER,
        None if shows.shelf.magic => MAGIC,
        None => INVENTORY,
    }
}

/// Runs when the lists may have changed.
pub(super) fn draw(
    bag: Res<Bag>,
    holders: Res<Holders>,
    things: Res<Things>,
    vitals: Option<Res<Vitals>>,
    screen: Option<ResMut<Screen>>,
    mut open: Local<Option<Open>>,
) {
    let Some(mut screen) = screen else { return };
    let wanted = bag.shows.as_ref().map(movie_of);
    if let Some(before) = open.filter(|before| Some(before.movie) != wanted) {
        screen.close(before.movie);
        *open = None;
    }
    let (Some(shows), Some(movie)) = (&bag.shows, wanted) else {
        return;
    };
    let library = screen.library().clone();
    if open.is_none() {
        let Some(layer) = screen.open(movie, DEPTH) else {
            warn!("the things are not shown: the game has no {movie}");
            return;
        };
        prepare(layer);
    }
    let Some(layer) = screen.layer_mut(movie) else {
        return;
    };
    let view = View::new(shows, &things, &holders);
    let now = Open {
        movie,
        on_shelves: view.on_shelves,
    };
    if *open != Some(now) {
        let label = match (*open, view.on_shelves) {
            (None, true) => "Panel1Show",
            (_, false) => "Panel2Show",
            (Some(_), true) => "Panel2Hide",
        };
        layer.change().go_to(LISTS, label, true);
        *open = Some(now);
    }
    fill(layer, &things, shows, &view);
    if let (Some(_), Some((chest, name, _))) = (&shows.deal, &shows.container) {
        let till = holders
            .containers
            .get(chest)
            .map_or(0, |till| till.count(GOLD));
        layer.say(TITLE, &format!("{name} ({till} {})", things.word("sGold")));
    }
    mark_worn(layer, &things, &holders, &view);
    let chosen = view.stack().filter(|_| !view.on_shelves);
    if let Some((base, stack)) = shows.craft.zip(chosen)
        && let Some(recipe) = things.recipe(base, stack.form, &holders.player)
    {
        layer.say(TITLE, &things.materials(recipe, &holders.player));
    }
    fill_card(layer, &things, chosen);
    if shows.deal.is_some() && !view.shelf().own {
        layer.set_visible(&format!("{CARD}.StolenTextInstance"), false);
    }
    if let Some((deal, stack)) = shows.deal.as_ref().zip(chosen) {
        let price = deal.price(&things, stack.form, view.shelf().own);
        layer.say(&format!("{CARD}.ItemValueText"), &price.to_string());
    }
    fill_state(layer, &things, &holders, &view);
    fill_health(layer, vitals.as_deref());
    let keys = match shows.craft {
        Some(_) => {
            let create = ["E", things.word("sCreate")];
            [create, ["Tab", "$Exit"]]
                .map(|key| key.map(str::to_owned))
                .to_vec()
        }
        None if shows.deal.is_some() => keys_of_shop(&things, &view),
        None => keys_of(&things, &view, view.shelves.contains(&None)),
    };
    fill_bar(layer, &library, &things, &holders, keys);
}

fn prepare(layer: &mut Layer) {
    for part in [STEALS, NOTES] {
        layer.set_visible(part, false);
    }
    for row in 0..THINGS.count {
        let icon = format!("{}.EquipIcon", THINGS.path(row));
        layer.set_visible(&format!("{icon}.FavoriteIconInstance"), false);
    }
    for at in 0..BUTTONS {
        layer.set_visible(&format!("{BAR}.Button{at}.border"), false);
    }
}

fn fill(layer: &mut Layer, things: &Things, shows: &Shows, view: &View) {
    let name = shows.container.as_ref().map(|(_, name, _)| name.as_str());
    layer.say(TITLE, name.unwrap_or_default()); // silent-ok: the player's own things have no title.
    let title = |shelf: &Option<Shelf>| shelf.map_or_else(String::new, |it| it.title(things));
    let titles: Vec<_> = view.shelves.iter().map(title).collect();
    SHELVES.fill(layer, view.at, &titles);
    // The last row would be behind the bar with the keys.
    layer.set_visible(&SHELVES.path(SHELVES.count - 1), false);
    for row in 0..SHELVES.count {
        let line = SHELVES.line(row, view.at, view.shelves.len());
        let is_line = line.is_some_and(|line| view.shelves.get(line) == Some(&None));
        let label = if is_line { "Divider" } else { "Normal" };
        layer.change().go_to(&SHELVES.path(row), label, false);
    }
    let names: Vec<_> = view.stacks.iter().map(|it| called(things, it)).collect();
    THINGS.fill(layer, view.marked, &names);
}

/// Shows what the player wears, and in which hand a weapon is.
fn mark_worn(layer: &mut Layer, things: &Things, holders: &Holders, view: &View) {
    for row in 0..THINGS.count {
        let line = THINGS.line(row, view.marked, view.stacks.len());
        let stack = line.and_then(|line| view.stacks.get(line));
        let worn = stack.filter(|stack| view.shelf().own && holders.worn.has(stack.form));
        let places = worn
            .and_then(|stack| things.item(stack.form))
            .map(|item| item.places)
            .or(worn.filter(|_| view.shelf().magic).map(|_| Places::SPELL));
        let label = match places {
            None => "None",
            Some(Places { body: 1.., .. }) => "Equipped",
            Some(Places { left: true, .. }) => "LeftAndRightEquip",
            Some(_) => "RightEquip",
        };
        let icon = format!("{}.EquipIcon", THINGS.path(row));
        layer.set_visible(&icon, worn.is_some());
        layer.change().go_to(&icon, label, false);
    }
}

fn called(things: &Things, stack: &Stack) -> String {
    let spell = || things.spell(stack.form).map(|spell| &spell.name);
    let name = things
        .item(stack.form)
        .map(|item| &item.name)
        .or_else(spell);
    let name = name.map_or("", |name| name); // silent-ok: only things with a name are in the lists.
    match stack.count {
        1 => name.to_owned(),
        count => format!("{name} ({count})"),
    }
}

/// A number without a fraction of nothing.
fn number(value: f32) -> String {
    let tenths = (value * 10.0).round() / 10.0;
    format!("{tenths}")
}

fn fill_card(layer: &mut Layer, things: &Things, stack: Option<Stack>) {
    if let Some((form, spell)) = stack.and_then(|it| Some((it.form, things.spell(it.form)?))) {
        fill_spell(layer, things, form, spell);
        return;
    }
    let item = stack.and_then(|stack| Some((stack, things.item(stack.form)?)));
    layer.set_visible(CARD_HOLDER, item.is_some());
    let Some((stack, item)) = item else {
        return;
    };
    let label = match item.kind {
        Kind::Weapon | Kind::Ammo => "Weapons_reg",
        Kind::Armor => "Apparel_reg",
        Kind::Potion | Kind::Scroll => "Potions_reg",
        Kind::Ingredient => "Ingredients_reg",
        Kind::Book => "Books_reg",
        Kind::Key | Kind::SoulGem | Kind::Light | Kind::Misc => "Misc_reg",
    };
    layer.change().go_to(CARD, label, false);
    // Both are what they are for the player, with the skills.
    let own = match item.kind {
        Kind::Weapon => things.own_damage(things.weapon(stack.form).map(|it| (stack.form, it))),
        Kind::Armor => things.players_armor(std::iter::once(stack.form)),
        _ => None,
    };
    let strength = match (item.strength, item.kind) {
        // silent-ok: without the skills the plain number is the best one.
        (Some(Strength::Damage(plain)), _) => {
            Some(("WeaponDamageValue", Some(own.unwrap_or(plain))))
        }
        (Some(Strength::Armor(plain)), _) => {
            Some(("ApparelArmorValue", Some(own.unwrap_or(plain))))
        }
        // The card still has the number of the one before.
        (None, Kind::Weapon | Kind::Ammo) => Some(("WeaponDamageValue", None)),
        (None, Kind::Armor) => Some(("ApparelArmorValue", None)),
        (None, _) => None,
    };
    let strength = strength.map(|(field, value)| {
        let words = value.map(|value| number(value.round()));
        (field, words.unwrap_or_default()) // silent-ok: nothing is known, so nothing is said.
    });
    let texts = [
        ("ItemText.ItemTextField", called(things, &stack)),
        ("ItemWeightText", number(item.weight)),
        ("ItemValueText", item.value.to_string()),
    ];
    for (field, words) in texts.into_iter().chain(strength) {
        layer.say(&format!("{CARD}.{field}"), &words);
    }
    let effects = things.describe(&item.effects);
    layer.say(&format!("{CARD}.PotionsLabel"), &effects);
    layer.set_visible(&format!("{CARD}.PotionsLabel"), !effects.is_empty());
    let is_stolen = stack.owner.is_some();
    layer.set_visible(&format!("{CARD}.StolenTextInstance"), is_stolen);
    let unknown = [
        "SkillTextInstance",
        "EffectLabel0",
        "EffectLabel1",
        "EffectLabel2",
        "EffectLabel3",
        "PoisonInstance",
        "ButtonRect",
    ];
    for part in unknown {
        layer.set_visible(&format!("{CARD}.{part}"), false);
    }
}

/// The card of a spell: what it does, and what it costs the player.
///
/// STAND-IN(#569): how much practice it asks for is not shown yet.
fn fill_spell(layer: &mut Layer, things: &Things, form: u32, spell: &Spell) {
    layer.set_visible(CARD_HOLDER, true);
    let lasts = spell.casting == Casting::Lasting;
    let (label, cost_field) = match (spell.kind, lasts) {
        (spell::Kind::Spell, false) => ("Magic_reg", "MagicCostValue"),
        (spell::Kind::Spell, true) => ("Magic_time_label", "MagicCostTimeValue"),
        _ => ("Power_reg", "MagicCostValue"),
    };
    layer.change().go_to(CARD, label, false);
    // silent-ok: a spell whose cost nobody knows is free, as in casting it.
    let cost = things.spell_cost(form, PLAYER_BASE).unwrap_or(0.0);
    let texts = [
        ("ItemText.ItemTextField", spell.name.clone()),
        ("MagicEffectsLabel", things.describe(&spell.effects)),
        (cost_field, number(cost.round())),
    ];
    for (field, words) in texts {
        layer.say(&format!("{CARD}.{field}"), &words);
    }
    for part in [
        "SkillLevelLabel",
        "SkillLevelText",
        "StolenTextInstance",
        "ButtonRect",
    ] {
        layer.set_visible(&format!("{CARD}.{part}"), false);
    }
}

/// What the keys do in a shop.
fn keys_of_shop(things: &Things, view: &View) -> Vec<[String; 2]> {
    let deals = view.stack().filter(|_| !view.on_shelves);
    let word = if view.shelf().own { "sSell" } else { "sBuy" };
    let deals = deals.map(|_| ["E", things.word(word)]);
    let keys = deals.into_iter().chain([["Tab", "$Exit"]]);
    keys.map(|key| key.map(str::to_owned)).collect()
}

/// What the keys do at the moment, by the names that the movies give to their pictures.
fn keys_of(things: &Things, view: &View, is_container: bool) -> Vec<[String; 2]> {
    let mut keys = Vec::new();
    let mut add = |key: &str, words: &str| keys.push([key.to_owned(), words.to_owned()]);
    if let Some(stack) = view.stack().filter(|_| !view.on_shelves) {
        match (is_container, view.shelf().own) {
            (true, true) => add("E", things.word("sPlace")),
            (true, false) => add("E", things.word("sTake")),
            (false, _) if view.shelf().magic => add("E", "$Equip"),
            (false, _) if things.books.contains_key(&stack.form) => add("E", things.word("sRead")),
            (false, _) => {
                let item = things.item(stack.form);
                if item.is_some_and(|item| item.places != Places::default()) {
                    add("E", "$Equip");
                } else if let Some(item) = item.filter(|item| things.changes(item).is_some()) {
                    add("E", if item.is_food { "$Eat" } else { "$Use" });
                }
            }
        }
    }
    if !is_container && !view.shelf().magic && !view.on_shelves && view.stack().is_some() {
        add("R", "$Drop");
    }
    if is_container && !view.shelf().own && !view.stacks.is_empty() {
        add("R", things.word("sTakeAll"));
    }
    add("Tab", "$Exit");
    keys
}

/// Shows what of the player the chosen thing is about: the armour, the damage or neither.
fn fill_state(layer: &mut Layer, things: &Things, holders: &Holders, view: &View) {
    let card = format!("{BAR}.PlayerInfoCard_mc");
    let stack = view.stack().filter(|_| !view.on_shelves);
    let kind = stack.and_then(|stack| Some(things.item(stack.form)?.kind));
    let (label, state) = match kind {
        Some(Kind::Weapon | Kind::Ammo) => {
            let weapon = things.held_weapon(holders);
            let weapon = weapon.as_ref().map(|(form, weapon)| (*form, weapon));
            let damage = things.own_damage(weapon);
            ("Weapon", Some(("DamageValue", damage)))
        }
        Some(Kind::Armor) => {
            let armor = things.players_armor(holders.worn.forms());
            ("Armor", Some(("ArmorRatingValue", armor)))
        }
        _ => ("Default", None),
    };
    layer.change().go_to(&card, label, false);
    if let Some((field, Some(value))) = state {
        layer.say(&format!("{card}.{field}"), &number(value.round()));
    }
    // Only a game with hunger and cold has them.
    for part in ["WarmthRatingLabel", "WarmthRatingValue"] {
        layer.set_visible(&format!("{card}.{part}"), false);
    }
}

fn fill_health(layer: &mut Layer, vitals: Option<&Vitals>) {
    let health = vitals.and_then(|vitals| vitals.of(PLAYER_REFERENCE, Vital::Health));
    let part = health.map_or(1.0, |pool| pool.part());
    let meter = format!("{BAR}.PlayerInfoCard_mc.HealthRect.MeterInstance");
    layer.change().go_to_frame(&meter, 0, false);
    layer.set_part(&format!("{meter}.Meter_mc"), ["Empty", "Full"], part);
}

/// `keys` are what the keys do at the moment.
fn fill_bar(
    layer: &mut Layer,
    library: &Library,
    things: &Things,
    holders: &Holders,
    keys: Vec<[String; 2]>,
) {
    let card = format!("{BAR}.PlayerInfoCard_mc");
    let gold = holders.player.count(GOLD);
    let held = holders.player.weight(|form| things.weight(form));
    let limit = things.carries().map(|limit| format!("/{limit:.0}"));
    let limit = limit.unwrap_or_default(); // silent-ok: nobody knows how much the player can carry.
    layer.say(&format!("{card}.PlayerGoldValue"), &gold.to_string());
    layer.say(
        &format!("{card}.CarryWeightValue"),
        &format!("{held:.0}{limit}"),
    );
    let mut x = None;
    for at in 0..BUTTONS {
        let button = format!("{BAR}.Button{at}");
        let picture = format!("{button}.key");
        layer.detach(&picture);
        let key = keys.get(at);
        layer.set_visible(&button, key.is_some());
        let Some([key, words]) = key else { continue };
        if layer.attach(&button, key, "key") {
            layer.set_x(&picture, -KEY_WIDTH);
        }
        layer.say(&format!("{button}.textField"), words);
        let begin = layer.player().find(&button).map(|it| it.matrix.0[4]);
        let begin = x.or(begin).unwrap_or_default(); // silent-ok: the movie has no such button.
        layer.set_x(&button, begin);
        let text = layer.player().find(&format!("{button}.textField"));
        let end = text.and_then(|text| text.text_end(library));
        x = Some(begin + end.unwrap_or(0.0) + BUTTON_GAP + KEY_WIDTH);
    }
}
