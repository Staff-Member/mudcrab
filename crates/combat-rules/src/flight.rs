//! Arrows and bolts: what they are like, how they fly and how much they hurt.

use crate::{bytes, float};

/// What pulls everything down, in units for each second squared, before an arrow's own part of it.
///
/// STAND-IN(#1321): the strength that the game uses for arrows is unverified. This is the earth's
/// in units of the game.
const GRAVITY: f32 = 686.7;

/// An arrow as its record `AMMO` has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ammo {
    pub projectile: u32,
    pub damage: f32,
    /// Bolts only fit crossbows, and arrows only bows.
    pub is_bolt: bool,
}

impl Ammo {
    /// Reads the field `DATA`.
    pub fn read(data: &[u8]) -> Option<Self> {
        const NO_BOLT: u32 = 0x04;
        let flags = u32::from_le_bytes(bytes(data, 4)?);
        Some(Self {
            projectile: u32::from_le_bytes(bytes(data, 0)?),
            damage: float(data, 8)?,
            is_bolt: flags & NO_BOLT == 0,
        })
    }
}

/// How an arrow flies, as the field `DATA` of its record `PROJ` has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flight {
    /// The part of the usual gravity that pulls it.
    pub gravity: f32,
    /// Units for each second.
    pub speed: f32,
    /// It is gone after so many units.
    pub range: f32,
}

impl Flight {
    pub fn read(data: &[u8]) -> Option<Self> {
        Some(Self {
            gravity: float(data, 4)?,
            speed: float(data, 8)?,
            range: float(data, 12)?,
        })
    }

    /// Where it is after this time, and its velocity then. `up` is the second number.
    pub fn step(&self, at: [f32; 3], velocity: [f32; 3], seconds: f32) -> ([f32; 3], [f32; 3]) {
        let falls = self.gravity * GRAVITY * seconds;
        let [x, y, z] = velocity;
        let mean = [x, y - falls / 2.0, z];
        let mut next = at;
        for (at, speed) in next.iter_mut().zip(mean) {
            *at += speed * seconds;
        }
        (next, [x, y - falls, z])
    }
}

/// The damage of an arrow from a bow that was drawn so far, from 0 to 1 (RF-COMBAT-008).
///
/// STAND-IN(#1321): that the damage of the bow is added before the skill counts is unverified.
pub fn shot(bow: f32, arrow: f32, drawn: f32, settings: &crate::Settings) -> f32 {
    let part = settings.draw_base + settings.draw_mult * drawn.clamp(0.0, 1.0);
    (bow + arrow) * part
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_iron_arrow_falls_a_little_on_its_way() {
        let mut data = vec![0; 4];
        data.extend([0.35_f32, 3_600.0, 60_000.0].map(f32::to_le_bytes).concat());
        let flight = Flight::read(&data).unwrap();
        let (mut at, mut velocity) = ([0.0; 3], [0.0, 0.0, -flight.speed]);
        for _ in 0..60 {
            (at, velocity) = flight.step(at, velocity, 1.0 / 60.0);
        }
        // The same as in one step, whatever the number of frames.
        let (once, _) = flight.step([0.0; 3], [0.0, 0.0, -flight.speed], 1.0);
        assert!((at[1] - once[1]).abs() < 0.1 && (at[2] + 3_600.0).abs() < 0.1);
        assert!((at[1] + 0.35 * GRAVITY / 2.0).abs() < 0.1, "{at:?}");
    }

    #[test]
    fn a_bow_that_is_hardly_drawn_hurts_less() {
        let settings = crate::Settings::default();
        assert!((shot(7.0, 8.0, 1.0, &settings) - 15.0).abs() < 1e-3);
        assert!((shot(7.0, 8.0, 0.0, &settings) - 9.9).abs() < 1e-3);
    }

    #[test]
    fn an_arrow_is_read_from_its_record() {
        let data = [0x11, 0xbe, 3, 0, 4, 0, 0, 0, 0, 0, 0, 0x41, 1, 0, 0, 0];
        let arrow = Ammo::read(&data).unwrap();
        assert_eq!((arrow.projectile, arrow.damage), (0x3be11, 8.0));
        assert!(!arrow.is_bolt);
        assert_eq!(Ammo::read(&data[..8]), None);
    }
}
