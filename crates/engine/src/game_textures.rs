//! Reads textures from Skyrim's own archives.
//!
//! Models and records name a texture by its converted path, for example
//! `textures/sky/moon.opensky-srgb.ktx2`. The reader below answers such a request with
//! `textures/sky/moon.dds` from the installed game. Every other file, and a texture that the game
//! does not have, is read from the converted pack.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
};

use bevy::{
    asset::{
        AssetApp,
        io::{
            AssetReader, AssetReaderError, AssetSource, AssetSourceBuilder, AssetSourceId,
            ErasedAssetReader, PathStream, Reader, VecReader,
        },
    },
    prelude::*,
};
use color_eyre::eyre::{Result, WrapErr, bail};
use game_files::{
    dds, detection,
    textures::{GameTextures, TextureSources, source_key},
};

type OpenTextures = std::result::Result<GameTextures, String>;
/// The archives' name tables, read on a thread of their own while the engine starts.
type Index = Arc<LazyLock<OpenTextures, Box<dyn FnOnce() -> OpenTextures + Send + Sync>>>;

/// Tells whether the game has a texture, for what must know that before it asks for one.
#[derive(Resource, Clone)]
pub struct GameTextureNames(Index);

impl GameTextureNames {
    /// Whether the texture of a converted path, such as `textures/sky/moon.ktx2`, comes from the
    /// game. The first question waits for the archives' name tables.
    pub fn contains(&self, path: &str) -> bool {
        let Ok(textures) = LazyLock::force(&self.0) else {
            // silent-ok: loading the textures reports why the archives cannot be read
            return false;
        };
        source_key(Path::new(path)).is_some_and(|key| textures.contains(&key))
    }
}

/// The same index, not the same names: comparing never waits for the archives.
impl PartialEq for GameTextureNames {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for GameTextureNames {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("GameTextureNames")
    }
}

/// The game's textures and the converted pack they stand in front of.
pub struct Textures {
    index: Index,
    pack: PathBuf,
}

/// Finds the game's textures: in `--data`, else where the pack says it was converted from, else in
/// the installed game. The pack's list adds the mods kept in other folders and the order of the
/// archives. A pack that still holds converted textures runs without the game.
pub fn open(config: &crate::config::EngineConfig) -> Result<Option<Textures>> {
    let Some(sources) = sources(config)? else {
        return Ok(None);
    };
    let (pack, _) = config.texture_folders();
    let index: Index = Arc::new(LazyLock::new(Box::new(move || {
        let textures = GameTextures::open(&sources).map_err(|error| format!("{error:#}"))?;
        for problem in textures.unreadable() {
            error!("Textures are missing: {problem}");
        }
        Ok(textures)
    })));
    let opening = index.clone();
    std::thread::Builder::new()
        .name("texture index".to_owned())
        .spawn(move || {
            LazyLock::force(&opening);
        })
        .wrap_err("cannot start the thread that lists the game's textures")?;
    Ok(Some(Textures {
        index,
        pack: pack.to_owned(),
    }))
}

/// Where the game's files are, as [`open`] finds them. `None` for a pack that holds its own.
pub fn sources(config: &crate::config::EngineConfig) -> Result<Option<TextureSources>> {
    let (pack, data) = config.texture_folders();
    if let Some(data) = data
        && !detection::is_skyrim_data_dir(data)
    {
        bail!("--data {} does not hold Skyrim.esm", data.display());
    }
    let recorded = TextureSources::read_from_pack(pack)?;
    let before = recorded.as_ref().and_then(|sources| sources.data.clone());
    // A list that names no game folder holds everything there is to read.
    let complete = recorded.is_some() && before.is_none() && data.is_none();
    let folder = data
        .map(Path::to_owned)
        .or_else(|| before.filter(|data| detection::is_skyrim_data_dir(data)))
        .or_else(|| (!complete).then(detection::find_skyrim_data_dir).flatten());
    if let Some(folder) = folder {
        match recorded.filter(|sources| sources.data.is_some()) {
            Some(sources) => sources.now_in(&folder).map(Some),
            None => TextureSources::from_data_dir(&folder, &plugins(pack)?).map(Some),
        }
    } else if let Some(sources) = recorded.filter(|_| complete) {
        Ok(Some(sources))
    } else if pack.join("textures").is_dir() {
        Ok(None)
    } else {
        bail!(
            "cannot find Skyrim's textures: pass the game's Data folder with --data, for example \
             --data \"C:/Program Files (x86)/Steam/steamapps/common/Skyrim Special Edition/Data\""
        );
    }
}

/// The plugins the pack was converted from, in load order.
fn plugins(pack: &Path) -> Result<Vec<String>> {
    let path = pack.join("skyrim_world.db");
    let read = || -> rusqlite::Result<Vec<String>> {
        shared::database::open_read_only(&path)?
            .prepare("SELECT name FROM plugins ORDER BY priority")?
            .query_map([], |row| row.get(0))?
            .collect()
    };
    read().wrap_err_with(|| format!("cannot read the load order in {}", path.display()))
}

impl Textures {
    pub fn names(&self) -> GameTextureNames {
        GameTextureNames(self.index.clone())
    }

    /// Puts the game's textures in front of the pack. Call this before `AssetPlugin` is added.
    pub fn register(self, app: &mut App) {
        let mut pack = AssetSource::get_default_reader(self.pack.to_string_lossy().into_owned());
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || {
                Box::new(GameTextureReader {
                    textures: self.index.clone(),
                    pack: pack(),
                })
            }),
        );
    }
}

fn name_asks_for_srgb(path: &Path) -> bool {
    path.to_str().is_some_and(|name| {
        name.to_ascii_lowercase()
            .contains(shared::texture_aliases::SRGB_TEXTURE_SUFFIX)
    })
}

struct GameTextureReader {
    textures: Index,
    pack: Box<dyn ErasedAssetReader>,
}

impl AssetReader for GameTextureReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<Box<dyn Reader + 'a>, AssetReaderError> {
        if let Some(key) = source_key(path) {
            let failed =
                |error: String| AssetReaderError::Io(Arc::new(std::io::Error::other(error)));
            let textures = LazyLock::force(&self.textures);
            let textures = textures.as_ref().map_err(|error| failed(error.clone()))?;
            if let Some(bytes) = textures.read(&key) {
                let image = bytes
                    .and_then(|bytes| {
                        if name_asks_for_srgb(path) {
                            dds::to_color_ktx2(&bytes)
                        } else {
                            dds::to_ktx2(&bytes)
                        }
                    })
                    .map_err(|error| failed(format!("{key}: {error:#}")))?;
                return Ok(Box::new(VecReader::new(image)));
            }
        }
        self.pack.read(path).await
    }

    async fn read_meta<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<dyn Reader + 'a>, AssetReaderError> {
        self.pack.read_meta(path).await
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        self.pack.read_directory(path).await
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        self.pack.is_directory(path).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::image::{CompressedImageFormats, ImageLoader};

    #[test]
    fn converted_names_lead_back_to_the_games_names() {
        for (path, key) in [
            ("textures/a/b.ktx2", Some("textures/a/b.dds")),
            (
                "textures/a/b_n.opensky-wrap0.ktx2",
                Some("textures/a/b_n.dds"),
            ),
            (
                "textures/a/b.opensky-srgb.opensky-wrap2.ktx2",
                Some("textures/a/b.dds"),
            ),
            (
                "textures/interface/exported/e.png.ktx2",
                Some("textures/interface/exported/e.png.dds"),
            ),
            ("terrain/default.ktx2", None),
            ("textures/a.png", None),
            ("meshes/a.glb", None),
        ] {
            assert_eq!(source_key(Path::new(path)).as_deref(), key, "{path}");
        }
    }

    /// Textures come from the game and the pack supplies the rest (docs/adr/0016-read-the-games-own-textures.md).
    #[test]
    fn textures_load_from_an_archive_and_then_from_the_pack() {
        let directory = tempfile::tempdir().unwrap();
        let pack = directory.path().join("pack");
        std::fs::create_dir_all(pack.join("textures")).unwrap();
        let mut image = vec![0u8; 128];
        image[..4].copy_from_slice(dds::MAGIC);
        for (offset, value) in [(12, 4u32), (16, 4), (28, 1), (80, 4)] {
            image[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        image[84..88].copy_from_slice(b"DXT1");
        image.extend_from_slice(&[7; 8]);
        std::fs::write(
            pack.join("textures/pack.ktx2"),
            dds::to_ktx2(&image).unwrap(),
        )
        .unwrap();
        let archive = directory.path().join("game.bsa");
        let bytes = dummy_content::bsa::v105(
            &[dummy_content::Entry::new("textures/game.dds", &image)],
            dummy_content::bsa::Compression::Lz4,
        )
        .unwrap();
        std::fs::write(&archive, bytes).unwrap();

        let sources = TextureSources {
            archives: vec![archive],
            loose: Vec::new(),
            data: None,
        };
        let index: Index = Arc::new(LazyLock::new(Box::new(move || {
            GameTextures::open(&sources).map_err(|error| format!("{error:#}"))
        })));
        let mut app = App::new();
        let textures = Textures { index, pack };
        let names = textures.names();
        assert!(names.contains("textures/game.opensky-srgb.ktx2"));
        assert!(!names.contains("textures/pack.ktx2") && !names.contains("meshes/game.ktx2"));
        textures.register(&mut app);
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .register_asset_loader(ImageLoader::new(CompressedImageFormats::BC));
        let server = app.world().resource::<AssetServer>().clone();
        let images = [
            server.load::<Image>("textures/game.opensky-srgb.opensky-wrap0.ktx2"),
            server.load::<Image>("textures/pack.ktx2"),
        ];
        let missing = server.load::<Image>("textures/missing.ktx2");
        let start = std::time::Instant::now();
        while !images.iter().all(|image| server.is_loaded(image))
            || !server.load_state(&missing).is_failed()
        {
            assert!(start.elapsed().as_secs() < 30, "textures did not load");
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let assets = app.world().resource::<Assets<Image>>();
        for image in &images {
            assert_eq!(
                assets.get(image).unwrap().data.as_deref(),
                Some(&[7u8; 8][..])
            );
        }
    }
}
