//! Runs a joined graph for one actor.
//!
//! The game sets variables (`Speed`, `Direction`) and sends events (`moveStart`). Each update walks
//! the active part of the graph from its root and answers which clips play at which moment, how
//! strongly each one counts, and which events the graph sent, such as a footstep.
//!
//! Not known from a source, and so an assumption: the order in which a state machine tries its
//! transitions (highest priority first, then the state's own before those from any state), that a
//! state which fades out follows no more transitions, and [`Part::SampleSpeed`], which passes the
//! speed on unchanged.

use crate::{
    behavior::{
        Binding, Blend, BlendChild, Clip, Effect, NodeId, Notice, Part, Playback, Source,
        StartState, StateMachine, Transition, Value,
    },
    formula::{Formula, Statement},
    graph::Graph,
};
use std::collections::{BTreeSet, HashMap, HashSet};

/// The graph refers to itself in places; no real path is this long.
const DEEPEST: u32 = 200;
/// How many states a machine may pass through in one update.
const MOST_TRANSITIONS: u32 = 4;

/// A graph with its formulas ready, shared by all actors that use it.
pub struct Rules {
    pub graph: Graph,
    conditions: HashMap<String, Formula>,
    statements: HashMap<NodeId, Vec<Ready>>,
    /// Where an event leads to in a machine that does not listen now: the state, by its place, that
    /// holds the machine with a [`Transition::FROM_ANYWHERE`], or that such a transition names.
    /// The first one whose condition holds counts.
    jumps: HashMap<(NodeId, u32), Vec<Jump>>,
    /// Formulas that do not parse. Their transitions never happen.
    pub refused: Vec<String>,
}

#[derive(Clone, PartialEq)]
struct Jump {
    state: usize,
    effect: Option<Effect>,
    condition: Option<String>,
}

enum Ready {
    Set(u32, Formula),
    Send(u32, Formula, i8),
}

impl Rules {
    pub fn new(graph: Graph) -> Self {
        let mut rules = Self {
            conditions: HashMap::new(),
            statements: HashMap::new(),
            jumps: HashMap::new(),
            refused: Vec::new(),
            graph,
        };
        let graph = &rules.graph;
        let variable = |name: &str| graph.variable(name);
        for (at, node) in graph.nodes.iter().enumerate() {
            match &node.part {
                Part::StateMachine(machine) => {
                    let own = machine.states.iter().flat_map(|state| &state.transitions);
                    for transition in machine.from_any.iter().chain(own) {
                        let Some(text) = &transition.condition else {
                            continue;
                        };
                        match Formula::parse(text, variable) {
                            Ok(formula) => {
                                rules.conditions.insert(text.clone(), formula);
                            }
                            Err(error) => rules.refused.push(format!("{error:#}")),
                        }
                    }
                }
                Part::Expressions(expressions) => {
                    let mut ready = Vec::new();
                    for expression in expressions {
                        let statement = match Statement::parse(&expression.text, variable) {
                            Ok(Statement::Set { variable, value }) => {
                                graph.variable(&variable).map(|at| Ready::Set(at, value))
                            }
                            Ok(Statement::Send { event, when }) => graph
                                .event(&event)
                                .map(|event| Ready::Send(event, when, expression.mode)),
                            Err(error) => {
                                rules.refused.push(format!("{error:#}"));
                                continue;
                            }
                        };
                        match statement {
                            Some(statement) => ready.push(statement),
                            None => rules
                                .refused
                                .push(format!("{:?} names nothing known", expression.text)),
                        }
                    }
                    rules.statements.insert(NodeId(at as u32), ready);
                }
                _ => {}
            }
        }
        rules.jumps = jumps(&rules.graph);
        rules
    }
}

fn jumps(graph: &Graph) -> HashMap<(NodeId, u32), Vec<Jump>> {
    let mut jumps: HashMap<_, Vec<Jump>> = HashMap::new();
    let machines: Vec<_> = (0..graph.nodes.len() as u32)
        .map(NodeId)
        .filter_map(|id| match &graph.node(id).part {
            Part::StateMachine(machine) => Some((id, machine)),
            _ => None,
        })
        .collect();
    for (id, machine) in &machines {
        for transition in &machine.from_any {
            let wanted =
                |state: &crate::behavior::State| state.id == transition.to_state && state.enabled;
            if transition.has(Transition::FROM_ANYWHERE)
                && !transition.has(Transition::DISABLED)
                && let Some(event) = transition.event
                && let Some(state) = machine.states.iter().position(wanted)
            {
                let conditional = !transition.has(Transition::NO_CONDITION);
                jumps.entry((*id, event)).or_default().push(Jump {
                    state,
                    effect: transition.effect.clone(),
                    condition: transition.condition.clone().filter(|_| conditional),
                });
            }
        }
    }
    // The machines directly below each state, whatever lies between.
    let below: Vec<_> = machines
        .iter()
        .flat_map(|(id, machine)| {
            machine.states.iter().enumerate().map(|(at, state)| {
                let mut found = Vec::new();
                let mut seen = BTreeSet::new();
                let mut open: Vec<_> = state.generator.into_iter().collect();
                while let Some(next) = open.pop() {
                    let part = &graph.node(next).part;
                    if !seen.insert(next) {
                        continue;
                    }
                    match part {
                        Part::StateMachine(_) => found.push(next),
                        part => open.extend(part.generators().into_iter().rev()),
                    }
                }
                (*id, at, state.enabled, found)
            })
        })
        .collect();
    let mut events: HashMap<NodeId, BTreeSet<u32>> = HashMap::new();
    for (id, event) in jumps.keys() {
        events.entry(*id).or_default().insert(*event);
    }
    // A machine that listens itself does not ask those below it.
    let own: HashSet<_> = jumps.keys().copied().collect();
    // Each round carries the events one machine further up.
    loop {
        let mut more = false;
        for (id, state, enabled, machines) in &below {
            for inner in machines.iter().filter(|_| *enabled) {
                for event in events.get(inner).cloned().unwrap_or_default() {
                    if own.contains(&(*id, event)) {
                        continue;
                    }
                    for jump in jumps[&(*inner, event)].clone() {
                        let jump = Jump {
                            state: *state,
                            ..jump
                        };
                        let known = jumps.entry((*id, event)).or_default();
                        if !known.contains(&jump) {
                            known.push(jump);
                            events.entry(*id).or_default().insert(event);
                            more = true;
                        }
                    }
                }
            }
        }
        if !more {
            return jumps;
        }
    }
}

/// A clip that counts towards the pose.
#[derive(Debug, Clone, PartialEq)]
pub struct Playing {
    pub node: NodeId,
    /// Seconds from the start of the clip's file, with the part that is cut off.
    pub time: f32,
    pub weight: f32,
    /// Blend children on the way here that count differently from bone to bone. `weight` leaves
    /// them out.
    pub masks: Vec<(NodeId, u16)>,
}

/// The part that one child of a blend has in each bone. All children of a blend have 1 together.
#[derive(Debug, Clone, PartialEq)]
pub struct Share {
    pub bones: Vec<f32>,
    /// For the bones after the last one that has a number.
    pub rest: f32,
}

impl Share {
    pub fn of(&self, bone: usize) -> f32 {
        self.bones.get(bone).copied().unwrap_or(self.rest)
    }
}

#[derive(Debug, Default)]
pub struct Update {
    pub clips: Vec<Playing>,
    /// What the children of a blend count for on each bone, for those in [`Playing::masks`].
    pub shares: HashMap<(NodeId, u16), Share>,
    pub sent: Vec<Notice>,
}

/// The state of one actor.
#[derive(Default)]
pub struct Player {
    values: Vec<f32>,
    /// What the character has for each property.
    numbers: Vec<Option<f32>>,
    waiting: Vec<u32>,
    machines: HashMap<NodeId, Machine>,
    /// Seconds into a clip, or the part of the cycle of a synced blend.
    times: HashMap<NodeId, f32>,
    /// How far each clip is, from 0 to 1.
    phases: HashMap<NodeId, f32>,
    /// Whether a [`Part::ModifyBetween`] runs.
    switched: HashMap<NodeId, bool>,
    /// What an event's condition was in the last update.
    truths: HashMap<(NodeId, usize), bool>,
    /// The state that a transition wants in a machine that is about to start.
    wanted: HashMap<NodeId, i32>,
    /// The last update that reached each node.
    reached: HashMap<NodeId, u64>,
    update: u64,
    tag: Option<(i32, i32)>,
    /// Kinds of parts that the graph wanted to run and that nothing runs yet.
    pub skipped: BTreeSet<String>,
}

struct Machine {
    state: usize,
    fade: Option<Fade>,
}

struct Fade {
    from: usize,
    passed: f32,
    duration: f32,
}

/// Several layers of the body can use the same node; only the first one moves it on in time.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Visit {
    Starts,
    GoesOn,
    Again,
}

#[derive(Clone, Copy)]
enum Clock {
    Seconds(f32),
    /// The same part of the cycle for all clips below a synced blend, before and after the step.
    Cycle(f32, f32),
}

/// How the walk got to a node.
#[derive(Clone)]
struct Way {
    weight: f32,
    clock: Clock,
    seconds: f32,
    depth: u32,
    /// Not below a state that fades out.
    live: bool,
    masks: Vec<(NodeId, u16)>,
    /// The parameter for the next blend, from a [`Part::CyclicBlend`].
    parameter: Option<f32>,
    /// The part of its cycle at which the next clip starts, where a transition says so.
    phase: Option<Phase>,
}

/// Where a transition lets a clip start.
#[derive(Clone, Copy)]
enum Phase {
    /// At this part of it.
    At(f32),
    /// With the clip that fades out, if both repeat.
    With(f32),
}

impl Phase {
    fn start(self, repeats: bool) -> Option<f32> {
        match self {
            Self::At(part) => Some(part),
            Self::With(part) => repeats.then_some(part),
        }
    }
}

struct Walk<'a, L> {
    rules: &'a Rules,
    lengths: L,
    events: Vec<u32>,
    done: Update,
}

/// The number that a variable begins with.
fn start(value: Value) -> f32 {
    match value {
        Value::Bool(is) => f32::from(u8::from(is)),
        Value::Int(number) => number as f32,
        Value::Real(number) => number,
        Value::Quad(_) | Value::Pointer => 0.0,
    }
}

impl Player {
    pub fn new(rules: &Rules) -> Self {
        let variables = rules.graph.variables.iter();
        Self {
            values: variables.map(|variable| start(variable.start)).collect(),
            numbers: rules.graph.numbers.clone(),
            ..Self::default()
        }
    }

    pub fn value(&self, variable: u32) -> f32 {
        self.values[variable as usize]
    }

    pub fn set(&mut self, variable: u32, value: f32) {
        self.values[variable as usize] = value;
    }

    /// The graph sees the event at the next update.
    pub fn send(&mut self, event: u32) {
        self.waiting.push(event);
    }

    /// Whether an event waits for the next update.
    pub fn has_news(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// The name of the state that a machine is in, for tests and tools.
    pub fn state<'a>(&self, rules: &'a Rules, machine: &str) -> Option<&'a str> {
        self.machines.iter().find_map(|(id, active)| {
            let node = rules.graph.node(*id);
            match &node.part {
                Part::StateMachine(states) if node.name == machine => {
                    Some(states.states[active.state].name.as_str())
                }
                _ => None,
            }
        })
    }

    /// `lengths` gives the seconds of a clip by its path; a clip without a length does not play.
    pub fn update(
        &mut self,
        rules: &Rules,
        seconds: f32,
        lengths: impl Fn(&str) -> Option<f32>,
    ) -> Update {
        self.update += 1;
        self.tag = None;
        let mut walk = Walk {
            rules,
            lengths,
            events: std::mem::take(&mut self.waiting),
            done: Update::default(),
        };
        let way = Way {
            weight: 1.0,
            clock: Clock::Seconds(seconds),
            seconds,
            depth: 0,
            live: true,
            masks: Vec::new(),
            parameter: None,
            phase: None,
        };
        self.generate(&mut walk, rules.graph.root, way);
        self.leave_unreached(&mut walk);
        if let Some(variable) = rules.graph.variable("iState") {
            let usual = start(rules.graph.variables[variable as usize].start);
            let state = self.tag.map_or(usual, |(_, state)| state as f32);
            self.set(variable, state);
        }
        // What the graph sends reaches the graph too, one update later.
        self.waiting
            .extend(walk.done.sent.iter().map(|notice| notice.event));
        walk.done
    }

    fn visit(&mut self, id: NodeId) -> Visit {
        match self.reached.insert(id, self.update) {
            Some(before) if before == self.update => Visit::Again,
            Some(before) if before + 1 == self.update => Visit::GoesOn,
            _ => Visit::Starts,
        }
    }

    fn leave_unreached<L>(&mut self, walk: &mut Walk<L>) {
        let gone: Vec<_> = self
            .reached
            .iter()
            .filter(|(_, last)| **last < self.update)
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.reached.remove(&id);
            self.times.remove(&id);
            self.switched.remove(&id);
            self.truths.retain(|(node, _), _| *node != id);
            let node = walk.rules.graph.node(id);
            match &node.part {
                Part::StateMachine(machine) => {
                    if let Some(active) = self.machines.remove(&id) {
                        let left = &machine.states[active.state].on_leave;
                        walk.done.sent.extend_from_slice(left);
                    }
                    self.tell(&node.bindings, "isActive", 0.0);
                }
                Part::TellActive { opposite } => self.tell_active(&node.bindings, opposite, false),
                _ => {}
            }
        }
    }

    fn tell(&mut self, bindings: &[Binding], field: &str, value: f32) {
        for binding in bindings {
            if let Source::Variable(at) = binding.source
                && binding.field == field
            {
                self.set(at, value);
            }
        }
    }

    fn tell_active(&mut self, bindings: &[Binding], opposite: &[bool; 5], active: bool) {
        for (at, opposite) in opposite.iter().enumerate() {
            let says = f32::from(u8::from(active != *opposite));
            self.tell(bindings, &format!("bIsActive{at}"), says);
        }
    }

    /// The value of a field: the bound variable's, or its own.
    fn field(&self, bindings: &[Binding], field: &str, own: f32) -> f32 {
        let bound = bindings.iter().find(|binding| binding.field == field);
        match bound.map(|binding| binding.source) {
            Some(Source::Variable(at)) => self.value(at),
            Some(Source::Bit(at, bit)) => {
                let bits = self.value(at) as i64;
                (bits >> bit.min(31) & 1) as f32
            }
            Some(Source::Property(at)) => {
                let number = self.numbers.get(at as usize).copied().flatten();
                number.unwrap_or(own)
            }
            None => own,
        }
    }

    fn generate<L: Fn(&str) -> Option<f32>>(&mut self, walk: &mut Walk<L>, id: NodeId, way: Way) {
        if way.depth > DEEPEST {
            self.skipped.insert("a graph without an end".into());
            return;
        }
        let way = Way {
            depth: way.depth + 1,
            ..way
        };
        let rules = walk.rules;
        let node = rules.graph.node(id);
        match &node.part {
            Part::StateMachine(machine) => {
                self.state_machine(walk, id, machine, &node.bindings, way);
            }
            Part::Clip(clip) => self.clip(walk, id, clip, &node.bindings, way),
            Part::Blend(blend) => self.blend(walk, id, blend, &node.bindings, way),
            Part::Select {
                generators,
                selected,
            } => {
                if let Some(chosen) = self.selected(generators, *selected, &node.bindings) {
                    self.generate(walk, chosen, way);
                }
            }
            Part::Modified {
                modifier,
                generator,
            } => {
                if let Some(modifier) = modifier
                    && way.live
                {
                    self.modify(walk, *modifier, way.depth);
                }
                self.generate(walk, *generator, way);
            }
            Part::TagState {
                generator,
                state,
                priority,
            } => {
                if way.live && self.tag.is_none_or(|(highest, _)| *priority > highest) {
                    self.tag = Some((*priority, *state));
                }
                self.generate(walk, *generator, way);
            }
            Part::CyclicBlend { generator, .. } => {
                let bound = node
                    .bindings
                    .iter()
                    .any(|binding| binding.field == "fBlendParameter");
                let parameter = bound.then(|| self.field(&node.bindings, "fBlendParameter", 0.0));
                self.generate(walk, *generator, Way { parameter, ..way });
            }
            Part::Unread(kind) => {
                self.skipped.insert(kind.clone());
            }
            Part::File(_)
            | Part::Modifiers(_)
            | Part::ModifyBetween { .. }
            | Part::Expressions(_)
            | Part::TellActive { .. }
            | Part::SampleSpeed => {
                self.skipped.insert(format!("{:?} as a pose", node.name));
            }
        }
    }

    fn selected(&self, generators: &[NodeId], own: i32, bindings: &[Binding]) -> Option<NodeId> {
        let at = self.field(bindings, "selectedGeneratorIndex", own as f32);
        generators.get(at.max(0.0) as usize).copied()
    }

    fn state_machine<L: Fn(&str) -> Option<f32>>(
        &mut self,
        walk: &mut Walk<L>,
        id: NodeId,
        machine: &StateMachine,
        bindings: &[Binding],
        way: Way,
    ) {
        let visit = self.visit(id);
        let mut phase = way.phase;
        if visit == Visit::Starts || !self.machines.contains_key(&id) {
            let wanted = self.wanted.contains_key(&id);
            let jump = self.jump(walk, id).filter(|_| way.live && !wanted);
            let first = match jump {
                Some(jump) => Some(jump.state),
                None => self.first_state(id, machine, bindings),
            };
            let Some(state) = first else {
                return;
            };
            self.machines.insert(id, Machine { state, fade: None });
            phase = phase.or_else(|| {
                let effect = jump.and_then(|jump| jump.effect.as_ref());
                effect.and_then(|effect| self.start_phase(walk.rules, effect, None))
            });
            walk.done
                .sent
                .extend_from_slice(&machine.states[state].on_enter);
        }
        for _ in 0..MOST_TRANSITIONS {
            let now = self.machines[&id].state;
            if !way.live || visit == Visit::Again {
                break;
            }
            let Some((transition, to)) = self.transition(walk, machine, now) else {
                // The state machine that listens may already run below this state.
                if let Some(jump) = self.jump(walk, id)
                    && jump.state != now
                    && !self.listens(walk, machine.states[now].generator)
                {
                    let sent = &mut walk.done.sent;
                    sent.extend_from_slice(&machine.states[now].on_leave);
                    sent.extend_from_slice(&machine.states[jump.state].on_enter);
                    let effect = jump.effect.as_ref();
                    let duration = self.fade_time(effect);
                    phase = effect.and_then(|effect| {
                        let old = machine.states[now].generator;
                        self.start_phase(walk.rules, effect, old)
                    });
                    let fade = (duration > 0.0).then_some(Fade {
                        from: now,
                        passed: 0.0,
                        duration,
                    });
                    let state = jump.state;
                    self.machines.insert(id, Machine { state, fade });
                }
                break;
            };
            let (from, target) = (&machine.states[now], &machine.states[to]);
            walk.done.sent.extend_from_slice(&from.on_leave);
            walk.done.sent.extend_from_slice(&target.on_enter);
            if let (Some(nested), Some(generator)) = (transition.to_nested, target.generator)
                && let Some(inner) = self.machine_below(walk.rules, generator, 0)
            {
                self.wanted.insert(inner, nested);
                // The machine may still run in the state that is left.
                self.reached.remove(&inner);
            }
            let effect = transition.effect.as_ref();
            let duration = self.fade_time(effect);
            phase = effect.and_then(|effect| self.start_phase(walk.rules, effect, from.generator));
            let fade = (duration > 0.0 && to != now).then_some(Fade {
                from: now,
                passed: 0.0,
                duration,
            });
            self.machines.insert(id, Machine { state: to, fade });
            // An event leads through one transition of a machine, a condition alone through more.
            if transition.event.is_some() {
                break;
            }
        }
        self.tell(bindings, "isActive", 1.0);
        let Some(active) = self.machines.get_mut(&id) else {
            return;
        };
        let state = active.state;
        let mut old = None;
        if let Some(fade) = &mut active.fade {
            if visit != Visit::Again {
                fade.passed += way.seconds;
            }
            if fade.passed < fade.duration {
                old = Some((fade.from, 1.0 - fade.passed / fade.duration));
            } else {
                active.fade = None;
            }
        }
        self.tell(bindings, "currentStateId", machine.states[state].id as f32);
        let new = 1.0 - old.map_or(0.0, |(_, weight)| weight);
        if let Some(generator) = machine.states[state].generator {
            let way = Way {
                weight: way.weight * new,
                phase,
                ..way.clone()
            };
            self.generate(walk, generator, way);
        }
        if let Some((from, weight)) = old
            && let Some(generator) = machine.states[from].generator
        {
            let way = Way {
                weight: way.weight * weight,
                live: false,
                phase: None,
                ..way
            };
            self.generate(walk, generator, way);
        }
    }

    fn jump<'a, L>(&self, walk: &Walk<'a, L>, id: NodeId) -> Option<&'a Jump> {
        let rules = walk.rules;
        let jumps = (walk.events.iter()).filter_map(|event| rules.jumps.get(&(id, *event)));
        let mut jumps = jumps.flatten();
        jumps.find(|jump| match &jump.condition {
            Some(text) => {
                let formula = rules.conditions.get(text);
                formula.is_some_and(|formula| formula.is_true(&|variable| self.value(variable)))
            }
            None => true,
        })
    }

    fn fade_time(&self, effect: Option<&Effect>) -> f32 {
        effect.map_or(0.0, |effect| {
            self.field(&effect.bindings, "duration", effect.duration)
        })
    }

    /// The part of its cycle at which a new state starts: where the `old` one is now, or a fixed one.
    fn start_phase(&self, rules: &Rules, effect: &Effect, old: Option<NodeId>) -> Option<Phase> {
        if effect.flags & Effect::SYNC != 0
            && let Some(old) = old
            && let Some(phase) = self.phase(rules, old, 0)
        {
            return Some(Phase::With(phase));
        }
        let start = self.field(
            &effect.bindings,
            "toGeneratorStartTimeFraction",
            effect.start_fraction,
        );
        (start > 0.0).then(|| Phase::At(start.min(1.0)))
    }

    /// How far a generator is in its cycle, from 0 to 1.
    fn phase(&self, rules: &Rules, id: NodeId, depth: u32) -> Option<f32> {
        if depth > DEEPEST {
            return None;
        }
        let node = rules.graph.node(id);
        let next = match &node.part {
            Part::Clip(clip) => {
                let repeats = clip.mode == Playback::Loop;
                return self.phases.get(&id).copied().filter(|_| repeats);
            }
            Part::Blend(blend) if blend.flags & Blend::SYNC != 0 => {
                return self.times.get(&id).copied();
            }
            // The child that counts most leads.
            Part::Blend(blend) => {
                let weights = self.blend_weights(blend, &node.bindings, None);
                let children = blend.children.iter().zip(weights);
                let (child, _) = children.max_by(|(_, a), (_, b)| a.total_cmp(b))?;
                child.generator?
            }
            Part::StateMachine(machine) => {
                machine.states[self.machines.get(&id)?.state].generator?
            }
            Part::Modified { generator, .. }
            | Part::TagState { generator, .. }
            | Part::CyclicBlend { generator, .. } => *generator,
            Part::Select {
                generators,
                selected,
            } => self.selected(generators, *selected, &node.bindings)?,
            _ => return None,
        };
        self.phase(rules, next, depth + 1)
    }

    /// Whether the next state machine below knows where to go itself.
    fn listens<L>(&self, walk: &Walk<L>, generator: Option<NodeId>) -> bool {
        generator
            .and_then(|generator| self.machine_below(walk.rules, generator, 0))
            .is_some_and(|inner| self.jump(walk, inner).is_some())
    }

    fn first_state(
        &mut self,
        id: NodeId,
        machine: &StateMachine,
        bindings: &[Binding],
    ) -> Option<usize> {
        let place = |id: i32| machine.states.iter().position(|state| state.id == id);
        if let Some(wanted) = self.wanted.remove(&id).and_then(place) {
            return Some(wanted);
        }
        let own = place(machine.start_state);
        match machine.start {
            StartState::Chosen => {
                let start = self.field(bindings, "startStateId", machine.start_state as f32);
                place(start as i32).or(own)
            }
            StartState::Synced => machine
                .sync_variable
                .and_then(|variable| place(self.value(variable) as i32))
                .or(own),
            // Spread by the update's number until the game hands in its own random numbers.
            StartState::Random if !machine.states.is_empty() => {
                let turn = self.update.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 33;
                Some(turn as usize % machine.states.len())
            }
            StartState::Random => None,
        }
        .or((!machine.states.is_empty()).then_some(0))
    }

    fn transition<'a, L>(
        &self,
        walk: &Walk<'a, L>,
        machine: &'a StateMachine,
        now: usize,
    ) -> Option<(&'a Transition, usize)> {
        let own = machine.states[now].transitions.iter();
        let mut best: Option<(&Transition, usize)> = None;
        for transition in own.chain(&machine.from_any) {
            let to = machine
                .states
                .iter()
                .position(|state| state.id == transition.to_state && state.enabled);
            let Some(to) = to else { continue };
            let higher = best.is_none_or(|(best, _)| transition.priority > best.priority);
            if higher && self.happens(walk, machine, now, transition, to) {
                best = Some((transition, to));
            }
        }
        best
    }

    fn happens<L>(
        &self,
        walk: &Walk<L>,
        machine: &StateMachine,
        now: usize,
        transition: &Transition,
        to: usize,
    ) -> bool {
        if transition.has(Transition::DISABLED)
            || (to == now && !transition.has(Transition::TO_ITSELF))
        {
            return false;
        }
        if let Some(event) = transition.event
            && !walk.events.contains(&event)
        {
            return false;
        }
        if let Some(nested) = transition.from_nested {
            let inner = machine.states[now]
                .generator
                .and_then(|generator| self.machine_below(walk.rules, generator, 0));
            let inner = inner.and_then(|inner| {
                let Part::StateMachine(states) = &walk.rules.graph.node(inner).part else {
                    return None;
                };
                Some(states.states[self.machines.get(&inner)?.state].id)
            });
            if inner != Some(nested) {
                return false;
            }
        }
        match &transition.condition {
            Some(text) if !transition.has(Transition::NO_CONDITION) => {
                let formula = walk.rules.conditions.get(text);
                formula.is_some_and(|formula| formula.is_true(&|variable| self.value(variable)))
            }
            // Without an event and without a condition nothing would ever hold it back.
            _ => transition.event.is_some(),
        }
    }

    /// The state machine that a state's generator leads to first.
    fn machine_below(&self, rules: &Rules, id: NodeId, depth: u32) -> Option<NodeId> {
        if depth > DEEPEST {
            return None;
        }
        let node = rules.graph.node(id);
        let next = match &node.part {
            Part::StateMachine(_) => return Some(id),
            Part::Modified { generator, .. }
            | Part::TagState { generator, .. }
            | Part::CyclicBlend { generator, .. } => *generator,
            Part::Select {
                generators,
                selected,
            } => self.selected(generators, *selected, &node.bindings)?,
            _ => return None,
        };
        self.machine_below(rules, next, depth + 1)
    }

    fn clip<L: Fn(&str) -> Option<f32>>(
        &mut self,
        walk: &mut Walk<L>,
        id: NodeId,
        clip: &Clip,
        bindings: &[Binding],
        way: Way,
    ) {
        let Some(whole) = (walk.lengths)(&clip.path) else {
            self.skipped.insert(format!("the clip {}", clip.path));
            return;
        };
        let length = whole - clip.crop_start - clip.crop_end;
        if length <= 0.0 {
            return;
        }
        // A clip that is still being read has not started.
        let visit = self.visit(id);
        if visit == Visit::Again
            && let Some(&time) = self.times.get(&id)
        {
            let time = match clip.mode {
                Playback::PingPong => time.min(2.0 * length - time),
                _ => time,
            };
            walk.play(id, clip.crop_start + time, way);
            return;
        }
        let (before, after) = match way.clock {
            Clock::Cycle(before, after) => (before * length, after * length),
            Clock::Seconds(seconds) => {
                let speed = self.clip_speed(clip, bindings, length);
                let start = self.field(bindings, "startTime", clip.start_time);
                let before = self.times.get(&id).filter(|_| visit != Visit::Starts);
                let phase = way
                    .phase
                    .and_then(|phase| phase.start(clip.mode == Playback::Loop));
                let before = phase.map(|phase| phase * length).or(before.copied());
                let before = before.unwrap_or(start);
                (before, before + seconds * speed)
            }
        };
        if way.live {
            let looped = clip.mode == Playback::Loop;
            for trigger in &clip.triggers {
                let time = if trigger.from_end {
                    length + trigger.time
                } else {
                    trigger.time - clip.crop_start
                };
                // The first step counts its own start, so that an event at zero is sent.
                let from_start = visit == Visit::Starts && time == before;
                let next = if looped && time < before {
                    time + length
                } else {
                    time
                };
                if from_start || (before < next && next <= after) {
                    walk.done.sent.push(trigger.notice.clone());
                }
            }
        }
        let time = match (clip.mode, way.clock) {
            (Playback::Loop, _) | (_, Clock::Cycle(..)) => after.rem_euclid(length),
            (Playback::PingPong, _) => {
                let there = after.rem_euclid(2.0 * length);
                self.times.insert(id, there);
                let time = there.min(2.0 * length - there);
                self.phases.insert(id, time / length);
                walk.play(id, clip.crop_start + time, way);
                return;
            }
            (Playback::Once | Playback::Controlled, _) => after.clamp(0.0, length),
        };
        self.times.insert(id, time);
        self.phases.insert(id, time / length);
        walk.play(id, clip.crop_start + time, way);
    }

    fn clip_speed(&self, clip: &Clip, bindings: &[Binding], length: f32) -> f32 {
        if clip.duration > 0.0 {
            return length / clip.duration;
        }
        self.field(bindings, "playbackSpeed", clip.speed)
    }

    fn blend<L: Fn(&str) -> Option<f32>>(
        &mut self,
        walk: &mut Walk<L>,
        id: NodeId,
        blend: &Blend,
        bindings: &[Binding],
        way: Way,
    ) {
        let visit = self.visit(id);
        let weights = self.blend_weights(blend, bindings, way.parameter);
        let mut clock = way.clock;
        if blend.flags & Blend::SYNC != 0
            && let Clock::Seconds(seconds) = way.clock
            && let Some(length) = self.children_length(walk, blend, &weights, way.depth)
        {
            let before = self.times.get(&id).filter(|_| visit != Visit::Starts);
            let start = way.phase.filter(|_| visit != Visit::Again);
            let start = start.and_then(|phase| phase.start(true));
            let before = start.or(before.copied()).unwrap_or(0.0);
            let seconds = if visit == Visit::Again { 0.0 } else { seconds };
            let after = before + seconds / length;
            self.times.insert(id, after.rem_euclid(1.0));
            clock = Clock::Cycle(before, after);
        }
        let masked = blend.children.iter().any(|child| !child.bones.is_empty());
        if masked {
            walk.share(id, blend, &weights);
        }
        for (at, (child, weight)) in blend.children.iter().zip(weights).enumerate() {
            let Some(generator) = child.generator else {
                continue;
            };
            if weight <= 0.0 {
                continue;
            }
            let mut masks = way.masks.clone();
            if masked {
                masks.push((id, at as u16));
            }
            let way = Way {
                weight: way.weight * if masked { 1.0 } else { weight },
                clock,
                masks,
                parameter: None,
                ..way
            };
            self.generate(walk, generator, way);
        }
    }

    /// The share of each child, together 1.
    fn blend_weights(&self, blend: &Blend, bindings: &[Binding], given: Option<f32>) -> Vec<f32> {
        let own = blend.children.iter();
        let own: Vec<f32> = own
            .map(|child| self.field(&child.bindings, "weight", child.weight))
            .collect();
        if blend.flags & Blend::PARAMETRIC == 0 {
            let sum: f32 = own.iter().sum();
            return own
                .iter()
                .map(|weight| if sum > 0.0 { weight / sum } else { 0.0 })
                .collect();
        }
        let parameter =
            given.unwrap_or_else(|| self.field(bindings, "blendParameter", blend.parameter));
        parametric(
            &own,
            parameter,
            (blend.flags & Blend::CYCLIC != 0).then_some(blend.cycle),
        )
    }

    fn children_length<L: Fn(&str) -> Option<f32>>(
        &self,
        walk: &Walk<L>,
        blend: &Blend,
        weights: &[f32],
        depth: u32,
    ) -> Option<f32> {
        let mut sum = 0.0;
        let mut share = 0.0;
        for (child, weight) in blend.children.iter().zip(weights) {
            if *weight > 0.0
                && let Some(generator) = child.generator
                && let Some(length) = self.cycle_length(walk, generator, depth + 1)
            {
                sum += length * weight;
                share += weight;
            }
        }
        (sum > 0.0).then(|| sum / share)
    }

    /// Seconds of one cycle of what a generator plays now.
    fn cycle_length<L: Fn(&str) -> Option<f32>>(
        &self,
        walk: &Walk<L>,
        id: NodeId,
        depth: u32,
    ) -> Option<f32> {
        if depth > DEEPEST {
            return None;
        }
        let node = walk.rules.graph.node(id);
        let next = match &node.part {
            Part::Clip(clip) => {
                let length = (walk.lengths)(&clip.path)? - clip.crop_start - clip.crop_end;
                let speed = self.clip_speed(clip, &node.bindings, length).abs();
                return (length > 0.0 && speed > 0.0).then(|| length / speed);
            }
            Part::Blend(blend) => {
                let weights = self.blend_weights(blend, &node.bindings, None);
                return self.children_length(walk, blend, &weights, depth);
            }
            Part::StateMachine(machine) => {
                let place = |id| machine.states.iter().position(|state| state.id == id);
                let active = self.machines.get(&id).map(|active| active.state);
                machine.states[active.or_else(|| place(machine.start_state))?].generator?
            }
            Part::Modified { generator, .. }
            | Part::TagState { generator, .. }
            | Part::CyclicBlend { generator, .. } => *generator,
            Part::Select {
                generators,
                selected,
            } => self.selected(generators, *selected, &node.bindings)?,
            _ => return None,
        };
        self.cycle_length(walk, next, depth + 1)
    }

    fn modify<L>(&mut self, walk: &mut Walk<L>, id: NodeId, depth: u32) {
        let node = walk.rules.graph.node(id);
        let own = f32::from(u8::from(node.enabled));
        if depth > DEEPEST || self.field(&node.bindings, "enable", own) == 0.0 {
            return;
        }
        let visit = self.visit(id);
        if visit == Visit::Again {
            return;
        }
        let starts = visit == Visit::Starts;
        match &node.part {
            Part::Modifiers(modifiers) => {
                for modifier in modifiers {
                    self.modify(walk, *modifier, depth + 1);
                }
            }
            Part::ModifyBetween {
                modifier,
                on,
                off,
                starts_active,
            } => {
                let mut runs = match self.switched.get(&id) {
                    Some(runs) if !starts => *runs,
                    _ => *starts_active,
                };
                let sent = |event: &Option<u32>| event.is_some_and(|at| walk.events.contains(&at));
                if sent(on) {
                    runs = true;
                } else if sent(off) {
                    runs = false;
                }
                self.switched.insert(id, runs);
                if runs {
                    self.modify(walk, *modifier, depth + 1);
                }
            }
            Part::Expressions(_) => {
                for (at, statement) in walk.rules.statements[&id].iter().enumerate() {
                    match statement {
                        Ready::Set(variable, formula) => {
                            let value = formula.value(&|variable| self.value(variable));
                            self.set(*variable, value);
                        }
                        Ready::Send(event, formula, mode) => {
                            let is = formula.is_true(&|variable| self.value(variable));
                            let before = self.truths.get(&(id, at)).copied();
                            let before = before.filter(|_| !starts);
                            let sends = match mode {
                                // Once, for as long as the modifier stays active.
                                0 => is && before != Some(true),
                                1 => is,
                                2 => is && before != Some(true),
                                _ => is || before == Some(true),
                            };
                            let kept = if *mode == 2 {
                                is
                            } else {
                                is || before == Some(true)
                            };
                            self.truths.insert((id, at), kept);
                            if sends {
                                walk.done.sent.push(Notice {
                                    event: *event,
                                    payload: None,
                                });
                            }
                        }
                    }
                }
            }
            Part::TellActive { opposite } => self.tell_active(&node.bindings, opposite, true),
            Part::SampleSpeed => {
                let speed = self.field(&node.bindings, "goalSpeed", 0.0);
                self.tell(&node.bindings, "speedOut", speed);
            }
            Part::Unread(kind) => {
                self.skipped.insert(kind.clone());
            }
            _ => {
                self.skipped
                    .insert(format!("{:?} as a modifier", node.name));
            }
        }
    }
}

impl<L> Walk<'_, L> {
    /// Brings the weights of each bone to 1 within the blend. Otherwise a bone that few children
    /// move would count less than the others in a fade around the blend.
    fn share(&mut self, id: NodeId, blend: &Blend, weights: &[f32]) {
        let children = || blend.children.iter().zip(weights);
        let bones = children().map(|(child, _)| child.bones.len()).max();
        let mut sums = vec![0.0; bones.unwrap_or(0)];
        let own = |child: &BlendChild, bone: usize| child.bones.get(bone).copied().unwrap_or(1.0);
        for (child, weight) in children().filter(|(child, _)| child.generator.is_some()) {
            for (bone, sum) in sums.iter_mut().enumerate() {
                *sum += weight * own(child, bone);
            }
        }
        for (at, (child, weight)) in children().enumerate().filter(|(_, (_, w))| **w > 0.0) {
            let bones = sums.iter().enumerate().map(|(bone, sum)| {
                let weight = weight * own(child, bone);
                if *sum > 0.0 { weight / sum } else { 0.0 }
            });
            let share = Share {
                bones: bones.collect(),
                rest: *weight,
            };
            self.done.shares.insert((id, at as u16), share);
        }
    }

    fn play(&mut self, node: NodeId, time: f32, way: Way) {
        self.done.clips.push(Playing {
            node,
            time,
            weight: way.weight,
            masks: way.masks,
        });
    }
}

/// The two children around the parameter share it by their distance. On a cycle the last child and
/// the first are neighbours too.
fn parametric(places: &[f32], parameter: f32, cycle: Option<[f32; 2]>) -> Vec<f32> {
    let mut weights = vec![0.0; places.len()];
    let mut order: Vec<usize> = (0..places.len()).collect();
    order.sort_by(|a, b| places[*a].total_cmp(&places[*b]));
    let (Some(&first), Some(&last)) = (order.first(), order.last()) else {
        return weights;
    };
    let span = cycle.map_or(0.0, |[from, to]| to - from);
    let parameter = match cycle {
        Some([from, _]) if span > 0.0 => from + (parameter - from).rem_euclid(span),
        _ => parameter,
    };
    let below = order.iter().rev().find(|at| places[**at] <= parameter);
    let above = order.iter().find(|at| places[**at] > parameter);
    let (below, above, gap, into) = match (below, above) {
        (Some(&below), Some(&above)) => {
            let gap = places[above] - places[below];
            (below, above, gap, parameter - places[below])
        }
        (Some(&below), None) if span > 0.0 => {
            let gap = places[first] + span - places[below];
            (below, first, gap, parameter - places[below])
        }
        (None, Some(&above)) if span > 0.0 => {
            let gap = places[above] + span - places[last];
            (last, above, gap, parameter + span - places[last])
        }
        (Some(&only), None) | (None, Some(&only)) => (only, only, 0.0, 0.0),
        (None, None) => return weights,
    };
    let share = if gap > 0.0 { into / gap } else { 0.0 };
    weights[below] += 1.0 - share;
    weights[above] += share;
    weights
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::behavior::{BlendChild, Node, State};

    const WALK: u32 = 0;
    const SIT: u32 = 1;
    const SAT: u32 = 2;
    const STEP: u32 = 3;

    fn state(id: i32, generator: u32, transitions: Vec<Transition>) -> State {
        State {
            name: format!("state {id}"),
            id,
            probability: 1.0,
            enabled: true,
            generator: Some(NodeId(generator)),
            on_enter: Vec::new(),
            on_leave: Vec::new(),
            transitions,
        }
    }

    fn to(state: i32, event: u32, seconds: f32) -> Transition {
        Transition {
            event: Some(event),
            to_state: state,
            to_nested: None,
            from_nested: None,
            condition: None,
            effect: Some(Effect {
                name: String::new(),
                bindings: Vec::new(),
                duration: seconds,
                start_fraction: 0.0,
                flags: 0,
            }),
            priority: 0,
            flags: Transition::NO_CONDITION,
        }
    }

    fn machine(name: &str, from_any: Vec<Transition>, states: Vec<State>) -> Node {
        part(
            name,
            Part::StateMachine(StateMachine {
                start_state: states[0].id,
                start: StartState::Chosen,
                returns_to_previous: None,
                random_transition: None,
                next_higher: None,
                next_lower: None,
                sync_variable: None,
                states,
                from_any,
            }),
        )
    }

    fn part(name: &str, part: Part) -> Node {
        Node {
            name: name.into(),
            bindings: Vec::new(),
            enabled: true,
            part,
        }
    }

    fn clip(name: &str, triggers: Vec<crate::behavior::Trigger>) -> Node {
        part(
            name,
            Part::Clip(Clip {
                path: name.into(),
                crop_start: 0.0,
                crop_end: 0.0,
                start_time: 0.0,
                speed: 1.0,
                duration: 0.0,
                mode: Playback::Loop,
                flags: 0,
                triggers,
            }),
        )
    }

    /// Someone who stands, walks, and sits in a machine of its own below the third state.
    fn rules() -> Rules {
        let step = crate::behavior::Trigger {
            time: 0.5,
            from_end: false,
            notice: Notice {
                event: STEP,
                payload: None,
            },
        };
        let instantly = Transition {
            flags: Transition::NO_CONDITION | Transition::FROM_ANYWHERE,
            ..to(1, SAT, 0.0)
        };
        let nodes = vec![
            machine(
                "body",
                vec![to(2, SIT, 0.0)],
                vec![
                    state(0, 1, vec![to(1, WALK, 1.0)]),
                    state(1, 2, Vec::new()),
                    state(2, 3, Vec::new()),
                ],
            ),
            clip("stand", Vec::new()),
            clip("walk", vec![step]),
            machine(
                "chair",
                vec![instantly],
                vec![state(0, 4, Vec::new()), state(1, 5, Vec::new())],
            ),
            clip("sit down", Vec::new()),
            clip("seated", Vec::new()),
        ];
        Rules::new(Graph {
            root: NodeId(0),
            nodes,
            events: ["walk", "sit", "sat", "step"].map(String::from).to_vec(),
            variables: Vec::new(),
            properties: Vec::new(),
            numbers: Vec::new(),
        })
    }

    fn step(player: &mut Player, rules: &Rules) -> (Vec<(String, f32, f32)>, usize) {
        let update = player.update(rules, 0.25, |_| Some(1.0));
        let clips = update.clips.iter();
        let clips = clips.map(|clip| {
            let name = rules.graph.node(clip.node).name.clone();
            (name, clip.time, clip.weight)
        });
        (clips.collect(), update.sent.len())
    }

    #[test]
    fn an_event_fades_one_clip_into_the_next() {
        let rules = rules();
        let mut player = Player::new(&rules);
        assert_eq!(step(&mut player, &rules).0, [("stand".into(), 0.25, 1.0)]);
        player.send(WALK);
        let (clips, _) = step(&mut player, &rules);
        assert_eq!(
            clips,
            [("walk".into(), 0.25, 0.25), ("stand".into(), 0.5, 0.75)]
        );
        // The step sounds once in each round of the clip.
        let sent: Vec<_> = (0..8).map(|_| step(&mut player, &rules).1).collect();
        assert_eq!(sent, [1, 0, 0, 0, 1, 0, 0, 0]);
        assert_eq!(step(&mut player, &rules).0, [("walk".into(), 0.5, 1.0)]);
    }

    #[test]
    fn an_event_can_lead_into_a_machine_that_does_not_run() {
        let rules = rules();
        let mut player = Player::new(&rules);
        step(&mut player, &rules);
        player.send(SIT);
        assert_eq!(step(&mut player, &rules).0[0].0, "sit down");
        for before in [None, Some(WALK), Some(SIT)] {
            let mut player = Player::new(&rules);
            step(&mut player, &rules);
            if let Some(before) = before {
                player.send(before);
                step(&mut player, &rules);
            }
            player.send(SAT);
            assert_eq!(step(&mut player, &rules).0[0].0, "seated", "{before:?}");
        }
        let mut player = Player::new(&rules);
        player.send(SAT);
        assert_eq!(step(&mut player, &rules).0[0].0, "seated", "at once");
    }

    #[test]
    fn the_first_jump_whose_condition_holds_is_taken() {
        let mut graph = rules().graph;
        graph.variables.push(crate::behavior::Variable {
            name: "Broken".into(),
            start: Value::Bool(false),
        });
        let Part::StateMachine(chair) = &mut graph.nodes[3].part else {
            panic!()
        };
        let never = Transition {
            condition: Some("Broken == 1".into()),
            flags: Transition::FROM_ANYWHERE,
            ..to(0, SAT, 0.0)
        };
        chair.from_any.insert(0, never);
        let rules = Rules::new(graph);
        let mut player = Player::new(&rules);
        step(&mut player, &rules);
        player.send(SAT);
        assert_eq!(step(&mut player, &rules).0[0].0, "seated");
    }

    #[test]
    fn a_transition_says_where_the_new_clip_starts() {
        for (start_fraction, flags, expected) in
            [(0.0, 0, 0.25), (0.5, 0, 0.75), (0.5, Effect::SYNC, 0.5)]
        {
            let mut graph = rules().graph;
            let Part::StateMachine(body) = &mut graph.nodes[0].part else {
                panic!()
            };
            let effect = body.states[0].transitions[0].effect.as_mut().unwrap();
            (effect.start_fraction, effect.flags) = (start_fraction, flags);
            let rules = Rules::new(graph);
            let mut player = Player::new(&rules);
            step(&mut player, &rules);
            player.send(WALK);
            let (clips, _) = step(&mut player, &rules);
            assert_eq!(clips[0], ("walk".into(), expected, 0.25));
            let (clips, _) = step(&mut player, &rules);
            assert_eq!(clips[0].1, (expected + 0.25) % 1.0, "it goes on from there");
        }
    }

    #[test]
    fn a_clip_starts_when_it_is_read() {
        let rules = Rules::new(Graph {
            root: NodeId(0),
            nodes: vec![clip(
                "late",
                vec![crate::behavior::Trigger {
                    time: 0.0,
                    from_end: false,
                    notice: Notice {
                        event: 0,
                        payload: None,
                    },
                }],
            )],
            events: vec!["start".into()],
            variables: Vec::new(),
            properties: Vec::new(),
            numbers: Vec::new(),
        });
        let mut player = Player::new(&rules);
        assert!(player.update(&rules, 0.25, |_| None).sent.is_empty());
        assert_eq!(player.update(&rules, 0.25, |_| Some(1.0)).sent.len(), 1);
    }

    fn blend(flags: u16, children: &[(u32, &[f32])]) -> Node {
        let child = |&(node, bones): &(u32, &[f32])| BlendChild {
            generator: Some(NodeId(node)),
            weight: 1.0,
            motion_weight: 1.0,
            bones: bones.to_vec(),
            bindings: Vec::new(),
        };
        part(
            "blend",
            Part::Blend(Blend {
                parameter: 0.0,
                cycle: [0.0, 1.0],
                flags,
                master: None,
                children: children.iter().map(child).collect(),
            }),
        )
    }

    #[test]
    fn a_clip_has_one_time_in_an_update() {
        let rules = Rules::new(Graph {
            root: NodeId(0),
            nodes: vec![
                blend(0, &[(2, &[]), (1, &[])]),
                blend(Blend::SYNC, &[(2, &[]), (3, &[])]),
                clip("short", Vec::new()),
                clip("long", Vec::new()),
            ],
            events: Vec::new(),
            variables: Vec::new(),
            properties: Vec::new(),
            numbers: Vec::new(),
        });
        let mut player = Player::new(&rules);
        let length = |path: &str| Some(if path == "long" { 3.0 } else { 1.0 });
        let update = player.update(&rules, 0.25, length);
        let clips = update.clips.iter().filter(|clip| clip.node == NodeId(2));
        let times: Vec<_> = clips.map(|clip| clip.time).collect();
        assert_eq!(times, [0.25, 0.25]);
    }

    #[test]
    fn parts_of_the_body_count_in_full() {
        let rules = Rules::new(Graph {
            root: NodeId(0),
            nodes: vec![
                blend(0, &[(1, &[1.0, 0.0]), (2, &[0.0, 1.0])]),
                clip("legs", Vec::new()),
                clip("arms", Vec::new()),
            ],
            events: Vec::new(),
            variables: Vec::new(),
            properties: Vec::new(),
            numbers: Vec::new(),
        });
        let update = Player::new(&rules).update(&rules, 0.25, |_| Some(1.0));
        for (bone, expected) in [(0, [1.0, 0.0]), (1, [0.0, 1.0]), (2, [0.5, 0.5])] {
            let shares = update.clips.iter().map(|clip| {
                assert_eq!(clip.weight, 1.0);
                update.shares[&clip.masks[0]].of(bone)
            });
            assert_eq!(shares.collect::<Vec<_>>(), expected);
        }
    }

    #[test]
    fn neighbours_share_the_parameter() {
        let places = [0.0, 100.0, 300.0];
        assert_eq!(parametric(&places, -5.0, None), [1.0, 0.0, 0.0]);
        assert_eq!(parametric(&places, 100.0, None), [0.0, 1.0, 0.0]);
        assert_eq!(parametric(&places, 150.0, None), [0.0, 0.75, 0.25]);
        assert_eq!(parametric(&places, 900.0, None), [0.0, 0.0, 1.0]);
        assert!(parametric(&[], 1.0, None).is_empty());
    }

    #[test]
    fn a_cycle_joins_its_ends() {
        let places = [0.0, 0.25, 0.5, 0.75];
        let cycle = Some([0.0, 1.0]);
        assert_eq!(parametric(&places, 0.875, cycle), [0.5, 0.0, 0.0, 0.5]);
        assert_eq!(parametric(&places, 1.0, cycle), [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(parametric(&places, -0.25, cycle), [0.0, 0.0, 0.0, 1.0]);
    }
}
