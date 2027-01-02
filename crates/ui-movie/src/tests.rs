use super::*;
use crate::{
    shape::{Edge, Layer},
    timeline::Filter,
};
use swf::{
    Color, Compression, Fixed8, Fixed16, Header, PlaceObject, PlaceObjectAction, PointDelta,
    Rectangle, ShapeFlag, ShapeRecord, ShapeStyles, SwfStr, Tag, Twips,
    avm1::{types::Action, write::Writer},
};

fn square(size: i32) -> Rectangle<Twips> {
    Rectangle {
        x_min: Twips::ZERO,
        x_max: Twips::from_pixels_i32(size),
        y_min: Twips::ZERO,
        y_max: Twips::from_pixels_i32(size),
    }
}

/// Through the bytes of a file.
fn movie(tags: &[Tag<'_>]) -> Movie {
    let header = Header {
        compression: Compression::Zlib,
        version: 8,
        stage_size: square(1280),
        frame_rate: Fixed8::from_f32(30.0),
        num_frames: 1,
    };
    let mut bytes = Vec::new();
    swf::write_swf(&header, tags, &mut bytes).unwrap();
    Movie::read(&bytes).unwrap()
}

fn step(x: i32, y: i32) -> ShapeRecord {
    ShapeRecord::StraightEdge {
        delta: PointDelta::from_pixels(x.into(), y.into()),
    }
}

fn styles(change: impl FnOnce(&mut swf::StyleChangeData)) -> ShapeRecord {
    let mut data = swf::StyleChangeData {
        move_to: None,
        fill_style_0: None,
        fill_style_1: None,
        line_style: None,
        new_styles: None,
    };
    change(&mut data);
    ShapeRecord::StyleChange(Box::new(data))
}

/// Two squares side by side, red and blue, that share the edge between them.
fn neighbours(id: u16) -> Tag<'static> {
    let fills = [Color::RED, Color::BLUE].map(swf::FillStyle::Color);
    Tag::DefineShape(Box::new(swf::Shape {
        version: 1,
        id,
        shape_bounds: square(20),
        edge_bounds: square(20),
        flags: ShapeFlag::empty(),
        styles: ShapeStyles {
            fill_styles: fills.to_vec(),
            line_styles: Vec::new(),
        },
        shape: vec![
            styles(|to| {
                to.move_to = Some(swf::Point::from_pixels(10.0, 0.0));
                (to.fill_style_0, to.fill_style_1) = (Some(2), Some(1));
            }),
            step(0, 10),
            styles(|to| to.fill_style_0 = Some(0)),
            step(-10, 0),
            step(0, -10),
            step(10, 0),
            styles(|to| (to.fill_style_0, to.fill_style_1) = (Some(0), Some(2))),
            step(10, 0),
            step(0, 10),
            step(-10, 0),
        ],
    }))
}

fn place(depth: u16, action: PlaceObjectAction) -> PlaceObject<'static> {
    PlaceObject {
        version: 3,
        action,
        depth,
        matrix: None,
        color_transform: None,
        ratio: None,
        name: None,
        clip_depth: None,
        class_name: None,
        filters: None,
        background_color: None,
        blend_mode: None,
        clip_actions: None,
        has_image: false,
        is_bitmap_cached: None,
        is_visible: None,
        amf_data: None,
    }
}

fn script(actions: &[Action<'_>]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut writer = Writer::new(&mut bytes, 8);
    for action in actions {
        writer.write_action(action).unwrap();
    }
    bytes
}

#[test]
fn each_paint_gets_its_own_closed_outline() {
    let movie = movie(&[neighbours(3), Tag::ShowFrame]);
    let Part::Shape(shape) = &movie.parts[&3] else {
        panic!("no shape");
    };
    assert_eq!(shape.bounds.max, [20.0, 20.0]);
    let colours = [[1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]];
    let corners = [[0.0, 10.0], [10.0, 20.0]];
    assert_eq!(shape.layers.len(), 2);
    for ((layer, colour), [left, right]) in shape.layers.iter().zip(colours).zip(corners) {
        let Layer::Fill { paint, outlines } = layer else {
            panic!("no fill");
        };
        assert_eq!(*paint, Paint::Colour(colour));
        let [outline] = &outlines[..] else {
            panic!("{} outlines", outlines.len());
        };
        assert_eq!(outline.edges.len(), 4);
        assert_eq!(outline.edges[3].to, outline.from);
        let xs = outline.edges.iter().map(|edge| edge.to[0]);
        assert_eq!(xs.clone().fold(f32::MAX, f32::min), left);
        assert_eq!(xs.fold(f32::MIN, f32::max), right);
    }
}

#[test]
fn a_timeline_places_changes_and_removes() {
    let name = SwfStr::from_utf8_str("Arrow");
    let mut first = place(5, PlaceObjectAction::Place(3));
    first.name = Some(name);
    first.matrix = Some(swf::Matrix {
        a: Fixed16::from_f32(2.0),
        tx: Twips::from_pixels_i32(7),
        ..swf::Matrix::IDENTITY
    });
    let shadow = swf::DropShadowFilter {
        color: Color::BLACK,
        blur_x: Fixed16::from_f32(4.0),
        blur_y: Fixed16::from_f32(4.0),
        angle: Fixed16::from_f32(0.5),
        distance: Fixed16::from_f32(3.0),
        strength: Fixed8::from_f32(1.0),
        flags: swf::DropShadowFilterFlags::COMPOSITE_SOURCE
            | swf::DropShadowFilterFlags::from_passes(2),
    };
    let shadow = swf::Filter::DropShadowFilter(Box::new(shadow));
    first.filters = Some(vec![shadow]);
    let mut second = place(5, PlaceObjectAction::Modify);
    second.is_visible = Some(false);
    let clip = Tag::DefineSprite(swf::Sprite {
        id: 9,
        num_frames: 3,
        tags: vec![
            Tag::PlaceObject(Box::new(first)),
            Tag::ShowFrame,
            Tag::FrameLabel(swf::FrameLabel {
                label: SwfStr::from_utf8_str("FadeOut"),
                is_anchor: false,
            }),
            Tag::PlaceObject(Box::new(second)),
            Tag::ShowFrame,
            Tag::RemoveObject(swf::RemoveObject {
                depth: 5,
                character_id: None,
            }),
            Tag::ShowFrame,
        ],
    });
    let movie = movie(&[neighbours(3), clip, Tag::ShowFrame]);
    let Part::Clip(clip) = &movie.parts[&9] else {
        panic!("no clip");
    };
    assert_eq!(clip.frames.len(), 3);
    assert_eq!(clip.frame("fadeout"), Some(1));
    let [Change::Add(5, first)] = &clip.frames[0].changes[..] else {
        panic!("{:?}", clip.frames[0]);
    };
    assert_eq!(
        (first.part, first.name.as_deref()),
        (Some(3), Some("Arrow"))
    );
    assert_eq!(first.matrix.unwrap().apply([1.0, 1.0]), [9.0, 1.0]);
    let Some(
        [
            Filter::Shadow {
                distance, passes, ..
            },
        ],
    ) = first.filters.as_deref()
    else {
        panic!("{:?}", first.filters);
    };
    assert_eq!((*distance, *passes), (3.0, 2));
    let [Change::Alter(5, second)] = &clip.frames[1].changes[..] else {
        panic!("{:?}", clip.frames[1]);
    };
    assert_eq!((second.part, second.is_visible), (None, Some(false)));
    assert_eq!(clip.frames[2].changes, [Change::Remove(5)]);
}

#[test]
fn scripts_that_move_the_timeline_become_commands() {
    let plain = script(&[
        Action::GotoFrame(swf::avm1::types::GotoFrame { frame: 4 }),
        Action::Play,
        Action::End,
    ]);
    let goal = Action::GotoFrame(swf::avm1::types::GotoFrame { frame: 1 });
    let choice = Action::If(swf::avm1::types::If { offset: 0 });
    let rest = [Action::GetTime, goal, choice, Action::Play, Action::End];
    let more = script(&[&[Action::Stop][..], &rest].concat());
    let movie = movie(&[
        Tag::DoAction(&plain),
        Tag::ShowFrame,
        Tag::DoAction(&more),
        Tag::ShowFrame,
    ]);
    let [first, second] = &movie.main.frames[..] else {
        panic!("{} frames", movie.main.frames.len());
    };
    assert_eq!(first.commands, [Command::GoTo(4), Command::Play]);
    assert_eq!(first.script, 0);
    // What comes after a choice may not happen, and where the rest goes is not known.
    assert_eq!(second.commands, [Command::Stop]);
    assert_eq!(second.script, more.len());
}

#[test]
fn names_and_parts_of_other_movies_are_known() {
    let asset = |id, name| swf::ExportedAsset {
        id,
        name: SwfStr::from_utf8_str(name),
    };
    let movie = movie(&[
        Tag::ImportAssets {
            url: SwfStr::from_utf8_str("fonts_en.swf"),
            imports: vec![asset(1, "$EverywhereFont")],
        },
        neighbours(3),
        Tag::ExportAssets(vec![asset(3, "Square")]),
        Tag::ShowFrame,
    ]);
    assert_eq!(movie.names["Square"], 3);
    assert_eq!(movie.imports[0].movie, "fonts_en.swf");
    assert_eq!(movie.imports[0].parts, [(1, "$EverywhereFont".to_owned())]);
}

#[test]
fn one_matrix_after_another_moves_like_both() {
    let inner = Matrix([2.0, 0.5, -1.0, 3.0, 4.0, 5.0]);
    let outer = Matrix([0.0, 1.0, -1.0, 0.0, 10.0, 20.0]);
    let at = [3.0, -2.0];
    assert_eq!(outer.after(&inner).apply(at), outer.apply(inner.apply(at)));
}

#[test]
fn what_is_no_movie_is_an_error() {
    assert!(Movie::read(b"GFX and more").is_err());
    assert!(Movie::read(&[]).is_err());
}

/// All movies of the installed game, with what is in them.
#[test]
#[ignore = "needs the game"]
fn every_movie_of_the_game_can_be_read() {
    use game_files::{bsa, detection, source::ArchiveSource};
    let data = detection::find_skyrim_data_dir().expect("the game is not installed");
    let file = std::fs::File::open(data.join("Skyrim - Interface.bsa")).unwrap();
    let source = ArchiveSource::from_file(file).unwrap();
    let (mut movies, mut unread) = (0, BTreeMap::new());
    let mut totals: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in bsa::read_entries(&source).unwrap() {
        let name = entry.name.clone();
        if !name.to_lowercase().ends_with(".swf") {
            continue;
        }
        let bytes = entry.decompress(&source).unwrap();
        let begin = std::time::Instant::now();
        let movie = Movie::read(&bytes).unwrap_or_else(|error| panic!("{name}: {error}"));
        let took = begin.elapsed();
        movies += 1;
        let mut count = |what, more: usize| *totals.entry(what).or_default() += more;
        let clips = movie.parts.values().filter_map(|part| match part {
            Part::Clip(clip) => Some(clip),
            _ => None,
        });
        for clip in clips.chain([&movie.main]) {
            count("timelines", 1);
            count("frames", clip.frames.len());
            for frame in &clip.frames {
                count("plain scripts", usize::from(!frame.commands.is_empty()));
                count("other scripts", usize::from(frame.script > 0));
                count("script bytes", frame.script);
            }
        }
        for part in movie.parts.values() {
            match part {
                Part::Shape(shape) => {
                    count("shapes", 1);
                    for layer in &shape.layers {
                        if let Layer::Fill { outlines, .. } = layer {
                            // An outline that does not close would be filled wrongly.
                            let open = outlines.iter().filter(|outline| {
                                let end = outline.edges.last().map(|edge: &Edge| edge.to);
                                end != Some(outline.from)
                            });
                            count("outlines", outlines.len());
                            count("open outlines", open.count());
                        }
                    }
                }
                Part::Morph(_) => count("morphs", 1),
                Part::Picture(_) => count("pictures", 1),
                Part::Face(face) => count("letters", face.glyphs.len()),
                Part::Lines { .. } => count("fixed texts", 1),
                Part::Field(_) => count("fields", 1),
                Part::Button(_) => count("buttons", 1),
                Part::Clip(_) => {}
            }
        }
        println!(
            "{name}: {} parts, {} KB, {took:?}",
            movie.parts.len(),
            bytes.len() / 1024
        );
        for (kind, times) in movie.unread {
            *unread.entry(kind).or_insert(0) += times;
        }
    }
    println!("{movies} movies, {totals:?}\nnot read: {unread:?}");
    assert!(movies >= 45, "{movies}");
    assert_eq!(totals["open outlines"], 0);
}

#[test]
fn words_that_begin_with_a_sign_come_from_the_language() {
    let file = "\u{feff}$Exit\tLeave\r\n$Two Words \tBoth of them\r\nno name\tnothing\r\n";
    let bytes: Vec<u8> = file.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut library = crate::library::Library::default();
    library.read_words(&bytes);
    let said = ["$Exit", "$EXIT", "$Two Words", "$Unknown", "no name"].map(|it| library.words(it));
    assert_eq!(
        said,
        ["Leave", "Leave", "Both of them", "$Unknown", "no name"]
    );
}
