//! Reads which files make up an actor.
//!
//! A race names a project file. The project names a character file, and that one names the skeleton,
//! the first behaviour file and all clips. All paths are below the project's own folder.
//!
//! Men and women share one set of behaviour files, and so do dogs and wolves. The clips that the
//! rules name are those of one of the two; the other finds its own at the same place of its list.

use crate::{behavior::names, packfile::Packfile};
use color_eyre::eyre::{Result, ensure, eyre};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Character {
    pub skeleton: String,
    pub behavior: String,
    pub clips: Vec<String>,
}

/// The character files of a project, by path. The game has one in each.
pub fn read_project(file: &[u8]) -> Result<Vec<String>> {
    let packfile = Packfile::parse(file)?;
    let strings = only(&packfile, "hkbProjectStringData")?;
    names(&packfile, packfile.reader(strings), 48)
}

impl Character {
    pub fn read(file: &[u8]) -> Result<Self> {
        let packfile = Packfile::parse(file)?;
        let strings = packfile.reader(only(&packfile, "hkbCharacterStringData")?);
        let path = |offset, what| {
            let path = strings.string(offset)?;
            path.ok_or_else(|| eyre!("the character names no {what}"))
        };
        Ok(Self {
            skeleton: path(168, "skeleton")?,
            behavior: path(184, "behaviour file")?,
            clips: names(&packfile, strings, 48)?,
        })
    }

    /// Which clip of this character stands for each clip that only `other` has.
    pub fn stand_for(&self, other: &Self) -> HashMap<String, String> {
        let own: HashMap<_, _> = self.clips.iter().map(|clip| (plain(clip), ())).collect();
        let pairs = other.clips.iter().zip(&self.clips);
        pairs
            .map(|(theirs, ours)| (plain(theirs), plain(ours)))
            .filter(|(theirs, _)| !own.contains_key(theirs))
            .collect()
    }
}

/// Paths of the game do not tell upper and lower case apart.
pub fn plain(path: &str) -> String {
    path.to_lowercase().replace('/', "\\")
}

fn only(packfile: &Packfile, class: &str) -> Result<u32> {
    let mut found = packfile
        .objects
        .iter()
        .filter(|object| object.class == class);
    let first = found
        .next()
        .ok_or_else(|| eyre!("the file has no {class}"))?;
    ensure!(found.next().is_none(), "the file has two {class}");
    Ok(first.offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_of_another_character_is_found_by_its_place() {
        let character = |clips: &[&str]| Character {
            skeleton: String::new(),
            behavior: String::new(),
            clips: clips.iter().map(|&clip| clip.into()).collect(),
        };
        let man = character(&["Animations\\male\\Idle.hkx", "Animations\\Jump.hkx"]);
        let woman = character(&["Animations/female/Idle.HKX", "animations\\jump.hkx"]);
        let found = woman.stand_for(&man);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found["animations\\male\\idle.hkx"],
            "animations\\female\\idle.hkx"
        );
        assert!(man.stand_for(&man).is_empty());
    }
}
