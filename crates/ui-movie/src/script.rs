//! The scripts of frames that only move the timeline.

use swf::{Encoding, avm1::types::Action};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Play,
    Stop,
    Next,
    Previous,
    /// Counted from 0.
    GoTo(u16),
    GoToLabel(String),
}

/// The commands of a script. `None` if it does anything else.
pub(crate) fn commands(
    script: &[u8],
    version: u8,
    words: &'static Encoding,
) -> Option<Vec<Command>> {
    let mut reader = swf::avm1::read::Reader::new(script, version);
    let mut commands = Vec::new();
    while !reader.get_ref().is_empty() {
        commands.push(match reader.read_action().ok()? {
            Action::End => break,
            Action::Play => Command::Play,
            Action::Stop => Command::Stop,
            Action::NextFrame => Command::Next,
            Action::PreviousFrame => Command::Previous,
            Action::GotoFrame(to) => Command::GoTo(to.frame),
            Action::GotoLabel(to) => Command::GoToLabel(to.label.to_str_lossy(words).into_owned()),
            // The words of a script that does nothing with them.
            Action::ConstantPool(_) => continue,
            _ => return None,
        });
    }
    Some(commands)
}
