//! One bot: a tokio task that owns its connection, world model, body and brain.
//!
//! The task waits on three things: the socket (events update the model at once), its request
//! channel (control API) and a 50 ms timer. Ticks are locked to the server: every `set_time`
//! packet (each 20 server ticks) grants as many client ticks as server ticks passed, and the
//! timer spends them one per 50 ms, in bursts when behind. A lagging server therefore slows
//! the bot down with it, and decisions happen at the same tick numbers on every server.

mod act;
mod control;
mod hits;
mod human;
pub mod perceive;
mod progress;
mod report;
mod stall;
pub mod wait;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use soulbot_brain::direct::{Direct, EntityRef};
use soulbot_brain::reflex::Switches;
use soulbot_brain::{Brain, Ctx, GoalRegistry, GoalState, Output};
use soulbot_data::GameData;
use soulbot_net::{ConnectOptions, Connection, Event};
use soulbot_physics::Body;
use soulbot_trace::{Observation, Recorder, Rng, TickRecord};
use soulbot_world::{SectionPool, World};
use tokio::sync::{broadcast, mpsc, oneshot};

/// How long beyond its sync interval the server may send no time before a bot runs on its
/// own timer without limit.
const TIME_SILENCE: Duration = Duration::from_secs(3);
/// One server tick at 20 ticks per second.
const TICK: Duration = Duration::from_millis(50);
/// Ticks a bot may run beyond the server's sync interval while the next time packet is due.
const SYNC_SLACK: u32 = 5;
/// Most ticks one timer wake-up may run when catching up.
const MAX_BURST: u32 = 5;
/// Ticks after spawning (and after the setup commands) before the first decision: the
/// chunks around the bot arrive and it lands, so every server starts from the same state.
const SETTLE_TICKS: u32 = 60;
/// Most time one burst of catch-up ticks may take.
const BURST_TIME: Duration = Duration::from_millis(40);
/// Most ticks the server may be ahead before the rest is dropped.
const MAX_BUDGET: u32 = 200;

/// What a bot is told when it is spawned.
#[derive(Debug, Clone)]
pub struct BotConfig {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub seed: u64,
    pub goal: Value,
    pub view_distance: i8,
    /// Decline the server's resource packs (default: take them).
    pub decline_resource_packs: bool,
    pub reflexes: Switches,
    /// Smooth head turns, glances, arm swings, sprint-jumps, delayed chat (off for exact
    /// comparisons).
    pub humanlike: bool,
    pub record: Record,
    /// Stop after this many ticks (compare runs).
    pub max_ticks: Option<u64>,
    /// Wait before connecting (spreads out the logins of many bots).
    pub delay: Duration,
    /// Commands run once after spawning, before the first decision (compare runs: `tp`,
    /// `time set`; they need operator rights).
    pub setup: Vec<String>,
    /// Where the goal's progress is kept across restarts (none: not kept).
    pub progress_file: Option<PathBuf>,
}

/// Where the per-tick record goes.
#[derive(Debug, Clone, PartialEq)]
pub enum Record {
    Off,
    File(PathBuf),
    /// Kept in memory and returned in the [`Outcome`].
    Memory,
}

/// What all bots of a process share (read-only data, interned chunk sections, the log).
#[derive(Debug, Clone)]
pub struct Shared {
    pub data: Arc<GameData>,
    pub pool: Arc<SectionPool>,
    pub goals: Arc<GoalRegistry>,
    pub log: broadcast::Sender<Arc<Value>>,
}

impl Shared {
    pub fn new(data: Arc<GameData>) -> Self {
        Self {
            data,
            pool: SectionPool::new(),
            goals: Arc::new(GoalRegistry::default()),
            log: broadcast::channel(4096).0,
        }
    }
}

/// A question to a bot. Answers come back as JSON.
#[derive(Debug)]
pub enum Query {
    Status,
    Inventory,
    Where,
    Chat {
        since: u64,
        limit: usize,
        filter: Option<String>,
        kinds: Vec<String>,
    },
}

/// A request from the control API.
#[derive(Debug)]
pub enum Request {
    SetGoal(Value, oneshot::Sender<Result<String, String>>),
    Query(Query, oneshot::Sender<Value>),
    Chat(String),
    Command(String),
    Suggest(String, oneshot::Sender<Result<Value, String>>),
    LookAt([f64; 3]),
    LookAtEntity(EntityRef, oneshot::Sender<Result<String, String>>),
    /// A direct action; with `true` the answer comes when it ended.
    Direct(Direct, bool, control::Reply),
    Perceive(perceive::Perception, oneshot::Sender<Result<Value, String>>),
    Wait(wait::Until, oneshot::Sender<Value>),
    SetReflexes(Value, oneshot::Sender<Result<Value, String>>),
    SetHumanlike(bool),
    Stop,
}

/// How a bot ended.
#[derive(Debug, Default)]
pub struct Outcome {
    pub reason: String,
    pub ticks: u64,
    pub records: Vec<TickRecord>,
}

/// The last values sent to the server (Vanilla sends only changes).
#[derive(Debug, Default)]
struct Sent {
    pos: [f64; 3],
    rot: [f32; 2],
    on_ground: bool,
    collision: bool,
    since_pos: u32,
    keys: u8,
    sprinting: bool,
}

/// A bot in play.
#[derive(Debug)]
struct Bot {
    name: Arc<str>,
    cfg: BotConfig,
    shared: Shared,
    conn: Connection,
    world: World,
    body: Body,
    brain: Brain,
    rng: Rng,
    tick: u64,
    /// Ticks to run; negative when the bot ran ahead of a slower server.
    budget: i64,
    /// Ticks added to the budget on the bot's own clock since the last time packet.
    credited: u32,
    /// Game ticks between the server's last two time packets (Vanilla: 20).
    sync_interval: u32,
    last_game_time: Option<i64>,
    last_time_at: Instant,
    sequence: i32,
    spawned: bool,
    loaded_sent: bool,
    sent: Sent,
    look_override: Option<(f32, f32)>,
    /// The humanlike layer (none when off).
    human: Option<Box<human::Human>>,
    /// Answers of running and replaced direct actions, oldest first.
    replies: VecDeque<Option<control::Reply>>,
    waiters: Vec<wait::Waiter>,
    file: Option<Recorder<std::io::BufWriter<std::fs::File>>>,
    memory: Vec<TickRecord>,
    suggest: Option<(i32, oneshot::Sender<Result<Value, String>>)>,
    suggest_id: i32,
    chat_logged: u64,
    goal_reported: bool,
    /// Ticks left before decisions start.
    settle: u32,
    /// The goal's progress on disk (none: not kept).
    progress: Option<progress::ProgressFile>,
    /// The server's judgement of the bot's hits.
    hits: hits::HitAudit,
    /// The guard against an action repeated without effect, and the hang it found (the
    /// running step is dropped next tick).
    stall: stall::Stall,
    stalled: Option<String>,
}

/// Runs a bot until it is stopped, disconnected or reaches `max_ticks`.
pub async fn run(cfg: BotConfig, shared: Shared, mut rx: mpsc::Receiver<Request>) -> Outcome {
    let name: Arc<str> = Arc::from(cfg.name.as_str());
    let log = |kind: &str, text: String| {
        let _ = shared.log.send(Arc::new(
            json!({"bot": &*name, "tick": 0, "kind": kind, "text": text}),
        ));
    };
    let opts = ConnectOptions {
        host: cfg.host.clone(),
        port: cfg.port,
        name: cfg.name.clone(),
        view_distance: cfg.view_distance,
        decline_resource_packs: cfg.decline_resource_packs,
    };
    let delay = cfg.delay;
    let connecting = async {
        tokio::time::sleep(delay).await;
        soulbot_net::conn::connect(&opts).await
    };
    tokio::pin!(connecting);
    let connected = loop {
        tokio::select! {
            r = &mut connecting => break r,
            req = rx.recv() => match req {
                None | Some(Request::Stop) => return Outcome { reason: "stopped before joining".into(), ..Outcome::default() },
                Some(other) => answer_offline(other, "connecting"),
            }
        }
    };
    let (conn, session) = match connected {
        Ok(c) => c,
        Err(e) => {
            log("ended", format!("could not join: {e}"));
            return Outcome {
                reason: e,
                ..Outcome::default()
            };
        }
    };
    log("joined", format!("joined {}:{}", cfg.host, cfg.port));
    let mut bot = match Bot::new(cfg, shared.clone(), conn, session, Arc::clone(&name)) {
        Ok(b) => b,
        Err(e) => {
            log("ended", e.clone());
            return Outcome {
                reason: e,
                ..Outcome::default()
            };
        }
    };
    let reason = match bot.run_loop(&mut rx).await {
        Ok(r) => r,
        Err(e) => e,
    };
    bot.finish(&reason);
    Outcome {
        reason,
        ticks: bot.tick,
        records: std::mem::take(&mut bot.memory),
    }
}

/// Answers requests while the bot is not in play.
fn answer_offline(req: Request, phase: &str) {
    match req {
        Request::Query(_, tx) => {
            let _ = tx.send(json!({"phase": phase}));
        }
        Request::SetGoal(_, tx) | Request::LookAtEntity(_, tx) => {
            let _ = tx.send(Err(format!("bot is {phase}")));
        }
        Request::Suggest(_, tx)
        | Request::Direct(_, _, tx)
        | Request::Perceive(_, tx)
        | Request::SetReflexes(_, tx) => {
            let _ = tx.send(Err(format!("bot is {phase}")));
        }
        Request::Wait(_, tx) => {
            let _ = tx.send(json!({"ok": false, "reason": format!("bot is {phase}")}));
        }
        Request::Chat(_)
        | Request::Command(_)
        | Request::LookAt(_)
        | Request::SetHumanlike(_)
        | Request::Stop => {}
    }
}

impl Bot {
    fn new(
        cfg: BotConfig,
        shared: Shared,
        conn: Connection,
        session: soulbot_net::Session,
        name: Arc<str>,
    ) -> Result<Self, String> {
        let mut cfg = cfg;
        soulbot_brain::career::seed_spec(&mut cfg.goal, cfg.seed);
        let goal = shared.goals.create(&cfg.goal)?;
        let mut brain = Brain::new(goal);
        let progress = cfg.progress_file.clone().map(|path| {
            let (file, saved) = progress::ProgressFile::load(path, &cfg.goal);
            if let Some(p) = saved {
                brain.resume(&p);
            }
            file
        });
        brain.reflexes.switches = cfg.reflexes;
        brain.humanlike = cfg.humanlike;
        let human = cfg.humanlike.then(|| Box::new(human::Human::new(cfg.seed)));
        let file = match &cfg.record {
            Record::File(path) => Some(Recorder::new(std::io::BufWriter::new(
                std::fs::File::create(path)
                    .map_err(|e| format!("record {}: {e}", path.display()))?,
            ))),
            _ => None,
        };
        let world = World::new(Arc::clone(&shared.data), Arc::clone(&shared.pool), session);
        Ok(Self {
            name,
            rng: Rng::new(cfg.seed),
            cfg,
            shared,
            conn,
            world,
            body: Body::default(),
            brain,
            tick: 0,
            budget: 0,
            credited: 0,
            sync_interval: 20,
            last_game_time: None,
            last_time_at: Instant::now(),
            sequence: 0,
            spawned: false,
            loaded_sent: false,
            sent: Sent::default(),
            look_override: None,
            human,
            replies: VecDeque::new(),
            waiters: Vec::new(),
            file,
            memory: Vec::new(),
            suggest: None,
            suggest_id: 0,
            chat_logged: 0,
            goal_reported: false,
            settle: SETTLE_TICKS,
            progress,
            hits: hits::HitAudit::default(),
            stall: stall::Stall::default(),
            stalled: None,
        })
    }

    fn log(&self, kind: &str, text: impl Into<String>) {
        let _ = self.shared.log.send(Arc::new(json!({
            "bot": &*self.name,
            "tick": self.tick,
            "kind": kind,
            "text": text.into(),
        })));
    }

    async fn run_loop(&mut self, rx: &mut mpsc::Receiver<Request>) -> Result<String, String> {
        let mut timer = tokio::time::interval(Duration::from_millis(50));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                r = self.conn.readable() => {
                    r?;
                    self.conn.fill()?;
                    self.drain().await?;
                }
                req = rx.recv() => match req {
                    None | Some(Request::Stop) => return Ok("stopped".to_owned()),
                    Some(r) => self.request(r)?,
                },
                _ = timer.tick() => {
                    self.on_timer()?;
                    if self.cfg.max_ticks.is_some_and(|m| self.tick >= m) {
                        self.conn.flush().await?;
                        return Ok(format!("ran {} ticks", self.tick));
                    }
                }
            }
            self.conn.flush().await?;
        }
    }

    /// Handles every whole frame in the buffer.
    async fn drain(&mut self) -> Result<(), String> {
        loop {
            let decoded = match self.conn.next_frame()? {
                Some(frame) => soulbot_net::event::decode(frame),
                None => return Ok(()),
            };
            match decoded {
                Ok(Some(event)) => self.event(event).await?,
                Ok(None) => {}
                Err(e) => self.log("warn", format!("bad packet: {e}")),
            }
        }
    }

    async fn event(&mut self, event: Event) -> Result<(), String> {
        use soulbot_net::out;
        match &event {
            Event::KeepAlive(v) => self.conn.queue_body(&out::keep_alive(*v).0)?,
            Event::Ping(v) => self.conn.queue_body(&out::pong(*v).0)?,
            Event::CookieRequest(key) => self.conn.answer_cookie_request(key.clone())?,
            Event::ResourcePackPush { id, url } => self.conn.answer_resource_pack(*id, url)?,
            Event::Disconnect(reason) => return Err(format!("kicked: {reason}")),
            Event::StartConfiguration => {
                self.conn.flush().await?;
                let session = self.conn.reconfigure().await?;
                self.world.set_session(session);
                self.log("note", "configuration phase again");
                return Ok(());
            }
            Event::Teleport {
                id,
                pos,
                delta,
                rot,
                relatives,
            } => {
                self.teleport(*id, *pos, *delta, *rot, *relatives)?;
                return Ok(());
            }
            Event::ChunkBatchFinished => {
                self.conn.queue_body(&out::chunk_batch_received(64.0).0)?;
            }
            Event::EntityMotion { id, velocity } if *id == self.world.player.entity_id => {
                self.body.velocity = *velocity;
            }
            Event::Respawn(_) => {
                self.body.velocity = [0.0; 3];
                self.body.fall_distance = 0.0;
                // A new player on the server: Vanilla's new `LocalPlayer` sends its sprint and
                // keys again.
                self.sent.sprinting = false;
                self.sent.keys = 0;
            }
            Event::Time { game_time, .. } => {
                let max = i64::from(MAX_BUDGET);
                let passed = self
                    .last_game_time
                    .map_or(1, |last| (game_time - last).max(0));
                // The server's ticks since its last time packet correct what the bot's own
                // clock already credited (servers may sync less often than every 20 ticks).
                self.budget =
                    (self.budget + passed.min(max) - i64::from(self.credited)).clamp(-max, max);
                if self.last_game_time.is_some() {
                    self.sync_interval = u32::try_from(passed.clamp(1, 72_000)).unwrap_or(20);
                }
                self.credited = 0;
                self.last_game_time = Some(*game_time);
                self.last_time_at = Instant::now();
            }
            Event::CommandSuggestions {
                id,
                suggestions,
                start,
                length,
            } => {
                if let Some((want, tx)) = self.suggest.take() {
                    if want == *id {
                        let _ = tx.send(Ok(
                            json!({"start": start, "length": length, "suggestions": suggestions}),
                        ));
                    } else {
                        self.suggest = Some((want, tx));
                    }
                }
            }
            _ => {}
        }
        self.world.apply(&event);
        if matches!(event, Event::Chat { .. }) {
            self.log_chat();
        }
        if matches!(event, Event::Death { .. }) {
            let message = self.world.last_death_message.clone().unwrap_or_default();
            self.log("death", message);
        }
        Ok(())
    }

    fn log_chat(&mut self) {
        let lines: Vec<Value> = self
            .world
            .chat
            .iter()
            .filter(|l| l.seq > self.chat_logged)
            .map(|l| json!({"bot": &*self.name, "tick": self.tick, "kind": "chat", "chat": l.kind.name(), "type": l.via, "sender": l.sender, "text": l.text, "seq": l.seq}))
            .collect();
        for l in lines {
            self.chat_logged = l["seq"].as_u64().unwrap_or(self.chat_logged);
            let _ = self.shared.log.send(Arc::new(l));
        }
    }

    fn teleport(
        &mut self,
        id: i32,
        pos: [f64; 3],
        delta: [f64; 3],
        rot: [f32; 2],
        rel: i32,
    ) -> Result<(), String> {
        use soulbot_net::out;
        let bit = |b: u32| rel & (1 << b) != 0;
        for i in 0..3 {
            let base = if bit(u32::try_from(i).unwrap_or(0)) {
                self.body.pos[i]
            } else {
                0.0
            };
            self.body.pos[i] = base + pos[i];
            let vbase = if bit(5 + u32::try_from(i).unwrap_or(0)) {
                self.body.velocity[i]
            } else {
                0.0
            };
            self.body.velocity[i] = vbase + delta[i];
        }
        self.body.yaw = if bit(3) {
            self.body.yaw + rot[0]
        } else {
            rot[0]
        };
        self.body.pitch = (if bit(4) {
            self.body.pitch + rot[1]
        } else {
            rot[1]
        })
        .clamp(-90.0, 90.0);
        self.body.fall_distance = 0.0;
        let rot = [self.body.yaw, self.body.pitch];
        // Since 26.x the acceptance carries the position; a separate move packet before the
        // next `client_tick_end` would be a second position in one tick.
        self.conn
            .queue_body(&out::accept_teleport(id, self.body.pos, rot).0)?;
        self.sent.pos = self.body.pos;
        self.sent.rot = rot;
        if let Some(h) = self.human.as_mut() {
            h.snap(rot);
        }
        self.sent.on_ground = false;
        self.sent.since_pos = 0;
        self.sync_player();
        if self.spawned {
            self.log(
                "teleport",
                format!(
                    "{:.3} {:.3} {:.3}",
                    self.body.pos[0], self.body.pos[1], self.body.pos[2]
                ),
            );
        } else {
            self.spawned = true;
            self.world.player.spawned = true;
            self.log(
                "spawned",
                format!("at {:.1} {:.1} {:.1}", pos[0], pos[1], pos[2]),
            );
        }
        Ok(())
    }

    /// Copies the body into the world model's player.
    fn sync_player(&mut self) {
        let p = &mut self.world.player;
        p.pos = self.body.pos;
        p.velocity = self.body.velocity;
        p.rot = [self.body.yaw, self.body.pitch];
        p.on_ground = self.body.on_ground;
    }

    fn on_timer(&mut self) -> Result<(), String> {
        if !self.spawned {
            return Ok(());
        }
        if !self.loaded_sent {
            let p = self.body.pos;
            if !self
                .world
                .is_loaded(soulbot_net::floor_i32(p[0]), soulbot_net::floor_i32(p[2]))
            {
                return Ok(());
            }
            self.conn.queue_body(&soulbot_net::out::player_loaded().0)?;
            self.loaded_sent = true;
        }
        self.credit_own_clock();
        let n = if self.budget > 20 {
            MAX_BURST
        } else {
            u32::try_from(self.budget.clamp(0, 2)).unwrap_or(0)
        };
        let started = Instant::now();
        for _ in 0..n {
            // A burst never keeps the socket waiting long (keep-alives, teleports).
            if started.elapsed() > BURST_TIME {
                break;
            }
            self.budget -= 1;
            self.tick_once()?;
            if self.cfg.max_ticks.is_some_and(|m| self.tick >= m) {
                break;
            }
        }
        Ok(())
    }

    /// Runs the bot on its own clock at 20 ticks per second between the server's time packets,
    /// like a client: waiting for each packet made it stand still, then rush, when the server
    /// syncs less often than every second. It stays at most one sync interval ahead of a
    /// server that has fallen behind, unless the server stopped sending its time.
    fn credit_own_clock(&mut self) {
        let elapsed = self.last_time_at.elapsed();
        if elapsed > TIME_SILENCE + TICK * self.sync_interval {
            // The server stopped sending its time: run on the timer.
            self.budget = self.budget.max(0) + 1;
            self.credited = self.credited.saturating_add(1);
            return;
        }
        if self.last_game_time.is_none() {
            return;
        }
        let due = u32::try_from(elapsed.as_millis() / TICK.as_millis())
            .unwrap_or(u32::MAX)
            .min(self.sync_interval + SYNC_SLACK);
        if due > self.credited {
            self.budget = (self.budget + i64::from(due - self.credited)).min(i64::from(MAX_BUDGET));
            self.credited = due;
        }
    }

    /// A tick before decisions start: the setup commands go out on the first, the body
    /// falls and lands; nothing is recorded.
    fn settle_tick(&mut self) -> Result<(), String> {
        if self.settle == SETTLE_TICKS {
            for c in std::mem::take(&mut self.cfg.setup) {
                self.conn
                    .queue_body(&soulbot_net::out::chat_command(act::command_text(&c)).0)?;
            }
        }
        self.settle -= 1;
        self.world.advance_time();
        self.sync_player();
        if !self.world.player.dead {
            let data = Arc::clone(&self.shared.data);
            self.body
                .tick(&soulbot_physics::Controls::default(), &self.world, &data);
        }
        self.send_position()?;
        self.conn
            .queue_body(&soulbot_net::out::client_tick_end().0)?;
        self.sync_player();
        if self.settle == 0 {
            self.log(
                "ready",
                format!(
                    "deciding from {:.3} {:.3} {:.3}",
                    self.body.pos[0], self.body.pos[1], self.body.pos[2]
                ),
            );
        }
        Ok(())
    }

    /// One client tick: decide, act, move, report.
    fn tick_once(&mut self) -> Result<(), String> {
        if self.settle > 0 {
            return self.settle_tick();
        }
        self.tick += 1;
        self.world.tick = self.tick;
        self.world.advance_time();
        self.sync_player();
        let mut out = Output::default();
        {
            let mut ctx = Ctx {
                world: &self.world,
                body: &self.body,
                data: &self.shared.data,
                rng: &mut self.rng,
                tick: self.tick,
                out: &mut out,
                keep: &[],
                avoid: &[],
                avoid_mobs: &[],
                head: self.human.as_ref().and_then(|h| h.shown()),
            };
            if let Some(why) = self.stalled.take() {
                self.brain.abort_step(&mut ctx, &why);
            }
            self.brain.tick(&mut ctx);
        }
        if let Some(hang) = self.stall.check(&out, &self.world, self.tick) {
            self.log("hang", hang.clone());
            self.stalled = Some(hang);
        }
        let swing = match self.human.as_mut() {
            Some(h) => h.shape(&mut out, &self.body, &self.world, self.tick),
            None => false,
        };
        let forced = self.look_override.take();
        let look = forced.or(out.look);
        let look_kind = match (forced, out.look) {
            (None, None) => human::Look::Free,
            (None, Some(_)) if out.steering => human::Look::Steer,
            _ => human::Look::Aim,
        };
        if let Some(look) = look {
            self.body.yaw = look.0;
            self.body.pitch = look.1;
        }
        for a in &out.actions {
            self.action(a)?;
        }
        if swing {
            self.conn.queue_body(&soulbot_net::out::punch().0)?;
        }
        let hand = self.world.inventory.main_hand().item;
        self.hits.tick(
            self.tick,
            hand,
            self.body.pos,
            &mut self.world.attack_sounds,
        );
        // Like the Vanilla client, the body does not move while the chunk it stands in has
        // not arrived (after a teleport): it would fall through blocks it does not know yet.
        let p = self.body.pos;
        let loaded = self
            .world
            .is_loaded(soulbot_net::floor_i32(p[0]), soulbot_net::floor_i32(p[2]));
        if !self.world.player.dead && loaded {
            let data = Arc::clone(&self.shared.data);
            self.body.levitation = self.world.player.effect("levitation");
            self.body.tick(&out.controls, &self.world, &data);
        }
        if let Some(h) = self.human.as_mut() {
            // An item use carries the body's rotation; the head follows it at once.
            if out
                .actions
                .iter()
                .any(|a| matches!(a, soulbot_brain::Action::UseItem(_)))
            {
                h.snap([self.body.yaw, self.body.pitch]);
            }
            let c = &out.controls;
            let moving = c.forward != 0.0 || c.strafe != 0.0;
            h.rotation(look_kind, moving, &self.body, &self.world, self.tick);
        }
        // After the head turned: the keys match where others see it look.
        self.send_input(&out)?;
        self.send_position()?;
        self.conn
            .queue_body(&soulbot_net::out::client_tick_end().0)?;
        self.sync_player();
        for n in &out.notes {
            self.log("note", n.clone());
        }
        for d in &out.decisions {
            self.log("decision", d.clone());
        }
        self.report_goal();
        if self.tick.is_multiple_of(100)
            && let Some(f) = self.progress.as_mut()
        {
            f.save(self.brain.progress());
        }
        self.answer_direct();
        self.check_waiters();
        self.record(&out);
        Ok(())
    }

    fn report_goal(&mut self) {
        let text = match &self.brain.state {
            GoalState::Active => {
                self.goal_reported = false;
                return;
            }
            _ if self.goal_reported => return,
            GoalState::Done { tick } => {
                format!("done: {} after {tick} ticks", self.brain.goal_name())
            }
            GoalState::Failed { tick, reason } => {
                format!(
                    "failed: {} after {tick} ticks: {reason}",
                    self.brain.goal_name()
                )
            }
        };
        self.goal_reported = true;
        self.log("goal", text);
    }

    fn record(&mut self, out: &Output) {
        if self.file.is_none() && self.cfg.record != Record::Memory {
            return;
        }
        let p = self.body.pos;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "positions in thousandths of a block fit i64 by far"
        )]
        let thousandths = |v: f64| (v * 1000.0).round() as i64;
        let r = TickRecord {
            t: self.tick,
            obs: Observation {
                pos: [thousandths(p[0]), thousandths(p[1]), thousandths(p[2])],
                ground: self.body.on_ground,
                health: self.world.player.health,
                food: self.world.player.food,
                inv: soulbot_trace::inventory_hash(&self.world.inventory.totals()),
                skill: self.brain.activity(),
                chunks: self.world.loaded_chunks(),
                entities: self.world.entities.len(),
            },
            act: out
                .actions
                .iter()
                .map(soulbot_brain::Action::describe)
                .collect(),
        };
        if let Some(f) = self.file.as_mut() {
            // Flush now and then so a record can be read while the bot runs.
            let flushed = if self.tick.is_multiple_of(100) {
                f.flush()
            } else {
                Ok(())
            };
            if let Err(e) = f.record(&r).and(flushed) {
                self.file = None;
                self.log("warn", format!("record stopped: {e}"));
            }
        } else {
            self.memory.push(r);
        }
    }

    fn finish(&mut self, reason: &str) {
        if let Some(f) = self.file.as_mut() {
            let _ = f.flush();
        }
        self.log("ended", reason.to_owned());
    }

    fn request(&mut self, req: Request) -> Result<(), String> {
        use soulbot_net::out;
        match req {
            Request::SetGoal(spec, tx) => {
                let r = self.set_goal(&spec);
                let _ = tx.send(r);
            }
            Request::Query(q, tx) => {
                let _ = tx.send(self.query(&q));
            }
            Request::Chat(m) => self.conn.queue_body(&out::chat(&m).0)?,
            Request::Command(c) => {
                self.conn
                    .queue_body(&out::chat_command(act::command_text(&c)).0)?;
            }
            Request::Suggest(text, tx) => {
                self.suggest_id += 1;
                if let Some((_, old)) = self.suggest.replace((self.suggest_id, tx)) {
                    let _ = old.send(Err("replaced by a newer request".into()));
                }
                let text = if text.starts_with('/') {
                    text
                } else {
                    format!("/{text}")
                };
                self.conn
                    .queue_body(&out::command_suggestion(self.suggest_id, &text).0)?;
            }
            Request::LookAt(target) => {
                self.look_override = Some(soulbot_physics::look_angles(self.body.eye(), target));
            }
            Request::LookAtEntity(r, tx) => {
                let _ = tx.send(self.look_at_entity(&r));
            }
            Request::Direct(d, wait, tx) => self.direct(d, wait, tx)?,
            Request::Perceive(q, tx) => {
                let _ = tx.send(self.perceive(&q));
            }
            Request::Wait(until, tx) => self.add_waiter(until, tx),
            Request::SetReflexes(spec, tx) => {
                let _ = tx.send(self.set_reflexes(&spec));
            }
            Request::SetHumanlike(on) => self.set_humanlike(on),
            Request::Stop => {}
        }
        Ok(())
    }

    fn set_goal(&mut self, spec: &Value) -> Result<String, String> {
        let mut spec = spec.clone();
        soulbot_brain::career::seed_spec(&mut spec, self.cfg.seed);
        let spec = &spec;
        let goal = self.shared.goals.create(spec)?;
        let mut out = Output::default();
        let mut ctx = Ctx {
            world: &self.world,
            body: &self.body,
            data: &self.shared.data,
            rng: &mut self.rng,
            tick: self.tick,
            out: &mut out,
            keep: &[],
            avoid: &[],
            avoid_mobs: &[],
            head: self.human.as_ref().and_then(|h| h.shown()),
        };
        self.brain.set_goal(goal, &mut ctx);
        if let Some(f) = self.progress.as_mut() {
            f.set_goal(spec);
        }
        for a in &out.actions {
            self.action(a)?;
        }
        for n in &out.notes {
            self.log("note", n.clone());
        }
        for d in &out.decisions {
            self.log("decision", d.clone());
        }
        Ok(self.brain.goal_name())
    }
}
