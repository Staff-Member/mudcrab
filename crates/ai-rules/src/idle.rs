//! Finds the animation event with which an actor takes or leaves a seat.
//!
//! The game keeps its idle animations in trees. Each node has conditions, and the first node whose
//! conditions hold is entered; the event of the deepest one is sent to the animation rules.

use crate::package::Forms;
use color_eyre::eyre::{Result, eyre};
use std::collections::HashMap;

/// Every tree is far less deep.
const DEEPEST: usize = 16;

/// A condition as the record has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Test {
    pub function: u16,
    pub argument: u32,
    /// The question is about the furniture and not about the actor.
    pub of_target: bool,
    operator: u8,
    expected: f32,
    /// One of this test and the next has to hold.
    or: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Idle {
    name: String,
    event: String,
    parent: u32,
    before: u32,
    tests: Vec<Test>,
}

/// All idle animations of the game.
#[derive(Debug, Default)]
pub struct Idles {
    idles: HashMap<u32, Idle>,
    children: HashMap<u32, Vec<u32>>,
}

impl Idles {
    pub fn read<'a>(
        &mut self,
        id: u32,
        fields: impl Iterator<Item = Result<([u8; 4], &'a [u8])>>,
        forms: Forms,
    ) -> Result<()> {
        let mut idle = Idle::default();
        let text = |value: &[u8]| {
            let end = value.iter().position(|byte| *byte == 0);
            let end = end.unwrap_or(value.len()); // silent-ok: a text may end with its field.
            String::from_utf8_lossy(&value[..end]).into_owned()
        };
        for field in fields {
            let (kind, value) = field?;
            match &kind {
                b"EDID" => idle.name = text(value),
                b"ENAM" => idle.event = text(value),
                b"ANAM" => {
                    idle.parent = forms(number(value, 0)?);
                    idle.before = forms(number(value, 4)?);
                }
                b"CTDA" => {
                    let first = number(value, 0)? as u8;
                    idle.tests.push(Test {
                        function: number(value, 8)? as u16,
                        argument: number(value, 12)?,
                        of_target: number(value, 20)? == 1,
                        operator: first >> 5,
                        expected: f32::from_bits(number(value, 4)?),
                        or: first & 1 != 0,
                    });
                    if let Some(test) = idle.tests.last_mut()
                        && takes_form(test.function)
                    {
                        test.argument = forms(test.argument);
                    }
                }
                _ => {}
            }
        }
        self.idles.insert(id, idle);
        Ok(())
    }

    /// Call this once every idle is read.
    pub fn arrange(&mut self) {
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for (id, idle) in &self.idles {
            children.entry(idle.parent).or_default().push(*id);
        }
        for siblings in children.values_mut() {
            siblings.sort_unstable();
            // Each one names the one before it.
            let after: HashMap<_, _> = siblings
                .iter()
                .map(|id| (self.idles[id].before, *id))
                .collect();
            let mut ordered = Vec::new();
            let mut last = 0;
            while let Some(next) = after.get(&last).filter(|next| !ordered.contains(*next)) {
                ordered.push(*next);
                last = *next;
            }
            // What the chain does not reach comes at the end.
            let lost: Vec<_> = siblings.iter().filter(|id| !ordered.contains(id)).collect();
            ordered.extend(lost);
            *siblings = ordered;
        }
        self.children = children;
    }

    pub fn by_name(&self, name: &str) -> Option<u32> {
        let mut found = self.idles.iter().filter(|(_, idle)| idle.name == name);
        found.next().map(|(id, _)| *id)
    }

    /// The event below this node for somebody for whom `answer` gives what the tests ask.
    pub fn event(&self, root: u32, answer: &dyn Fn(&Test) -> f32) -> Option<&str> {
        self.below(root, answer, 0)
    }

    fn below(&self, id: u32, answer: &dyn Fn(&Test) -> f32, depth: usize) -> Option<&str> {
        let idle = self.idles.get(&id)?;
        if depth > DEEPEST || (depth > 0 && !holds(&idle.tests, answer)) {
            return None;
        }
        let children = self.children.get(&id).into_iter().flatten();
        let mut children = children.filter_map(|child| self.below(*child, answer, depth + 1));
        children
            .next()
            .or((!idle.event.is_empty()).then_some(&idle.event))
    }
}

/// The argument of `GetIsRace`, `GetIsID` and `HasKeyword` is a form ID.
fn takes_form(function: u16) -> bool {
    matches!(function, 69 | 72 | 560)
}

fn holds(tests: &[Test], answer: &dyn Fn(&Test) -> f32) -> bool {
    let mut group = false;
    for (at, test) in tests.iter().enumerate() {
        let (given, expected) = (answer(test), test.expected);
        group |= match test.operator {
            0 => given == expected,
            1 => given != expected,
            2 => given > expected,
            3 => given >= expected,
            4 => given < expected,
            _ => given <= expected,
        };
        // A group of tests goes on as long as they are joined by "or".
        if test.or && at + 1 < tests.len() {
            continue;
        }
        if !group {
            return false;
        }
        group = false;
    }
    true
}

fn number(value: &[u8], at: usize) -> Result<u32> {
    let bytes = value
        .get(at..at + 4)
        .and_then(|bytes| bytes.try_into().ok());
    bytes
        .map(u32::from_le_bytes)
        .ok_or_else(|| eyre!("a field is only {} bytes long", value.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test(function: u16, operator: u8, expected: f32, or: bool) -> Vec<u8> {
        let mut value = vec![operator << 5 | u8::from(or), 0, 0, 0];
        value.extend(expected.to_le_bytes());
        value.extend(u32::from(function).to_le_bytes());
        value.extend([0; 20]);
        value
    }

    /// Number, parent, sibling before it, event and conditions.
    type Node<'a> = (u32, u32, u32, &'a str, Vec<Vec<u8>>);

    fn tree(nodes: &[Node<'_>]) -> Idles {
        let mut idles = Idles::default();
        for (id, parent, before, event, tests) in nodes {
            let mut fields = vec![(*b"EDID", format!("Idle{id}\0").into_bytes())];
            fields.extend(tests.iter().map(|test| (*b"CTDA", test.clone())));
            let links = [parent.to_le_bytes(), before.to_le_bytes()].concat();
            fields.push((*b"ANAM", links));
            fields.push((*b"ENAM", format!("{event}\0").into_bytes()));
            let fields = fields.iter().map(|(kind, value)| Ok((*kind, &value[..])));
            idles.read(*id, fields, &|id| id).unwrap();
        }
        idles.arrange();
        idles
    }

    #[test]
    fn the_first_branch_that_fits_gives_the_event() {
        let idles = tree(&[
            (1, 0, 0, "", vec![]),
            (4, 1, 3, "stand", vec![]),
            (3, 1, 2, "", vec![test(50, 0, 1.0, false)]),
            (2, 1, 0, "never", vec![test(50, 0, 7.0, false)]),
            (
                5,
                3,
                0,
                "left",
                vec![test(60, 0, 1.0, true), test(61, 2, 1.0, false)],
            ),
        ]);
        let root = idles.by_name("Idle1").unwrap();
        let event = |sits: f32, one: f32, two: f32| {
            let answer = move |test: &Test| match test.function {
                50 => sits,
                60 => one,
                _ => two,
            };
            idles.event(root, &answer).map(str::to_owned)
        };
        assert_eq!(event(1.0, 1.0, 0.0).as_deref(), Some("left"));
        assert_eq!(event(1.0, 0.0, 2.0).as_deref(), Some("left"));
        // The branch fits, but nothing below it does.
        assert_eq!(event(1.0, 0.0, 0.0).as_deref(), Some("stand"));
        assert_eq!(event(7.0, 0.0, 0.0).as_deref(), Some("never"));
    }
}
