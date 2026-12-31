//! Finds and reads Skyrim's textures in its archives and in loose files.

use std::{
    collections::HashMap,
    fs::{self, File},
    io,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use color_eyre::{
    Result,
    eyre::{WrapErr, ensure, eyre},
};
use serde::{Deserialize, Serialize};

use shared::texture_aliases::{SRGB_TEXTURE_SUFFIX, WRAP_TEXTURE_SUFFIXES};

use crate::{
    bsa::{self, BsaEntry},
    load_order,
    source::ArchiveSource,
};

/// The file in a converted pack that lists the sources its models were converted from.
pub const SOURCES_FILE: &str = "texture-sources.json";
const SOURCES_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct SourcesFile {
    version: u32,
    #[serde(flatten)]
    sources: TextureSources,
}

/// Where textures come from. A later source replaces an earlier one, and loose files replace
/// every archive.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextureSources {
    pub archives: Vec<PathBuf>,
    /// Texture keys (see [`texture_key`]) and the loose files that hold them.
    pub loose: Vec<(String, PathBuf)>,
}

impl TextureSources {
    /// The list a converted pack holds, or `None` when it has none.
    pub fn read_from_pack(pack: &Path) -> Result<Option<Self>> {
        let path = pack.join(SOURCES_FILE);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).wrap_err_with(|| format!("cannot read {}", path.display()));
            }
        };
        let file: SourcesFile = serde_json::from_slice(&bytes)
            .wrap_err_with(|| format!("{} is not valid", path.display()))?;
        ensure!(
            file.version == SOURCES_VERSION,
            "{} has version {}; this build reads version {SOURCES_VERSION}",
            path.display(),
            file.version
        );
        Ok(Some(file.sources))
    }

    /// Writes the list into a pack folder that is still being built.
    pub fn write_to_pack(&self, pack: &Path) -> Result<()> {
        let path = pack.join(SOURCES_FILE);
        let file = SourcesFile {
            version: SOURCES_VERSION,
            sources: self.clone(),
        };
        fs::write(&path, serde_json::to_vec_pretty(&file)?)
            .wrap_err_with(|| format!("cannot write {}", path.display()))
    }

    /// The sources of one `Data` folder under `plugins`, the active plugins in load order.
    pub fn from_data_dir(data: &Path, plugins: &[String]) -> Result<Self> {
        let files = fs::read_dir(data)
            .and_then(|entries| {
                entries
                    .map(|entry| entry.map(|entry| entry.path()))
                    .collect::<io::Result<Vec<_>>>()
            })
            .wrap_err_with(|| format!("cannot list the Data folder {}", data.display()))?;
        let plugins: Vec<PathBuf> = plugins.iter().map(PathBuf::from).collect();
        let owners = load_order::installed_archive_owners(data, &files, &plugins);
        let mut archives: Vec<PathBuf> = files
            .iter()
            .filter(|path| has_extension(path, "bsa"))
            .filter(|path| load_order::non_mo2_archive_is_active(path, &owners))
            .cloned()
            .collect();
        load_order::sort_archives_by_load_order(&mut archives, &plugins);
        let mut loose = Vec::new();
        for folder in files.iter().filter(|path| {
            path.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("textures"))
                && path.is_dir()
        }) {
            collect_loose(data, folder, &mut loose)?;
        }
        loose.sort();
        Ok(Self { archives, loose })
    }
}

fn collect_loose(data: &Path, folder: &Path, loose: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let list = || -> io::Result<Vec<PathBuf>> {
        fs::read_dir(folder)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect()
    };
    for path in list().wrap_err_with(|| format!("cannot list {}", folder.display()))? {
        if path.is_dir() {
            collect_loose(data, &path, loose)?;
        } else if let Ok(name) = path.strip_prefix(data)
            && let Some(key) = texture_key(&name.to_string_lossy())
        {
            loose.push((key, path));
        }
    }
    Ok(())
}

fn has_extension(path: &Path, expected: &str) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
}

/// The one spelling of a texture's name: lowercase, forward slashes, below `textures/`. `None`
/// for a file that is not a DDS texture or belongs to an authoring tool's own folder.
pub fn texture_key(name: &str) -> Option<String> {
    if crate::source_names::is_authoring_source_name(name) {
        return None;
    }
    let name = name.replace('\\', "/").to_lowercase();
    if !name.ends_with(".dds") {
        return None;
    }
    let parts: Vec<&str> = name
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    let start = parts
        .iter()
        .rposition(|part| *part == "textures")
        .map_or(0, |index| index + 1);
    (start < parts.len() && !parts.contains(&".."))
        .then(|| format!("textures/{}", parts[start..].join("/")))
}

/// The game's name for a converted texture path, or `None` for any other file.
pub fn source_key(path: &Path) -> Option<String> {
    let name = path.to_str()?.replace('\\', "/").to_ascii_lowercase();
    let name = name.strip_suffix(".ktx2")?;
    if !name.starts_with("textures/") {
        return None;
    }
    let name = WRAP_TEXTURE_SUFFIXES
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .unwrap_or(name);
    let name = name.strip_suffix(SRGB_TEXTURE_SUFFIX).unwrap_or(name);
    Some(format!("{name}.dds"))
}

enum Place {
    Loose(PathBuf),
    Archived { archive: usize, entry: BsaEntry },
}

struct Archive {
    path: PathBuf,
    /// Open handles that no thread is reading through. Windows makes threads that share one
    /// handle wait for each other, so each read takes its own.
    idle: Mutex<Vec<File>>,
}

impl Archive {
    fn read(&self, entry: &BsaEntry) -> Result<Vec<u8>> {
        let idle = || self.idle.lock().unwrap_or_else(PoisonError::into_inner);
        let spare = idle().pop();
        let file = match spare {
            Some(file) => file,
            None => File::open(&self.path)?,
        };
        let bytes = entry.read_from(&file);
        idle().push(file);
        bytes
    }
}

/// Every texture the sources hold, ready to be read from any thread.
pub struct GameTextures {
    archives: Vec<Archive>,
    places: HashMap<String, Place>,
    unreadable: Vec<String>,
}

impl GameTextures {
    /// Reads the name tables of the archives, several at a time. No texture is read yet. An
    /// archive that cannot be read is left out and listed by [`Self::unreadable`], so one damaged
    /// mod does not take every other texture with it.
    pub fn open(sources: &TextureSources) -> Result<Self> {
        let read = |path: &PathBuf| -> Result<(Archive, Vec<(String, BsaEntry)>)> {
            let open = || -> Result<_> {
                let file = File::open(path)?;
                let entries = bsa::read_entries(&ArchiveSource::from_file(file.try_clone()?)?)?
                    .into_iter()
                    .filter_map(|entry| texture_key(&entry.name).map(|key| (key, entry)))
                    .collect();
                Ok((
                    Archive {
                        path: path.clone(),
                        idle: Mutex::new(vec![file]),
                    },
                    entries,
                ))
            };
            open().wrap_err_with(|| format!("cannot read the archive {}", path.display()))
        };
        let read = &read;
        let tables = std::thread::scope(|scope| {
            sources
                .archives
                .iter()
                .map(|path| scope.spawn(move || read(path)))
                .collect::<Vec<_>>()
                .into_iter()
                .map(|table| {
                    table
                        .join()
                        .map_err(|_| eyre!("reading an archive's name table panicked"))?
                })
                .collect::<Vec<Result<_>>>()
        });
        let mut archives = Vec::with_capacity(tables.len());
        let mut places = HashMap::new();
        let mut unreadable = Vec::new();
        for table in tables {
            let (archive, entries) = match table {
                Ok(table) => table,
                Err(error) => {
                    unreadable.push(format!("{error:#}"));
                    continue;
                }
            };
            let index = archives.len();
            archives.push(archive);
            for (key, entry) in entries {
                places.insert(
                    key,
                    Place::Archived {
                        archive: index,
                        entry,
                    },
                );
            }
        }
        for (key, path) in &sources.loose {
            places.insert(key.clone(), Place::Loose(path.clone()));
        }
        Ok(Self {
            archives,
            places,
            unreadable,
        })
    }

    /// Why each archive that was left out could not be read.
    pub fn unreadable(&self) -> &[String] {
        &self.unreadable
    }

    pub fn len(&self) -> usize {
        self.places.len()
    }

    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.places.keys().map(String::as_str)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.places.contains_key(key)
    }

    /// The DDS file named by a [`texture_key`], or `None` when no source holds it.
    pub fn read(&self, key: &str) -> Option<Result<Vec<u8>>> {
        Some(match self.places.get(key)? {
            Place::Loose(path) => {
                fs::read(path).wrap_err_with(|| format!("cannot read {}", path.display()))
            }
            Place::Archived { archive, entry } => {
                let archive = &self.archives[*archive];
                archive
                    .read(entry)
                    .wrap_err_with(|| format!("cannot read {key} in {}", archive.path.display()))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dummy_content::{Entry, bsa as fixture};

    fn archive(path: &Path, entries: &[(&str, &[u8])], compression: fixture::Compression) {
        let entries: Vec<_> = entries
            .iter()
            .map(|(name, bytes)| Entry::new(name, bytes))
            .collect();
        fs::write(path, fixture::v105(&entries, compression).unwrap()).unwrap();
    }

    #[test]
    fn names_have_one_spelling() {
        for (name, key) in [
            ("Textures\\Sky\\Moon.DDS", Some("textures/sky/moon.dds")),
            (
                "interface/exported/e.png.dds",
                Some("textures/interface/exported/e.png.dds"),
            ),
            ("data/textures/a/textures/b.dds", Some("textures/b.dds")),
            ("textures/a.tga", None),
            ("textures/../a.dds", None),
            ("CalienteTools/BodySlide/Textures/a.dds", None),
            ("%43alienteTools/textures/a.dds", None),
        ] {
            assert_eq!(texture_key(name).as_deref(), key, "{name}");
        }
    }

    /// The last plugin wins over earlier ones, a loose file wins over every archive, and the
    /// archive of an installed plugin that is switched off is not read.
    #[test]
    fn the_winning_file_follows_the_load_order() {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path();
        for plugin in ["Skyrim.esm", "Mod.esp", "Off.esp"] {
            fs::write(data.join(plugin), []).unwrap();
        }
        archive(
            &data.join("Skyrim - Textures0.bsa"),
            &[
                ("textures/a.dds", b"base a"),
                ("textures/b.dds", b"base b"),
                ("textures/c.dds", b"base c"),
            ],
            fixture::Compression::Lz4,
        );
        archive(
            &data.join("Mod.bsa"),
            &[("textures/b.dds", b"mod b"), ("textures/c.dds", b"mod c")],
            fixture::Compression::None,
        );
        archive(
            &data.join("Off.bsa"),
            &[("textures/a.dds", b"off a")],
            fixture::Compression::None,
        );
        fs::create_dir_all(data.join("Textures")).unwrap();
        fs::write(data.join("Textures/C.dds"), b"loose c").unwrap();

        let plugins = ["Skyrim.esm".to_owned(), "Mod.esp".to_owned()];
        let sources = TextureSources::from_data_dir(data, &plugins).unwrap();
        let textures = GameTextures::open(&sources).unwrap();
        assert_eq!(textures.len(), 3);
        for (key, bytes) in [
            ("textures/a.dds", &b"base a"[..]),
            ("textures/b.dds", b"mod b"),
            ("textures/c.dds", b"loose c"),
        ] {
            assert_eq!(textures.read(key).unwrap().unwrap(), bytes, "{key}");
        }
        assert!(textures.read("textures/d.dds").is_none());

        let broken = data.join("Broken.bsa");
        fs::write(&broken, b"not an archive").unwrap();
        let mut damaged = sources.clone();
        damaged.archives.insert(0, broken);
        let textures = GameTextures::open(&damaged).unwrap();
        assert_eq!(textures.read("textures/b.dds").unwrap().unwrap(), b"mod b");
        assert_eq!(textures.unreadable().len(), 1);
        assert!(textures.unreadable()[0].contains("Broken.bsa"));

        let pack = directory.path();
        assert_eq!(TextureSources::read_from_pack(pack).unwrap(), None);
        sources.write_to_pack(pack).unwrap();
        assert_eq!(TextureSources::read_from_pack(pack).unwrap(), Some(sources));
    }
}
