//! What a model does on its own all the time: banners wave, wheels turn, and water, fire and mist
//! flow over their shapes.
//!
//! Models that a behaviour file moves are left out: there the file says when something moves.

use super::{Motion, Part, Track, motions, part};
use crate::{
    nif::{Bytes, Model},
    particles::{Emitter, Place, emitters, holds},
};
use color_eyre::eyre::Result;

/// The movements that the game plays by themselves, by their names.
const IDLES: [&str; 2] = ["SpecialIdle", "Idle"];

/// The movements of a lock that is being picked, and of the tools in it.
const TOOLS: [&str; 4] = ["Intro", "Rotate", "PickDamage", "PickBreak"];

/// Everything that moves on its own in a model.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Own {
    pub parts: Vec<(Part, Clock)>,
    pub flows: Vec<Flow>,
    /// How its lid opens and closes.
    pub lid: Option<Box<[Motion; 2]>>,
    /// Movements that wait for the player, such as those of a lock.
    pub tools: Vec<Motion>,
    /// The file of the rules that move it, below `meshes/`.
    pub project: Option<String>,
    /// What gives off smoke, sparks or mist.
    pub emitters: Vec<Emitter>,
    /// The effects that it holds, by their numbers, and where.
    pub holds: Vec<(u32, Place)>,
}

/// How the time of the game becomes that of a movement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clock {
    faster: f32,
    ahead: f32,
    start: f32,
    stop: f32,
    after: After,
}

/// What comes after the end.
#[derive(Debug, Clone, Copy, PartialEq)]
enum After {
    Again,
    Back,
    Nothing,
}

/// What of a texture changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shift {
    /// Where it begins, to the side and down.
    Place(usize),
    /// How often it fits, to the side and down.
    Repeat(usize),
}

/// A texture that moves over a shape.
#[derive(Debug, Clone, PartialEq)]
pub struct Flow {
    /// The name of the shape.
    pub shape: String,
    pub shift: Shift,
    clock: Clock,
    track: Track<1>,
}

impl Own {
    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
            && self.flows.is_empty()
            && self.lid.is_none()
            && self.tools.is_empty()
            && self.project.is_none()
            && self.emitters.is_empty()
            && self.holds.is_empty()
    }
}

impl Clock {
    /// The beginning that every time-controlled block has, and its target.
    fn read(block: &mut Bytes<'_>) -> Result<(Self, u32)> {
        block.u32()?;
        let after = match block.u16()? >> 1 & 3 {
            0 => After::Again,
            1 => After::Back,
            _ => After::Nothing,
        };
        let clock = Self {
            faster: block.f32()?,
            ahead: block.f32()?,
            start: block.f32()?,
            stop: block.f32()?,
            after,
        };
        Ok((clock, block.u32()?))
    }

    /// Whether anything can happen in it.
    fn runs(&self) -> bool {
        let all = [self.faster, self.ahead, self.start, self.stop];
        all.iter().all(|value| value.is_finite()) && self.stop > self.start && self.faster != 0.0
    }

    pub fn at(&self, time: f32) -> f32 {
        let (time, length) = (time * self.faster + self.ahead, self.stop - self.start);
        self.start
            + match self.after {
                After::Again => time.rem_euclid(length),
                After::Back => length - (time.rem_euclid(length * 2.0) - length).abs(),
                After::Nothing => time.clamp(0.0, length),
            }
    }
}

impl Flow {
    /// The value after so many seconds of the game.
    pub fn at(&self, time: f32) -> Option<f32> {
        self.track.at(self.clock.at(time)).map(|[value]| value)
    }
}

/// Reads what moves on its own.
pub fn own(file: &[u8]) -> Result<Own> {
    let model = Model::read(file)?;
    let mut own = Own {
        holds: holds(&model)?,
        ..Own::default()
    };
    let has = |wanted: &[u8]| model.blocks.iter().any(|(kind, _)| *kind == wanted);
    let rules = (model.blocks.iter()).find(|(kind, _)| *kind == b"BSBehaviorGraphExtraData");
    if let Some((_, data)) = rules {
        let mut block = Bytes(data);
        block.u32()?;
        let project = model.name(block.u32()?);
        own.project = (!project.is_empty()).then_some(project);
        return Ok(own);
    }
    own.emitters = emitters(&model)?;
    if has(b"NiControllerManager") {
        let mut all = motions(file)?;
        let mut named = |name: &str| {
            let at = all.iter().position(|it| it.name == name)?;
            Some(all.swap_remove(at))
        };
        let lid = named("Open").zip(named("Close"));
        own.lid = lid.map(|(open, close)| Box::new([open, close]));
        own.tools = TOOLS.iter().filter_map(|name| named(name)).collect();
        let idle = IDLES.iter().find_map(|name| named(name));
        if let Some(idle) = idle {
            let clock = Clock {
                faster: 1.0,
                ahead: 0.0,
                start: 0.0,
                stop: idle.seconds,
                after: After::Again,
            };
            if clock.runs() {
                own.parts = idle.parts.into_iter().map(|part| (part, clock)).collect();
            }
        }
        return Ok(own);
    }
    for (kind, data) in &model.blocks {
        let shift = match *kind {
            b"NiTransformController" => None,
            b"BSEffectShaderPropertyFloatController" => Some([6, 7, 8, 9]),
            b"BSLightingShaderPropertyFloatController" => Some([20, 21, 22, 23]),
            _ => continue,
        };
        let mut block = Bytes(data);
        let (clock, target) = Clock::read(&mut block)?;
        let moves = block.u32()?;
        if !clock.runs() {
            continue;
        }
        let Some(numbers) = shift else {
            let node = model.block(target).map(|(_, data)| Bytes(data).u32());
            if let Some(node) = node.transpose()?
                && let Some(part) = part(&model, model.name(node), moves)?
            {
                own.parts.push((part, clock));
            }
            continue;
        };
        let what = block.u32()?;
        let shift = match numbers.iter().position(|number| *number == what) {
            Some(at) if at % 2 == 0 => Shift::Place(at / 2),
            Some(at) => Shift::Repeat(at / 2),
            // Others change how bright or how clear it is.
            None => continue,
        };
        if let (Some(track), Some(shape)) = (numbers_of(&model, moves)?, shape_of(&model, target)?)
        {
            own.flows.push(Flow {
                shape,
                shift,
                clock,
                track,
            });
        }
    }
    Ok(own)
}

fn numbers_of(model: &Model<'_>, number: u32) -> Result<Option<Track<1>>> {
    let Some((b"NiFloatInterpolator", data)) = model.block(number) else {
        return Ok(None);
    };
    let mut block = Bytes(data);
    block.u32()?;
    let Some((b"NiFloatData", data)) = model.block(block.u32()?) else {
        return Ok(None);
    };
    let track = Track::read(&mut Bytes(data))?;
    Ok((track.keys.len() > 1).then_some(track))
}

/// The name of the shape with this look.
fn shape_of(model: &Model<'_>, look: u32) -> Result<Option<String>> {
    for (kind, data) in &model.blocks {
        if !matches!(
            *kind,
            b"BSTriShape" | b"BSMeshLODTriShape" | b"BSSubIndexTriShape"
        ) {
            continue;
        }
        let mut block = Bytes(data);
        let name = block.u32()?;
        let extras = block.count(4)?;
        // The extras, a controller, flags, its place, turn and size, a body, a ball around it and a
        // skin.
        block.take(extras * 4 + 4 + 4 + 12 + 36 + 4 + 4 + 16 + 4)?;
        if block.u32()? == look {
            return Ok(Some(model.name(name)));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_begins_again_or_goes_back() {
        let clock = |after| Clock {
            faster: 2.0,
            ahead: 1.0,
            start: 10.0,
            stop: 14.0,
            after,
        };
        let at = |after, time| clock(after).at(time);
        assert_eq!((at(After::Again, 0.0), at(After::Again, 2.0)), (11.0, 11.0));
        assert_eq!((at(After::Back, 1.5), at(After::Back, 2.0)), (14.0, 13.0));
        assert_eq!(at(After::Nothing, 100.0), 14.0);
    }

    #[test]
    #[ignore = "needs an installed Skyrim"]
    fn fires_burn_and_torches_hold_their_flames() {
        use crate::{bsa::read_entries, detection, source::ArchiveSource};
        use std::{collections::HashMap, fs::File};
        let data = detection::find_skyrim_data_dir().unwrap();
        let wanted = [
            "fxfirewithembers01.nif",
            "fxfirewithembers02.nif",
            "campfire01burning.nif",
            "fxfire01new.nif",
            "torchpermanent01.nif",
            "mpstorchfire01.nif",
            "mpstorchembers01.nif",
            "mpscandleflame01.nif",
            "mpsfiresmall01.nif",
            "mpssmokechimney01.nif",
        ];
        let mut found = HashMap::new();
        for archive in ["Skyrim - Meshes0.bsa", "Skyrim - Meshes1.bsa"] {
            let open = || File::open(data.join(archive)).unwrap();
            let entries = read_entries(&ArchiveSource::from_file(open()).unwrap()).unwrap();
            let file = open();
            for entry in entries {
                let name = entry.name.to_lowercase();
                let file_name = name.rsplit(['\\', '/']).next();
                let wanted = wanted.iter().find(|wanted| file_name == Some(**wanted));
                if let Some(name) = wanted {
                    found.insert(*name, own(&entry.read_from(&file).unwrap()).unwrap());
                }
            }
        }
        for (name, own) in &found {
            let flows = own.flows.iter();
            let flows: Vec<_> = flows
                .map(|flow| (&flow.shape, flow.shift, flow.at(0.2), flow.at(0.7)))
                .collect();
            println!("{name}: {flows:?}");
            for emitter in &own.emitters {
                let (rate, most, look) = (emitter.rate, emitter.most, &emitter.look.texture);
                println!("  gives {rate} a second, {most} at most, {look}");
            }
            println!("  holds {:?}", own.holds);
        }
        assert!(!found["fxfirewithembers01.nif"].flows.is_empty());
        assert!(!found["torchpermanent01.nif"].holds.is_empty());
        assert!(!found["mpstorchfire01.nif"].emitters.is_empty());
        assert!(!found["mpscandleflame01.nif"].emitters.is_empty());
    }
}
