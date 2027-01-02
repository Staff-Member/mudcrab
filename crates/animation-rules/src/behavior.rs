//! A behaviour file as plain data.
//!
//! The file is a graph. Generators make a pose: a state machine, a blend, a clip. Modifiers change
//! variables or the pose. Files name events and variables themselves, and every number here that
//! stands for one is an index into [`Behavior::events`] or [`Behavior::variables`]. Another file of
//! the same actor has its own numbers for the same names.
//!
//! The container carries no field table. The offsets are those of the 64-bit classes of Havok
//! 2010.2, checked against every behaviour file of the game. A part of a kind that nothing reads
//! yet becomes [`Part::Unread`] with the name of its kind, so that whoever runs the graph can
//! say so.

use crate::packfile::{Packfile, Reader};
use color_eyre::{
    Result,
    eyre::{WrapErr, ensure, eyre},
};
use std::collections::HashMap;

/// The place of a node in [`Behavior::nodes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

#[derive(Debug, Clone, PartialEq)]
pub struct Behavior {
    pub name: String,
    /// Three files for distant creatures are empty: no root, no variables, no events.
    pub root: Option<NodeId>,
    pub nodes: Vec<Node>,
    pub events: Vec<String>,
    pub variables: Vec<Variable>,
    /// Properties of the character, which a [`Binding`] can use instead of a variable.
    pub properties: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Variable {
    pub name: String,
    pub start: Value,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    Bool(bool),
    Int(i32),
    Real(f32),
    /// A vector or a rotation.
    Quad([f32; 4]),
    /// A reference to an object, which no file of the game gives a start value.
    Pointer,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub name: String,
    pub bindings: Vec<Binding>,
    /// Only a modifier can be switched off.
    pub enabled: bool,
    pub part: Part,
}

/// A field of a node that takes its value from a variable.
#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    /// The field, for example `blendParameter` or `children:0/weight`.
    pub field: String,
    pub source: Source,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Variable(u32),
    /// One bit of a variable.
    Bit(u32, u8),
    Property(u32),
}

impl Part {
    /// The parts whose pose this one can show.
    pub fn generators(&self) -> Vec<NodeId> {
        match self {
            Self::StateMachine(machine) => machine
                .states
                .iter()
                .filter_map(|state| state.generator)
                .collect(),
            Self::Blend(blend) => blend
                .children
                .iter()
                .filter_map(|child| child.generator)
                .collect(),
            Self::Select { generators, .. } => generators.clone(),
            Self::Modified { generator, .. }
            | Self::TagState { generator, .. }
            | Self::CyclicBlend { generator, .. } => vec![*generator],
            _ => Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    StateMachine(StateMachine),
    Clip(Clip),
    Blend(Blend),
    /// Plays one of its generators, chosen by number.
    Select {
        generators: Vec<NodeId>,
        selected: i32,
    },
    Modified {
        modifier: Option<NodeId>,
        generator: NodeId,
    },
    /// Another behaviour file of the same actor, by its path below the actor's folder.
    File(String),
    /// While it is active, the variable `iState` holds this number, if no higher priority sets it.
    TagState {
        generator: NodeId,
        state: i32,
        priority: i32,
    },
    /// Keeps a cyclic blend going while its parameter changes.
    CyclicBlend {
        generator: NodeId,
        duration: f32,
    },
    Modifiers(Vec<NodeId>),
    /// Runs its modifier from one event to another.
    ModifyBetween {
        modifier: NodeId,
        on: Option<u32>,
        off: Option<u32>,
        starts_active: bool,
    },
    /// Assignments to variables, for example `iIsInSneak = 0`.
    Expressions(Vec<Expression>),
    /// Tells variables whether it is active, bound as `bIsActive0` and so on; some hold the opposite.
    TellActive {
        opposite: [bool; 5],
    },
    /// Makes the speed that the clips are chosen by from the speed that the game asks for.
    SampleSpeed,
    /// The name of a kind that is not read yet.
    Unread(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct StateMachine {
    pub start_state: i32,
    pub start: StartState,
    pub returns_to_previous: Option<u32>,
    pub random_transition: Option<u32>,
    pub next_higher: Option<u32>,
    pub next_lower: Option<u32>,
    /// The variable that holds the state's number while [`StartState::Synced`].
    pub sync_variable: Option<u32>,
    pub states: Vec<State>,
    /// Transitions that lead away from any state.
    pub from_any: Vec<Transition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartState {
    /// The machine's own start state, which a binding can choose.
    Chosen,
    Synced,
    Random,
}

#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub name: String,
    pub id: i32,
    pub probability: f32,
    pub enabled: bool,
    pub generator: Option<NodeId>,
    pub on_enter: Vec<Notice>,
    pub on_leave: Vec<Notice>,
    pub transitions: Vec<Transition>,
}

/// An event that the graph sends.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub event: u32,
    /// Text for the receiver, for example the name of an object to hold.
    pub payload: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    /// Without an event the condition alone decides.
    pub event: Option<u32>,
    pub to_state: i32,
    /// The state inside the target's own state machine.
    pub to_nested: Option<i32>,
    /// Only while the source's own state machine is in this state.
    pub from_nested: Option<i32>,
    pub condition: Option<String>,
    pub effect: Option<Effect>,
    pub priority: i16,
    pub flags: u16,
}

impl Transition {
    pub const DISABLED: u16 = 0x20;
    pub const NO_CONDITION: u16 = 0x100;
    /// A state may lead to itself.
    pub const TO_ITSELF: u16 = 0x200;
    /// Its event reaches a machine that does not run, by way of the machines above it.
    pub const FROM_ANYWHERE: u16 = 0x400;
    const FROM_NESTED: u16 = 0x1000;
    const TO_NESTED: u16 = 0x2000;

    pub fn has(&self, flag: u16) -> bool {
        self.flags & flag != 0
    }
}

/// How one state's pose fades into the next.
#[derive(Debug, Clone, PartialEq)]
pub struct Effect {
    pub name: String,
    pub bindings: Vec<Binding>,
    pub duration: f32,
    /// How far into its cycle the new state starts, from 0 to 1.
    pub start_fraction: f32,
    pub flags: u16,
}

impl Effect {
    /// The new state goes on at the same part of the cycle.
    pub const SYNC: u16 = 1;
}

#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    /// Below the actor's folder, for example `Animations\MT_Idle.hkx`.
    pub path: String,
    pub crop_start: f32,
    pub crop_end: f32,
    pub start_time: f32,
    pub speed: f32,
    /// If not zero, the clip is stretched to this many seconds.
    pub duration: f32,
    pub mode: Playback,
    pub flags: u8,
    pub triggers: Vec<Trigger>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playback {
    Once,
    Loop,
    /// The game sets the time.
    Controlled,
    PingPong,
}

/// An event at a moment of a clip.
#[derive(Debug, Clone, PartialEq)]
pub struct Trigger {
    /// Seconds from the start, or from the end if `from_end`.
    pub time: f32,
    pub from_end: bool,
    pub notice: Notice,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Blend {
    pub parameter: f32,
    pub cycle: [f32; 2],
    pub flags: u16,
    /// The child that the others follow in time; without one all follow the blend.
    pub master: Option<u16>,
    pub children: Vec<BlendChild>,
}

impl Blend {
    /// All children go through their cycles together.
    pub const SYNC: u16 = 0x1;
    /// The weight of a child is the place on the parameter's scale where it plays alone.
    pub const PARAMETRIC: u16 = 0x10;
    pub const CYCLIC: u16 = 0x20;
    /// Made from a part that lets others take over bones of the first child. No file has this.
    pub const SWITCH: u16 = 0x8000;

    /// Gives the first child of a [`Self::SWITCH`] what the others leave over of each bone.
    pub(crate) fn share_out(&mut self, bones: usize) {
        if self.flags & Self::SWITCH == 0 {
            return;
        }
        let Some((first, takers)) = self.children.split_first_mut() else {
            return;
        };
        let bones = takers
            .iter()
            .map(|taker| taker.bones.len())
            .fold(bones, usize::max);
        let mut left = vec![1.0; bones];
        for taker in takers {
            taker.bones.resize(bones, 0.0);
            // One that plays nothing takes nothing away.
            if taker.generator.is_none() {
                continue;
            }
            for (left, taken) in left.iter_mut().zip(&taker.bones) {
                *left = f32::max(*left - taken, 0.0);
            }
        }
        first.bones = left;
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BlendChild {
    pub generator: Option<NodeId>,
    pub weight: f32,
    pub motion_weight: f32,
    /// One weight for each bone; empty for all bones alike.
    pub bones: Vec<f32>,
    pub bindings: Vec<Binding>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expression {
    pub text: String,
    pub mode: i8,
}

impl Behavior {
    pub fn read(file: &[u8]) -> Result<Self> {
        let packfile = Packfile::parse(file)?;
        let mut graphs = packfile
            .objects
            .iter()
            .filter(|object| object.class == "hkbBehaviorGraph");
        let graph = graphs
            .next()
            .ok_or_else(|| eyre!("the file has no behaviour graph"))?;
        ensure!(graphs.next().is_none(), "the file has two behaviour graphs");
        let at = packfile.reader(graph.offset);
        let (events, variables, properties) = match at.ptr(136)? {
            Some(data) => {
                let data = packfile.reader(data);
                let strings = packfile.reader(required(data, 120, "names")?);
                (
                    names(&packfile, strings, 16)?,
                    variables(&packfile, data, strings)?,
                    names(&packfile, strings, 64)?,
                )
            }
            None => Default::default(),
        };
        let mut nodes = Nodes {
            packfile: &packfile,
            classes: packfile
                .objects
                .iter()
                .map(|object| (object.offset, object.class.as_str()))
                .collect(),
            ids: HashMap::new(),
            waiting: Vec::new(),
            events: events.len() as u32,
            variables: variables.len() as u32,
            properties: properties.len() as u32,
        };
        let root = nodes.optional(at, 128)?;
        let mut read = Vec::new();
        // A node can name nodes that were not met before, so the list grows while it is worked off.
        while let Some(&offset) = nodes.waiting.get(read.len()) {
            read.push(nodes.node(offset)?);
        }
        Ok(Self {
            name: at.string(56)?.unwrap_or_default(),
            root,
            nodes: read,
            events,
            variables,
            properties,
        })
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }
}

fn required(at: Reader, offset: u32, what: &str) -> Result<u32> {
    at.ptr(offset)?
        .ok_or_else(|| eyre!("the {what} is missing"))
}

fn elements<'a>(
    packfile: &'a Packfile,
    at: Reader<'a>,
    offset: u32,
    size: u32,
) -> Result<impl Iterator<Item = Reader<'a>> + use<'a>> {
    // The bytes of the whole list have to be there before anything is made from its length.
    at.array_bytes(offset, size as usize)?;
    let (start, count) = at.array(offset)?;
    Ok((0..count).map(move |index| packfile.reader(start + index * size)))
}

pub(crate) fn names(packfile: &Packfile, at: Reader, offset: u32) -> Result<Vec<String>> {
    elements(packfile, at, offset, 8)?
        .map(|name| Ok(name.string(0)?.unwrap_or_default()))
        .collect()
}

fn variables(packfile: &Packfile, data: Reader, strings: Reader) -> Result<Vec<Variable>> {
    let names = names(packfile, strings, 48)?;
    let kinds = data.array_bytes(32, 6)?.as_chunks::<6>().0;
    let start = packfile.reader(required(data, 112, "start values")?);
    let words = start.array_bytes(16, 4)?.as_chunks::<4>().0;
    let quads = start.array_bytes(32, 16)?.as_chunks::<16>().0;
    ensure!(
        kinds.len() == names.len() && words.len() == names.len(),
        "{} variables have {} kinds and {} start values",
        names.len(),
        kinds.len(),
        words.len()
    );
    let values = kinds.iter().zip(words);
    names
        .into_iter()
        .zip(values)
        .map(|(name, (kind, word))| {
            let number = i32::from_le_bytes(*word);
            let start = match kind[4] {
                0 => Value::Bool(number != 0),
                1..=3 => Value::Int(number),
                4 => Value::Real(f32::from_le_bytes(*word)),
                5 => Value::Pointer,
                6..=8 => {
                    let quad = usize::try_from(number).ok().and_then(|at| quads.get(at));
                    let quad = quad.ok_or_else(|| eyre!("{name} has no start value {number}"))?;
                    let parts = quad.as_chunks::<4>().0;
                    Value::Quad(std::array::from_fn(|at| f32::from_le_bytes(parts[at])))
                }
                other => return Err(eyre!("{name} is of the unknown kind {other}")),
            };
            Ok(Variable { name, start })
        })
        .collect()
}

struct Nodes<'a> {
    packfile: &'a Packfile,
    classes: HashMap<u32, &'a str>,
    ids: HashMap<u32, NodeId>,
    /// The offset of every node, in the order of the ids.
    waiting: Vec<u32>,
    events: u32,
    variables: u32,
    properties: u32,
}

impl<'a> Nodes<'a> {
    fn id(&mut self, offset: u32) -> NodeId {
        let next = NodeId(self.waiting.len() as u32);
        *self.ids.entry(offset).or_insert_with(|| {
            self.waiting.push(offset);
            next
        })
    }

    fn optional(&mut self, at: Reader, offset: u32) -> Result<Option<NodeId>> {
        Ok(at.ptr(offset)?.map(|target| self.id(target)))
    }

    fn child(&mut self, at: Reader, offset: u32) -> Result<NodeId> {
        Ok(self.id(required(at, offset, "child")?))
    }

    fn children(&mut self, at: Reader, offset: u32) -> Result<Vec<NodeId>> {
        elements(self.packfile, at, offset, 8)?
            .map(|child| self.child(child, 0))
            .collect()
    }

    fn list(&self, at: Reader, offset: u32, size: u32) -> Result<Vec<Reader<'a>>> {
        // The list can lie in an object of its own, which holds nothing else.
        let Some(list) = at.ptr(offset)? else {
            return Ok(Vec::new());
        };
        Ok(elements(self.packfile, self.packfile.reader(list), 16, size)?.collect())
    }

    fn class(&self, offset: u32) -> Result<&'a str> {
        self.classes
            .get(&offset)
            .copied()
            .ok_or_else(|| eyre!("nothing starts at {offset:#x}"))
    }

    fn event(&self, at: Reader, offset: u32) -> Result<Option<u32>> {
        index(at.i32(offset)?, self.events, "event")
    }

    fn node(&mut self, offset: u32) -> Result<Node> {
        let class = self.class(offset)?;
        let at = self.packfile.reader(offset);
        let name = at.string(56)?.unwrap_or_default();
        let part = self
            .part(class, at)
            .wrap_err_with(|| format!("{class} {name:?} at {offset:#x}"))?;
        Ok(Node {
            bindings: self.bindings(at)?,
            enabled: !(class.ends_with("Modifier") || class == "hkbModifierList")
                || at.i8(72)? != 0,
            name,
            part,
        })
    }

    fn part(&mut self, class: &str, at: Reader) -> Result<Part> {
        Ok(match class {
            "hkbStateMachine" => Part::StateMachine(self.state_machine(at)?),
            "hkbClipGenerator" => Part::Clip(self.clip(at)?),
            "hkbBlenderGenerator" => Part::Blend(self.blend(at)?),
            "BSBoneSwitchGenerator" => Part::Blend(self.bone_switch(at)?),
            "hkbManualSelectorGenerator" => Part::Select {
                generators: self.children(at, 72)?,
                selected: i32::from(at.i8(88)?),
            },
            "hkbModifierGenerator" => Part::Modified {
                modifier: self.optional(at, 72)?,
                generator: self.child(at, 80)?,
            },
            "hkbBehaviorReferenceGenerator" => Part::File(
                at.string(72)?
                    .ok_or_else(|| eyre!("the other file has no name"))?,
            ),
            "BSiStateTaggingGenerator" => Part::TagState {
                generator: self.child(at, 80)?,
                state: at.i32(88)?,
                priority: at.i32(92)?,
            },
            "BSCyclicBlendTransitionGenerator" => Part::CyclicBlend {
                generator: self.child(at, 80)?,
                duration: at.f32(124)?,
            },
            // STAND-IN(#1321): it also adds a second pose, by which a body looks and aims up or down.
            "BSOffsetAnimationGenerator" => Part::Modified {
                modifier: None,
                generator: self.child(at, 80)?,
            },
            "hkbModifierList" => Part::Modifiers(self.children(at, 80)?),
            "hkbEventDrivenModifier" => Part::ModifyBetween {
                modifier: self.child(at, 80)?,
                on: self.event(at, 88)?,
                off: self.event(at, 92)?,
                starts_active: at.i8(96)? != 0,
            },
            "hkbEvaluateExpressionModifier" => Part::Expressions(
                self.list(at, 80, 24)?
                    .into_iter()
                    .map(|expression| {
                        Ok(Expression {
                            text: expression.string(0)?.unwrap_or_default(),
                            mode: expression.i8(16)?,
                        })
                    })
                    .collect::<Result<_>>()?,
            ),
            "BSIsActiveModifier" => {
                // Each of the five is a pair: whether it is active, and whether it says the opposite.
                let mut opposite = [false; 5];
                for (at_pair, opposite) in (81..).step_by(2).zip(&mut opposite) {
                    *opposite = at.i8(at_pair)? != 0;
                }
                Part::TellActive { opposite }
            }
            "BSSpeedSamplerModifier" => Part::SampleSpeed,
            other => Part::Unread(other.to_owned()),
        })
    }

    fn bindings(&self, at: Reader) -> Result<Vec<Binding>> {
        self.list(at, 16, 40)?
            .into_iter()
            .map(|binding| {
                let number = binding.i32(28)?;
                let bit = binding.i8(32)?;
                let missing = || eyre!("a binding to nothing");
                let source = match binding.i8(33)? {
                    0 => {
                        let variable = index(number, self.variables, "variable")?;
                        let variable = variable.ok_or_else(missing)?;
                        match u8::try_from(bit) {
                            Ok(bit) => Source::Bit(variable, bit),
                            // -1 stands for the whole variable.
                            Err(_) => Source::Variable(variable),
                        }
                    }
                    1 => Source::Property(
                        index(number, self.properties, "property")?.ok_or_else(missing)?,
                    ),
                    other => return Err(eyre!("a binding of the unknown kind {other}")),
                };
                Ok(Binding {
                    field: binding.string(0)?.unwrap_or_default(),
                    source,
                })
            })
            .collect()
    }

    fn state_machine(&mut self, at: Reader) -> Result<StateMachine> {
        let states = elements(self.packfile, at, 144, 8)?
            .map(|state| self.state(required(state, 0, "state")?))
            .collect::<Result<_>>()?;
        Ok(StateMachine {
            start_state: at.i32(104)?,
            start: match at.i8(134)? {
                0 => StartState::Chosen,
                1 => StartState::Synced,
                2 => StartState::Random,
                other => return Err(eyre!("the unknown way {other} to choose a start state")),
            },
            returns_to_previous: self.event(at, 108)?,
            random_transition: self.event(at, 112)?,
            next_higher: self.event(at, 116)?,
            next_lower: self.event(at, 120)?,
            sync_variable: index(at.i32(124)?, self.variables, "variable")?,
            states,
            from_any: self.transitions(at, 160)?,
        })
    }

    fn state(&mut self, offset: u32) -> Result<State> {
        let at = self.packfile.reader(offset);
        let name = at.string(96)?.unwrap_or_default();
        let mut state = self
            .state_fields(at)
            .wrap_err_with(|| format!("state {name:?}"))?;
        state.name = name;
        Ok(state)
    }

    fn state_fields(&mut self, at: Reader) -> Result<State> {
        Ok(State {
            name: String::new(),
            id: at.i32(104)?,
            probability: at.f32(108)?,
            enabled: at.i8(112)? != 0,
            generator: self.optional(at, 88)?,
            on_enter: self.notices(at, 64)?,
            on_leave: self.notices(at, 72)?,
            transitions: self.transitions(at, 80)?,
        })
    }

    /// The events of a list; one that names no event stands for nothing.
    fn notices(&self, at: Reader, offset: u32) -> Result<Vec<Notice>> {
        self.list(at, offset, 16)?
            .into_iter()
            .filter_map(|event| self.notice(event).transpose())
            .collect()
    }

    fn notice(&self, at: Reader) -> Result<Option<Notice>> {
        let Some(event) = self.event(at, 0)? else {
            return Ok(None);
        };
        let payload = match at.ptr(8)? {
            Some(payload) => {
                let class = self.class(payload)?;
                ensure!(
                    class == "hkbStringEventPayload",
                    "an event carries the unknown kind {class}"
                );
                self.packfile.reader(payload).string(16)?
            }
            None => None,
        };
        Ok(Some(Notice { event, payload }))
    }

    fn transitions(&self, at: Reader, offset: u32) -> Result<Vec<Transition>> {
        self.list(at, offset, 72)?
            .into_iter()
            .map(|at| {
                let flags = at.u16(66)?;
                let nested = |flag, offset| {
                    let state = at.i32(offset)?;
                    Ok::<_, color_eyre::Report>((flags & flag != 0).then_some(state))
                };
                Ok(Transition {
                    event: self.event(at, 48)?,
                    to_state: at.i32(52)?,
                    from_nested: nested(Transition::FROM_NESTED, 56)?,
                    to_nested: nested(Transition::TO_NESTED, 60)?,
                    condition: self.condition(at)?,
                    effect: self.effect(at)?,
                    priority: at.i16(64)?,
                    flags,
                })
            })
            .collect()
    }

    fn condition(&self, at: Reader) -> Result<Option<String>> {
        let Some(condition) = at.ptr(40)? else {
            return Ok(None);
        };
        let class = self.class(condition)?;
        ensure!(
            matches!(class, "hkbExpressionCondition" | "hkbStringCondition"),
            "a condition of the unknown kind {class}"
        );
        self.packfile.reader(condition).string(16)
    }

    fn effect(&self, at: Reader) -> Result<Option<Effect>> {
        let Some(effect) = at.ptr(32)? else {
            return Ok(None);
        };
        let class = self.class(effect)?;
        ensure!(
            class == "hkbBlendingTransitionEffect",
            "a transition of the unknown kind {class}"
        );
        let at = self.packfile.reader(effect);
        Ok(Some(Effect {
            name: at.string(56)?.unwrap_or_default(),
            bindings: self.bindings(at)?,
            duration: at.f32(80)?,
            start_fraction: at.f32(84)?,
            flags: at.u16(88)?,
        }))
    }

    fn clip(&self, at: Reader) -> Result<Clip> {
        let triggers = self
            .list(at, 80, 32)?
            .into_iter()
            .filter_map(|trigger| {
                let read = || {
                    let Some(notice) = self.notice(trigger.at(8)?)? else {
                        return Ok(None);
                    };
                    Ok(Some(Trigger {
                        time: trigger.f32(0)?,
                        from_end: trigger.i8(24)? != 0,
                        notice,
                    }))
                };
                read().transpose()
            })
            .collect::<Result<_>>()?;
        Ok(Clip {
            path: at.string(72)?.unwrap_or_default(),
            crop_start: at.f32(88)?,
            crop_end: at.f32(92)?,
            start_time: at.f32(96)?,
            speed: at.f32(100)?,
            duration: at.f32(104)?,
            mode: match at.i8(114)? {
                0 => Playback::Once,
                1 => Playback::Loop,
                2 => Playback::Controlled,
                3 => Playback::PingPong,
                other => return Err(eyre!("the unknown way {other} to play a clip")),
            },
            flags: at.i8(115)?.cast_unsigned(),
            triggers,
        })
    }

    /// One weight for each bone, or nothing for all bones alike.
    fn bone_weights(&self, at: Reader) -> Result<Vec<f32>> {
        let Some(bones) = at.ptr(56)? else {
            return Ok(Vec::new());
        };
        let bytes = self.packfile.reader(bones).array_bytes(48, 4)?;
        let weights = bytes.as_chunks::<4>().0.iter();
        Ok(weights.map(|weight| f32::from_le_bytes(*weight)).collect())
    }

    /// One pose for the body, and others that take over some of its bones. That is a blend whose
    /// first child has what the others leave over of each bone.
    fn bone_switch(&mut self, at: Reader) -> Result<Blend> {
        let child = |generator, bones, bindings| BlendChild {
            generator,
            weight: 1.0,
            motion_weight: 1.0,
            bones,
            bindings,
        };
        let mut children = vec![child(self.optional(at, 80)?, Vec::new(), Vec::new())];
        for taker in elements(self.packfile, at, 88, 8)? {
            let taker = self.packfile.reader(required(taker, 0, "bone switch")?);
            let (bones, bindings) = (self.bone_weights(taker)?, self.bindings(taker)?);
            // Without weights it takes no bone from the others.
            if bones.is_empty() && bindings.is_empty() {
                continue;
            }
            children.push(child(self.optional(taker, 48)?, bones, bindings));
        }
        let mut blend = Blend {
            parameter: 0.0,
            cycle: [0.0, 1.0],
            flags: Blend::SWITCH,
            master: None,
            children,
        };
        blend.share_out(0);
        Ok(blend)
    }

    fn blend(&mut self, at: Reader) -> Result<Blend> {
        let children = elements(self.packfile, at, 96, 8)?
            .map(|child| {
                let at = self.packfile.reader(required(child, 0, "child")?);
                Ok(BlendChild {
                    generator: self.optional(at, 48)?,
                    weight: at.f32(64)?,
                    motion_weight: at.f32(68)?,
                    bones: self.bone_weights(at)?,
                    bindings: self.bindings(at)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let master = u16::try_from(at.i16(88)?).ok();
        Ok(Blend {
            parameter: at.f32(76)?,
            cycle: [at.f32(80)?, at.f32(84)?],
            flags: at.u16(90)?,
            master,
            children,
        })
    }
}

/// An index into a list of the file; -1 stands for nothing.
fn index(number: i32, count: u32, what: &str) -> Result<Option<u32>> {
    if number == -1 {
        return Ok(None);
    }
    match u32::try_from(number) {
        Ok(index) if index < count => Ok(Some(index)),
        _ => Err(eyre!("{what} {number} is not one of the {count}")),
    }
}
