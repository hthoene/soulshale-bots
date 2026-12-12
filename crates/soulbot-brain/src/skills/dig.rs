//! Breaking blocks like the Vanilla client (start, progress per tick, stop) and collecting
//! what drops.

use soulbot_data::{destroy_progress_per_tick, is_correct_tool};
use soulbot_net::out::DigAction;
use soulbot_net::{BlockPos, Face};
use soulbot_path::Goal as PathGoal;
use soulbot_world::BlockView;
use soulbot_world::sight::{self, Hit};

use super::movement::GoTo;
use crate::util::{self, Held};
use crate::{Action, Ctx, Skill, Status};

/// Most ticks a dig may take (also bounds the wait for the server's confirmation).
const DIG_LIMIT: u32 = 1200;

/// Breaks one block in reach: select the best tool, start, add progress each tick, stop.
#[derive(Debug, Clone)]
pub struct Digger {
    pos: BlockPos,
    face: Face,
    progress: f32,
    started: bool,
    ticks: u32,
    finished_at: Option<u32>,
    aim_wait: u32,
    /// The item in the hand when digging started.
    started_with: u16,
    /// Where the eyes aim: a point of the block that the view ray hits first.
    aim: Option<[f64; 3]>,
    /// A block that hides this one from the eyes, dug first (like a player who clears the
    /// way to what they want instead of breaking it through a wall).
    clearing: Option<Box<Digger>>,
}

impl Digger {
    pub fn new(pos: BlockPos) -> Self {
        Self {
            pos,
            face: Face::Up,
            progress: 0.0,
            started: false,
            ticks: 0,
            finished_at: None,
            aim_wait: 0,
            started_with: 0,
            aim: None,
            clearing: None,
        }
    }

    pub fn pos(&self) -> BlockPos {
        self.pos
    }

    pub fn started(&self) -> bool {
        self.clearing.as_ref().is_some_and(|c| c.started())
            || (self.started && self.finished_at.is_none())
    }

    /// Stops the started dig (of this block or of the one cleared first).
    pub fn abort(&self, ctx: &mut Ctx<'_>) {
        if let Some(c) = self.clearing.as_ref()
            && c.started()
        {
            c.abort(ctx);
        } else if self.started() {
            ctx.out.act(Action::Dig {
                action: DigAction::Abort,
                pos: self.pos,
                face: self.face,
            });
        }
    }

    /// Where the crosshair hits the block first: the last aim while it still does, else a
    /// newly found visible point of it.
    fn view(&mut self, ctx: &Ctx<'_>) -> Option<Hit> {
        let eye = ctx.body.eye();
        if let Some(p) = self.aim {
            let d = [p[0] - eye[0], p[1] - eye[1], p[2] - eye[2]];
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if len > 1e-9 {
                let k = sight::BLOCK_REACH / len;
                let to = [eye[0] + d[0] * k, eye[1] + d[1] * k, eye[2] + d[2] * k];
                if let Some(h) = sight::clip(ctx.world, eye, to)
                    && h.pos == self.pos
                {
                    return Some(h);
                }
            }
        }
        let h = sight::aim_block(ctx.world, eye, self.pos, None, sight::BLOCK_REACH)?;
        self.aim = Some(h.point);
        Some(h)
    }

    /// The block is hidden: dig the block in front of it first when that is safe.
    fn clear_view(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let eye = ctx.body.eye();
        let hidden = || Status::Failed(format!("{} is not in view", self.pos));
        let Some(front) = sight::clip(ctx.world, eye, util::center(self.pos)) else {
            return hidden();
        };
        let o = front.pos;
        if o == self.pos {
            return hidden();
        }
        let name = ctx
            .world
            .state(o)
            .map_or("?", |s| soulbot_data::block_name(s.block().0));
        let floor = o == ctx.world.feet().down() || o == util::standing_block(ctx).down();
        let opts = util::path_options(ctx.world, ctx.keep, true, false);
        if floor || !soulbot_path::diggable(ctx.world, ctx.data, &opts, o) {
            return Status::Failed(format!("{} is hidden behind {name} at {o}", self.pos));
        }
        ctx.out
            .decide(format!("dig {name} at {o} first: it hides {}", self.pos));
        self.clearing = Some(Box::new(Digger::new(o)));
        Status::Running
    }

    /// One tick of digging. A dig that fails after it started is aborted (the client sends
    /// the abort whenever it stops breaking a block), and while the block is being broken
    /// the output says so: the arm swings only then.
    pub fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let status = self.step(ctx);
        match status {
            Status::Failed(_) => self.abort(ctx),
            Status::Running if self.started && self.finished_at.is_none() => {
                ctx.out.digging = Some(self.pos);
            }
            _ => {}
        }
        status
    }

    fn step(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        let Some(state) = ctx.world.state(self.pos) else {
            return Status::Failed("block not loaded".to_owned());
        };
        // Gone once nothing is left that the view ray hits: grass and flowers have no
        // collision but still hide what is behind them, so they are dug too. Seagrass and
        // kelp leave the water they stood in.
        if state.outline_shape().is_empty() {
            return Status::Done;
        }
        if let Some(at) = self.finished_at {
            // Waiting for the server to confirm the break.
            if self.ticks > at + 20 {
                return Status::Failed(format!("{} did not break", self.pos));
            }
            return Status::Running;
        }
        if self.ticks > DIG_LIMIT {
            return Status::Failed("digging takes too long".to_owned());
        }
        if let Some(c) = self.clearing.as_mut() {
            match c.tick(ctx) {
                Status::Running => return Status::Running,
                Status::Done => self.clearing = None,
                Status::Failed(e) => {
                    self.clearing = None;
                    return Status::Failed(format!("cannot clear the view to {}: {e}", self.pos));
                }
            }
        }
        if !util::in_reach(ctx.body.eye(), self.pos, 4.5) {
            return Status::Failed(format!("{} out of reach", self.pos));
        }
        // Only what the view ray hits first can be dug, as in the client.
        let Some(hit) = self.view(ctx) else {
            if self.started {
                return Status::Failed(format!("{} went out of view", self.pos));
            }
            return self.clear_view(ctx);
        };
        ctx.out.look_at(ctx.body, hit.point);
        let choice = crate::wear::best_tool_slot(ctx.world, ctx.data, state);
        let tool = choice.map_or(0, |s| ctx.world.inventory.get(s).item);
        if !self.started {
            let held = match choice {
                Some(s) => util::hold_slot(ctx, s),
                None => util::free_hand(ctx, state),
            };
            if held == Held::Pending {
                return Status::Running;
            }
            if !util::aim_first(ctx, util::AIM_DEGREES, &mut self.aim_wait) {
                return Status::Running;
            }
            self.face = hit.face;
            ctx.out.act(Action::Dig {
                action: DigAction::Start,
                pos: self.pos,
                face: self.face,
            });
            self.started = true;
            self.started_with = tool;
            let p = Self::progress_per_tick(ctx, state, tool);
            if p >= 1.0 {
                self.finished_at = Some(self.ticks);
            }
            return Status::Running;
        }
        let held = ctx.world.inventory.main_hand().item;
        if is_correct_tool(ctx.data, self.started_with, state)
            && !is_correct_tool(ctx.data, held, state)
        {
            // The tool broke: stop instead of digging on by hand for nothing; the goal
            // plans again (a spare or a new tool).
            return Status::Failed(format!(
                "{} broke",
                soulbot_data::item_name(self.started_with)
            ));
        }
        self.progress += Self::progress_per_tick(ctx, state, tool);
        if self.progress >= 1.0 {
            ctx.out.act(Action::Dig {
                action: DigAction::Stop,
                pos: self.pos,
                face: self.face,
            });
            self.finished_at = Some(self.ticks);
        }
        Status::Running
    }

    fn progress_per_tick(ctx: &Ctx<'_>, state: soulbot_data::BlockState, tool: u16) -> f32 {
        let held = ctx.world.inventory.main_hand().item;
        let tool = if held == tool { tool } else { held };
        destroy_progress_per_tick(
            ctx.data,
            tool,
            state,
            ctx.body.eyes_in_water,
            ctx.body.on_ground,
        )
    }
}

/// Digs one block the bot can reach from where it stands.
#[derive(Debug)]
pub struct Dig {
    digger: Digger,
}

impl Dig {
    pub fn new(pos: BlockPos) -> Self {
        Self {
            digger: Digger::new(pos),
        }
    }
}

impl Skill for Dig {
    fn name(&self) -> String {
        format!("dig {}", self.digger.pos())
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.digger.tick(ctx)
    }

    fn busy(&self) -> bool {
        self.digger.started()
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        self.digger.abort(ctx);
    }
}

/// Goes to a block, breaks it and picks up the drops.
#[derive(Debug)]
pub struct MineBlock {
    pos: BlockPos,
    phase: MinePhase,
}

#[derive(Debug)]
enum MinePhase {
    Walk(GoTo),
    Dig(Digger),
    Collect(CollectDrops),
}

impl MineBlock {
    pub fn new(pos: BlockPos) -> Self {
        Self {
            pos,
            phase: MinePhase::Walk(GoTo::new(PathGoal::Reach(pos, 4.0), pos.to_string())),
        }
    }
}

impl Skill for MineBlock {
    fn name(&self) -> String {
        let what = match &self.phase {
            MinePhase::Walk(_) => "walk",
            MinePhase::Dig(_) => "dig",
            MinePhase::Collect(_) => "collect",
        };
        format!("mine {} ({what})", self.pos)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        match &mut self.phase {
            MinePhase::Walk(w) => {
                let eye = ctx.body.eye();
                let seen = || sight::aim_block(ctx.world, eye, self.pos, None, sight::BLOCK_REACH);
                if util::in_reach(eye, self.pos, 4.3) && ctx.body.on_ground && seen().is_some() {
                    self.phase = MinePhase::Dig(Digger::new(self.pos));
                    return Status::Running;
                }
                match w.tick(ctx) {
                    Status::Running => Status::Running,
                    Status::Done => {
                        self.phase = MinePhase::Dig(Digger::new(self.pos));
                        Status::Running
                    }
                    // Buried within reach (no place in view of it): dig through to it, like
                    // a player digs down to the stone under the grass.
                    Status::Failed(_)
                        if util::in_reach(eye, self.pos, 4.3) && ctx.body.on_ground =>
                    {
                        self.phase = MinePhase::Dig(Digger::new(self.pos));
                        Status::Running
                    }
                    Status::Failed(e) => Status::Failed(e),
                }
            }
            MinePhase::Dig(d) => match d.tick(ctx) {
                Status::Done => {
                    self.phase = MinePhase::Collect(CollectDrops::near(self.pos, 4.0, 60));
                    Status::Running
                }
                other => other,
            },
            MinePhase::Collect(c) => c.tick(ctx),
        }
    }

    fn target(&self) -> Option<BlockPos> {
        Some(self.pos)
    }

    /// Digging, and collecting what it dropped right after.
    fn busy(&self) -> bool {
        match &self.phase {
            MinePhase::Walk(w) => w.busy(),
            MinePhase::Dig(d) => d.started(),
            MinePhase::Collect(_) => true,
        }
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        match &mut self.phase {
            MinePhase::Walk(w) => w.cancel(ctx),
            MinePhase::Dig(d) => d.abort(ctx),
            MinePhase::Collect(_) => {}
        }
    }
}

/// Picks up item entities near a point (or near the bot).
#[derive(Debug)]
pub struct CollectDrops {
    around: Option<BlockPos>,
    radius: f64,
    limit: u32,
    ticks: u32,
    walk: Option<(i32, GoTo)>,
    /// Items no path leads to.
    unreachable: Vec<i32>,
    /// Throwing junk away for an item worth more.
    room: Option<super::MakeRoom>,
}

/// Ticks the bot leaves items alone it threw away (or gave away) itself.
pub const TOSSED_TICKS: u64 = 6000;
/// How close the bot gets to a wanted item before it makes room for it.
const ROOM_DISTANCE: f64 = 3.0;

impl CollectDrops {
    pub fn near(around: BlockPos, radius: f64, limit: u32) -> Self {
        Self {
            around: Some(around),
            radius,
            limit,
            ticks: 0,
            walk: None,
            unreachable: Vec::new(),
            room: None,
        }
    }

    pub fn around_bot(radius: f64, limit: u32) -> Self {
        Self {
            around: None,
            radius,
            limit,
            ticks: 0,
            walk: None,
            unreachable: Vec::new(),
            room: None,
        }
    }
}

/// Whether no path led to this place lately (an item there is left alone for a while).
pub fn avoided(ctx: &Ctx<'_>, p: BlockPos) -> bool {
    ctx.avoid.iter().any(|&(q, _)| q == p)
}

/// Whether a hunt failed to get to this mob lately (it is left alone for a while).
pub fn avoided_mob(ctx: &Ctx<'_>, id: i32) -> bool {
    ctx.avoid_mobs.iter().any(|&(q, _)| q == id)
}

/// Whether the item is worth collecting: not thrown away by the bot lately, and it fits or
/// is worth more than the cheapest junk.
pub fn worth(ctx: &Ctx<'_>, stack: &soulbot_net::ItemStack) -> bool {
    let tossed = ctx
        .world
        .player
        .tossed
        .iter()
        .any(|&(i, t)| i == stack.item && ctx.tick < t + TOSSED_TICKS);
    !tossed && crate::value::worth_picking_up(ctx.data, ctx.world, ctx.keep, stack)
}

impl Skill for CollectDrops {
    fn name(&self) -> String {
        "collect drops".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        if self.ticks > self.limit {
            return Status::Done;
        }
        let center = self.around.map_or(ctx.body.pos, util::center);
        let r = self.radius;
        if let Some(room) = self.room.as_mut() {
            match room.tick(ctx) {
                Status::Running => return Status::Running,
                Status::Done => self.room = None,
                Status::Failed(e) => {
                    ctx.out.note(format!("cannot make room: {e}"));
                    return Status::Done;
                }
            }
        }
        // Keep walking to the chosen item while it exists (and is still worth it).
        if let Some((id, w)) = self.walk.as_mut() {
            let wanted = ctx.world.entities.get(id).map(|e| match e.item.as_ref() {
                Some(stack) => (worth(ctx, stack), crate::value::fits(ctx.world, stack)),
                None => (ctx.world.inventory.free_slots() > 0, true),
            });
            if let Some((true, fits)) = wanted {
                let near = ctx
                    .world
                    .entities
                    .get(id)
                    .is_some_and(|e| e.dist_sq(ctx.body.pos) < ROOM_DISTANCE * ROOM_DISTANCE);
                if !fits && near {
                    self.room = Some(super::MakeRoom::default());
                    return Status::Running;
                }
                match w.tick(ctx) {
                    Status::Running => return Status::Running,
                    Status::Failed(e) => {
                        ctx.out.note(format!("cannot reach item: {e}"));
                        self.unreachable.push(*id);
                        if let Some(e) = ctx.world.entities.get(id) {
                            ctx.out
                                .unreachable
                                .push(BlockPos::containing(e.pos[0], e.pos[1], e.pos[2]));
                        }
                    }
                    Status::Done => {}
                }
            }
            self.walk = None;
        }
        let free = ctx.world.inventory.free_slots() > 0;
        let mut items: Vec<_> = ctx
            .world
            .entities
            .values()
            .filter(|e| e.item.is_some() || e.name() == "item")
            .filter(|e| {
                !self.unreachable.contains(&e.id)
                    && !avoided(ctx, BlockPos::containing(e.pos[0], e.pos[1], e.pos[2]))
            })
            .filter(|e| e.dist_sq(center) <= r * r)
            .filter(|e| match e.item.as_ref() {
                Some(stack) => worth(ctx, stack),
                // Not known yet what it is: only with room for it.
                None => free,
            })
            .collect();
        items.sort_by(|a, b| {
            a.dist_sq(ctx.body.pos)
                .total_cmp(&b.dist_sq(ctx.body.pos))
                .then(a.id.cmp(&b.id))
        });
        let Some(item) = items.first() else {
            // Drops appear a tick or two after the break.
            return if self.ticks > 10 {
                Status::Done
            } else {
                Status::Running
            };
        };
        let pos = BlockPos::containing(item.pos[0], item.pos[1] + 0.1, item.pos[2]);
        // Digging to an item is fine (it fell into a hole); building is not needed.
        self.walk = Some((
            item.id,
            GoTo::new(PathGoal::Near(pos, 0.9), "item").no_building(),
        ));
        Status::Running
    }
}
