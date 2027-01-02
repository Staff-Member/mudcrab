//! The commands in the scripts of frames that move the timeline.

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

/// The commands of a script, and whether it does nothing else.
///
/// A script that does more keeps only its plain stops and starts. They hold for its own timeline
/// whatever the rest does, as long as they come before the first choice.
pub(crate) fn commands(
    script: &[u8],
    version: u8,
    words: &'static Encoding,
) -> (Vec<Command>, bool) {
    let mut reader = swf::avm1::read::Reader::new(script, version);
    let mut commands = Vec::new();
    let mut is_all = true;
    while !reader.get_ref().is_empty() {
        let Ok(action) = reader.read_action() else {
            is_all = false;
            break;
        };
        commands.push(match action {
            Action::End => break,
            Action::Play => Command::Play,
            Action::Stop => Command::Stop,
            Action::NextFrame => Command::Next,
            Action::PreviousFrame => Command::Previous,
            Action::GotoFrame(to) => Command::GoTo(to.frame),
            Action::GotoLabel(to) => Command::GoToLabel(to.label.to_str_lossy(words).into_owned()),
            // The words of a script that does nothing with them.
            Action::ConstantPool(_) => continue,
            // From here on it depends, or is about another timeline.
            Action::If(_)
            | Action::Jump(_)
            | Action::Return
            | Action::Throw
            | Action::Try(_)
            | Action::With(_)
            | Action::SetTarget(_)
            | Action::SetTarget2 => {
                is_all = false;
                break;
            }
            _ => {
                is_all = false;
                continue;
            }
        });
    }
    if !is_all {
        commands.retain(|command| matches!(command, Command::Play | Command::Stop));
    }
    (commands, is_all)
}
