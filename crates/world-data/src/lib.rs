//! The world as the game reads it: the types, how they come out of the converted database, and the
//! packed files that the converter writes so that the game does not have to ask the database.

pub mod areas;
pub mod database;
pub mod packed;
pub mod records;
