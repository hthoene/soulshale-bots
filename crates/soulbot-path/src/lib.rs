//! A* pathfinding over block positions (the player's feet).
//!
//! Moves: walking (straight and diagonal), jumping up one block, dropping down (fall-damage
//! aware, any height into water), swimming, climbing, and — when allowed — digging through
//! obstacles (tunnels, stairs up and down) and placing blocks (bridges over gaps, pillars up).
//! Lava, fire, the void and blocks next to lava are avoided. Costs are in ticks, so a path is
//! the fastest one the bot knows. The search is deterministic: same world, same start, same
//! goal give the same path.

mod moves;

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};

use soulbot_data::{BlockState, GameData};
use soulbot_net::BlockPos;
use soulbot_world::BlockView;

pub use moves::{Terrain, is_water, passable, standable};

/// What a step does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveKind {
    Walk,
    Diagonal,
    Ascend,
    Descend,
    /// Straight up by jumping and placing a block below.
    Pillar,
    /// Straight down by digging the floor.
    DigDown,
    SwimUp,
    SwimDown,
    ClimbUp,
    ClimbDown,
}

/// One step of a path: where the feet end, what to dig before and what to place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub to: BlockPos,
    pub kind: MoveKind,
    /// Blocks to break before moving, in order.
    pub breaks: Vec<BlockPos>,
    /// A block to place (a bridge floor or the pillar block).
    pub place: Option<BlockPos>,
}

/// Where a search should end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Goal {
    /// Feet exactly at the block.
    Block(BlockPos),
    /// Feet within `radius` blocks (Euclidean) of the position.
    Near(BlockPos, f64),
    /// Close enough to touch the block (eyes within `reach` of its centre), not inside it,
    /// and in view: a face of it (of an empty block: a face to place it against) is the
    /// first block the eyes' ray hits (see [`soulbot_world::sight`]).
    Reach(BlockPos, f64),
    /// Any position at this x/z.
    Xz(i32, i32),
    /// Any position at or below/above `y`.
    Y(i32),
    /// Farther than `radius` from the position (fleeing).
    Away(BlockPos, f64),
    /// Within `radius` blocks horizontally of the column at x/z, at any height (a target
    /// whose height is unknown: far players, flying players).
    Column(i32, i32, f64),
}

impl Goal {
    /// Whether standing at `p` (feet) fulfils the goal.
    pub fn reached(&self, world: &impl BlockView, p: BlockPos) -> bool {
        match *self {
            Goal::Reach(b, _) => self.near(p) && in_view(world, p, b),
            _ => self.near(p),
        }
    }

    /// [`Goal::reached`] without the view check of [`Goal::Reach`].
    fn near(&self, p: BlockPos) -> bool {
        match *self {
            Goal::Block(b) => p == b,
            Goal::Near(b, r) => dist(p, b) <= r,
            Goal::Reach(b, reach) => {
                let eye = [
                    f64::from(p.x) + 0.5,
                    f64::from(p.y) + 1.62,
                    f64::from(p.z) + 0.5,
                ];
                let c = [
                    f64::from(b.x) + 0.5,
                    f64::from(b.y) + 0.5,
                    f64::from(b.z) + 0.5,
                ];
                let d = (0..3).map(|i| (eye[i] - c[i]).powi(2)).sum::<f64>().sqrt();
                d <= reach && p != b && p.up() != b
            }
            Goal::Xz(x, z) => p.x == x && p.z == z,
            Goal::Y(y) => p.y == y,
            Goal::Away(b, r) => dist(p, b) >= r,
            Goal::Column(x, z, r) => column_dist(p, x, z) <= r,
        }
    }

    /// Estimated ticks to the goal (walking ticks per block, admissible-ish).
    pub fn heuristic(&self, p: BlockPos) -> f64 {
        let h = match *self {
            Goal::Block(b) => dist(p, b),
            Goal::Near(b, r) => (dist(p, b) - r).max(0.0),
            Goal::Reach(b, reach) => (dist(p, b) - reach).max(0.0),
            Goal::Xz(x, z) => f64::from((p.x - x).abs() + (p.z - z).abs()) * 0.8,
            Goal::Y(y) => f64::from((p.y - y).abs()) * 2.0,
            Goal::Away(b, r) => (r - dist(p, b)).max(0.0),
            Goal::Column(x, z, r) => (column_dist(p, x, z) - r).max(0.0),
        };
        h * moves::WALK
    }
}

/// Whether the eyes of a player standing at `feet` see `target` (or, when it is empty, a
/// face to place it against) within the block interaction range.
fn in_view(world: &impl BlockView, feet: BlockPos, target: BlockPos) -> bool {
    use soulbot_world::sight;
    let eye = [
        f64::from(feet.x) + 0.5,
        f64::from(feet.y) + 1.62,
        f64::from(feet.z) + 0.5,
    ];
    let solid = world
        .state(target)
        .is_some_and(|s| !s.outline_shape().is_empty());
    if solid {
        return sight::aim_block(world, eye, target, None, sight::BLOCK_REACH).is_some();
    }
    // Nothing to place against at all: the placing fails anyway, distance is enough.
    sight::supports(world, target).next().is_none()
        || sight::aim_place(world, eye, target, sight::BLOCK_REACH).is_some()
}

fn column_dist(p: BlockPos, x: i32, z: i32) -> f64 {
    f64::from(p.x - x).hypot(f64::from(p.z - z))
}

fn dist(a: BlockPos, b: BlockPos) -> f64 {
    f64::from(i32::try_from(a.dist_sq(b)).unwrap_or(i32::MAX)).sqrt()
}

/// What the bot may do on the way.
#[derive(Debug, Clone)]
pub struct Options {
    /// Item ids of the tools the bot carries (for dig costs); empty hand is always there.
    pub tools: Vec<u16>,
    pub can_dig: bool,
    /// Blocks the bot can place (count); 0 disables bridging and pillars.
    pub scaffold_blocks: u32,
    /// Highest drop onto solid ground.
    pub max_drop: i32,
    /// Node expansions before the search gives up with the best partial path.
    pub max_nodes: usize,
    /// Moves (from, to) that failed when tried: the search looks for another way.
    pub avoid: Vec<(BlockPos, BlockPos)>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tools: Vec::new(),
            can_dig: true,
            scaffold_blocks: 0,
            max_drop: 3,
            max_nodes: 20_000,
            avoid: Vec::new(),
        }
    }
}

/// The result of a search.
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub steps: Vec<Step>,
    /// The goal is reached at the end (else the path leads as close as the search got).
    pub complete: bool,
    pub cost: f64,
    pub expanded: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Open {
    f: f64,
    h: f64,
    pos: BlockPos,
}

impl Eq for Open {}

impl Ord for Open {
    fn cmp(&self, o: &Self) -> Ordering {
        // Min-heap on f, then h, then position (deterministic ties).
        o.f.total_cmp(&self.f)
            .then(o.h.total_cmp(&self.h))
            .then(o.pos.cmp(&self.pos))
    }
}

impl PartialOrd for Open {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

/// Searches a path from `start` to `goal`.
/// Multiplicative hashing of block positions (search nodes are not attacker-chosen keys
/// that need SipHash, and the search is the hottest loop of a bot).
#[derive(Debug, Default, Clone, Copy)]
struct PosHasher(u64);

impl Hasher for PosHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
        }
    }

    fn write_i32(&mut self, v: i32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(v.cast_unsigned()))
            .wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

/// pos -> (cost so far, parent, step that led here)
type Seen = HashMap<BlockPos, (f64, Option<BlockPos>, Option<Step>), BuildHasherDefault<PosHasher>>;

/// A node budget that grows with the distance to the goal: short trips that cannot succeed
/// give up early instead of searching the whole area.
pub fn node_budget(start: BlockPos, goal: &Goal, max: usize) -> usize {
    let blocks = goal.heuristic(start) / moves::WALK;
    let budget = 1_500.0 + blocks * 300.0;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a heuristic budget; the cast saturates and is capped by `max`"
    )]
    let budget = budget as usize;
    budget.min(max)
}

pub fn find_path(
    world: &impl BlockView,
    data: &GameData,
    start: BlockPos,
    goal: &Goal,
    opts: &Options,
) -> Path {
    let terrain = Terrain::new(world, data, opts);
    let mut open = BinaryHeap::new();
    // pos -> (g, parent, step)
    let mut seen: Seen = Seen::default();
    seen.insert(start, (0.0, None, None));
    let h0 = goal.heuristic(start);
    open.push(Open {
        f: h0,
        h: h0,
        pos: start,
    });
    let mut best = (h0, start);
    let mut expanded = 0;
    let mut neighbours = Vec::with_capacity(16);
    while let Some(Open { pos, h, .. }) = open.pop() {
        if goal.reached(world, pos) {
            return build(&seen, pos, true, expanded);
        }
        expanded += 1;
        if expanded > opts.max_nodes {
            break;
        }
        if h < best.0 {
            best = (h, pos);
        }
        let g = seen.get(&pos).map_or(0.0, |e| e.0);
        neighbours.clear();
        terrain.neighbours(pos, &mut neighbours);
        for (step, cost) in neighbours.drain(..) {
            let to = step.to;
            if !opts.avoid.is_empty() && opts.avoid.contains(&(pos, to)) {
                continue;
            }
            let ng = g + cost;
            if seen.get(&to).is_some_and(|e| e.0 <= ng) {
                continue;
            }
            let nh = goal.heuristic(to);
            seen.insert(to, (ng, Some(pos), Some(step)));
            open.push(Open {
                f: ng + nh,
                h: nh,
                pos: to,
            });
        }
    }
    build(&seen, best.1, false, expanded)
}

fn build(seen: &Seen, end: BlockPos, complete: bool, expanded: usize) -> Path {
    let cost = seen.get(&end).map_or(0.0, |e| e.0);
    let mut steps = Vec::new();
    let mut at = end;
    while let Some((_, Some(parent), Some(step))) = seen.get(&at) {
        steps.push(step.clone());
        at = *parent;
    }
    steps.reverse();
    Path {
        steps,
        complete,
        cost,
        expanded,
    }
}

/// Whether the search may dig `p` with `opts`: no container, hazard or fluid, nothing that
/// pours in from above or beside lava, and a tool (or the hand) breaks it in time.
pub fn diggable(world: &impl BlockView, data: &GameData, opts: &Options, p: BlockPos) -> bool {
    Terrain::new(world, data, opts).dig_cost(p).is_some()
}

/// Whether the bot can stand at `pos` (passable feet and head, solid floor).
pub fn can_stand(world: &impl BlockView, data: &GameData, pos: BlockPos) -> bool {
    let opts = Options::default();
    let t = Terrain::new(world, data, &opts);
    t.free(pos) && t.free(pos.up()) && (t.floor(pos.down()) || t.water(pos))
}

/// Whether the bot at `feet` is shut in: walking alone (no digging, no building) gets it no
/// farther than a few blocks (a hole, a pit, a sealed cave, a pool with steep walls).
pub fn enclosed(world: &impl BlockView, data: &GameData, feet: BlockPos) -> bool {
    let opts = Options {
        can_dig: false,
        scaffold_blocks: 0,
        max_nodes: 800,
        ..Options::default()
    };
    !find_path(world, data, feet, &Goal::Away(feet, 6.0), &opts).complete
}

/// Where to head to get out of an enclosed space, like a player: up to the rim of the
/// walls around (the top of a hole, or the surface above a cave, by a staircase dug up or a
/// pillar), or away from the spot when there are no walls around the feet.
pub fn escape_goal(world: &impl BlockView, data: &GameData, feet: BlockPos) -> Goal {
    let opts = Options::default();
    let t = Terrain::new(world, data, &opts);
    let mut rim = None;
    for (dx, dz) in [
        (-1, -1),
        (-1, 0),
        (-1, 1),
        (0, -1),
        (0, 1),
        (1, -1),
        (1, 0),
        (1, 1),
    ] {
        // The wall next to the bot, from the feet up (solid blocks without a gap).
        let mut y = feet.y;
        while y < feet.y + 40 && !t.free(BlockPos::new(feet.x + dx, y, feet.z + dz)) {
            y += 1;
        }
        if y > feet.y + 1 {
            rim = rim.max(Some(y));
        }
    }
    match rim {
        Some(y) => Goal::Y(y),
        None => Goal::Away(feet, 6.0),
    }
}

/// The state ids that are dangerous to touch (lava, fire, magma, cactus, berries, …).
pub fn is_hazard(data: &GameData, s: BlockState) -> bool {
    moves::hazard(data, s)
}

#[cfg(test)]
mod tests;
