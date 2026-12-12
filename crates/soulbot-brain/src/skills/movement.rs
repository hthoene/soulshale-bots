//! Moving: following a path (with digging and building), following a player, exploring,
//! fleeing.

use soulbot_net::BlockPos;
use soulbot_path::{Goal as PathGoal, MoveKind, Path, Step, find_path, passable};
use soulbot_world::BlockView;

use super::dig::Digger;
use crate::util::{self, Held};
use crate::{Ctx, Skill, Status};

/// Ticks without getting closer to the next step before the path is planned again, around
/// that step.
const STUCK_TICKS: u32 = 60;
const MAX_REPLANS: u32 = 12;
/// Closer by this much (blocks) counts as progress (bobbing in water is not).
const PROGRESS: f64 = 0.2;
/// Failed moves remembered, so a new plan tries another way.
const MAX_AVOID: usize = 32;

/// Walks to a goal along a path, digging and placing blocks where the path says so.
#[derive(Debug)]
pub struct GoTo {
    goal: PathGoal,
    label: String,
    dig: bool,
    place: bool,
    sprint: bool,
    path: Option<Path>,
    index: usize,
    replans: u32,
    stuck: u32,
    /// Closest the bot came to the current step.
    best: f64,
    /// Where the current plan started.
    start: BlockPos,
    /// Moves that made no progress: planned around from now on.
    avoid: Vec<(BlockPos, BlockPos)>,
    digger: Option<Digger>,
    place_wait: u32,
}

impl GoTo {
    pub fn new(goal: PathGoal, label: impl Into<String>) -> Self {
        Self {
            goal,
            label: label.into(),
            dig: true,
            place: true,
            sprint: true,
            path: None,
            index: 0,
            replans: 0,
            stuck: 0,
            best: f64::INFINITY,
            start: BlockPos::default(),
            avoid: Vec::new(),
            digger: None,
            place_wait: 0,
        }
    }

    /// Only walking: no digging, no building (fleeing, following).
    #[must_use]
    pub fn walk_only(mut self) -> Self {
        self.dig = false;
        self.place = false;
        self
    }

    /// Walking and placing (bridges, pillars), no digging.
    #[must_use]
    pub fn no_dig(mut self) -> Self {
        self.dig = false;
        self
    }

    /// Walking and digging, no placing.
    #[must_use]
    pub fn no_building(mut self) -> Self {
        self.place = false;
        self
    }

    pub fn goal(&self) -> PathGoal {
        self.goal
    }

    fn plan(&mut self, ctx: &mut Ctx<'_>) -> Result<(), String> {
        self.replans += 1;
        if self.replans > MAX_REPLANS {
            return Err("no way there".to_owned());
        }
        let mut opts = util::path_options(ctx.world, ctx.keep, self.dig, self.place);
        let start = util::standing_block(ctx);
        let max = opts.max_nodes;
        opts.max_nodes = soulbot_path::node_budget(start, &self.goal, max);
        opts.avoid.clone_from(&self.avoid);
        let mut path = find_path(ctx.world, ctx.data, start, &self.goal, &opts);
        if path.steps.is_empty() && !path.complete && opts.max_nodes < max {
            // The budget follows the distance, but a goal close by can need a long way
            // (digging down to an ore under the feet): search once more with the full one.
            opts.max_nodes = max;
            path = find_path(ctx.world, ctx.data, start, &self.goal, &opts);
        }
        if path.steps.is_empty() && !path.complete {
            return Err(format!("no path from {start} ({} nodes)", path.expanded));
        }
        self.explain_water(ctx, start, &path);
        ctx.out.note(format!(
            "path {} steps, {} nodes{}",
            path.steps.len(),
            path.expanded,
            if path.complete { "" } else { ", partial" }
        ));
        self.path = Some(path);
        self.index = 0;
        self.stuck = 0;
        self.best = f64::INFINITY;
        self.start = start;
        Ok(())
    }

    /// Logs why a path goes into water, so it can be traced later: a player swims only when
    /// it is needed or clearly the shorter way.
    fn explain_water(&self, ctx: &mut Ctx<'_>, start: BlockPos, path: &Path) {
        let water = |p: BlockPos| ctx.world.state(p).is_some_and(soulbot_path::is_water);
        let swim = path.steps.iter().filter(|s| water(s.to)).count();
        if swim == 0 {
            return;
        }
        let into = match path.steps.iter().find(|s| water(s.to)) {
            Some(s) if !water(start) => format!(", into the water at {}", s.to),
            _ => String::new(),
        };
        ctx.out.decide(format!(
            "goto {}: path swims {swim} of {} blocks{into} (no cheaper dry way)",
            self.label,
            path.steps.len(),
        ));
    }

    /// No progress towards `step` for a while: plan again around this move.
    fn give_up_step(&mut self, ctx: &mut Ctx<'_>, from: BlockPos, step: &Step) {
        ctx.out.decide(format!(
            "goto {}: no progress from {from} to {} ({:?}) for {} s, trying another way",
            self.label,
            step.to,
            step.kind,
            STUCK_TICKS / 20
        ));
        if self.avoid.len() >= MAX_AVOID {
            self.avoid.remove(0);
        }
        self.avoid.push((from, step.to));
        self.path = None;
    }

    fn step_done(ctx: &Ctx<'_>, step: &Step) -> bool {
        let feet = util::feet_block(ctx);
        if feet != step.to {
            return false;
        }
        let b = ctx.body;
        let c = step.to.bottom_center();
        let dx = b.pos[0] - c[0];
        let dz = b.pos[2] - c[2];
        let centered = dx * dx + dz * dz < 0.35 * 0.35;
        let supported = b.on_ground
            || b.in_water
            || b.in_lava
            || matches!(step.kind, MoveKind::ClimbUp | MoveKind::ClimbDown);
        centered && supported
    }

    /// Places the step's block; true when nothing (more) is to be placed.
    fn place_block(&mut self, ctx: &mut Ctx<'_>, step: &Step) -> bool {
        let Some(target) = step.place else {
            return true;
        };
        if ctx.world.state(target).is_some_and(|s| !passable(s)) {
            return true;
        }
        if step.kind == MoveKind::Pillar {
            // Jump, then place under the feet once they are above the target block.
            ctx.out.controls.jump = true;
            if ctx.body.pos[1] < f64::from(target.y) + 1.0 {
                return false;
            }
        }
        if self.place_wait > 0 {
            self.place_wait -= 1;
            return false;
        }
        let Some(block) = util::cheapest_scaffold(ctx.world, ctx.keep) else {
            self.path = None;
            return false;
        };
        match util::hold(ctx, |i| i == block) {
            Held::Ready => {}
            Held::Pending => return false,
            Held::Missing => {
                self.path = None;
                return false;
            }
        }
        if util::support_for(ctx.world, target).is_none() {
            self.path = None;
            return false;
        }
        // Sneaking keeps the bot on the edge of a bridge; in water it would sink.
        let sneak = step.kind != MoveKind::Pillar && !ctx.body.in_water;
        let Some(hit) = util::place_aim(ctx, target) else {
            // The face to place against is not in view yet (the side of the own floor seen
            // from the middle of the block): sneak to the edge until it is, as players do.
            // A pillar waits for the jump to lift the eyes above it.
            if step.kind != MoveKind::Pillar {
                self.walk(ctx, step, 0);
                ctx.out.controls.sneak = sneak;
                ctx.out.controls.sprint = false;
            }
            return false;
        };
        ctx.out.controls.sneak = sneak;
        util::click_on(ctx, &hit, soulbot_net::out::Hand::Main);
        self.place_wait = 4;
        false
    }

    fn walk(&mut self, ctx: &mut Ctx<'_>, step: &Step, straight_ahead: usize) {
        let c = step.to.bottom_center();
        let b = ctx.body;
        let dx = c[0] - b.pos[0];
        let dz = c[2] - b.pos[2];
        let horizontal = (dx * dx + dz * dz).sqrt();
        // A step straight up or down (pillar, dig down, climb, swim up) has no direction:
        // keep the current one rather than turning to whatever the rounding says.
        let yaw = if horizontal > 0.3 {
            soulbot_physics::look_angles(b.eye(), [c[0], b.eye()[1], c[2]]).0
        } else {
            b.yaw
        };
        ctx.out.steer(yaw);
        ctx.out.controls.forward = if horizontal > 0.15 { 1.0 } else { 0.0 };
        let up = matches!(
            step.kind,
            MoveKind::Ascend | MoveKind::ClimbUp | MoveKind::SwimUp | MoveKind::Pillar
        );
        // In water, jump keeps the swimmer up; a step to a lower block (swimming down, a
        // deeper neighbour) needs it released, else the bot bobs at the surface.
        let lower = step.to.y < util::feet_block(ctx).y;
        if up || (b.horizontal_collision && b.on_ground) || (b.in_water && !lower) {
            ctx.out.controls.jump = true;
        }
        if matches!(step.kind, MoveKind::ClimbDown) {
            ctx.out.controls.forward = 0.0;
        }
        ctx.out.controls.sprint = self.sprint
            && straight_ahead >= 3
            && ctx.world.player.food > 6
            && step.kind == MoveKind::Walk
            && !b.in_water;
    }
}

impl Skill for GoTo {
    fn name(&self) -> String {
        format!("goto {}", self.label)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let feet = util::feet_block(ctx);
        if self.goal.reached(ctx.world, feet) && (ctx.body.on_ground || ctx.body.in_water) {
            return Status::Done;
        }
        if let Some(d) = self.digger.as_mut() {
            // Digging is progress: the time it takes does not count as stuck.
            self.stuck = 0;
            match d.tick(ctx) {
                Status::Running => return Status::Running,
                Status::Done => self.digger = None,
                Status::Failed(why) => {
                    ctx.out.note(format!("dig failed: {why}"));
                    self.digger = None;
                    self.path = None;
                }
            }
        }
        let needs_plan = self
            .path
            .as_ref()
            .is_none_or(|p| self.index >= p.steps.len());
        if needs_plan {
            if let Some(p) = &self.path
                && !p.complete
                && self.index >= p.steps.len()
            {
                // The end of a partial path: plan the next leg from here.
                self.replans = self.replans.saturating_sub(1);
            }
            if let Err(e) = self.plan(ctx) {
                return Status::Failed(e);
            }
        }
        let Some(path) = self.path.clone() else {
            return Status::Running;
        };
        let Some(step) = path.steps.get(self.index) else {
            return Status::Running;
        };
        if Self::step_done(ctx, step) {
            self.index += 1;
            self.stuck = 0;
            self.best = f64::INFINITY;
            return Status::Running;
        }
        // Skip ahead when the bot already stands on a later step (falls, shortcuts).
        if let Some(k) = path
            .steps
            .iter()
            .skip(self.index + 1)
            .position(|s| s.to == feet)
        {
            self.index += k + 1;
            self.stuck = 0;
            self.best = f64::INFINITY;
            return Status::Running;
        }
        let from = if self.index == 0 {
            self.start
        } else {
            path.steps.get(self.index - 1).map_or(feet, |s| s.to)
        };
        // Progress is getting closer to the step, not just moving (a swimmer bobbing against
        // a bank too high, a bot pushed back by a current or stuck on a fence edge moves
        // without getting anywhere).
        let c = step.to.bottom_center();
        let p = ctx.body.pos;
        let d = ((c[0] - p[0]).powi(2) + (c[1] - p[1]).powi(2) + (c[2] - p[2]).powi(2)).sqrt();
        if d + PROGRESS < self.best {
            self.best = d;
            self.stuck = 0;
        } else {
            self.stuck += 1;
            if self.stuck > STUCK_TICKS {
                self.give_up_step(ctx, from, step);
                return Status::Running;
            }
        }
        // Dig what is in the way.
        for &b in &step.breaks {
            if ctx
                .world
                .state(b)
                .is_some_and(|s| !passable(s) && s.fluid_state().is_empty())
            {
                if let Some(d) = self.digger.replace(Digger::new(b)) {
                    d.abort(ctx);
                }
                return Status::Running;
            }
        }
        if !self.place_block(ctx, step) {
            return Status::Running;
        }
        let dir = (step.to.x - from.x, step.to.z - from.z);
        let straight = path
            .steps
            .iter()
            .skip(self.index)
            .take(6)
            .scan(from, |prev, s| {
                let d = (s.to.x - prev.x, s.to.z - prev.z);
                *prev = s.to;
                Some(d == dir && s.to.y == from.y)
            })
            .take_while(|ok| *ok)
            .count();
        self.walk(ctx, step, straight);
        Status::Running
    }

    fn busy(&self) -> bool {
        self.digger.as_ref().is_some_and(Digger::started)
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(d) = self.digger.take() {
            d.abort(ctx);
        }
    }
}

/// Walks off in a seeded random direction to find new terrain.
#[derive(Debug)]
pub struct Explore {
    distance: i32,
    walk: Option<GoTo>,
    legs: u32,
    max_legs: u32,
    deep: Option<i32>,
    /// Stop as soon as one of these blocks is known within [`LOOK_RADIUS`].
    look_for: Vec<u16>,
    ticks: u32,
}

/// How far an exploring bot checks for what it looks for.
const LOOK_RADIUS: i32 = 40;
/// Ticks per block a leg may take before a new direction is chosen.
const TICKS_PER_BLOCK: u32 = 12;

impl Explore {
    /// Explores on the surface for `legs` legs of `distance` blocks.
    pub fn surface(distance: i32, legs: u32) -> Self {
        Self {
            distance,
            walk: None,
            legs: 0,
            max_legs: legs,
            deep: None,
            look_for: Vec::new(),
            ticks: 0,
        }
    }

    /// Ends the exploration once one of `blocks` is in sight of the world model.
    #[must_use]
    pub fn looking_for(mut self, blocks: Vec<u16>) -> Self {
        self.look_for = blocks;
        self
    }

    /// Digs down to `y` and tunnels there (strip mining).
    pub fn underground(y: i32, distance: i32, legs: u32) -> Self {
        Self {
            distance,
            walk: None,
            legs: 0,
            max_legs: legs,
            deep: Some(y),
            look_for: Vec::new(),
            ticks: 0,
        }
    }
}

impl Skill for Explore {
    fn name(&self) -> String {
        match self.deep {
            Some(y) => format!("strip-mine y={y}"),
            None => "explore".to_owned(),
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        if !self.look_for.is_empty() && self.ticks.is_multiple_of(20) {
            let wanted = &self.look_for;
            let found = ctx
                .world
                .find_blocks(ctx.world.feet(), LOOK_RADIUS, 1, |s| {
                    wanted.contains(&s.block().0)
                });
            if !found.is_empty() {
                return Status::Done;
            }
        }
        // Tunnels are dug block by block: much slower than walking, plus the way down.
        let per_block = if self.deep.is_some() {
            TICKS_PER_BLOCK * 4
        } else {
            TICKS_PER_BLOCK
        };
        let extra = if self.deep.is_some() { 3000 } else { 200 };
        let limit = u32::try_from(self.distance).unwrap_or(48) * per_block;
        if self.ticks > limit * self.max_legs.max(1) + extra {
            if let Some(w) = self.walk.as_mut() {
                w.cancel(ctx);
            }
            return Status::Done;
        }
        if self.walk.is_none() {
            if self.legs >= self.max_legs {
                return Status::Done;
            }
            self.legs += 1;
            let feet = ctx.world.feet();
            let goal = match self.deep {
                Some(y) if feet.y > y + 1 => PathGoal::Y(y),
                Some(_) => {
                    // A straight tunnel in a seeded cardinal direction.
                    let (dx, dz) = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        [usize::try_from(ctx.rng.below(4)).unwrap_or(0)];
                    PathGoal::Block(feet.offset(dx * self.distance, 0, dz * self.distance))
                }
                None => {
                    let a = ctx.rng.range_f64(0.0, std::f64::consts::TAU);
                    let d = f64::from(self.distance);
                    let x = feet.x + soulbot_net::floor_i32(a.cos() * d);
                    let z = feet.z + soulbot_net::floor_i32(a.sin() * d);
                    // Arriving near the point still means a few blocks walked (a short leg
                    // would else count as arrived where it starts).
                    PathGoal::Near(BlockPos::new(x, feet.y, z), (d / 2.0).min(8.0))
                }
            };
            self.walk = Some(GoTo::new(goal, "explore"));
        }
        if let Some(w) = self.walk.as_mut()
            && w.tick(ctx) != Status::Running
        {
            self.walk = None;
        }
        Status::Running
    }

    fn busy(&self) -> bool {
        self.walk.as_ref().is_some_and(GoTo::busy)
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(w) = self.walk.as_mut() {
            w.cancel(ctx);
        }
    }
}
