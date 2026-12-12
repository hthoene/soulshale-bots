//! Getting out of a fight the bot cannot win, like a good player: hide from shooters behind
//! blocks, hold a dead end where only one mob reaches at a time, or run; and, as the last
//! resort, dig into the ground and close the hole above until the danger is gone.

use soulbot_net::BlockPos;
use soulbot_path::Goal as PathGoal;
use soulbot_world::{BlockView, Entity, World};

use super::assess::{self, at_hand, one_at_a_time};
use super::tactics::{self, Style};
use super::{Fight, Retreat, is_threat, line_clear, retreat};
use crate::skills::{Digger, Eat, GoTo, Place};
use crate::util;
use crate::{Ctx, Skill, Status};

/// The fight odds below which a disengaged bot goes back to fighting.
pub const WINNABLE: f64 = 0.6;
/// Ticks without a threat nearby before the danger counts as gone.
const QUIET: u32 = 40;
/// Ticks in cover after which a bot that cannot heal there walks off instead.
const COVER_WAIT: u64 = 300;
/// Ticks in cover with a shooter still waiting outside after which the bot gives up the
/// standoff and gets out of its range (a skeleton in the shade does not leave by itself).
const STANDOFF: u64 = 1200;
/// Health a bot waiting in cover must gain over [`STANDOFF`] for the wait to be worth it.
const STANDOFF_HEAL: f32 = 4.0;
/// How far a bot runs from a shooter it leaves: out of its follow range (16) and its sight.
const OUT_OF_RANGE: f64 = 28.0;

/// Where the bot gets away to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Out of the shooters' sight.
    Cover(BlockPos),
    /// A dead end: blocked on three sides, so one melee mob reaches at a time.
    Choke(BlockPos),
    Run,
}

/// Disengages from an overwhelming fight (the retreat reflex).
#[derive(Debug)]
pub struct Disengage {
    from: i32,
    mode: Option<Mode>,
    walk: Option<GoTo>,
    run: Option<Retreat>,
    hold: Option<Fight>,
    tried: Vec<BlockPos>,
    quiet: u32,
    /// Ticks a shooter has seen the bot in its cover.
    seen: u32,
    started: u64,
    /// When the bot reached its cover and its health then.
    in_cover: Option<(u64, f32)>,
    /// A meal in cover, and when the next may start after one failed.
    eat: Option<Eat>,
    eat_after: u64,
    /// Running out of a shooter's range (a standoff given up): further than a plain run.
    far: bool,
}

impl Disengage {
    pub fn new(from: i32) -> Self {
        Self {
            from,
            mode: None,
            walk: None,
            run: None,
            hold: None,
            tried: Vec::new(),
            quiet: 0,
            seen: 0,
            started: 0,
            in_cover: None,
            eat: None,
            eat_after: 0,
            far: false,
        }
    }

    fn stop_parts(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(mut r) = self.run.take() {
            r.cancel(ctx);
        }
        if let Some(mut h) = self.hold.take() {
            h.cancel(ctx);
        }
        if let Some(mut e) = self.eat.take() {
            e.cancel(ctx);
        }
        self.walk = None;
        self.in_cover = None;
    }

    /// Picks where to go: cover from shooters, a dead end against melee mobs, else running.
    fn plan(&self, ctx: &Ctx<'_>, threats: &[&Entity]) -> Result<Mode, String> {
        plan(ctx, threats, &self.tried)
    }

    /// How the bot could get away from the threats around it, if at all.
    pub fn way_out(ctx: &Ctx<'_>) -> Option<WayOut> {
        let threats = ctx
            .world
            .nearby_entities(16.0, |e| is_threat(e, ctx.world, ctx.tick));
        if threats.is_empty() {
            return None;
        }
        match plan(ctx, &threats, &[]).ok()? {
            Mode::Cover(_) | Mode::Choke(_) => Some(WayOut::Hide),
            Mode::Run => Some(WayOut::Run),
        }
    }
}

/// How a bot gets away from a fight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WayOut {
    /// Cover from shooters, or a dead end where one melee mob reaches at a time.
    Hide,
    /// Only running.
    Run,
}

fn plan(ctx: &Ctx<'_>, threats: &[&Entity], tried: &[BlockPos]) -> Result<Mode, String> {
    let me = ctx.body.pos;
    let melee: Vec<&Entity> = threats
        .iter()
        .copied()
        .filter(|e| !shooter(e) && e.dist_sq(me) < 144.0)
        .collect();
    let shooters: Vec<&Entity> = threats.iter().copied().filter(|e| shooter(e)).collect();
    // Cover only helps against shooters alone: melee mobs on the way find the bot there.
    if threats.iter().all(|e| shooter(e))
        && let Some(p) = cover_spot(ctx, &shooters, tried)
    {
        return Ok(Mode::Cover(p));
    }
    // A dead end only helps when the bot beats them one by one.
    if !melee.is_empty()
        && one_at_a_time(ctx).ratio < 1.0
        && let Some(p) = choke_spot(ctx, &melee, &shooters, tried)
    {
        return Ok(Mode::Choke(p));
    }
    if !assess::holds_ground(ctx.world)
        && threats.iter().all(|e| tactics::can_outrun(e.name()))
        && room_to_run(ctx, threats)
    {
        return Ok(Mode::Run);
    }
    Err("cannot run from them and no cover nearby".to_owned())
}

/// Whether there is open ground to run on, away from the threats without a wall, a drop or a
/// hazard, far enough to get out of their follow range (running into a corner only gets the
/// bot hit from behind, and mobs that still follow catch up again).
fn room_to_run(ctx: &Ctx<'_>, threats: &[&Entity]) -> bool {
    let w = ctx.world;
    let me = ctx.body.pos;
    let nearest = threats
        .iter()
        .map(|e| e.dist_sq(me).sqrt())
        .fold(f64::INFINITY, f64::min);
    let follow = threats
        .iter()
        .map(|e| assess::follow_range(e))
        .fold(16.0, f64::max);
    let need = (follow + 4.0 - nearest).clamp(16.0, 48.0);
    let dry = !ctx.body.in_water;
    let from: Vec<[f64; 3]> = threats.iter().map(|e| e.pos).collect();
    let Some((dx, dz)) = retreat::escape_dir(w, ctx.body.pos, &from, dry) else {
        return false;
    };
    let mut p = ctx.body.pos;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "`need` is clamped to 16..=48, so the step count is small and positive"
    )]
    let steps = (need / 1.6).ceil() as usize;
    for _ in 0..steps {
        if !retreat::safe_step(w, p, dx, dz, dry) {
            return false;
        }
        p = [p[0] + dx * 1.6, p[1], p[2] + dz * 1.6];
        // Follow the ground up a step or down a few.
        let column = BlockPos::containing(p[0], p[1] + 0.01, p[2]);
        let Some(floor) = (-3..=1)
            .rev()
            .map(|dy| column.offset(0, dy, 0))
            .find(|&q| solid(w, q.offset(0, -1, 0)) && !solid(w, q))
        else {
            return false;
        };
        p[1] = f64::from(floor.y);
    }
    true
}

/// Fights from afar (or throws potions): breaking its line of sight helps.
fn shooter(e: &Entity) -> bool {
    matches!(tactics::style(e.name()), Style::Ranged)
}

fn solid(world: &World, p: BlockPos) -> bool {
    world
        .state(p)
        .is_some_and(|s| !s.collision_shape().is_empty())
}

fn eye_at(p: BlockPos) -> [f64; 3] {
    [
        f64::from(p.x) + 0.5,
        f64::from(p.y) + 1.62,
        f64::from(p.z) + 0.5,
    ]
}

fn dist(a: [f64; 3], p: BlockPos) -> f64 {
    let c = p.bottom_center();
    ((a[0] - c[0]).powi(2) + (a[1] - c[1]).powi(2) + (a[2] - c[2]).powi(2)).sqrt()
}

/// Standable spots within `r` blocks of the bot, nearest first.
fn spots(ctx: &Ctx<'_>, r: i32, tried: &[BlockPos]) -> Vec<BlockPos> {
    let feet = ctx.world.feet();
    let mut out = Vec::new();
    for dy in -2..=2 {
        for dx in -r..=r {
            for dz in -r..=r {
                let p = feet.offset(dx, dy, dz);
                if !tried.contains(&p) && soulbot_path::can_stand(ctx.world, ctx.data, p) {
                    out.push(p);
                }
            }
        }
    }
    out.sort_by_key(|p| (p.dist_sq(feet), p.x, p.y, p.z));
    out
}

/// The nearest spot no shooter sees, at least four blocks from each.
fn cover_spot(ctx: &Ctx<'_>, shooters: &[&Entity], tried: &[BlockPos]) -> Option<BlockPos> {
    if shooters.is_empty() {
        return None;
    }
    spots(ctx, 8, tried).into_iter().find(|&p| {
        let eye = eye_at(p);
        shooters.iter().all(|s| {
            let seye = [s.pos[0], s.pos[1] + s.height() * 0.85, s.pos[2]];
            dist(s.pos, p) > 4.0 && !line_clear(ctx.world, seye, eye)
        })
    })
}

/// The nearest dead end the bot reaches before the melee mobs do, out of the shooters'
/// sight: walls on three sides, and the way in walled on both sides too (a mob reaches a
/// player diagonally, so a gap only one block deep lets three hit at once).
fn choke_spot(
    ctx: &Ctx<'_>,
    melee: &[&Entity],
    shooters: &[&Entity],
    tried: &[BlockPos],
) -> Option<BlockPos> {
    let w = ctx.world;
    let me = ctx.body.pos;
    spots(ctx, 10, tried).into_iter().find(|&p| {
        let wall = |q: BlockPos| solid(w, q) || solid(w, q.up());
        let open: Vec<(i32, i32)> = [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .into_iter()
            .filter(|&(x, z)| !wall(p.offset(x, 0, z)))
            .collect();
        let narrow = match open.as_slice() {
            &[(x, z)] => wall(p.offset(x + z, 0, z + x)) && wall(p.offset(x - z, 0, z - x)),
            _ => false,
        };
        let mine = dist(me, p);
        narrow
            && melee.iter().all(|m| dist(m.pos, p) > mine + 1.5)
            && shooters.iter().all(|s| {
                let seye = [s.pos[0], s.pos[1] + s.height() * 0.85, s.pos[2]];
                !line_clear(w, seye, eye_at(p))
            })
    })
}

impl Skill for Disengage {
    fn name(&self) -> String {
        match self.mode {
            Some(Mode::Cover(p)) => format!("retreat: take cover at {p}"),
            Some(Mode::Choke(p)) => format!("retreat: hold the gap at {p}"),
            Some(Mode::Run) => format!("retreat: run from {}", self.from),
            None => "retreat".to_owned(),
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if self.started == 0 {
            self.started = ctx.tick;
        }
        let me = ctx.body.pos;
        let threats = ctx
            .world
            .nearby_entities(16.0, |e| is_threat(e, ctx.world, ctx.tick));
        self.quiet = if threats.is_empty() {
            self.quiet + 1
        } else {
            0
        };
        if self.quiet > QUIET || ctx.tick > self.started + 2400 {
            self.stop_parts(ctx);
            return Status::Done;
        }
        if !threats.is_empty() && ctx.tick.is_multiple_of(10) && self.winnable(ctx, &threats) {
            // Healed, or fewer of them: back to the fight (the fight reflex takes over).
            self.stop_parts(ctx);
            return Status::Done;
        }
        let melee_close = threats.iter().any(|e| !shooter(e) && e.dist_sq(me) < 36.0);
        if matches!(self.mode, Some(Mode::Cover(_))) && melee_close {
            // Melee mobs found the hiding place: plan again.
            self.stop_parts(ctx);
            self.mode = None;
        }
        if self.mode.is_none() {
            if threats.is_empty() {
                return Status::Running;
            }
            match self.plan(ctx, &threats) {
                Ok(m) => {
                    ctx.out.note(format!("disengage: {m:?}"));
                    self.mode = Some(m);
                }
                Err(e) => return Status::Failed(e),
            }
        }
        match self.mode {
            Some(Mode::Cover(p) | Mode::Choke(p)) => self.at_spot(ctx, p, &threats),
            Some(Mode::Run) => self.running(ctx, &threats),
            None => Status::Running,
        }
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        self.stop_parts(ctx);
    }
}

impl Disengage {
    /// Whether the fight can be won again. In cover the shooter the bot hides from counts
    /// although it cannot see the bot: it waits outside, and stepping out (back to the work)
    /// walks into its arrows again.
    fn winnable(&self, ctx: &Ctx<'_>, threats: &[&Entity]) -> bool {
        let odds = match (self.mode, threats.iter().find(|e| shooter(e))) {
            (Some(Mode::Cover(_)) | None, Some(s)) => assess::against(ctx, s.id),
            _ => at_hand(ctx),
        };
        odds.ratio < WINNABLE
    }

    /// Walks to the cover or the dead end, then waits there (behind cover) or holds it.
    fn at_spot(&mut self, ctx: &mut Ctx<'_>, p: BlockPos, threats: &[&Entity]) -> Status {
        let feet = ctx.world.feet();
        if feet != p && self.hold.is_none() {
            let walk = self
                .walk
                .get_or_insert_with(|| GoTo::new(PathGoal::Block(p), "to cover").walk_only());
            match walk.tick(ctx) {
                Status::Running => return Status::Running,
                Status::Done => self.walk = None,
                Status::Failed(_) => {
                    self.walk = None;
                    self.tried.push(p);
                    self.mode = None;
                    return Status::Running;
                }
            }
        }
        if let Some(Mode::Choke(_)) = self.mode {
            if ctx.world.player.health <= 6.0 {
                // Losing even here: run if that works, else give up the plan.
                self.stop_parts(ctx);
                self.tried.push(p);
                self.mode = threats
                    .iter()
                    .all(|e| tactics::can_outrun(e.name()))
                    .then_some(Mode::Run);
                return if self.mode.is_some() {
                    Status::Running
                } else {
                    Status::Failed("losing at the gap".to_owned())
                };
            }
            let Some(near) = threats.first() else {
                return Status::Running;
            };
            let hold = self
                .hold
                .get_or_insert_with(|| Fight::defend(near.id).hold());
            if hold.tick(ctx) != Status::Running {
                self.hold = None;
            }
            return Status::Running;
        }
        // In cover: keep still, face the nearest threat (sneaking: no step out by accident).
        // A shooter that moved round and sees the bot again: find other cover.
        let eye = ctx.body.eye();
        let exposed = threats.iter().any(|s| {
            shooter(s)
                && line_clear(
                    ctx.world,
                    [s.pos[0], s.pos[1] + s.height() * 0.85, s.pos[2]],
                    eye,
                )
        });
        self.seen = if exposed { self.seen + 1 } else { 0 };
        if self.seen > 20 {
            self.seen = 0;
            self.tried.push(p);
            self.mode = None;
            self.in_cover = None;
            return Status::Running;
        }
        let health = ctx.world.player.health;
        let (since, health_then) = *self.in_cover.get_or_insert((ctx.tick, health));
        // Out of sight: eat, so the wait heals (natural regeneration needs a full food bar).
        if !exposed && let Some(status) = self.meal(ctx) {
            return status;
        }
        // Waiting in cover only helps while the bot heals; without the food for that, a
        // shooter that stays (in the shade of a tree by day) is waited for in vain: walk off
        // out of its range instead. Healing too slowly for a long wait is the same standoff.
        let heals =
            ctx.world.player.food >= crate::hunger::HEALS || util::food_to_eat(ctx.world).is_some();
        let waited = ctx.tick.saturating_sub(since);
        let stale = waited > STANDOFF && health < health_then + STANDOFF_HEAL;
        if ((!heals && waited > COVER_WAIT) || stale)
            && threats.iter().all(|e| tactics::can_outrun(e.name()))
        {
            ctx.out.note(format!(
                "disengage: {} in cover for {} s (health {health:.0}, was {health_then:.0}), leaving its range",
                if heals { "standoff" } else { "cannot heal" },
                waited / 20
            ));
            self.stop_parts(ctx);
            self.mode = Some(Mode::Run);
            self.far = true;
            return Status::Running;
        }
        if let Some(t) = threats.first() {
            ctx.out.look_at(ctx.body, t.center());
        }
        ctx.out.controls.sneak = true;
        Status::Running
    }

    /// Eats in cover when hurt and something is there to eat; `None` when no meal runs.
    fn meal(&mut self, ctx: &mut Ctx<'_>) -> Option<Status> {
        let p = &ctx.world.player;
        let hungry = p.food <= 14 || (p.health < 20.0 && p.food < 20);
        let can_eat = ctx.tick >= self.eat_after && util::food_to_eat(ctx.world).is_some();
        if self.eat.is_none() && !(hungry && can_eat) {
            return None;
        }
        let eat = self.eat.get_or_insert_with(Eat::default);
        match eat.tick(ctx) {
            Status::Running => return Some(Status::Running),
            Status::Done => {}
            Status::Failed(_) => self.eat_after = ctx.tick + 200,
        }
        self.eat = None;
        None
    }

    fn running(&mut self, ctx: &mut Ctx<'_>, threats: &[&Entity]) -> Status {
        let Some(near) = threats.first() else {
            return Status::Running;
        };
        let distance = if self.far { OUT_OF_RANGE } else { 20.0 };
        let run = self
            .run
            .get_or_insert_with(|| Retreat::new(near.id, distance));
        match run.tick(ctx) {
            Status::Running => Status::Running,
            Status::Done => {
                self.run = None;
                Status::Running
            }
            Status::Failed(e) => {
                self.run = None;
                Status::Failed(e)
            }
        }
    }
}

/// The last resort against a fight the bot can neither win nor run from: dig three blocks
/// down, close the hole above with the cheapest block, wait until the danger is gone (or
/// day comes), then climb out again. A bot already shut in (a hole, a closed cave) holds
/// the spot instead ([`Shelter::hold`]).
#[derive(Debug)]
pub struct Shelter {
    top: Option<BlockPos>,
    dig: Option<Digger>,
    cover: Option<Place>,
    closed: bool,
    /// Holding a closed space the bot is already in: no digging, and the goal digs its way
    /// out afterwards.
    hold: bool,
    /// Every gap around the body is closed (or cannot be).
    sealed: bool,
    seal: Option<(BlockPos, Place)>,
    /// Gaps that could not be closed.
    open: Vec<BlockPos>,
    out: Option<GoTo>,
    eat: Option<Eat>,
    /// No eating before this tick (after eating failed).
    eat_after: u64,
    quiet: u32,
    waited: u32,
    started: u64,
    /// Dug in for the night: waits for the morning, not only for the danger to pass.
    until_day: bool,
}

/// How deep the shelter goes (the closing block sits in the ground, held by its walls).
const DEPTH: i32 = 3;

impl Shelter {
    pub fn new() -> Self {
        Self {
            top: None,
            dig: None,
            cover: None,
            closed: false,
            hold: false,
            sealed: false,
            seal: None,
            open: Vec::new(),
            out: None,
            eat: None,
            eat_after: 0,
            quiet: 0,
            waited: 0,
            started: 0,
            until_day: false,
        }
    }

    /// Digs in for the night (see [`crate::night`]): the hole stays closed until dawn.
    pub fn for_night() -> Self {
        Self {
            until_day: true,
            ..Self::new()
        }
    }

    /// Holds the closed space the bot is in: closes the gaps around it (beside the feet and
    /// the head, above the head), then waits like a dug shelter.
    pub fn hold() -> Self {
        Self {
            closed: true,
            hold: true,
            ..Self::new()
        }
    }

    /// One step of closing what is open around the body with the cheapest block, so mobs
    /// neither get in nor hit through a gap; `None` when nothing is left to close.
    fn seal_step(&mut self, ctx: &mut Ctx<'_>) -> Option<Status> {
        if let Some((pos, place)) = self.seal.as_mut() {
            match place.tick(ctx) {
                Status::Running => return Some(Status::Running),
                Status::Done => {}
                Status::Failed(_) => self.open.push(*pos),
            }
            self.seal = None;
        }
        let block = util::cheapest_scaffold(ctx.world, ctx.keep)?;
        let feet = ctx.world.feet();
        let head = feet.up();
        let sides = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        let gaps: Vec<BlockPos> = [feet, head]
            .into_iter()
            .flat_map(|p| sides.map(|(x, z)| p.offset(x, 0, z)))
            .chain([head.up()])
            .filter(|p| !self.open.contains(p) && gap(ctx.world, *p))
            .collect();
        for p in gaps {
            if let Some(e) = ctx.world.nearby_entities(4.0, |e| inside(e, p)).first() {
                if is_threat(e, ctx.world, ctx.tick) {
                    // A mob in the gap: it hits through it, so fighting back comes first.
                    return Some(Status::Failed(format!("{} in the gap at {p}", e.name())));
                }
                continue;
            }
            // Only what can be placed from here: walking off would leave the shelter.
            if util::place_aim(ctx, p).is_none() {
                self.open.push(p);
                continue;
            }
            self.seal = Some((p, Place::new(p, block)));
            return Some(Status::Running);
        }
        None
    }

    /// Whether a shelter can be dug where the bot stands: three diggable blocks below
    /// (quick with what it carries), walls all around them, solid ground under them, no
    /// fluid near, and a block to close it with (carried, or one the digging gives).
    pub fn possible(ctx: &Ctx<'_>) -> bool {
        let w = ctx.world;
        if !ctx.body.on_ground {
            return false;
        }
        let feet = w.feet();
        let lid = util::cheapest_scaffold(w, ctx.keep).is_some()
            || (1..=DEPTH).any(|d| gives_scaffold(ctx, feet.offset(0, -d, 0)));
        if !lid {
            return false;
        }
        let firm = |p: BlockPos| {
            w.state(p)
                .is_some_and(|s| !s.collision_shape().is_empty() && s.fluid_state().is_empty())
        };
        let quick = |p: BlockPos| {
            w.state(p).is_some_and(|s| {
                let tool = util::best_tool(w, ctx.data, s);
                soulbot_data::break_ticks(ctx.data, tool, s).is_some_and(|t| t <= 40)
            })
        };
        (1..=DEPTH).all(|d| {
            let p = feet.offset(0, -d, 0);
            firm(p)
                && quick(p)
                && [(1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .all(|&(x, z)| firm(p.offset(x, 0, z)))
        }) && firm(feet.offset(0, -DEPTH - 1, 0))
    }

    /// Whether the shelter is closed before the nearest melee mob gets to the bot: digging
    /// the three blocks with what it carries, getting into the middle and placing the lid.
    pub fn in_time(ctx: &Ctx<'_>) -> bool {
        let w = ctx.world;
        let feet = w.feet();
        let dig: u32 = (1..=DEPTH)
            .filter_map(|d| {
                let s = w.state(feet.offset(0, -d, 0))?;
                soulbot_data::break_ticks(ctx.data, util::best_tool(w, ctx.data, s), s)
            })
            .sum();
        let secs = f64::from(dig) / 20.0 + 1.5;
        let me = ctx.body.pos;
        w.nearby_entities(32.0, |e| {
            is_threat(e, w, ctx.tick) && tactics::style(e.name()) != Style::Ranged
        })
        .iter()
        .all(|e| (e.dist_sq(me).sqrt() - 1.5) / assess::approach_speed(e) > secs)
    }
}

/// A space a mob could walk or reach through: no collision, or one a block replaces.
fn gap(world: &World, p: BlockPos) -> bool {
    world.state(p).is_some_and(|s| {
        s.collision_shape().is_empty() || s.has(soulbot_data::tables::block::flags::REPLACEABLE)
    })
}

/// Whether the entity's body is in the block (mobs are up to two blocks tall).
fn inside(e: &Entity, p: BlockPos) -> bool {
    let f = |v: f64| soulbot_net::floor_i32(v);
    f(e.pos[0]) == p.x && f(e.pos[2]) == p.z && (f(e.pos[1]) == p.y || f(e.pos[1]) + 1 == p.y)
}

/// Whether digging the block (with the best tool the bot carries) drops a scaffold block.
fn gives_scaffold(ctx: &Ctx<'_>, p: BlockPos) -> bool {
    let Some(state) = ctx.world.state(p) else {
        return false;
    };
    let tool = util::best_tool(ctx.world, ctx.data, state);
    let scaffold = util::scaffold_items(ctx.keep);
    soulbot_data::is_correct_tool(ctx.data, tool, state)
        && ctx
            .data
            .block_drops(state.block().0)
            .iter()
            .any(|d| d.certain && scaffold.contains(&d.item))
}

impl Default for Shelter {
    fn default() -> Self {
        Self::new()
    }
}

impl Skill for Shelter {
    fn name(&self) -> String {
        if self.out.is_some() {
            "shelter: climbing out".to_owned()
        } else if self.until_day && self.closed {
            "shelter: waiting for the morning".to_owned()
        } else if self.closed && !self.sealed {
            "shelter: sealing".to_owned()
        } else if self.closed {
            "shelter: waiting it out".to_owned()
        } else {
            "shelter: digging in".to_owned()
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if self.started == 0 {
            self.started = ctx.tick;
        }
        let feet = ctx.world.feet();
        let top = *self.top.get_or_insert(feet);
        if let Some(out) = self.out.as_mut() {
            return match out.tick(ctx) {
                Status::Running => Status::Running,
                Status::Done => Status::Done,
                Status::Failed(e) => Status::Failed(format!("cannot climb out: {e}")),
            };
        }
        let c = top.bottom_center();
        if (c[0] - ctx.body.pos[0]).hypot(c[2] - ctx.body.pos[2]) > 1.5 || feet.y > top.y + 1 {
            // Pushed or teleported away: this hole is no shelter any more.
            return Status::Failed("moved away from the shelter".to_owned());
        }
        if !self.closed && feet.y >= top.y - 1 {
            let me = ctx.body.pos;
            let found = !ctx
                .world
                .nearby_entities(3.0, |e| {
                    is_threat(e, ctx.world, ctx.tick)
                        && tactics::style(e.name()) != Style::Ranged
                        && (e.pos[1] - me[1]).abs() < 2.0
                })
                .is_empty();
            if found {
                // Caught while still within reach: fighting back beats being hit while digging.
                return Status::Failed("found while digging in".to_owned());
            }
        }
        let bottom = top.offset(0, -DEPTH, 0);
        if !self.closed
            && feet.y <= bottom.y
            && util::cheapest_scaffold(ctx.world, ctx.keep).is_none()
        {
            // The dug blocks are still being picked up.
            self.waited += 1;
            if self.waited > 40 {
                return Status::Failed("nothing to close the shelter with".to_owned());
            }
            return Status::Running;
        }
        if !self.closed {
            if feet.y > bottom.y {
                // Into the middle of the block first (else the body stays on the edge),
                // then dig the block under the feet; the bot drops into the hole.
                let c = top.bottom_center();
                let (dx, dz) = (c[0] - ctx.body.pos[0], c[2] - ctx.body.pos[2]);
                if dx.hypot(dz) > 0.15 {
                    let yaw = ctx.out.look.map_or(ctx.body.yaw, |l| l.0);
                    let (fwd, strafe) = tactics::keys_towards(yaw, dx, dz);
                    ctx.out.controls.forward = fwd;
                    ctx.out.controls.strafe = strafe;
                    ctx.out.controls.sneak = true;
                    return Status::Running;
                }
                if ctx.body.on_ground {
                    let below = feet.offset(0, -1, 0);
                    let d = self.dig.get_or_insert_with(|| Digger::new(below));
                    if d.pos() != below {
                        d.abort(ctx);
                        *d = Digger::new(below);
                    }
                    if let Status::Failed(e) = d.tick(ctx) {
                        return Status::Failed(e);
                    }
                }
                return Status::Running;
            }
            if let Some(d) = self.dig.take() {
                d.abort(ctx);
            }
            let lid = top.offset(0, -1, 0);
            let Some(block) = util::cheapest_scaffold(ctx.world, ctx.keep) else {
                return Status::Failed("nothing to close the shelter with".to_owned());
            };
            let place = self.cover.get_or_insert_with(|| Place::new(lid, block));
            match place.tick(ctx) {
                Status::Running => return Status::Running,
                Status::Done => {
                    self.cover = None;
                    self.closed = true;
                    ctx.out.note("shelter closed");
                }
                Status::Failed(e) => return Status::Failed(e),
            }
        }
        if !self.sealed {
            if let Some(status) = self.seal_step(ctx) {
                return status;
            }
            self.sealed = true;
            ctx.out.note("shelter sealed");
        }
        // Waiting: eat to keep healing, until nothing threatens within 24 blocks for a while
        // (climbing out takes seconds, and a mob that arrives meanwhile finds the bot half out
        // of the hole; when still weak: nothing within 32 and no night, mobs that only
        // wandered off come back and more spawn), or day comes.
        let p = &ctx.world.player;
        let hungry = p.food <= 14 || (p.health < 20.0 && p.food < 20);
        let can_eat = ctx.tick >= self.eat_after && util::food_to_eat(ctx.world).is_some();
        if self.eat.is_some() || (hungry && can_eat) {
            let eat = self.eat.get_or_insert_with(Eat::default);
            match eat.tick(ctx) {
                Status::Running => return Status::Running,
                Status::Done => {}
                Status::Failed(_) => self.eat_after = ctx.tick + 200,
            }
            self.eat = None;
        }
        let me = ctx.body.pos;
        let danger = |e: &Entity| is_threat(e, ctx.world, ctx.tick) && !assess::out_of_reach(e, me);
        let threats = ctx.world.nearby_entities(24.0, danger).len();
        self.quiet = if threats == 0 { self.quiet + 1 } else { 0 };
        let night = ctx.world.is_night();
        let day = !night && threats == 0;
        let ready = ctx.world.player.health >= 12.0
            || (!night && ctx.world.nearby_entities(32.0, danger).is_empty());
        // Waiting long only ends by day (out into the night weak is what the shelter avoids).
        let waited = ctx.tick > self.started + if night { 24_000 } else { 12_000 };
        let morning = !crate::night::dark_hours(ctx.world);
        let over = if self.until_day {
            morning && (threats == 0 || waited)
        } else {
            (self.quiet > 100 && ready) || day || waited
        };
        if over {
            if self.hold {
                return Status::Done;
            }
            self.out = Some(GoTo::new(PathGoal::Block(top), "out of the shelter"));
        }
        Status::Running
    }
}
