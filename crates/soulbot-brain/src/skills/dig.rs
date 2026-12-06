//! Breaking blocks like the Vanilla client (start, progress per tick, stop) and collecting
//! what drops.

use soulbot_data::{destroy_progress_per_tick, is_correct_tool};
use soulbot_net::out::DigAction;
use soulbot_net::{BlockPos, Face};
use soulbot_path::{Goal as PathGoal, passable};
use soulbot_world::BlockView;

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
        }
    }

    pub fn pos(&self) -> BlockPos {
        self.pos
    }

    pub fn started(&self) -> bool {
        self.started && self.finished_at.is_none()
    }

    pub fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        let Some(state) = ctx.world.state(self.pos) else {
            return Status::Failed("block not loaded".to_owned());
        };
        if passable(state) && state.fluid_state().is_empty() {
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
        if !util::in_reach(ctx.body.eye(), self.pos, 4.5) {
            return Status::Failed(format!("{} out of reach", self.pos));
        }
        ctx.out.look_at(ctx.body, util::center(self.pos));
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
            self.face = util::face_towards(ctx.body.eye(), self.pos);
            ctx.out.act(Action::Dig {
                action: DigAction::Start,
                pos: self.pos,
                face: self.face,
            });
            self.started = true;
            self.started_with = tool;
            let p = self.progress_per_tick(ctx, state, tool);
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
            ctx.out.act(Action::Dig {
                action: DigAction::Abort,
                pos: self.pos,
                face: self.face,
            });
            return Status::Failed(format!(
                "{} broke",
                soulbot_data::item_name(self.started_with)
            ));
        }
        self.progress += self.progress_per_tick(ctx, state, tool);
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

    fn progress_per_tick(&self, ctx: &Ctx<'_>, state: soulbot_data::BlockState, tool: u16) -> f32 {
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
        if self.digger.started() {
            ctx.out.act(Action::Dig {
                action: DigAction::Abort,
                pos: self.digger.pos(),
                face: Face::Up,
            });
        }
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
                if util::in_reach(ctx.body.eye(), self.pos, 4.3) && ctx.body.on_ground {
                    self.phase = MinePhase::Dig(Digger::new(self.pos));
                    return Status::Running;
                }
                match w.tick(ctx) {
                    Status::Running => Status::Running,
                    Status::Done => {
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
            MinePhase::Dig(d) if d.started() => ctx.out.act(Action::Dig {
                action: DigAction::Abort,
                pos: d.pos(),
                face: Face::Up,
            }),
            _ => {}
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
            .filter(|e| !self.unreachable.contains(&e.id))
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
