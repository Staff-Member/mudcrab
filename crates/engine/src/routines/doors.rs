//! The ways from one place of the world to another, through its doors.

use super::planner::{Space, Stand};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
};

/// Nobody goes through more doors than this to get somewhere.
const MOST_DOORS: u32 = 8;

/// One side of a door.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Door {
    /// Where the door is.
    pub at: Stand,
    /// Where somebody comes out who goes through it.
    pub leads_to: Stand,
}

/// How many doors are between each place and one goal.
type Distances = Rc<HashMap<Space, u32>>;

#[derive(Default)]
pub struct Doors {
    from: HashMap<Space, Vec<Door>>,
    into: HashMap<Space, Vec<Space>>,
    distances: RefCell<HashMap<Space, Distances>>,
}

impl Doors {
    pub fn add(&mut self, door: Door) {
        // A door within one place saves no way that the ground does not have as well.
        if door.at.space == door.leads_to.space {
            return;
        }
        self.from.entry(door.at.space).or_default().push(door);
        let into = self.into.entry(door.leads_to.space).or_default();
        if !into.contains(&door.at.space) {
            into.push(door.at.space);
        }
    }

    fn distances(&self, goal: Space) -> Distances {
        if let Some(known) = self.distances.borrow().get(&goal) {
            return known.clone();
        }
        let mut found = HashMap::from([(goal, 0)]);
        let mut next = VecDeque::from([(goal, 0)]);
        while let Some((space, doors)) = next.pop_front() {
            if doors == MOST_DOORS {
                continue;
            }
            for before in self.into.get(&space).into_iter().flatten() {
                if !found.contains_key(before) {
                    found.insert(*before, doors + 1);
                    next.push_back((*before, doors + 1));
                }
            }
        }
        let found = Rc::new(found);
        self.distances.borrow_mut().insert(goal, found.clone());
        found
    }

    /// The door to take from here to get to another place: the nearest one on a shortest way.
    pub fn first(&self, from: &Stand, goal: Space) -> Option<Door> {
        let distances = self.distances(goal);
        let left = distances.get(&from.space)?.checked_sub(1)?;
        let doors = self.from.get(&from.space)?.iter();
        let onward = doors.filter(|door| distances.get(&door.leads_to.space) == Some(&left));
        let far = |door: &Door| {
            let way = [0, 1, 2].map(|axis| door.at.at[axis] - from.at[axis]);
            way.iter().map(|along| along * along).sum::<f32>()
        };
        onward
            .min_by(|one, other| far(one).total_cmp(&far(other)))
            .copied()
    }

    /// The last door on the way, whose other side somebody comes out of.
    pub fn last(&self, from: &Stand, goal: Space) -> Option<Door> {
        let mut here = *from;
        for _ in 0..MOST_DOORS {
            let door = self.first(&here, goal)?;
            if door.leads_to.space == goal {
                return Some(door);
            }
            here = door.leads_to;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stand(space: Space, x: f32) -> Stand {
        Stand {
            space,
            at: [x, 0.0, 0.0],
            heading: None,
            reference: 0,
        }
    }

    #[test]
    fn people_take_the_near_door_on_the_short_way() {
        let (home, town, inn) = (Space::Interior(1), Space::World(2), Space::Interior(3));
        let cellar = Space::Interior(4);
        let mut doors = Doors::default();
        for (from, x, into, out) in [
            (home, 5.0, town, 100.0),
            (home, 1.0, cellar, 0.0),
            (cellar, 0.0, town, 900.0),
            (town, 100.0, home, 5.0),
            (town, 140.0, inn, 7.0),
            (town, 800.0, inn, 9.0),
            (inn, 7.0, town, 140.0),
        ] {
            doors.add(Door {
                at: stand(from, x),
                leads_to: stand(into, out),
            });
        }
        let first = doors.first(&stand(home, 0.0), inn).unwrap();
        assert_eq!((first.at.at[0], first.leads_to.space), (5.0, town));
        // They come out at the door next to where they left the house.
        assert_eq!(
            doors.last(&stand(home, 0.0), inn).unwrap().leads_to.at[0],
            7.0
        );
        assert_eq!(
            doors.last(&stand(town, 790.0), inn).unwrap().leads_to.at[0],
            9.0
        );
        assert!(doors.first(&stand(home, 0.0), home).is_none());
        assert!(
            doors
                .first(&stand(home, 0.0), Space::Interior(77))
                .is_none()
        );
    }
}
