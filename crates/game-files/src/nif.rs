//! Finds single blocks in a model file of the game, without reading the model.

use color_eyre::eyre::{Result, bail, ensure, eyre};

/// A block that begins with a name, as extra data does.
pub(crate) struct Named<'a> {
    /// Its place among all blocks of the file.
    pub number: u32,
    pub name: &'a [u8],
    /// What follows the name.
    pub data: &'a [u8],
}

/// Every block of this kind.
pub(crate) fn blocks<'a>(file: &'a [u8], kind: &str) -> Result<Vec<Named<'a>>> {
    let line = file.iter().position(|byte| *byte == b'\n');
    let line = line.ok_or_else(|| eyre!("the model has no first line"))?;
    ensure!(
        file.starts_with(b"Gamebryo File Format"),
        "the file is no model"
    );
    let mut at = Bytes(&file[line + 1..]);
    let (version, little, user) = (at.u32()?, at.take(1)?[0], at.u32()?);
    ensure!(
        version == 0x1402_0007 && little == 1 && user == 12,
        "the model is of another game: version {version:#x}, {user}"
    );
    let count = at.count(2)?;
    at.u32()?;
    for _ in 0..3 {
        let length = at.take(1)?[0];
        at.take(length.into())?;
    }
    let kinds = usize::from(at.u16()?);
    let mut wanted = None;
    for number in 0..kinds {
        if at.text()? == kind.as_bytes() {
            wanted = Some(number);
        }
    }
    let of = (0..count).map(|_| at.u16()).collect::<Result<Vec<_>>>()?;
    let sizes = (0..count).map(|_| at.u32()).collect::<Result<Vec<_>>>()?;
    let names = at.count(4)?;
    at.u32()?;
    let names = (0..names).map(|_| at.text()).collect::<Result<Vec<_>>>()?;
    let groups = at.count(4)?;
    at.take(groups * 4)?;
    let mut found = Vec::new();
    for (number, (kind, size)) in (0..).zip(of.into_iter().zip(sizes)) {
        let mut block = Bytes(at.take(size as usize)?);
        if Some(usize::from(kind & 0x7fff)) == wanted {
            let name = names.get(block.u32()? as usize).copied();
            // silent-ok: a block without a name is one that nobody looks for by its name.
            let name = name.unwrap_or_default();
            found.push(Named {
                number,
                name,
                data: block.0,
            });
        }
    }
    Ok(found)
}

pub(crate) struct Bytes<'a>(pub &'a [u8]);

impl<'a> Bytes<'a> {
    pub fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let Some((taken, left)) = self.0.split_at_checked(count) else {
            bail!("the skeleton ends too early");
        };
        self.0 = left;
        Ok(taken)
    }

    pub fn u16(&mut self) -> Result<u16> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    pub fn u32(&mut self) -> Result<u32> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }

    /// How many things of at least this size follow. More than fit is a broken file.
    pub fn count(&mut self, size: usize) -> Result<usize> {
        let count = self.u32()? as usize;
        ensure!(
            count <= self.0.len() / size,
            "the skeleton says that it holds {count} parts"
        );
        Ok(count)
    }

    pub fn text(&mut self) -> Result<&'a [u8]> {
        let length = self.u32()? as usize;
        self.take(length)
    }
}
