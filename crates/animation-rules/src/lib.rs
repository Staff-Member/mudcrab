//! Skyrim's Havok files, read without Havok.
//!
//! [`packfile`] opens the container that clips, skeletons and behaviour files share.
//! [`character`] says which files make up an actor. [`clip`] decodes the movement of the bones.
//! [`behavior`] reads a behaviour file: the states of an actor or object, what leads from one to
//! the next, and the clips they play. [`formula`] works out the conditions and assignments in such
//! a file. [`graph`] joins the files of one actor, and [`player`] runs them. [`pose`] blends the
//! clips that play.

pub mod behavior;
pub mod character;
pub mod clip;
pub mod formula;
pub mod graph;
pub mod packfile;
pub mod player;
pub mod pose;
