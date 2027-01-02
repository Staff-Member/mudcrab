//! The behaviour files of one actor as one graph.
//!
//! A file can hand a part of the work to another file. Each file numbers its events, variables and
//! nodes itself, so joining gives them common numbers: the same name is the same event or variable
//! everywhere. Where files start a variable with different values, the one that is met first wins:
//! a file is met before the files that it names, and those in their order. That is an assumption;
//! no source for it is known yet.

use crate::{
    behavior::{
        Behavior, Binding, Blend, Clip, Node, NodeId, Notice, Part, Source, StateMachine,
        Transition, Variable,
    },
    character::{Character, Property},
};
use color_eyre::{
    Result,
    eyre::{WrapErr, eyre},
};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Graph {
    pub root: NodeId,
    pub nodes: Vec<Node>,
    pub events: Vec<String>,
    pub variables: Vec<Variable>,
    pub properties: Vec<String>,
    /// The numbers of the character for the properties. `None` where it has none.
    pub numbers: Vec<Option<f32>>,
}

impl Graph {
    /// `read` gives a file by the path that another one names, such as `Behaviors\MT_Behavior.hkx`.
    pub fn join(first: &str, mut read: impl FnMut(&str) -> Result<Behavior>) -> Result<Self> {
        let mut graph = Self {
            root: NodeId(0),
            nodes: Vec::new(),
            events: Vec::new(),
            variables: Vec::new(),
            properties: Vec::new(),
            numbers: Vec::new(),
        };
        let mut names = Names::default();
        // The root of every file that was met; the files refer to each other more than once.
        let mut roots = HashMap::<String, NodeId>::new();
        let mut links = Vec::new();
        let mut waiting = vec![first.to_owned()];
        let mut next = 0;
        while let Some(path) = waiting.get(next).cloned() {
            next += 1;
            let key = path.to_lowercase();
            if roots.contains_key(&key) {
                continue;
            }
            let file = read(&path).wrap_err_with(|| format!("{path} cannot be read"))?;
            let root = file.root.ok_or_else(|| eyre!("{path} is empty"))?;
            let numbers = Numbers {
                nodes: graph.nodes.len() as u32,
                events: names.events.numbers(&file.events, |at| {
                    graph.events.push(file.events[at].clone());
                }),
                variables: names
                    .variables
                    .numbers(file.variables.iter().map(|variable| &variable.name), |at| {
                        graph.variables.push(file.variables[at].clone())
                    }),
                properties: names.properties.numbers(&file.properties, |at| {
                    graph.properties.push(file.properties[at].clone());
                }),
            };
            roots.insert(key, numbers.node(root));
            for mut node in file.nodes {
                numbers.renumber(&mut node);
                if let Part::File(path) = &node.part {
                    links.push((graph.nodes.len(), path.to_lowercase()));
                    waiting.push(path.clone());
                }
                graph.nodes.push(node);
            }
        }
        // A link becomes a generator that passes on what the other file makes.
        for (at, path) in links {
            graph.nodes[at].part = Part::Modified {
                modifier: None,
                generator: roots[&path],
            };
        }
        graph.root = roots[&first.to_lowercase()];
        Ok(graph)
    }

    /// Gives the rules what they ask the character for. `bones` is how many the skeleton has.
    pub fn equip(&mut self, character: &Character, bones: usize) {
        let given = |name: &String| character.properties.get(&name.to_lowercase());
        let given: Vec<_> = self.properties.iter().map(given).collect();
        let numbers = given.iter().map(|given| match given {
            Some(Property::Number(number)) => Some(*number),
            _ => None,
        });
        self.numbers = numbers.collect();
        for node in &mut self.nodes {
            let Part::Blend(blend) = &mut node.part else {
                continue;
            };
            for child in &mut blend.children {
                for binding in &child.bindings {
                    let Source::Property(at) = binding.source else {
                        continue;
                    };
                    if !["spBoneWeight", "boneWeights"].contains(&binding.field.as_str()) {
                        continue;
                    }
                    if let Some(Property::Bones(weights)) = given[at as usize] {
                        child.bones.clone_from(weights);
                        // Bones after the last number count whole.
                        child.bones.resize(bones.max(weights.len()), 1.0);
                    }
                }
            }
            blend.share_out(bones);
        }
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }

    /// The number of an event; upper and lower case are the same.
    pub fn event(&self, name: &str) -> Option<u32> {
        position(&self.events, name)
    }

    pub fn variable(&self, name: &str) -> Option<u32> {
        position(self.variables.iter().map(|variable| &variable.name), name)
    }
}

fn position<'a>(names: impl IntoIterator<Item = &'a String>, name: &str) -> Option<u32> {
    let at = names
        .into_iter()
        .position(|known| known.eq_ignore_ascii_case(name));
    at.map(|at| at as u32)
}

#[derive(Default)]
struct Names {
    events: Known,
    variables: Known,
    properties: Known,
}

#[derive(Default)]
struct Known(HashMap<String, u32>);

impl Known {
    /// The common number of each name. `add` gets the place of every name that is new.
    fn numbers<'a>(
        &mut self,
        names: impl IntoIterator<Item = &'a String>,
        mut add: impl FnMut(usize),
    ) -> Vec<u32> {
        let mut numbers = Vec::new();
        for (at, name) in names.into_iter().enumerate() {
            let next = self.0.len() as u32;
            let number = *self.0.entry(name.to_lowercase()).or_insert_with(|| {
                add(at);
                next
            });
            numbers.push(number);
        }
        numbers
    }
}

/// What the numbers of one file become in the whole graph.
struct Numbers {
    /// How many nodes come before those of the file.
    nodes: u32,
    events: Vec<u32>,
    variables: Vec<u32>,
    properties: Vec<u32>,
}

impl Numbers {
    fn node(&self, id: NodeId) -> NodeId {
        NodeId(id.0 + self.nodes)
    }

    fn move_node(&self, id: &mut NodeId) {
        *id = self.node(*id);
    }

    // The reader has checked every number against the lists of its file.
    fn event(&self, event: &mut Option<u32>) {
        if let Some(event) = event {
            *event = self.events[*event as usize];
        }
    }

    fn notice(&self, notice: &mut Notice) {
        notice.event = self.events[notice.event as usize];
    }

    fn bindings(&self, bindings: &mut [Binding]) {
        for binding in bindings {
            match &mut binding.source {
                Source::Variable(at) | Source::Bit(at, _) => *at = self.variables[*at as usize],
                Source::Property(at) => *at = self.properties[*at as usize],
            }
        }
    }

    fn transitions(&self, transitions: &mut [Transition]) {
        for transition in transitions {
            self.event(&mut transition.event);
            if let Some(effect) = &mut transition.effect {
                self.bindings(&mut effect.bindings);
            }
        }
    }

    fn renumber(&self, node: &mut Node) {
        self.bindings(&mut node.bindings);
        match &mut node.part {
            Part::StateMachine(machine) => self.state_machine(machine),
            Part::Clip(Clip { triggers, .. }) => {
                for trigger in triggers {
                    self.notice(&mut trigger.notice);
                }
            }
            Part::Blend(Blend { children, .. }) => {
                for child in children {
                    if let Some(generator) = &mut child.generator {
                        self.move_node(generator);
                    }
                    self.bindings(&mut child.bindings);
                }
            }
            Part::Select { generators, .. } | Part::Modifiers(generators) => {
                for generator in generators {
                    self.move_node(generator);
                }
            }
            Part::Modified {
                modifier,
                generator,
            } => {
                if let Some(modifier) = modifier {
                    self.move_node(modifier);
                }
                self.move_node(generator);
            }
            Part::TagState { generator, .. } | Part::CyclicBlend { generator, .. } => {
                self.move_node(generator);
            }
            Part::ModifyBetween {
                modifier, on, off, ..
            } => {
                self.move_node(modifier);
                self.event(on);
                self.event(off);
            }
            Part::File(_)
            | Part::Expressions(_)
            | Part::TellActive { .. }
            | Part::SampleSpeed
            | Part::Unread(_) => {}
        }
    }

    fn state_machine(&self, machine: &mut StateMachine) {
        for event in [
            &mut machine.returns_to_previous,
            &mut machine.random_transition,
            &mut machine.next_higher,
            &mut machine.next_lower,
        ] {
            self.event(event);
        }
        if let Some(variable) = &mut machine.sync_variable {
            *variable = self.variables[*variable as usize];
        }
        self.transitions(&mut machine.from_any);
        for state in &mut machine.states {
            if let Some(generator) = &mut state.generator {
                self.move_node(generator);
            }
            for notice in state.on_enter.iter_mut().chain(&mut state.on_leave) {
                self.notice(notice);
            }
            self.transitions(&mut state.transitions);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::behavior::{BlendChild, Value};

    fn variable(name: &str, start: i32) -> Variable {
        Variable {
            name: name.into(),
            start: Value::Int(start),
        }
    }

    fn file(node: Part, events: &[&str], variables: Vec<Variable>, binding: Source) -> Behavior {
        Behavior {
            name: String::new(),
            root: Some(NodeId(0)),
            nodes: vec![Node {
                name: String::new(),
                bindings: vec![Binding {
                    field: "x".into(),
                    source: binding,
                }],
                enabled: true,
                part: node,
            }],
            events: events.iter().map(|&event| event.into()).collect(),
            variables,
            properties: Vec::new(),
        }
    }

    fn read(path: &str) -> Result<Behavior> {
        match path {
            "first" => Ok(file(
                Part::File("SECOND".into()),
                &["start", "stop"],
                vec![variable("a", 1), variable("b", 2)],
                Source::Variable(1),
            )),
            // Refers back to the first file.
            "SECOND" => {
                let mut file = file(
                    Part::ModifyBetween {
                        modifier: NodeId(1),
                        on: Some(0),
                        off: Some(1),
                        starts_active: false,
                    },
                    &["Stop", "other"],
                    vec![variable("B", 9), variable("c", 3)],
                    Source::Bit(0, 4),
                );
                file.nodes.push(Node {
                    name: "back".into(),
                    bindings: Vec::new(),
                    enabled: true,
                    part: Part::File("First".into()),
                });
                Ok(file)
            }
            _ => Err(eyre!("no such file")),
        }
    }

    #[test]
    fn files_share_their_names() {
        let graph = Graph::join("first", read).unwrap();
        assert_eq!(graph.events, ["start", "stop", "other"]);
        let start: Vec<_> = graph
            .variables
            .iter()
            .map(|variable| variable.start)
            .collect();
        // The first file's value of `b` wins.
        assert_eq!(start, [Value::Int(1), Value::Int(2), Value::Int(3)]);
        assert_eq!(graph.event("STOP"), Some(1));
        assert_eq!(graph.variable("C"), Some(2));
        let link = |generator| Part::Modified {
            modifier: None,
            generator: NodeId(generator),
        };
        assert_eq!(graph.node(graph.root).part, link(1));
        assert_eq!(graph.nodes[2].part, link(0));
        assert_eq!(graph.nodes[1].bindings[0].source, Source::Bit(1, 4));
        let Part::ModifyBetween {
            modifier, on, off, ..
        } = graph.nodes[1].part
        else {
            panic!("{:?}", graph.nodes[1]);
        };
        assert_eq!((modifier, on, off), (NodeId(2), Some(1), Some(2)));
        assert!(Graph::join("missing", read).is_err());
    }

    #[test]
    fn a_switch_takes_the_bones_that_the_character_names() {
        // One that plays nothing would take no bones.
        let child = |bones: &[f32], bindings| BlendChild {
            generator: Some(NodeId(0)),
            weight: 1.0,
            motion_weight: 1.0,
            bones: bones.to_vec(),
            bindings,
        };
        let bound = vec![Binding {
            field: "spBoneWeight".into(),
            source: Source::Property(0),
        }];
        let blend = Blend {
            parameter: 0.0,
            cycle: [0.0, 1.0],
            flags: Blend::SWITCH,
            master: None,
            // The file only holds a place for the weights.
            children: vec![child(&[], Vec::new()), child(&[1.0], bound)],
        };
        let mut file = file(Part::Blend(blend), &[], Vec::new(), Source::Property(1));
        file.properties = vec!["UpperBody".into(), "IsMale".into()];
        let mut graph = Graph::join("one", |_| Ok(file.clone())).unwrap();
        let character = Character {
            skeleton: String::new(),
            behavior: String::new(),
            clips: Vec::new(),
            properties: HashMap::from([
                ("upperbody".into(), Property::Bones(vec![0.0, 1.0, 0.25])),
                ("ismale".into(), Property::Number(1.0)),
            ]),
        };
        graph.equip(&character, 3);
        assert_eq!(graph.numbers, [None, Some(1.0)]);
        let Part::Blend(blend) = &graph.nodes[0].part else {
            panic!("the blend is gone");
        };
        assert_eq!(blend.children[0].bones, [1.0, 0.0, 0.75]);
        assert_eq!(blend.children[1].bones, [0.0, 1.0, 0.25]);
    }
}
