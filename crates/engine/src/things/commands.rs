//! Console commands for what the player has and can do. The names are those of the original.

use super::{Holders, Learns, PlayerMoved, Things};
use crate::{
    console::{AppConsoleExt, ConsoleCommand},
    papyrus_host::{ItemsMoved, PLAYER_REFERENCE},
};
use bevy::prelude::*;

const UNREAD: &str = "the things of the game are still read";

pub(super) fn register(app: &mut App) {
    app.add_console_command(ConsoleCommand::new(
        "AddItem",
        "AddItem <form ID in hexadecimal> <count>",
        "give the player an item",
        add_item,
    ))
    .add_console_command(ConsoleCommand::new(
        "AdvSkill",
        "AdvSkill <skill> <amount>",
        "let the player use a skill",
        advance_skill,
    ));
}

fn add_item(world: &mut World, args: &[&str]) -> Result<String, String> {
    let [form, count] = args else {
        return Err("usage: AddItem <form ID> <count>".into());
    };
    let form = u32::from_str_radix(form, 16).map_err(|error| format!("{form}: {error}"))?;
    let count = count.parse::<u32>();
    let count = count.map_err(|error| format!("the count: {error}"))?;
    let things = world.get_resource::<Things>().ok_or(UNREAD)?;
    let item = things.item(form);
    let name = item.ok_or("no item has this ID")?.name.clone();
    let mut holders = world.resource_mut::<Holders>();
    holders.player.add(form, count, None);
    let moved = ItemsMoved::between(None, Some(PLAYER_REFERENCE), form, count);
    world.write_message(PlayerMoved(moved));
    Ok(format!("{name} ({count})"))
}

fn advance_skill(world: &mut World, args: &[&str]) -> Result<String, String> {
    let [name, amount] = args else {
        return Err("usage: AdvSkill <skill> <amount>".into());
    };
    let amount = amount.parse::<f32>();
    let amount = amount.map_err(|error| format!("the amount: {error}"))?;
    if !amount.is_finite() || amount < 0.0 {
        return Err("the amount must be above zero".into());
    }
    let things = world.get_resource::<Things>().ok_or(UNREAD)?;
    let plain = |name: &str| name.replace([' ', '-'], "").to_lowercase();
    let mut names = things.skill_names.iter();
    let skill = names.find(|(_, known)| plain(known) == plain(name));
    let (skill, name) = skill.ok_or("no skill has this name")?;
    let (skill, words) = (*skill, format!("{name}: {amount}"));
    world.write_message(Learns::Use(skill, amount));
    Ok(words)
}
