//! Finds the way from one place to another over the walk maps.

use crate::walk_map::{Beyond, How, WalkMap};
use std::{
    cmp::{Ordering, Reverse},
    collections::{BinaryHeap, HashMap},
    rc::Rc,
    sync::Arc,
};

/// A search that has looked at this many triangles gives up.
const MOST_TRIANGLES: usize = 60_000;
/// People like roads: a unit on one counts as this much.
const ROAD: f32 = 0.7;
/// Nobody likes to get wet.
const WET: f32 = 3.0;
const MOST_ON_A_LINE: usize = 1_000;
const SAME_FLOOR: f32 = 50.0;
/// How many corners ahead a shortcut may lead.
const SHORTCUT: usize = 16;

pub type Point = [f32; 3];

/// Gives the walk maps by their form IDs. `None` is a map that does not exist or is not at hand.
pub trait Maps {
    fn map(&self, id: u32) -> Option<Arc<WalkMap>>;
}

/// A point on a walk map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub map: u32,
    pub triangle: u16,
    pub at: Point,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Node {
    map: u32,
    triangle: u16,
}

/// The line through which a way leaves a triangle, as seen on the way.
#[derive(Debug, Clone, Copy)]
struct Gate {
    left: Point,
    right: Point,
    /// Whether a wall begins at the left and at the right end.
    walls: [bool; 2],
}

/// A corner of a way, and the triangle that it lies on.
#[derive(Debug, Clone, Copy)]
struct Corner {
    at: Point,
    on: Node,
    /// The number of the triangle on the way.
    number: usize,
}

/// A walk map with what the search needs to know besides.
struct Known {
    map: Arc<WalkMap>,
    /// The points where a wall begins.
    walls: Vec<bool>,
}

struct Searched<'a> {
    maps: &'a dyn Maps,
    known: HashMap<u32, Option<Rc<Known>>>,
}

impl Searched<'_> {
    fn get(&mut self, id: u32) -> Option<Rc<Known>> {
        let known = self.known.entry(id).or_insert_with(|| {
            let map = self.maps.map(id)?;
            let mut walls = vec![false; map.points.len()];
            for triangle in &map.triangles {
                for (edge, beyond) in triangle.beyond.iter().enumerate() {
                    if *beyond == Beyond::Nothing {
                        walls[usize::from(triangle.points[edge])] = true;
                        walls[usize::from(triangle.points[(edge + 1) % 3])] = true;
                    }
                }
            }
            Some(Rc::new(Known { map, walls }))
        });
        known.clone()
    }

    /// Where an edge of a triangle leads, if one can walk there, and through which gate.
    fn step(&mut self, known: &Known, node: Node, edge: usize) -> Option<(Node, Gate)> {
        let triangle = known.map.triangles.get(usize::from(node.triangle))?;
        let (first, second) = (triangle.points[edge], triangle.points[(edge + 1) % 3]);
        let [first, second] = [first, second].map(usize::from);
        // Seen from above the corners go round to the left, so the first one is on the right.
        let gate = Gate {
            left: known.map.points[second],
            right: known.map.points[first],
            walls: [known.walls[second], known.walls[first]],
        };
        match triangle.beyond[edge] {
            Beyond::Here(triangle) => Some((
                Node {
                    map: node.map,
                    triangle,
                },
                gate,
            )),
            Beyond::Link(link) if link.how == How::Walk => {
                let next = Node {
                    map: link.map,
                    triangle: link.triangle,
                };
                let there = self.get(link.map)?;
                let back = edge_back(&there.map, next.triangle, node);
                Some((next, back.map_or(gate, |back| common_part(gate, back))))
            }
            // Jumping down and climbing needs the animations for it, and nobody says yet whether a
            // portal is open.
            Beyond::Link(_) | Beyond::Nothing => None,
        }
    }

    /// The triangle with the point `to`, if nothing but dry ground lies on the straight line there,
    /// and the points where that line enters the triangles between.
    fn straight(&mut self, from: Corner, to: Point, radius: f32) -> Option<(Node, Vec<Point>)> {
        let mut node = from.on;
        let mut through = Vec::new();
        for _ in 0..MOST_ON_A_LINE {
            let known = self.get(node.map)?;
            let triangle = known.map.triangles.get(usize::from(node.triangle))?;
            if triangle.water {
                return None;
            }
            let corners = corners(&known.map, &triangle.points);
            let out = (0..3).find(|edge| {
                let (right, left) = (corners[*edge], corners[(edge + 1) % 3]);
                side(right, left, to) < 0.0
                    && side(from.at, to, right) <= 0.0
                    && side(from.at, to, left) >= 0.0
            });
            let Some(edge) = out else {
                // The line may have ended on a floor above or below.
                let on = nearest_in_triangle(to, corners);
                return (length(sub(on, to)) < SAME_FLOOR).then_some((node, through));
            };
            let (next, gate) = self.step(&known, node, edge)?;
            let ends = [(gate.left, gate.walls[0]), (gate.right, gate.walls[1])];
            for (end, wall) in ends {
                let on = nearest_on_line([end[0], end[1], 0.0], flat(from.at), flat(to));
                let near = length(sub(on, flat(end))) < radius * 0.9;
                // Both ends of the line may be close to a wall by themselves.
                let between = !same(on, flat(from.at)) && !same(on, flat(to));
                if wall && near && between {
                    return None;
                }
            }
            through.extend(crossing(from.at, to, gate));
            node = next;
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Cost(f32);

impl Eq for Cost {}

impl PartialOrd for Cost {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Cost {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

struct Reached {
    cost: f32,
    at: Point,
    from: Option<(Node, Gate)>,
    done: bool,
}

/// The nearest point of these maps, no further away than `reach`.
pub fn nearest<'a>(
    maps: impl IntoIterator<Item = (u32, &'a WalkMap)>,
    point: Point,
    reach: f32,
) -> Option<Spot> {
    let mut best = None;
    let mut closest = reach * reach;
    for (id, map) in maps {
        for (at, triangle) in map.triangles.iter().enumerate() {
            let corners = corners(map, &triangle.points);
            let low = |axis: usize| {
                corners
                    .iter()
                    .map(|corner| corner[axis])
                    .fold(f32::MAX, f32::min)
            };
            let high = |axis: usize| {
                corners
                    .iter()
                    .map(|corner| corner[axis])
                    .fold(f32::MIN, f32::max)
            };
            let away = (0..3).map(|axis| {
                (low(axis) - point[axis])
                    .max(point[axis] - high(axis))
                    .max(0.0)
                    .powi(2)
            });
            if away.sum::<f32>() > closest {
                continue;
            }
            let on = nearest_in_triangle(point, corners);
            let away = length_squared(sub(on, point));
            if away <= closest {
                closest = away;
                best = Some(Spot {
                    map: id,
                    triangle: at as u16,
                    at: on,
                });
            }
        }
    }
    best
}

/// The corners of the way with both ends, and between them every point where it enters another
/// triangle, so that the line from each point to the next lies on the ground. `radius` is how far the walker stays from corners, where
/// there is room. `None` if there is no way, or none that a search of a fair size finds.
pub fn find(maps: &dyn Maps, from: Spot, to: Spot, radius: f32) -> Option<Vec<Point>> {
    // silent-ok: whoever asks here only wants to know whether there is a way.
    search(maps, from, to, radius).ok()
}

/// Why a route could not be planned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchFailure {
    /// No usable endpoint, or a walk map was unavailable.
    Missing,
    /// The reachable area was exhausted after this many triangles.
    Unreachable(usize),
    /// The search hit the triangle budget.
    Limit,
}

impl SearchFailure {
    /// Only defer another search when complete data led to substantial work.
    pub fn expensive(self) -> bool {
        matches!(self, Self::Limit | Self::Unreachable(1_000..))
    }
}

/// Like [find], retaining the cause and cost of a failed search.
pub fn search(
    maps: &dyn Maps,
    from: Spot,
    to: Spot,
    radius: f32,
) -> Result<Vec<Point>, SearchFailure> {
    let mut maps = Searched {
        maps,
        known: HashMap::new(),
    };
    let start = Node {
        map: from.map,
        triangle: from.triangle,
    };
    let goal = Node {
        map: to.map,
        triangle: to.triangle,
    };
    let mut reached = HashMap::new();
    reached.insert(
        start,
        Reached {
            cost: 0.0,
            at: from.at,
            from: None,
            done: false,
        },
    );
    let mut open = BinaryHeap::new();
    open.push(Reverse((Cost(0.0), start)));
    let mut looked_at = 0;
    while let Some(Reverse((_, node))) = open.pop() {
        if node == goal {
            let (nodes, gates) = gates(&reached, goal);
            let way = tighten(from.at, to.at, &gates, radius);
            let corner = |(at, node): (Point, usize)| Corner {
                at,
                on: nodes[node],
                number: node,
            };
            let way: Vec<_> = way.into_iter().map(corner).collect();
            return Ok(cut_corners(&mut maps, &way, &gates, radius));
        }
        let here = reached.get_mut(&node).ok_or(SearchFailure::Missing)?;
        if std::mem::replace(&mut here.done, true) {
            continue;
        }
        let (cost, at) = (here.cost, here.at);
        looked_at += 1;
        if looked_at > MOST_TRIANGLES {
            break;
        }
        let Some(known) = maps.get(node.map) else {
            continue;
        };
        let triangle = known
            .map
            .triangles
            .get(usize::from(node.triangle))
            .ok_or(SearchFailure::Missing)?;
        let weight = match (triangle.water, triangle.preferred) {
            (true, _) => WET,
            (_, true) => ROAD,
            _ => 1.0,
        };
        for edge in 0..3 {
            let Some((next, gate)) = maps.step(&known, node, edge) else {
                continue;
            };
            // Through the point of the gate that is nearest to the straight line on.
            let through = nearest_on_line(at, gate.right, gate.left);
            let cost = cost + weight * length(sub(through, at));
            let better = reached
                .get(&next)
                .is_none_or(|old| !old.done && cost < old.cost);
            if better {
                let left = ROAD * length(sub(to.at, through));
                let from = Some((node, gate));
                reached.insert(
                    next,
                    Reached {
                        cost,
                        at: through,
                        from,
                        done: false,
                    },
                );
                open.push(Reverse((Cost(cost + left), next)));
            }
        }
    }
    if maps.known.values().any(Option::is_none) {
        Err(SearchFailure::Missing)
    } else if looked_at > MOST_TRIANGLES {
        Err(SearchFailure::Limit)
    } else {
        Err(SearchFailure::Unreachable(looked_at))
    }
}

/// The triangles from the start to here, and the gates between them.
fn gates(reached: &HashMap<Node, Reached>, goal: Node) -> (Vec<Node>, Vec<Gate>) {
    let (mut nodes, mut gates) = (vec![goal], Vec::new());
    let mut from = reached.get(&goal).and_then(|here| here.from);
    while let Some((node, gate)) = from {
        nodes.push(node);
        gates.push(gate);
        from = reached.get(&node).and_then(|here| here.from);
    }
    nodes.reverse();
    gates.reverse();
    (nodes, gates)
}

/// Pulls a string tight that runs through all gates. Each corner comes with the number of its
/// triangle on the way.
fn tighten(from: Point, to: Point, gates: &[Gate], radius: f32) -> Vec<(Point, usize)> {
    let end = Gate {
        left: to,
        right: to,
        walls: [false; 2],
    };
    let gates: Vec<_> = gates
        .iter()
        .map(|gate| shrink(*gate, radius))
        .chain([end])
        .collect();
    let mut way = vec![(from, 0)];
    let (mut tip, mut left, mut right) = (from, from, from);
    let (mut left_at, mut right_at, mut at) = (0, 0, 0);
    while at < gates.len() {
        let gate = gates[at];
        // A side moves in only if it makes the view through the gates narrower.
        let narrower = [
            side(tip, right, gate.right) >= 0.0,
            side(tip, left, gate.left) <= 0.0,
        ];
        let crossed_left = !same(tip, right) && side(tip, left, gate.right) >= 0.0;
        let crossed_right = !same(tip, left) && side(tip, right, gate.left) <= 0.0;
        let corner = match narrower {
            [true, _] if crossed_left => Some((left, left_at)),
            [_, true] if crossed_right => Some((right, right_at)),
            _ => None,
        };
        if let Some((corner, gate)) = corner {
            way.push((corner, gate));
            (tip, left, right) = (corner, corner, corner);
            at = gate + 1;
            (left_at, right_at) = (at, at);
            continue;
        }
        if narrower[0] {
            (right, right_at) = (gate.right, at);
        }
        if narrower[1] {
            (left, left_at) = (gate.left, at);
        }
        at += 1;
    }
    way.push((to, gates.len() - 1));
    way.dedup_by(|one, other| same(one.0, other.0));
    way
}

/// Leaves corners out where the straight line to a later one is free.
fn cut_corners(maps: &mut Searched, way: &[Corner], gates: &[Gate], radius: f32) -> Vec<Point> {
    let Some(first) = way.first() else {
        return Vec::new();
    };
    let (mut here, mut at) = (*first, 0);
    let mut short = vec![here.at];
    while at + 1 < way.len() {
        let farthest = (at + SHORTCUT).min(way.len() - 1);
        let ahead = (at + 2..=farthest).rev().find_map(|ahead| {
            let (on, through) = maps.straight(here, way[ahead].at, radius)?;
            Some((ahead, Corner { on, ..way[ahead] }, through))
        });
        let (next, corner, through) = ahead.unwrap_or_else(|| {
            let (from, to) = (way[at], way[at + 1]);
            let between = gates.get(from.number..to.number).into_iter().flatten();
            let through = between.filter_map(|gate| crossing(from.at, to.at, *gate));
            (at + 1, to, through.collect())
        });
        for point in through.into_iter().chain([corner.at]) {
            let last = short[short.len() - 1];
            let close = |to: Point| length(flat(sub(to, point))) < 1.0;
            if same(point, corner.at) || !close(last) && !close(corner.at) {
                short.push(point);
            }
        }
        (at, here) = (next, corner);
    }
    short
}

/// Where a line goes through a gate. `None` if it runs along it.
fn crossing(from: Point, to: Point, gate: Gate) -> Option<Point> {
    let (left, right) = (side(from, to, gate.left), side(from, to, gate.right));
    let apart = left - right;
    let share = (apart.abs() > 0.001).then(|| (left / apart).clamp(0.0, 1.0))?;
    Some(along(gate.left, sub(gate.right, gate.left), share))
}

/// Where a point is, seen along the line from `from` to `to`: above zero on the left.
fn side(from: Point, to: Point, point: Point) -> f32 {
    (to[0] - from[0]) * (point[1] - from[1]) - (to[1] - from[1]) * (point[0] - from[0])
}

fn same(one: Point, other: Point) -> bool {
    length_squared(sub(one, other)) < 0.01
}

/// Keeps away from walls, but leaves a narrow gate open in its middle.
fn shrink(gate: Gate, radius: f32) -> Gate {
    let across = sub(gate.right, gate.left);
    let most = if gate.walls == [true; 2] { 0.5 } else { 1.0 };
    let share = (radius / length(across).max(0.001)).min(most);
    let [left, right] = gate.walls.map(|wall| if wall { share } else { 0.0 });
    Gate {
        left: along(gate.left, across, left),
        right: along(gate.right, across, -right),
        walls: gate.walls,
    }
}

/// The edge of this triangle that leads back to another map, as seen from there.
fn edge_back(map: &WalkMap, triangle: u16, to: Node) -> Option<Gate> {
    let triangle = map.triangles.get(usize::from(triangle))?;
    let edge = triangle.beyond.iter().position(|beyond| {
        matches!(beyond, Beyond::Link(link) if link.map == to.map && link.triangle == to.triangle)
    })?;
    let corners = corners(map, &triangle.points);
    let walls = [false; 2];
    Some(Gate {
        left: corners[edge],
        right: corners[(edge + 1) % 3],
        walls,
    })
}

/// A long edge of one map can face several short ones of the next.
fn common_part(ours: Gate, theirs: Gate) -> Gate {
    let across = sub(ours.right, ours.left);
    let long = length_squared(across).max(0.001);
    let share = |point: Point| (dot(sub(point, ours.left), across) / long).clamp(0.0, 1.0);
    let (left, right) = (share(theirs.left), share(theirs.right));
    if left >= right {
        return ours;
    }
    // Where the other map goes on beyond our edge, the wall is at our end.
    Gate {
        left: along(ours.left, across, left),
        right: along(ours.left, across, right),
        walls: [ours.walls[0] || left > 0.0, ours.walls[1] || right < 1.0],
    }
}

fn corners(map: &WalkMap, points: &[u16; 3]) -> [Point; 3] {
    points.map(|point| map.points[usize::from(point)])
}

fn nearest_on_line(point: Point, from: Point, to: Point) -> Point {
    let line = sub(to, from);
    let share = dot(sub(point, from), line) / length_squared(line).max(0.001);
    along(from, line, share.clamp(0.0, 1.0))
}

/// The foot of the point on the plane of the triangle if that is inside, or else on an edge.
fn nearest_in_triangle(point: Point, corners: [Point; 3]) -> Point {
    let [a, b, c] = corners;
    let (one, two) = (sub(b, a), sub(c, a));
    let up = [
        one[1] * two[2] - one[2] * two[1],
        one[2] * two[0] - one[0] * two[2],
        side(a, b, c),
    ];
    // Ground that stands upright is seen from above as a line, and has its edges only.
    if up[2] > 0.0 {
        let foot = along(point, up, -dot(sub(point, a), up) / length_squared(up));
        if [(a, b), (b, c), (c, a)].map(|(from, to)| side(from, to, foot) >= 0.0) == [true; 3] {
            return foot;
        }
    }
    let edges = [(a, b), (b, c), (c, a)].map(|(from, to)| nearest_on_line(point, from, to));
    let away = |on: &Point| length_squared(sub(*on, point));
    let [one, two, three] = edges;
    let nearer = if away(&two) < away(&one) { two } else { one };
    if away(&three) < away(&nearer) {
        three
    } else {
        nearer
    }
}

/// Seen from above.
fn flat(point: Point) -> Point {
    [point[0], point[1], 0.0]
}

fn sub(one: Point, other: Point) -> Point {
    [one[0] - other[0], one[1] - other[1], one[2] - other[2]]
}

fn along(from: Point, line: Point, share: f32) -> Point {
    [
        from[0] + line[0] * share,
        from[1] + line[1] * share,
        from[2] + line[2] * share,
    ]
}

fn dot(one: Point, other: Point) -> f32 {
    one[0] * other[0] + one[1] * other[1] + one[2] * other[2]
}

fn length_squared(line: Point) -> f32 {
    dot(line, line)
}

fn length(line: Point) -> f32 {
    length_squared(line).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walk_map::{Link, Place, Triangle};

    struct Given(HashMap<u32, Arc<WalkMap>>);

    impl Maps for Given {
        fn map(&self, id: u32) -> Option<Arc<WalkMap>> {
            self.0.get(&id).cloned()
        }
    }

    /// A map of squares with sides of 100, two triangles each. `#` is a wall, `~` water.
    fn squares(rows: &[&str], left: f32) -> WalkMap {
        let wide = rows[0].len() + 1;
        let points = (0..wide * (rows.len() + 1))
            .map(|at| {
                [
                    left + (at % wide) as f32 * 100.0,
                    (at / wide) as f32 * 100.0,
                    0.0,
                ]
            })
            .collect();
        let mut triangles = Vec::new();
        let mut number = HashMap::new();
        for (y, row) in rows.iter().enumerate() {
            for (x, square) in row.bytes().enumerate() {
                if square == b'#' {
                    continue;
                }
                number.insert((x, y), triangles.len() as u16);
                let corner = |right, up| ((y + up) * wide + x + right) as u16;
                let round = [corner(0, 0), corner(1, 0), corner(1, 1), corner(0, 1)];
                for corners in [[0, 1, 2], [0, 2, 3]] {
                    triangles.push(Triangle {
                        points: corners.map(|corner: usize| round[corner]),
                        beyond: [Beyond::Nothing; 3],
                        preferred: false,
                        water: square == b'~',
                    });
                }
            }
        }
        for ((x, y), lower) in &number {
            let upper = lower + 1;
            let to = |x: usize, y: usize, add: u16| {
                number
                    .get(&(x, y))
                    .map_or(Beyond::Nothing, |there| Beyond::Here(there + add))
            };
            triangles[usize::from(*lower)].beyond = [
                to(*x, y.wrapping_sub(1), 1),
                to(x + 1, *y, 1),
                Beyond::Here(upper),
            ];
            triangles[usize::from(upper)].beyond = [
                Beyond::Here(*lower),
                to(*x, y + 1, 0),
                to(x.wrapping_sub(1), *y, 0),
            ];
        }
        WalkMap {
            place: Place::Interior(1),
            points,
            triangles,
            doors: Vec::new(),
        }
    }

    fn way(maps: &[(u32, WalkMap)], from: [f32; 2], to: [f32; 2]) -> Option<Vec<[f32; 2]>> {
        let all = || maps.iter().map(|(id, map)| (*id, map));
        let spot = |at: [f32; 2]| nearest(all(), [at[0], at[1], 30.0], 50.0).unwrap();
        let (from, to) = (spot(from), spot(to));
        let given = Given(
            maps.iter()
                .map(|(id, map)| (*id, Arc::new(map.clone())))
                .collect(),
        );
        let mut way = find(&given, from, to, 20.0)?;
        // Only where it turns.
        let mut at = 1;
        while at + 1 < way.len() {
            let on = nearest_on_line(way[at], way[at - 1], way[at + 1]);
            if length(sub(on, way[at])) < 0.1 {
                way.remove(at);
            } else {
                at += 1;
            }
        }
        Some(
            way.iter()
                .map(|point| [point[0].round(), point[1].round()])
                .collect(),
        )
    }

    #[test]
    fn only_costly_complete_failures_should_be_remembered() {
        let row = ".".repeat(501);
        let map = squares(&[&row], 0.0);
        let start = Spot {
            at: [0.0; 3],
            triangle: 0,
            map: 1,
        };
        let goal = Spot { map: 2, ..start };
        let maps = Given(HashMap::from([
            (1, Arc::new(map)),
            (2, Arc::new(squares(&["."], 0.0))),
        ]));
        let failure = search(&maps, start, goal, 20.0).unwrap_err();
        assert_eq!(failure, SearchFailure::Unreachable(1002));
        assert!(failure.expensive());
        assert!(SearchFailure::Limit.expensive());
        assert!(!search(&maps, goal, start, 20.0).unwrap_err().expensive());
        let absent = Given(HashMap::new());
        assert_eq!(
            search(&absent, start, goal, 20.0),
            Err(SearchFailure::Missing)
        );
        assert!(!SearchFailure::Missing.expensive());
    }

    #[test]
    fn a_way_follows_the_ground_over_a_hill() {
        // Steep up and down again, with and without corners that cannot be cut.
        for rows in [&[".........."; 1][..], &["....~~....", "...~~~~..."]] {
            let mut map = squares(rows, 0.0);
            for point in &mut map.points {
                point[2] = 0.9 * (500.0 - (point[0] - 500.0).abs());
            }
            let all = || [(1, &map)];
            let from = nearest(all(), [10.0, 50.0, 9.0], 50.0).unwrap();
            let to = nearest(all(), [990.0, 50.0, 9.0], 50.0).unwrap();
            let given = Given(HashMap::from([(1, Arc::new(map.clone()))]));
            let way = find(&given, from, to, 20.0).unwrap();
            for two in way.windows(2) {
                for share in [0.0, 0.3, 0.5, 1.0] {
                    let at = along(two[0], sub(two[1], two[0]), share);
                    let ground = 0.9 * (500.0 - (at[0] - 500.0).abs());
                    assert!((at[2] - ground).abs() < 1.0, "{at:?}: {ground}");
                }
            }
        }
    }

    #[test]
    fn the_nearest_point_of_a_slope_is_not_the_one_below() {
        let slope = [[0.0, 0.0, 0.0], [100.0, 0.0, 100.0], [0.0, 100.0, 0.0]];
        let foot = nearest_in_triangle([50.0, 20.0, 100.0], slope);
        assert!(length(sub(foot, [75.0, 20.0, 75.0])) < 0.01, "{foot:?}");
    }

    #[test]
    fn a_closed_portal_stops_the_way_but_not_the_map() {
        let mut map = squares(&[".."], 0.0);
        let link = Link {
            how: How::Portal,
            map: 1,
            triangle: 3,
        };
        map.triangles[0].beyond[1] = Beyond::Link(link);
        let all = [(1, map)];
        assert!(way(&all, [10.0, 50.0], [90.0, 50.0]).is_some());
        assert_eq!(way(&all, [10.0, 50.0], [190.0, 50.0]), None);
    }

    #[test]
    fn open_ground_is_crossed_in_a_straight_line() {
        let map = [(1, squares(&["....", "....", "...."], 0.0))];
        let straight = way(&map, [10.0, 20.0], [390.0, 250.0]).unwrap();
        assert_eq!(straight, [[10.0, 20.0], [390.0, 250.0]]);
    }

    #[test]
    fn walls_are_walked_round_with_some_distance() {
        let map = [(1, squares(&[".#.", ".#.", "..."], 0.0))];
        let round = way(&map, [50.0, 10.0], [250.0, 10.0]).unwrap();
        assert!((4..=7).contains(&round.len()), "{round:?}");
        let wall = |point: &[f32; 2]| point[0] > 99.0 && point[0] < 201.0 && point[1] < 215.0;
        assert!(!round.iter().any(wall), "{round:?}");
        let closed = [(1, squares(&[".#.", ".#.", ".#."], 0.0))];
        assert_eq!(way(&closed, [50.0, 10.0], [250.0, 10.0]), None);
    }

    #[test]
    fn a_short_way_round_is_better_than_water() {
        let map = [(1, squares(&[".~~.", "...."], 0.0))];
        let dry = way(&map, [50.0, 80.0], [350.0, 80.0]).unwrap();
        assert!(dry.iter().skip(1).any(|point| point[1] >= 100.0), "{dry:?}");
        let only = [(1, squares(&[".~~."], 0.0))];
        assert!(way(&only, [50.0, 50.0], [350.0, 50.0]).is_some());
    }

    #[test]
    fn a_way_leads_on_to_the_next_map() {
        let (mut one, mut two) = (squares(&[".."], 0.0), squares(&[".."], 200.0));
        let link = |map, triangle| {
            Beyond::Link(Link {
                how: How::Walk,
                map,
                triangle,
            })
        };
        one.triangles[2].beyond[1] = link(2, 1);
        two.triangles[1].beyond[2] = link(1, 2);
        let both = [(1, one), (2, two)];
        let on = way(&both, [10.0, 50.0], [390.0, 50.0]).unwrap();
        assert_eq!(on, [[10.0, 50.0], [390.0, 50.0]]);
        // A map that is not at hand ends the way.
        assert_eq!(
            way(&both[..1], [10.0, 50.0], [190.0, 50.0]).unwrap().len(),
            2
        );
    }

    #[test]
    fn a_place_off_the_map_is_the_nearest_on_it() {
        let map = squares(&["."], 0.0);
        let spot = nearest([(1, &map)], [130.0, 40.0, 5.0], 50.0).unwrap();
        assert_eq!(spot.at, [100.0, 40.0, 0.0]);
        assert_eq!(nearest([(1, &map)], [160.0, 40.0, 0.0], 50.0), None);
    }
}
