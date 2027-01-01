//! The journal: J shows the quests with what was written down about them and their objectives.
//!
//! STAND-IN(#1321): the pages of the statistics and of the system are empty, no quest can be made
//! the active one, and the conditions of a log entry are not asked.

use crate::{
    conditions::{EngineFacts, with_facts},
    console::ConsoleState,
    conversation::Conversation,
    interface::JOURNAL,
    objectives::{fill_in, objective_text},
    papyrus_host::WorldState,
    physics::PlayerInput,
    settings_ui::SettingsMenuState,
    sun::GameClock,
    things::{Bag, Things},
    waiting::date_of,
};
use bevy::{input::InputSystems, prelude::*};
use std::collections::BTreeMap;
use ui::{Rows, Screen, ShowInterface};

/// Over the HUD and below the console.
const DEPTH: i32 = 3;
const FRAME: &str = "QuestJournalFader.Menu_mc";
const TABS: [(&str, &str); 3] = [
    ("QuestsTab", "$QUESTS"),
    ("StatsTab", "$GENERAL STATS"),
    ("SystemTab", "$SYSTEM"),
];
/// The hints for keys that do nothing here yet.
const BUTTONS: [&str; 6] = [
    "Button1",
    "Button2",
    "Button3",
    "MouseButton1",
    "MouseButton2",
    "MouseButton3",
];
const PAGE: &str = "QuestJournalFader.Menu_mc.QuestsFader.Page_mc";
const QUESTS: Rows = Rows {
    list: "QuestJournalFader.Menu_mc.QuestsFader.Page_mc.TitleList_mc.List_mc",
    count: 17,
    chosen: 8,
};
const TASKS: usize = 12;

/// How an objective stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    Open,
    Completed,
    Failed,
}

/// A quest in the journal.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    title: String,
    /// What was written down last.
    log: String,
    /// The newest first.
    tasks: Vec<(String, Stands)>,
    is_over: bool,
}

#[derive(Resource, Debug, Default)]
pub struct Journal {
    entries: Vec<Entry>,
    marked: usize,
    is_open: bool,
    /// It was asked for, and is read next.
    wanted: bool,
    /// The key that closed it must not do anything else, so the input goes back a frame later.
    closing: bool,
}

pub struct JournalPlugin;

impl Plugin for JournalPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Journal>()
            .add_systems(
                PreUpdate,
                (
                    use_keys,
                    read.run_if(|journal: Res<Journal>| journal.wanted),
                )
                    .chain()
                    .after(InputSystems)
                    .before(crate::conversation::ConversationInputSet),
            )
            .add_systems(
                PostUpdate,
                // Parts of the movie come a frame after it opens, and have to be filled in as well.
                draw.run_if(|journal: Res<Journal>| journal.is_open || journal.is_changed())
                    .before(ShowInterface),
            );
    }
}

fn use_keys(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    time: Res<Time<Virtual>>,
    (console, menu, talks, bag): (
        Option<Res<ConsoleState>>,
        Option<Res<SettingsMenuState>>,
        Option<Res<Conversation>>,
        Option<Res<Bag>>,
    ),
    mut journal: ResMut<Journal>,
    mut input: PlayerInput,
) {
    if journal.closing {
        journal.closing = false;
        input.give_back();
    }
    if console.is_some_and(|console| console.has_keys())
        || menu.is_some_and(|menu| menu.blocks_gameplay())
        || talks.is_some_and(|talks| talks.blocks_gameplay())
        || bag.is_some_and(|bag| bag.has_keys())
    {
        return;
    }
    if !journal.is_open {
        if keys.just_pressed(KeyCode::KeyJ) && input.moves_player() && !time.is_paused() {
            (journal.is_open, journal.wanted) = (true, true);
            input.take();
        }
        return;
    }
    if keys.any_just_pressed([KeyCode::Escape, KeyCode::Tab, KeyCode::KeyJ]) {
        // The settings must not open with the same key.
        keys.clear_just_pressed(KeyCode::Escape);
        (journal.is_open, journal.closing) = (false, true);
    } else if keys.any_just_pressed([KeyCode::KeyS, KeyCode::ArrowDown]) {
        let last = journal.entries.len().saturating_sub(1);
        journal.marked = (journal.marked + 1).min(last);
    } else if keys.any_just_pressed([KeyCode::KeyW, KeyCode::ArrowUp]) {
        journal.marked = journal.marked.saturating_sub(1);
    }
}

/// Reads the quests of this moment.
fn read(world: &mut World) {
    let state = crate::papyrus_plugin::script_state(world).map(|state| state.clone());
    let entries = state.map(|state| with_facts(world, |facts| Ok(entries(&facts, &state))));
    let mut journal = world.resource_mut::<Journal>();
    (journal.wanted, journal.marked) = (false, 0);
    journal.entries = match entries {
        Some(Ok(entries)) => entries,
        Some(Err(error)) => {
            warn!("the journal is empty: {error}");
            Vec::new()
        }
        None => Vec::new(),
    };
}

/// The quests whose objectives were shown, those that are over at the end.
fn entries(facts: &EngineFacts<'_>, state: &WorldState) -> Vec<Entry> {
    let mut tasks = BTreeMap::<u32, Vec<(String, Stands)>>::new();
    let mut titles = BTreeMap::new();
    for ((quest, number), objective) in state.shown_objectives() {
        let Some(words) = objective_text(facts, quest, number) else {
            continue;
        };
        // A quest without a name only works in the background.
        let Some(title) = words.quest else { continue };
        titles.insert(quest, title);
        let stands = match (objective.failed, objective.completed) {
            (true, _) => Stands::Failed,
            (false, true) => Stands::Completed,
            (false, false) => Stands::Open,
        };
        let all = tasks.entry(quest).or_default();
        all.insert(0, (words.objective, stands));
    }
    let mut entries = Vec::new();
    for (quest, title) in titles {
        let progress = state.quest(quest);
        let fields = facts.fields(quest, "QUST");
        let log = progress.zip(fields).and_then(|(progress, fields)| {
            let done = |stage: i64| progress.stages_done.contains(&stage);
            last_words(fields.tagged(), done)
        });
        entries.push(Entry {
            title,
            log: log.map_or_else(String::new, |log| fill_in(facts, quest, &log)),
            tasks: tasks.remove(&quest).unwrap_or_default(), // silent-ok: it has one at least.
            is_over: progress.is_some_and(|progress| progress.completed),
        });
    }
    entries.sort_by(|a, b| (a.is_over, &a.title).cmp(&(b.is_over, &b.title)));
    entries
}

/// What is written down for the last of the stages that are done and say something.
fn last_words<'a>(
    fields: impl Iterator<Item = (&'a [u8; 4], &'a [u8])>,
    done: impl Fn(i64) -> bool,
) -> Option<String> {
    let (mut stage, mut last) = (None, None);
    for (tag, data) in fields {
        match tag {
            b"INDX" => {
                let number = data.first_chunk::<2>();
                stage = number.map(|number| i64::from(u16::from_le_bytes(*number)));
            }
            // After the stages the tags mean something else.
            b"QOBJ" | b"ANAM" => break,
            b"CNAM" => {
                let words = String::from_utf8_lossy(data);
                let words = words.trim_end_matches('\0').trim();
                let is_later = last.as_ref().is_none_or(|(at, _)| stage >= Some(*at));
                if let Some(stage) = stage.filter(|stage| done(*stage) && is_later)
                    && !words.is_empty()
                {
                    last = Some((stage, words.to_owned()));
                }
            }
            _ => {}
        }
    }
    last.map(|(_, words)| words)
}

fn draw(
    journal: Res<Journal>,
    (clock, things): (Option<Res<GameClock>>, Option<Res<Things>>),
    screen: Option<ResMut<Screen>>,
    mut is_open: Local<bool>,
) {
    let Some(mut screen) = screen else { return };
    if !journal.is_open {
        if std::mem::take(&mut *is_open) {
            screen.close(JOURNAL);
        }
        return;
    }
    if !*is_open {
        let Some(layer) = screen.open(JOURNAL, DEPTH) else {
            warn_once!("there is no journal: the game has no {JOURNAL}");
            return;
        };
        let movie = layer.change();
        // What is filled in would be lost if the fade began anew after its end.
        movie.go_to_end("QuestJournalFader");
        movie.go_to("QuestJournalFader.Menu_mc.QuestsFader", "forceFade", false);
        for (tab, words) in TABS {
            layer.say(&format!("{FRAME}.{tab}.textField"), words);
        }
        // It shows the keys of a controller, and there is only one page so far.
        layer.set_visible(&format!("{FRAME}.TabButtonHelp"), false);
        for button in BUTTONS {
            layer.set_visible(&format!("{FRAME}.BottomBar.ButtonRect.{button}"), false);
        }
        if let Some(clock) = &clock {
            layer.say(&format!("{FRAME}.BottomBar.DateText"), &date_of(clock));
        }
        if let Some((level, part)) = things.map(|things| things.level()) {
            let meter = format!("{FRAME}.BottomBar.LevelMeterRect");
            layer.say(&format!("{meter}.LevelNumberLabel"), &level.to_string());
            let bar = format!("{meter}.LevelProgressBar");
            layer.set_part(&bar, ["Empty", "Full"], part);
        }
        *is_open = true;
    }
    let Some(layer) = screen.layer_mut(JOURNAL) else {
        return;
    };
    let titles = journal.entries.iter().map(|entry| entry.title.clone());
    QUESTS.fill(layer, journal.marked, &titles.collect::<Vec<_>>());
    let marked = journal.entries.get(journal.marked);
    layer.set_visible(&format!("{PAGE}.NoQuestsText"), marked.is_none());
    // The movie's own script says it in these words, without a translation.
    layer.say(&format!("{PAGE}.NoQuestsText"), "No Active Quests");
    layer.set_visible(&format!("{PAGE}.objectivesHeader"), marked.is_some());
    layer.set_visible(&format!("{PAGE}.questTitleEndpieces"), marked.is_some());
    let (title, log) = marked.map_or(("", ""), |entry| (&entry.title, &entry.log));
    layer.say(&format!("{PAGE}.questTitleText"), &title.to_uppercase());
    layer.say(&format!("{PAGE}.questDescriptionText"), log);
    for row in 0..TASKS {
        let path = format!("{PAGE}.objectiveList.Entry{row}");
        let task = marked.and_then(|entry| entry.tasks.get(row));
        layer.set_visible(&path, task.is_some());
        let Some((words, stands)) = task else {
            continue;
        };
        let label = match stands {
            Stands::Open => "Normal",
            Stands::Completed => "Completed",
            Stands::Failed => "Failed",
        };
        layer.change().go_to(&path, label, false);
        layer.say(&format!("{path}.textField"), words);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_stage_that_says_something_is_in_the_journal() {
        let fields: [(&[u8; 4], &[u8]); 8] = [
            (b"INDX", &[10, 0, 0, 0]),
            (b"CNAM", b"First.\0"),
            (b"INDX", &[20, 0, 0, 0]),
            (b"CNAM", b"Second.\0"),
            (b"INDX", &[30, 0, 0, 0]),
            (b"CNAM", b"\0"),
            (b"QOBJ", &[5, 0]),
            (b"CNAM", b"Something else.\0"),
        ];
        let words = |done: &[i64]| last_words(fields.into_iter(), |stage| done.contains(&stage));
        assert_eq!(words(&[]), None);
        assert_eq!(words(&[10]).as_deref(), Some("First."));
        assert_eq!(words(&[10, 20, 30]).as_deref(), Some("Second."));
    }
}
