//! Story Manager traversal (Creation Kit wiki 23167, 23320).
use super::story::word;
use super::*;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Message)]
pub struct StoryEvent {
    pub kind: [u8; 4],
    pub members: HashMap<u16, StoryMember>,
}

impl StoryEvent {
    pub fn new(kind: [u8; 4]) -> Self {
        Self {
            kind,
            members: HashMap::new(),
        }
    }

    pub fn member(mut self, slot: [u8; 2], value: StoryMember) -> Self {
        self.members.insert(u16::from_le_bytes(slot), value);
        self
    }

    pub fn reference(self, slot: [u8; 2], id: u32) -> Self {
        self.member(slot, StoryMember::Reference(FormId(id)))
    }

    pub fn form(self, slot: [u8; 2], id: u32) -> Self {
        self.member(slot, StoryMember::Form(FormId(id)))
    }

    pub fn location(self, id: Option<u32>) -> Self {
        match id {
            Some(id) => self.form(*b"L1", id),
            None => self,
        }
    }

    pub fn change_location(old: Option<u32>, new: u32) -> Self {
        Self::new(*b"CLOC")
            .reference(*b"R1", PLAYER_REFERENCE)
            .location(old)
            .form(*b"L2", new)
    }

    pub fn hello(first: u32, second: u32, location: Option<u32>) -> Self {
        Self::new(*b"AHEL")
            .reference(*b"R1", first)
            .reference(*b"R2", second)
            .location(location)
    }
    pub fn kill(victim: u32, killer: u32, location: Option<u32>, crime: i32, rank: i8) -> Self {
        Self::new(*b"KILL")
            .reference(*b"R1", victim)
            .reference(*b"R2", killer)
            .location(location)
            .member(*b"V1", StoryMember::Number(single(f64::from(crime))))
            .member(*b"V2", StoryMember::Number(f32::from(rank)))
    }
    pub fn discovery(actor: u32, body: u32, location: Option<u32>) -> Self {
        Self::new(*b"DEAD")
            .reference(*b"R1", actor)
            .reference(*b"R2", body)
            .location(location)
    }
    pub fn assault(victim: u32, attacker: u32, location: Option<u32>, crime: bool) -> Self {
        Self::new(*b"ASSU")
            .reference(*b"R1", victim)
            .reference(*b"R2", attacker)
            .location(location)
            .member(*b"V1", StoryMember::Number(f32::from(u8::from(crime))))
    }
    pub fn arrest(guard: u32, criminal: u32, location: Option<u32>, crime: i32) -> Self {
        Self::new(*b"ARRT")
            .reference(*b"R1", guard)
            .reference(*b"R2", criminal)
            .location(location)
            .member(*b"V1", StoryMember::Number(single(f64::from(crime))))
    }
    pub fn craft(bench: u32, location: Option<u32>, item: u32) -> Self {
        Self::new(*b"CRFT")
            .reference(*b"R1", bench)
            .location(location)
            .form(*b"O1", item)
    }
    pub fn cast(actor: u32, target: u32, location: Option<u32>, spell: u32) -> Self {
        Self::new(*b"CAST")
            .reference(*b"R1", actor)
            .reference(*b"R2", target)
            .location(location)
            .form(*b"F1", spell)
    }
    pub fn dialogue(first: u32, second: u32, location: Option<u32>) -> Self {
        Self::new(*b"ADIA")
            .reference(*b"R1", first)
            .reference(*b"R2", second)
            .location(location)
    }

    pub fn relationship(first: u32, second: u32, old: i8, new: i8) -> Self {
        Self::new(*b"CHRR")
            .reference(*b"R1", first)
            .reference(*b"R2", second)
            .member(*b"V1", StoryMember::Number(f32::from(old)))
            .member(*b"V2", StoryMember::Number(f32::from(new)))
    }
}

#[derive(Default)]
pub(crate) struct StoryTree {
    roots: HashMap<u32, u32>,
    nodes: HashMap<u32, Node>,
}

#[derive(Default)]
struct Node {
    flags: u32,
    cap: u32,
    limit: u32,
    children: Vec<u32>,
    /// The quests with their reset hours.
    entries: Vec<(u32, f32)>,
}

/// When each quest last started from each quest node, in game hours. The hour is `None` without a
/// clock.
#[derive(Clone, Default, Debug)]
pub struct StoryHistory(HashMap<(u32, u32), Option<f64>>);

/// The quests do not start a second time before all of them had their turn.
const ALL_BEFORE_REPEATING: u32 = 1 << 16;
/// The nodes after this one get the event too.
const SHARES_EVENT: u32 = 2 << 16;
/// The stored reset time is 24 times the hours: 576 for a day.
const RESET_SCALE: f32 = 24.0;

#[derive(Default)]
pub struct StorySchedule(Vec<Batch>);
struct Batch {
    node: u32,
    flags: u32,
    limit: u32,
    entries: Vec<Entry>,
    caps: Vec<(u32, Rc<BTreeSet<u32>>)>,
}
struct Entry {
    quest: u32,
    /// The hours before the quest can start again. 0 is no limit.
    hours: f32,
    /// Whether the quest runs only once. `None` when its record cannot be read.
    once: Option<bool>,
}

impl Entry {
    /// Whether the hours since the last start are over. Without a clock they are not.
    fn has_reset(&self, last: Option<f64>, now: Option<f64>) -> bool {
        now.zip(last)
            .is_some_and(|(now, last)| now - last >= f64::from(self.hours))
    }

    /// Whether an earlier start from this node leaves the quest free to start again.
    fn may_repeat(&self, last: Option<f64>, now: Option<f64>) -> bool {
        // "Run once" only counts without a reset time.
        if self.hours > 0.0 {
            self.has_reset(last, now)
        } else {
            self.once == Some(false)
        }
    }
}

impl StorySchedule {
    pub fn run(
        &self,
        event: &StoryEvent,
        history: &mut StoryHistory,
        now: Option<f64>,
        running: impl Fn(u32) -> bool,
        mut start: impl FnMut(&StoryDispatch) -> bool,
    ) -> usize {
        let mut total = 0;
        // An event tries a quest once, also when several nodes have it.
        let mut tried = HashSet::new();
        for batch in &self.0 {
            let is_full = |count: u32| {
                count >= batch.limit
                    || batch.caps.iter().any(|(max, quests)| {
                        quests.iter().filter(|q| running(**q)).count()
                            >= usize::try_from(*max).unwrap_or(usize::MAX) // silent-ok: an unrepresentable cap cannot be reached.
                    })
            };
            let all_first = batch.flags & ALL_BEFORE_REPEATING != 0;
            let mut count = 0;
            loop {
                for entry in &batch.entries {
                    if is_full(count) {
                        break;
                    }
                    if tried.contains(&entry.quest) || running(entry.quest) {
                        continue;
                    }
                    let key = (batch.node, entry.quest);
                    if let Some(last) = history.0.get(&key)
                        && (all_first || !entry.may_repeat(*last, now))
                    {
                        continue;
                    }
                    tried.insert(entry.quest);
                    let request = StoryDispatch {
                        node: batch.node,
                        quest: entry.quest,
                        event: u32::from_le_bytes(event.kind),
                        members: event.members.clone(),
                    };
                    if start(&request) {
                        history.0.insert(key, now);
                        count += 1;
                        total += 1;
                    }
                }
                // When a whole pass started nothing, the quests get another turn.
                if !all_first || count > 0 || is_full(count) || !batch.forget(history, now) {
                    break;
                }
            }
            if count > 0 && batch.flags & SHARES_EVENT == 0 {
                break;
            }
        }
        total
    }
}

impl Batch {
    /// Forget the starts of the quests that may repeat. Returns whether there was one.
    fn forget(&self, history: &mut StoryHistory, now: Option<f64>) -> bool {
        let mut any = false;
        for entry in &self.entries {
            let key = (self.node, entry.quest);
            if let Some(last) = history.0.get(&key)
                && entry.may_repeat(*last, now)
            {
                history.0.remove(&key);
                any = true;
            }
        }
        any
    }
}

impl EngineFacts<'_> {
    pub(crate) fn location_at(&mut self, place: PlayerPlace) -> Option<Option<u32>> {
        self.player = Some(place);
        self.current_location(FormId(PLAYER_REFERENCE))
    }

    fn read_story_tree(&self) -> Option<StoryTree> {
        let rows = self.connection.prepare_cached(
            "SELECT form_id, record_type FROM records WHERE record_type IN ('SMEN','SMBN','SMQN') ORDER BY form_id"
        ).and_then(|mut statement| {
            let rows=statement.query_map([],|row|Ok((row.get::<_,u32>(0)?,row.get::<_,String>(1)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        });
        let rows = match rows {
            Ok(rows) => rows,
            Err(e) => {
                self.faults.borrow_mut().push(e.to_string());
                return None;
            }
        };
        let mut tree = StoryTree::default();
        let mut groups = BTreeMap::<u32, BTreeMap<u32, Option<u32>>>::new();
        for (id, kind) in rows {
            let fields = self.fields(id, &kind)?;
            if kind == "SMEN" {
                let event = fields.link(b"ENAM")?;
                if tree.roots.insert(event, id).is_some() {
                    return None;
                }
            } else if let Some(parent) = fields.link(b"PNAM") {
                groups
                    .entry(parent)
                    .or_default()
                    .insert(id, fields.link(b"SNAM").filter(|previous| *previous != id));
            }
            let mut node = Node::default();
            for f in fields.0.iter() {
                match &f.tag {
                    b"DNAM" => node.flags = word(&f.data)?,
                    b"XNAM" => node.cap = word(&f.data)?,
                    b"MNAM" => node.limit = word(&f.data)?,
                    b"NNAM" if kind == "SMQN" => node.entries.push((word(&f.data)?, 0.0)),
                    b"RNAM" if kind == "SMQN" => {
                        let hours = f32::from_bits(word(&f.data)?);
                        if !hours.is_finite() || hours < 0.0 {
                            return None;
                        }
                        node.entries.last_mut()?.1 = hours / RESET_SCALE;
                    }
                    _ => {}
                }
            }
            if node.flags & (4 << 16) == 0 {
                node.limit = 1;
            }
            tree.nodes.insert(id, node);
        }
        for (parent, mut siblings) in groups {
            let Some(node) = tree.nodes.get_mut(&parent) else {
                continue;
            };
            // Resolve previous-sibling links first. Break ties by record id when plugins
            // add several successors. Ignore a self-link like a missing predecessor.
            // No member of a longer predecessor cycle becomes ready.
            while let Some((&id, _)) = siblings
                .iter()
                .find(|(_, prev)| prev.is_none_or(|p| !siblings.contains_key(&p)))
            {
                siblings.remove(&id);
                node.children.push(id);
            }
        }
        Some(tree)
    }

    pub(crate) fn schedule_story(&self, event: &StoryEvent) -> Option<StorySchedule> {
        if self.cache.story_tree.borrow().is_none() {
            let tree = self.read_story_tree()?;
            self.cache.story_tree.replace(Some(Rc::new(tree)));
        }
        let tree = self.cache.story_tree.borrow().as_ref()?.clone();
        let root = *tree.roots.get(&u32::from_le_bytes(event.kind))?;
        let mut plan = StorySchedule::default();
        let mut stack = vec![(root, Vec::new())];
        let mut visited = HashSet::new();
        while let Some((id, mut caps)) = stack.pop() {
            if !visited.insert(id) {
                return None;
            }
            let node = tree.nodes.get(&id)?;
            if node.cap > 0 {
                let mut quests = BTreeSet::new();
                let mut todo = vec![id];
                let mut seen = HashSet::new();
                while let Some(next) = todo.pop() {
                    if !seen.insert(next) {
                        return None;
                    }
                    let part = tree.nodes.get(&next)?;
                    quests.extend(part.entries.iter().map(|v| v.0));
                    todo.extend(&part.children);
                }
                caps.push((node.cap, Rc::new(quests)));
            }
            let mut children = node.children.clone();
            let mut entries = node.entries.clone();
            if node.flags & 1 != 0 {
                self.shuffle_story(&mut children)?;
                self.shuffle_story(&mut entries)?;
            }
            stack.extend(
                children
                    .into_iter()
                    .rev()
                    .map(|child| (child, caps.clone())),
            );
            if !entries.is_empty() {
                let entries = entries
                    .into_iter()
                    .map(|(quest, hours)| Entry {
                        quest,
                        hours,
                        once: self.quest_start(quest).map(|start| start.runs_once()),
                    })
                    .collect();
                plan.0.push(Batch {
                    node: id,
                    flags: node.flags,
                    limit: node.limit,
                    entries,
                    caps,
                });
            }
        }
        Some(plan)
    }

    fn shuffle_story<T>(&self, items: &mut [T]) -> Option<()> {
        for i in (1..items.len()).rev() {
            let bound = u64::try_from(i + 1).ok()?; // silent-ok: lengths fit on supported targets.
            let j = usize::try_from(self.random_number()? % bound).ok()?; // silent-ok: below the slice length.
            items.swap(i, j);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Compare the same branch and quest-node conditions with and without
    /// a supplied synthetic dialogue event. This never starts or rewrites a quest.
    #[test]
    #[ignore = "needs a converted pack and two reference ids"]
    fn measure_dialogue_event_context() {
        let path = std::env::var("MUDCRAB_CONDITION_PACK").unwrap();
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let pair = std::env::var("MUDCRAB_STORY_PAIR").unwrap();
        let (a, b) = pair.split_once(',').unwrap();
        let a = u32::from_str_radix(a, 16).unwrap();
        let b = u32::from_str_radix(b, 16).unwrap();
        assert_ne!(a, b);
        let empty = EngineFacts::new(&db, None, None);
        for id in [a, b] {
            assert_eq!(empty.is_record(id, "ACHR"), Some(true));
        }
        let tree = empty.read_story_tree().unwrap();
        let event = StoryEvent::dialogue(a, b, None);
        let root = tree.roots[&u32::from_le_bytes(event.kind)];
        let mut inputs = RuntimeConditions::default();
        inputs
            .inputs_mut()
            .activity_mut()
            .replace_story_event(None, event.members);
        let supplied = EngineFacts::new(&db, None, None).with_providers(&inputs);
        let mut remaining = vec![root];
        let mut seen = HashSet::new();
        let mut calls = 0;
        let mut missing = [0, 0];
        let mut unknown = [0, 0];
        while let Some(id) = remaining.pop() {
            assert!(seen.insert(id));
            remaining.extend(&tree.nodes[&id].children);
            for list in load_lists(&db, id).unwrap() {
                let Some(items) = list.items else {
                    continue;
                };
                for test in items.iter().filter(|t| t.run_on == RunOn::EventData) {
                    calls += 1;
                    for (index, facts) in [&empty, &supplied].into_iter().enumerate() {
                        let result = evaluate(
                            std::slice::from_ref(test),
                            Scope::default(),
                            &Functions(facts),
                        );
                        unknown[index] += result.unknowns.len();
                        missing[index] += result
                            .unknowns
                            .iter()
                            .filter(|g| g.reason == UnknownReason::RunOn(RunOn::EventData))
                            .count();
                    }
                }
            }
        }
        println!(
            "synthetic dialogue {calls} event calls, missing subjects {missing:?}, unanswered {unknown:?}"
        );
        assert!(calls > 0 && missing[1] < missing[0]);
        assert!(unknown[1] <= unknown[0]);
        assert!(empty.take_faults().is_empty());
        assert!(supplied.take_faults().is_empty());
    }

    #[test]
    #[ignore = "needs a converted pack"]
    fn measure_story_routes() {
        let path = std::env::var("MUDCRAB_CONDITION_PACK").unwrap();
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let facts = EngineFacts::new(&db, None, None).with_random_numbers(7);
        let tree = facts.read_story_tree().unwrap();
        assert!(!tree.roots.is_empty());
        let mut batches = 0;
        let mut entries = 0;
        for kind in tree.roots.keys() {
            let event = StoryEvent::new(kind.to_le_bytes());
            let plan = facts.schedule_story(&event).unwrap();
            batches += plan.0.len();
            entries += plan
                .0
                .iter()
                .map(|batch| batch.entries.len())
                .sum::<usize>();
        }
        println!(
            "story roots {} reachable quest nodes {batches} entries {entries}",
            tree.roots.len()
        );
        assert!(facts.take_faults().is_empty());
    }
}
