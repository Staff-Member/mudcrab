//! Which scripts the engine can run: those that call only commands that it answers.
//!
//! The converted text of a script names every command that it calls. A command is one that a class of
//! the game itself declares. Names are compared without their class, since the text does not tell the
//! class of what a command is called on.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
};

/// The classes of the game that declare commands.
const CLASSES: [&str; 46] = [
    "action",
    "activator",
    "activemagiceffect",
    "actor",
    "actorbase",
    "alias",
    "armor",
    "book",
    "cell",
    "constructibleobject",
    "debug",
    "effectshader",
    "encounterzone",
    "enchantment",
    "faction",
    "flora",
    "form",
    "formlist",
    "game",
    "globalvariable",
    "idle",
    "imagespacemodifier",
    "ingredient",
    "key",
    "keyword",
    "leveledactor",
    "leveleditem",
    "leveledspell",
    "location",
    "locationalias",
    "magiceffect",
    "math",
    "message",
    "musictype",
    "objectreference",
    "outfit",
    "package",
    "perk",
    "potion",
    "quest",
    "referencealias",
    "scene",
    "scroll",
    "shout",
    "sound",
    "soundcategory",
];
const MORE_CLASSES: [&str; 8] = [
    "spell",
    "topic",
    "topicinfo",
    "utility",
    "visualeffect",
    "weapon",
    "weather",
    "wordofpower",
];

pub(super) struct Known {
    dir: PathBuf,
    /// The commands of the game that the engine does not answer.
    lacks: HashSet<String>,
    /// The commands that hold back each script that was asked for.
    missing: RefCell<HashMap<String, Vec<String>>>,
}

/// What a script says about itself.
struct Text {
    parent: String,
    defines: HashSet<String>,
    calls: HashSet<String>,
}

impl Known {
    /// `answered` are the commands of the engine, by their lowercase names without a class.
    pub(super) fn new(dir: PathBuf, answered: &HashSet<String>) -> Self {
        let mut lacks = HashSet::new();
        for class in CLASSES.iter().chain(&MORE_CLASSES) {
            // silent-ok: a pack without this class has no script that calls it.
            let text = std::fs::read_to_string(dir.join(format!("{class}.luau")));
            let text = text.unwrap_or_default(); // silent-ok: as above.
            let commands = text.split("__rt:native(self, \"").skip(1);
            lacks.extend(commands.filter_map(|rest| Some(rest.split_once('"')?.0.to_lowercase())));
        }
        lacks.retain(|command| !answered.contains(command));
        Self {
            dir,
            lacks,
            missing: RefCell::default(),
        }
    }

    /// The commands that a script needs and that the engine does not answer, in order.
    pub(super) fn missing(&self, script: &str) -> Vec<String> {
        let script = script.to_lowercase();
        if let Some(known) = self.missing.borrow().get(&script) {
            return known.clone();
        }
        let (mut defines, mut calls) = (HashSet::new(), HashSet::new());
        let (mut seen, mut next) = (HashSet::new(), script.clone());
        while !is_class(&next) && seen.insert(next.clone()) {
            // silent-ok: attaching a script without a text says that it is missing.
            let Ok(text) = std::fs::read_to_string(self.dir.join(format!("{next}.luau"))) else {
                break;
            };
            let text = Text::read(&text);
            defines.extend(text.defines);
            calls.extend(text.calls);
            next = text.parent;
        }
        let lacks = calls.into_iter();
        let lacks = lacks.filter(|name| self.lacks.contains(name) && !defines.contains(name));
        let mut lacks: Vec<String> = lacks.collect();
        lacks.sort_unstable();
        self.missing.borrow_mut().insert(script, lacks.clone());
        lacks
    }
}

fn is_class(name: &str) -> bool {
    CLASSES.contains(&name) || MORE_CLASSES.contains(&name)
}

impl Text {
    fn read(text: &str) -> Self {
        let parent = text
            .split_once("Script.__parent = \"")
            .and_then(|(_, rest)| Some(rest.split_once('"')?.0.to_lowercase()));
        let defines = text.split("\nScript[\"").skip(1);
        let defines = defines.filter_map(|rest| {
            let name = rest.split_once('"')?.0;
            // A function of a state has the name of the state before its own.
            let name = name.rsplit_once("::").map_or(name, |(_, name)| name);
            Some(name.to_lowercase())
        });
        let calls = text.split("__rt:call_").skip(1);
        // The name is the last text before the arguments.
        let calls = calls.filter_map(|rest| {
            let before = rest.split_once('{')?.0;
            Some(before.rsplit('"').nth(1)?.to_lowercase())
        });
        Self {
            // silent-ok: a script without a parent ends the search.
            parent: parent.unwrap_or_default(),
            defines: defines.collect(),
            calls: calls.collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_waits_for_the_commands_that_it_calls() {
        let dir = tempfile::TempDir::new().unwrap();
        let write = |name: &str, text: &str| {
            std::fs::write(dir.path().join(format!("{name}.luau")), text).unwrap();
        };
        write(
            "objectreference",
            "\nScript[\"Enable\"] = f\n__rt:native(self, \"Enable\", {})\n__rt:native(self, \"Explode\", {})\n\
             __rt:native(self, \"Reset\", {})",
        );
        write(
            "base",
            "Script.__parent = \"ObjectReference\"\nScript[\"on::Reset\"] = f\n\
             __rt:call_method(__get(\"x\"), \"Explode\", {__get(\"y\")})",
        );
        write(
            "child",
            "Script.__parent = \"Base\"\n__rt:call_method(__get(\"self\"), \"Reset\", {})\n\
             __rt:call_method(__get(\"self\"), \"Own\", {})",
        );
        write(
            "good",
            "Script.__parent = \"ObjectReference\"\n__rt:call_static(\"game\", \"Enable\", {})",
        );
        let known = Known::new(dir.path().into(), &["enable".to_owned()].into());
        assert_eq!(known.missing("Good"), Vec::<String>::new());
        // What the parent calls counts, and what it defines itself is no command.
        assert_eq!(known.missing("Child"), ["explode"]);
        assert_eq!(known.missing("nobody"), Vec::<String>::new());
    }
}
