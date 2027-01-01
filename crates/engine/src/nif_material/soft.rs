//! How far light reaches around leaves. The converted models lack it, so it is read from the
//! game's own models when a model with such a surface is loaded.
//!
//! STAND-IN(#362): models of mods that replace the game's are not looked for.

use bevy::log::warn;
use color_eyre::eyre::{Result, eyre};
use game_files::{
    bsa::{BsaEntry, read_entries},
    detection,
    lighting::soft_widths,
    source::ArchiveSource,
};
use std::{
    collections::HashMap,
    fs::File,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

const ARCHIVES: [&str; 2] = ["Skyrim - Meshes0.bsa", "Skyrim - Meshes1.bsa"];

/// The game's models.
#[derive(Default)]
pub(super) struct Models {
    data: Option<PathBuf>,
    found: OnceLock<HashMap<String, (Arc<File>, BsaEntry)>>,
}

impl Models {
    /// `data` is the folder from which the textures come, if it is known.
    pub fn new(data: Option<&Path>) -> Self {
        Self {
            data: data.map(Path::to_owned),
            found: OnceLock::new(),
        }
    }

    fn open(&self) -> Result<HashMap<String, (Arc<File>, BsaEntry)>> {
        let data = self.data.clone().or_else(detection::find_skyrim_data_dir);
        let data = data.ok_or_else(|| eyre!("the game is not found"))?;
        let mut models = HashMap::new();
        for archive in ARCHIVES {
            let file = Arc::new(File::open(data.join(archive))?);
            for entry in read_entries(&ArchiveSource::from_file(file.try_clone()?)?)? {
                models.insert(plain(&entry.name), (file.clone(), entry));
            }
        }
        Ok(models)
    }

    /// The widths of a converted model by the number of the shader block. A model that the game
    /// does not have gives none.
    pub fn widths(&self, model: &Path) -> HashMap<u32, f32> {
        let models = self.found.get_or_init(|| {
            self.open().unwrap_or_else(|error| {
                warn!("leaves take the plain soft light: {error:#}");
                HashMap::new()
            })
        });
        let name = plain(&model.with_extension("nif").to_string_lossy());
        let Some((archive, entry)) = models.get(&name) else {
            return HashMap::new();
        };
        let widths = entry.read_from(archive).and_then(|file| soft_widths(&file));
        widths.unwrap_or_else(|error| {
            warn!("the leaves of {name} take the plain soft light: {error:#}");
            HashMap::new()
        })
    }
}

fn plain(path: &str) -> String {
    path.to_lowercase().replace('\\', "/")
}
