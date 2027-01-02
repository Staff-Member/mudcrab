//! Perks: what somebody has to know to choose one, and what it changes.

use crate::item::float;

/// The values that a perk can change, by their numbers in the game's data.
pub const BUYING: u8 = 8;
pub const DAMAGE: u8 = 35;
pub const SPELL_COST: u8 = 38;
/// The chance of picking a pocket, and whether what somebody wears is in reach.
pub const POCKET_CHANCE: u8 = 56;
pub const LOCK_ZONE: u8 = 59;
pub const SELLING: u8 = 60;
pub const POCKET_WORN: u8 = 61;

/// The questions that are answered here, by their numbers.
const SKILL_IS: u16 = 277;
const HAS_PERK: u16 = 448;
/// Questions about the thing that takes part: how hard a lock is, whether it has a keyword, and
/// whether a spell gets cheaper by a perk.
pub const LOCK_LEVEL: u16 = 65;
pub const HAS_KEYWORD: u16 = 560;
pub const IS: u16 = 72;
pub const SPELL_HAS_PERK: u16 = 713;

/// One rank of a perk.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Perk {
    /// The rank after this one.
    pub next: Option<u32>,
    /// What has to be so before somebody can choose it.
    pub needs: Vec<Question>,
    pub changes: Vec<Change>,
    /// The spells that it gives.
    pub spells: Vec<u32>,
}

/// A change of one value.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub value: u8,
    pub how: How,
    /// Each question with the one that it is about: 0 is who has the perk, 1 mostly the thing or
    /// the spell.
    pub when: Vec<(u8, Question)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum How {
    Becomes(f32),
    More(f32),
    Times(f32),
}

/// A question with a number for an answer, and what it is compared with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Question {
    /// Together with the next one only one of them has to hold.
    or: bool,
    compares: u8,
    with: f32,
    pub function: u16,
    pub about: u32,
}

/// A perk in the tree of a skill.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// The first rank.
    pub perk: u32,
    /// The place in the picture, to the side and up.
    pub at: [f32; 2],
}

impl Question {
    /// Reads a field `CTDA`. `None` for one that cannot be asked here.
    fn read(field: &[u8], form: &impl Fn(u32) -> u32) -> Option<Self> {
        let flags = *field.first()?;
        // Compared with a global variable, or about somebody else.
        if flags & 4 != 0 || word(field, 20)? > 1 {
            return None;
        }
        let function = u16::from_le_bytes(*field.get(8..)?.first_chunk()?);
        let about = word(field, 12)?;
        Some(Self {
            or: flags & 1 != 0,
            compares: flags >> 5,
            with: float(field, 4)?,
            function,
            // The number of a skill is no form.
            about: if function == SKILL_IS {
                about
            } else {
                form(about)
            },
        })
    }

    fn holds(&self, answer: f32) -> bool {
        match self.compares {
            0 => (answer - self.with).abs() < 1.0e-4,
            1 => (answer - self.with).abs() >= 1.0e-4,
            2 => answer > self.with,
            3 => answer >= self.with,
            4 => answer < self.with,
            _ => answer <= self.with,
        }
    }
}

/// Whether all of them hold. Those joined by an "or" count as one. What has no answer does not hold.
fn all<'a>(
    questions: impl Iterator<Item = &'a Question>,
    mut answer: impl FnMut(&Question) -> Option<f32>,
) -> bool {
    let (mut open, mut any) = (false, false);
    for question in questions {
        any |= answer(question).is_some_and(|answer| question.holds(answer));
        open = question.or;
        if !open {
            if !any {
                return false;
            }
            any = false;
        }
    }
    !open || any
}

fn word(field: &[u8], at: usize) -> Option<u32> {
    let bytes = field.get(at..)?.first_chunk()?;
    Some(u32::from_le_bytes(*bytes))
}

impl Perk {
    pub fn read<'a>(
        fields: impl Iterator<Item = (&'a [u8], &'a [u8])>,
        form: impl Fn(u32) -> u32,
    ) -> Self {
        let mut perk = Self::default();
        // The kind of the change that is being read, and the one that its questions are about.
        let (mut kind, mut tab) = (None, 0);
        let mut change: Option<Change> = None;
        // A change with a question that cannot be asked is left out as a whole.
        let mut is_known = true;
        for (tag, data) in fields {
            match (tag, kind) {
                (b"NNAM", None) => perk.next = word(data, 0).map(&form).filter(|id| *id != 0),
                (b"CTDA", None) => perk.needs.extend(Question::read(data, &form)),
                (b"PRKE", _) => {
                    (kind, tab, change, is_known) = (data.first().copied(), 0, None, true);
                }
                (b"DATA", Some(1)) => perk.spells.extend(word(data, 0).map(&form)),
                (b"DATA", Some(2)) => {
                    change = data.first_chunk().map(|[value, how, _]| Change {
                        value: *value,
                        how: match how {
                            1 => How::Becomes(0.0),
                            2 => How::More(0.0),
                            _ => How::Times(1.0),
                        },
                        when: Vec::new(),
                    });
                    is_known = data.get(1).is_some_and(|how| (1..=3).contains(how));
                }
                (b"PRKC", Some(_)) => tab = data.first().copied().unwrap_or(0), // silent-ok: it always has one.
                (b"CTDA", Some(2)) => match (Question::read(data, &form), &mut change) {
                    (Some(question), Some(change)) => change.when.push((tab, question)),
                    _ => is_known = false,
                },
                (b"EPFD", Some(2)) => {
                    if let (Some(change), Some(amount)) = (&mut change, float(data, 0)) {
                        change.how = match change.how {
                            How::Becomes(_) => How::Becomes(amount),
                            How::More(_) => How::More(amount),
                            How::Times(_) => How::Times(amount),
                        };
                    }
                }
                (b"PRKF", _) => {
                    perk.changes.extend(change.take().filter(|_| is_known));
                    kind = None;
                }
                _ => {}
            }
        }
        perk
    }

    /// Whether somebody with these skills and perks can choose it.
    pub fn is_open(&self, skill: impl Fn(u32) -> Option<f32>, has: impl Fn(u32) -> bool) -> bool {
        all(self.needs.iter(), |question| match question.function {
            SKILL_IS => skill(question.about),
            HAS_PERK => Some(f32::from(u8::from(has(question.about)))),
            _ => None,
        })
    }

    /// The skill value that it needs.
    pub fn needed_skill(&self) -> Option<f32> {
        let skill = self.needs.iter().find(|it| it.function == SKILL_IS);
        skill.map(|question| question.with)
    }
}

/// The value after the changes of all perks that somebody has. `answer` is asked about one of the
/// things that take part; who has which perk is known already.
pub fn changed<'a>(
    value: u8,
    start: f32,
    owned: impl Iterator<Item = &'a Perk>,
    has: impl Fn(u32) -> bool,
    answer: impl Fn(u8, &Question) -> Option<f32>,
) -> f32 {
    let mut now = start;
    for change in owned.flat_map(|perk| &perk.changes) {
        if change.value != value {
            continue;
        }
        // Each of the things has questions of its own, and all of them have to hold.
        let holds = (0..=2).all(|tab| {
            let about = change.when.iter().filter(|(of, _)| *of == tab);
            all(about.map(|(_, question)| question), |question| {
                match (tab, question.function) {
                    (0, HAS_PERK) => Some(f32::from(u8::from(has(question.about)))),
                    _ => answer(tab, question),
                }
            })
        });
        if holds {
            now = match change.how {
                How::Becomes(amount) => amount,
                How::More(amount) => now + amount,
                How::Times(amount) => now * amount,
            };
        }
    }
    now
}

/// The perks in the tree of a skill, from the fields of its `AVIF` record.
pub fn tree<'a>(
    fields: impl Iterator<Item = (&'a [u8], &'a [u8])>,
    form: impl Fn(u32) -> u32,
) -> Vec<Node> {
    let (mut nodes, mut grid): (Vec<Node>, _) = (Vec::new(), [0.0; 2]);
    for (tag, data) in fields {
        #[allow(clippy::cast_precision_loss, reason = "a picture has a few squares")]
        let square = || word(data, 0).map_or(0.0, |at| at as f32);
        match (tag, nodes.last_mut()) {
            (b"PNAM", _) => {
                grid = [0.0; 2];
                // silent-ok: the root has no perk, and is taken out below.
                let perk = word(data, 0).map(&form).unwrap_or_default();
                nodes.push(Node { perk, at: grid });
            }
            (b"XNAM", Some(_)) => grid[0] = square(),
            (b"YNAM", Some(_)) => grid[1] = square(),
            (b"HNAM", Some(node)) => node.at[0] = grid[0] + offset(data),
            (b"VNAM", Some(node)) => node.at[1] = grid[1] + offset(data),
            _ => {}
        }
    }
    nodes.retain(|node| node.perk != 0);
    nodes
}

fn offset(data: &[u8]) -> f32 {
    float(data, 0).unwrap_or(0.0) // silent-ok: a perk without one is in the middle of its square.
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(flags: u8, with: f32, function: u16, about: u32) -> Vec<u8> {
        let mut field = vec![flags, 0, 0, 0];
        field.extend(with.to_le_bytes());
        field.extend(u32::from(function).to_le_bytes());
        field.extend(about.to_le_bytes());
        field.extend([0; 16]);
        field
    }

    /// As the first rank of Armsman is: a fifth more, for weapons with one of two keywords, until
    /// the second rank is there.
    fn armsman() -> Perk {
        let (next, times) = (2u32.to_le_bytes(), 1.2f32.to_le_bytes());
        let (skill, no_next) = (ask(0x60, 20.0, SKILL_IS, 6), ask(0, 0.0, HAS_PERK, 2));
        let (sword, axe) = (ask(1, 1.0, 560, 71), ask(1, 1.0, 560, 72));
        let fields: [(&[u8], &[u8]); 12] = [
            (b"CTDA", &skill),
            (b"DATA", &[0, 0, 1, 1, 0]),
            (b"NNAM", &next),
            (b"PRKE", &[2, 0, 0]),
            (b"DATA", &[DAMAGE, 3, 3]),
            (b"PRKC", &[0]),
            (b"CTDA", &no_next),
            (b"PRKC", &[1]),
            (b"CTDA", &sword),
            (b"CTDA", &axe),
            (b"EPFD", &times),
            (b"PRKF", &[]),
        ];
        Perk::read(fields.into_iter(), |id| id)
    }

    #[test]
    fn a_perk_needs_its_skill() {
        let perk = armsman();
        assert_eq!((perk.next, perk.needed_skill()), (Some(2), Some(20.0)));
        let open = |value| perk.is_open(|skill| (skill == 6).then_some(value), |_| false);
        assert_eq!((open(19.0), open(20.0)), (false, true));
    }

    #[test]
    fn a_perk_changes_only_what_it_is_for() {
        let perk = armsman();
        let damage = |keyword: u32, second: bool| {
            let has = |id| id == 2 && second;
            let answer =
                |_, question: &Question| Some(f32::from(u8::from(question.about == keyword)));
            changed(DAMAGE, 10.0, std::iter::once(&perk), has, answer)
        };
        assert_eq!((damage(71, false), damage(72, false)), (12.0, 12.0));
        assert_eq!((damage(73, false), damage(71, true)), (10.0, 10.0));
        let cost = changed(
            SPELL_COST,
            10.0,
            [&perk].into_iter(),
            |_| false,
            |_, _| None,
        );
        assert_eq!(cost, 10.0);
    }
}
