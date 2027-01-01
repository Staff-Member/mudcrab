//! Files of one kind in the game's archives and its `Data` folder.

use crate::textures::{GameTextures, TextureSources, loose_files};
use color_eyre::eyre::{Result, WrapErr};
use std::{collections::HashMap, fs, path::PathBuf};

/// The one spelling of a file's name: lowercase, with forward slashes. `None` for a file that is
/// in none of the folders.
pub(crate) fn key(name: &str, folders: &[&str]) -> Option<String> {
    let name = name.to_lowercase().replace('\\', "/");
    let name = name.trim_start_matches('/');
    let name = name.strip_prefix("data/").unwrap_or(name);
    let known = folders.iter().any(|folder| name.starts_with(folder));
    let safe = !name
        .split('/')
        .any(|part| part == ".." || part.contains(':'));
    (known && safe).then(|| name.to_owned())
}

/// The one spelling of a name below `interface/`. `None` for any other file.
pub fn interface_key(name: &str) -> Option<String> {
    key(name, &["interface/"])
}

/// The one spelling of a name below `meshes/`. `None` for any other file.
pub fn model_key(name: &str) -> Option<String> {
    key(name, &["meshes/"])
}

/// Files of one kind, readable from any thread.
pub struct GameFiles {
    archived: GameTextures,
    /// The files in the `Data` folder by their names. Not every system takes lower for upper case.
    loose: HashMap<String, PathBuf>,
}

impl GameFiles {
    /// Reads the name tables of the archives and what lies in some `folders` of the `Data` folder,
    /// and keeps the files that `named` gives a name. No file is read yet.
    pub fn open(
        sources: &TextureSources,
        folders: &[&str],
        named: fn(&str) -> Option<String>,
    ) -> Result<Self> {
        let sources = TextureSources {
            loose: Vec::new(),
            ..sources.clone()
        };
        let loose = match &sources.data {
            Some(data) => loose_files(data, folders, named)?,
            None => Vec::new(),
        };
        Ok(Self {
            archived: GameTextures::open_named(&sources, named)?,
            loose: loose.into_iter().collect(),
        })
    }

    /// The file with a name in its one spelling. `None` when no archive has it.
    pub fn read(&self, key: &str) -> Option<Result<Vec<u8>>> {
        // A loose file replaces an archived one.
        if let Some(loose) = self.loose.get(key) {
            return Some(fs::read(loose).wrap_err_with(|| format!("cannot read {key}")));
        }
        self.archived.read(key)
    }

    /// Why each archive that was left out could not be read.
    pub fn unreadable(&self) -> &[String] {
        self.archived.unreadable()
    }
}
