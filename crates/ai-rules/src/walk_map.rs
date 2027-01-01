//! Reads the maps of where people and animals can walk: triangles that touch each other.
//!
//! An exterior map covers one cell, and links lead on to the maps beside it.

use crate::package::Forms;
use color_eyre::eyre::{Result, bail, ensure, eyre};

const VERSION: u32 = 12;
/// Of a triangle: the edge leads to a [`Link`]. One flag for each of the three edges.
const LEADS_AWAY: [u16; 3] = [1, 2, 4];
const PREFERRED: u16 = 1 << 6;
const WATER: u16 = 1 << 9;

#[derive(Debug, Clone, PartialEq)]
pub struct WalkMap {
    pub place: Place,
    pub points: Vec<[f32; 3]>,
    pub triangles: Vec<Triangle>,
    pub doors: Vec<Door>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    Interior(u32),
    Exterior { world: u32, x: i16, y: i16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Triangle {
    pub points: [u16; 3],
    /// What lies beyond the edges from each point to the next one.
    pub beyond: [Beyond; 3],
    /// A road or a path, which people like to take.
    pub preferred: bool,
    pub water: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beyond {
    Nothing,
    /// A triangle of the same map.
    Here(u16),
    Link(Link),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub how: How,
    pub map: u32,
    pub triangle: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Walk,
    ClimbUp,
    DropDown,
    /// Something that is switched on and off.
    Portal,
}

/// The triangle in front of a door.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Door {
    pub triangle: u16,
    pub door: u32,
}

impl WalkMap {
    /// Where the map lies, from the first bytes of the field `NVNM`.
    pub fn place(start: &[u8], forms: Forms) -> Result<Place> {
        Bytes(start).place(forms)
    }

    /// From the field `NVNM` of a record.
    pub fn read(field: &[u8], forms: Forms) -> Result<Self> {
        let mut bytes = Bytes(field);
        let place = bytes.place(forms)?;
        let points = bytes.list(12, |bytes| Ok([bytes.f32()?, bytes.f32()?, bytes.f32()?]))?;
        ensure!(
            points.iter().flatten().all(|value| value.is_finite()),
            "a point of the map is nowhere"
        );
        let raw = bytes.list(16, |bytes| {
            let points = [bytes.u16()?, bytes.u16()?, bytes.u16()?];
            let beyond = [bytes.i16()?, bytes.i16()?, bytes.i16()?];
            let flags = bytes.u16()?;
            bytes.u16()?;
            Ok((points, beyond, flags))
        })?;
        let links = bytes.list(10, |bytes| {
            let how = match bytes.u32()? {
                0 => How::Walk,
                1 => How::ClimbUp,
                2 => How::DropDown,
                3 => How::Portal,
                other => bail!("the map has a link of the kind {other}"),
            };
            Ok(Link {
                how,
                map: forms(bytes.u32()?),
                triangle: bytes.u16()?,
            })
        })?;
        let doors = bytes.list(10, |bytes| {
            let triangle = bytes.u16()?;
            bytes.u32()?;
            Ok(Door {
                triangle,
                door: forms(bytes.u32()?),
            })
        })?;
        // What follows helps the game to hide behind things and to find a triangle.
        let triangles = raw
            .iter()
            .map(|(corners, next, flags)| {
                ensure!(
                    corners
                        .iter()
                        .all(|corner| usize::from(*corner) < points.len()),
                    "a triangle has a corner that is not there"
                );
                let mut beyond = [Beyond::Nothing; 3];
                for edge in 0..3 {
                    let Ok(next) = usize::try_from(next[edge]) else {
                        continue;
                    };
                    beyond[edge] = if flags & LEADS_AWAY[edge] != 0 {
                        let link = links.get(next);
                        Beyond::Link(*link.ok_or_else(|| eyre!("the link {next} is not there"))?)
                    } else {
                        ensure!(next < raw.len(), "the triangle {next} is not there");
                        Beyond::Here(next as u16)
                    };
                }
                Ok(Triangle {
                    points: *corners,
                    beyond,
                    preferred: flags & PREFERRED != 0,
                    water: flags & WATER != 0,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            place,
            points,
            triangles,
            doors,
        })
    }
}

struct Bytes<'a>(&'a [u8]);

impl Bytes<'_> {
    fn place(&mut self, forms: Forms) -> Result<Place> {
        let version = self.u32()?;
        ensure!(version == VERSION, "the map has the version {version}");
        self.u32()?;
        let world = forms(self.u32()?);
        Ok(if world == 0 {
            Place::Interior(forms(self.u32()?))
        } else {
            let (y, x) = (self.i16()?, self.i16()?);
            Place::Exterior { world, x, y }
        })
    }

    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (taken, left) = self
            .0
            .split_first_chunk()
            .ok_or_else(|| eyre!("the map ends too early"))?;
        self.0 = left;
        Ok(*taken)
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take()?))
    }

    fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_le_bytes(self.take()?))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take()?))
    }

    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.take()?))
    }

    /// A count, and that many things of this size.
    fn list<T>(
        &mut self,
        size: usize,
        mut read: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let count = self.u32()? as usize;
        ensure!(
            count <= self.0.len() / size,
            "the map says that it holds {count} parts"
        );
        (0..count).map(|_| read(self)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two triangles that share an edge, and a link on to another map.
    fn map(second_corner: u16, next: i16) -> Vec<u8> {
        let mut field = Vec::new();
        for number in [VERSION, 0, 0x3c] {
            field.extend(number.to_le_bytes());
        }
        for number in [-3_i16, 5] {
            field.extend(number.to_le_bytes());
        }
        field.extend(4_u32.to_le_bytes());
        for number in [
            0.0_f32, 0.0, 1.0, 9.0, 0.0, 1.0, 9.0, 9.0, 1.0, 0.0, 9.0, 1.0,
        ] {
            field.extend(number.to_le_bytes());
        }
        field.extend(2_u32.to_le_bytes());
        for (numbers, flags) in [
            ([0, 1, 2, -1, -1, 1], PREFERRED),
            ([0, second_corner as i16, 3, 0, next, -1], 2),
        ] {
            numbers
                .iter()
                .for_each(|number: &i16| field.extend(number.to_le_bytes()));
            field.extend(flags.to_le_bytes());
            field.extend([0; 2]);
        }
        field.extend(1_u32.to_le_bytes());
        field.extend([2, 0, 0, 0, 0x77, 0, 0, 0, 8, 0]);
        field.extend(1_u32.to_le_bytes());
        field.extend([1, 0, 1, 2, 3, 4, 0x99, 0, 0, 0]);
        field
    }

    #[test]
    fn triangles_know_what_lies_beyond_their_edges() {
        let map = WalkMap::read(&map(2, 0), &|id| id).unwrap();
        assert_eq!(
            map.place,
            Place::Exterior {
                world: 0x3c,
                x: 5,
                y: -3
            }
        );
        assert_eq!(map.points.len(), 4);
        let [one, two] = map.triangles[..] else {
            panic!("{map:?}");
        };
        assert_eq!(
            one.beyond,
            [Beyond::Nothing, Beyond::Nothing, Beyond::Here(1)]
        );
        assert!(one.preferred && !one.water);
        let down = Link {
            how: How::DropDown,
            map: 0x77,
            triangle: 8,
        };
        assert_eq!(
            two.beyond,
            [Beyond::Here(0), Beyond::Link(down), Beyond::Nothing]
        );
        assert_eq!(
            map.doors,
            [Door {
                triangle: 1,
                door: 0x99
            }]
        );
    }

    #[test]
    fn a_broken_map_is_refused() {
        let whole = map(2, 0);
        for end in 0..whole.len() {
            assert!(WalkMap::read(&whole[..end], &|id| id).is_err(), "{end}");
        }
        assert!(WalkMap::read(&map(4, 0), &|id| id).is_err());
        assert!(WalkMap::read(&map(2, 1), &|id| id).is_err());
    }
}
