//! Dispatch a selected Story Manager quest through its parent nodes and event aliases.
//! The caller selects the candidate. No sibling priority or cooldown is inferred here.
use super::*;

/// One candidate from a Story Manager quest node. Member keys come from the event.
#[derive(Clone, Debug, Message)]
pub struct StoryDispatch {
    pub node: u32,
    pub quest: u32,
    pub event: u32,
    pub members: HashMap<u16, StoryMember>,
}

impl StoryDispatch {
    /// The candidate chosen by the event producer.
    pub fn quest_id(&self) -> u32 {
        self.quest
    }

    /// Retain the trigger independently of future requests and alias changes.
    pub fn snapshot(&self) -> HashMap<u16, StoryMember> {
        self.members.clone()
    }
}

impl EngineFacts<'_> {
    /// Resolve an unambiguous script event addressed by a single keyword condition.
    /// Competing routes and nodes with scheduling flags require a scheduler.
    pub(crate) fn script_dispatch(
        &self,
        keyword: u32,
        location: Option<u32>,
        references: [Option<u32>; 2],
        values: [i32; 2],
    ) -> Option<StoryDispatch> {
        let key = u16::from_le_bytes(*b"K1");
        let raw = u32::from(key) << 16;
        if !self.is_record(keyword, "KYWD")? {
            return None;
        }
        let query = self
            .connection
            .prepare_cached(
                "SELECT DISTINCT owner_id FROM record_conditions
             WHERE owner_kind IN ('SMQN','SMBN') AND function_index=576
             AND param1_raw=?1 AND param2_form_id=?2 LIMIT 2",
            )
            .and_then(|mut statement| {
                statement
                    .query_map([raw, keyword], |row| row.get::<_, u32>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            });
        let candidates = match query {
            Ok(ids) => ids,
            Err(error) => {
                self.faults.borrow_mut().push(error.to_string());
                return None;
            }
        };
        let [node] = candidates.as_slice() else {
            return None;
        };
        let lists = self.story_lists(*node)?;
        let [list] = lists.as_slice() else {
            return None;
        };
        let [test] = list.items.as_deref()? else {
            return None;
        };
        if test.operator != Operator::Equal
            || test.comparison != Comparison::Value(1.0)
            || test.flags.0 != 0
            || test.run_on != RunOn::Subject
        {
            return None;
        }
        let entry = self.fields(*node, "SMQN")?;
        let mut quests = entry.all(b"NNAM");
        let quest = linked(quests.next()?)?;
        if quests.next().is_some() || entry.find(b"RNAM").is_some() {
            return None;
        }
        let root = self.fields(entry.link(b"PNAM")?, "SMEN")?;
        let event = u32::from_le_bytes(*b"SCPT");
        if root.link(b"ENAM") != Some(event) {
            return None;
        }
        for fields in [&entry, &root] {
            for tag in [b"DNAM", b"XNAM", b"MNAM", b"FNAM"] {
                if fields.all(tag).any(|data| data.iter().any(|b| *b != 0)) {
                    return None;
                }
            }
        }
        let mut members = HashMap::from([(key, StoryMember::Form(FormId(keyword)))]);
        if let Some(id) = location {
            if !self.is_record(id, "LCTN")? {
                return None;
            }
            members.insert(u16::from_le_bytes(*b"L1"), StoryMember::Form(FormId(id)));
        }
        for (tag, id) in [*b"R1", *b"R2"].into_iter().zip(references) {
            members.insert(
                u16::from_le_bytes(tag),
                id.map_or(StoryMember::EmptyReference, |r| {
                    StoryMember::Reference(FormId(r))
                }),
            );
        }
        for (tag, value) in [*b"V1", *b"V2"].into_iter().zip(values) {
            members.insert(
                u16::from_le_bytes(tag),
                StoryMember::Number(single(f64::from(value))),
            );
        }
        Some(StoryDispatch {
            node: *node,
            quest,
            event,
            members,
        })
    }

    fn story_lists(&self, owner: u32) -> Option<Vec<ConditionList>> {
        match load_lists(self.connection, owner) {
            Ok(lists) => Some(lists),
            Err(error) => {
                self.faults.borrow_mut().push(error);
                None
            }
        }
    }

    fn story_path(&self, request: &StoryDispatch) -> Option<()> {
        let mut seen = HashSet::new();
        let mut node = request.node;
        let mut path = Vec::new();
        loop {
            if !seen.insert(node) {
                return None;
            }
            let kind = self.record_type(node)?;
            let fields = self.fields(node, &kind)?;
            match kind.as_str() {
                "SMQN"
                    if node == request.node
                        && fields
                            .all(b"NNAM")
                            .any(|data| linked(data) == Some(request.quest)) => {}
                "SMBN" if node != request.node => {}
                "SMEN" if node != request.node && fields.link(b"ENAM") == Some(request.event) => {
                    path.push(node);
                    break;
                }
                _ => return None,
            }
            path.push(node);
            node = fields.link(b"PNAM")?;
        }
        for id in path.into_iter().rev() {
            for list in self.story_lists(id)? {
                if list.verdict(Scope::default(), self) != Verdict::True {
                    return None;
                }
            }
        }
        Some(())
    }

    // This instance is private to one dispatch. Earlier fills are visible to later filters.
    pub(crate) fn story_start(&mut self, request: &StoryDispatch) -> Option<BTreeMap<u16, Fill>> {
        if request.quest == 0
            || request.event == 0
            || request.members.values().any(|value| match value {
                StoryMember::Number(n) => !n.is_finite(),
                StoryMember::Reference(id) | StoryMember::Form(id) => id.0 == 0,
                StoryMember::EmptyReference => false,
            })
        {
            return None;
        }
        let quest = FormId(request.quest);
        let start = self.quest_start(quest.0)?;
        let fields = self.fields(quest.0, "QUST")?;
        if fields.link(b"ENAM") != Some(request.event) {
            return None;
        }
        let mut snapshot = ConditionScenario::default();
        let activity = snapshot.inputs.activity_mut();
        activity.replace_story_event(None, request.members.clone());
        activity.retain_story_event(quest);
        self.scenario = Some(Box::new(snapshot));
        self.story_path(request)?;
        let scope = Scope {
            quest: Some(quest),
            ..Scope::default()
        };
        // NEXT separates quest dialogue conditions from event conditions.
        for list in self.story_lists(quest.0)? {
            if list.after.as_ref().is_some_and(|(tag, _)| tag == "NEXT")
                && list.verdict(scope, self) != Verdict::True
            {
                return None;
            }
        }
        let mut fills = BTreeMap::new();
        let mut used = HashSet::new();
        let mut iter = fields.0.iter();
        while let Some(open) = iter.next() {
            let location = match &open.tag {
                b"ALST" => false,
                b"ALLS" => true,
                _ => continue,
            };
            let id = u16::try_from(word(&open.data)?).ok()?; // silent-ok: malformed alias prevents the start.
            let mut event = None;
            let mut member = None;
            let mut flags = AliasFlags::default();
            let mut filter = false;
            let mut other = false;
            loop {
                let field = iter.next()?;
                match &field.tag {
                    b"ALED" => break,
                    b"ALST" | b"ALLS" | b"ALFI" => return None,
                    b"FNAM" => flags = AliasFlags(u16::from_le_bytes(*field.data.first_chunk()?)),
                    b"ALFE" if event.is_none() => event = Some(word(&field.data)?),
                    b"ALFD" if member.is_none() => member = Some(word(&field.data)?),
                    b"ALFE" | b"ALFD" => return None,
                    b"CTDA" => filter = true,
                    b"ALFR" | b"ALUA" | b"ALFL" | b"ALFA" | b"ALEQ" | b"ALCO" | b"ALNA"
                    | b"KNAM" => other = true,
                    _ => {}
                }
            }
            let mut fill = match (event, member) {
                (None, None) => start.alias(id)?,
                (Some(kind), Some(index)) if kind == request.event && !other => {
                    let index = u16::try_from(index).ok()?; // silent-ok: invalid member prevents the start.
                    match (location, request.members.get(&index)?) {
                        (false, StoryMember::Reference(r)) => {
                            if r.0 != PLAYER_REFERENCE
                                && ((!flags.allows_disabled() && self.is_disabled(*r)?)
                                    || (!flags.allows_dead()
                                        && self.is_actor(*r)?
                                        && self.is_dead(*r)?))
                            {
                                Fill::Empty
                            } else {
                                Fill::Reference(r.0)
                            }
                        }
                        (false, StoryMember::EmptyReference) => Fill::Empty,
                        (true, StoryMember::Form(f)) if self.is_record(f.0, "LCTN")? => {
                            Fill::Location(f.0)
                        }
                        _ => return None,
                    }
                }
                _ => return None,
            };
            if filter && fill != Fill::Empty {
                // A location is not a reference. Event run-ons and tests on named
                // aliases can still resolve without a default reference subject.
                let subject = match fill {
                    Fill::Reference(r) => Some(FormId(r)),
                    Fill::Location(_) => None,
                    _ => return None,
                };
                let items = self.match_conditions(quest.0, id)?;
                let candidate = Scope { subject, ..scope };
                match evaluate_until_failed(&items, candidate, &Functions(self)).verdict {
                    Verdict::True => {}
                    Verdict::False => fill = Fill::Empty,
                    Verdict::Unknown => return None,
                }
            }
            if let Fill::Reference(r) = fill
                && !used.insert(r)
                && !flags.allows_reuse()
            {
                fill = Fill::Empty;
            }
            let value = match fill {
                Fill::Reference(r) | Fill::Location(r) => Some(FormId(r)),
                Fill::Empty if start.is_optional(id) => None,
                _ => return None,
            };
            if fills.insert(id, fill).is_some() {
                return None;
            }
            let activity = self.scenario.as_mut()?.inputs.activity_mut();
            let slots = if location {
                &mut activity.location_aliases
            } else {
                &mut activity.aliases
            };
            slots.insert((quest, id), value);
        }
        Some(fills)
    }
}

fn word(data: &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(data.try_into().ok()?)) // silent-ok: malformed data prevents dispatch.
}
