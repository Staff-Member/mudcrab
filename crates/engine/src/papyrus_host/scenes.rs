//! The scenes of quests: who talks when, and the scripts of their phases. The rules are in
//! [`scene_rules`]; here they get the conditions, the actors and the scripts.
//!
//! STAND-IN(#1321): death and fights do not pause a scene, and a saved game does not know how far it was.

use super::{Effect, HostParts, PapyrusHost, WorldState, alias_reference, form_of, native};
use crate::{
    conditions::{EngineFacts, load_lists},
    line_scripts::{SceneFunction, SceneMoment},
};
use condition_rules::{FormId, Scope, Verdict};
use mlua::{Lua, Table, Value};
use scene_rules::{
    record::{Place, Scene, What},
    run::{Ask, Event, Run},
};
use std::sync::Arc;

/// Somebody has to say something for a scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, bevy::prelude::Message)]
pub struct SceneLine {
    /// The scene, and the place of the action in it.
    scene: u32,
    run: u32,
    action: usize,
    speaker: u32,
    topic: u32,
}

impl SceneLine {
    pub fn speaker(&self) -> u32 {
        self.speaker
    }

    /// The line is one of this topic.
    pub fn topic(&self) -> u32 {
        self.topic
    }

    /// What to answer when it is said.
    pub fn over(&self) -> SceneLineOver {
        SceneLineOver {
            scene: self.scene,
            run: self.run,
            action: self.action,
        }
    }
}

/// A line of a scene is said, or cannot be said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, bevy::prelude::Message)]
pub struct SceneLineOver {
    scene: u32,
    /// A scene that plays again does not take the answers to its last run.
    run: u32,
    action: usize,
}

/// Somebody may have something else to do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, bevy::prelude::Message)]
pub struct OrdersChanged;

/// A scene that plays.
#[derive(Debug, Clone)]
pub struct Playing {
    number: u32,
    scene: Arc<Scene>,
    run: Run,
}

/// Reads a scene.
pub(super) fn read(facts: &EngineFacts<'_>, scene: u32) -> Option<Scene> {
    Some(Scene::read(facts.fields(scene, "SCEN")?.tagged()))
}

/// Whether the conditions at this place of a scene hold. The player is their subject.
pub(super) fn holds(facts: &EngineFacts<'_>, id: u32, scene: &Scene, place: &Place) -> bool {
    let (tag, number) = place;
    let Ok(tag) = std::str::from_utf8(tag) else {
        return false;
    };
    let lists = match load_lists(facts.records(), id) {
        Ok(lists) => lists,
        Err(error) => {
            bevy::log::warn!(target: "papyrus", "{error}");
            return false;
        }
    };
    let is_here = |after: &(String, u32)| after.0 == tag && after.1 == *number;
    let list = (lists.iter()).find(|list| list.after.as_ref().is_some_and(is_here));
    let scope = Scope {
        subject: Some(FormId(super::PLAYER_REFERENCE)),
        quest: scene.quest.map(FormId),
        ..Scope::default()
    };
    list.is_some_and(|list| list.verdict(scope, facts) == Verdict::True)
}

impl WorldState {
    pub fn plays_scene(&self, scene: u32) -> bool {
        self.scenes.contains_key(&scene)
    }

    /// What scenes want people to do now: what to answer when it is done, the quest with the number
    /// of the role, and the packages to choose from.
    pub fn scene_orders(&self) -> impl Iterator<Item = (SceneLineOver, u32, u16, &[u32])> {
        self.scenes.iter().flat_map(|(id, playing)| {
            playing.run.goes_on().filter_map(|at| {
                let action = &playing.scene.actions[at];
                let What::Follows(packages) = &action.what else {
                    return None;
                };
                let over = SceneLineOver {
                    scene: *id,
                    run: playing.number,
                    action: at,
                };
                let alias = u16::try_from(action.alias).ok()?; // silent-ok: no alias has such a number.
                Some((over, playing.scene.quest?, alias, packages.as_slice()))
            })
        })
    }

    /// A line of a scene is said, or cannot be said.
    pub fn line_is_over(&mut self, over: SceneLineOver) {
        let playing = self.scenes.get_mut(&over.scene);
        if let Some(playing) = playing.filter(|playing| playing.number == over.run) {
            playing.run.done(over.action);
        }
    }

    fn begin_scene(&mut self, id: u32, scene: Arc<Scene>) {
        // One that plays goes on.
        let runs = &mut self.scene_runs;
        self.scenes.entry(id).or_insert_with(|| {
            *runs = runs.wrapping_add(1);
            Playing {
                number: *runs,
                scene,
                run: Run::default(),
            }
        });
    }
}

impl PapyrusHost {
    /// Begins the scenes that come with a quest.
    pub(super) fn begin_scenes_of(&self, quest: u32) {
        for id in self.forms.scenes_of(quest) {
            let scene = self.forms.scene(id);
            let begins = |scene: &Arc<Scene>| scene.flags.begins_with_quest();
            if let Some(scene) = scene.filter(begins) {
                self.world().begin_scene(id, scene);
            }
        }
    }

    /// Ends the scenes of a quest that stops. Their last scripts still read its aliases.
    pub(super) fn end_scenes_of(&self, quest: u32) {
        let is_of_it = |playing: &Playing| playing.scene.quest == Some(quest);
        let scenes = self.world().scenes.clone();
        for (id, _) in scenes.into_iter().filter(|(_, it)| is_of_it(it)) {
            self.stop_scene(id);
        }
    }

    /// Ends a scene before its time. It does not play again by itself.
    pub(super) fn stop_scene(&self, id: u32) {
        let Some(mut playing) = self.world().scenes.remove(&id) else {
            return;
        };
        let scene = playing.scene.clone();
        for event in playing.run.stop() {
            self.follow_scene(id, playing.number, &scene, event);
        }
        self.run_scene_functions(id, SceneMoment::Ends);
    }

    /// Lets the scenes go on by `seconds`.
    pub fn play_scenes(&self, seconds: f32) {
        let ids: Vec<u32> = self.world().scenes.keys().copied().collect();
        for id in ids {
            // A script of another scene can have ended it.
            let Some(mut playing) = self.world().scenes.get(&id).cloned() else {
                continue;
            };
            let scene = playing.scene.clone();
            let events = {
                let world = self.world();
                playing.run.step(&scene, seconds, |ask| {
                    let place = match ask {
                        Ask::Starts(phase) => &scene.phases[phase].starts,
                        Ask::Completes(phase) => &scene.phases[phase].completes,
                    };
                    let holds = |place| self.forms.scene_holds(&world, id, &scene, place);
                    place.as_ref().is_none_or(holds)
                })
            };
            let (number, is_over) = (playing.number, playing.run.is_over());
            self.world().scenes.insert(id, playing);
            let still_plays = || {
                let world = self.world();
                let now = world.scenes.get(&id);
                now.is_some_and(|playing| playing.number == number)
            };
            for event in events {
                // A script of the scene can have stopped it.
                if still_plays() {
                    self.follow_scene(id, number, &scene, event);
                }
            }
            if is_over && still_plays() {
                self.world().scenes.remove(&id);
                self.scene_is_over(id, &scene);
            }
        }
        for fault in self.forms.take_faults() {
            self.note_once("error", fault);
        }
    }

    fn follow_scene(&self, id: u32, run: u32, scene: &Arc<Scene>, event: Event) {
        match event {
            Event::PhaseBegins(phase) => {
                if phase == 0 {
                    self.run_scene_functions(id, SceneMoment::Begins);
                }
                self.run_scene_functions(id, SceneMoment::PhaseBegins(phase));
            }
            Event::PhaseEnds(phase) => {
                self.run_scene_functions(id, SceneMoment::PhaseEnds(phase));
            }
            Event::Begins(at) => {
                let action = &scene.actions[at];
                let line = match action.what {
                    What::Speaks(speaks) => scene.quest.and_then(|quest| {
                        let alias = u16::try_from(action.alias).ok()?; // silent-ok: no alias has such a number.
                        let world = self.world();
                        let speaker = alias_reference(&world, &*self.forms, quest, alias)?;
                        Some(SceneLine {
                            scene: id,
                            run,
                            action: at,
                            speaker,
                            topic: speaks.topic?,
                        })
                    }),
                    What::Waits(_) => return,
                    What::Follows(_) => {
                        self.world().effects.push(Effect::OrdersChanged);
                        return;
                    }
                };
                match line {
                    Some(line) => self.world().effects.push(Effect::SceneLine(line)),
                    // Without a speaker or a line the scene goes on at once.
                    None => self.world().line_is_over(SceneLineOver {
                        scene: id,
                        run,
                        action: at,
                    }),
                }
            }
            Event::Ends(at) => {
                if matches!(scene.actions[at].what, What::Follows(_)) {
                    self.world().effects.push(Effect::OrdersChanged);
                }
            }
            Event::Over => {}
        }
    }

    fn scene_is_over(&self, id: u32, scene: &Arc<Scene>) {
        self.run_scene_functions(id, SceneMoment::Ends);
        let holds = |place| self.forms.scene_holds(&self.world(), id, scene, place);
        // One without conditions would never end.
        if scene.flags.repeats() && scene.conditions.as_ref().is_some_and(holds) {
            self.world().begin_scene(id, scene.clone());
        } else if scene.flags.stops_quest()
            && let Some(quest) = scene.quest
        {
            self.stop_quest(quest);
        }
    }

    fn run_scene_functions(&self, id: u32, moment: SceneMoment) {
        let functions = self.forms.scene_functions(id);
        let wanted = functions.iter().filter(|it| it.moment == moment);
        for SceneFunction {
            script, function, ..
        } in wanted
        {
            if !self.is_attached(id) {
                self.attach_form(id, &[id], "Scene", &["OnInit"], &|_| true);
            }
            let ran = (self.script_object(id, script))
                .is_some_and(|object| self.send_to_object(id, &object, function, &[]));
            if !ran {
                let words = format!("scene {id:08X} needs {function} of script {script}");
                self.note_once("error", words);
            }
        }
    }
}

pub(super) fn bind(lua: &Lua, runtime: &Table, parts: &HostParts) -> mlua::Result<()> {
    for name in ["Start", "ForceStart"] {
        let (state, forms) = (parts.world.clone(), parts.forms.clone());
        native(lua, runtime, "Scene", name, move |_, target, _| {
            let id = form_of(target)?;
            if let Some(scene) = forms.scene(id) {
                state.borrow_mut().begin_scene(id, scene);
            }
            Ok(Value::Nil)
        })?;
    }
    let state = parts.world.clone();
    native(lua, runtime, "Actor", "EvaluatePackage", move |_, _, _| {
        state.borrow_mut().effects.push(Effect::OrdersChanged);
        Ok(Value::Nil)
    })?;
    let host = parts.clone();
    native(lua, runtime, "Scene", "Stop", move |lua, target, _| {
        let id = form_of(target)?;
        host.host(lua, super::runtime_of(target)?).stop_scene(id);
        Ok(Value::Nil)
    })?;
    let state = parts.world.clone();
    native(lua, runtime, "Scene", "IsPlaying", move |_, target, _| {
        let plays = state.borrow().plays_scene(form_of(target)?);
        Ok(Value::Boolean(plays))
    })
}
