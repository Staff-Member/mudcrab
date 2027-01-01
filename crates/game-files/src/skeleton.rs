//! Reads how large the body of an actor is from its skeleton file.
//!
//! A skeleton holds a box named `BBX`. Only the header of the file is read, and that box.

use color_eyre::eyre::{Result, bail, ensure, eyre};

/// A box in the actor's own space: x to the side, y forward, z up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BodyBox {
    pub center: [f32; 3],
    /// From the centre to each side.
    pub half: [f32; 3],
}

/// `None` for a skeleton without the box, such as that of the player's own arms.
pub fn body_box(file: &[u8]) -> Result<Option<BodyBox>> {
    let line = file.iter().position(|byte| *byte == b'\n');
    let line = line.ok_or_else(|| eyre!("the skeleton has no first line"))?;
    ensure!(
        file.starts_with(b"Gamebryo File Format"),
        "the file is no skeleton"
    );
    let mut at = Bytes(&file[line + 1..]);
    let (version, little, user) = (at.u32()?, at.take(1)?[0], at.u32()?);
    ensure!(
        version == 0x1402_0007 && little == 1 && user == 12,
        "the skeleton is of another game: version {version:#x}, {user}"
    );
    let blocks = at.count(2)?;
    at.u32()?;
    for _ in 0..3 {
        let length = at.take(1)?[0];
        at.take(length.into())?;
    }
    let kinds = usize::from(at.u16()?);
    let mut wanted = None;
    for kind in 0..kinds {
        if at.text()? == b"BSBound" {
            wanted = Some(kind);
        }
    }
    let of = (0..blocks).map(|_| at.u16()).collect::<Result<Vec<_>>>()?;
    let sizes = (0..blocks).map(|_| at.u32()).collect::<Result<Vec<_>>>()?;
    let names = at.count(4)?;
    at.u32()?;
    let names = (0..names).map(|_| at.text()).collect::<Result<Vec<_>>>()?;
    let groups = at.count(4)?;
    at.take(groups * 4)?;
    for (kind, size) in of.into_iter().zip(sizes) {
        let block = at.take(size as usize)?;
        if Some(usize::from(kind & 0x7fff)) != wanted {
            continue;
        }
        let mut block = Bytes(block);
        if names.get(block.u32()? as usize) != Some(&&b"BBX"[..]) {
            continue;
        }
        let mut three = || -> Result<[f32; 3]> { Ok([block.f32()?, block.f32()?, block.f32()?]) };
        let (center, half) = (three()?, three()?);
        let sound = center.iter().all(|value| value.is_finite())
            && half.iter().all(|value| value.is_finite() && *value > 0.0);
        ensure!(sound, "the body has the size {half:?} at {center:?}");
        return Ok(Some(BodyBox { center, half }));
    }
    Ok(None)
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let Some((taken, left)) = self.0.split_at_checked(count) else {
            bail!("the skeleton ends too early");
        };
        self.0 = left;
        Ok(taken)
    }

    fn u16(&mut self) -> Result<u16> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }

    /// How many things of at least this size follow. More than fit is a broken file.
    fn count(&mut self, size: usize) -> Result<usize> {
        let count = self.u32()? as usize;
        ensure!(
            count <= self.0.len() / size,
            "the skeleton says that it holds {count} parts"
        );
        Ok(count)
    }

    fn text(&mut self) -> Result<&'a [u8]> {
        let length = self.u32()? as usize;
        self.take(length)
    }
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
