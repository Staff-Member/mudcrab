//! Reads textures from Skyrim's own archives.
//!
//! Models and records name a texture by its converted path, for example
//! `textures/sky/moon.opensky-srgb.ktx2`. The reader below answers such a request with
//! `textures/sky/moon.dds` from the installed game. Every other file, and a texture that the game
//! does not have, is read from the converted pack.

use std::{
    path::Path,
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
    textures::{GameTextures, TextureSources},
};
use shared::texture_aliases::{SRGB_TEXTURE_SUFFIX, WRAP_TEXTURE_SUFFIXES};

type OpenTextures = std::result::Result<GameTextures, String>;
/// The archives' name tables, read on a thread of their own while the engine starts.
pub(crate) type Textures =
    Arc<LazyLock<OpenTextures, Box<dyn FnOnce() -> OpenTextures + Send + Sync>>>;

/// Finds the game's textures: in `--data`, else where the pack says it was converted from, else in
/// the installed game. A pack that still holds converted textures runs without the game.
pub(crate) fn open(config: &crate::config::EngineConfig) -> Result<Option<Textures>> {
    let pack = &config.assets_dir;
    let from_pack = || -> Result<Option<TextureSources>> {
        Ok(TextureSources::read_from_pack(pack)?
            .filter(|sources| sources.archives.iter().all(|archive| archive.is_file())))
    };
    let sources = if let Some(data) = &config.data_dir {
        if !detection::is_skyrim_data_dir(data) {
            bail!("--data {} does not hold Skyrim.esm", data.display());
        }
        TextureSources::from_data_dir(data, &plugins(pack)?)?
    } else if let Some(sources) = from_pack()? {
        sources
    } else if let Some(data) = detection::find_skyrim_data_dir() {
        TextureSources::from_data_dir(&data, &plugins(pack)?)?
    } else if pack.join("textures").is_dir() {
        return Ok(None);
    } else {
        bail!(
            "cannot find Skyrim's textures: pass the game's Data folder with --data, for example \
             --data \"C:/Program Files (x86)/Steam/steamapps/common/Skyrim Special Edition/Data\""
        );
    };
    let textures: Textures = Arc::new(LazyLock::new(Box::new(move || {
        GameTextures::open(&sources).map_err(|error| format!("{error:#}"))
    })));
    let opening = textures.clone();
    std::thread::Builder::new()
        .name("texture index".to_owned())
        .spawn(move || {
            LazyLock::force(&opening);
        })
        .wrap_err("cannot start the thread that lists the game's textures")?;
    Ok(Some(textures))
}

/// The plugins the pack was converted from, in load order.
fn plugins(pack: &Path) -> Result<Vec<String>> {
    let path = pack.join("skyrim_world.db");
    let read = || -> rusqlite::Result<Vec<String>> {
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?
            .prepare("SELECT name FROM plugins ORDER BY priority")?
            .query_map([], |row| row.get(0))?
            .collect()
    };
    read().wrap_err_with(|| format!("cannot read the load order in {}", path.display()))
}

/// Puts the game's textures in front of the pack. Call this before `AssetPlugin` is added.
pub(crate) fn register(app: &mut App, pack: &Path, textures: Textures) {
    let mut pack = AssetSource::get_default_reader(pack.to_string_lossy().into_owned());
    app.register_asset_source(
        AssetSourceId::Default,
        AssetSourceBuilder::new(move || {
            Box::new(GameTextureReader {
                textures: textures.clone(),
                pack: pack(),
            })
        }),
    );
}

struct GameTextureReader {
    textures: Textures,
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
                    .and_then(|bytes| dds::to_ktx2(&bytes))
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

/// The game's name for a converted texture path, or `None` for any other file.
fn source_key(path: &Path) -> Option<String> {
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

    /// A texture comes from the game, and the pack supplies what the game does not have.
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
        };
        let textures: Textures = Arc::new(LazyLock::new(Box::new(move || {
            GameTextures::open(&sources).map_err(|error| format!("{error:#}"))
        })));
        let mut app = App::new();
        register(&mut app, &pack, textures);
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
