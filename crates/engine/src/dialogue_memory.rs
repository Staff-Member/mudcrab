//! What the actors said to the player so far.
//!
//! Lines that are said only once or need some hours before they come back depend on it, and so does
//! the branch that keeps a conversation. It is part of a saved game. See
//! `docs/specs/engine/dialogue.md`.

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// When a line was said. The hours count from the start of the game, and without a clock nobody
/// knows them.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Said {
    pub hours: Option<f64>,
}

/// What each actor said. Actors are named by their references.
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DialogueMemory {
    /// The last time for each actor and line.
    #[serde(with = "crate::saving::pairs")]
    said: HashMap<(u32, u32), Said>,
    /// The exclusive branch that an actor is in.
    exclusive: HashMap<u32, u32>,
    /// The actors that had a conversation.
    talked: HashSet<u32>,
}

impl DialogueMemory {
    pub fn remember(&mut self, speaker: u32, line: u32, hours: Option<f64>) {
        self.said.insert((speaker, line), Said { hours });
    }

    /// Takes over what one actor said, and leaves the others as they are.
    pub fn take_from(&mut self, other: &Self, speaker: u32) {
        let said = other
            .said
            .iter()
            .filter(|((actor, _), _)| *actor == speaker);
        self.said.extend(said.map(|(line, when)| (*line, *when)));
        match other.exclusive.get(&speaker) {
            Some(branch) => drop(self.exclusive.insert(speaker, *branch)),
            None => drop(self.exclusive.remove(&speaker)),
        }
    }

    /// When the actor said the line for the last time.
    pub fn last_said(&self, speaker: u32, line: u32) -> Option<Said> {
        self.said.get(&(speaker, line)).copied()
    }

    /// The actor says a line of a branch.
    pub fn enter(&mut self, speaker: u32, branch: u32, is_exclusive: bool) {
        if is_exclusive {
            self.exclusive.insert(speaker, branch);
        } else {
            self.exclusive.remove(&speaker);
        }
    }

    /// The exclusive branch that the actor is in.
    pub fn exclusive_branch(&self, speaker: u32) -> Option<u32> {
        self.exclusive.get(&speaker).copied()
    }

    /// A conversation is over. It counts when the actor said something in it.
    pub fn end_conversation(&mut self, speaker: u32) {
        if self.said.keys().any(|(actor, _)| *actor == speaker) {
            self.talked.insert(speaker);
        }
    }

    /// Whether the actor had a conversation with the player.
    pub fn has_talked(&self, speaker: u32) -> bool {
        self.talked.contains(&speaker)
    }
}
