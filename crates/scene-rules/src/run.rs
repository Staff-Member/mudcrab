//! A scene that plays. One step goes by in a frame, as in the original.

use crate::record::{Scene, What};

/// What the game has to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    PhaseBegins(usize),
    PhaseEnds(usize),
    /// The action with this place in the record begins, or is over whatever it still does.
    Begins(usize),
    Ends(usize),
    /// The scene is over.
    Over,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Doing {
    action: usize,
    /// Seconds since it began.
    passed: f32,
    is_done: bool,
}

/// Where a scene is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Run {
    phase: usize,
    is_active: bool,
    doing: Vec<Doing>,
    is_over: bool,
}

/// The two condition lists of a phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Starts(usize),
    Completes(usize),
}

impl Run {
    pub fn is_over(&self) -> bool {
        self.is_over
    }

    /// The phase that it is in, from 0.
    pub fn phase(&self) -> usize {
        self.phase
    }

    /// The places of the actions that are not done yet.
    pub fn goes_on(&self) -> impl Iterator<Item = usize> + '_ {
        let open = self.doing.iter().filter(|doing| !doing.is_done);
        open.map(|doing| doing.action)
    }

    /// Something that somebody did for the scene is done: a line is said, a package is through.
    pub fn done(&mut self, action: usize) {
        for doing in &mut self.doing {
            doing.is_done |= doing.action == action;
        }
    }

    /// Goes on by `seconds`. `holds` says whether the conditions of a phase hold; one without
    /// conditions of this kind is not asked about.
    pub fn step(
        &mut self,
        scene: &Scene,
        seconds: f32,
        mut holds: impl FnMut(Ask) -> bool,
    ) -> Vec<Event> {
        let mut events = Vec::new();
        if self.is_over {
            return events;
        }
        let Some(phase) = scene.phases.get(self.phase) else {
            self.end(&mut events);
            return events;
        };
        // Also those that go on from the phase before.
        for doing in &mut self.doing {
            doing.passed += seconds;
            if let What::Waits(wait) = scene.actions[doing.action].what {
                doing.is_done |= doing.passed >= wait;
            }
        }
        if !self.is_active {
            if phase.starts.is_some() && !holds(Ask::Starts(self.phase)) {
                // It is left out, with what would only begin in it.
                self.next(scene, &mut events);
                return events;
            }
            self.is_active = true;
            events.push(Event::PhaseBegins(self.phase));
            for (at, action) in scene.actions.iter().enumerate() {
                let [first, last] = action.phases;
                let is_new = self.doing.iter().all(|doing| doing.action != at);
                if (first..=last).contains(&self.phase) && is_new {
                    events.push(Event::Begins(at));
                    self.doing.push(Doing {
                        action: at,
                        passed: 0.0,
                        is_done: false,
                    });
                }
            }
            return events;
        }
        let is_complete = if phase.completes.is_some() {
            holds(Ask::Completes(self.phase))
        } else {
            // Longer actions do not hold it back.
            self.doing
                .iter()
                .all(|doing| doing.is_done || scene.actions[doing.action].phases[1] != self.phase)
        };
        if is_complete {
            events.push(Event::PhaseEnds(self.phase));
            self.next(scene, &mut events);
        }
        events
    }

    /// Ends it before its time.
    pub fn stop(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        if !self.is_over {
            self.end(&mut events);
        }
        events
    }

    fn next(&mut self, scene: &Scene, events: &mut Vec<Event>) {
        self.phase += 1;
        self.is_active = false;
        let phase = self.phase;
        self.doing.retain(|doing| {
            let goes_on = scene.actions[doing.action].phases[1] >= phase;
            if !goes_on {
                events.push(Event::Ends(doing.action));
            }
            goes_on
        });
        if phase >= scene.phases.len() {
            self.end(events);
        }
    }

    fn end(&mut self, events: &mut Vec<Event>) {
        let doing = std::mem::take(&mut self.doing);
        events.extend(doing.iter().map(|doing| Event::Ends(doing.action)));
        events.push(Event::Over);
        self.is_over = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{Action, Phase, Speaks};

    fn action(phases: [usize; 2], what: What) -> Action {
        Action {
            alias: 0,
            number: 1,
            phases,
            what,
        }
    }

    fn line() -> What {
        What::Speaks(Speaks {
            topic: Some(1),
            listener: None,
            again: None,
            turns: false,
        })
    }

    #[test]
    fn a_phase_waits_for_what_ends_in_it() {
        let scene = Scene {
            phases: vec![Phase::default(), Phase::default()],
            actions: vec![
                action([0, 0], line()),
                action([0, 1], What::Waits(3.0)),
                action([1, 1], line()),
            ],
            ..Scene::default()
        };
        let mut run = Run::default();
        let step = |run: &mut Run| run.step(&scene, 1.0, |_| unreachable!());
        let begins = vec![Event::PhaseBegins(0), Event::Begins(0), Event::Begins(1)];
        assert_eq!(step(&mut run), begins);
        assert_eq!(step(&mut run), vec![]);
        run.done(0);
        // The timer goes on into the next phase.
        assert_eq!(step(&mut run), vec![Event::PhaseEnds(0), Event::Ends(0)]);
        let begins = vec![Event::PhaseBegins(1), Event::Begins(2)];
        assert_eq!(step(&mut run), begins);
        run.done(2);
        let ends = [1, 2].map(Event::Ends);
        let all = [&[Event::PhaseEnds(1)], &ends[..], &[Event::Over]].concat();
        assert_eq!(step(&mut run), all);
        assert!(run.is_over() && step(&mut run).is_empty());
    }

    #[test]
    fn a_timer_goes_on_while_the_next_phase_begins() {
        let scene = Scene {
            phases: vec![Phase::default(), Phase::default()],
            actions: vec![action([0, 1], What::Waits(2.0))],
            ..Scene::default()
        };
        let mut run = Run::default();
        let mut step = |seconds| run.step(&scene, seconds, |_| unreachable!());
        assert_eq!(step(0.0).len(), 2);
        assert_eq!(step(1.0), vec![Event::PhaseEnds(0)]);
        assert_eq!(step(1.0), vec![Event::PhaseBegins(1)]);
        assert_eq!(step(0.0).last(), Some(&Event::Over));
    }

    #[test]
    fn conditions_skip_a_phase_and_complete_another() {
        let place = Some((*b"NEXT", 0));
        let scene = Scene {
            phases: vec![
                Phase {
                    starts: place,
                    completes: None,
                },
                Phase {
                    starts: None,
                    completes: place,
                },
            ],
            actions: vec![action([0, 0], line()), action([1, 1], line())],
            ..Scene::default()
        };
        let mut run = Run::default();
        assert!(run.step(&scene, 1.0, |_| false).is_empty());
        assert_eq!(run.phase(), 1);
        let begins = vec![Event::PhaseBegins(1), Event::Begins(1)];
        assert_eq!(run.step(&scene, 1.0, |_| false), begins);
        // What is said does not matter as long as the conditions do not hold.
        run.done(1);
        assert!(run.step(&scene, 1.0, |_| false).is_empty());
        let ends = vec![Event::PhaseEnds(1), Event::Ends(1), Event::Over];
        assert_eq!(run.step(&scene, 1.0, |_| true), ends);
    }

    #[test]
    fn a_scene_that_is_stopped_lets_everybody_go() {
        let scene = Scene {
            phases: vec![Phase::default()],
            actions: vec![action([0, 0], line())],
            ..Scene::default()
        };
        let mut run = Run::default();
        run.step(&scene, 0.0, |_| true);
        assert_eq!(run.stop(), vec![Event::Ends(0), Event::Over]);
        assert!(run.stop().is_empty());
    }
}
