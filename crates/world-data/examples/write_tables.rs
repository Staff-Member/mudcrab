//! Writes `world_tables.pack` beside a converted database and leaves the other packed files alone:
//! `cargo run -p world-data --example write_tables -- <converted folder>`.

use color_eyre::eyre::{Result, eyre};
use std::{path::PathBuf, time::Instant};

fn main() -> Result<()> {
    let folder: PathBuf = std::env::args_os()
        .nth(1)
        .ok_or_else(|| eyre!("give the converted folder"))?
        .into();
    let start = Instant::now();
    let path = folder.join(world_data::tables::FILE_NAME);
    let bytes = world_data::tables::write(&folder.join("skyrim_world.db"), &path)?;
    println!(
        "{}: {} MB in {:.1?}",
        path.display(),
        bytes / 1_000_000,
        start.elapsed()
    );
    Ok(())
}
