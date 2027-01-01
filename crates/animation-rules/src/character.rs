//! Reads which files make up an actor.
//!
//! A race names a project file. The project names a character file, and that one names the skeleton,
//! the first behaviour file and all clips. All paths are below the project's own folder.
//!
//! Men and women share one set of behaviour files, and so do dogs and wolves. The clips that the
//! rules name are those of one of the two; the other finds its own at the same place of its list.

use crate::{
    behavior::names,
    packfile::{Packfile, Reader},
};
use color_eyre::eyre::{Result, ensure, eyre};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Character {
    pub skeleton: String,
    pub behavior: String,
    pub clips: Vec<String>,
    /// What the rules ask the character for, by name in small letters.
    pub properties: HashMap<String, Property>,
}

/// A value of a character that the shared rules use.
#[derive(Debug, Clone, PartialEq)]
pub enum Property {
    Number(f32),
    /// What counts on each bone, such as 1 for all above the hips.
    Bones(Vec<f32>),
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
            properties: properties(&packfile, strings)?,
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

fn properties(packfile: &Packfile, strings: Reader) -> Result<HashMap<String, Property>> {
    let data = packfile.reader(only(packfile, "hkbCharacterData")?);
    let names = names(packfile, strings, 80)?;
    let kinds = data.array_bytes(96, 6)?.as_chunks::<6>().0;
    let Some(values) = data.ptr(128)? else {
        return Ok(HashMap::new());
    };
    let values = packfile.reader(values);
    let words = values.array_bytes(16, 4)?.as_chunks::<4>().0;
    let (objects, count) = values.array(48)?;
    ensure!(
        kinds.len() == names.len() && words.len() == names.len(),
        "{} properties have {} kinds and {} values",
        names.len(),
        kinds.len(),
        words.len()
    );
    let mut found = HashMap::new();
    for ((name, kind), word) in names.into_iter().zip(kinds).zip(words) {
        let number = i32::from_le_bytes(*word);
        let property = match kind[4] {
            0..=3 => Property::Number(number as f32),
            4 => Property::Number(f32::from_le_bytes(*word)),
            5 => {
                let at = u32::try_from(number).ok().filter(|at| *at < count);
                let at = at.ok_or_else(|| eyre!("{name} has no object {number}"))?;
                // silent-ok: a property can be left without an object.
                let Some(bones) = packfile.reader(objects + at * 8).ptr(0)? else {
                    continue;
                };
                let bones = packfile.reader(bones).array_bytes(48, 4)?.as_chunks().0;
                let bones = bones.iter().map(|weight| f32::from_le_bytes(*weight));
                Property::Bones(bones.collect())
            }
            // Nothing in the game's rules asks for a vector.
            _ => continue,
        };
        found.insert(name.to_lowercase(), property);
    }
    Ok(found)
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
            properties: HashMap::new(),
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
