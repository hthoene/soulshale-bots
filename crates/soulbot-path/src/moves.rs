//! Block classification and the moves of the search with their costs (in ticks).

use soulbot_data::{BlockState, GameData, break_ticks};
use soulbot_net::BlockPos;
use soulbot_world::BlockView;

use crate::{MoveKind, Options, Step};

/// Ticks to walk one block (4.317 blocks per second).
pub const WALK: f64 = 20.0 / 4.317;
const DIAGONAL: f64 = WALK * std::f64::consts::SQRT_2;
const JUMP_EXTRA: f64 = 2.0;
const SWIM: f64 = 9.0;
const CLIMB_UP: f64 = 8.5;
const CLIMB_DOWN: f64 = 6.7;
const PLACE: f64 = 10.0;
const DIG_OVERHEAD: f64 = 4.0;
/// Extra cost near lava or of standing in water, to keep away when there is another way.
const DANGER: f64 = 40.0;
/// Extra cost of going into water from land: a player swims only when it is clearly the
/// shorter way (getting out again is slow, and not every bank can be climbed).
const ENTER_WATER: f64 = 2.0 * WALK;
/// Extra cost of digging a block next to water: it floods the way.
const FLOOD: f64 = 60.0;
/// Digging is five times slower while not standing on the ground (floating in water).
const AFLOAT_DIG: f64 = 5.0;

/// Whether the state has no collision (the player can be inside it).
pub fn passable(s: BlockState) -> bool {
    s.collision_shape().is_empty()
}

/// Whether the state carries a player standing on top of it.
pub fn standable(s: BlockState) -> bool {
    let shape = s.collision_shape();
    !shape.is_empty() && shape.iter().any(|b| b[4] >= 0.8) && shape.iter().all(|b| b[4] <= 1.0)
}

/// Blocks that hurt or trap.
pub fn hazard(data: &GameData, s: BlockState) -> bool {
    let name = soulbot_data::block_name(s.block().0);
    let fluid = s.fluid_state();
    let lava = !fluid.is_empty()
        && soulbot_data::tables::registry::FLUID
            .name(fluid.info().fluid)
            .is_some_and(|n| n.contains("lava"));
    lava || data.block_in("minecraft:fire", s.block().0)
        || matches!(
            name,
            "magma_block"
                | "cactus"
                | "sweet_berry_bush"
                | "powder_snow"
                | "campfire"
                | "soul_campfire"
                | "wither_rose"
                | "cobweb"
                | "pointed_dripstone"
                | "lava_cauldron"
        )
}

/// Whether the state holds water (source or flowing; waterlogged blocks too).
pub fn is_water(s: BlockState) -> bool {
    let f = s.fluid_state();
    !f.is_empty()
        && soulbot_data::tables::registry::FLUID
            .name(f.info().fluid)
            .is_some_and(|n| n.contains("water"))
}

fn is_lava(s: BlockState) -> bool {
    let f = s.fluid_state();
    !f.is_empty()
        && soulbot_data::tables::registry::FLUID
            .name(f.info().fluid)
            .is_some_and(|n| n.contains("lava"))
}

/// Gravity-affected blocks (they fall when the block below them is dug).
fn falls(s: BlockState) -> bool {
    matches!(
        soulbot_data::block_name(s.block().0),
        "sand" | "red_sand" | "gravel" | "suspicious_sand" | "suspicious_gravel"
    ) || soulbot_data::block_name(s.block().0).ends_with("concrete_powder")
}

/// The world as the search sees it.
#[derive(Debug)]
pub struct Terrain<'a, W: BlockView> {
    world: &'a W,
    data: &'a GameData,
    opts: &'a Options,
}

impl<'a, W: BlockView> Terrain<'a, W> {
    pub fn new(world: &'a W, data: &'a GameData, opts: &'a Options) -> Self {
        Self { world, data, opts }
    }

    fn state(&self, p: BlockPos) -> Option<BlockState> {
        self.world.state(p)
    }

    /// The player can be in this block (no collision, no hazard).
    pub fn free(&self, p: BlockPos) -> bool {
        self.state(p)
            .is_some_and(|s| passable(s) && !hazard(self.data, s))
    }

    pub fn floor(&self, p: BlockPos) -> bool {
        self.state(p)
            .is_some_and(|s| standable(s) && !hazard(self.data, s))
    }

    pub fn water(&self, p: BlockPos) -> bool {
        self.state(p).is_some_and(is_water)
    }

    fn climbable(&self, p: BlockPos) -> bool {
        self.state(p)
            .is_some_and(|s| self.data.block_in("minecraft:climbable", s.block().0))
    }

    fn near_lava(&self, p: BlockPos) -> bool {
        [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 0, 1),
            (0, 0, -1),
            (0, 1, 0),
            (0, -1, 0),
        ]
        .iter()
        .any(|&(x, y, z)| self.state(p.offset(x, y, z)).is_some_and(is_lava))
    }

    /// Ticks to dig `p` so it becomes free, `None` if it may not or cannot be dug.
    pub(crate) fn dig_cost(&self, p: BlockPos) -> Option<f64> {
        let s = self.state(p)?;
        if self.free(p) {
            return Some(0.0);
        }
        if !self.opts.can_dig || hazard(self.data, s) || !s.fluid_state().is_empty() {
            return None;
        }
        if self.near_lava(p) {
            return None;
        }
        // Containers and other block entities are left alone.
        if s.block().info().block_entity != u16::MAX {
            return None;
        }
        let best = std::iter::once(0u16)
            .chain(self.opts.tools.iter().copied())
            .filter_map(|t| break_ticks(self.data, t, s))
            .min()?;
        if best > 600 {
            return None;
        }
        let mut cost = f64::from(best) + DIG_OVERHEAD;
        // A falling block above will need digging again.
        if self.state(p.up()).is_some_and(falls) {
            cost += 3.0 * WALK;
        }
        if self.state(p.up()).is_some_and(is_water) || self.state(p.up()).is_some_and(is_lava) {
            return None;
        }
        // Water beside the block pours into the opening.
        if [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .any(|&(x, z)| self.water(p.offset(x, 0, z)))
        {
            cost += FLOOD;
        }
        Some(cost)
    }

    /// Cost of making all of `blocks` free, with the ones that need digging.
    fn clear(&self, blocks: &[BlockPos], breaks: &mut Vec<BlockPos>) -> Option<f64> {
        let mut cost = 0.0;
        for &b in blocks {
            if self.free(b) || (self.water(b) && !self.near_lava(b)) {
                continue;
            }
            cost += self.dig_cost(b)?;
            breaks.push(b);
        }
        Some(cost)
    }

    /// Extra cost of standing at `p` (water, lava nearby).
    fn stand_penalty(&self, p: BlockPos) -> f64 {
        let mut c = 0.0;
        if self.near_lava(p) || self.near_lava(p.up()) {
            c += DANGER;
        }
        if self.water(p) {
            c += SWIM - WALK;
        }
        c
    }

    /// Extra cost of a move from `from` into `to`: going into water from land.
    fn enter(&self, from: BlockPos, to: BlockPos) -> f64 {
        if self.water(to) && !self.water(from) {
            ENTER_WATER
        } else {
            0.0
        }
    }

    /// Whether the feet at `p` are supported: a floor, water, or a ladder.
    fn supported(&self, p: BlockPos) -> bool {
        self.floor(p.down()) || self.water(p) || self.climbable(p)
    }

    pub fn neighbours(&self, from: BlockPos, out: &mut Vec<(Step, f64)>) {
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            self.walk(from, dx, dz, out);
            self.ascend(from, dx, dz, out);
            self.descend(from, dx, dz, out);
        }
        for (dx, dz) in [(1, 1), (1, -1), (-1, 1), (-1, -1)] {
            self.diagonal(from, dx, dz, out);
        }
        self.vertical(from, out);
    }

    fn walk(&self, from: BlockPos, dx: i32, dz: i32, out: &mut Vec<(Step, f64)>) {
        let to = from.offset(dx, 0, dz);
        let mut breaks = Vec::new();
        let Some(dig) = self.clear(&[to.up(), to], &mut breaks) else {
            return;
        };
        let mut place = None;
        let mut cost = WALK + dig + self.stand_penalty(to) + self.enter(from, to);
        if !self.supported(to) {
            // Bridge: place the floor against the block we stand on.
            let floor = to.down();
            let can_place = self.opts.scaffold_blocks > 0
                && self
                    .state(floor)
                    .is_some_and(|s| passable(s) && !is_lava(s))
                && self.floor(from.down());
            if !can_place {
                return;
            }
            place = Some(floor);
            cost += PLACE;
        }
        out.push((
            Step {
                to,
                kind: MoveKind::Walk,
                breaks,
                place,
            },
            cost,
        ));
    }

    fn diagonal(&self, from: BlockPos, dx: i32, dz: i32, out: &mut Vec<(Step, f64)>) {
        let to = from.offset(dx, 0, dz);
        let a = from.offset(dx, 0, 0);
        let b = from.offset(0, 0, dz);
        let clear = |p: BlockPos| self.free(p) && self.free(p.up());
        if !(clear(to) && clear(a) && clear(b) && self.floor(to.down())) {
            return;
        }
        out.push((
            Step {
                to,
                kind: MoveKind::Diagonal,
                breaks: Vec::new(),
                place: None,
            },
            DIAGONAL + self.stand_penalty(to) + self.enter(from, to),
        ));
    }

    /// One block up onto the neighbour. Out of water this is Vanilla's exit jump: it only
    /// clears a bank whose top is at most one block above the water's block, so a higher
    /// bank needs a step first: dug into it (`to` is cleared) or, from water, a block placed
    /// into the water or air beside the bot.
    fn ascend(&self, from: BlockPos, dx: i32, dz: i32, out: &mut Vec<(Step, f64)>) {
        let to = from.offset(dx, 1, dz);
        let afloat = self.water(from) && !self.floor(from.down());
        let mut place = None;
        let mut cost = WALK + JUMP_EXTRA;
        if !self.floor(to.down()) {
            if !self.can_step_on(from, to.down()) {
                return;
            }
            place = Some(to.down());
            cost += PLACE;
        }
        let mut breaks = Vec::new();
        let Some(dig) = self.clear(&[from.up().up(), to.up(), to], &mut breaks) else {
            return;
        };
        let dig = if afloat { dig * AFLOAT_DIG } else { dig };
        out.push((
            Step {
                to,
                kind: MoveKind::Ascend,
                breaks,
                place,
            },
            cost + dig + self.stand_penalty(to),
        ));
    }

    /// Whether a step can be placed at `p` to climb out of the water at `from`: blocks to
    /// spare, `p` free of collision (water or air, never lava) and a solid face to place
    /// against (no placing into the air).
    fn can_step_on(&self, from: BlockPos, p: BlockPos) -> bool {
        if self.opts.scaffold_blocks == 0 || !self.water(from) {
            return false;
        }
        if !self.state(p).is_some_and(|s| passable(s) && !is_lava(s)) {
            return false;
        }
        [
            (0, -1, 0),
            (1, 0, 0),
            (-1, 0, 0),
            (0, 0, 1),
            (0, 0, -1),
            (0, 1, 0),
        ]
        .iter()
        .any(|&(x, y, z)| {
            self.state(p.offset(x, y, z)).is_some_and(|s| {
                !passable(s) && s.fluid_state().is_empty() && !hazard(self.data, s)
            })
        })
    }

    fn descend(&self, from: BlockPos, dx: i32, dz: i32, out: &mut Vec<(Step, f64)>) {
        let side = from.offset(dx, 0, dz);
        // Step down one with digging (stairs down), when the column is not free.
        let mut breaks = Vec::new();
        let Some(dig) = self.clear(&[side.up(), side], &mut breaks) else {
            return;
        };
        let mut y = side.y - 1;
        let lowest = side.y - 64;
        loop {
            let p = BlockPos::new(side.x, y, side.z);
            let Some(s) = self.state(p) else {
                return;
            };
            if self.water(p) {
                let drop = side.y - y;
                out.push((
                    Step {
                        to: p,
                        kind: MoveKind::Descend,
                        breaks,
                        place: None,
                    },
                    WALK + dig + f64::from(drop) + self.stand_penalty(p) + self.enter(from, p),
                ));
                return;
            }
            if !passable(s) || hazard(self.data, s) {
                if y == side.y - 1 && breaks.len() < 2 && !hazard(self.data, s) {
                    // One block down by digging: stairs into the ground.
                    let mut b = breaks.clone();
                    let target = p;
                    if let Some(d) = self.clear(&[target], &mut b)
                        && self.floor(target.down())
                    {
                        out.push((
                            Step {
                                to: target,
                                kind: MoveKind::Descend,
                                breaks: b,
                                place: None,
                            },
                            WALK + dig + d + 1.0 + self.stand_penalty(target),
                        ));
                    }
                }
                return;
            }
            if self.floor(p.down()) {
                let drop = side.y - y;
                if drop > self.opts.max_drop {
                    return;
                }
                out.push((
                    Step {
                        to: p,
                        kind: MoveKind::Descend,
                        breaks,
                        place: None,
                    },
                    WALK + dig + f64::from(drop) * 1.5 + self.stand_penalty(p),
                ));
                return;
            }
            y -= 1;
            if y < lowest {
                return;
            }
        }
    }

    fn vertical(&self, from: BlockPos, out: &mut Vec<(Step, f64)>) {
        let up = from.up();
        let down = from.down();
        // Only up through water: the air above the surface is no place to stand, and a
        // swimmer cannot rise out of the water to jump from there.
        if self.water(from) && self.water(up) && (self.free(up.up()) || self.water(up.up())) {
            out.push((step(up, MoveKind::SwimUp), SWIM));
        }
        if self.water(down) {
            out.push((step(down, MoveKind::SwimDown), SWIM));
        }
        if (self.climbable(from) || self.climbable(up))
            && self.free(up.up())
            && (self.free(up) || self.climbable(up))
        {
            out.push((step(up, MoveKind::ClimbUp), CLIMB_UP));
        }
        if self.climbable(down) {
            out.push((step(down, MoveKind::ClimbDown), CLIMB_DOWN));
        }
        // Pillar: jump and place a block where the feet were.
        if self.opts.scaffold_blocks > 0 && self.floor(down) && !self.water(from) {
            let mut breaks = Vec::new();
            if let Some(dig) = self.clear(&[up.up()], &mut breaks) {
                out.push((
                    Step {
                        to: up,
                        kind: MoveKind::Pillar,
                        breaks,
                        place: Some(from),
                    },
                    PLACE + WALK + dig,
                ));
            }
        }
        // Dig down: the floor goes, the one below must hold.
        if self.opts.can_dig
            && self.floor(down.down())
            && !self.water(from)
            && let Some(dig) = self.dig_cost(down)
        {
            out.push((
                Step {
                    to: down,
                    kind: MoveKind::DigDown,
                    breaks: vec![down],
                    place: None,
                },
                dig + WALK,
            ));
        }
    }
}

fn step(to: BlockPos, kind: MoveKind) -> Step {
    Step {
        to,
        kind,
        breaks: Vec::new(),
        place: None,
    }
}
