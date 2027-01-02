//! Smoke, sparks, mist and drips as the models of the game describe them.
//!
//! The layout of the blocks is the public one of the modding community (nif.xml).

use crate::nif::{Bytes, Model};
use color_eyre::eyre::{Result, ensure};

/// What comes out of one place of a model. Places and ways are those of the whole model.
#[derive(Debug, Clone, PartialEq)]
pub struct Emitter {
    /// How many there can be at once, and how many come in a second.
    pub most: u16,
    pub rate: f32,
    /// Where they come from, and the shape of that place.
    pub from: Place,
    pub shape: Shape,
    /// A value, and by how much it differs at most in all.
    pub speed: [f32; 2],
    /// The angles away from up, and around it.
    pub away: [f32; 2],
    pub around: [f32; 2],
    pub radius: [f32; 2],
    pub seconds: [f32; 2],
    pub pulls: Vec<Pull>,
    /// The part of the speed that is lost in a second.
    pub drag: f32,
    /// How fast they turn in radians, their first angle, and whether some turn the other way.
    pub spin: [f32; 2],
    pub angle: [f32; 2],
    pub both_ways: bool,
    pub colors: Option<Colors>,
    /// The size over the life, in even steps.
    pub sizes: Vec<f32>,
    /// The pictures on the texture: left, width, top, height.
    pub pictures: Vec<[f32; 4]>,
    pub plays: Option<Plays>,
    pub look: Look,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    /// Half of each side.
    Box([f32; 3]),
    /// Radius and half the height.
    Cylinder(f32, f32),
    Ball(f32),
}

/// Something that pulls them, in units and seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pull {
    pub way: [f32; 3],
    /// The place that it pulls to, if it does not pull the same way everywhere.
    pub to: Option<[f32; 3]>,
    pub strength: f32,
}

/// Three colours over the life, and how they come and go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colors {
    /// The parts of the life at which it has come, and begins to go.
    pub fade: [f32; 2],
    /// The end of the first, the start of the second, its end, and the start of the third.
    pub steps: [f32; 4],
    pub colors: [[f32; 4]; 3],
}

/// How the pictures follow one another.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plays {
    pub first: [f32; 2],
    pub last: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Look {
    pub texture: String,
    pub color: [f32; 4],
    pub strength: f32,
    /// It brightens what is behind it, and covers nothing.
    pub adds: bool,
    pub gradient: Option<Gradient>,
}

/// A texture out of which the grey of the picture takes its colour, as most fire does.
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub texture: String,
    /// Whether it gives the colour, and whether it gives the clearness.
    pub gives: [bool; 2],
}

/// Where something is: turned, then sized, then moved.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub at: [f32; 3],
    /// Row by row.
    pub turn: [[f32; 3]; 3],
    pub size: f32,
}

impl Emitter {
    /// The same, for an effect that a model holds at a place.
    #[must_use]
    pub fn held_at(mut self, place: &Place) -> Self {
        self.from = place.below(&self.from);
        for value in self.radius.iter_mut().chain(&mut self.speed) {
            *value *= place.size;
        }
        for pull in &mut self.pulls {
            pull.way = place.turned(pull.way);
            pull.strength *= place.size;
            pull.to = pull.to.map(|to| place.of(to));
        }
        self
    }
}

impl Place {
    const HERE: Self = Self {
        at: [0.0; 3],
        turn: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        size: 1.0,
    };

    pub fn turned(&self, way: [f32; 3]) -> [f32; 3] {
        self.turn
            .map(|row| row.iter().zip(way).map(|(a, b)| a * b).sum())
    }

    pub fn of(&self, point: [f32; 3]) -> [f32; 3] {
        let turned = self.turned(point);
        [0, 1, 2].map(|axis| turned[axis] * self.size + self.at[axis])
    }

    /// The place of something that hangs on this one.
    fn below(&self, inner: &Self) -> Self {
        let column = |at: usize| self.turned([0, 1, 2].map(|row: usize| inner.turn[row][at]));
        let columns = [column(0), column(1), column(2)];
        Self {
            at: self.of(inner.at),
            turn: [0, 1, 2].map(|row| [0, 1, 2].map(|at: usize| columns[at][row])),
            size: self.size * inner.size,
        }
    }
}

/// Everything that comes out of a model.
pub(crate) fn emitters(model: &Model<'_>) -> Result<Vec<Emitter>> {
    let gives = |(kind, _): &(&[u8], &[u8])| *kind == b"NiParticleSystem";
    if !model.blocks.iter().any(gives) {
        return Ok(Vec::new());
    }
    let places = places(model)?;
    let mut all = Vec::new();
    for (kind, data) in &model.blocks {
        if *kind == b"NiParticleSystem" {
            all.extend(emitter(model, &places, data)?);
        }
    }
    Ok(all)
}

/// The places at which a model holds an effect of the game, and the number of each effect. The
/// flames of torches and candles are such effects.
pub(crate) fn holds(model: &Model<'_>) -> Result<Vec<(u32, Place)>> {
    let holds = |(kind, _): &(&[u8], &[u8])| *kind == b"BSValueNode";
    if !model.blocks.iter().any(holds) {
        return Ok(Vec::new());
    }
    let mut all = Vec::new();
    for ((kind, data), place) in model.blocks.iter().zip(places(model)?) {
        if let (b"BSValueNode", Some(place)) = (*kind, place) {
            // What a node has, and then the number and a byte of flags.
            let mut block = Bytes(data);
            thing(&mut block)?;
            for _ in 0..2 {
                let count = block.count(4)?;
                block.take(count * 4)?;
            }
            all.push((block.u32()?, place));
        }
    }
    Ok(all)
}

/// The controller and the place that everything in a scene begins with.
fn thing(block: &mut Bytes<'_>) -> Result<(u32, Place)> {
    block.u32()?;
    let extras = block.count(4)?;
    block.take(extras * 4)?;
    let controller = block.u32()?;
    block.u32()?;
    let at = floats(block)?;
    let turn = [floats(block)?, floats(block)?, floats(block)?];
    let size = block.f32()?;
    block.u32()?;
    Ok((controller, Place { at, turn, size }))
}

/// Where each block of the model is. `None` for what is not in the scene.
fn places(model: &Model<'_>) -> Result<Vec<Option<Place>>> {
    let mut places = vec![None; model.blocks.len()];
    let mut open = vec![(0u32, Place::HERE)];
    while let Some((number, above)) = open.pop() {
        let (Some((kind, data)), Some(place)) =
            (model.block(number), places.get_mut(number as usize))
        else {
            continue;
        };
        let is_master = kind == b"BSMasterParticleSystem";
        let is_node = is_master || kind.ends_with(b"Node");
        if place.is_some() || !is_node && !kind.ends_with(b"Shape") && kind != b"NiParticleSystem" {
            continue;
        }
        let mut block = Bytes(data);
        let (_, own) = thing(&mut block)?;
        // The place of the root is that of the thing in the world.
        let here = if number == 0 {
            above
        } else {
            above.below(&own)
        };
        *place = Some(here);
        if is_node {
            for _ in 0..block.count(4)? {
                open.push((block.u32()?, here));
            }
            if is_master {
                let effects = block.count(4)?;
                block.take(effects * 4 + 2)?;
                for _ in 0..block.count(4)? {
                    open.push((block.u32()?, here));
                }
            }
        }
    }
    Ok(places)
}

fn floats<const N: usize>(block: &mut Bytes<'_>) -> Result<[f32; N]> {
    let mut all = [0.0; N];
    for value in &mut all {
        *value = block.f32()?;
        ensure!(value.is_finite(), "a number of the particles is none");
    }
    Ok(all)
}

fn emitter(model: &Model<'_>, places: &[Option<Place>], data: &[u8]) -> Result<Option<Emitter>> {
    let mut block = Bytes(data);
    let (mut controller, _) = thing(&mut block)?;
    // A ball around it and a skin.
    block.take(16 + 4)?;
    let (look, blend) = (block.u32()?, block.u32()?);
    block.take(8 + 8)?;
    let (most, pictures) = match model.block(block.u32()?) {
        Some((b"NiPSysData", data)) => pictures(data)?,
        _ => return Ok(None),
    };
    block.take(1)?;
    let modifiers = (0..block.count(4)?)
        .map(|_| block.u32())
        .collect::<Result<Vec<_>>>()?;
    let place = |number: u32| {
        let place = places.get(number as usize).copied().flatten();
        place.unwrap_or(Place::HERE)
    };

    let mut rate = None;
    // More links than blocks are a ring.
    for _ in 0..model.blocks.len() {
        let Some((kind, data)) = model.block(controller) else {
            break;
        };
        let mut block = Bytes(data);
        controller = block.u32()?;
        block.take(22)?;
        // The second begins like the first, and then tells who else is fed.
        if matches!(kind, b"NiPSysEmitterCtlr" | b"BSPSysMultiTargetEmitterCtlr") {
            rate = Some(mean(model, block.u32()?)?);
        }
    }
    let Some(rate) = rate.filter(|rate| *rate > 0.0) else {
        return Ok(None);
    };
    let Some(look) = self::look(model, look, blend)? else {
        return Ok(None);
    };
    let mut made = Emitter {
        most,
        rate,
        from: Place::HERE,
        shape: Shape::Ball(0.0),
        speed: [0.0; 2],
        away: [0.0; 2],
        around: [0.0; 2],
        radius: [0.0; 2],
        seconds: [0.0; 2],
        pulls: Vec::new(),
        drag: 0.0,
        spin: [0.0; 2],
        angle: [0.0; 2],
        both_ways: false,
        colors: None,
        sizes: Vec::new(),
        pictures,
        plays: None,
        look,
    };
    for number in modifiers {
        let Some((kind, data)) = model.block(number) else {
            continue;
        };
        let mut block = Bytes(data);
        block.take(12)?;
        if block.take(1)?[0] == 0 {
            continue;
        }
        match kind {
            b"NiPSysCylinderEmitter"
            | b"NiPSysBoxEmitter"
            | b"NiPSysSphereEmitter"
            | b"NiPSysMeshEmitter" => {
                made.speed = floats(&mut block)?;
                made.away = floats(&mut block)?;
                made.around = floats(&mut block)?;
                floats::<4>(&mut block)?;
                made.radius = floats(&mut block)?;
                made.seconds = floats(&mut block)?;
                // STAND-IN(#1321): those that come out of a shape come out of a ball around it.
                if kind == b"NiPSysMeshEmitter" {
                    if block.count(4)? > 0 {
                        made.from = place(block.u32()?);
                    }
                    made.shape = Shape::Ball(16.0);
                    continue;
                }
                made.from = place(block.u32()?);
                made.shape = match kind {
                    b"NiPSysBoxEmitter" => Shape::Box(floats(&mut block)?.map(|side| side / 2.0)),
                    b"NiPSysCylinderEmitter" => {
                        let [radius, height] = floats(&mut block)?;
                        Shape::Cylinder(radius, height / 2.0)
                    }
                    _ => Shape::Ball(block.f32()?),
                };
            }
            b"NiPSysGravityModifier" => {
                let from = place(block.u32()?);
                let way = from.turned(floats(&mut block)?);
                block.f32()?;
                let strength = block.f32()?;
                let to = (block.u32()? == 1).then_some(from.at);
                made.pulls.push(Pull { way, to, strength });
            }
            b"NiPSysDragModifier" => {
                block.take(4 + 12)?;
                made.drag += block.f32()?.max(0.0);
            }
            b"NiPSysRotationModifier" => {
                made.spin = floats(&mut block)?;
                made.angle = floats(&mut block)?;
                made.both_ways = block.take(1)?[0] != 0;
            }
            b"BSPSysSimpleColorModifier" => {
                made.colors = Some(Colors {
                    fade: floats(&mut block)?,
                    steps: floats(&mut block)?,
                    colors: [
                        floats(&mut block)?,
                        floats(&mut block)?,
                        floats(&mut block)?,
                    ],
                });
            }
            b"BSPSysScaleModifier" => {
                let count = block.count(4)?;
                let sizes = (0..count).map(|_| block.f32());
                made.sizes = sizes.collect::<Result<_>>()?;
            }
            b"BSPSysSubTexModifier" => {
                let [first, differs, last] = floats(&mut block)?;
                let first = [first, differs];
                made.plays = Some(Plays { first, last });
            }
            _ => {}
        }
    }
    Ok((made.seconds[0] > 0.0 && made.radius[0] > 0.0).then_some(made))
}

/// The mean of a number over its movement.
fn mean(model: &Model<'_>, number: u32) -> Result<f32> {
    let Some((b"NiFloatInterpolator", data)) = model.block(number) else {
        return Ok(0.0);
    };
    let mut block = Bytes(data);
    let still = block.f32()?;
    let Some((b"NiFloatData", data)) = model.block(block.u32()?) else {
        return Ok(if still.abs() < 1.0e30 { still } else { 0.0 });
    };
    let mut block = Bytes(data);
    let count = block.count(4)?;
    if count == 0 {
        return Ok(0.0);
    }
    let more = match block.u32()? {
        2 => 8,
        3 => 12,
        _ => 0,
    };
    let mut sum = 0.0;
    for _ in 0..count {
        block.f32()?;
        sum += block.f32()?;
        block.take(more)?;
    }
    #[allow(clippy::cast_precision_loss, reason = "there are a few keys")]
    Ok(sum / count as f32)
}

/// How many there can be, and the pictures on their texture.
fn pictures(data: &[u8]) -> Result<(u16, Vec<[f32; 4]>)> {
    let mut block = Bytes(data);
    block.u32()?;
    let most = block.u16()?;
    // What of their shapes is there, a ball around them, and which numbers each of them has.
    block.take(33 + 8)?;
    let count = block.count(16)?;
    let pictures = (0..count).map(|_| floats(&mut block));
    Ok((most, pictures.collect::<Result<_>>()?))
}

fn look(model: &Model<'_>, look: u32, blend: u32) -> Result<Option<Look>> {
    let Some((b"BSEffectShaderProperty", data)) = model.block(look) else {
        return Ok(None);
    };
    let mut block = Bytes(data);
    block.u32()?;
    let extras = block.count(4)?;
    block.take(extras * 4 + 4)?;
    let flags = block.u32()?;
    block.take(4 + 16)?;
    let path = |text: &[u8]| {
        let path = String::from_utf8_lossy(text);
        path.trim_end_matches('\0').to_lowercase()
    };
    let texture = path(block.text()?);
    block.take(4 + 16)?;
    let (color, strength) = (floats(&mut block)?, block.f32()?);
    block.take(4)?;
    let gradient = Gradient {
        texture: path(block.text()?),
        gives: [flags & 0x10 != 0, flags & 0x20 != 0],
    };
    let is_used = gradient.gives != [false; 2] && !gradient.texture.is_empty();
    let adds = match model.block(blend) {
        Some((b"NiAlphaProperty", data)) => {
            let mut block = Bytes(data);
            block.take(12)?;
            // The factor of what is behind it: all of it.
            block.u16()? >> 5 & 15 == 0
        }
        _ => false,
    };
    Ok((!texture.is_empty()).then_some(Look {
        texture,
        color,
        strength,
        adds,
        gradient: is_used.then_some(gradient),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_hangs_on_something_turns_with_it() {
        let quarter = Place {
            at: [10.0, 0.0, 0.0],
            turn: [[0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]],
            size: 2.0,
        };
        let inner = Place {
            at: [1.0, 0.0, 0.0],
            ..Place::HERE
        };
        let both = quarter.below(&inner);
        assert_eq!(both.at, [10.0, 2.0, 0.0]);
        assert_eq!(both.of([1.0, 0.0, 0.0]), [10.0, 4.0, 0.0]);
    }
}
