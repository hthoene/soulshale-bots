//! What a bot wants and how it gets there, decided tick by tick.
//!
//! - A [`Goal`] is the long-term aim (`obtain 1 iron_ingot`, `follow Steve`, `farm`). Each time
//!   the running skill ends, the goal picks the next [`Skill`] from the current world state
//!   (reactive planning: a failed or interrupted step is simply planned again).
//! - A [`Skill`] is one concrete activity (`go to`, `dig`, `craft`, `smelt`, `fight`, …): a small
//!   state machine that reads the world through [`Ctx`] and writes controls and [`Action`]s into
//!   [`Output`] each tick.
//! - Reflexes ([`reflex`]) pre-empt the goal: respawn, escape lava, flee creepers, fight or
//!   flee mobs, eat, sleep at night, light dark tunnels, pick up drops.
//!
//! Skills and goals are trait objects, so new ones plug in without touching the runtime; goals
//! are created from JSON specs through a [`GoalRegistry`]. All randomness comes from the bot's
//! seeded [`Rng`]; nothing reads the wall clock.

pub mod breeding;
pub mod career;
pub mod chat;
pub mod direct;
pub mod dragon;
pub mod end_portal;
pub mod goals;
pub mod hunger;
pub mod nether;
pub mod night;
pub mod planner;
pub mod progress;
pub mod recover;
pub mod reflex;
pub mod skills;
pub mod stronghold;
pub mod trading;
pub mod util;
pub mod value;
pub mod wear;

use std::fmt::Debug;

use soulbot_data::GameData;
use soulbot_net::out::{ClickMode, DigAction, Hand};
use soulbot_net::{BlockPos, Face};
use soulbot_physics::{Body, Controls};
use soulbot_trace::Rng;
use soulbot_world::World;

pub use goals::{GoalRegistry, GoalSpec};

/// Something the bot does this tick besides moving.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Dig {
        action: DigAction,
        pos: BlockPos,
        face: Face,
    },
    /// Right-click a block face (`cursor`: hit point inside the block).
    UseOn {
        hand: Hand,
        pos: BlockPos,
        face: Face,
        cursor: [f32; 3],
    },
    UseItem(Hand),
    ReleaseUse,
    /// Select hotbar slot 0..=8.
    Select(u8),
    /// A click in the open menu (or the inventory when none is open).
    Click {
        slot: i16,
        button: i8,
        mode: ClickMode,
    },
    CloseMenu,
    Attack(i32),
    Interact {
        entity: i32,
        hand: Hand,
    },
    Chat(String),
    Command(String),
    Respawn,
    MenuButton(i32),
    SelectTrade(i32),
    Rename(String),
    SwapOffhand,
    /// Drop the whole stack in the main hand.
    DropStack,
    /// Drop one item of the stack in the main hand.
    DropOne,
    /// Ask for tab completions of a command line.
    Suggest(String),
}

impl Action {
    /// Short text for the action log and records.
    pub fn describe(&self) -> String {
        match self {
            Action::Dig { action, pos, .. } => format!("dig {action:?} {pos}"),
            Action::UseOn { pos, face, .. } => format!("use_on {pos} {face:?}"),
            Action::UseItem(h) => format!("use {h:?}"),
            Action::ReleaseUse => "release".to_owned(),
            Action::Select(s) => format!("select {s}"),
            Action::Click { slot, button, mode } => format!("click {slot} {button} {mode:?}"),
            Action::CloseMenu => "close".to_owned(),
            Action::Attack(e) => format!("attack {e}"),
            Action::Interact { entity, .. } => format!("interact {entity}"),
            Action::Chat(m) => format!("chat {m}"),
            Action::Command(c) => format!("command {c}"),
            Action::Respawn => "respawn".to_owned(),
            Action::MenuButton(b) => format!("button {b}"),
            Action::SelectTrade(i) => format!("trade {i}"),
            Action::Rename(n) => format!("rename {n}"),
            Action::SwapOffhand => "swap_offhand".to_owned(),
            Action::DropStack => "drop".to_owned(),
            Action::DropOne => "drop_one".to_owned(),
            Action::Suggest(t) => format!("suggest {t}"),
        }
    }
}

/// What the brain decided for one tick.
#[derive(Debug, Clone, Default)]
pub struct Output {
    pub controls: Controls,
    /// Yaw and pitch to face (applied before moving).
    pub look: Option<(f32, f32)>,
    /// `look` only steers the walk (no aim): a humanlike head may look a little elsewhere.
    pub steering: bool,
    pub actions: Vec<Action>,
    /// Notes for the bot's log (plan details, failures).
    pub notes: Vec<String>,
    /// Decisions with their reason (goal and skill changes, reflexes, getting unstuck), for
    /// the bot's log: they explain later why the bot did what it did.
    pub decisions: Vec<String>,
    /// Places the bot could not get to (an item no path leads to): left alone for a while
    /// like the blocks of failed steps ([`Ctx::avoid`]).
    pub unreachable: Vec<BlockPos>,
    /// The block the bot is breaking this tick (the client's arm swings while it does).
    pub digging: Option<BlockPos>,
}

impl Output {
    pub fn look_at(&mut self, body: &Body, target: [f64; 3]) {
        let eye = body.eye();
        let (yaw, pitch) = soulbot_physics::look_angles(eye, target);
        // Straight up or down the yaw is undefined (atan2 of ~0): keep the current one
        // instead of snapping to a fixed direction.
        let level = (target[0] - eye[0]).hypot(target[2] - eye[2]);
        self.look = Some((if level < 0.05 { body.yaw } else { yaw }, pitch));
        self.steering = false;
    }

    /// Faces `yaw` to walk that way (not an aim).
    pub fn steer(&mut self, yaw: f32) {
        self.look = Some((yaw, 0.0));
        self.steering = true;
    }

    pub fn act(&mut self, a: Action) {
        self.actions.push(a);
    }

    pub fn note(&mut self, n: impl Into<String>) {
        self.notes.push(n.into());
    }

    /// A decision and why it was made (logged even by quiet bots).
    pub fn decide(&mut self, d: impl Into<String>) {
        self.decisions.push(d.into());
    }
}

/// A point straight ahead of the eyes along `yaw` and `pitch` (Vanilla's view vector).
fn look_point(body: &Body, yaw: f32, pitch: f32) -> [f64; 3] {
    let (y, p) = (f64::from(yaw).to_radians(), f64::from(pitch).to_radians());
    let eye = body.eye();
    let d = [-y.sin() * p.cos(), -p.sin(), y.cos() * p.cos()];
    [
        eye[0] + d[0] * 16.0,
        eye[1] + d[1] * 16.0,
        eye[2] + d[2] * 16.0,
    ]
}

/// Never into a calm enderman's eyes (it turns on whoever stares at it): a look that would
/// meet them goes below them, the way a player looks at the ground past an enderman. An
/// aim held down like that is not "aimed" ([`Ctx::aimed`]), so a shot or a click waits until
/// the enderman is out of the way.
fn avert_enderman_gaze(ctx: &mut Ctx<'_>) {
    let (yaw, pitch) = ctx.out.look.unwrap_or((ctx.body.yaw, ctx.body.pitch));
    let stares =
        |p: f32| crate::skills::stares_at_enderman(ctx, look_point(ctx.body, yaw, p), i32::MIN);
    if !stares(pitch) {
        return;
    }
    let lower = [12.0_f32, 25.0, 40.0, 60.0]
        .into_iter()
        .map(|down| (pitch + down).min(90.0))
        .find(|&p| !stares(p))
        .unwrap_or(90.0);
    let steering = ctx.out.steering;
    ctx.out.look = Some((yaw, lower));
    ctx.out.steering = steering;
}

/// Ticks a humanlike bot rests after a finished step: mostly a brief moment, rarely a short
/// look around. Kept well below the still moments of players (median 13 ticks, 90th
/// percentile about 130): a bot that pauses that often makes visibly less progress.
fn rest_ticks(rng: &mut Rng) -> u64 {
    if rng.chance(0.05) {
        20 + rng.below(40)
    } else {
        2 + rng.below(8)
    }
}

/// What a skill or goal may read and write during a tick.
#[derive(Debug)]
pub struct Ctx<'a> {
    pub world: &'a World,
    pub body: &'a Body,
    pub data: &'a GameData,
    pub rng: &'a mut Rng,
    /// Ticks since the bot spawned.
    pub tick: u64,
    pub out: &'a mut Output,
    /// Items the goal collects: never placed as scaffolding or thrown away (set by the
    /// [`Brain`] from [`Goal::keeps`]).
    pub keep: &'a [u16],
    /// Blocks the bot failed to get to, with the tick until which the planner leaves them
    /// alone (like a player who gives up on an ore it cannot reach and takes another).
    pub avoid: &'a [(BlockPos, u64)],
    /// Mobs a hunt failed to get to, with the tick until which they are left alone.
    pub avoid_mobs: &'a [(i32, u64)],
    /// The rotation others see when the bot is humanlike (the head turns smoothly after
    /// the body); `None` when it is not.
    pub head: Option<[f32; 2]>,
}

impl Ctx<'_> {
    /// Whether others see the bot look where `out.look` points, within `deg` degrees:
    /// a humanlike bot aims before it clicks. Always true without a humanlike head.
    pub fn aimed(&self, deg: f32) -> bool {
        let (Some(h), Some((yaw, pitch))) = (self.head, self.out.look) else {
            return true;
        };
        let dy = (yaw - h[0] + 180.0).rem_euclid(360.0) - 180.0;
        dy.hypot(pitch - h[1]) <= deg
    }
}

/// How a skill is doing.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Running,
    Done,
    Failed(String),
}

/// One concrete activity, ticked until it is done or fails.
pub trait Skill: Debug + Send {
    /// Name for status and records (`dig 1 2 3`, `craft wooden_pickaxe`).
    fn name(&self) -> String;
    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status;
    /// Called when the skill is interrupted: release what it holds (digging, menus, items).
    fn cancel(&mut self, _ctx: &mut Ctx<'_>) {}
    /// In the middle of work an interruption would waste (a started dig): needs and
    /// one-off reflexes wait until it is done.
    /// The block this skill works on: when the skill fails, the planner leaves it alone for
    /// a while.
    fn target(&self) -> Option<BlockPos> {
        None
    }

    /// The animal or mob this skill goes after (a hunt): when the skill fails, the planner
    /// leaves it alone for a while and takes another.
    fn target_mob(&self) -> Option<i32> {
        None
    }

    fn busy(&self) -> bool {
        false
    }

    /// Under water on purpose with air to spare (a dive it surfaces from itself): the
    /// reflex that swims up whenever the head is under water waits.
    fn holds_breath(&self) -> bool {
        false
    }
}

/// What a goal wants next.
#[derive(Debug)]
pub enum Plan {
    Skill(Box<dyn Skill>),
    Done,
    Failed(String),
    /// Nothing to do this tick (waiting for something).
    Wait,
}

/// A long-term aim that hands out skills.
pub trait Goal: Debug + Send {
    fn name(&self) -> String;
    /// The next skill, given the current state. Called whenever no skill is running.
    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan;
    /// The last skill ended with `status` (goals may count failures).
    fn finished(&mut self, _skill: &str, _status: &Status) {}
    /// Checked every tick: true cancels the running skill and asks [`Goal::next`] again
    /// (chat commands).
    fn interrupt(&mut self, _ctx: &mut Ctx<'_>) -> bool {
        false
    }
    /// Too many steps failed in a row with `reason`: true when the goal dealt with it (e.g.
    /// dropped a chat command and went back to its main task), false ends the goal as failed.
    fn give_up(&mut self, _reason: &str, _ctx: &mut Ctx<'_>) -> bool {
        false
    }
    /// Items the goal collects: never spent as scaffolding or thrown away while it runs.
    fn keeps(&self, _data: &GameData) -> Vec<u16> {
        Vec::new()
    }
    /// What the goal has done so far, to carry on after a restart ([`Goal::resume`]).
    fn progress(&self) -> Option<serde_json::Value> {
        None
    }
    /// Continues from a [`Goal::progress`] of the same goal spec.
    fn resume(&mut self, _progress: &serde_json::Value) {}
    /// The plan behind the goal and why, for status (only observed facts).
    fn plan(&self) -> Option<serde_json::Value> {
        None
    }
    /// Whether the goal is work that shows progress (items gained or used, getting
    /// somewhere): a goal that expects it and shows none for a while is stalled (see
    /// [`progress`]). Waiting goals (idle, follow, listening for chat) do not.
    fn expects_progress(&self) -> bool {
        false
    }
    /// Whether the bot looks after itself while this goal runs: its needs (food, health, the
    /// night) and its gear (puts armour on, tidies the inventory). A bot that is only
    /// remote-controlled (idle) does not.
    fn upkeep(&self) -> bool {
        true
    }
}

/// State of the goal as a whole.
#[derive(Debug, Clone, PartialEq)]
pub enum GoalState {
    Active,
    Done { tick: u64 },
    Failed { tick: u64, reason: String },
}

/// Keys held down until switched off again (direct control).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Toggles {
    pub sneak: bool,
    pub sprint: bool,
}

/// How a direct action ended.
#[derive(Debug, Clone, PartialEq)]
pub struct DirectResult {
    pub action: String,
    pub status: Status,
    pub started: u64,
    pub ended: u64,
}

/// A direct action (from the control API) that runs instead of the goal.
#[derive(Debug)]
struct Direct {
    skill: Box<dyn Skill>,
    started: u64,
}

/// Ticks of breath below which the bot always swims for air (five seconds).
pub const LOW_AIR: i32 = 100;

/// How long a block the bot failed to get to is left alone (two minutes).
const AVOID_TICKS: u64 = 2400;

/// The decision maker of one bot.
#[derive(Debug)]
pub struct Brain {
    goal: Box<dyn Goal>,
    skill: Option<Box<dyn Skill>>,
    reflex: Option<(reflex::Kind, Box<dyn Skill>)>,
    direct: Option<Direct>,
    /// Results of direct actions not yet collected with [`Brain::take_direct_results`].
    finished: Vec<DirectResult>,
    pub state: GoalState,
    pub reflexes: reflex::Reflexes,
    pub toggles: Toggles,
    /// Short seeded pauses between steps, like a person (off for exact comparisons).
    pub humanlike: bool,
    pause_until: u64,
    failures: u32,
    started: u64,
    /// The main goal while a need (hunger) runs in its place.
    parked: Option<Box<dyn Goal>>,
    hunger_check: u64,
    /// An escape from a hole runs (its result is not the goal's business), and when the
    /// next one may start.
    recovering: bool,
    unstuck_rest: u64,
    /// [`Goal::keeps`], refreshed now and then.
    keep: Vec<u16>,
    keep_at: u64,
    /// When gear upkeep is checked next, and the upkeep step that runs.
    upkeep_at: u64,
    upkeep: Option<String>,
    hand: wear::HandWatch,
    /// See [`Ctx::avoid`].
    avoid: Vec<(BlockPos, u64)>,
    /// See [`Ctx::avoid_mobs`].
    avoid_mobs: Vec<(i32, u64)>,
    /// Whether the goal gets anywhere (see [`progress`]).
    progress: progress::Progress,
    /// The running step only moves the bot to try another place (a stalled goal).
    relocating: bool,
    /// When the next recovery at low health may start (after one gave up).
    recover_rest: u64,
    /// When the next night shelter (after one ended or failed) and the next food reserve
    /// run may start.
    night_rest: u64,
    reserve_rest: u64,
    /// The bot's own count of its breath (one tick of air per tick with the eyes under
    /// water, four back per tick above, like Vanilla without Respiration): the server's air
    /// value may come late or not at all, this one never does.
    breath: i32,
}

impl Brain {
    pub fn new(goal: Box<dyn Goal>) -> Self {
        Self {
            goal,
            skill: None,
            reflex: None,
            direct: None,
            finished: Vec::new(),
            state: GoalState::Active,
            reflexes: reflex::Reflexes::default(),
            toggles: Toggles::default(),
            humanlike: false,
            pause_until: 0,
            failures: 0,
            started: 0,
            parked: None,
            hunger_check: 0,
            recovering: false,
            unstuck_rest: 0,
            keep: Vec::new(),
            keep_at: 0,
            upkeep_at: 0,
            upkeep: None,
            hand: wear::HandWatch::default(),
            avoid: Vec::new(),
            avoid_mobs: Vec::new(),
            progress: progress::Progress::default(),
            relocating: false,
            recover_rest: 0,
            night_rest: 0,
            reserve_rest: 0,
            breath: soulbot_world::MAX_AIR,
        }
    }

    /// Replaces the goal; the running skill is cancelled.
    pub fn set_goal(&mut self, goal: Box<dyn Goal>, ctx: &mut Ctx<'_>) {
        if let Some(mut s) = self.skill.take() {
            s.cancel(ctx);
        }
        self.recovering = false;
        self.goal = goal;
        self.parked = None;
        self.state = GoalState::Active;
        self.failures = 0;
        self.keep_at = 0;
        self.started = ctx.tick;
        self.relocating = false;
        self.progress.reset(ctx.world, ctx.tick);
        ctx.out.decide(format!("goal: {}", self.goal.name()));
    }

    pub fn goal_name(&self) -> String {
        match &self.parked {
            Some(main) => format!("{} (first: {})", main.name(), self.goal.name()),
            None => self.goal.name(),
        }
    }

    /// The main goal (also while a need runs in its place).
    fn main_goal(&self) -> &dyn Goal {
        self.parked.as_deref().unwrap_or(&*self.goal)
    }

    /// The goal's progress, to resume it after a restart.
    pub fn progress(&self) -> Option<serde_json::Value> {
        self.main_goal().progress()
    }

    /// The main goal's plan and why (see [`Goal::plan`]).
    pub fn plan(&self) -> Option<serde_json::Value> {
        self.main_goal().plan()
    }

    /// Continues the goal from a saved [`Brain::progress`].
    pub fn resume(&mut self, progress: &serde_json::Value) {
        self.parked
            .as_mut()
            .unwrap_or(&mut self.goal)
            .resume(progress);
    }

    /// Needs before the goal: a hungry bot without food gets some first; a bot low on health
    /// stops its work, eats and heals first (see [`recover`]).
    fn check_needs(&mut self, ctx: &mut Ctx<'_>) {
        if ctx.tick < self.hunger_check || self.busy() {
            return;
        }
        self.hunger_check = ctx.tick + 100;
        if self.parked.is_some() || !matches!(self.state, GoalState::Active) {
            return;
        }
        let feeds = ctx.keep.iter().any(|&i| util::safe_food_value(i) > 0)
            || self.goal.name().starts_with("get food")
            || self.goal.name().starts_with("food reserve");
        let need: Box<dyn Goal> = if !feeds && hunger::needs_food(ctx) {
            ctx.out.decide("hungry and no food: getting food first");
            Box::new(hunger::GetFood::new(hunger::ENOUGH))
        } else if ctx.tick >= self.recover_rest && recover::needs_rest(ctx) {
            ctx.out.decide(format!(
                "health {:.0} (food {}): stopping {} to recover first",
                ctx.world.player.health,
                ctx.world.player.food,
                self.goal.name()
            ));
            self.recover_rest = ctx.tick + 1200;
            Box::new(recover::Recover::default())
        } else if ctx.tick >= self.night_rest
            && !self.goal.name().starts_with("follow")
            && night::needs_shelter(ctx)
        {
            ctx.out.decide(format!(
                "dusk (time {}) out in the open without armour: stopping {} for the night",
                ctx.world.time_of_day(),
                self.goal.name()
            ));
            self.night_rest = ctx.tick + 1200;
            Box::new(night::Night::default())
        } else if !feeds
            && self.goal.expects_progress()
            && ctx.tick >= self.reserve_rest
            && hunger::wants_reserve(ctx)
        {
            ctx.out.decide(format!(
                "{} food points carried (food {}): topping the reserve up before {}",
                hunger::food_points(ctx),
                ctx.world.player.food,
                self.goal.name()
            ));
            self.reserve_rest = ctx.tick + 6000;
            Box::new(hunger::GetFood::reserve())
        } else {
            return;
        };
        if let Some(mut s) = self.skill.take() {
            s.cancel(ctx);
        }
        self.recovering = false;
        self.relocating = false;
        self.parked = Some(std::mem::replace(&mut self.goal, need));
        self.failures = 0;
    }

    /// The need is met (or cannot be): back to the main goal. True when one was parked.
    fn unpark(&mut self, ctx: &mut Ctx<'_>) -> bool {
        let Some(main) = self.parked.take() else {
            return false;
        };
        ctx.out.decide(format!("back to {}", main.name()));
        self.goal = main;
        self.failures = 0;
        self.progress.reset(ctx.world, ctx.tick);
        true
    }

    /// The goal's skill or the direct action is in the middle of work (see [`Skill::busy`]).
    fn busy(&self) -> bool {
        self.skill.as_ref().is_some_and(|s| s.busy())
            || self.direct.as_ref().is_some_and(|d| d.skill.busy())
    }

    /// The running skill (reflex first, then a direct action).
    pub fn activity(&self) -> String {
        if let Some((_, r)) = &self.reflex {
            return r.name();
        }
        if let Some(d) = &self.direct {
            return d.skill.name();
        }
        self.skill
            .as_ref()
            .map_or_else(|| "idle".to_owned(), |s| s.name())
    }

    /// The reflex that runs now.
    pub fn reflex_name(&self) -> Option<&'static str> {
        self.reflex.as_ref().map(|(k, _)| k.name())
    }

    /// The running direct action.
    pub fn direct_action(&self) -> Option<String> {
        self.direct.as_ref().map(|d| d.skill.name())
    }

    /// Starts a direct action: it runs instead of the goal (reflexes still come first) until
    /// it ends; a running one is replaced.
    pub fn start_direct(&mut self, skill: Box<dyn Skill>, ctx: &mut Ctx<'_>) {
        let name = skill.name();
        self.cancel_direct(ctx, &format!("replaced by {name}"));
        if let Some(mut s) = self.skill.take() {
            s.cancel(ctx);
            self.recovering = false;
        }
        self.direct = Some(Direct {
            skill,
            started: ctx.tick,
        });
    }

    /// Stops the running direct action (it ends as failed with `why`).
    pub fn cancel_direct(&mut self, ctx: &mut Ctx<'_>, why: &str) {
        if let Some(mut d) = self.direct.take() {
            d.skill.cancel(ctx);
            self.finish_direct(&d, Status::Failed(why.to_owned()), ctx.tick);
        }
    }

    /// Drops what runs (a reflex, a direct action, the goal's step) because the bot repeats
    /// an action without any effect (hits that do not hurt, a block that does not break): a
    /// player would stop and do something else. The step counts as failed and its target is
    /// left alone for a while, so the goal plans another way.
    pub fn abort_step(&mut self, ctx: &mut Ctx<'_>, why: &str) {
        if let Some((kind, mut s)) = self.reflex.take() {
            s.cancel(ctx);
            ctx.out
                .decide(format!("reflex {} failed: {why}", kind.name()));
        }
        self.cancel_direct(ctx, why);
        if let Some(mut s) = self.skill.take() {
            s.cancel(ctx);
            let name = s.name();
            if self.upkeep.take().is_some_and(|u| u == name) {
                ctx.out.note(format!("{name} failed: {why}"));
                self.upkeep_at = ctx.tick + 1200;
                return;
            }
            self.step_failed(&name, why, s.target(), s.target_mob(), ctx);
            self.relocating = false;
            if !std::mem::take(&mut self.recovering) {
                self.goal.finished(&name, &Status::Failed(why.to_owned()));
            }
        }
    }

    /// Bookkeeping of a failed step: logged, counted, its block or mob avoided for a while.
    fn step_failed(
        &mut self,
        name: &str,
        why: &str,
        target: Option<BlockPos>,
        mob: Option<i32>,
        ctx: &mut Ctx<'_>,
    ) {
        ctx.out.decide(format!("{name} failed: {why}"));
        self.failures += 1;
        if let Some(p) = target {
            self.avoid.retain(|&(q, _)| q != p);
            self.avoid.push((p, ctx.tick + AVOID_TICKS));
        }
        if let Some(id) = mob {
            self.avoid_mobs.retain(|&(q, _)| q != id);
            self.avoid_mobs.push((id, ctx.tick + AVOID_TICKS));
        }
    }

    fn finish_direct(&mut self, d: &Direct, status: Status, tick: u64) {
        self.finished.push(DirectResult {
            action: d.skill.name(),
            status,
            started: d.started,
            ended: tick,
        });
    }

    /// Direct actions that ended since the last call.
    pub fn take_direct_results(&mut self) -> Vec<DirectResult> {
        std::mem::take(&mut self.finished)
    }

    /// Ticks of breath left: the less of the server's air value and the bot's own count.
    pub fn air(&self, world: &World) -> i32 {
        self.breath.min(world.player.air)
    }

    pub fn tick(&mut self, ctx: &mut Ctx<'_>) {
        // Water breathing (a turtle shell's ten seconds after the head was above water, a
        // potion, a conduit) keeps the air where it is.
        let p = &ctx.world.player;
        let breathing =
            p.effect("water_breathing").is_some() || p.effect("conduit_power").is_some();
        self.breath = if breathing {
            self.breath.max(p.air)
        } else if ctx.body.eyes_in_water {
            self.breath - 1
        } else {
            (self.breath + 4).min(soulbot_world::MAX_AIR)
        };
        if ctx.tick >= self.keep_at {
            self.keep = self.goal.keeps(ctx.data);
            self.keep.sort_unstable();
            self.keep.dedup();
            self.keep_at = ctx.tick + 20;
        }
        let keep = std::mem::take(&mut self.keep);
        self.avoid.retain(|&(_, until)| ctx.tick < until);
        let avoid = self.avoid.clone();
        self.avoid_mobs.retain(|&(_, until)| ctx.tick < until);
        let avoid_mobs = self.avoid_mobs.clone();
        {
            let mut inner = Ctx {
                world: ctx.world,
                body: ctx.body,
                data: ctx.data,
                rng: &mut *ctx.rng,
                tick: ctx.tick,
                out: &mut *ctx.out,
                keep: &keep,
                avoid: &avoid,
                avoid_mobs: &avoid_mobs,
                head: ctx.head,
            };
            self.decide(&mut inner);
        }
        for p in std::mem::take(&mut ctx.out.unreachable) {
            self.avoid.retain(|&(q, _)| q != p);
            self.avoid.push((p, ctx.tick + AVOID_TICKS));
        }
        self.keep = keep;
        avert_enderman_gaze(ctx);
        let c = &mut ctx.out.controls;
        c.sneak |= self.toggles.sneak;
        c.sprint |= self.toggles.sprint;
    }

    fn decide(&mut self, ctx: &mut Ctx<'_>) {
        let tool_broke = self.hand.broke(ctx.world);
        if (self.reflexes.switches.any() || self.reflex.is_some()) && self.run_reflexes(ctx) {
            if let Some(kind) = self.reflex.as_ref().map(|(k, _)| *k) {
                let why = format!("interrupted by reflex {}", kind.name());
                self.cancel_direct(ctx, &why);
                // Danger, a meal, the night: time the goal cannot use (picking up and
                // lighting up are part of the work).
                if !matches!(kind, reflex::Kind::Collect | reflex::Kind::Torch) {
                    self.progress.hold(ctx.tick);
                }
            }
            return;
        }
        if self.direct.is_some() {
            self.progress.hold(ctx.tick);
        }
        if let Some(d) = self.direct.as_mut() {
            let status = d.skill.tick(ctx);
            if status != Status::Running
                && let Some(d) = self.direct.take()
            {
                self.finish_direct(&d, status, ctx.tick);
            }
            return;
        }
        // Rests never happen in water (players keep swimming).
        if ctx.tick < self.pause_until && !ctx.body.in_water {
            return;
        }
        if self.goal.upkeep() {
            self.check_needs(ctx);
        }
        // Chat commands reach the main goal also while a need runs (and end the need).
        let interrupted = match self.parked.as_mut() {
            Some(main) => main.interrupt(ctx),
            None => self.goal.interrupt(ctx),
        };
        if interrupted {
            if let Some(mut s) = self.skill.take() {
                s.cancel(ctx);
            }
            self.unpark(ctx);
            self.recovering = false;
            self.state = GoalState::Active;
            self.failures = 0;
        }
        if !matches!(self.state, GoalState::Active) {
            return;
        }
        if self.watch_progress(ctx) {
            return;
        }
        if tool_broke && let Some(mut s) = self.skill.take() {
            // Not stuck with a broken tool: the goal plans again (a spare, a new one).
            ctx.out
                .decide(format!("tool broke during {}: planning again", s.name()));
            s.cancel(ctx);
            self.recovering = false;
        }
        if self.skill.is_none() && self.goal.upkeep() && ctx.tick >= self.upkeep_at {
            self.upkeep_at = ctx.tick + 100;
            let tidy = || {
                skills::wants_tidy(ctx).then(|| Box::new(skills::Tidy::default()) as Box<dyn Skill>)
            };
            if let Some(s) = wear::upkeep_skill(ctx).or_else(tidy) {
                ctx.out.decide(format!("gear: {}", s.name()));
                self.upkeep = Some(s.name());
                self.recovering = false;
                self.skill = Some(s);
            }
        }
        if self.skill.is_none() {
            match self.goal.next(ctx) {
                Plan::Skill(s) => {
                    ctx.out
                        .decide(format!("{}: start {}", self.goal.name(), s.name()));
                    self.skill = Some(s);
                }
                Plan::Done | Plan::Failed(_) if self.unpark(ctx) => return,
                Plan::Done => {
                    ctx.out.decide(format!("goal done: {}", self.goal.name()));
                    self.state = GoalState::Done { tick: ctx.tick };
                    return;
                }
                Plan::Failed(reason) => {
                    ctx.out.decide(format!("goal failed: {reason}"));
                    self.state = GoalState::Failed {
                        tick: ctx.tick,
                        reason,
                    };
                    return;
                }
                Plan::Wait => return,
            }
        }
        let Some(skill) = self.skill.as_mut() else {
            return;
        };
        let status = skill.tick(ctx);
        if status != Status::Running {
            let name = skill.name();
            if self.upkeep.take().is_some_and(|u| u == name) {
                // Gear upkeep is not the goal's business; a failed one rests a while.
                if let Status::Failed(why) = &status {
                    ctx.out.note(format!("{name} failed: {why}"));
                    self.upkeep_at = ctx.tick + 1200;
                }
                self.skill = None;
                return;
            }
            if let Status::Failed(why) = &status {
                let (target, mob) = (skill.target(), skill.target_mob());
                self.step_failed(&name, why, target, mob, ctx);
            } else {
                // Only failures without a success in between end the goal, so long-lived
                // bots (explore, chat) are not stopped by failures spread over hours.
                self.failures = 0;
                if self.humanlike && ctx.body.on_ground && !ctx.body.in_water {
                    self.pause_until = ctx.tick + rest_ticks(ctx.rng);
                }
            }
            self.relocating = false;
            if !std::mem::take(&mut self.recovering) {
                self.goal.finished(&name, &status);
            }
            self.skill = None;
            if self.failures >= 3 && ctx.tick >= self.unstuck_rest && Self::stuck(ctx) {
                ctx.out.decide(format!(
                    "shut in at {} after {} failed steps: getting out",
                    util::standing_block(ctx),
                    self.failures
                ));
                self.skill = Some(Box::new(skills::Unstuck::default()));
                self.recovering = true;
                self.unstuck_rest = ctx.tick + 600;
                return;
            }
            if self.failures > 40 {
                let reason = "too many failed steps";
                if self.unpark(ctx) || self.goal.give_up(reason, ctx) {
                    self.failures = 0;
                } else {
                    self.state = GoalState::Failed {
                        tick: ctx.tick,
                        reason: reason.to_owned(),
                    };
                }
            }
        }
    }

    /// The goal shows no progress (see [`progress`]): first another place (the resource,
    /// the mob or the way may just not be here), then the goal is given up, so a different
    /// task comes instead of the same retry loop. True when it acted this tick.
    fn watch_progress(&mut self, ctx: &mut Ctx<'_>) -> bool {
        if self.parked.is_some() || !self.goal.expects_progress() {
            self.progress.hold(ctx.tick);
            return false;
        }
        self.progress.observe(ctx.world, ctx.tick, !self.relocating);
        let idle = self.progress.idle(ctx.tick);
        if idle < progress::STALL || self.busy() {
            return false;
        }
        let why = format!(
            "no progress for {} s: no item gained or used, nowhere got",
            idle / 20
        );
        if let Some(mut s) = self.skill.take() {
            s.cancel(ctx);
            // What it was after is left alone for longer than after a failed step.
            if let Some(p) = s.target() {
                self.avoid.retain(|&(q, _)| q != p);
                self.avoid.push((p, ctx.tick + 3 * AVOID_TICKS));
            }
            if let Some(id) = s.target_mob() {
                self.avoid_mobs.retain(|&(q, _)| q != id);
                self.avoid_mobs.push((id, ctx.tick + 3 * AVOID_TICKS));
            }
            if !std::mem::take(&mut self.recovering) {
                self.goal.finished(&s.name(), &Status::Failed(why.clone()));
            }
        }
        self.recovering = false;
        self.relocating = false;
        self.upkeep = None;
        self.progress.hold(ctx.tick);
        if self.progress.stage == progress::Stage::Working {
            ctx.out
                .decide(format!("{}: {why}: trying another place", self.goal.name()));
            self.progress.stage = progress::Stage::Moved;
            self.skill = Some(Box::new(skills::Explore::surface(40, 2)));
            self.recovering = true;
            self.relocating = true;
            return true;
        }
        let reason = format!("{why}, also after trying another place");
        ctx.out.decide(format!("stalled: {reason}"));
        if self.goal.give_up(&reason, ctx) {
            self.failures = 0;
            self.progress.reset(ctx.world, ctx.tick);
        } else {
            self.state = GoalState::Failed {
                tick: ctx.tick,
                reason,
            };
        }
        true
    }

    /// Whether the bot is shut in (steps keep failing because walking leads nowhere).
    fn stuck(ctx: &Ctx<'_>) -> bool {
        soulbot_path::enclosed(ctx.world, ctx.data, util::standing_block(ctx))
    }

    /// Runs the most urgent reflex; true when one ran this tick.
    fn run_reflexes(&mut self, ctx: &mut Ctx<'_>) -> bool {
        self.reflexes.observe(ctx.tick, ctx.world.player.health);
        // A dive or an under-water fight surfaces by itself, but never on its last breath (a
        // dive that lost track of time, or one resumed after a restart with the air already
        // used).
        let holding = self.skill.as_ref().is_some_and(|s| s.holds_breath())
            || self.reflex.as_ref().is_some_and(|(_, s)| s.holds_breath());
        // Under water breathing (a turtle shell's ten seconds, a potion, a conduit) there is
        // no need to go up for air.
        let p = &ctx.world.player;
        let breathing =
            p.effect("water_breathing").is_some() || p.effect("conduit_power").is_some();
        self.reflexes.holding_breath =
            (holding && self.air(ctx.world) > LOW_AIR) || (breathing && p.air > LOW_AIR);
        let want = self
            .reflexes
            .wanted(ctx, self.reflex.as_ref().map(|(k, _)| *k));
        // A started dig is finished first: collecting, torches, a bed or a meal can wait
        // that long (only danger interrupts it).
        let want = want.filter(|w| {
            self.reflex.is_some() || !w.can_wait(ctx.world.player.health) || !self.busy()
        });
        match (&mut self.reflex, want) {
            (Some((kind, _)), Some(w)) if *kind == w.kind() => {}
            (current, Some(w)) => {
                if let Some((_, mut old)) = current.take() {
                    old.cancel(ctx);
                }
                if let Some(mut s) = self.skill.take() {
                    s.cancel(ctx);
                    self.recovering = false;
                    // A block under water costs the air before it is reached: another one.
                    if w.kind() == reflex::Kind::Surface
                        && let Some(p) = s.target()
                    {
                        self.avoid.retain(|&(q, _)| q != p);
                        self.avoid.push((p, ctx.tick + AVOID_TICKS));
                    }
                }
                ctx.out
                    .decide(format!("reflex {}: {}", w.kind().name(), w.reason(ctx)));
                self.reflex = Some((w.kind(), w.into_skill()));
            }
            (current, None) => {
                if let Some((_, mut old)) = current.take() {
                    old.cancel(ctx);
                }
                return false;
            }
        }
        let Some((kind, skill)) = self.reflex.as_mut() else {
            return false;
        };
        let kind = *kind;
        match skill.tick(ctx) {
            Status::Running => {}
            Status::Done => {
                self.reflex = None;
                // One-off reflexes rest a while after they ran.
                let rest = match kind {
                    reflex::Kind::Collect | reflex::Kind::Torch => 100,
                    // The water left behind drains first (no blocks into what recedes).
                    reflex::Kind::Seal => 60,
                    // Out of a shelter, the goal gets going (digging out of a held one).
                    reflex::Kind::Sleep | reflex::Kind::Shelter => 600,
                    _ => 0,
                };
                self.reflexes.cool_down(kind, ctx.tick + rest);
            }
            Status::Failed(why) => {
                ctx.out
                    .decide(format!("reflex {} failed: {why}", kind.name()));
                self.reflex = None;
                // A night the bed refused stays refused for a while.
                let rest = if kind == reflex::Kind::Sleep {
                    1200
                } else {
                    200
                };
                self.reflexes.cool_down(kind, ctx.tick + rest);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests;
