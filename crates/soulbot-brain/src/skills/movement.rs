//! Moving: following a path (with digging and building), following a player, exploring,
//! fleeing.

use soulbot_net::BlockPos;
use soulbot_net::out::DigAction;
use soulbot_path::{Goal as PathGoal, MoveKind, Path, Step, find_path, passable};
use soulbot_world::BlockView;

use super::dig::Digger;
use crate::util::{self, Held};
use crate::{Action, Ctx, Skill, Status};

/// Ticks without reaching the next step before the path is planned again.
const STUCK_TICKS: u32 = 60;
const MAX_REPLANS: u32 = 12;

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
    last_feet: BlockPos,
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
            last_feet: BlockPos::default(),
            digger: None,
            place_wait: 0,
        }
    }

    /// Only walking: no digging, no building (fleeing, following).
    pub fn walk_only(mut self) -> Self {
        self.dig = false;
        self.place = false;
        self
    }

    /// Walking and digging, no placing.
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
        let mut opts = util::path_options(ctx.world, self.dig, self.place);
        let start = util::standing_block(ctx);
        opts.max_nodes = soulbot_path::node_budget(start, &self.goal, opts.max_nodes);
        let path = find_path(ctx.world, ctx.data, start, &self.goal, &opts);
        if path.steps.is_empty() && !path.complete {
            return Err(format!("no path from {start} ({} nodes)", path.expanded));
        }
        ctx.out.note(format!(
            "path {} steps, {} nodes{}",
            path.steps.len(),
            path.expanded,
            if path.complete { "" } else { ", partial" }
        ));
        self.path = Some(path);
        self.index = 0;
        self.stuck = 0;
        Ok(())
    }

    fn step_done(&self, ctx: &Ctx<'_>, step: &Step) -> bool {
        let feet = ctx.world.feet();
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
    fn place_block(&mut self, ctx: &mut Ctx<'_>, step: &Step, from: BlockPos) -> bool {
        let Some(target) = step.place else {
            return true;
        };
        if ctx.world.state(target).is_some_and(|s| !passable(s)) {
            return true;
        }
        if step.kind == MoveKind::Pillar {
            // Jump, then place under the feet once they are above the block.
            ctx.out.controls.jump = true;
            if ctx.body.pos[1] < f64::from(from.y) + 1.0 {
                return false;
            }
        }
        if self.place_wait > 0 {
            self.place_wait -= 1;
            return false;
        }
        let items = util::scaffold_items();
        match util::hold(ctx, |i| items.contains(&i)) {
            Held::Ready => {}
            Held::Pending => return false,
            Held::Missing => {
                self.path = None;
                return false;
            }
        }
        let Some((support, face)) = util::support_for(ctx.world, target) else {
            self.path = None;
            return false;
        };
        ctx.out.look_at(ctx.body, util::face_center(support, face));
        ctx.out.controls.sneak = step.kind != MoveKind::Pillar;
        ctx.out.act(Action::UseOn {
            hand: soulbot_net::out::Hand::Main,
            pos: support,
            face,
            cursor: [0.5, 0.5, 0.5],
        });
        self.place_wait = 4;
        false
    }

    fn walk(&mut self, ctx: &mut Ctx<'_>, step: &Step, straight_ahead: usize) {
        let c = step.to.bottom_center();
        let b = ctx.body;
        let (yaw, _) = soulbot_physics::look_angles(b.eye(), [c[0], b.eye()[1], c[2]]);
        ctx.out.look = Some((yaw, 0.0));
        let dx = c[0] - b.pos[0];
        let dz = c[2] - b.pos[2];
        let horizontal = (dx * dx + dz * dz).sqrt();
        ctx.out.controls.forward = if horizontal > 0.15 { 1.0 } else { 0.0 };
        let up = matches!(
            step.kind,
            MoveKind::Ascend | MoveKind::ClimbUp | MoveKind::SwimUp | MoveKind::Pillar
        );
        if up
            || (b.horizontal_collision && b.on_ground)
            || (b.in_water && !matches!(step.kind, MoveKind::SwimDown))
        {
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
        let feet = ctx.world.feet();
        if self.goal.reached(feet) && (ctx.body.on_ground || ctx.body.in_water) {
            return Status::Done;
        }
        if let Some(d) = self.digger.as_mut() {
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
        if self.step_done(ctx, step) {
            self.index += 1;
            self.stuck = 0;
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
            return Status::Running;
        }
        if feet == self.last_feet {
            self.stuck += 1;
            if self.stuck > STUCK_TICKS {
                ctx.out.note("stuck, planning again");
                self.path = None;
                return Status::Running;
            }
        } else {
            self.last_feet = feet;
            self.stuck = 0;
        }
        // Dig what is in the way.
        for &b in &step.breaks {
            if ctx
                .world
                .state(b)
                .is_some_and(|s| !passable(s) && s.fluid_state().is_empty())
            {
                self.digger = Some(Digger::new(b));
                return Status::Running;
            }
        }
        let from = if self.index == 0 {
            feet
        } else {
            path.steps.get(self.index - 1).map_or(feet, |s| s.to)
        };
        if !self.place_block(ctx, step, from) {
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

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(d) = self.digger.take()
            && d.started()
        {
            ctx.out.act(Action::Dig {
                action: DigAction::Abort,
                pos: d.pos(),
                face: soulbot_net::Face::Up,
            });
        }
    }
}

/// Keeps close to a player.
#[derive(Debug)]
pub struct Follow {
    player: String,
    distance: f64,
    walk: Option<GoTo>,
    replan_at: u64,
}

impl Follow {
    pub fn new(player: impl Into<String>, distance: f64) -> Self {
        Self {
            player: player.into(),
            distance,
            walk: None,
            replan_at: 0,
        }
    }
}

impl Skill for Follow {
    fn name(&self) -> String {
        format!("follow {}", self.player)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let Some(target) = ctx.world.player_entity(&self.player) else {
            return Status::Failed(format!("{} is not in view", self.player));
        };
        let pos = BlockPos::containing(target.pos[0], target.pos[1] + 0.1, target.pos[2]);
        let close = target.dist_sq(ctx.body.pos) <= self.distance * self.distance;
        if close {
            self.walk = None;
            ctx.out.look_at(
                ctx.body,
                [target.pos[0], target.pos[1] + 1.6, target.pos[2]],
            );
            return Status::Running;
        }
        if self.walk.is_none() || ctx.tick >= self.replan_at {
            self.walk =
                Some(GoTo::new(PathGoal::Near(pos, self.distance), &self.player).walk_only());
            self.replan_at = ctx.tick + 20;
        }
        if let Some(w) = self.walk.as_mut()
            && w.tick(ctx) != Status::Running
        {
            self.walk = None;
        }
        Status::Running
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
                    PathGoal::Near(BlockPos::new(x, feet.y, z), 8.0)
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

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(w) = self.walk.as_mut() {
            w.cancel(ctx);
        }
    }
}

/// Runs away from a point until far enough.
#[derive(Debug)]
pub struct Flee {
    from: BlockPos,
    walk: GoTo,
}

impl Flee {
    pub fn new(from: BlockPos, distance: f64) -> Self {
        Self {
            from,
            walk: GoTo::new(PathGoal::Away(from, distance), "away").walk_only(),
        }
    }
}

impl Skill for Flee {
    fn name(&self) -> String {
        format!("flee {}", self.from)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.walk.tick(ctx)
    }
}
