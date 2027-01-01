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
    /// The game's own `Data` folder. Other archives and files belong to mods kept elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<PathBuf>,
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
        Ok(Self {
            archives,
            loose: loose_textures(data)?,
            data: Some(data.to_owned()),
        })
    }

    /// The same sources as they are now, with the game in `data`. The game may have moved since
    /// the list was written, and textures may have been added to or taken from its folder. Loose
    /// files of mods kept elsewhere still replace the game's; one that is gone replaces nothing.
    pub fn now_in(mut self, data: &Path) -> Result<Self> {
        let Some(before) = self.data.replace(data.to_owned()) else {
            return Ok(self);
        };
        for archive in &mut self.archives {
            if let Ok(name) = archive.strip_prefix(&before) {
                *archive = data.join(name);
            }
        }
        let mut loose = loose_textures(data)?;
        for (key, path) in self.loose {
            let Ok(name) = path.strip_prefix(&before) else {
                loose.push((key, path));
                continue;
            };
            // A texture outside the `textures` folder was not listed again.
            let listed = name
                .components()
                .next()
                .is_some_and(|folder| folder.as_os_str().eq_ignore_ascii_case("textures"));
            let path = data.join(name);
            if !listed && path.is_file() {
                loose.push((key, path));
            }
        }
        self.loose = loose;
        Ok(self)
    }

    /// The sources a pack was converted from, as they are now.
    pub fn of_pack(pack: &Path) -> Result<Option<Self>> {
        let Some(sources) = Self::read_from_pack(pack)? else {
            return Ok(None);
        };
        match sources.data.clone().filter(|data| data.is_dir()) {
            Some(data) => sources.now_in(&data).map(Some),
            None => Ok(Some(sources)),
        }
    }
}

/// The textures that lie as files in a `Data` folder.
fn loose_textures(data: &Path) -> Result<Vec<(String, PathBuf)>> {
    loose_files(data, &["textures"], texture_key)
}

/// The files below some folders of a `Data` folder, by the name that `key` gives them.
pub(crate) fn loose_files(
    data: &Path,
    folders: &[&str],
    key: fn(&str) -> Option<String>,
) -> Result<Vec<(String, PathBuf)>> {
    let mut loose = Vec::new();
    for entry in fs::read_dir(data)
        .wrap_err_with(|| format!("cannot list the Data folder {}", data.display()))?
    {
        let folder = entry?.path();
        if folder
            .file_name()
            .is_some_and(|name| folders.iter().any(|known| name.eq_ignore_ascii_case(known)))
            && folder.is_dir()
        {
            collect_loose(data, &folder, key, &mut Vec::new(), &mut loose)?;
        }
    }
    loose.sort();
    Ok(loose)
}

/// `linked` holds the real folders above `folder` once a link was followed, so that a link back to
/// one of them is not walked again.
fn collect_loose(
    data: &Path,
    folder: &Path,
    key: fn(&str) -> Option<String>,
    linked: &mut Vec<PathBuf>,
    loose: &mut Vec<(String, PathBuf)>,
) -> Result<()> {
    let list = || -> io::Result<Vec<_>> {
        fs::read_dir(folder)?
            .map(|entry| entry.and_then(|entry| Ok((entry.path(), entry.file_type()?))))
            .collect()
    };
    for (path, kind) in list().wrap_err_with(|| format!("cannot list {}", folder.display()))? {
        let link = kind.is_symlink();
        if kind.is_dir() || (link && path.is_dir()) {
            let depth = linked.len();
            if link {
                let target = fs::canonicalize(&path)
                    .wrap_err_with(|| format!("cannot follow {}", path.display()))?;
                let above = fs::canonicalize(folder)?;
                if above.starts_with(&target) || linked.iter().any(|seen| seen.starts_with(&target))
                {
                    continue;
                }
                linked.push(above);
            }
            collect_loose(data, &path, key, linked, loose)?;
            linked.truncate(depth);
        } else if let Ok(name) = path.strip_prefix(data)
            && let Some(name) = key(&name.to_string_lossy())
        {
            loose.push((name, path));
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
    // The converter reads names this way too: escapes decoded, and only ASCII letters lowered.
    let decoded = name
        .contains('%')
        // silent-ok: a name whose escape is broken stands for itself.
        .then(|| crate::source_names::percent_decode(name).ok())
        .flatten();
    let name = decoded
        .as_deref()
        .unwrap_or(name)
        .replace('\\', "/")
        .to_ascii_lowercase();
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
        Self::open_named(sources, texture_key)
    }

    /// The same for the files that `key` gives a name: textures are not all that archives hold.
    /// Of the loose files only the listed textures are known.
    pub(crate) fn open_named(
        sources: &TextureSources,
        named: fn(&str) -> Option<String>,
    ) -> Result<Self> {
        let read = |path: &PathBuf| -> Result<(Archive, Vec<(String, BsaEntry)>)> {
            let open = || -> Result<_> {
                let file = File::open(path)?;
                let entries = bsa::read_entries(&ArchiveSource::from_file(file.try_clone()?)?)?
                    .into_iter()
                    .filter_map(|entry| named(&entry.name).map(|key| (key, entry)))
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
            // Files in the game's folder were just listed. A mod's file may be gone.
            let listed = sources
                .data
                .as_ref()
                .is_some_and(|data| path.starts_with(data));
            if !listed && !path.is_file() {
                unreadable.push(format!("{} is gone", path.display()));
                continue;
            }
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

    /// A pack's list outlives the state of the disk it was written from: the game moves, its
    /// player adds and deletes loose textures, and a mod folder disappears.
    #[test]
    fn a_recorded_list_follows_the_game() {
        let directory = tempfile::tempdir().unwrap();
        let [old, new, modded] = ["old", "new", "mod"].map(|name| directory.path().join(name));
        for folder in [&old, &new, &modded] {
            fs::create_dir_all(folder.join("textures")).unwrap();
        }
        let base = [
            ("textures/a.dds", &b"base a"[..]),
            ("textures/b.dds", b"base b"),
        ];
        archive(&new.join("Base.bsa"), &base, fixture::Compression::None);
        archive(
            &modded.join("Mod.bsa"),
            &[("textures/b.dds", b"mod b")],
            fixture::Compression::None,
        );
        fs::write(new.join("textures/A.dds"), b"added a").unwrap();
        fs::write(new.join("textures/kept.dds"), b"game").unwrap();
        fs::create_dir(new.join("interface")).unwrap();
        fs::write(new.join("interface/map.dds"), b"map").unwrap();
        fs::write(modded.join("textures/kept.dds"), b"mod").unwrap();
        let loose = |key: &str, path: PathBuf| (format!("textures/{key}.dds"), path);
        let recorded = TextureSources {
            archives: vec![old.join("Base.bsa"), modded.join("Mod.bsa")],
            loose: vec![
                loose("b", old.join("textures/b.dds")),
                loose("a", modded.join("textures/gone.dds")),
                loose("interface/map", old.join("interface/map.dds")),
                loose("interface/lost", old.join("interface/lost.dds")),
                loose("kept", modded.join("textures/kept.dds")),
            ],
            data: Some(old),
        };
        let textures = GameTextures::open(&recorded.now_in(&new).unwrap()).unwrap();
        for (key, bytes) in [
            ("a", &b"added a"[..]),
            ("b", b"mod b"),
            ("kept", b"mod"),
            ("interface/map", b"map"),
        ] {
            let key = format!("textures/{key}.dds");
            assert_eq!(textures.read(&key).unwrap().unwrap(), bytes, "{key}");
        }
        assert!(!textures.contains("textures/interface/lost.dds"));
        assert_eq!(textures.unreadable().len(), 1);
        assert!(textures.unreadable()[0].contains("gone.dds"));
    }

    #[test]
    fn a_link_back_to_its_own_folder_is_not_followed() {
        let directory = tempfile::tempdir().unwrap();
        let textures = directory.path().join("textures");
        let other = directory.path().join("elsewhere");
        fs::create_dir_all(&textures).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(textures.join("a.dds"), b"a").unwrap();
        fs::write(other.join("b.dds"), b"b").unwrap();
        for (link, target) in [
            (textures.join("again"), &textures),
            (textures.join("once_more"), &textures),
            (textures.join("mod"), &other),
            (other.join("back"), &textures),
        ] {
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, link).unwrap();
            // A junction needs no special rights, unlike a symbolic link.
            #[cfg(windows)]
            assert!(
                std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .args([&link, target])
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        }
        let keys: Vec<_> = loose_textures(directory.path())
            .unwrap()
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(keys, ["textures/a.dds", "textures/mod/b.dds"]);
    }
}
