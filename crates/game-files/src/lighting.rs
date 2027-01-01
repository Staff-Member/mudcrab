//! Reads from a model what its lit surfaces do with light, where the converted model lacks it.

use crate::nif::{Bytes, blocks};
use color_eyre::eyre::{Result, ensure};
use std::collections::HashMap;

/// How far light reaches around the edge of each lit surface, by the number of its shader block.
/// The file calls it lighting effect 1. Leaves have about 2 to 10, a new material has 0.3.
pub fn soft_widths(file: &[u8]) -> Result<HashMap<u32, f32>> {
    let mut widths = HashMap::new();
    for block in blocks(file, "BSLightingShaderProperty")? {
        // The kind of the shader stands before the name here, so `name` and `data` start early.
        let mut data = Bytes(block.data);
        data.u32()?;
        let extras = data.count(4)?;
        data.take(extras * 4)?;
        // The controller, both flag words, the offset and the scale of the texture, and its set.
        data.take(4 + 8 + 16 + 4)?;
        // Emission and its strength, the wrapping, opacity, refraction, gloss, specular color and
        // strength.
        data.take(16 + 4 + 4 + 4 + 4 + 12 + 4)?;
        let width = data.f32()?;
        ensure!(width.is_finite(), "the soft light has the width {width}");
        widths.insert(block.number, width);
    }
    Ok(widths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bsa::read_entries, detection, source::ArchiveSource};
    use std::fs::File;

    #[test]
    #[ignore = "needs an installed Skyrim"]
    fn leaves_let_light_around() {
        let data = detection::find_skyrim_data_dir().unwrap();
        let mut found = HashMap::new();
        for archive in ["Skyrim - Meshes0.bsa", "Skyrim - Meshes1.bsa"] {
            let file = File::open(data.join(archive)).unwrap();
            let source = ArchiveSource::from_file(file.try_clone().unwrap()).unwrap();
            for entry in read_entries(&source).unwrap() {
                let name = entry.name.to_lowercase().replace('\\', "/");
                let Some((_, plant)) = name.split_once("landscape/plants/") else {
                    continue;
                };
                let widths = soft_widths(&entry.read_from(&file).unwrap()).unwrap();
                found.insert(plant.to_owned(), widths);
            }
        }
        for plant in ["thicket01.nif", "yellowshrub02.nif", "deadshrub01.nif"] {
            println!("{plant}: {:?}", found[plant]);
            assert_eq!(found[plant].len(), 1);
        }
        assert_eq!(found["thicket01.nif"].values().next(), Some(&0.2));
        let wide = found.values().flat_map(HashMap::values);
        assert!(wide.filter(|width| **width >= 2.0).count() > 20);
    }
}
