//! Reads from a model of furniture where people sit, lie, lean or stand at it.

use crate::nif::{Bytes, blocks};
use color_eyre::eyre::{Result, ensure};

/// One place for one person, in the space of the model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seat {
    pub at: [f32; 3],
    /// Which way the person looks, in radians around the vertical axis.
    pub heading: f32,
    pub posture: Posture,
    /// The sides from which a person can take the place.
    pub sides: Sides,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Posture {
    /// Standing at work, such as at an anvil.
    Stand,
    Sit,
    Lie,
    Lean,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sides(pub u16);

impl Sides {
    pub const FRONT: Self = Self(1);
    pub const BEHIND: Self = Self(2);
    pub const RIGHT: Self = Self(4);
    pub const LEFT: Self = Self(8);
    /// By climbing up.
    pub const UP: Self = Self(16);

    pub fn has(self, side: Self) -> bool {
        self.0 & side.0 != 0
    }
}

/// The places of a model, in the order that the record of the furniture counts them in.
pub fn seats(file: &[u8]) -> Result<Vec<Seat>> {
    let mut seats = Vec::new();
    for block in blocks(file, "BSFurnitureMarkerNode")? {
        let mut block = Bytes(block.data);
        for _ in 0..block.count(20)? {
            let at = [block.f32()?, block.f32()?, block.f32()?];
            let heading = block.f32()?;
            ensure!(
                at.iter().chain([&heading]).all(|value| value.is_finite()),
                "a seat is nowhere"
            );
            let posture = match block.u16()? {
                1 => Posture::Sit,
                2 => Posture::Lie,
                4 => Posture::Lean,
                _ => Posture::Stand,
            };
            seats.push(Seat {
                at,
                heading,
                posture,
                sides: Sides(block.u16()?),
            });
        }
    }
    Ok(seats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bsa::read_entries, detection, source::ArchiveSource};
    use std::{collections::BTreeMap, fs::File};

    #[test]
    #[ignore = "needs an installed Skyrim"]
    fn the_furniture_of_the_game_has_seats() {
        let data = detection::find_skyrim_data_dir().unwrap();
        let (mut kinds, mut models) = (BTreeMap::<String, u32>::new(), 0);
        for archive in ["Skyrim - Meshes0.bsa", "Skyrim - Meshes1.bsa"] {
            let file = File::open(data.join(archive)).unwrap();
            let source = ArchiveSource::from_file(file.try_clone().unwrap()).unwrap();
            for entry in read_entries(&source).unwrap() {
                let name = entry.name.to_lowercase();
                if !name.contains("furniture") || !name.ends_with(".nif") {
                    continue;
                }
                let seats = seats(&entry.read_from(&file).unwrap()).unwrap();
                models += usize::from(!seats.is_empty());
                for seat in &seats {
                    *kinds
                        .entry(format!("{:?} {:?}", seat.posture, seat.sides))
                        .or_default() += 1;
                }
                let shown = [
                    "commonchair01",
                    "commonbench01",
                    "commonbeddouble01",
                    "blacksmithanvil",
                ];
                if shown.iter().any(|shown| name.contains(shown)) {
                    println!("{name}: {seats:?}");
                }
            }
        }
        println!("{models} models: {kinds:#?}");
        assert!(models > 100);
    }
}
