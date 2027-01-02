//! The record of a scene (UESP wiki, Skyrim Mod:Mod File Format/SCEN).

/// Where a condition list stands in its record: after this subrecord, and how many of the same tag
/// come before that one.
pub type Place = ([u8; 4], u32);

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    pub quest: Option<u32>,
    pub flags: Flags,
    pub phases: Vec<Phase>,
    pub actors: Vec<Actor>,
    pub actions: Vec<Action>,
    /// The conditions of the whole scene.
    pub conditions: Option<Place>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flags(u32);

impl Flags {
    /// It begins with its quest.
    pub fn begins_with_quest(self) -> bool {
        self.0 & 1 != 0
    }

    /// Its end stops the quest.
    pub fn stops_quest(self) -> bool {
        self.0 & 2 != 0
    }

    /// It begins again as long as its conditions hold.
    pub fn repeats(self) -> bool {
        self.0 & 8 != 0
    }

    /// Another scene may take its actors away.
    pub fn gives_way(self) -> bool {
        self.0 & 16 != 0
    }
}

/// A part of a scene. Its conditions are lists of the record.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Phase {
    pub starts: Option<Place>,
    pub completes: Option<Place>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Actor {
    /// The alias of the quest.
    pub alias: u32,
    pub flags: u32,
    /// What death, a fight and a talk with the player do to the scene.
    pub behavior: u32,
}

impl Actor {
    /// The scene runs without them too.
    pub fn is_optional(&self) -> bool {
        self.flags & 2 != 0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub alias: u32,
    /// Its number, by which scripts know it.
    pub number: u32,
    /// The first and the last phase in which it runs.
    pub phases: [usize; 2],
    pub what: What,
}

#[derive(Debug, Clone, PartialEq)]
pub enum What {
    Speaks(Speaks),
    /// Follows the first of these packages whose conditions hold.
    Follows(Vec<u32>),
    /// Seconds.
    Waits(f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Speaks {
    pub topic: Option<u32>,
    /// The alias of the one they look at.
    pub listener: Option<u32>,
    /// Seconds between two times of a line that comes again, if it does.
    pub again: Option<[f32; 2]>,
    /// They turn to the one they look at.
    pub turns: bool,
}

const FACES: u32 = 1 << 15;
const LOOPS: u32 = 1 << 16;
const NOBODY: u32 = u32::MAX;

/// An action while it is read.
#[derive(Default)]
struct Open {
    kind: u16,
    alias: u32,
    number: u32,
    flags: u32,
    phases: [usize; 2],
    topic: Option<u32>,
    listener: Option<u32>,
    again: [f32; 2],
    seconds: f32,
    packages: Vec<u32>,
}

impl Open {
    fn close(self) -> Option<Action> {
        let what = match self.kind {
            0 => What::Speaks(Speaks {
                topic: self.topic.filter(|topic| *topic != 0),
                listener: self.listener.filter(|alias| *alias != NOBODY),
                again: (self.flags & LOOPS != 0).then_some(self.again),
                turns: self.flags & FACES != 0,
            }),
            1 => What::Follows(self.packages),
            2 => What::Waits(self.seconds),
            _ => return None,
        };
        Some(Action {
            alias: self.alias,
            number: self.number,
            phases: self.phases,
            what,
        })
    }
}

impl Scene {
    /// Reads the subrecords of a scene, in their order. What it does not know stays out.
    pub fn read<'a>(fields: impl Iterator<Item = (&'a [u8; 4], &'a [u8])>) -> Self {
        let mut scene = Self::default();
        let mut seen: Vec<([u8; 4], u32)> = Vec::new();
        let mut before: Option<Place> = None;
        let mut in_phase = false;
        // How many of the two lists of a phase are over.
        let mut lists = 0;
        let mut open: Option<Open> = None;
        let mut actors_come = false;
        for (tag, data) in fields {
            let word = || data.first_chunk().map(|bytes| u32::from_le_bytes(*bytes));
            let number = || word().map(f32::from_bits);
            if tag == b"CTDA" {
                // The first condition of a list follows what the list belongs to.
                if let Some(place) = before.take() {
                    match scene.phases.last_mut().filter(|_| in_phase) {
                        Some(phase) if lists == 0 => phase.starts = Some(place),
                        Some(phase) if lists == 1 => phase.completes = Some(place),
                        Some(_) => {}
                        None => scene.conditions = Some(place),
                    }
                }
                continue;
            }
            if matches!(tag, b"CIS1" | b"CIS2") {
                continue;
            }
            let count = match seen.iter_mut().find(|(known, _)| known == tag) {
                Some((_, count)) => {
                    *count += 1;
                    *count
                }
                None => {
                    seen.push((*tag, 0));
                    0
                }
            };
            before = Some((*tag, count));
            if let Some(action) = &mut open {
                match tag {
                    b"ANAM" => {
                        scene.actions.extend(open.take().and_then(Open::close));
                    }
                    // silent-ok: a field of another size says nothing, and the action has its usual value.
                    b"ALID" => action.alias = word().unwrap_or(NOBODY),
                    b"INAM" => action.number = word().unwrap_or(0), // silent-ok: as above.
                    b"FNAM" => action.flags = word().unwrap_or(0),  // silent-ok: as above.
                    b"SNAM" if action.phases[0] == usize::MAX => action.phases[0] = index(word()),
                    // The second one of a timer.
                    b"SNAM" => action.seconds = number().unwrap_or(0.0), // silent-ok: as above.
                    b"ENAM" => action.phases[1] = index(word()),
                    b"PNAM" => action.packages.extend(word()),
                    b"DATA" => action.topic = word(),
                    b"HTID" => action.listener = word(),
                    b"DMAX" => action.again[1] = number().unwrap_or(0.0), // silent-ok: as above.
                    b"DMIN" => action.again[0] = number().unwrap_or(0.0), // silent-ok: as above.
                    _ => {}
                }
                continue;
            }
            match tag {
                b"FNAM" => scene.flags = Flags(word().unwrap_or(0)), // silent-ok: as above.
                b"HNAM" => {
                    in_phase = !in_phase;
                    if in_phase {
                        scene.phases.push(Phase::default());
                        lists = 0;
                    }
                }
                b"NEXT" => lists += 1,
                b"ALID" => {
                    actors_come = true;
                    scene.actors.extend(word().map(|alias| Actor {
                        alias,
                        flags: 0,
                        behavior: 0,
                    }));
                }
                b"LNAM" if actors_come => {
                    if let Some((actor, flags)) = scene.actors.last_mut().zip(word()) {
                        actor.flags = flags;
                    }
                }
                b"DNAM" if actors_come => {
                    if let Some((actor, behavior)) = scene.actors.last_mut().zip(word()) {
                        actor.behavior = behavior;
                    }
                }
                b"ANAM" => {
                    let kind = data.first_chunk().map(|bytes| u16::from_le_bytes(*bytes));
                    open = kind.map(|kind| Open {
                        kind,
                        phases: [usize::MAX; 2],
                        listener: Some(NOBODY),
                        ..Open::default()
                    });
                }
                b"PNAM" => scene.quest = word(),
                _ => {}
            }
        }
        scene
    }

    /// Whether nobody has to walk for it.
    pub fn only_talks(&self) -> bool {
        let walks = |action: &Action| matches!(action.what, What::Follows(_));
        !self.actions.iter().any(walks)
    }
}

fn index(word: Option<u32>) -> usize {
    word.map_or(0, |word| word as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(list: &[(&[u8; 4], Vec<u8>)]) -> Scene {
        Scene::read(list.iter().map(|(tag, data)| (*tag, data.as_slice())))
    }

    #[test]
    fn a_scene_has_phases_actors_and_actions() {
        let word = |word: u32| word.to_le_bytes().to_vec();
        let none = Vec::new;
        let scene = fields(&[
            (b"EDID", b"Talk\0".to_vec()),
            (b"FNAM", word(3)),
            (b"HNAM", none()),
            (b"NAM0", vec![0]),
            (b"NEXT", none()),
            (b"CTDA", vec![0; 32]),
            (b"CTDA", vec![0; 32]),
            (b"NEXT", none()),
            (b"WNAM", word(200)),
            (b"HNAM", none()),
            (b"HNAM", none()),
            (b"NAM0", vec![0]),
            (b"CTDA", vec![0; 32]),
            (b"NEXT", none()),
            (b"NEXT", none()),
            (b"HNAM", none()),
            (b"ALID", word(7)),
            (b"LNAM", word(2)),
            (b"DNAM", word(0x1a)),
            (b"ANAM", vec![0, 0]),
            (b"NAM0", vec![0]),
            (b"ALID", word(7)),
            (b"INAM", word(1)),
            (b"FNAM", word(0x1_8000)),
            (b"SNAM", word(0)),
            (b"ENAM", word(1)),
            (b"DATA", word(0x99)),
            (b"HTID", word(9)),
            (b"DMAX", word(10f32.to_bits())),
            (b"DMIN", word(1f32.to_bits())),
            (b"ANAM", none()),
            (b"ANAM", vec![2, 0]),
            (b"INAM", word(2)),
            (b"SNAM", word(1)),
            (b"ENAM", word(1)),
            (b"SNAM", word(2.5f32.to_bits())),
            (b"ANAM", none()),
            (b"PNAM", word(0x42)),
            (b"INAM", word(2)),
            (b"VNAM", vec![0; 16]),
            (b"CTDA", vec![0; 32]),
        ]);
        assert_eq!(scene.quest, Some(0x42));
        assert!(scene.flags.begins_with_quest() && scene.flags.stops_quest());
        let [first, second] = &scene.phases[..] else {
            panic!("{scene:?}");
        };
        assert_eq!(first.starts, None);
        assert_eq!(first.completes, Some((*b"NEXT", 0)));
        assert_eq!(second.starts, Some((*b"NAM0", 1)));
        assert_eq!(second.completes, None);
        assert_eq!(scene.conditions, Some((*b"VNAM", 0)));
        assert!(scene.actors[0].is_optional() && scene.only_talks());
        let speaks = Speaks {
            topic: Some(0x99),
            listener: Some(9),
            again: Some([1.0, 10.0]),
            turns: true,
        };
        assert_eq!(scene.actions[0].what, What::Speaks(speaks));
        assert_eq!(scene.actions[0].phases, [0, 1]);
        assert_eq!(scene.actions[1].what, What::Waits(2.5));
        assert_eq!(scene.actions[1].phases, [1, 1]);
    }
}
