//! The places on the world map: when the player finds one, and when it can be travelled to.

mod chart;

pub use chart::{Chart, journey, picture, uses_parents_map};
use std::collections::BTreeMap;

const VISIBLE: u8 = 0x1;
const TRAVEL: u8 = 0x2;

/// What a placed marker says about its place.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Marker {
    /// The raw name: text, or a number in the list of strings.
    pub name: Vec<u8>,
    /// Which picture it has on the map and the compass.
    pub kind: u8,
    pub is_visible: bool,
    pub can_travel: bool,
    /// The player finds the place nearer than this.
    pub radius: f32,
    /// The reference where somebody who travels here arrives.
    pub arrival: Option<u32>,
}

impl Marker {
    /// Reads the fields of a placed reference. `None` when it is no map marker.
    pub fn read<'a>(fields: impl IntoIterator<Item = ([u8; 4], &'a [u8])>) -> Option<Self> {
        let mut marker = Self::default();
        let mut is_marker = false;
        for (tag, value) in fields {
            match &tag {
                b"XMRK" => is_marker = true,
                b"FNAM" => {
                    let flags = value.first().copied().unwrap_or(0); // silent-ok: no flags are none set.
                    marker.is_visible = flags & VISIBLE != 0;
                    marker.can_travel = flags & TRAVEL != 0;
                }
                b"FULL" => marker.name = value.to_vec(),
                b"TNAM" => marker.kind = value.first().copied().unwrap_or(0), // silent-ok: 0 has no picture.
                b"XRDS" => {
                    let radius = value.first_chunk().map(|bytes| f32::from_le_bytes(*bytes));
                    marker.radius = radius.unwrap_or(0.0); // silent-ok: a place without a radius is not found by walking.
                }
                // A keyword and a reference. The place to arrive at has no keyword.
                b"XLKR" => {
                    let (keyword, linked) = match value.as_chunks().0 {
                        [linked] => (0, *linked),
                        [keyword, linked, ..] => (u32::from_le_bytes(*keyword), *linked),
                        [] => continue,
                    };
                    if keyword == 0 {
                        marker.arrival = Some(u32::from_le_bytes(linked));
                    }
                }
                _ => {}
            }
        }
        is_marker.then_some(marker)
    }
}

/// What the player knows of a place.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Known {
    pub is_visible: bool,
    pub can_travel: bool,
}

/// What to say when the player comes to a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comes {
    /// It was not known before.
    Discovers(u32),
    /// Its name is shown again.
    Returns(u32),
}

/// A marker in the world where the player is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub id: u32,
    pub at: [f32; 3],
    pub radius: f32,
    /// As a new game has it.
    pub known: Known,
}

/// The places that the player found, and the one where they are.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Atlas {
    /// Only those that differ from a new game.
    pub changed: BTreeMap<u32, Known>,
    inside: Vec<u32>,
}

impl Atlas {
    /// As a saved game has it.
    pub fn with(changed: BTreeMap<u32, Known>) -> Self {
        Self {
            changed,
            inside: Vec::new(),
        }
    }

    pub fn known(&self, place: &Place) -> Known {
        self.changed.get(&place.id).copied().unwrap_or(place.known)
    }

    /// Looks where the player is among the places that are switched on.
    pub fn look(&mut self, player: [f32; 3], places: &[Place]) -> Vec<Comes> {
        let mut comes = Vec::new();
        let mut inside = Vec::new();
        for place in places {
            let apart = (0..3).map(|axis| (place.at[axis] - player[axis]).powi(2));
            if apart.sum::<f32>() >= place.radius.powi(2) {
                continue;
            }
            inside.push(place.id);
            if !self.known(place).can_travel {
                let known = Known {
                    is_visible: true,
                    can_travel: true,
                };
                self.changed.insert(place.id, known);
                comes.push(Comes::Discovers(place.id));
            } else if !self.inside.contains(&place.id) {
                comes.push(Comes::Returns(place.id));
            }
        }
        self.inside = inside;
        comes
    }
}

/// Why the player cannot travel now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    EnemiesNear,
    Pursued,
    Overloaded,
    Hurt,
    SwitchedOff,
    InTheAir,
    Busy,
    Forbidden,
}

/// The first of the reasons that hold. The game asks for them in the order of [`Refusal`].
pub fn refusal(holds: impl Fn(Refusal) -> bool) -> Option<Refusal> {
    use Refusal::*;
    [
        EnemiesNear,
        Pursued,
        Overloaded,
        Hurt,
        SwitchedOff,
        InTheAir,
        Busy,
        Forbidden,
    ]
    .into_iter()
    .find(|reason| holds(*reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_is_read_from_its_reference() {
        let radius = 2_000.0_f32.to_le_bytes();
        let fields: [([u8; 4], &[u8]); 7] = [
            (*b"XRDS", &radius),
            (*b"XMRK", &[]),
            (*b"FNAM", &[1]),
            (*b"FULL", b"Whiterun\0"),
            (*b"TNAM", &[3, 0]),
            (*b"XLKR", &[0, 0, 0, 0, 7, 1, 0, 0]),
            (*b"XLKR", &[9, 0, 0, 0, 8, 0, 0, 0]),
        ];
        let marker = Marker::read(fields).unwrap();
        assert!(marker.is_visible && !marker.can_travel);
        assert_eq!((marker.kind, marker.radius), (3, 2_000.0));
        assert_eq!(marker.arrival, Some(0x107));
        assert_eq!(Marker::read(fields[2..].to_vec()), None);
    }

    #[test]
    fn a_place_is_found_once_and_named_at_each_visit() {
        let place = Place {
            id: 7,
            at: [0.0; 3],
            radius: 100.0,
            known: Known::default(),
        };
        let mut atlas = Atlas::default();
        // The radius itself is outside, also from above.
        assert!(atlas.look([0.0, 0.0, 100.0], &[place]).is_empty());
        assert_eq!(
            atlas.look([0.0, 0.0, 99.0], &[place]),
            [Comes::Discovers(7)]
        );
        assert!(atlas.look([0.0; 3], &[place]).is_empty());
        assert!(atlas.look([500.0; 3], &[place]).is_empty());
        assert_eq!(atlas.look([0.0; 3], &[place]), [Comes::Returns(7)]);
        assert!(atlas.known(&place).can_travel);
    }

    #[test]
    fn the_first_reason_counts() {
        let holds = |reason| matches!(reason, Refusal::InTheAir | Refusal::Overloaded);
        assert_eq!(refusal(holds), Some(Refusal::Overloaded));
        assert_eq!(refusal(|_| false), None);
    }
}
