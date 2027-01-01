//! Reads how large the body of an actor is from its skeleton file.
//!
//! A skeleton holds a box named `BBX`. Only the header of the file is read, and that box.

use crate::nif::{Bytes, blocks};
use color_eyre::eyre::{Result, ensure};

/// A box in the actor's own space: x to the side, y forward, z up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BodyBox {
    pub center: [f32; 3],
    /// From the centre to each side.
    pub half: [f32; 3],
}

/// `None` for a skeleton without the box, such as that of the player's own arms.
pub fn body_box(file: &[u8]) -> Result<Option<BodyBox>> {
    for block in blocks(file, "BSBound")? {
        if block.name != b"BBX" {
            continue;
        }
        let mut block = Bytes(block.data);
        let mut three = || -> Result<[f32; 3]> { Ok([block.f32()?, block.f32()?, block.f32()?]) };
        let (center, half) = (three()?, three()?);
        let sound = center.iter().all(|value| value.is_finite())
            && half.iter().all(|value| value.is_finite() && *value > 0.0);
        ensure!(sound, "the body has the size {half:?} at {center:?}");
        return Ok(Some(BodyBox { center, half }));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skeleton(name: &str, half: f32) -> Vec<u8> {
        let mut file = b"Gamebryo File Format, Version 20.2.0.7\n".to_vec();
        let text = |file: &mut Vec<u8>, text: &str| {
            file.extend((text.len() as u32).to_le_bytes());
            file.extend(text.as_bytes());
        };
        file.extend(0x1402_0007_u32.to_le_bytes());
        file.push(1);
        for number in [12_u32, 2, 100] {
            file.extend(number.to_le_bytes());
        }
        file.extend([1, 0, 1, 0, 1, 0]);
        file.extend(2_u16.to_le_bytes());
        text(&mut file, "NiNode");
        text(&mut file, "BSBound");
        file.extend([0, 0, 1, 0]);
        for size in [3_u32, 28] {
            file.extend(size.to_le_bytes());
        }
        for number in [1_u32, name.len() as u32] {
            file.extend(number.to_le_bytes());
        }
        text(&mut file, name);
        file.extend(0_u32.to_le_bytes());
        file.extend([9, 9, 9]);
        file.extend(0_u32.to_le_bytes());
        for number in [0.0, 0.0, 64.0, 22.0, 14.0, half] {
            file.extend(f32::to_le_bytes(number));
        }
        file
    }

    #[test]
    fn the_box_is_found_by_its_kind_and_name() {
        let found = body_box(&skeleton("BBX", 64.0)).unwrap().unwrap();
        assert_eq!(found.center, [0.0, 0.0, 64.0]);
        assert_eq!(found.half, [22.0, 14.0, 64.0]);
        assert_eq!(body_box(&skeleton("Other", 64.0)).unwrap(), None);
    }

    #[test]
    fn broken_files_are_refused() {
        let whole = skeleton("BBX", 64.0);
        for end in 0..whole.len() {
            assert!(body_box(&whole[..end]).is_err(), "{end}");
        }
        assert!(body_box(&skeleton("BBX", 0.0)).is_err());
        assert!(body_box(&skeleton("BBX", f32::NAN)).is_err());
    }
}
