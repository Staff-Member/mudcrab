//! Messages in the corner of the HUD and the objectives of quests below the compass. How they come
//! and go is in the timelines of the movie.
//!
//! STAND-IN(#569): how far a new message moves the older ones, and how quickly, is this engine's
//! own. So is the order of the words of an objective that ended.

use super::{MOVIE, path};
use crate::objectives::{ObjectiveChange, ObjectiveNotice};
use bevy::prelude::*;
use std::collections::VecDeque;
use ui::{Layer, Screen};

const MESSAGES: &str = "MessagesBlock";
const MESSAGE: &str = "MessageText";
const MESSAGE_WORDS: &str = "TextFieldClip.tf1";
const LEAVES: &str = "FadeOut";
/// How many messages and objectives are seen at once. The others wait.
const MOST_MESSAGES: usize = 4;
/// The height of a message, and how long the others take to make room for it.
const MESSAGE_HEIGHT: f32 = 24.0;
const ROOM_SECONDS: f32 = 0.25;
/// The same words are not said again so soon.
const REPEAT_SECONDS: f32 = 5.0;

const OBJECTIVES: &str = "QuestUpdateBaseInstance";
const OBJECTIVE: &str = "ObjectiveLine";
const OBJECTIVE_WORDS: &str = "ObjectiveTextFieldInstance.TextFieldInstance";
/// The one that the movie holds itself. New ones come to the same place.
const OBJECTIVE_PLACE: &str = "ObjectiveLineInstance";
/// The way of an objective by how many others are there.
const WAYS: [&str; 3] = ["OutToPositionOne", "OutToPositionTwo", "OutToPositionThree"];

#[derive(Resource, Default)]
pub(super) struct Notices {
    messages: VecDeque<String>,
    objectives: VecDeque<String>,
    /// The names of what is on the screen, the newest first.
    shown_messages: Vec<String>,
    shown_objectives: Vec<String>,
    /// The last words, and when they were said.
    last: Option<(String, f32)>,
    /// Gives each its own name.
    count: u32,
}

pub(super) fn take(
    time: Res<Time<Real>>,
    mut new: MessageReader<ObjectiveNotice>,
    mut notices: ResMut<Notices>,
) {
    let now = time.elapsed_secs();
    for notice in new.read() {
        let words = notice.objective().to_owned();
        if notice.is_about_a_quest() {
            let words = match notice.change() {
                ObjectiveChange::Shown => words,
                ObjectiveChange::Completed => format!("Completed: {words}"),
                ObjectiveChange::Failed => format!("Failed: {words}"),
            };
            notices.objectives.push_back(words);
            continue;
        }
        let last = notices.last.as_ref();
        if last.is_some_and(|(said, when)| *said == words && now - when < REPEAT_SECONDS) {
            continue;
        }
        notices.last = Some((words.clone(), now));
        notices.messages.push_back(words);
    }
}

pub(super) fn show(
    time: Res<Time<Real>>,
    mut notices: ResMut<Notices>,
    mut screen: ResMut<Screen>,
) {
    let notices = notices.bypass_change_detection();
    let Some(layer) = screen.bypass_change_detection().layer_mut(MOVIE) else {
        return;
    };
    notices.show_messages(layer, time.delta_secs());
    notices.show_objectives(layer);
}

fn in_block(block: &str, name: &str) -> String {
    path(&format!("{block}.{name}"))
}

impl Notices {
    fn name(&mut self) -> String {
        self.count = self.count.wrapping_add(1);
        format!("Notice{}", self.count)
    }

    fn show_messages(&mut self, layer: &mut Layer, seconds: f32) {
        let mut is_still = true;
        let mut row = 0.0;
        self.shown_messages.retain(|name| {
            let name = in_block(MESSAGES, name);
            let Some(node) = layer.player().find(&name) else {
                return false;
            };
            let y = node.matrix.0[5];
            if !node.plays() {
                // It has come, or it has gone.
                if node.has_passed(LEAVES) {
                    layer.detach(&name);
                    return false;
                }
                layer.change().go_to(&name, LEAVES, true);
            } else if !node.has_passed(LEAVES) {
                is_still = false;
            }
            if y < row {
                let step = MESSAGE_HEIGHT * seconds / ROOM_SECONDS;
                layer.set_y(&name, (y + step).min(row));
                is_still = false;
            }
            row += MESSAGE_HEIGHT;
            true
        });
        if !is_still || self.shown_messages.len() >= MOST_MESSAGES {
            return;
        }
        let Some(words) = self.messages.pop_front() else {
            return;
        };
        let name = self.name();
        let block = path(MESSAGES);
        if layer.attach(&block, MESSAGE, &name) {
            let words_of = in_block(MESSAGES, &format!("{name}.{MESSAGE_WORDS}"));
            layer.say(&words_of, &words);
            self.shown_messages.insert(0, name);
        } else {
            warn!("a message cannot be shown: {words}");
        }
    }

    fn show_objectives(&mut self, layer: &mut Layer) {
        self.shown_objectives.retain(|name| {
            let name = in_block(OBJECTIVES, name);
            let stays = layer.player().find(&name).is_some_and(|node| node.plays());
            if !stays {
                layer.detach(&name);
            }
            stays
        });
        let Some(way) = WAYS.get(self.shown_objectives.len()) else {
            return;
        };
        let Some(words) = self.objectives.pop_front() else {
            return;
        };
        let name = self.name();
        let whole = in_block(OBJECTIVES, &name);
        if !layer.attach(&path(OBJECTIVES), OBJECTIVE, &name) {
            warn!("an objective cannot be shown: {words}");
            return;
        }
        let place = in_block(OBJECTIVES, OBJECTIVE_PLACE);
        let place = layer.player().find(&place).map(|node| node.matrix.0[5]);
        // silent-ok: a movie without that one has its objectives at the top of the block.
        layer.set_y(&whole, place.unwrap_or(0.0));
        layer.say(&format!("{whole}.{OBJECTIVE_WORDS}"), &words);
        layer.change().go_to(&whole, way, true);
        self.shown_objectives.insert(0, name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objectives::ObjectiveText;
    use std::{collections::BTreeMap, sync::Arc, time::Duration};
    use ui::{
        Library,
        movie::{
            Change, Command, Field, Frame, Movie, Part, PartId, Place, Timeline, player::Node,
            text::Align,
        },
    };

    fn add(depth: u16, part: PartId, name: &str) -> Change {
        let place = Place {
            part: Some(part),
            name: Some(name.into()),
            ..Place::default()
        };
        Change::Add(depth, place)
    }

    fn field() -> Part {
        Part::Field(Field {
            bounds: Default::default(),
            face: None,
            face_name: None,
            height: 20.0,
            colour: [1.0; 4],
            align: Align::Left,
            left: 0.0,
            right: 0.0,
            indent: 0.0,
            leading: 0.0,
            text: String::new(),
            is_html: false,
            wraps: false,
            has_lines: false,
            grows: false,
            is_read_only: true,
            longest: None,
        })
    }

    fn holds(children: Vec<Change>) -> Part {
        let frame = Frame {
            changes: children,
            ..Frame::default()
        };
        Part::Clip(Timeline {
            frames: vec![frame],
        })
    }

    /// Frames with their labels and what they do. The first one holds the children.
    fn plays(children: Vec<Change>, frames: &[(&str, &[Command])]) -> Part {
        let mut children = Some(children);
        let frames = frames.iter().map(|(label, commands)| Frame {
            label: (!label.is_empty()).then(|| (*label).into()),
            changes: children.take().unwrap_or_default(),
            commands: commands.to_vec(),
            ..Frame::default()
        });
        Part::Clip(Timeline {
            frames: frames.collect(),
        })
    }

    /// A small movie with the names of the real one.
    fn movie() -> Movie {
        let stop: &[Command] = &[Command::Stop];
        let parts = BTreeMap::from([
            (1, field()),
            (2, holds(vec![add(1, 1, "tf1")])),
            (3, holds(vec![add(1, 1, "TextFieldInstance")])),
            (
                4,
                plays(
                    vec![add(1, 2, "TextFieldClip")],
                    &[("FadeIn", &[]), ("", stop), ("FadeOut", &[]), ("", stop)],
                ),
            ),
            (
                5,
                plays(
                    vec![add(1, 3, "ObjectiveTextFieldInstance")],
                    &[
                        ("", stop),
                        ("OutToPositionOne", &[Command::Play]),
                        ("OutToPositionTwo", &[Command::Play]),
                        ("OutToPositionThree", &[Command::Play]),
                        ("", &[]),
                    ],
                ),
            ),
            (6, holds(vec![])),
            (7, holds(vec![add(1, 5, OBJECTIVE_PLACE)])),
            (8, holds(vec![add(1, 6, MESSAGES), add(2, 7, OBJECTIVES)])),
        ]);
        let names = [(MESSAGE, 4), (OBJECTIVE, 5)];
        Movie {
            stage: Default::default(),
            frames_per_second: 10.0,
            background: None,
            parts,
            names: names.map(|(name, id)| (name.to_owned(), id)).into(),
            imports: Vec::new(),
            middles: BTreeMap::new(),
            main: Timeline {
                frames: vec![Frame {
                    changes: vec![add(1, 8, super::super::ROOT)],
                    ..Frame::default()
                }],
            },
            unread: BTreeMap::new(),
        }
    }

    fn game() -> App {
        let mut library = Library::default();
        library.add(MOVIE, movie());
        let mut screen = Screen::default();
        screen.set_library(Arc::new(library));
        assert!(screen.open(MOVIE, 0).is_some());
        let mut app = App::new();
        app.insert_resource(screen)
            .init_resource::<Notices>()
            .init_resource::<Time<Real>>()
            .add_message::<ObjectiveNotice>()
            .add_systems(Update, (take, show).chain());
        app
    }

    /// Lets a tenth of a second go by, which is a frame of the movie.
    fn step(app: &mut App) {
        let mut time = app.world_mut().resource_mut::<Time<Real>>();
        time.advance_by(Duration::from_millis(100));
        app.update();
        let mut screen = app.world_mut().resource_mut::<Screen>();
        screen.layer_mut(MOVIE).unwrap().change().advance();
    }

    fn words(app: &App, block: &str, field: &str) -> Vec<String> {
        let screen = app.world().resource::<Screen>();
        let block = screen.layer(MOVIE).unwrap().player().find(&path(block));
        let said = |node: &Node| node.find(field).and_then(|field| field.text.clone());
        block
            .unwrap()
            .children()
            .filter_map(|(_, node)| said(node))
            .collect()
    }

    fn said(app: &App) -> Vec<String> {
        words(app, MESSAGES, MESSAGE_WORDS)
    }

    #[test]
    fn messages_come_one_after_another_and_go() {
        let mut app = game();
        for message in ["Gold", "Gold", "Bread"] {
            let notice = ObjectiveNotice::words(message.into());
            app.world_mut().write_message(notice);
        }
        step(&mut app);
        assert_eq!(said(&app), ["Gold"]);
        let mut most = 0;
        for _ in 0..40 {
            step(&mut app);
            most = most.max(said(&app).len());
        }
        assert_eq!((said(&app).len(), most), (0, 2));
        // After a while the same words are news again.
        for _ in 0..20 {
            step(&mut app);
        }
        app.world_mut()
            .write_message(ObjectiveNotice::words("Bread".into()));
        step(&mut app);
        assert_eq!(said(&app), ["Bread"]);
    }

    #[test]
    fn three_objectives_are_seen_at_once() {
        let mut app = game();
        for number in 0..4 {
            let text = ObjectiveText {
                quest: Some("Test".into()),
                objective: number.to_string(),
            };
            let notice = ObjectiveNotice::new(ObjectiveChange::Completed, text);
            app.world_mut().write_message(notice);
        }
        let mut seen = Vec::new();
        let mut most = 0;
        for _ in 0..30 {
            step(&mut app);
            let now = words(&app, OBJECTIVES, OBJECTIVE_WORDS);
            most = most.max(now.len());
            seen.extend(now);
        }
        seen.dedup();
        for number in 0..4 {
            assert!(seen.contains(&format!("Completed: {number}")), "{seen:?}");
        }
        assert!(most <= 3, "{most}");
        assert!(words(&app, OBJECTIVES, OBJECTIVE_WORDS).is_empty());
    }
}
