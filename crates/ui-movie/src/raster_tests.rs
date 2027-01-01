use crate::{
    Box2, Change, Draw, Face, Frame, Library, Matrix, Movie, Paint, Part, Place, Player, Shape,
    Timeline, pieces,
    raster::{self, Painter},
    shape::{Edge, Layer, Path},
    text::{self, Align, Field, Glyph},
};
use std::{collections::BTreeMap, sync::Arc};

/// A rectangle whose inside lies on the right of its edges.
fn rectangle([left, top]: [f32; 2], [right, bottom]: [f32; 2]) -> Path {
    let corners = [[right, top], [right, bottom], [left, bottom], [left, top]];
    Path {
        from: [left, top],
        edges: corners.map(|to| Edge { bend: None, to }).to_vec(),
    }
}

fn filled(path: Path, colour: crate::Colour) -> Part {
    let layer = Layer::Fill {
        paint: Paint::Colour(colour),
        outlines: vec![path],
    };
    Part::Shape(Shape {
        layers: vec![layer],
        ..Shape::default()
    })
}

fn movie(parts: BTreeMap<u16, Part>, changes: Vec<Change>) -> Movie {
    let frame = Frame {
        changes,
        ..Frame::default()
    };
    Movie {
        stage: Box2 {
            min: [0.0; 2],
            max: [20.0, 10.0],
        },
        frames_per_second: 30.0,
        background: None,
        parts,
        names: BTreeMap::new(),
        imports: Vec::new(),
        middles: BTreeMap::new(),
        main: Timeline {
            frames: vec![frame],
        },
        unread: BTreeMap::new(),
    }
}

fn place(part: u16) -> Place {
    Place {
        part: Some(part),
        ..Place::default()
    }
}

#[test]
fn a_curve_reaches_farther_than_its_ends() {
    let edge = |bend, to| Edge { bend, to };
    let path = Path {
        from: [0.0, 0.0],
        edges: vec![
            edge(Some([10.0, 20.0]), [20.0, 0.0]),
            edge(None, [0.0, 0.0]),
        ],
    };
    let Part::Shape(shape) = filled(path, [1.0; 4]) else {
        unreachable!("it is a shape")
    };
    assert_eq!(shape.extents(), [[[0.0, 0.0], [20.0, 10.0]]]);
}

fn play(movie: Movie) -> (Arc<Library>, Player) {
    let mut library = Library::default();
    let movie = library.add("test.swf", movie);
    let library = Arc::new(library);
    (library.clone(), Player::new(library, &movie))
}

#[test]
fn a_pixel_is_covered_as_much_as_the_shape_fills_it() {
    let path = rectangle([0.5, 0.25], [2.0, 1.0]);
    let cover = raster::cover(&[path], &Matrix::ONE, [3, 2]);
    let expected = [0.375, 0.75, 0.0, 0.0, 0.0, 0.0];
    for (part, expected) in cover.parts.iter().zip(expected) {
        assert!((part - expected).abs() < 1e-5, "{:?}", cover.parts);
    }
}

#[test]
fn slanted_edges_cover_the_area_under_them() {
    // Half of a square of 8 by 8, and the same when it reaches out of the picture.
    let corners = [[8.0, 8.0], [0.0, 8.0], [0.0, 0.0]];
    let path = Path {
        from: [0.0, 0.0],
        edges: corners.map(|to| Edge { bend: None, to }).to_vec(),
    };
    let cover = raster::cover(std::slice::from_ref(&path), &Matrix::ONE, [8, 8]);
    assert!((cover.parts.iter().sum::<f32>() - 32.0).abs() < 1e-3);
    let moved = Matrix([1.0, 0.0, 0.0, 1.0, -4.0, 0.0]);
    let cover = raster::cover(&[path], &moved, [8, 8]);
    assert!((cover.parts.iter().sum::<f32>() - 8.0).abs() < 1e-3);
}

#[test]
fn a_mask_hides_what_is_outside_of_it() {
    let parts = BTreeMap::from([
        (1, filled(rectangle([0.0, 0.0], [10.0, 10.0]), [1.0; 4])),
        (
            2,
            filled(rectangle([5.0, 0.0], [20.0, 10.0]), [1.0, 0.0, 0.0, 1.0]),
        ),
    ]);
    let mask = Place {
        cuts_to: Some(2),
        ..place(1)
    };
    let (library, player) = play(movie(
        parts,
        vec![Change::Add(1, mask), Change::Add(2, place(2))],
    ));
    let canvas = Painter::new(&library, player.movie().stage, [20, 10]).paint(&player.draws());
    let row = &canvas.pixels[5 * 20..6 * 20];
    for (x, pixel) in row.iter().enumerate() {
        let expected = if (5..10).contains(&x) { 1.0 } else { 0.0 };
        assert!((pixel[3] - expected).abs() < 1e-3, "{x}: {pixel:?}");
    }
}

/// Lays the pieces over each other like the screen does.
fn compose(library: &Library, draws: &[Draw<'_>], size: [usize; 2]) -> Vec<[f32; 4]> {
    let pieces = pieces::split(library, draws, &Matrix::ONE, size);
    let paint = |piece: &pieces::Piece<'_>, seen: &mut dyn FnMut(usize, [f32; 4])| {
        let canvas = piece.paint(library);
        for (index, pixel) in canvas.pixels.iter().enumerate() {
            let x = index % piece.size[0];
            let y = index / piece.size[0];
            let at = [x, y].map(|at| i32::try_from(at).unwrap());
            let (x, y) = (at[0] + piece.at[0], at[1] + piece.at[1]);
            if let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y))
                && x < size[0]
                && y < size[1]
            {
                seen(y * size[0] + x, *pixel);
            }
        }
    };
    let mut whole = vec![[0.0_f32; 4]; size[0] * size[1]];
    for piece in &pieces.shown {
        let cut = piece.cut.map(|cut| {
            let mut alpha = vec![0.0; whole.len()];
            paint(&pieces.cuts[cut], &mut |at, pixel| alpha[at] = pixel[3]);
            alpha
        });
        paint(piece, &mut |at, pixel| {
            let part = cut.as_ref().map_or(1.0, |cut| cut[at]);
            let under = whole[at];
            whole[at] = std::array::from_fn(|index| {
                let over = pixel[index] * piece.tint.times[3] * part;
                let alpha = pixel[3] * piece.tint.times[3] * part;
                over + under[index] * (1.0 - alpha)
            });
        });
    }
    whole
}

#[test]
fn pieces_together_look_like_the_whole() {
    let parts = BTreeMap::from([
        (1, filled(rectangle([0.0, 0.0], [10.0, 10.0]), [1.0; 4])),
        (
            2,
            filled(rectangle([5.0, 0.0], [20.0, 7.5]), [1.0, 0.0, 0.0, 1.0]),
        ),
        (
            3,
            filled(rectangle([2.0, 2.0], [18.0, 4.0]), [0.0, 1.0, 0.0, 0.5]),
        ),
    ]);
    let mask = Place {
        cuts_to: Some(2),
        ..place(1)
    };
    let (library, player) = play(movie(
        parts,
        vec![
            Change::Add(1, mask),
            Change::Add(2, place(2)),
            Change::Add(3, place(3)),
        ],
    ));
    let draws = player.draws();
    let whole = Painter::new(&library, player.movie().stage, [20, 10]).paint(&draws);
    for (one, other) in whole.pixels.iter().zip(compose(&library, &draws, [20, 10])) {
        for (one, other) in one.iter().zip(other) {
            assert!((one - other).abs() < 1e-3, "{one} {other}");
        }
    }
}

#[test]
fn a_piece_keeps_its_picture_while_only_its_place_changes() {
    let parts = BTreeMap::from([(1, filled(rectangle([0.0, 0.0], [4.0, 4.0]), [1.0; 4]))]);
    let named = Place {
        name: Some("Box".into()),
        ..place(1)
    };
    let (library, mut player) = play(movie(parts, vec![Change::Add(1, named)]));
    let mut key = |x: f32, alpha: f32| {
        let node = player.find_mut("Box").unwrap().take();
        node.matrix.0[4] = x;
        node.tint.times[3] = alpha;
        let pieces = pieces::split(&library, &player.draws(), &Matrix::ONE, [20, 10]);
        pieces.shown.first().map(|piece| (piece.key, piece.at[0]))
    };
    let (first, left) = key(1.0, 1.0).unwrap();
    assert_eq!(key(6.0, 1.0), Some((first, left + 5)));
    assert_eq!(key(6.05, 0.5), Some((first, left + 5)));
    assert_ne!(key(6.5, 1.0).unwrap().0, first);
    assert_eq!(key(500.0, 1.0), None);
    assert_eq!(key(1.0, 0.0), None);
}

fn field(align: Align, width: f32, wraps: bool) -> Field {
    Field {
        bounds: Box2 {
            min: [0.0; 2],
            max: [width + 4.0, 100.0],
        },
        face: Some(1),
        face_name: None,
        height: 20.0,
        colour: [1.0; 4],
        align,
        left: 0.0,
        right: 0.0,
        indent: 0.0,
        leading: 0.0,
        text: String::new(),
        is_html: true,
        wraps,
        has_lines: wraps,
        grows: false,
        is_read_only: true,
        longest: None,
    }
}

/// A font whose letters are as wide as half their height.
fn plain_face() -> Face {
    let glyph = |code: u16| Glyph {
        code,
        outlines: Vec::new(),
        advance: 0.5,
    };
    let mut codes: Vec<u16> = (32..127).collect();
    codes.sort_unstable();
    Face {
        name: "Plain".into(),
        is_bold: false,
        is_italic: false,
        ascent: 0.75,
        descent: 0.25,
        leading: 0.0,
        glyphs: codes.into_iter().map(glyph).collect(),
        kerning: Vec::new(),
    }
}

fn words(text: &str, align: Align, width: f32, wraps: bool) -> Vec<(char, [f32; 2])> {
    let face = plain_face();
    let codes: Vec<u16> = face.glyphs.iter().map(|glyph| glyph.code).collect();
    let field = field(align, width, wraps);
    let (library, player) = play(movie(BTreeMap::from([(1, Part::Face(face))]), vec![]));
    let letters = text::lay_out(&library, player.movie(), &field, text);
    let letters = letters.iter().map(|letter| {
        let code = codes[letter.glyph];
        (char::from_u32(u32::from(code)).unwrap(), letter.at)
    });
    letters.collect()
}

#[test]
fn long_text_goes_on_in_the_next_row() {
    let letters = words("ab cd", Align::Left, 35.0, true);
    let expected = [
        ('a', [2.0, 17.0]),
        ('b', [12.0, 17.0]),
        ('c', [2.0, 37.0]),
        ('d', [12.0, 37.0]),
    ];
    assert_eq!(letters, expected);
}

#[test]
fn marks_set_place_spacing_and_rows() {
    let text = r#"<p align="right"><font letterSpacing="5">ab</font></p><p>c &lt;</p>"#;
    let letters = words(text, Align::Left, 100.0, true);
    let expected = [
        ('a', [72.0, 17.0]),
        ('b', [87.0, 17.0]),
        ('c', [2.0, 37.0]),
        (' ', [12.0, 37.0]),
        ('<', [22.0, 37.0]),
    ];
    assert_eq!(letters, expected);
}

#[test]
fn new_words_look_like_the_example() {
    let mut field = field(Align::Left, 100.0, true);
    field.text = r#"<p align="center"><font size="22">Example</font></p><p>Other</p>"#.into();
    let expected = r#"<p align="center"><font size="22">Open</font></p><p align="center"><font size="22">A &lt; B</font></p>"#;
    assert_eq!(field.dressed("Open\nA < B"), expected);
    field.is_html = false;
    assert_eq!(field.dressed("A < B"), "A < B");
}

#[test]
fn a_font_that_a_movie_brings_in_is_found_by_its_name() {
    let mut menu = movie(BTreeMap::new(), vec![]);
    menu.imports.push(crate::Import {
        movie: "list of fonts".into(),
        parts: vec![(1, "$Menu".into())],
    });
    let mut library = Library::default();
    library.add(
        "fonts",
        movie(BTreeMap::from([(7, Part::Face(plain_face()))]), vec![]),
    );
    let menu = library.add("menu", menu);
    assert!(library.face(&menu, 1).is_none());
    library.read_fonts("map \"$Menu\" = \"Plain\" Normal");
    assert_eq!(library.face(&menu, 1).unwrap().id, 7);
    assert!(library.face(&menu, 2).is_none());
}
