use super::*;
use crate::{
    conditions::StoryMember,
    papyrus_host::{HostConfig, MemoryForms, QuestState},
};
use condition_rules::FormId;
use std::rc::Rc;
use tempfile::TempDir;

const CHEST: u32 = 0x1000;
const QUEST: u32 = 0x2000;
const STONE: u32 = 0x3000;

/// A script that counts its updates.
const KEEPER: &str = r#"
local Script = {}
Script.__index = Script
Script.__name = "Keeper"
Script.__parent = "Form"
Script.__autoState = "waiting"
Script.__types = { ["::count_var"] = "Int", ["::held_var"] = "Form" }
function Script.new(runtime)
    return setmetatable({ __runtime = runtime, __state = Script.__autoState }, Script)
end
Script["OnUpdate"] = function(self) self["::count_var"] = self["::count_var"] + 1 end
Script["Sleeps"] = function(self) self.__runtime:wait(5) end
return Script
"#;
const FORM: &str = r#"
local Script = {}
Script.__index = Script
Script.__name = "Form"
Script.__parent = ""
Script.__autoState = ""
function Script.new(runtime) return setmetatable({ __runtime = runtime }, Script) end
return Script
"#;

fn scripts() -> TempDir {
    let folder = TempDir::new().unwrap();
    std::fs::write(folder.path().join("keeper.luau"), KEEPER).unwrap();
    std::fs::write(folder.path().join("form.luau"), FORM).unwrap();
    folder
}

fn host(folder: &TempDir) -> PapyrusHost {
    PapyrusHost::new(
        HostConfig::new(folder.path()),
        Rc::new(MemoryForms::default()),
    )
    .unwrap()
}

/// Through the text of a file and into a game that went on differently.
fn again(folder: &TempDir, host: &PapyrusHost) -> PapyrusHost {
    let text = serde_json::to_string(&host.saved().unwrap()).unwrap();
    let other = self::host(folder);
    other.new_object(STONE, "Keeper", &[], "Form").unwrap();
    other.world().items.insert((CHEST, STONE), 99);
    other.restore(serde_json::from_str(&text).unwrap()).unwrap();
    other
}

#[test]
fn scripts_come_back_with_their_variables_and_what_they_share() {
    let folder = scripts();
    let host = host(&folder);
    let chest = host.new_object(CHEST, "Keeper", &[], "Form").unwrap();
    let quest = host.new_object(QUEST, "Keeper", &[], "Form").unwrap();
    let list = host.lua().create_table().unwrap();
    list.raw_set("__papyrus_length", 3).unwrap();
    list.raw_set(1, "first").unwrap();
    list.raw_set(3, quest.clone()).unwrap();
    for object in [&chest, &quest] {
        object.raw_set("::list_var", list.clone()).unwrap();
    }
    chest.raw_set("::count_var", 7).unwrap();
    chest.raw_set("::far_var", f64::INFINITY).unwrap();
    chest.raw_set("__state", "open").unwrap();
    let proxy: Function = host.runtime().get("proxy").unwrap();
    let stone: Table = proxy.call((host.runtime().clone(), STONE, "Form")).unwrap();
    chest.raw_set("::held_var", stone).unwrap();

    let other = again(&folder, &host);
    assert!(other.script_object(STONE, "Keeper").is_none());
    let chest = other.script_object(CHEST, "keeper").unwrap();
    let quest = other.script_object(QUEST, "keeper").unwrap();
    assert_eq!(chest.raw_get::<i64>("::count_var").unwrap(), 7);
    assert!(chest.raw_get::<f64>("::far_var").unwrap().is_infinite());
    assert_eq!(chest.raw_get::<String>("__state").unwrap(), "open");
    let held: Table = chest.raw_get("::held_var").unwrap();
    assert_eq!(held.raw_get::<u32>("__form_id").unwrap(), STONE);
    // The quest held nothing, and has the first value of a number that was never set.
    assert!(quest.raw_get::<Value>("::held_var").unwrap().is_nil());
    assert_eq!(quest.raw_get::<i64>("::count_var").unwrap(), 0);
    let lists: [Table; 2] = [&chest, &quest].map(|object| object.raw_get("::list_var").unwrap());
    assert!(lists[0] == lists[1], "both hold the same array");
    assert_eq!(lists[0].raw_get::<usize>("__papyrus_length").unwrap(), 3);
    assert_eq!(lists[0].raw_get::<String>(1).unwrap(), "first");
    assert!(lists[0].raw_get::<Value>(2).unwrap().is_nil());
    assert!(lists[0].raw_get::<Table>(3).unwrap() == quest);
}

#[test]
fn timers_go_on_where_they_were() {
    let folder = scripts();
    let host = host(&folder);
    let chest = host.new_object(CHEST, "Keeper", &[], "Form").unwrap();
    let register: Function = host.runtime().get("register_update").unwrap();
    register
        .call::<()>((host.runtime().clone(), chest, 10.0, false))
        .unwrap();
    host.advance(6.0);

    let other = again(&folder, &host);
    let count = || {
        let chest = other.script_object(CHEST, "Keeper").unwrap();
        chest.raw_get::<i64>("::count_var").unwrap()
    };
    other.advance(3.5);
    assert_eq!(count(), 0);
    other.advance(1.0);
    assert_eq!(count(), 1);
    other.advance(10.0);
    assert_eq!(count(), 2);
}

#[test]
fn what_scripts_did_to_the_world_comes_back() {
    let folder = scripts();
    let host = host(&folder);
    {
        let mut world = host.world();
        world.disabled.insert(STONE);
        world.items.insert((CHEST, STONE), -2);
        world.factions.insert((CHEST, STONE), None);
        world.aliases.insert((QUEST, 3), Some(CHEST));
        world.globals.insert(STONE, 2.5);
        world.objectives.insert((QUEST, 10), Default::default());
        world.change_actor_value(CHEST, 24, Some(50.0), 5.0);
        world.change_actor_value(CHEST, 25, Some(f32::INFINITY), f32::NEG_INFINITY);
        let members = [
            (1, StoryMember::Reference(FormId(CHEST))),
            (2, StoryMember::EmptyReference),
            (3, StoryMember::Form(FormId(STONE))),
            (4, StoryMember::Number(0.5)),
        ];
        world.story_events.insert(QUEST, members.into());
        let quest = QuestState {
            running: true,
            stage: 20,
            stages_done: [10, 20].into(),
            completed: false,
        };
        world.quests.insert(QUEST, quest);
        world.attach([CHEST]);
    }
    let other = again(&folder, &host);
    let (before, now) = (host.world(), other.world());
    assert_eq!(before.disabled, now.disabled);
    assert_eq!(before.items, now.items);
    assert_eq!(before.factions, now.factions);
    assert_eq!(before.aliases, now.aliases);
    assert_eq!(before.globals, now.globals);
    assert_eq!(before.objectives, now.objectives);
    assert_eq!(before.quests, now.quests);
    assert_eq!(now.actor_base(CHEST, 24), Some(50.0));
    assert_eq!(now.actor_modifier(CHEST, 24), 5.0);
    assert_eq!(now.actor_base(CHEST, 25), Some(f32::INFINITY));
    assert_eq!(now.actor_modifier(CHEST, 25), f32::NEG_INFINITY);
    assert_eq!(before.story_events, now.story_events);
    assert!(now.has_attached(CHEST));
}

#[test]
fn a_quest_whose_last_functions_are_lost_is_over_in_the_saved_game() {
    let folder = scripts();
    let host = host(&folder);
    let register: Function = host.runtime().get("register_update").unwrap();
    for form in [CHEST, QUEST] {
        let object = host.new_object(form, "Keeper", &[], "Form").unwrap();
        let timer = (host.runtime().clone(), object, 10.0, false);
        register.call::<()>(timer).unwrap();
    }
    {
        let mut world = host.world();
        world.quests.insert(QUEST, QuestState::default());
        world.shutting_down.insert(QUEST);
        world.waiting_stops.insert(QUEST);
        world.aliases.insert((QUEST, 3), Some(CHEST));
        world.aliases.insert((CHEST, 3), Some(STONE));
    }
    let other = again(&folder, &host);
    assert_eq!(
        other.world().aliases,
        HashMap::from([((CHEST, 3), Some(STONE))])
    );
    other.advance(11.0);
    let count = |form| {
        let object = other.script_object(form, "Keeper").unwrap();
        object.raw_get::<i64>("::count_var").unwrap()
    };
    assert_eq!((count(CHEST), count(QUEST)), (1, 0));
    // The game that is played goes on, and its function still ends the quest itself.
    assert!(host.world().waiting_stops.contains(&QUEST));
    assert_eq!(host.world().aliases.len(), 2);
}

#[test]
fn a_waiting_function_is_unfinished_work() {
    let folder = scripts();
    let host = host(&folder);
    let chest = host.new_object(CHEST, "Keeper", &[], "Form").unwrap();
    assert!(!host.has_unfinished_work());
    assert!(host.send_to_object(CHEST, &chest, "Sleeps", &[]));
    assert!(host.has_unfinished_work());
    host.advance(6.0);
    assert!(!host.has_unfinished_work());
}
