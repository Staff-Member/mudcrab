//! How strong people are, and what a blow does to them.
//!
//! The formulas were traced in the game's own program. See `docs/research/retail/q11-detection.md` and
//! `docs/research/retail/q12-combat-damage.md`.

pub mod actor;
pub mod flight;
pub mod hit;
pub mod notice;
pub mod pool;
pub mod settings;
pub mod side;
pub mod style;
pub mod weapon;

pub use settings::Settings;

fn bytes<const N: usize>(data: &[u8], at: usize) -> Option<[u8; N]> {
    data.get(at..)?.first_chunk().copied()
}

fn float(data: &[u8], at: usize) -> Option<f32> {
    bytes(data, at)
        .map(f32::from_le_bytes)
        .filter(|value| value.is_finite())
}
