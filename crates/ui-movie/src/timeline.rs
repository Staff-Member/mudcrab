//! Timelines: what each frame places, changes and takes away.

use crate::{Button, Colour, Command, Matrix, PartId, colour, matrix, script::commands};
use std::collections::BTreeMap;
use swf::{BlendMode, Encoding, PlaceObjectAction, Tag};

/// A colour becomes `colour * times + plus`, each part held between 0 and 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tint {
    pub times: Colour,
    pub plus: Colour,
}

impl Tint {
    pub const NONE: Self = Self {
        times: [1.0; 4],
        plus: [0.0; 4],
    };
}

#[derive(Debug, Clone, PartialEq)]
pub enum Filter {
    Shadow {
        colour: Colour,
        blur: [f32; 2],
        /// In radians, clockwise from the right.
        angle: f32,
        distance: f32,
        strength: f32,
        passes: u8,
        is_inner: bool,
    },
    Blur {
        size: [f32; 2],
        passes: u8,
    },
    Glow {
        colour: Colour,
        blur: [f32; 2],
        strength: f32,
        passes: u8,
        is_inner: bool,
    },
    /// One that is not read.
    Other,
}

/// What a frame says about one depth. `None` leaves it as it was.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Place {
    pub part: Option<PartId>,
    pub matrix: Option<Matrix>,
    pub tint: Option<Tint>,
    pub name: Option<String>,
    /// How far a shape has turned into its other one, from 0 to 1.
    pub turned: Option<f32>,
    /// It is not shown, and cuts everything up to this depth to its own shape.
    pub cuts_to: Option<u16>,
    pub filters: Option<Vec<Filter>>,
    pub blend: Option<BlendMode>,
    pub is_visible: Option<bool>,
    /// A script waits for something that happens to it.
    pub has_script: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// Something new at a depth where nothing is.
    Add(u16, Place),
    /// What is at the depth changes, maybe into another part.
    Alter(u16, Place),
    Remove(u16),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Frame {
    pub label: Option<String>,
    pub changes: Vec<Change>,
    pub commands: Vec<Command>,
    /// Bytes of scripts that do more than move the timeline.
    pub script: usize,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Timeline {
    pub frames: Vec<Frame>,
}

impl Timeline {
    /// The frame with a label, counted from 0.
    pub fn frame(&self, label: &str) -> Option<usize> {
        let mut labels = self.frames.iter();
        // Names in these movies do not care about case.
        labels.position(|frame| {
            let known = frame.label.as_deref();
            known.is_some_and(|known| known.eq_ignore_ascii_case(label))
        })
    }
}

pub(crate) fn read(
    tags: &[Tag<'_>],
    version: u8,
    words: &'static Encoding,
    unread: &mut BTreeMap<String, usize>,
) -> Timeline {
    let mut frames = Vec::new();
    let mut frame = Frame::default();
    for tag in tags {
        match tag {
            Tag::ShowFrame => frames.push(std::mem::take(&mut frame)),
            Tag::FrameLabel(label) => {
                frame.label = Some(label.label.to_str_lossy(words).into_owned());
            }
            Tag::PlaceObject(place) => frame.changes.extend(change(place, words)),
            Tag::RemoveObject(remove) => frame.changes.push(Change::Remove(remove.depth)),
            Tag::DoAction(script) => {
                let (some, is_all) = commands(script, version, words);
                frame.commands.extend(some);
                if !is_all {
                    frame.script += script.len();
                }
            }
            Tag::StartSound(_) | Tag::SoundStreamHead(_) | Tag::SoundStreamBlock(_) => {
                *unread.entry(crate::kind(tag)).or_default() += 1;
            }
            _ => {}
        }
    }
    // The last frame does not have to end.
    if frame != Frame::default() {
        frames.push(frame);
    }
    Timeline { frames }
}

fn change(from: &swf::PlaceObject<'_>, words: &'static Encoding) -> Option<Change> {
    let part = match from.action {
        PlaceObjectAction::Place(part) | PlaceObjectAction::Replace(part) => Some(part),
        PlaceObjectAction::Modify => None,
        // It names nothing, so there is nothing to show.
        PlaceObjectAction::None => return None,
    };
    let place = Place {
        part,
        matrix: from.matrix.as_ref().map(matrix),
        tint: from.color_transform.as_ref().map(tint),
        name: from.name.map(|name| name.to_str_lossy(words).into_owned()),
        turned: from.ratio.map(|ratio| f32::from(ratio) / 65535.0),
        cuts_to: from.clip_depth,
        filters: from.filters.as_deref().map(filters),
        blend: from.blend_mode,
        is_visible: from.is_visible,
        has_script: from.clip_actions.is_some(),
    };
    Some(match from.action {
        PlaceObjectAction::Place(_) => Change::Add(from.depth, place),
        _ => Change::Alter(from.depth, place),
    })
}

fn tint(from: &swf::ColorTransform) -> Tint {
    Tint {
        times: from.mult_rgba_normalized(),
        plus: from.add_rgba_normalized(),
    }
}

fn filters(from: &[swf::Filter]) -> Vec<Filter> {
    let filters = from.iter().map(|filter| match filter {
        swf::Filter::DropShadowFilter(shadow) => Filter::Shadow {
            colour: colour(shadow.color),
            blur: [shadow.blur_x.to_f32(), shadow.blur_y.to_f32()],
            angle: shadow.angle.to_f32(),
            distance: shadow.distance.to_f32(),
            strength: shadow.strength.to_f32(),
            passes: shadow.num_passes(),
            is_inner: shadow.is_inner(),
        },
        swf::Filter::BlurFilter(blur) => Filter::Blur {
            size: [blur.blur_x.to_f32(), blur.blur_y.to_f32()],
            passes: blur.num_passes(),
        },
        swf::Filter::GlowFilter(glow) => Filter::Glow {
            colour: colour(glow.color),
            blur: [glow.blur_x.to_f32(), glow.blur_y.to_f32()],
            strength: glow.strength.to_f32(),
            passes: glow.num_passes(),
            is_inner: glow.is_inner(),
        },
        _ => Filter::Other,
    });
    filters.collect()
}

pub(crate) fn button(from: &swf::Button<'_>) -> Button {
    let shows = from.records.iter().map(|record| {
        use swf::ButtonState as State;
        let states = [State::UP, State::OVER, State::DOWN, State::HIT_TEST];
        let place = Place {
            part: Some(record.id),
            matrix: Some(matrix(&record.matrix)),
            tint: Some(tint(&record.color_transform)),
            filters: Some(filters(&record.filters)),
            blend: Some(record.blend_mode),
            ..Place::default()
        };
        (states.map(|state| record.states.contains(state)), place)
    });
    Button {
        shows: shows.collect(),
        has_script: !from.actions.is_empty(),
    }
}
