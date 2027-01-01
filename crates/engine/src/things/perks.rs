//! The perks of the player: O opens the skills, A and D go from skill to skill, W and S through the
//! perks of one, and E takes the marked perk.
//!
//! STAND-IN(#1321): the original shows the skills as stars in the sky; here only the words of its
//! menu are there. Of what perks change, the damage of weapons, the cost of spells, prices and locks
//! count, and the spells that some of them give do nothing yet.

use super::{Learned, Things, bag::BagInputSet};
use crate::{
    console::ConsoleState, conversation::Conversation, interface::SKILLS_MENU,
    physics::PlayerInput, saving::AppSavingExt, settings_ui::SettingsMenuState,
    vitals::PLAYER_BASE,
};
use bevy::{input::InputSystems, prelude::*};
use inventory_rules::{
    growth::{FIRST_SKILL, SKILLS},
    perk::{self, Question},
};
use serde::{Deserialize, Serialize};
use ui::{Screen, ShowInterface};

/// Over the HUD and below the console.
const DEPTH: i32 = 3;
const MENU: &str = "StatsMenuBaseInstance";

/// The perks that the player has, in the order in which they were taken.
#[derive(Resource, Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Perks(Vec<u32>);

impl Perks {
    pub(crate) fn contains(&self, perk: u32) -> bool {
        self.0.contains(&perk)
    }
}

/// A perk with its words.
#[derive(Debug, Clone, Default)]
pub(super) struct Told {
    pub name: String,
    pub words: String,
    pub perk: perk::Perk,
}

/// The open menu.
#[derive(Resource, Debug, Default)]
pub struct SkillsMenu {
    /// The skill and the perk that are marked.
    shows: Option<(usize, usize)>,
    /// The key that closed it must not do anything else, so the input goes back a frame later.
    closing: bool,
}

pub struct PerksPlugin;

impl Plugin for PerksPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SkillsMenu>()
            .init_resource::<Perks>()
            .add_saved(
                "perks",
                |world| world.resource::<Perks>().clone(),
                |world, perks| *world.resource_mut::<Perks>() = perks,
            )
            .add_systems(
                PreUpdate,
                (
                    know.run_if(resource_changed::<Perks>.or_else(resource_added::<Things>)),
                    choose.after(InputSystems).before(BagInputSet),
                )
                    .run_if(resource_exists::<Things>),
            )
            .add_systems(
                PostUpdate,
                draw.run_if(resource_exists::<Things>)
                    .run_if(resource_changed::<SkillsMenu>.or_else(resource_changed::<Perks>))
                    .before(ShowInterface),
            );
    }
}

/// A saved game brings its own perks.
fn know(perks: Res<Perks>, mut things: ResMut<Things>) {
    things.owned.clone_from(&perks.0);
}

impl Things {
    /// The first rank of this perk that the player does not have, or the last one.
    fn rank(&self, first: u32) -> u32 {
        let mut rank = first;
        // No perk has more ranks than this.
        for _ in 0..10 {
            let next = self.perks.get(&rank).and_then(|told| told.perk.next);
            match next.filter(|_| self.owned.contains(&rank)) {
                Some(next) => rank = next,
                None => break,
            }
        }
        rank
    }

    fn can_take(&self, perk: u32) -> bool {
        let Some(told) = self.perks.get(&perk) else {
            return false;
        };
        let skills = self.first_skills(PLAYER_BASE);
        let skill = |value: u32| {
            // silent-ok: a place among the skills always fits.
            let at = usize::try_from(value.checked_sub(FIRST_SKILL)?).ok()?;
            Some(skills.as_ref()?.get(at)? + self.growth.risen(at))
        };
        let has = |id| self.owned.contains(&id);
        !has(perk) && told.perk.is_open(skill, has)
    }

    /// A value after the changes of the perks of the player. `answer` is asked about the
    /// thing that takes part.
    pub(super) fn with_perks(
        &self,
        value: u8,
        start: f32,
        answer: impl Fn(&Question) -> Option<f32>,
    ) -> f32 {
        let owned = self.owned.iter().filter_map(|id| self.perks.get(id));
        let has = |id| self.owned.contains(&id);
        perk::changed(
            value,
            start,
            owned.map(|told| &told.perk),
            has,
            // Questions about the player themself but for their perks have no answer here.
            |about, question| (about == 1).then(|| answer(question)).flatten(),
        )
    }

    /// The same for picking a pocket. There the thing in it comes second, after its owner, who is
    /// not asked anything.
    pub(super) fn with_pocket_perks(&self, value: u8, start: f32, form: u32) -> f32 {
        let owned = self.owned.iter().filter_map(|id| self.perks.get(id));
        let keywords = self.keywords.get(&form);
        let answer = |about, question: &Question| {
            let holds = match question.function {
                _ if about != 2 => return None,
                perk::IS => question.about == form,
                perk::HAS_KEYWORD => keywords.is_some_and(|all| all.contains(&question.about)),
                _ => return None,
            };
            Some(f32::from(u8::from(holds)))
        };
        let has = |id| self.owned.contains(&id);
        perk::changed(value, start, owned.map(|told| &told.perk), has, answer)
    }
}

#[allow(clippy::too_many_arguments)]
fn choose(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    time: Res<Time<Virtual>>,
    (console, menu, talks): (
        Option<Res<ConsoleState>>,
        Option<Res<SettingsMenuState>>,
        Option<Res<Conversation>>,
    ),
    mut skills: ResMut<SkillsMenu>,
    (mut learned, mut perks): (ResMut<Learned>, ResMut<Perks>),
    mut things: ResMut<Things>,
    mut input: PlayerInput,
) {
    if skills.closing {
        skills.closing = false;
        input.give_back();
    }
    if console.is_some_and(|console| console.has_keys())
        || menu.is_some_and(|menu| menu.blocks_gameplay())
        || talks.is_some_and(|talks| talks.blocks_gameplay())
    {
        return;
    }
    let Some((skill, at)) = skills.shows else {
        let wants = keys.just_pressed(KeyCode::KeyO) && input.moves_player();
        if wants && !time.is_paused() {
            skills.shows = Some((0, 0));
            input.take();
        }
        return;
    };
    let nodes = things.trees.get(&skill).map_or(&[][..], Vec::as_slice);
    let count = nodes.len().max(1);
    if keys.any_just_pressed([KeyCode::Escape, KeyCode::Tab, KeyCode::KeyO]) {
        // The settings must not open with the same key.
        keys.clear_just_pressed(KeyCode::Escape);
        (skills.shows, skills.closing) = (None, true);
    } else if keys.any_just_pressed([KeyCode::KeyD, KeyCode::ArrowRight]) {
        skills.shows = Some(((skill + 1) % SKILLS, 0));
    } else if keys.any_just_pressed([KeyCode::KeyA, KeyCode::ArrowLeft]) {
        skills.shows = Some(((skill + SKILLS - 1) % SKILLS, 0));
    } else if keys.any_just_pressed([KeyCode::KeyW, KeyCode::ArrowUp]) {
        skills.shows = Some((skill, (at + 1) % count));
    } else if keys.any_just_pressed([KeyCode::KeyS, KeyCode::ArrowDown]) {
        skills.shows = Some((skill, (at + count - 1) % count));
    } else if keys.any_just_pressed([KeyCode::KeyE, KeyCode::Enter])
        && let Some(node) = nodes.get(at)
    {
        let rank = things.rank(node.perk);
        if learned.0.perk_points > 0 && things.can_take(rank) {
            learned.0.perk_points -= 1;
            things.growth = learned.0;
            things.owned.push(rank);
            perks.0.push(rank);
            info!("the player has the perk {rank:08X}");
        }
    }
}

fn draw(
    menu: Res<SkillsMenu>,
    things: Res<Things>,
    screen: Option<ResMut<Screen>>,
    mut is_open: Local<bool>,
) {
    let Some(mut screen) = screen else { return };
    let Some((skill, at)) = menu.shows else {
        if std::mem::take(&mut *is_open) {
            screen.close(SKILLS_MENU);
        }
        return;
    };
    if !*is_open && screen.open(SKILLS_MENU, DEPTH).is_none() {
        warn_once!("the skills are not shown: the game has no {SKILLS_MENU}");
        return;
    }
    *is_open = true;
    let Some(layer) = screen.layer_mut(SKILLS_MENU) else {
        return;
    };
    layer.change().go_to(MENU, "Perks", false);
    let name = things.skill_names.get(&skill).map_or("", String::as_str);
    let start = things.first_skills(PLAYER_BASE);
    let value = start.and_then(|skills| skills.get(skill).copied());
    let value = value.map(|value| value + things.growth.risen(skill));
    let value = value.map_or(String::new(), |value| format!("{value:.0}"));
    let (level, _) = things.level();
    let nodes = things.trees.get(&skill);
    let rank = nodes.and_then(|nodes| nodes.get(at));
    let rank = rank.map(|node| things.rank(node.perk));
    let told = rank.and_then(|rank| Some((rank, things.perks.get(&rank)?)));
    let (title, words, needs) = told.map_or_else(Default::default, |(rank, told)| {
        let needs = match (things.owned.contains(&rank), told.perk.needed_skill()) {
            (false, Some(needed)) => format!("{name} {needed:.0}"),
            _ => String::new(),
        };
        (told.name.clone(), told.words.clone(), needs)
    });
    let card = format!("{MENU}.DescriptionCardInstance");
    for (path, words) in [
        (format!("{card}.CardNameTextInstance"), title.as_str()),
        (format!("{card}.CardDescriptionTextInstance"), &words),
        (format!("{card}.SkillRequirementText"), &needs),
        (format!("{card}.firstSkillval"), &value),
        (format!("{card}.secondSkill"), ""),
        (format!("{card}.secondSkillval"), ""),
        (format!("{MENU}.TopPlayerInfo.FirstLastLabel"), name),
        (
            format!("{MENU}.TopPlayerInfo.LevelNumberLabel"),
            &level.to_string(),
        ),
        (
            format!("{MENU}.AddPerkTextInstance.AddPerkTextField"),
            &format!("Perks to increase: {}", things.growth.perk_points),
        ),
    ] {
        layer.say(&path, words);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inventory_rules::perk::{Change, How, Perk};

    fn two_ranks() -> Things {
        let told = |next, times| Told {
            perk: Perk {
                next,
                changes: vec![Change {
                    value: perk::DAMAGE,
                    how: How::Times(times),
                    when: Vec::new(),
                }],
                ..Perk::default()
            },
            ..Told::default()
        };
        Things {
            perks: [(1, told(Some(2), 1.5)), (2, told(None, 2.0))].into(),
            ..Things::default()
        }
    }

    #[test]
    fn the_ranks_follow_one_another() {
        let mut things = two_ranks();
        assert_eq!((things.rank(1), things.can_take(1)), (1, true));
        things.owned.push(1);
        assert_eq!((things.rank(1), things.can_take(1)), (2, false));
        things.owned.push(2);
        // The last one stays in the menu, and cannot be taken twice.
        assert_eq!((things.rank(1), things.can_take(2)), (2, false));
    }

    #[test]
    fn a_perk_makes_blows_harder() {
        let mut things = two_ranks();
        assert_eq!(things.players_blow(None), 1.0);
        things.owned.push(1);
        assert_eq!(things.players_blow(None), 1.5);
    }
}
