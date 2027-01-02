//! Plays a movie: what is where in each frame. It knows clips, names and "play, stop, go to", and
//! nothing of what the menu is for.

use crate::{
    Change, Command, Field, Frame, Matrix, Movie, Part, Place, Shape,
    library::{Found, Library},
    text,
    timeline::{Filter, Timeline, Tint},
};
use std::{collections::BTreeMap, sync::Arc};
use swf::BlendMode;

/// How many jumps one frame can make before the rest is left out.
const MOST_JUMPS: usize = 8;

/// Something on the stage.
#[derive(Debug, Clone)]
pub struct Node {
    pub what: Found,
    pub name: Option<String>,
    pub matrix: Matrix,
    pub tint: Tint,
    pub turned: f32,
    pub cuts_to: Option<u16>,
    pub filters: Vec<Filter>,
    pub blend: BlendMode,
    pub is_visible: bool,
    /// What a text field says, once somebody has said something.
    pub text: Option<String>,
    /// The game has moved or tinted it, so the timeline no longer does.
    is_taken: bool,
    /// How far it was moved down from its own place.
    moved_down: f32,
    clip: Option<Clip>,
}

#[derive(Debug, Clone, Default)]
struct Clip {
    frame: usize,
    plays: bool,
    /// By their depths, the lowest first.
    children: BTreeMap<u16, Node>,
}

impl Node {
    fn new(what: Found) -> Self {
        let clip = matches!(what.part(), Some(Part::Clip(_)));
        Self {
            what,
            name: None,
            matrix: Matrix::ONE,
            tint: Tint::NONE,
            turned: 0.0,
            cuts_to: None,
            filters: Vec::new(),
            blend: BlendMode::Normal,
            is_visible: true,
            text: None,
            is_taken: false,
            moved_down: 0.0,
            clip: clip.then(Clip::default),
        }
    }

    /// Forgets what later frames did to it, before the frames up to an earlier one place it anew.
    fn begin_again(&mut self) {
        (self.cuts_to, self.turned) = (None, 0.0);
        if self.is_taken {
            return;
        }
        (self.matrix, self.tint) = (Matrix::ONE, Tint::NONE);
        (self.blend, self.is_visible) = (BlendMode::Normal, true);
        self.filters.clear();
    }

    fn follow(&mut self, place: &Place) {
        if let Some(name) = &place.name {
            self.name = Some(name.clone());
        }
        self.cuts_to = place.cuts_to.or(self.cuts_to);
        self.turned = place.turned.unwrap_or(self.turned);
        if self.is_taken {
            return;
        }
        self.matrix = place.matrix.unwrap_or(self.matrix);
        self.tint = place.tint.unwrap_or(self.tint);
        self.blend = place.blend.unwrap_or(self.blend);
        self.is_visible = place.is_visible.unwrap_or(self.is_visible);
        if let Some(filters) = &place.filters {
            self.filters.clone_from(filters);
        }
    }

    /// The frame that the clip shows, counted from 0.
    pub fn frame(&self) -> Option<usize> {
        self.clip.as_ref().map(|clip| clip.frame)
    }

    /// Whether the clip is at a label or behind it.
    pub fn has_passed(&self, label: &str) -> bool {
        let Some(Part::Clip(timeline)) = self.what.part() else {
            return false;
        };
        let (label, now) = (timeline.frame(label), self.frame());
        label.zip(now).is_some_and(|(label, now)| now >= label)
    }

    pub fn plays(&self) -> bool {
        self.clip.as_ref().is_some_and(|clip| clip.plays)
    }

    /// What lies in the clip, the lowest first.
    pub fn children(&self) -> impl Iterator<Item = (u16, &Self)> {
        let clip = self.clip.iter();
        clip.flat_map(|clip| clip.children.iter().map(|(depth, node)| (*depth, node)))
    }

    fn timeline(&self) -> Option<(Found, usize)> {
        match self.what.part() {
            Some(Part::Clip(clip)) => Some((self.what.clone(), clip.frames.len())),
            _ => None,
        }
    }

    /// Put it here. The timeline leaves it alone from now on.
    pub fn take(&mut self) -> &mut Self {
        self.is_taken = true;
        self
    }

    /// Moves it down from its own place, and not from where it was moved to before. `false` if it is
    /// there already.
    pub fn move_down(&mut self, by: f32) -> bool {
        let is_new = self.moved_down != by;
        if is_new {
            self.take().matrix.0[5] += by - self.moved_down;
            self.moved_down = by;
        }
        is_new
    }

    /// How far the last row of a text field lies below its first, in the space that the field lies
    /// in.
    pub fn text_drop(&self, library: &Library) -> Option<f32> {
        let Some(Part::Field(field)) = self.what.part() else {
            return None;
        };
        let words = self.text.as_deref().unwrap_or(&field.text);
        let letters = text::lay_out(library, &self.what.movie, field, words);
        let y = |at| self.matrix.apply(at)[1];
        Some(y(letters.last()?.at) - y(letters.first()?.at))
    }

    /// The left end of the first row of a text field, in the space that the field lies in.
    pub fn text_begin(&self, library: &Library) -> Option<f32> {
        let Some(Part::Field(field)) = self.what.part() else {
            return None;
        };
        let words = self.text.as_deref().unwrap_or(&field.text);
        let letters = text::lay_out(library, &self.what.movie, field, words);
        let first = letters.first()?;
        Some(self.matrix.apply(first.at)[0])
    }

    /// About where the last row of a text field ends, in the space that the field lies in.
    pub fn text_end(&self, library: &Library) -> Option<f32> {
        let Some(Part::Field(field)) = self.what.part() else {
            return None;
        };
        let words = self.text.as_deref().unwrap_or(&field.text);
        let letters = text::lay_out(library, &self.what.movie, field, words);
        let [x, y] = letters.last()?.at;
        Some(self.matrix.apply([x + field.height * 0.5, y])[0])
    }

    /// The shape that it shows, if it is one.
    pub fn shape(&self) -> Option<&Shape> {
        match self.what.part() {
            Some(Part::Shape(shape)) => Some(shape),
            _ => None,
        }
    }

    /// Where a text field lies and where it ends on the right, in the space that it lies in.
    pub fn right_end(&self) -> Option<(f32, f32)> {
        let Some(Part::Field(field)) = self.what.part() else {
            return None;
        };
        let [end, _] = self.matrix.apply([field.bounds.max[0], 0.0]);
        Some((self.matrix.0[4], end))
    }

    /// Lets a text field say something. `false` if it says that already or is no text field.
    pub fn say(&mut self, words: &str) -> bool {
        let Some(Part::Field(field)) = self.what.part() else {
            return false;
        };
        let words = field.dressed(words);
        let is_new = self.text.as_ref() != Some(&words);
        if is_new {
            self.text = Some(words);
        }
        is_new
    }

    fn child(&self, name: &str) -> Option<&Self> {
        let mut children = self.clip.as_ref()?.children.values();
        children.find(|child| is_called(child, name))
    }

    fn child_mut(&mut self, name: &str) -> Option<&mut Self> {
        let mut children = self.clip.as_mut()?.children.values_mut();
        children.find(|child| is_called(child, name))
    }

    /// Something in the clip by the names on the way to it, with dots between them.
    pub fn find(&self, path: &str) -> Option<&Self> {
        path.split('.')
            .try_fold(self, |node, name| node.child(name))
    }

    pub fn find_mut(&mut self, path: &str) -> Option<&mut Self> {
        path.split('.')
            .try_fold(self, |node, name| node.child_mut(name))
    }
}

fn is_called(node: &Node, name: &str) -> bool {
    let known = node.name.as_deref();
    known.is_some_and(|known| known.eq_ignore_ascii_case(name))
}

/// A movie that runs.
#[derive(Debug, Clone)]
pub struct Player {
    library: Arc<Library>,
    movie: Arc<Movie>,
    /// The stage itself.
    main: Stage,
}

/// The main timeline is a clip without a number.
#[derive(Debug, Clone)]
struct Stage {
    root: Node,
}

/// One thing to draw, the lowest first.
#[derive(Debug, Clone)]
pub enum Draw<'a> {
    Part {
        what: &'a Found,
        matrix: Matrix,
        tint: Tint,
        turned: f32,
    },
    Field {
        what: &'a Found,
        field: &'a Field,
        /// What it says instead of its first text.
        text: Option<&'a str>,
        matrix: Matrix,
        tint: Tint,
    },
    /// What comes until `MaskEnds` is the shape that everything until `CutEnds` is cut to.
    Mask,
    MaskEnds,
    CutEnds,
    /// What comes until `GroupEnds` is drawn as one picture first.
    Group {
        filters: &'a [Filter],
        blend: BlendMode,
        /// For the picture with its filters.
        tint: Tint,
    },
    GroupEnds,
}

/// The number that the stage itself has. Parts count from 1.
const STAGE: crate::PartId = 0;

impl Player {
    pub fn new(library: Arc<Library>, movie: &Arc<Movie>) -> Self {
        let root = Node {
            clip: Some(Clip::default()),
            ..Node::new(Found {
                movie: movie.clone(),
                id: STAGE,
            })
        };
        let mut player = Self {
            library,
            movie: movie.clone(),
            main: Stage { root },
        };
        begin(&player.library, &mut player.main.root, &movie.main);
        player
    }

    pub fn movie(&self) -> &Arc<Movie> {
        &self.movie
    }

    pub fn library(&self) -> &Library {
        &self.library
    }

    pub fn root(&self) -> &Node {
        &self.main.root
    }

    pub fn find(&self, path: &str) -> Option<&Node> {
        self.main.root.find(path)
    }

    pub fn find_mut(&mut self, path: &str) -> Option<&mut Node> {
        self.main.root.find_mut(path)
    }

    /// Where something lies on the stage.
    pub fn place(&self, path: &str) -> Option<[f32; 2]> {
        let begin = (&self.main.root, Matrix::ONE);
        let (_, matrix) = path.split('.').try_fold(begin, |(node, matrix), name| {
            let child = node.child(name)?;
            Some((child, matrix.after(&child.matrix)))
        })?;
        Some([matrix.0[4], matrix.0[5]])
    }

    /// One frame of the movie goes by. Answers whether anything played.
    pub fn advance(&mut self) -> bool {
        let movie = self.movie.clone();
        advance(&self.library, &mut self.main.root, Some(&movie.main))
    }

    /// Let a clip go to a label and play or stop there. `false` if there is no such place.
    pub fn go_to(&mut self, path: &str, label: &str, plays: bool) -> bool {
        self.jump_to(path, plays, |timeline| timeline.frame(label))
    }

    fn jump_to(
        &mut self,
        path: &str,
        plays: bool,
        frame: impl FnOnce(&Timeline) -> Option<usize>,
    ) -> bool {
        let library = self.library.clone();
        let Some(node) = self.find_mut(path) else {
            return false;
        };
        let Some((what, _)) = node.timeline() else {
            return false;
        };
        let Some(Part::Clip(timeline)) = what.part() else {
            return false;
        };
        let Some(frame) = frame(timeline) else {
            return false;
        };
        jump(&library, node, timeline, frame, plays);
        true
    }

    /// The same by the number of the frame, counted from 0.
    pub fn go_to_frame(&mut self, path: &str, frame: usize, plays: bool) -> bool {
        self.jump_to(path, plays, |timeline| {
            (frame < timeline.frames.len()).then_some(frame)
        })
    }

    /// Lets a clip stand in its last frame.
    pub fn go_to_end(&mut self, path: &str) -> bool {
        self.jump_to(path, false, |timeline| timeline.frames.len().checked_sub(1))
    }

    /// Lets a clip stand between two labels, at `part` of the way from the first to the second.
    /// `false` if it stands there already or has no such labels.
    pub fn go_between(&mut self, path: &str, [from, to]: [&str; 2], part: f32) -> bool {
        let stands = self.find(path).filter(|node| !node.plays());
        let now = stands.and_then(Node::frame);
        self.jump_to(path, false, |timeline| {
            let (from, to) = (timeline.frame(from)?, timeline.frame(to)?);
            let way = (to as f32 - from as f32) * part.clamp(0.0, 1.0);
            let frame = (from as f32 + way).round() as usize;
            (now != Some(frame)).then_some(frame)
        })
    }

    /// Let one thing in a clip be seen only where another in the same clip is.
    /// `false` if one of them is missing.
    pub fn cut(&mut self, path: &str, cut: &str, by: &str) -> bool {
        let Some(clip) = self.find_mut(path).and_then(|node| node.clip.as_mut()) else {
            return false;
        };
        let mut children = clip.children.iter();
        let last = children.find(|(_, child)| is_called(child, cut));
        let last = last.map(|(depth, _)| *depth);
        let mut children = clip.children.values_mut();
        let by = children.find(|child| is_called(child, by));
        if let (Some(by), true) = (by, last.is_some()) {
            by.cuts_to = last;
            return true;
        }
        false
    }

    /// Put a part that the movie knows by name into a clip, over all that is there. Answers its depth.
    pub fn attach(&mut self, path: &str, part: &str, name: &str) -> Option<u16> {
        let library = self.library.clone();
        let parent = match path {
            "" => &mut self.main.root,
            path => self.main.root.find_mut(path)?,
        };
        let what = library.named(&parent.what.movie, part)?;
        let clip = parent.clip.as_mut()?;
        let highest = clip.children.keys().next_back().copied();
        // Timelines of these movies stay far below, and never touch what was put in up here.
        let depth = highest.unwrap_or(0).max(0x7FFF).checked_add(1)?;
        let mut node = make(&library, what);
        node.name = Some(name.to_owned());
        clip.children.insert(depth, node);
        Some(depth)
    }

    /// Take something away. `false` if it is not there.
    pub fn detach(&mut self, path: &str) -> bool {
        let (parent, name) = path.rsplit_once('.').unwrap_or(("", path));
        let parent = match parent {
            "" => Some(&mut self.main.root),
            parent => self.main.root.find_mut(parent),
        };
        let Some(clip) = parent.and_then(|parent| parent.clip.as_mut()) else {
            return false;
        };
        let mut children = clip.children.iter();
        let found = children.find(|(_, child)| is_called(child, name));
        let found = found.map(|(depth, _)| *depth);
        found.is_some_and(|depth| clip.children.remove(&depth).is_some())
    }

    /// Everything to draw now, in its order.
    pub fn draws(&self) -> Vec<Draw<'_>> {
        let mut draws = Vec::new();
        draw(&self.main.root, Matrix::ONE, Tint::NONE, &mut draws);
        draws
    }
}

impl Tint {
    /// First `inner`, then this one.
    #[must_use]
    pub fn after(&self, inner: &Self) -> Self {
        let each = std::array::from_fn(|index| {
            let times = self.times[index] * inner.times[index];
            let plus = self.times[index] * inner.plus[index] + self.plus[index];
            (times, plus)
        });
        Self {
            times: each.map(|(times, _): (f32, f32)| times),
            plus: each.map(|(_, plus)| plus),
        }
    }
}

fn make(library: &Library, what: Found) -> Node {
    let mut node = Node::new(what);
    if let Some(Part::Clip(timeline)) = node.what.clone().part() {
        begin(library, &mut node, timeline);
    }
    node
}

/// The first frame of a clip that has just appeared. It plays if there is more than one.
fn begin(library: &Library, node: &mut Node, timeline: &Timeline) {
    if let Some(clip) = &mut node.clip {
        clip.plays = timeline.frames.len() > 1;
    }
    show(library, node, timeline, 0);
}

/// Place what a frame changes.
fn change(library: &Library, node: &mut Node, frame: &Frame) {
    let movie = node.what.movie.clone();
    let Some(clip) = &mut node.clip else {
        return;
    };
    for change in &frame.changes {
        let (depth, place) = match change {
            Change::Add(depth, place) | Change::Alter(depth, place) => (*depth, place),
            Change::Remove(depth) => {
                clip.children.remove(depth);
                continue;
            }
        };
        let part = place.part.and_then(|part| library.part(&movie, part));
        if let Some(what) = part {
            let stays = clip.children.get(&depth);
            let stays = stays.is_some_and(|node| node.what.is(&what));
            if !stays {
                let mut node = make(library, what);
                // Another part at the same place keeps what the place was.
                if let (Change::Alter(..), Some(old)) = (change, clip.children.get(&depth)) {
                    node.name.clone_from(&old.name);
                    (node.matrix, node.tint) = (old.matrix, old.tint);
                    (node.cuts_to, node.blend) = (old.cuts_to, old.blend);
                    (node.is_visible, node.turned) = (old.is_visible, old.turned);
                    node.filters.clone_from(&old.filters);
                }
                clip.children.insert(depth, node);
            }
        }
        if let Some(node) = clip.children.get_mut(&depth) {
            node.follow(place);
        }
    }
}

/// The frame that is next, with its changes and commands.
fn show(library: &Library, node: &mut Node, timeline: &Timeline, frame: usize) {
    let mut next = Some(frame);
    for _ in 0..MOST_JUMPS {
        let Some(at) = next.take() else { return };
        let Some(frame) = timeline.frames.get(at) else {
            return;
        };
        if let Some(clip) = &mut node.clip {
            clip.frame = at;
        }
        change(library, node, frame);
        let Some(clip) = &mut node.clip else { return };
        let mut goal = None;
        for command in &frame.commands {
            let to = match command {
                Command::Play | Command::Stop => {
                    clip.plays = matches!(command, Command::Play);
                    continue;
                }
                Command::Next => Some(at + 1),
                Command::Previous => at.checked_sub(1),
                Command::GoTo(frame) => Some(usize::from(*frame)),
                Command::GoToLabel(label) => timeline.frame(label),
            };
            goal = to;
            if goal.is_some() {
                // Going somewhere stops there unless the script says to play after it.
                clip.plays = false;
            }
        }
        let Some(goal) = goal.filter(|goal| *goal != at && *goal < timeline.frames.len()) else {
            return;
        };
        // The commands of the frames between are left out, and those of the goal are not.
        let plays = clip.plays;
        place_up_to(library, node, timeline, at, goal);
        if let Some(clip) = &mut node.clip {
            clip.plays = plays;
        }
        next = Some(goal);
    }
}

/// The places as they are just before frame `to`, coming from frame `from`.
fn place_up_to(library: &Library, node: &mut Node, timeline: &Timeline, from: usize, to: usize) {
    if to > from {
        for frame in &timeline.frames[from + 1..to] {
            change(library, node, frame);
        }
        return;
    }
    // On the way back only what was not there yet goes. The rest goes on as it is.
    let mut there: BTreeMap<u16, Option<crate::PartId>> = BTreeMap::new();
    for frame in &timeline.frames[..=to] {
        for change in &frame.changes {
            match change {
                Change::Add(depth, place) | Change::Alter(depth, place) => {
                    let part = there.entry(*depth).or_default();
                    *part = place.part.or(*part);
                }
                Change::Remove(depth) => {
                    there.remove(depth);
                }
            }
        }
    }
    let movie = node.what.movie.clone();
    if let Some(clip) = &mut node.clip {
        clip.children.retain(|depth, node| {
            // What the game put in is not the business of the timeline.
            let wanted = there.get(depth).copied().flatten();
            let wanted = wanted.and_then(|part| library.part(&movie, part));
            *depth > 0x7FFF || wanted.is_some_and(|what| node.what.is(&what))
        });
        let placed = clip.children.iter_mut();
        placed
            .filter(|(depth, _)| **depth <= 0x7FFF)
            .for_each(|(_, node)| node.begin_again());
    }
    for frame in &timeline.frames[..to] {
        change_back(library, node, frame, &there);
    }
}

/// Like [`change`], but for things that are still there at the goal only.
fn change_back(
    library: &Library,
    node: &mut Node,
    frame: &Frame,
    there: &BTreeMap<u16, Option<crate::PartId>>,
) {
    let changes = frame.changes.iter().filter(|change| match change {
        Change::Add(depth, place) | Change::Alter(depth, place) => {
            let last = there.get(depth).copied().flatten();
            place.part.is_none() || place.part == last
        }
        Change::Remove(depth) => !there.contains_key(depth),
    });
    let frame = Frame {
        changes: changes.cloned().collect(),
        ..Frame::default()
    };
    change(library, node, &frame);
}

fn jump(library: &Library, node: &mut Node, timeline: &Timeline, to: usize, plays: bool) {
    let from = node.frame().unwrap_or(0);
    if let Some(clip) = &mut node.clip {
        clip.plays = plays;
    }
    if to != from {
        place_up_to(library, node, timeline, from, to);
        show(library, node, timeline, to);
    }
}

fn advance(library: &Library, node: &mut Node, main: Option<&Timeline>) -> bool {
    let what = node.what.clone();
    let timeline = main.or_else(|| match what.part() {
        Some(Part::Clip(timeline)) => Some(timeline),
        _ => None,
    });
    let Some(timeline) = timeline else {
        return false;
    };
    let Some(clip) = &mut node.clip else {
        return false;
    };
    // Whoever appears in this frame begins in the next one.
    let depths: Vec<u16> = clip.children.keys().copied().collect();
    let mut played = clip.plays && timeline.frames.len() > 1;
    if played {
        let at = clip.frame;
        let next = (at + 1) % timeline.frames.len();
        if next == 0 {
            place_up_to(library, node, timeline, at, 0);
        }
        show(library, node, timeline, next);
    }
    let Some(clip) = &mut node.clip else {
        return played;
    };
    for depth in depths {
        if let Some(child) = clip.children.get_mut(&depth) {
            played |= advance(library, child, None);
        }
    }
    played
}

fn draw<'a>(node: &'a Node, matrix: Matrix, tint: Tint, draws: &mut Vec<Draw<'a>>) {
    // Up to which depth each open cut goes.
    let mut cuts: Vec<u16> = Vec::new();
    for (depth, child) in node.children() {
        while cuts.last().is_some_and(|last| *last < depth) {
            cuts.pop();
            draws.push(Draw::CutEnds);
        }
        if let Some(last) = child.cuts_to {
            draws.push(Draw::Mask);
            one(child, matrix, Tint::NONE, draws);
            draws.push(Draw::MaskEnds);
            cuts.push(last);
        } else if child.is_visible {
            one(child, matrix, tint, draws);
        }
    }
    draws.extend(cuts.iter().map(|_| Draw::CutEnds));
}

fn one<'a>(node: &'a Node, matrix: Matrix, tint: Tint, draws: &mut Vec<Draw<'a>>) {
    let (matrix, tint) = (matrix.after(&node.matrix), tint.after(&node.tint));
    // Nothing of it can be seen, and nothing else adds to its alpha.
    if tint.times[3] <= 0.0 && tint.plus[3] <= 0.0 && node.cuts_to.is_none() {
        return;
    }
    let is_group = !node.filters.is_empty() || node.blend != BlendMode::Normal;
    if is_group {
        draws.push(Draw::Group {
            filters: &node.filters,
            blend: node.blend,
            tint,
        });
    }
    let tint = if is_group { Tint::NONE } else { tint };
    match node.what.part() {
        Some(Part::Clip(_)) => draw(node, matrix, tint, draws),
        Some(Part::Field(field)) => draws.push(Draw::Field {
            what: &node.what,
            field,
            text: node.text.as_deref(),
            matrix,
            tint,
        }),
        Some(_) => draws.push(Draw::Part {
            what: &node.what,
            matrix,
            tint,
            turned: node.turned,
        }),
        None => {}
    }
    if is_group {
        draws.push(Draw::GroupEnds);
    }
}
