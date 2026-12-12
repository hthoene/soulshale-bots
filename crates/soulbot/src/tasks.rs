//! Task rotation: one bot plays on a normal world and gets one realistic survival task after
//! the other (seeded, weighted, fitting the time of day and what it carries). Every task has a
//! time budget; a watch notices when the bot hangs, writes a compact report, tries the bot's
//! own recovery (plan again, get out of where it is, give the task up) and counts it. Results
//! go to `tasks.jsonl` and `stuck.jsonl` in the output directory, so the same rotation on two
//! servers can be compared ([`summary`]).

pub mod catalogue;
pub mod check;
pub mod rcon;
pub mod snbt;
pub mod summary;
pub mod watch;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use soulbot_control::Backend;
use tokio::sync::broadcast;

use crate::fleet::Fleet;
use catalogue::Situation;
use watch::{Sample, Stats, Stuck, Watch};

/// Time between two looks at the bot.
const POLL: Duration = Duration::from_secs(2);
/// A task done this fast was already done when it was given (counted apart).
const TRIVIAL_TICKS: u64 = 100;
/// Ticks the bot's own way out of a hole may take before the task goes on.
const UNSTUCK_TICKS: u64 = 2400;
/// Wait before joining again after the bot lost its connection.
const REJOIN: Duration = Duration::from_secs(15);

/// What to run.
#[derive(Debug, Clone)]
pub struct TasksSpec {
    pub name: String,
    pub seed: u64,
    /// The server's name in the results (`soulshale`, `vanilla`).
    pub label: String,
    pub out: PathBuf,
    /// Only these task ids (empty: all).
    pub only: Vec<String>,
    /// Stop after this many tasks.
    pub count: Option<u64>,
    /// Print the bot's decisions and notes too.
    pub verbose: bool,
    /// RCON of the server (address, password): successes are checked on the server itself.
    pub rcon: Option<(String, String)>,
}

/// The rotation's state, kept on disk so a restarted runner goes on with the same task.
#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    index: u64,
    last: Option<String>,
    current: Option<Current>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Current {
    id: String,
    goal: Value,
    /// Unix seconds.
    started: u64,
    /// Ticks the bot spent on it.
    ticks: u64,
    stuck: u32,
    deaths: u32,
    /// Ticks into the task when the running recovery (getting out of a hole) started.
    recovering: Option<u64>,
    /// How the time was spent so far.
    #[serde(default)]
    stats: Stats,
    /// Where the bot stood and how many armour pieces it wore when the task started: the
    /// evidence a success is checked against.
    #[serde(default)]
    from: Option<[f64; 3]>,
    #[serde(default)]
    worn: Option<u32>,
    /// What the server showed of the player when the task started (see [`check`]).
    #[serde(default)]
    server_start: Option<check::Snapshot>,
}

/// Hurt without healing (health at most 10, food below 18) or hungry (food at most 6), and
/// nothing safe to eat carried: the same rule the bot's own hunger follows.
fn needs_food(status: &Value, totals: &Map<String, Value>) -> bool {
    let health = status.get("health").and_then(Value::as_f64).unwrap_or(20.0);
    let food = status.get("food").and_then(Value::as_i64).unwrap_or(20);
    let carries = totals.iter().any(|(k, n)| {
        n.as_u64().unwrap_or(0) > 0
            && soulbot_data::item(k).is_some_and(|i| soulbot_brain::util::safe_food_value(i) > 0)
    });
    let hurt = health <= f64::from(soulbot_brain::hunger::HURT)
        && food < i64::from(soulbot_brain::hunger::HEALS);
    (hurt || food <= i64::from(soulbot_brain::hunger::HUNGRY)) && !carries
}

/// No weapon or no safe food carried.
fn bare(totals: &Map<String, Value>) -> bool {
    let carried = |k: &String, n: &Value| n.as_u64().unwrap_or(0) > 0 && !k.is_empty();
    let food = totals.iter().any(|(k, n)| {
        carried(k, n)
            && soulbot_data::item(k).is_some_and(|i| soulbot_brain::util::safe_food_value(i) > 0)
    });
    let weapon = totals
        .iter()
        .any(|(k, n)| carried(k, n) && (k.ends_with("_sword") || k.ends_with("_axe")));
    !food || !weapon
}

fn pos_of(status: &Value) -> Option<[f64; 3]> {
    let p = status.get("pos")?.as_array()?;
    Some([
        p.first()?.as_f64()?,
        p.get(1)?.as_f64()?,
        p.get(2)?.as_f64()?,
    ])
}

fn unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn append(path: &Path, line: &Value) {
    let r = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| writeln!(f, "{line}"));
    if let Err(e) = r {
        eprintln!("{}: {e}", path.display());
    }
}

impl State {
    fn load(dir: &Path) -> Self {
        std::fs::read_to_string(dir.join("state.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    fn save(&self, dir: &Path) {
        let tmp = dir.join("state.tmp");
        if let Ok(t) = serde_json::to_string(self)
            && std::fs::write(&tmp, t).is_ok()
        {
            let _ = std::fs::rename(&tmp, dir.join("state.json"));
        }
    }
}

/// The goal the bot is given: the task inside chat control, so players can still give
/// commands; it ends with the task.
fn wrapped(goal: &Value) -> Value {
    json!({"type": "chat", "goal": goal, "end": true})
}

struct Runner<'a> {
    fleet: &'a Arc<Fleet>,
    spec: &'a TasksSpec,
    state: State,
    watch: Watch,
    rx: broadcast::Receiver<Arc<Value>>,
    /// The bot's tick at the last poll (none: not playing).
    last_tick: Option<u64>,
    /// The current goal has to be given (again) once the bot plays.
    give_goal: bool,
    done: u64,
    /// Reads the player's state on the server (see [`check`]).
    server: Option<check::ServerCheck>,
}

/// Runs the rotation until `count` tasks are done (or for ever).
pub async fn run(fleet: &Arc<Fleet>, spec: &TasksSpec) -> Result<(), String> {
    std::fs::create_dir_all(&spec.out).map_err(|e| format!("{}: {e}", spec.out.display()))?;
    let mut r = Runner {
        fleet,
        spec,
        state: State::load(&spec.out),
        watch: Watch::default(),
        rx: fleet.subscribe(),
        last_tick: None,
        give_goal: true,
        done: 0,
        server: spec
            .rcon
            .clone()
            .map(|(addr, pass)| check::ServerCheck::new(addr, pass, spec.name.clone())),
    };
    if let Some(c) = &r.state.current {
        println!(
            "[tasks] {} goes on with {} ({} s in)",
            spec.name,
            c.id,
            c.ticks / 20
        );
        r.watch.deaths = c.deaths;
        r.watch.stats = c.stats.clone();
    }
    loop {
        if spec.count.is_some_and(|n| r.done >= n) {
            return Ok(());
        }
        r.poll().await;
        tokio::time::sleep(POLL).await;
    }
}

impl Runner<'_> {
    fn bot(&self) -> &str {
        &self.spec.name
    }

    async fn call(&self, method: &str, mut p: Value) -> Result<Value, String> {
        p["bot"] = json!(self.bot());
        self.fleet.call(method, p).await
    }

    /// Spawns the bot when it is not in play.
    async fn join(&mut self) {
        let _ = self.fleet.call("stop", json!({"bot": self.bot()})).await;
        let p = json!({"name": self.bot(), "seed": self.spec.seed, "goal": {"type": "idle"}});
        if let Err(e) = self.fleet.call("spawn_bot", p).await {
            eprintln!("[tasks] {}: could not spawn: {e}", self.bot());
        }
        self.give_goal = true;
        self.last_tick = None;
    }

    /// Whether the bot is still there (a status that did not come back in time is no reason
    /// to join again).
    async fn in_play(&self) -> bool {
        let list = self
            .fleet
            .call("list_bots", json!({}))
            .await
            .unwrap_or_default();
        list.get("bots").and_then(Value::as_array).is_some_and(|b| {
            b.iter().any(|e| {
                e.get("name").and_then(Value::as_str) == Some(self.bot())
                    && e.get("phase").and_then(Value::as_str) != Some("ended")
            })
        })
    }

    /// Log events of the bot since the last poll.
    fn drain(&mut self) {
        loop {
            let e = match self.rx.try_recv() {
                Ok(e) => e,
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => return,
            };
            if e.get("bot").and_then(Value::as_str) != Some(self.bot()) {
                continue;
            }
            let kind = e.get("kind").and_then(Value::as_str).unwrap_or("");
            let text = e.get("text").and_then(Value::as_str).unwrap_or("");
            if kind == "chat" {
                continue;
            }
            if matches!(kind, "death" | "ended" | "joined") {
                println!("[tasks] {} {kind}: {text}", self.bot());
            } else if self.spec.verbose && matches!(kind, "decision" | "note") {
                let tick = e.get("tick").and_then(Value::as_u64).unwrap_or(0);
                println!("  {tick} {kind}: {text}");
            }
            self.watch.event(kind, text);
            if kind == "death"
                && let Some(c) = self.state.current.as_mut()
            {
                c.deaths += 1;
            }
        }
    }

    async fn poll(&mut self) {
        self.drain();
        let status = match self.call("status", json!({})).await {
            Ok(s) if s.get("phase").and_then(Value::as_str) != Some("ended") => s,
            _ if self.in_play().await => return,
            _ => {
                if self.last_tick.is_some() || self.give_goal {
                    tokio::time::sleep(REJOIN).await;
                }
                self.join().await;
                return;
            }
        };
        if status.get("phase").and_then(Value::as_str) != Some("playing")
            || status.get("dead").and_then(Value::as_bool) == Some(true)
        {
            return;
        }
        let tick = status.get("tick").and_then(Value::as_u64).unwrap_or(0);
        let delta = match self.last_tick {
            Some(t) if tick >= t => tick - t,
            _ => 0,
        };
        self.last_tick = Some(tick);
        if self.state.current.is_none() {
            self.start(&status).await;
            self.state.save(&self.spec.out);
            return;
        }
        if std::mem::take(&mut self.give_goal) {
            self.give_current().await;
        }
        if let Some(c) = self.state.current.as_mut() {
            c.ticks += delta;
        }
        self.check(&status).await;
        self.state.save(&self.spec.out);
    }

    async fn situation(&self, status: &Value) -> (Situation, Map<String, Value>) {
        let inv = self.call("inventory", json!({})).await.unwrap_or_default();
        let totals = inv
            .get("totals")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let armour = soulbot_world::slot::ARMOR..soulbot_world::slot::ARMOR + 4;
        let worn = inv.get("slots").and_then(Value::as_array).map_or(0, |s| {
            s.iter()
                .filter_map(|v| v.get("slot").and_then(Value::as_u64))
                .filter_map(|v| usize::try_from(v).ok())
                .filter(|v| armour.contains(v))
                .count()
        });
        let time = status
            .get("time_of_day")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .rem_euclid(24_000);
        let villager = self
            .call(
                "nearby",
                json!({"type": "villager", "radius": 48, "limit": 1}),
            )
            .await
            .ok()
            .and_then(|v| v.get("count").and_then(Value::as_u64))
            .unwrap_or(0)
            > 0;
        let has = |k: &str| totals.get(k).and_then(Value::as_u64).unwrap_or(0);
        let count = |k: &str| u32::try_from(has(k)).unwrap_or(u32::MAX);
        let portal = self
            .call(
                "scan",
                json!({"block": "nether_portal", "radius": 48, "limit": 1}),
            )
            .await
            .ok()
            .and_then(|v| v.get("count").and_then(Value::as_u64))
            .unwrap_or(0)
            > 0;
        let s = Situation {
            night: (13_000..23_000).contains(&time),
            bed: totals.keys().any(|k| k.ends_with("_bed")),
            villager,
            armour_worn: u32::try_from(worn).unwrap_or(4),
            herd: self.herd().await,
            // Three ingots are an iron pickaxe the plan crafts on the way to diamonds.
            iron_pick: has("iron_pickaxe") > 0 || has("iron_ingot") >= 3,
            diamond_pick: has("diamond_pickaxe") + has("netherite_pickaxe") > 0,
            obsidian: u32::try_from(has("obsidian")).unwrap_or(u32::MAX),
            portal,
            away: status
                .get("dimension")
                .and_then(Value::as_str)
                .is_some_and(|d| !d.ends_with("overworld")),
            blaze_rods: count("blaze_rod"),
            blaze_powder: count("blaze_powder"),
            ender_pearls: count("ender_pearl"),
            eyes: count("ender_eye"),
            needs_food: needs_food(status, &totals),
            bare: bare(&totals),
        };
        (s, totals)
    }

    /// The most animals of one kind within sight that eat something (its `<animal>_food`
    /// item tag), so they can be bred.
    async fn herd(&self) -> u32 {
        let near = self
            .call(
                "nearby",
                json!({"type": "living", "radius": 24, "limit": 64}),
            )
            .await
            .unwrap_or_default();
        let mut counts: std::collections::BTreeMap<&str, u32> = std::collections::BTreeMap::new();
        let tags = &self.fleet.shared.data.item_tags;
        for e in near
            .get("entities")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(kind) = e.get("type").and_then(Value::as_str)
                && !tags.get(&format!("minecraft:{kind}_food")).is_empty()
            {
                *counts.entry(kind).or_default() += 1;
            }
        }
        counts.values().copied().max().unwrap_or(0)
    }

    /// Picks and gives the next task.
    async fn start(&mut self, status: &Value) {
        let (s, totals) = self.situation(status).await;
        let Some(task) = catalogue::pick(
            self.spec.seed,
            self.state.index,
            self.state.last.as_deref(),
            &s,
            &self.spec.only,
        ) else {
            return;
        };
        let goal = catalogue::goal_for(task, &totals);
        println!("[tasks] {} starts {}: {goal}", self.bot(), task.id);
        let server_start = match self.server.as_mut() {
            Some(s) => match s.snapshot(&goal).await {
                Ok(snap) => Some(snap),
                Err(e) => {
                    eprintln!("[tasks] {}: server check: {e}", self.bot());
                    None
                }
            },
            None => None,
        };
        self.state.current = Some(Current {
            id: task.id.to_owned(),
            goal,
            started: unix(),
            ticks: 0,
            stuck: 0,
            deaths: 0,
            recovering: None,
            stats: Stats::default(),
            from: pos_of(status),
            worn: Some(s.armour_worn),
            server_start,
        });
        self.watch = Watch::default();
        self.give_current().await;
    }

    /// Gives the current task's goal (again).
    async fn give_current(&mut self) {
        let Some(c) = self.state.current.as_mut() else {
            return;
        };
        c.recovering = None;
        let goal = wrapped(&c.goal);
        let ticks = c.ticks;
        if let Err(e) = self.call("set_goal", json!({"goal": goal})).await {
            eprintln!("[tasks] {}: set_goal: {e}", self.bot());
            self.give_goal = true;
        }
        self.watch.reset(ticks);
    }

    /// Looks at the running task: ended, out of time, hanging?
    async fn check(&mut self, status: &Value) {
        let Some(c) = self.state.current.clone() else {
            return;
        };
        let task = catalogue::by_id(&c.id);
        let state = status.get("goal_state");
        let ended = match state {
            Some(Value::Object(m)) if m.contains_key("done") => Some(("done", None)),
            Some(Value::Object(m)) if m.contains_key("failed") => Some((
                "failed",
                m.get("reason").and_then(Value::as_str).map(str::to_owned),
            )),
            _ => None,
        };
        if let Some(since) = c.recovering {
            // The way out of a hole ended or took too long: back to the task.
            if ended.is_some() || c.ticks.saturating_sub(since) > UNSTUCK_TICKS {
                self.give_current().await;
            }
            return;
        }
        if let Some((result, reason)) = ended {
            let (result, reason) = if result == "done" && c.ticks < TRIVIAL_TICKS {
                ("trivial", reason)
            } else if result == "done" {
                // The bot's own word is not enough: what it was to get has to be there.
                match self.evidence(&c, status).await {
                    Ok(()) => ("done", reason),
                    Err(why) => ("unverified", Some(why)),
                }
            } else {
                (result, reason)
            };
            let server = if matches!(result, "done" | "unverified") {
                Some(self.server_verdict(&c).await)
            } else {
                None
            };
            self.finish(result, reason, &c, server);
            return;
        }
        if c.deaths > 0 && task.is_some_and(|t| t.risky) {
            // Back from a death in a dangerous task: not straight back in with nothing;
            // the next task fits what the bot carries now.
            self.finish("died", Some(format!("{} death(s)", c.deaths)), &c, None);
            return;
        }
        let budget = task.map_or(u64::MAX, |t| t.budget);
        if c.ticks > budget {
            let st = Stuck {
                cause: "deadline",
                detail: format!(
                    "not done after {} s (budget {} s)",
                    c.ticks / 20,
                    budget / 20
                ),
            };
            self.report(&st, status, "give_up").await;
            self.finish("timeout", Some(st.detail), &c, None);
            return;
        }
        let sample = self.sample(status, c.ticks).await;
        let st = self.watch.sample(&sample);
        if let Some(cur) = self.state.current.as_mut() {
            cur.stats = self.watch.stats.clone();
        }
        if let Some(st) = st {
            self.stuck(st, status).await;
        }
    }

    /// Checks a success the bot reports against what the runner sees itself: the items in
    /// the inventory, the armour worn, the distance from the start. Goals without such a
    /// check (a kill, a trade, a build) count on the bot's word.
    async fn evidence(&self, c: &Current, status: &Value) -> Result<(), String> {
        let g = &c.goal;
        let kind = g.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "obtain" => {
                let item = g.get("item").and_then(Value::as_str).unwrap_or("");
                let want = g.get("count").and_then(Value::as_u64).unwrap_or(1);
                let inv = self.call("inventory", json!({})).await?;
                let have = inv
                    .get("totals")
                    .and_then(|t| t.get(item))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if have >= want {
                    Ok(())
                } else {
                    Err(format!(
                        "reported done, but carries {have} of {want} {item}"
                    ))
                }
            }
            "armour" => {
                let pieces = u32::try_from(g.get("pieces").and_then(Value::as_u64).unwrap_or(1))
                    .unwrap_or(1);
                let (s, _) = self.situation(status).await;
                let before = c.worn.unwrap_or(0);
                if s.armour_worn >= (before + pieces).min(4) {
                    Ok(())
                } else {
                    Err(format!(
                        "reported done, but wears {} pieces (had {before})",
                        s.armour_worn
                    ))
                }
            }
            "travel" => {
                let want = g.get("distance").and_then(Value::as_f64).unwrap_or(0.0);
                let got = match (c.from, pos_of(status)) {
                    (Some(a), Some(b)) => (a[0] - b[0]).hypot(a[2] - b[2]),
                    _ => return Err("no start position to check the distance".to_owned()),
                };
                // Some slack: the goal counts the way, the check the straight line.
                if got >= want * 0.8 {
                    Ok(())
                } else {
                    Err(format!(
                        "reported done, but is {got:.0} of {want:.0} blocks away"
                    ))
                }
            }
            _ => Ok(()),
        }
    }

    /// The server's verdict on a reported success: (`verified` | `refuted` | `unverifiable` |
    /// `unavailable`, detail).
    async fn server_verdict(&mut self, c: &Current) -> (String, Option<String>) {
        let Some(server) = self.server.as_mut() else {
            return ("unavailable".to_owned(), Some("no rcon".to_owned()));
        };
        let Some(start) = &c.server_start else {
            return (
                "unavailable".to_owned(),
                Some("no server snapshot at the start".to_owned()),
            );
        };
        match server.snapshot(&c.goal).await {
            Ok(end) => {
                let v = check::verdict(&c.goal, start, &end);
                (v.label().to_owned(), v.detail().map(str::to_owned))
            }
            Err(e) => ("unavailable".to_owned(), Some(e)),
        }
    }

    async fn sample(&self, status: &Value, ticks: u64) -> Sample {
        let pos = status.get("pos").and_then(Value::as_array).and_then(|p| {
            Some([
                p.first()?.as_f64()?,
                p.get(1)?.as_f64()?,
                p.get(2)?.as_f64()?,
            ])
        });
        let totals = self
            .call("inventory", json!({}))
            .await
            .ok()
            .and_then(|v| v.get("totals").and_then(Value::as_object).cloned())
            .unwrap_or_default();
        Sample {
            ticks,
            in_water: status.get("in_water").and_then(Value::as_bool) == Some(true),
            pos,
            health: status.get("health").and_then(Value::as_f64).unwrap_or(20.0),
            reflex: status
                .get("reflex")
                .and_then(Value::as_str)
                .map(str::to_owned),
            totals,
        }
    }

    /// A hang: report it and recover (plan again, then get out of where the bot is, then
    /// give the task up).
    async fn stuck(&mut self, st: Stuck, status: &Value) {
        let Some(c) = self.state.current.as_mut() else {
            return;
        };
        c.stuck += 1;
        let recovery = match c.stuck {
            1 => "replan",
            2 => "unstuck",
            _ => "give_up",
        };
        self.report(&st, status, recovery).await;
        let Some(c) = self.state.current.clone() else {
            return;
        };
        match recovery {
            "replan" => self.give_current().await,
            "unstuck" => {
                if let Some(cur) = self.state.current.as_mut() {
                    cur.recovering = Some(c.ticks);
                }
                let goal = wrapped(&json!({"type": "unstuck"}));
                let _ = self.call("set_goal", json!({"goal": goal})).await;
                self.watch.reset(c.ticks);
            }
            _ => self.finish(
                "stuck",
                Some(format!("{}: {}", st.cause, st.detail)),
                &c,
                None,
            ),
        }
    }

    /// Writes the compact report of a hang (or a missed deadline) to `stuck.jsonl`.
    async fn report(&self, st: &Stuck, status: &Value, recovery: &str) {
        let Some(c) = &self.state.current else {
            return;
        };
        let inv = self.call("inventory", json!({})).await.unwrap_or_default();
        let field = |k: &str| status.get(k).cloned().unwrap_or(Value::Null);
        let line = json!({
            "at": unix(),
            "server": self.spec.label,
            "bot": self.bot(),
            "task": c.id,
            "goal": c.goal,
            "cause": st.cause,
            "detail": st.detail,
            "seconds": c.ticks / 20,
            "recovery": recovery,
            "pos": field("pos"),
            "dimension": field("dimension"),
            "health": field("health"),
            "food": field("food"),
            "time_of_day": field("time_of_day"),
            "goal_now": field("goal"),
            "plan": field("plan"),
            "activity": field("activity"),
            "reflex": field("reflex"),
            "inventory": inv.get("totals").cloned().unwrap_or(Value::Null),
            "recent": self.watch.recent(),
        });
        println!(
            "[tasks] {} hangs in {}: {} ({}), recovery: {recovery}",
            self.bot(),
            c.id,
            st.cause,
            st.detail
        );
        append(&self.spec.out.join("stuck.jsonl"), &line);
    }

    /// Ends the current task and records it (with the server's verdict on a success).
    fn finish(
        &mut self,
        result: &str,
        reason: Option<String>,
        c: &Current,
        server: Option<(String, Option<String>)>,
    ) {
        let task = catalogue::by_id(&c.id);
        let (server_check, server_detail) = server.unzip();
        let line = json!({
            "at": unix(),
            "server": self.spec.label,
            "bot": self.bot(),
            "task": c.id,
            "goal": c.goal,
            "result": result,
            "reason": reason,
            "seconds": c.ticks / 20,
            "budget": task.map(|t| t.budget / 20),
            "points": task.map(|t| t.points),
            "server_check": server_check,
            "server_detail": server_detail.flatten(),
            "wall_seconds": unix().saturating_sub(c.started),
            "deaths": c.deaths,
            "stuck": c.stuck,
            "water_seconds": c.stats.water / 20,
            "aimless_seconds": c.stats.aimless / 20,
            "walked": c.stats.walked.round(),
            "explores": c.stats.explores,
        });
        println!(
            "[tasks] {} {}: {result} after {} s{}",
            self.bot(),
            c.id,
            c.ticks / 20,
            reason.map(|r| format!(" ({r})")).unwrap_or_default()
        );
        append(&self.spec.out.join("tasks.jsonl"), &line);
        self.state.index += 1;
        self.state.last = Some(c.id.clone());
        self.state.current = None;
        self.done += 1;
        self.watch = Watch::default();
    }
}
