//! Reads Skyrim's installed files where they are: its `Data` folder, its BSA archives and the
//! textures inside them. The converter, the launcher and the engine share this crate, so all of
//! them choose the same file when several plugins or mods supply it.

pub mod bsa;
pub mod bsa_name;
pub mod dds;
pub mod detection;
pub mod files;
pub mod furniture;
pub mod lighting;
pub mod load_order;
pub mod motion;
pub mod music;
mod nif;
pub mod particles;
pub mod plugin;
pub mod skeleton;
pub mod sounds;
pub mod source;
pub mod source_names;
pub mod textures;

#[cfg(test)]
#[path = "../../converter/src/test_strategies.rs"]
mod test_strategies;

/// A growing `Vec` can hold its old and doubled allocations during reallocation.
pub fn growing_buffer_bytes(len: usize) -> usize {
    len.saturating_add(1).saturating_mul(3).max(8)
}
