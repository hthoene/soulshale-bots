//! A trip to the Nether like a player makes it: a portal nearby (else get obsidian and
//! flint and steel, build a frame and light it), a golden armour piece on when there is one
//! (piglins leave a player in gold alone), through the portal, a task over there (any goal,
//! e.g. netherrack or quartz), back to the portal it came through and home again.

mod barter;
mod fortress;
mod obsidian;
mod portal;

use serde_json::{Value, json};
use soulbot_data::GameData;
use soulbot_net::BlockPos;
use soulbot_path::Goal as PathGoal;
use soulbot_world::World;

use crate::planner::{self, Next};
use crate::skills::{Explore, GoTo, Place, UsePortal, Wait};
use crate::{Ctx, Goal, GoalRegistry, Plan, Status};
pub use barter::{Barter, BarterGoal, angers_piglins};
pub use fortress::Fortress;
pub use portal::{Frame, Light};

/// How far the bot looks for a lit portal.
const PORTAL_SIGHT: i32 = 48;
/// Ticks a visit without a task looks around over there.
const LOOK_AROUND: u32 = 200;
/// Health below which the bot breaks off its task over there and goes home.
const LOW_HEALTH: f32 = 8.0;
/// Ticks the bot spends getting what the task wants from home before it goes without.
const BRING_TICKS: u64 = 12_000;
/// Blocks per leg on a long way back to the portal.
const HOME_LEG: f64 = 48.0;
/// Failed steps of one kind before the trip gives up.
const STUBBORN: u32 = 4;

/// Where the trip stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// In the Overworld: get to a lit portal (build one if needed).
    Prepare,
    Enter,
    Work,
    Return,
}

/// The goal `nether`.
#[derive(Debug)]
pub struct NetherTrip {
    task: Option<Value>,
    inner: Option<Box<dyn Goal>>,
    phase: Phase,
    frame: Option<Frame>,
    caster: obsidian::Caster,
    /// The portal the bot came through, on the Nether side.
    exit: Option<BlockPos>,
    failure: Option<String>,
    fails: u32,
    /// The last step failed (counted at the next decision, at most once a second: a bot
    /// that falls fails many steps in a row).
    step_failed: bool,
    last_fail: u64,
    /// The phase the failures count for (a new phase starts from none).
    counted: Phase,
    /// Failed steps at the current frame, and frames given up (blocked by a mob, out of
    /// view).
    frame_fails: u32,
    banned: Vec<BlockPos>,
    /// The running skill came from the task.
    inner_step: bool,
    looked_around: bool,
    /// Items the task wants from home (a bow and arrows against blazes), with counts.
    bring: Vec<(u16, u32)>,
    /// When the bot started to get them; after [`BRING_TICKS`] it goes without.
    bring_since: Option<u64>,
}

pub fn is_nether(world: &World) -> bool {
    world.dimension.ends_with("the_nether")
}

fn is_overworld(world: &World) -> bool {
    world.dimension.ends_with("overworld")
}

fn named(name: &str) -> u16 {
    soulbot_data::item(name).unwrap_or(0)
}

/// The nearest lit portal block within `radius`.
fn portal_near(world: &World, radius: i32) -> Option<BlockPos> {
    let portal = soulbot_data::block("nether_portal")?;
    world
        .find_blocks(world.feet(), radius, 1, |s| s.block().0 == portal)
        .first()
        .copied()
}

/// Registers the goal type `nether`.
pub fn register(r: &mut GoalRegistry) {
    r.register(
        "nether",
        "A trip to the Nether: {bring?: {item: count}} got first at home (for a while), through a lit portal nearby (else get obsidian and flint and steel, build and light one), {task?: goal spec} over there (`more` on an obtain counts from what is carried), back home through the same portal. Without a task: a look around.",
        |v| Ok(Box::new(NetherTrip::new(v)?)),
    );
    fortress::register(r);
    barter::register(r);
}

fn step(next: Next) -> Plan {
    match next {
        Next::Do(s) => Plan::Skill(s),
        Next::Have => Plan::Wait,
        Next::Impossible(e) => Plan::Failed(e),
    }
}

impl NetherTrip {
    pub fn new(v: &Value) -> Result<Self, String> {
        let task = v.get("task").filter(|t| !t.is_null()).cloned();
        let mut bring = Vec::new();
        if let Some(m) = v.get("bring").and_then(Value::as_object) {
            for (name, n) in m {
                let item =
                    soulbot_data::item(name).ok_or_else(|| format!("unknown item {name}"))?;
                let n = n.as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(1);
                bring.push((item, n));
            }
        }
        if let Some(t) = &task {
            // Checked now, made when the bot is over there.
            GoalRegistry::default().create(t)?;
        }
        Ok(Self {
            task,
            inner: None,
            phase: Phase::Prepare,
            frame: None,
            caster: obsidian::Caster::default(),
            exit: None,
            failure: None,
            fails: 0,
            step_failed: false,
            last_fail: 0,
            counted: Phase::Prepare,
            frame_fails: 0,
            banned: Vec::new(),
            inner_step: false,
            looked_around: false,
            bring,
            bring_since: None,
        })
    }

    /// The task's goal; `more` on an `obtain` counts from what the bot carries now.
    fn make_task(&self, ctx: &Ctx<'_>) -> Result<Option<Box<dyn Goal>>, String> {
        let Some(mut t) = self.task.clone() else {
            return Ok(None);
        };
        if let Some(more) = t.get("more").and_then(Value::as_u64) {
            let have = t
                .get("item")
                .and_then(Value::as_str)
                .and_then(soulbot_data::item)
                .map_or(0, |i| u64::from(ctx.world.inventory.count(i)));
            if let Value::Object(m) = &mut t {
                m.remove("more");
                m.insert("count".to_owned(), json!(have + more));
            }
        }
        GoalRegistry::default().create(&t).map(Some)
    }

    /// In the Overworld without a portal in sight: what is missing for one, then the frame.
    fn prepare(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        let inv = &ctx.world.inventory;
        if inv.count(named("flint_and_steel")) == 0 {
            return step(planner::next_step(ctx, named("flint_and_steel"), 1));
        }
        let obsidian = named("obsidian");
        let placed = self.frame.map_or(0, |f| {
            let o = soulbot_data::block("obsidian");
            (0..4)
                .flat_map(|i| (0..5).map(move |j| (i, j)))
                .filter(|&(i, j)| {
                    soulbot_world::BlockView::state(ctx.world, f.cell(i, j))
                        .is_some_and(|s| Some(s.block().0) == o)
                })
                .count()
        });
        let placed = u32::try_from(placed).unwrap_or(0);
        if inv.count(obsidian) + placed < portal::OBSIDIAN {
            let skip: Vec<BlockPos> = self.frame_cells();
            return self.caster.next(ctx, &skip);
        }
        let keep = self.keeps(ctx.data);
        if self.frame.is_none() && crate::util::scaffold_count(ctx.world, &keep) < portal::SCAFFOLD
        {
            return step(planner::next_step(
                ctx,
                named("cobblestone"),
                ctx.world.inventory.count(named("cobblestone")) + portal::SCAFFOLD,
            ));
        }
        if let Some(gold) = Self::gold_first(ctx) {
            return gold;
        }
        self.build(ctx)
    }

    /// What the task wants from home first (exploring for it only for a while).
    fn bring_first(&mut self, ctx: &mut Ctx<'_>) -> Option<Plan> {
        let since = *self.bring_since.get_or_insert(ctx.tick);
        let missing: Vec<(u16, u32)> = self
            .bring
            .iter()
            .filter(|&&(i, n)| ctx.world.inventory.count(i) < n)
            .copied()
            .collect();
        if missing.is_empty() {
            return None;
        }
        if ctx.tick > since + BRING_TICKS {
            ctx.out.decide(format!(
                "nether: going without {}",
                missing
                    .iter()
                    .map(|&(i, n)| format!("{n} {}", soulbot_data::item_name(i)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            self.bring.clear();
            return None;
        }
        missing
            .into_iter()
            .find_map(|(item, n)| match planner::next_step(ctx, item, n) {
                Next::Do(s) => Some(Plan::Skill(s)),
                Next::Have | Next::Impossible(_) => None,
            })
    }

    fn frame_cells(&self) -> Vec<BlockPos> {
        self.frame.map_or_else(Vec::new, |f| {
            (0..4)
                .flat_map(|i| (0..5).map(move |j| f.cell(i, j)))
                .collect()
        })
    }

    /// Golden boots from carried gold when no golden piece is carried yet (piglins).
    fn gold_first(ctx: &mut Ctx<'_>) -> Option<Plan> {
        let inv = &ctx.world.inventory;
        let golden = inv.count_where(|i| {
            let n = soulbot_data::item_name(i);
            n.starts_with("golden_")
                && ["helmet", "chestplate", "leggings", "boots"]
                    .iter()
                    .any(|p| n.ends_with(p))
        });
        if golden > 0 || inv.count(named("gold_ingot")) < 4 {
            return None;
        }
        planner::craft_now(ctx, named("golden_boots"), 1).map(Plan::Skill)
    }

    /// Builds the frame block by block, then lights it.
    fn build(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if self.frame.is_none() {
            self.frame = Frame::find(ctx.world, ctx.data, &self.banned);
            let Some(f) = self.frame else {
                self.fails += 1;
                return Plan::Skill(Box::new(Explore::surface(12, 1)));
            };
            ctx.out.decide(format!(
                "nether: building a portal frame at {} (along {:?}, front {:?})",
                f.origin, f.axis, f.front
            ));
        }
        let Some(f) = self.frame else {
            return Plan::Wait;
        };
        if self.frame_fails >= 4 {
            // Something keeps the frame from going up here (an animal in the way, a face
            // out of view): another place; the obsidian placed here is mined again.
            ctx.out
                .decide(format!("nether: giving up the frame at {}", f.origin));
            self.banned.push(f.origin);
            self.frame = None;
            self.frame_fails = 0;
            return Plan::Wait;
        }
        if let Some(plant) = f.to_clear(ctx.world) {
            return Plan::Skill(Box::new(crate::skills::MineBlock::new(plant)));
        }
        let feet = ctx.world.feet();
        let Some((cell, kind, height)) = f.next_cell(ctx.world) else {
            // Complete: down to the ground in front and light it.
            if feet != f.stand() {
                return Plan::Skill(Box::new(GoTo::new(
                    PathGoal::Block(f.stand()),
                    "portal front",
                )));
            }
            return Plan::Skill(Box::new(Light::new(f)));
        };
        let at = f.stand().offset(0, height, 0);
        if feet != at {
            return Plan::Skill(Box::new(GoTo::new(
                PathGoal::Block(at),
                "portal build spot",
            )));
        }
        let item = match kind {
            portal::Cell::Obsidian => named("obsidian"),
            portal::Cell::Corner => {
                let keep = self.keeps(ctx.data);
                match crate::util::cheapest_scaffold(ctx.world, &keep) {
                    Some(i) => i,
                    None => {
                        return Plan::Failed("no cheap block for the frame's corner".to_owned());
                    }
                }
            }
        };
        Plan::Skill(Box::new(Place::new(cell, item)))
    }

    /// Over there: the task, or a look around without one.
    fn work(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if ctx.world.player.health < LOW_HEALTH {
            ctx.out
                .decide("nether: low health, breaking off and going home".to_owned());
            self.failure = Some("broke off with low health".to_owned());
            self.phase = Phase::Return;
            return Plan::Wait;
        }
        let Some(inner) = self.inner.as_mut() else {
            if self.looked_around {
                self.phase = Phase::Return;
                return Plan::Wait;
            }
            self.looked_around = true;
            return Plan::Skill(Box::new(Wait::new(LOOK_AROUND, "looking around")));
        };
        match inner.next(ctx) {
            Plan::Done => {
                self.phase = Phase::Return;
                Plan::Wait
            }
            Plan::Failed(e) => {
                self.failure = Some(e);
                self.phase = Phase::Return;
                Plan::Wait
            }
            // No gold mined where a piglin sees it, whatever the task.
            Plan::Skill(s) if angers_piglins(ctx, s.as_ref()) => Plan::Wait,
            Plan::Skill(s) => {
                self.inner_step = true;
                Plan::Skill(s)
            }
            Plan::Wait => Plan::Wait,
        }
    }

    /// Back to the portal it came through and home.
    fn go_home(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if is_overworld(ctx.world) {
            return match self.failure.take() {
                Some(e) => Plan::Failed(format!("back home, but the task failed: {e}")),
                None => Plan::Done,
            };
        }
        let feet = ctx.world.feet();
        if let Some(exit) = self.exit
            && exit.dist_sq(feet) > 9
            && self.fails < STUBBORN
        {
            let (dx, dz) = (f64::from(exit.x - feet.x), f64::from(exit.z - feet.z));
            let dist = dx.hypot(dz);
            if dist > HOME_LEG * 1.5 {
                // Far out (a fortress search): back in legs within the loaded chunks.
                let at = BlockPos::new(
                    feet.x + soulbot_net::floor_i32(dx / dist * HOME_LEG),
                    feet.y,
                    feet.z + soulbot_net::floor_i32(dz / dist * HOME_LEG),
                );
                return Plan::Skill(Box::new(GoTo::new(
                    PathGoal::Near(at, 8.0),
                    "towards the portal home",
                )));
            }
            return Plan::Skill(Box::new(GoTo::new(
                PathGoal::Near(exit, 1.5),
                "the portal home",
            )));
        }
        Plan::Skill(Box::new(UsePortal::default()))
    }
}

impl Goal for NetherTrip {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        let task = self
            .inner
            .as_ref()
            .map_or_else(String::new, |g| format!(": {}", g.name()));
        format!("nether trip ({:?}){task}", self.phase)
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        self.inner_step = false;
        if self.counted != self.phase {
            self.counted = self.phase;
            self.fails = 0;
        }
        if std::mem::take(&mut self.step_failed) && ctx.tick >= self.last_fail + 20 {
            self.last_fail = ctx.tick;
            self.fails += 1;
            if self.phase == Phase::Prepare {
                self.caster.failed();
                if self.frame.is_some() {
                    self.frame_fails += 1;
                }
            }
        }
        if self.fails >= STUBBORN * 3 {
            return Plan::Failed("too many failed steps on the way".to_owned());
        }
        let nether = is_nether(ctx.world);
        if self.phase == Phase::Prepare && nether {
            // Started over there (a restart, or a trip that ran out of time): the task or home.
            self.exit = portal_near(ctx.world, 96);
            self.phase = if self.task.is_some() {
                Phase::Work
            } else {
                Phase::Return
            };
        }
        if self.phase == Phase::Work && self.inner.is_none() && self.task.is_some() {
            match self.make_task(ctx) {
                Ok(g) => self.inner = g,
                Err(e) => return Plan::Failed(e),
            }
        }
        match self.phase {
            Phase::Prepare => {
                if is_overworld(ctx.world)
                    && let Some(plan) = self.bring_first(ctx)
                {
                    return plan;
                }
                if let Some(p) = portal_near(ctx.world, PORTAL_SIGHT) {
                    ctx.out
                        .decide(format!("nether: a lit portal at {p}, going through"));
                    self.phase = Phase::Enter;
                    self.fails = 0;
                    return Plan::Wait;
                }
                if !is_overworld(ctx.world) {
                    return Plan::Failed("not in the Overworld or the Nether".to_owned());
                }
                self.prepare(ctx)
            }
            Phase::Enter => {
                if nether {
                    self.exit = Some(portal_near(ctx.world, 4).unwrap_or(ctx.world.feet()));
                    ctx.out.decide(format!(
                        "nether: arrived at {}, the way home is there",
                        ctx.world.feet()
                    ));
                    self.phase = Phase::Work;
                    self.fails = 0;
                    // Out of the portal first: it would not take the bot back while it
                    // stays in it, and nobody stands in a portal.
                    return Plan::Skill(Box::new(GoTo::new(
                        PathGoal::Away(ctx.world.feet(), 3.0),
                        "out of the portal",
                    )));
                }
                Plan::Skill(Box::new(UsePortal::default()))
            }
            Phase::Work => {
                if !nether {
                    return Plan::Failed(
                        "back in the Overworld before the task was done".to_owned(),
                    );
                }
                self.work(ctx)
            }
            Phase::Return => self.go_home(ctx),
        }
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if self.inner_step {
            if let Some(g) = self.inner.as_mut() {
                g.finished(skill, status);
            }
            return;
        }
        if matches!(status, Status::Failed(_)) {
            self.step_failed = true;
        }
    }

    /// Steps keep failing: at a frame, another place for it (a few times); otherwise the
    /// trip ends.
    fn give_up(&mut self, reason: &str, ctx: &mut Ctx<'_>) -> bool {
        let Some(f) = self.frame.filter(|_| self.phase == Phase::Prepare) else {
            return false;
        };
        if self.banned.len() >= 4 {
            return false;
        }
        ctx.out.decide(format!(
            "nether: giving up the frame at {} ({reason})",
            f.origin
        ));
        self.banned.push(f.origin);
        self.frame = None;
        self.frame_fails = 0;
        true
    }

    fn keeps(&self, data: &GameData) -> Vec<u16> {
        let mut k: Vec<u16> = [
            "obsidian",
            "flint_and_steel",
            "bucket",
            "water_bucket",
            "lava_bucket",
            "gold_ingot",
            "golden_boots",
        ]
        .into_iter()
        .filter_map(soulbot_data::item)
        .collect();
        k.extend(self.bring.iter().map(|&(i, _)| i));
        if let Some(g) = &self.inner {
            k.extend(g.keeps(data));
        }
        k
    }

    fn plan(&self) -> Option<Value> {
        Some(json!({
            "phase": format!("{:?}", self.phase),
            "frame": self.frame.map(|f| [f.origin.x, f.origin.y, f.origin.z]),
            "exit": self.exit.map(|p| [p.x, p.y, p.z]),
            "task": self.task,
        }))
    }
}
