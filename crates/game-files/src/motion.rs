//! The movements that a model of the game carries, such as `Open` and `Close` of a door.
//!
//! The layout of the blocks is the public one of the modding community (nif.xml).

mod own;

use crate::nif::{Bytes, Model};
use color_eyre::eyre::{Result, ensure, eyre};

pub use own::{Clock, Flow, Own, Shift, own};

/// A named movement (`NiControllerSequence`).
#[derive(Debug, Clone, PartialEq)]
pub struct Motion {
    pub name: String,
    pub seconds: f32,
    pub parts: Vec<Part>,
    /// Words at moments of it in seconds, such as `Sound: DRSWoodOpen`.
    pub words: Vec<(f32, String)>,
}

/// How one part of the model moves.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// The node that moves.
    pub node: String,
    turn: Turn,
    place: Track<3>,
    size: Track<1>,
}

/// Where a part is at a moment, next to what it hangs on. `None` leaves it as the model has it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pose {
    pub place: Option<[f32; 3]>,
    /// x, y, z, w.
    pub turn: Option<[f32; 4]>,
    pub size: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
enum Turn {
    Whole(Vec<(f32, [f32; 4])>),
    /// Around x, then y, then z, in radians.
    Axes(Box<[Track<1>; 3]>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Key<const N: usize> {
    time: f32,
    value: [f32; N],
    /// How it leaves the key and how it comes to it.
    leaves: [f32; N],
    comes: [f32; N],
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Way {
    #[default]
    Straight,
    Curved,
    Jumps,
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Track<const N: usize> {
    way: Way,
    keys: Vec<Key<N>>,
}

impl<const N: usize> Track<N> {
    fn still(value: [f32; N]) -> Self {
        // The game marks a value that is not given with the lowest number there is.
        let given = value.iter().all(|value| value.abs() < 1.0e30);
        let key = Key {
            time: 0.0,
            value,
            leaves: [0.0; N],
            comes: [0.0; N],
        };
        Self {
            way: Way::Straight,
            keys: if given { vec![key] } else { Vec::new() },
        }
    }

    fn read(block: &mut Bytes<'_>) -> Result<Self> {
        let count = block.count(4)?;
        if count == 0 {
            return Ok(Self::default());
        }
        let kind = block.u32()?;
        let way = match kind {
            1 | 3 => Way::Straight,
            2 => Way::Curved,
            5 => Way::Jumps,
            _ => return Err(eyre!("keys of the unknown kind {kind}")),
        };
        let mut keys = Vec::with_capacity(count);
        for _ in 0..count {
            let time = block.f32()?;
            let value = floats(block)?;
            let (mut leaves, mut comes) = ([0.0; N], [0.0; N]);
            if kind == 2 {
                (leaves, comes) = (floats(block)?, floats(block)?);
            } else if kind == 3 {
                // Tension, bias and continuity. The way between such keys is taken as straight.
                floats::<3>(block)?;
            }
            keys.push(Key {
                time,
                value,
                leaves,
                comes,
            });
        }
        let in_order = keys.windows(2).all(|pair| pair[0].time <= pair[1].time);
        ensure!(in_order, "the keys of a movement are out of order");
        Ok(Self { way, keys })
    }

    /// Counts the time from `start` on.
    fn begin_at(&mut self, start: f32) {
        for key in &mut self.keys {
            key.time -= start;
        }
    }

    fn at(&self, time: f32) -> Option<[f32; N]> {
        let after = self.keys.partition_point(|key| key.time <= time);
        let Some(before) = after.checked_sub(1).and_then(|at| self.keys.get(at)) else {
            return self.keys.first().map(|key| key.value);
        };
        let Some(next) = self.keys.get(after) else {
            return Some(before.value);
        };
        let t = (time - before.time) / (next.time - before.time);
        let mut value = before.value;
        for (at, value) in value.iter_mut().enumerate() {
            let (from, to) = (before.value[at], next.value[at]);
            *value = match self.way {
                Way::Jumps => from,
                Way::Straight => from + (to - from) * t,
                Way::Curved => {
                    let (t2, t3) = (t * t, t * t * t);
                    from * (2.0 * t3 - 3.0 * t2 + 1.0)
                        + to * (3.0 * t2 - 2.0 * t3)
                        + before.leaves[at] * (t3 - 2.0 * t2 + t)
                        + next.comes[at] * (t3 - t2)
                }
            };
        }
        Some(value)
    }
}

fn floats<const N: usize>(block: &mut Bytes<'_>) -> Result<[f32; N]> {
    let mut all = [0.0; N];
    for value in &mut all {
        *value = block.f32()?;
        ensure!(value.is_finite(), "a movement leads nowhere");
    }
    Ok(all)
}

/// The game puts w first.
fn quaternion(block: &mut Bytes<'_>) -> Result<[f32; 4]> {
    let [w, x, y, z] = floats(block)?;
    Ok([x, y, z, w])
}

fn product(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let ([ax, ay, az, aw], [bx, by, bz, bw]) = (a, b);
    [
        aw * bx + ax * bw + ay * bz - az * by,
        aw * by - ax * bz + ay * bw + az * bx,
        aw * bz + ax * by - ay * bx + az * bw,
        aw * bw - ax * bx - ay * by - az * bz,
    ]
}

impl Turn {
    fn still(value: [f32; 4]) -> Self {
        let given = value.iter().all(|value| value.abs() < 1.0e30);
        Self::Whole(if given {
            vec![(0.0, value)]
        } else {
            Vec::new()
        })
    }

    fn at(&self, time: f32) -> Option<[f32; 4]> {
        let turn = match self {
            Self::Axes(axes) => {
                let [x, y, z] = [0, 1, 2].map(|axis: usize| {
                    let angle = axes[axis].at(time).map_or(0.0, |[angle]| angle);
                    let (sin, cos) = (angle / 2.0).sin_cos();
                    let mut turn = [0.0, 0.0, 0.0, cos];
                    turn[axis] = sin;
                    turn
                });
                product(z, product(y, x))
            }
            Self::Whole(keys) => {
                let after = keys.partition_point(|(at, _)| *at <= time);
                let before = after.saturating_sub(1);
                let (from, a) = *keys.get(before)?;
                let (to, b) = *keys.get(after).unwrap_or(&(from, a));
                let t = if to > from {
                    ((time - from) / (to - from)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                // The shorter way around.
                let dot: f32 = a.iter().zip(b).map(|(a, b)| a * b).sum();
                let side = if dot < 0.0 { -1.0 } else { 1.0 };
                [0, 1, 2, 3].map(|at| a[at] + (b[at] * side - a[at]) * t)
            }
        };
        let length = turn.iter().map(|value| value * value).sum::<f32>().sqrt();
        (length > 1.0e-6).then(|| turn.map(|value| value / length))
    }
}

impl Part {
    /// Counts the time from `start` on.
    fn begin_at(&mut self, start: f32) {
        match &mut self.turn {
            Turn::Whole(keys) => keys.iter_mut().for_each(|(time, _)| *time -= start),
            Turn::Axes(axes) => axes.iter_mut().for_each(|axis| axis.begin_at(start)),
        }
        self.place.begin_at(start);
        self.size.begin_at(start);
    }

    /// Where it is after so many seconds.
    pub fn at(&self, time: f32) -> Pose {
        Pose {
            place: self.place.at(time),
            turn: self.turn.at(time),
            size: self.size.at(time).map(|[size]| size),
        }
    }
}

/// Every movement of a model that moves its parts.
pub fn motions(file: &[u8]) -> Result<Vec<Motion>> {
    let model = Model::read(file)?;
    let mut motions = Vec::new();
    for (kind, data) in &model.blocks {
        if *kind != b"NiControllerSequence" {
            continue;
        }
        let mut block = Bytes(data);
        let name = model.name(block.u32()?);
        let count = block.count(29)?;
        block.u32()?;
        let mut parts = Vec::new();
        for _ in 0..count {
            let moves = block.u32()?;
            block.take(5)?;
            let node = model.name(block.u32()?);
            block.take(4)?;
            let controller = block.u32()?;
            block.take(8)?;
            // Others change a colour or a light.
            if model.name(controller) == "NiTransformController"
                && let Some(part) = part(&model, node, moves)?
            {
                parts.push(part);
            }
        }
        block.f32()?;
        let words = block.u32()?;
        block.take(8)?;
        let (start, stop) = (block.f32()?, block.f32()?);
        ensure!(
            start.is_finite() && stop.is_finite() && stop >= start,
            "the movement {name} lasts from {start} to {stop}"
        );
        let mut words = read_words(&model, words)?;
        for part in &mut parts {
            part.begin_at(start);
        }
        for (time, _) in &mut words {
            *time -= start;
        }
        motions.push(Motion {
            name,
            seconds: stop - start,
            parts,
            words,
        });
    }
    Ok(motions)
}

fn part(model: &Model<'_>, node: String, number: u32) -> Result<Option<Part>> {
    let Some((b"NiTransformInterpolator", data)) = model.block(number) else {
        return Ok(None);
    };
    let mut block = Bytes(data);
    // These can hold the lowest number there is, which is finite.
    let mut part = Part {
        node,
        place: Track::still(floats(&mut block)?),
        turn: Turn::still(quaternion(&mut block)?),
        size: Track::still(floats(&mut block)?),
    };
    let Some((b"NiTransformData", data)) = model.block(block.u32()?) else {
        return Ok(Some(part));
    };
    let mut block = Bytes(data);
    let count = block.count(4)?;
    if count > 0 {
        let kind = block.u32()?;
        if kind == 4 {
            let mut axis = || Track::read(&mut block);
            part.turn = Turn::Axes(Box::new([axis()?, axis()?, axis()?]));
        } else {
            let mut keys = Vec::with_capacity(count);
            for _ in 0..count {
                keys.push((block.f32()?, quaternion(&mut block)?));
                if kind == 3 {
                    floats::<3>(&mut block)?;
                }
            }
            part.turn = Turn::Whole(keys);
        }
    }
    let (place, size) = (Track::read(&mut block)?, Track::read(&mut block)?);
    if !place.keys.is_empty() {
        part.place = place;
    }
    if !size.keys.is_empty() {
        part.size = size;
    }
    Ok(Some(part))
}

fn read_words(model: &Model<'_>, number: u32) -> Result<Vec<(f32, String)>> {
    let Some((b"NiTextKeyExtraData", data)) = model.block(number) else {
        return Ok(Vec::new());
    };
    let mut block = Bytes(data);
    block.u32()?;
    let count = block.count(8)?;
    (0..count)
        .map(|_| Ok((block.f32()?, model.name(block.u32()?))))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_movement_counts_from_its_start() {
        let mut part = Part {
            node: String::new(),
            turn: Turn::Whole(vec![(10.0, [0.0, 0.0, 0.0, 1.0])]),
            place: Track::still([5.0; 3]),
            size: Track::default(),
        };
        let mut end = part.place.keys[0];
        (part.place.keys[0].time, end.time, end.value) = (10.0, 12.0, [7.0; 3]);
        part.place.keys.push(end);
        part.begin_at(10.0);
        assert_eq!(part.at(1.0).place, Some([6.0; 3]));
        assert_eq!(part.at(1.0).turn, Some([0.0, 0.0, 0.0, 1.0]));
    }

    fn close(a: &[f32], b: &[f32]) {
        let near = a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1.0e-5);
        assert!(a.len() == b.len() && near, "{a:?} is not {b:?}");
    }

    fn key(time: f32, value: f32) -> Key<1> {
        Key {
            time,
            value: [value],
            leaves: [0.0],
            comes: [0.0],
        }
    }

    /// A model with a movement of two seconds that turns the node `Leaf` around z.
    fn door() -> Vec<u8> {
        let words = [
            "Open",
            "Leaf",
            "NiTransformController",
            "start",
            "Sound: Creak",
        ];
        let kinds = [
            "NiControllerSequence",
            "NiTransformInterpolator",
            "NiTransformData",
            "NiTextKeyExtraData",
        ];
        let int = |block: &mut Vec<u8>, values: &[u32]| {
            block.extend(values.iter().flat_map(|value| value.to_le_bytes()));
        };
        let float = |block: &mut Vec<u8>, values: &[f32]| {
            block.extend(values.iter().flat_map(|value| value.to_le_bytes()));
        };
        let mut blocks = vec![Vec::new(); 4];
        int(&mut blocks[0], &[0, 1, 0, 1, u32::MAX]);
        blocks[0].push(0);
        int(&mut blocks[0], &[1, u32::MAX, 2, u32::MAX, u32::MAX]);
        float(&mut blocks[0], &[1.0]);
        int(&mut blocks[0], &[3, 2]);
        float(&mut blocks[0], &[1.0, 0.0, 2.0]);
        int(&mut blocks[0], &[u32::MAX, 1]);
        blocks[0].extend([0, 0]);
        float(&mut blocks[1], &[5.0, 6.0, 7.0]);
        float(&mut blocks[1], &[f32::MIN; 5]);
        int(&mut blocks[1], &[2]);
        // Around x and y nothing, around z from 0 to a quarter turn. No places, no sizes.
        int(&mut blocks[2], &[1, 4, 0, 0, 2, 1]);
        float(
            &mut blocks[2],
            &[0.0, 0.0, 2.0, std::f32::consts::FRAC_PI_2],
        );
        int(&mut blocks[2], &[0, 0]);
        int(&mut blocks[3], &[u32::MAX, 2]);
        float(&mut blocks[3], &[0.0]);
        int(&mut blocks[3], &[3]);
        float(&mut blocks[3], &[0.5]);
        int(&mut blocks[3], &[4]);

        let text = |file: &mut Vec<u8>, text: &str| {
            file.extend((text.len() as u32).to_le_bytes());
            file.extend(text.as_bytes());
        };
        let mut file = b"Gamebryo File Format, Version 20.2.0.7\n".to_vec();
        int(&mut file, &[0x1402_0007]);
        file.push(1);
        int(&mut file, &[12, 4, 100]);
        file.extend([0, 0, 0]);
        file.extend(4_u16.to_le_bytes());
        kinds.iter().for_each(|kind| text(&mut file, kind));
        (0..4_u16).for_each(|kind| file.extend(kind.to_le_bytes()));
        blocks
            .iter()
            .for_each(|block| file.extend((block.len() as u32).to_le_bytes()));
        int(&mut file, &[words.len() as u32, 32]);
        words.iter().for_each(|word| text(&mut file, word));
        int(&mut file, &[0]);
        blocks.iter().for_each(|block| file.extend(block));
        file
    }

    #[test]
    fn a_door_opens() {
        let motions = motions(&door()).unwrap();
        let [open] = &motions[..] else {
            panic!("{motions:?}");
        };
        assert_eq!((open.name.as_str(), open.seconds), ("Open", 2.0));
        let words = [(0.0, "start".to_owned()), (0.5, "Sound: Creak".to_owned())];
        assert_eq!(open.words, words);
        let [leaf] = &open.parts[..] else {
            panic!("{open:?}");
        };
        assert_eq!(leaf.node, "Leaf");
        let pose = leaf.at(1.0);
        assert_eq!((pose.place, pose.size), (Some([5.0, 6.0, 7.0]), None));
        let (sin, cos) = (std::f32::consts::FRAC_PI_8).sin_cos();
        close(&pose.turn.unwrap(), &[0.0, 0.0, sin, cos]);
        // It stays where it ends.
        assert_eq!(leaf.at(2.0), leaf.at(9.0));
        assert!(super::motions(&door()[..200]).is_err());
    }

    #[test]
    fn keys_are_followed_by_their_kind() {
        let keys = vec![key(1.0, 2.0), key(3.0, 6.0)];
        let at = |way, time| {
            let keys = keys.clone();
            Track { way, keys }.at(time).unwrap()[0]
        };
        assert_eq!(at(Way::Straight, 0.0), 2.0);
        assert_eq!(at(Way::Straight, 1.5), 3.0);
        assert_eq!(at(Way::Straight, 5.0), 6.0);
        assert_eq!(at(Way::Jumps, 2.9), 2.0);
        assert_eq!(at(Way::Curved, 2.0), 4.0);
        assert!(at(Way::Curved, 1.5) < at(Way::Straight, 1.5));
        assert_eq!(Track::<1>::default().at(1.0), None);
    }

    #[test]
    #[ignore = "needs an installed Skyrim"]
    fn the_doors_of_the_game_open_and_close() {
        use crate::{bsa::read_entries, detection, source::ArchiveSource};
        use std::fs::File;
        let data = detection::find_skyrim_data_dir().unwrap();
        let (mut doors, mut shut) = (0, 0);
        for archive in ["Skyrim - Meshes0.bsa", "Skyrim - Meshes1.bsa"] {
            let open = || File::open(data.join(archive)).unwrap();
            let entries = read_entries(&ArchiveSource::from_file(open()).unwrap()).unwrap();
            let file = open();
            for entry in entries {
                let name = entry.name.to_lowercase();
                if !name.contains("door") || !name.ends_with(".nif") {
                    continue;
                }
                let motions = motions(&entry.read_from(&file).unwrap());
                let motions = motions.unwrap_or_else(|error| panic!("{name}: {error:#}"));
                let find = |word| motions.iter().find(|motion| motion.name == word);
                let (Some(open), Some(closing)) = (find("Open"), find("Close")) else {
                    continue;
                };
                doors += 1;
                // What closes begins where what opens ended.
                let fits = open.parts.iter().all(|part| {
                    let other = closing.parts.iter().find(|other| other.node == part.node);
                    let (end, begin) = (part.at(open.seconds), other.map(|part| part.at(0.0)));
                    begin.is_some_and(|begin| {
                        let turns = end.turn.zip(begin.turn);
                        turns.is_none_or(|(a, b)| {
                            let dot: f32 = a.iter().zip(b).map(|(a, b)| a * b).sum();
                            dot.abs() > 0.999
                        })
                    })
                });
                shut += usize::from(fits);
            }
        }
        println!("{doors} doors, {shut} of them close from where they opened to");
        assert!(doors > 100 && shut * 10 > doors * 9);
    }
}
