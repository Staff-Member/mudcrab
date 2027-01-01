use crate::{
    Change, Command, Draw, Field, Frame, Library, Matrix, Movie, Part, Place, Player, Shape,
    Timeline, timeline::Tint,
};
use std::{collections::BTreeMap, sync::Arc};

fn empty() -> Movie {
    Movie {
        stage: crate::Box2::default(),
        frames_per_second: 30.0,
        background: None,
        parts: BTreeMap::new(),
        names: BTreeMap::new(),
        imports: Vec::new(),
        middles: BTreeMap::new(),
        main: Timeline::default(),
        unread: BTreeMap::new(),
    }
}

fn add(depth: u16, part: u16, name: &str, x: f32) -> Change {
    let place = Place {
        part: Some(part),
        name: Some(name.to_owned()),
        matrix: Some(at(x)),
        ..Place::default()
    };
    Change::Add(depth, place)
}

fn at(x: f32) -> Matrix {
    Matrix([1.0, 0.0, 0.0, 1.0, x, 0.0])
}

fn shift(depth: u16, x: f32) -> Change {
    let place = Place {
        matrix: Some(at(x)),
        ..Place::default()
    };
    Change::Alter(depth, place)
}

fn frame(changes: Vec<Change>, commands: Vec<Command>) -> Frame {
    Frame {
        changes,
        commands,
        ..Frame::default()
    }
}

/// A clip that slides a shape for three frames and then stops, and a label that hides it.
fn slider() -> Timeline {
    let mut hidden = frame(vec![Change::Remove(1)], vec![Command::Stop]);
    hidden.label = Some("Hidden".into());
    Timeline {
        frames: vec![
            frame(vec![add(1, 1, "Box", 0.0)], vec![]),
            frame(vec![shift(1, 10.0)], vec![]),
            frame(vec![shift(1, 20.0)], vec![Command::Stop]),
            hidden,
        ],
    }
}

fn player() -> Player {
    let mut movie = empty();
    movie.parts.insert(1, Part::Shape(Shape::default()));
    movie.parts.insert(2, Part::Clip(slider()));
    movie.names.insert("Slider".into(), 2);
    movie.main.frames = vec![frame(vec![add(5, 2, "Slide", 100.0)], vec![])];
    let mut library = Library::default();
    let movie = library.add("Interface/Test.swf", movie);
    Player::new(Arc::new(library), &movie)
}

/// Where each shape is.
fn places(player: &Player) -> Vec<f32> {
    let draws = player.draws();
    let parts = draws.iter().filter_map(|draw| match draw {
        Draw::Part { matrix, .. } => Some(matrix.0[4]),
        _ => None,
    });
    parts.collect()
}

#[test]
fn a_clip_plays_until_it_is_told_to_stop() {
    let mut player = player();
    let mut seen = vec![places(&player)];
    for _ in 0..4 {
        player.advance();
        seen.push(places(&player));
    }
    assert_eq!(seen, [[100.0], [110.0], [120.0], [120.0], [120.0]]);
    assert!(!player.find("slide").unwrap().plays());
}

#[test]
fn going_to_a_label_and_back_places_what_belongs_there() {
    let mut player = player();
    assert!(player.go_to("Slide", "hidden", false));
    assert_eq!(places(&player), [0.0; 0]);
    assert!(!player.go_to("Slide", "nowhere", false));
    assert!(!player.go_to("Nobody", "hidden", false));
    // It goes round to the beginning once it plays again.
    player.find_mut("Slide").unwrap();
    assert!(player.go_to("Slide", "hidden", true));
    let node = player.find("Slide").unwrap();
    assert_eq!(node.frame(), Some(3));
}

/// A movie whose stage has these frames, with a shape as part 1.
fn staged(frames: Vec<Frame>) -> Player {
    let mut movie = empty();
    movie.parts.insert(1, Part::Shape(Shape::default()));
    movie.main = Timeline { frames };
    let mut library = Library::default();
    let movie = library.add("test.swf", movie);
    Player::new(Arc::new(library), &movie)
}

#[test]
fn what_later_frames_hid_is_seen_when_the_clip_begins_again() {
    let hides = Place {
        is_visible: Some(false),
        ..Place::default()
    };
    let mut player = staged(vec![
        frame(vec![add(1, 1, "Box", 0.0)], vec![]),
        frame(vec![Change::Alter(1, hides)], vec![]),
    ]);
    let mut seen = Vec::new();
    for _ in 0..4 {
        seen.push(places(&player).len());
        player.advance();
    }
    assert_eq!(seen, [1, 0, 1, 0]);
}

#[test]
fn a_script_can_go_somewhere_and_play_on() {
    let box_at = |x| vec![add(1, 1, "Box", x)];
    for (commands, last) in [
        (vec![Command::GoTo(1), Command::Play], 20.0),
        (vec![Command::Play, Command::GoTo(1)], 10.0),
    ] {
        let mut player = staged(vec![
            frame(box_at(0.0), commands),
            frame(vec![shift(1, 10.0)], vec![]),
            frame(vec![shift(1, 20.0)], vec![Command::Stop]),
        ]);
        player.advance();
        player.advance();
        assert_eq!(places(&player), [last]);
    }
}

#[test]
fn a_clip_begins_again_after_its_last_frame() {
    let mut movie = empty();
    movie.parts.insert(1, Part::Shape(Shape::default()));
    let frames = vec![
        frame(vec![add(1, 1, "Box", 0.0)], vec![]),
        frame(vec![shift(1, 10.0), add(2, 1, "Other", 50.0)], vec![]),
    ];
    movie.main = Timeline { frames };
    let mut library = Library::default();
    let movie = library.add("test.swf", movie);
    let mut player = Player::new(Arc::new(library), &movie);
    let mut seen = Vec::new();
    for _ in 0..4 {
        seen.push(places(&player));
        player.advance();
    }
    assert_eq!(
        seen,
        [vec![0.0], vec![10.0, 50.0], vec![0.0], vec![10.0, 50.0]]
    );
}

#[test]
fn what_the_game_moves_stays_where_it_put_it() {
    let mut player = player();
    player.find_mut("Slide.Box").unwrap().take().matrix = at(-30.0);
    player.advance();
    assert_eq!(places(&player), [70.0]);
}

#[test]
fn a_part_can_be_put_in_by_name_and_outlives_the_timeline() {
    let mut player = player();
    assert!(player.attach("", "Slider", "Second").is_some());
    assert!(player.attach("", "Nothing", "Third").is_none());
    assert_eq!(places(&player), [100.0, 0.0]);
    player.find_mut("Second").unwrap().take().matrix = at(500.0);
    player.advance();
    assert_eq!(places(&player), [110.0, 510.0]);
}

#[test]
fn a_mask_cuts_what_lies_up_to_its_depth() {
    let mut movie = empty();
    movie.parts.insert(1, Part::Shape(Shape::default()));
    let mask = Place {
        part: Some(1),
        cuts_to: Some(3),
        ..Place::default()
    };
    let changes = vec![
        Change::Add(1, mask),
        add(2, 1, "In", 1.0),
        add(4, 1, "Out", 2.0),
    ];
    movie.main.frames = vec![frame(changes, vec![])];
    let mut library = Library::default();
    let movie = library.add("test.swf", movie);
    let player = Player::new(Arc::new(library), &movie);
    let kinds: Vec<_> = (player.draws().iter())
        .map(|draw| match draw {
            Draw::Mask => "mask",
            Draw::MaskEnds => "mask ends",
            Draw::CutEnds => "cut ends",
            Draw::Part { .. } => "part",
            _ => "other",
        })
        .collect();
    assert_eq!(
        kinds,
        ["mask", "part", "mask ends", "part", "cut ends", "part"]
    );
}

#[test]
fn tints_of_clips_count_for_all_in_them() {
    let half = Tint {
        times: [0.5; 4],
        plus: [0.25, 0.0, 0.0, 0.0],
    };
    let both = half.after(&half);
    assert_eq!(both.times, [0.25; 4]);
    assert_eq!(both.plus[0], 0.375);
}

#[test]
fn a_part_of_another_movie_is_found() {
    let mut fonts = empty();
    let text = "own".to_owned();
    fonts.parts.insert(7, Part::Field(field(text)));
    fonts.names.insert("$Font".into(), 7);
    let mut movie = empty();
    movie.imports = vec![crate::Import {
        movie: "fonts_en.swf".into(),
        parts: vec![(3, "$Font".into())],
    }];
    movie.main.frames = vec![frame(vec![add(1, 3, "Words", 0.0)], vec![])];
    let mut library = Library::default();
    library.add("Interface\\Fonts_En.swf", fonts);
    let movie = library.add("test.swf", movie);
    let mut player = Player::new(Arc::new(library), &movie);
    player.find_mut("words").unwrap().text = Some("said".into());
    let draws = player.draws();
    let [Draw::Field { field, text, .. }] = &draws[..] else {
        panic!("{draws:?}");
    };
    assert_eq!((field.text.as_str(), *text), ("own", Some("said")));
}

fn field(text: String) -> Field {
    Field {
        bounds: crate::Box2::default(),
        face: None,
        face_name: None,
        height: 20.0,
        colour: [1.0; 4],
        align: crate::text::Align::Left,
        left: 0.0,
        right: 0.0,
        indent: 0.0,
        leading: 0.0,
        text,
        is_html: false,
        wraps: false,
        has_lines: false,
        grows: false,
        is_read_only: true,
        longest: None,
    }
}
