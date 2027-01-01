//! What a saved game keeps of the scripts.
//!
//! STAND-IN(#575): a function that waits cannot be kept, because a thread of the VM cannot be
//! written down. A save first lets the waiting ones finish, as long as that does not take long.

use super::{PapyrusHost, WorldState};
use mlua::{Function, Table, Value};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// The fields that the runtime puts on an object for itself start like this.
const OWN: &str = "__";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SavedScripts {
    world: WorldState,
    objects: Vec<SavedObject>,
    /// Several variables can hold the same array.
    arrays: Vec<Vec<SavedValue>>,
    timers: Vec<SavedTimer>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedObject {
    form: u32,
    script: String,
    state: Option<String>,
    variables: BTreeMap<String, SavedValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum SavedValue {
    None,
    Bool(bool),
    Number(f64),
    /// The bits of a number that JSON cannot write, such as infinity.
    Odd(u64),
    Text(String),
    Form {
        form: u32,
        class: String,
    },
    Script {
        form: u32,
        script: String,
    },
    Alias {
        quest: u32,
        alias: u16,
        class: String,
    },
    Array(usize),
}

impl SavedValue {
    /// The quest or other form to which an object belongs. An alias belongs to its quest.
    fn quest(&self) -> Option<u32> {
        match self {
            Self::Form { form, .. } | Self::Script { form, .. } => Some(*form),
            Self::Alias { quest, .. } => Some(*quest),
            Self::None
            | Self::Bool(_)
            | Self::Number(_)
            | Self::Odd(_)
            | Self::Text(_)
            | Self::Array(_) => None,
        }
    }
}

/// What started the quests that run. The types of the conditions know nothing of files.
pub(super) mod events {
    use crate::conditions::StoryMember;
    use condition_rules::FormId;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::HashMap;

    type Events = HashMap<u32, HashMap<u16, StoryMember>>;

    #[derive(Serialize, Deserialize)]
    enum Member {
        Reference(u32),
        EmptyReference,
        Form(u32),
        /// The bits of the number, since JSON cannot write every one.
        Number(u32),
    }

    pub fn serialize<S: Serializer>(events: &Events, serializer: S) -> Result<S::Ok, S::Error> {
        let member = |(name, member): (&u16, &StoryMember)| {
            let member = match member {
                StoryMember::Reference(form) => Member::Reference(form.0),
                StoryMember::EmptyReference => Member::EmptyReference,
                StoryMember::Form(form) => Member::Form(form.0),
                StoryMember::Number(number) => Member::Number(number.to_bits()),
            };
            (*name, member)
        };
        let events = events.iter().map(|(quest, members)| {
            let members: Vec<_> = members.iter().map(member).collect();
            (*quest, members)
        });
        serializer.collect_seq(events)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Events, D::Error> {
        let events = Vec::<(u32, Vec<(u16, Member)>)>::deserialize(deserializer)?;
        let member = |(name, member)| {
            let member = match member {
                Member::Reference(form) => StoryMember::Reference(FormId(form)),
                Member::EmptyReference => StoryMember::EmptyReference,
                Member::Form(form) => StoryMember::Form(FormId(form)),
                Member::Number(bits) => StoryMember::Number(f32::from_bits(bits)),
            };
            (name, member)
        };
        let events = events.into_iter();
        let events = events.map(|(quest, members)| {
            let members = members.into_iter().map(member).collect();
            (quest, members)
        });
        Ok(events.collect())
    }
}

/// Numbers of scripts that JSON writes as nothing, such as infinity, are written as their bits.
pub(super) mod odd {
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Written {
        Plain(f32),
        Odd { bits: u32 },
    }

    pub trait Number: Copy {
        fn given(self) -> Option<f32>;
        fn from_given(given: Option<f32>) -> Option<Self>;
    }

    impl Number for f32 {
        fn given(self) -> Option<f32> {
            Some(self)
        }
        fn from_given(given: Option<f32>) -> Option<Self> {
            given
        }
    }

    impl Number for Option<f32> {
        fn given(self) -> Option<f32> {
            self
        }
        fn from_given(given: Option<f32>) -> Option<Self> {
            Some(given)
        }
    }

    pub fn serialize<N: Number, S: Serializer>(number: &N, to: S) -> Result<S::Ok, S::Error> {
        let written = number.given().map(|number| match number.is_finite() {
            true => Written::Plain(number),
            false => Written::Odd {
                bits: number.to_bits(),
            },
        });
        written.serialize(to)
    }

    pub fn deserialize<'de, N: Number, D: Deserializer<'de>>(from: D) -> Result<N, D::Error> {
        let written = Option::<Written>::deserialize(from)?;
        let given = written.map(|written| match written {
            Written::Plain(number) => number,
            Written::Odd { bits } => f32::from_bits(bits),
        });
        N::from_given(given).ok_or_else(|| D::Error::custom("a number is missing"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedTimer {
    target: SavedValue,
    in_game_time: bool,
    interval: f64,
    /// Seconds that are left, or the hour of the game.
    next: f64,
    single: bool,
}

/// The arrays found so far, by their addresses.
#[derive(Default)]
struct Arrays {
    known: HashMap<usize, usize>,
    saved: Vec<Vec<SavedValue>>,
}

impl PapyrusHost {
    /// Whether a function waits or an event is still to come, so that a save would lose it.
    pub fn has_unfinished_work(&self) -> bool {
        let waits = ["sleepers", "game_sleepers"].into_iter().any(|list| {
            let list = self.runtime.get::<Table>(list);
            list.is_ok_and(|list| list.raw_len() > 0)
        });
        let world = self.world();
        waits || !world.pending_story.is_empty() || !world.waiting_stops.is_empty()
    }

    pub fn saved(&self) -> mlua::Result<SavedScripts> {
        let mut saved = SavedScripts {
            world: self.world().clone(),
            ..SavedScripts::default()
        };
        let mut arrays = Arrays::default();
        let objects: Table = self.runtime.get("objects")?;
        for pair in objects.pairs::<u32, Table>() {
            let (form, scripts) = pair?;
            for object in scripts.sequence_values::<Table>() {
                let object = object?;
                let script: String = object.get("__name")?;
                let mut variables = BTreeMap::new();
                // A variable that holds nothing is no field of the table.
                for name in self.declared_variables(&script)? {
                    variables.insert(name, SavedValue::None);
                }
                for pair in object.pairs::<String, Value>() {
                    let (name, value) = pair?;
                    if !name.starts_with(OWN) {
                        variables.insert(name, self.saved_value(&value, &mut arrays)?);
                    }
                }
                saved.objects.push(SavedObject {
                    form,
                    script,
                    state: object.raw_get("__state")?,
                    variables,
                });
            }
        }
        saved.objects.sort_by_key(|object| object.form);
        for in_game_time in [false, true] {
            saved
                .timers
                .extend(self.saved_timers(in_game_time, &mut arrays)?);
        }
        saved.arrays = arrays.saved;
        let lost = saved.world.end_lost_stops();
        saved
            .timers
            .retain(|timer| timer.target.quest().is_none_or(|it| !lost.contains(&it)));
        Ok(saved)
    }

    /// The variables of a script and of those it extends.
    fn declared_variables(&self, script: &str) -> mlua::Result<Vec<String>> {
        let class_named: Function = self.runtime.get("class_named")?;
        let (mut names, mut next) = (Vec::new(), Some(script.to_owned()));
        // The classes are data, so a circle among them must not hang the game.
        for _ in 0..64 {
            let Some(name) = next.take() else { break };
            let class: Option<Table> = class_named.call((self.runtime.clone(), name))?;
            let Some(class) = class else { break };
            if let Some(types) = class.raw_get::<Option<Table>>("__types")? {
                for pair in types.pairs::<String, Value>() {
                    names.push(pair?.0);
                }
            }
            next = class.raw_get("__parent")?;
        }
        Ok(names)
    }

    fn saved_timers(
        &self,
        in_game_time: bool,
        arrays: &mut Arrays,
    ) -> mlua::Result<Vec<SavedTimer>> {
        let (list, now) = match in_game_time {
            true => ("game_updates", 0.0),
            false => ("updates", self.runtime.get("clock")?),
        };
        let mut timers = Vec::new();
        for pair in self.runtime.get::<Table>(list)?.pairs::<Value, Table>() {
            let (_, timer) = pair?;
            let saved = SavedTimer {
                target: self.saved_value(&timer.get("target")?, arrays)?,
                in_game_time,
                interval: timer.get("interval")?,
                next: timer.get::<f64>("next")? - now,
                single: timer.get::<Option<bool>>("single")? == Some(true),
            };
            timers.push((timer.get::<u64>("sequence")?, saved));
        }
        timers.sort_by_key(|(sequence, _)| *sequence);
        Ok(timers.into_iter().map(|(_, timer)| timer).collect())
    }

    fn saved_value(&self, value: &Value, arrays: &mut Arrays) -> mlua::Result<SavedValue> {
        #[allow(
            clippy::cast_precision_loss,
            reason = "scripts have whole numbers of 32 bits"
        )]
        Ok(match value {
            Value::Nil => SavedValue::None,
            Value::Boolean(value) => SavedValue::Bool(*value),
            Value::Integer(value) => SavedValue::Number(*value as f64),
            Value::Number(value) if value.is_finite() => SavedValue::Number(*value),
            Value::Number(value) => SavedValue::Odd(value.to_bits()),
            Value::String(text) => SavedValue::Text(text.to_string_lossy()),
            Value::Table(table) => self.saved_table(table, arrays)?,
            other => {
                let kind = other.type_name();
                self.note_once("error", format!("a {kind} in a script cannot be saved"));
                SavedValue::None
            }
        })
    }

    fn saved_table(&self, table: &Table, arrays: &mut Arrays) -> mlua::Result<SavedValue> {
        if let Some(form) = table.raw_get::<Option<u32>>("__form_id")? {
            let class: String = table.get("__name")?;
            if let Some(alias) = table.raw_get("__alias_id")? {
                return Ok(SavedValue::Alias {
                    quest: form,
                    alias,
                    class,
                });
            }
            let objects: Table = self.runtime.get("objects")?;
            let scripts: Option<Table> = objects.get(form)?;
            let attached = scripts.is_some_and(|scripts| {
                let mut scripts = scripts.sequence_values::<Table>().flatten();
                scripts.any(|script| script == *table)
            });
            return Ok(match attached {
                true => SavedValue::Script {
                    form,
                    script: class,
                },
                false => SavedValue::Form { form, class },
            });
        }
        if table.metatable().is_some() {
            self.note_once("error", "an object without a form cannot be saved".into());
            return Ok(SavedValue::None);
        }
        let address = table.to_pointer() as usize;
        if let Some(known) = arrays.known.get(&address) {
            return Ok(SavedValue::Array(*known));
        }
        let at = arrays.saved.len();
        arrays.known.insert(address, at);
        arrays.saved.push(Vec::new());
        let length: Option<usize> = table.raw_get("__papyrus_length")?;
        let mut items = Vec::new();
        for index in 1..=length.unwrap_or_else(|| table.raw_len()) {
            items.push(self.saved_value(&table.raw_get(index)?, arrays)?);
        }
        arrays.saved[at] = items;
        Ok(SavedValue::Array(at))
    }

    /// Put the scripts back as they were. What runs now ends.
    pub fn restore(&self, saved: SavedScripts) -> mlua::Result<()> {
        self.budget.reset();
        for list in [
            "objects",
            "proxies",
            "attach_asked",
            "sleepers",
            "game_sleepers",
            "updates",
            "game_updates",
        ] {
            self.runtime.set(list, self.lua.create_table()?)?;
        }
        self.runtime.set("alias_objects", Value::Nil)?;
        *self.world() = saved.world;

        // All objects come first, because they can name each other.
        let instantiate: Function = self.runtime.get("instantiate")?;
        let mut objects = Vec::new();
        for object in saved.objects {
            let made = (self.runtime.clone(), object.script.as_str(), object.form);
            match instantiate.call::<Option<Table>>(made)? {
                Some(table) => objects.push((table, object)),
                None => self.note(
                    "error",
                    format!(
                        "script {} of {:08X} is in the saved game and no longer exists",
                        object.script, object.form
                    ),
                ),
            }
        }
        let arrays = (saved.arrays.iter())
            .map(|_| self.lua.create_table())
            .collect::<mlua::Result<Vec<_>>>()?;
        for (array, items) in arrays.iter().zip(&saved.arrays) {
            array.raw_set("__papyrus_length", items.len())?;
            for (index, item) in items.iter().enumerate() {
                array.raw_set(index + 1, self.restored(item, &arrays)?)?;
            }
        }
        for (table, object) in objects {
            table.raw_set("__state", object.state)?;
            for (name, value) in object.variables {
                table.raw_set(name, self.restored(&value, &arrays)?)?;
            }
        }
        for timer in saved.timers {
            self.restore_timer(&timer, &arrays)?;
        }
        Ok(())
    }

    fn restored(&self, value: &SavedValue, arrays: &[Table]) -> mlua::Result<Value> {
        Ok(match value {
            SavedValue::None => Value::Nil,
            SavedValue::Bool(value) => Value::Boolean(*value),
            SavedValue::Number(value) => Value::Number(*value),
            SavedValue::Odd(bits) => Value::Number(f64::from_bits(*bits)),
            SavedValue::Text(text) => Value::String(self.lua.create_string(text)?),
            SavedValue::Form { form, class } => {
                let proxy: Function = self.runtime.get("proxy")?;
                proxy.call((self.runtime.clone(), *form, class.as_str()))?
            }
            SavedValue::Script { form, script } => match self.script_object(*form, script) {
                Some(object) => Value::Table(object),
                None => Value::Nil,
            },
            SavedValue::Alias {
                quest,
                alias,
                class,
            } => match self.alias_object(*quest, *alias, class)? {
                Some(object) => Value::Table(object),
                None => Value::Nil,
            },
            SavedValue::Array(at) => match arrays.get(*at) {
                Some(array) => Value::Table(array.clone()),
                None => return Err(mlua::Error::runtime(format!("there is no array {at}"))),
            },
        })
    }

    fn restore_timer(&self, timer: &SavedTimer, arrays: &[Table]) -> mlua::Result<()> {
        let Value::Table(target) = self.restored(&timer.target, arrays)? else {
            return Ok(());
        };
        let (list, now) = match timer.in_game_time {
            true => ("game_updates", 0.0),
            false => ("updates", self.runtime.get("clock")?),
        };
        let sequence = self.runtime.get::<u64>("sequence")? + 1;
        self.runtime.set("sequence", sequence)?;
        let entry = self.lua.create_table()?;
        entry.set("target", target.clone())?;
        entry.set("interval", timer.interval)?;
        entry.set("next", now + timer.next)?;
        entry.set("single", timer.single)?;
        entry.set("sequence", sequence)?;
        let key: Function = self.runtime.get("timer_key")?;
        let key: Value = key.call((self.runtime.clone(), target))?;
        self.runtime.get::<Table>(list)?.raw_set(key, entry)
    }
}

#[cfg(test)]
mod tests;
