//! Lines that people say to each other in a scene, which the player only overhears.
//!
//! STAND-IN(#1321): they do not turn to each other, and the words are not on the screen.

use super::{Ask, Conversation, Question, Worker};
use crate::{
    actors::Actor,
    conditions::{Moment, pack_directory},
    dialogue_memory::DialogueMemory,
    line_scripts::LineSaid,
    papyrus_host::{SceneLine, SceneLineOver},
    sound::{Says, Spoke},
    world::components::FormId,
};
use bevy::prelude::*;
use condition_rules::FormId as Form;
use std::collections::HashMap;

/// Seconds that a line lasts at most, without a voice to tell: so many, and more for each letter.
const LASTS: f32 = 2.0;
const LETTER: f32 = 0.09;
/// A line whose voice is missing still takes this long.
const LEAST: f32 = 1.0;

#[derive(Debug, Clone, Copy)]
struct Spoken {
    line: SceneLine,
    left: f32,
    passed: f32,
}

/// The lines that are worked out or said.
#[derive(Resource, Default)]
pub(super) struct Overheard {
    worker: Worker,
    asked: u64,
    waits: HashMap<u64, SceneLine>,
    said: Vec<Spoken>,
}

/// Hands the lines to a thread of their own.
pub(super) fn ask(world: &mut World) {
    let lines: Vec<SceneLine> = world
        .resource_mut::<Messages<SceneLine>>()
        .drain()
        .collect();
    for line in lines {
        let pack = pack_directory(world);
        let moment = Moment::now(world);
        let mut overheard = world.resource_mut::<Overheard>();
        overheard.asked += 1;
        let number = overheard.asked;
        let sent = pack.and_then(|pack| {
            overheard.worker.ask(Question {
                number,
                speaker: Form(line.speaker()),
                ask: Ask::Line(line.topic()),
                pack,
                moment,
            })
        });
        match sent {
            Ok(()) => drop(overheard.waits.insert(number, line)),
            Err(error) => {
                warn!(target: "dialogue", "a line of a scene is left out: {error}");
                world.write_message(line.over());
            }
        }
    }
}

/// Lets people say their lines.
pub(super) fn say(
    mut overheard: ResMut<Overheard>,
    conversation: Res<Conversation>,
    mut memory: ResMut<DialogueMemory>,
    people: Query<(&FormId, &GlobalTransform), With<Actor>>,
    (mut says, mut scripts): (MessageWriter<Says>, MessageWriter<LineSaid>),
    mut over: MessageWriter<SceneLineOver>,
) {
    let mut all_over = |line: SceneLine| drop(over.write(line.over()));
    while let Some(reply) = overheard.worker.reply() {
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => {
                warn!(target: "dialogue", "no scene goes on: {error}");
                overheard.waits.drain().for_each(|(_, line)| all_over(line));
                continue;
            }
        };
        let Some(line) = overheard.waits.remove(&reply.number) else {
            continue;
        };
        let told = match reply.answer {
            Ok(told) => told,
            Err(error) => {
                debug!(target: "dialogue", "a line of a scene is left out: {error}");
                all_over(line);
                continue;
            }
        };
        // What the player's own talk changes meanwhile counts more.
        if conversation.speaker().is_none() && !conversation.says_farewell() {
            *memory = told.memory;
        }
        let run = told.step.scripts.into_iter();
        scripts.write_batch(run.map(|script| LineSaid::new(line.speaker(), script)));
        let mut places = people.iter().filter(|(id, _)| id.0 == line.speaker());
        // Nobody hears somebody who is far away. Only the scripts of the line run.
        let Some((_, place)) = places.next().filter(|_| !told.step.said.is_empty()) else {
            all_over(line);
            continue;
        };
        let letters: usize = told.step.said.iter().map(|text| text.chars().count()).sum();
        #[allow(clippy::cast_precision_loss, reason = "a line has few letters")]
        let left = LASTS + LETTER * letters as f32;
        debug!(target: "dialogue", "{:08X} says in a scene: {}", line.speaker(), told.step.said.join(" "));
        says.write(Says::new(
            line.speaker(),
            told.step.spoken,
            Some(place.translation()),
        ));
        overheard.said.push(Spoken {
            line,
            left,
            passed: 0.0,
        });
    }
}

/// Tells the scenes which lines are over: those whose voice has ended, or whose time is up.
pub(super) fn end(
    time: Res<Time>,
    mut overheard: ResMut<Overheard>,
    mut spoke: MessageReader<Spoke>,
    mut over: MessageWriter<SceneLineOver>,
) {
    let silent: Vec<u32> = spoke.read().map(|Spoke(speaker)| *speaker).collect();
    overheard.bypass_change_detection().said.retain_mut(|said| {
        said.passed += time.delta_secs();
        if silent.contains(&said.line.speaker()) {
            said.left = said.left.min(LEAST.max(said.passed));
        }
        let goes_on = said.passed < said.left;
        if !goes_on {
            over.write(said.line.over());
        }
        goes_on
    });
}
