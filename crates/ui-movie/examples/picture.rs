//! Paints a movie of the installed game as a picture.
//!
//! `picture <movie> <out.png> [width height [frames]] [clip=label ..] [field:=words ..]`
//! With `list` instead of a file it prints everything on the stage.

use game_files::{bsa, detection, source::ArchiveSource};
use std::{error::Error, fs::File, sync::Arc};
use ui_movie::{Library, Movie, Part, Player, player::Node, raster::Painter};

fn print(node: &Node, deep: usize) {
    for (depth, child) in node.children() {
        let kind = match child.what.part() {
            Some(Part::Clip(clip)) => format!("clip of {} frames", clip.frames.len()),
            Some(Part::Field(field)) => format!("field {:?}", field.text),
            Some(Part::Shape(_)) => "shape".into(),
            Some(_) => "other".into(),
            None => "nothing".into(),
        };
        let name = child.name.as_deref().unwrap_or("-");
        let [.., x, y] = child.matrix.0;
        let alpha = child.tint.times[3];
        println!(
            "{:>1$}{depth} {name} {kind} at {x} {y} alpha {alpha}",
            "",
            deep * 2
        );
        print(child, deep + 1);
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [name, to, rest @ ..] = &args[..] else {
        return Err("name a movie and a file".into());
    };
    let data = detection::find_skyrim_data_dir().ok_or("the game is not installed")?;
    let source = ArchiveSource::from_file(File::open(data.join("Skyrim - Interface.bsa"))?)?;
    let entries = bsa::read_entries(&source)?;
    let read = |wanted: &str| -> Result<Vec<u8>, Box<dyn Error>> {
        let wanted = wanted.replace('\\', "/").to_lowercase();
        let wanted = wanted.rsplit('/').next().unwrap_or(&wanted);
        let entry = entries.iter().find(|entry| {
            let name = entry.name.replace('\\', "/").to_lowercase();
            name.rsplit('/').next() == Some(wanted)
        });
        let entry = entry.ok_or_else(|| format!("there is no {wanted}"))?;
        Ok(entry.decompress(&source)?)
    };
    let mut library = Library::default();
    let config = String::from_utf8_lossy(&read("fontconfig.txt")?).into_owned();
    for font in library.read_fonts(&config) {
        library.add(&font, Movie::read(&read(&font)?)?);
    }
    let movie = library.add(name, Movie::read(&read(name)?)?);
    let others = |movie: &Movie| -> Vec<String> {
        let imports = movie.imports.iter();
        imports.map(|import| import.movie.clone()).collect()
    };
    let mut wanted = others(&movie);
    while let Some(other) = wanted.pop() {
        if library.movie(&other).is_some() {
            continue;
        }
        match read(&other) {
            Ok(bytes) => wanted.extend(others(&*library.add(&other, Movie::read(&bytes)?))),
            Err(error) => eprintln!("{error}"),
        }
    }
    let library = Arc::new(library);
    let mut player = Player::new(library.clone(), &movie);
    let numbers: Vec<usize> = rest.iter().map_while(|word| word.parse().ok()).collect();
    for _ in 0..numbers.get(2).copied().unwrap_or(0) {
        player.advance();
    }
    for order in &rest[numbers.len()..] {
        if let Some((field, words)) = order.split_once(":=") {
            let node = player.find_mut(field);
            node.ok_or_else(|| format!("no {field}"))?.text = Some(words.to_owned());
        } else if let Some((clip, label)) = order.split_once('=')
            && !player.go_to(clip, label, false)
        {
            return Err(format!("no {label} in {clip}").into());
        }
    }
    if to == "list" {
        print(player.root(), 0);
        return Ok(());
    }
    let side = |index: usize, usual: usize| numbers.get(index).copied().unwrap_or(usual);
    let size = [side(0, 1280), side(1, 720)];
    let begin = std::time::Instant::now();
    let canvas = Painter::new(&library, movie.stage, size).paint(&player.draws());
    println!("painted in {:?}", begin.elapsed());
    // Dark grey behind it, so that light letters can be seen.
    let bytes = canvas.bytes();
    let pixels = bytes.as_chunks::<4>().0.iter().flat_map(|[r, g, b, a]| {
        let whole = u32::from(*a);
        [*r, *g, *b].map(|part| {
            let mixed = (u32::from(part) * whole + 70 * (255 - whole)) / 255;
            u8::try_from(mixed).unwrap_or(u8::MAX)
        })
    });
    let pixels: Vec<u8> = pixels.collect();
    let [width, height] = [u32::try_from(size[0])?, u32::try_from(size[1])?];
    image::save_buffer(to, &pixels, width, height, image::ColorType::Rgb8)?;
    Ok(())
}
