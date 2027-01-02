//! Skyrim's scenes: people who talk with each other, walk and wait, one phase after the other.
//!
//! [`record`] reads a `SCEN`. [`run`] plays it: whoever runs the game tells it which conditions hold
//! and which actions are done, and it answers with what begins and what ends.

pub mod record;
pub mod run;
