//! Scenarios: bots put into a chosen situation (a structure or place in a dimension, gear,
//! time, weather) that play their goals there while a Soulshale server records the session,
//! so `scripts/replay/submit-recording.sh` can hand the recording to the Vanilla replay.
//!
//! A run has two sessions. In the setup session the bots join in spectator mode, find the
//! place (`/locate structure` or fixed coordinates), each looks for a dry place to stand near
//! it, gets its items and game mode, and the first bot sets time, weather and difficulty;
//! then all leave, which ends that session (it is not replayed: it holds the long teleports).
//! In the play session they join again where they stand, with what they carry, the first bot
//! marks the session `scenario:<name>` (`/soul session mark`) and runs the scenario's
//! `commands` (game commands the replay runs as well), and every bot plays its goal until it
//! ends, the bot dies or the duration is over. Only the play session is a scenario recording:
//! it starts with the bots in place, so its players' ways stay small enough to replay.
//!
//! The bots need operator rights (level 2) on the server.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Map, Value, json};
use soulbot_control::Backend as _;
use tokio::sync::broadcast;

use crate::fleet::{Fleet, goal_spec};

/// Time between two looks at the bots.
const POLL: Duration = Duration::from_secs(1);
/// Longest wait for a bot to join and play.
const JOIN_WAIT: Duration = Duration::from_secs(90);
/// Longest wait for `/locate` (it may search far).
const LOCATE_WAIT: Duration = Duration::from_secs(120);
/// Longest wait for the chunks around a teleport target.
const CHUNK_WAIT: Duration = Duration::from_secs(60);
/// Pause after the setup session so the server ends it before the bots come back.
const SESSION_GAP: Duration = Duration::from_secs(8);
/// Pause between two setup commands of one bot (commands are rate limited like chat).
const COMMAND_GAP: Duration = Duration::from_millis(300);

/// One scenario file (TOML).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    /// Id: `[a-z0-9_]`, used in the session mark.
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// `overworld`, `the_nether` or `the_end`.
    #[serde(default = "overworld")]
    pub dimension: String,
    /// A structure `/locate structure` finds from the world spawn, e.g. `ancient_city`.
    #[serde(default)]
    pub structure: Option<String>,
    /// Fixed coordinates instead of a structure.
    #[serde(default)]
    pub at: Option<[i32; 3]>,
    /// The height to look for a place around (locate tells none for structures).
    #[serde(default)]
    pub y: Option<i32>,
    /// Blocks sideways from the target (from the found structure) the bots stand.
    #[serde(default)]
    pub offset: [i32; 2],
    /// Sideways radius of the search for a dry place to stand.
    #[serde(default = "radius")]
    pub radius: i32,
    /// Bots may stand under water (a place at the sea floor).
    #[serde(default)]
    pub water: bool,
    /// Blocks between two bots along x.
    #[serde(default = "spread")]
    pub spread: i32,
    #[serde(default = "one")]
    pub bots: u32,
    #[serde(default = "survival")]
    pub game_mode: String,
    /// `/time set` value.
    #[serde(default)]
    pub time: Option<i64>,
    /// `clear`, `rain` or `thunder`.
    #[serde(default)]
    pub weather: Option<String>,
    #[serde(default)]
    pub difficulty: Option<String>,
    /// Ticks the play session lasts at most.
    pub duration: u64,
    /// `item [count]` each bot gets.
    #[serde(default)]
    pub items: Vec<String>,
    /// Armour each bot wears (`iron_helmet`, `elytra`, …).
    #[serde(default)]
    pub armour: Vec<String>,
    /// Goal specs (short form or table); bot `i` gets `goals[i % len]`.
    pub goals: Vec<Value>,
    /// Commands the first bot runs at the end of the setup session (not replayed).
    #[serde(default)]
    pub setup: Vec<String>,
    /// Game commands the first bot runs at the start of the play session (replayed too).
    #[serde(default)]
    pub commands: Vec<String>,
}

fn overworld() -> String {
    "overworld".into()
}
fn radius() -> i32 {
    12
}
fn spread() -> i32 {
    4
}
fn one() -> u32 {
    1
}
fn survival() -> String {
    "survival".into()
}

impl Scenario {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let s: Self = toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        s.check().map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(s)
    }

    fn check(&self) -> Result<(), String> {
        let id_ok = |t: &str| {
            !t.is_empty()
                && t.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        };
        if !id_ok(&self.name) {
            return Err("name must be [a-z0-9_]".into());
        }
        if !matches!(
            self.dimension.as_str(),
            "overworld" | "the_nether" | "the_end"
        ) {
            return Err(format!("unknown dimension {}", self.dimension));
        }
        if self.structure.is_none() == self.at.is_none() {
            return Err("give either structure or at".into());
        }
        if self.goals.is_empty() || !(1..=8).contains(&self.bots) {
            return Err("needs goals and 1..=8 bots".into());
        }
        let registry = soulbot_brain::GoalRegistry::default();
        for g in &self.goals {
            registry.create(&goal_spec(Some(g))?)?;
        }
        Ok(())
    }

    fn goal(&self, i: usize) -> Result<Value, String> {
        goal_spec(self.goals.get(i % self.goals.len()))
    }

    /// `execute in <dimension> run <command>`.
    fn in_dim(&self, command: &str) -> String {
        format!("execute in minecraft:{} run {command}", self.dimension)
    }
}

/// What `soulbot scenario` runs.
#[derive(Debug, Clone)]
pub struct ScenarioSpec {
    pub files: Vec<PathBuf>,
    /// Bot names: `<prefix>1`, `<prefix>2`, …
    pub prefix: String,
    /// Seed of the run (bot `i` gets seed + i).
    pub seed: u64,
    /// Append one JSON line per run here.
    pub out: Option<PathBuf>,
    /// Append the bots' decisions, notes and deaths during play here.
    pub log: Option<PathBuf>,
}

/// Runs every scenario of `spec` once, one after the other.
pub async fn run(fleet: &Arc<Fleet>, spec: &ScenarioSpec) -> Result<(), String> {
    let scenarios = spec
        .files
        .iter()
        .map(|f| Scenario::load(f))
        .collect::<Result<Vec<_>, _>>()?;
    for (k, sc) in scenarios.iter().enumerate() {
        let seed = spec.seed.wrapping_add(1000 * k as u64);
        let mut r = Run::new(fleet, sc, &spec.prefix, seed);
        r.log.clone_from(&spec.log);
        let result = r.play().await;
        r.leave().await;
        println!("{result}");
        if let Some(out) = &spec.out {
            append(out, &result);
        }
    }
    Ok(())
}

fn append(path: &Path, line: &Value) {
    use std::io::Write as _;
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| writeln!(f, "{line}"));
    if let Err(e) = written {
        eprintln!("[scenario] {}: {e}", path.display());
    }
}

fn unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The armour slot of an item (`item replace entity @s armor.<slot>`).
fn armour_slot(item: &str) -> Result<&'static str, String> {
    let item = item.trim_start_matches("minecraft:");
    Ok(
        if item.ends_with("_helmet") || item.ends_with("_head") || item == "carved_pumpkin" {
            "head"
        } else if item.ends_with("_chestplate") || item == "elytra" {
            "chest"
        } else if item.ends_with("_leggings") {
            "legs"
        } else if item.ends_with("_boots") {
            "feet"
        } else {
            return Err(format!("{item} is no armour"));
        },
    )
}

/// The first `[x, y, z]` of a `/locate` answer (`~` for a height it does not tell).
fn located(text: &str) -> Option<(i32, Option<i32>, i32)> {
    let inner = text.split_once('[')?.1.split_once(']')?.0;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    let [x, y, z] = parts.as_slice() else {
        return None;
    };
    Some((x.parse().ok()?, y.parse().ok(), z.parse().ok()?))
}

/// Why a bot does not start the play session where the setup put it: dead (it died during
/// the setup) or in another dimension (it respawned at the world spawn).
fn misplaced(status: &Value, dimension: &str) -> Option<String> {
    if status.get("dead").and_then(Value::as_bool) == Some(true)
        || status
            .get("health")
            .and_then(Value::as_f64)
            .is_some_and(|h| h <= 0.0)
    {
        return Some("dead at the start of the play session".to_owned());
    }
    let dim = status.get("dimension").and_then(Value::as_str)?;
    (dim.trim_start_matches("minecraft:") != dimension)
        .then(|| format!("in {dim} at the start of the play session, not in {dimension}"))
}

/// Per bot: how its goal ended.
#[derive(Debug, Default, Clone)]
struct Outcome {
    result: Option<(&'static str, Option<String>)>,
    deaths: u32,
}

struct Run<'a> {
    fleet: &'a Arc<Fleet>,
    sc: &'a Scenario,
    names: Vec<String>,
    seed: u64,
    rx: broadcast::Receiver<Arc<Value>>,
    /// See [`ScenarioSpec::log`].
    log: Option<PathBuf>,
}

impl<'a> Run<'a> {
    fn new(fleet: &'a Arc<Fleet>, sc: &'a Scenario, prefix: &str, seed: u64) -> Self {
        Self {
            fleet,
            sc,
            names: (1..=sc.bots).map(|i| format!("{prefix}{i}")).collect(),
            seed,
            rx: fleet.subscribe(),
            log: None,
        }
    }

    async fn call(&self, method: &str, bot: &str, mut p: Value) -> Result<Value, String> {
        p["bot"] = json!(bot);
        self.fleet.call(method, p).await
    }

    async fn command(&self, bot: &str, command: &str) -> Result<(), String> {
        self.call("command", bot, json!({"command": command}))
            .await?;
        tokio::time::sleep(COMMAND_GAP).await;
        Ok(())
    }

    async fn status(&self, bot: &str) -> Option<Value> {
        self.call("status", bot, json!({})).await.ok()
    }

    /// Spawns the bots and waits until all of them play.
    async fn join(&self, setup: bool) -> Result<(), String> {
        for (i, name) in self.names.iter().enumerate() {
            let mut p = json!({
                "name": name,
                "seed": self.seed.wrapping_add(i as u64),
                "goal": if setup { json!({"type": "idle"}) } else { self.sc.goal(i)? },
            });
            if setup {
                // Nothing may move, eat, pick or select a slot before the play session; a
                // bot that died in the last scenario (or is reset) only respawns.
                p["reflexes"] = json!(["respawn"]);
                p["humanlike"] = json!(false);
            }
            self.fleet.call("spawn_bot", p).await?;
        }
        let start = Instant::now();
        for name in &self.names {
            loop {
                let s = self.status(name).await;
                if s.as_ref()
                    .and_then(|s| s.get("phase"))
                    .and_then(Value::as_str)
                    == Some("playing")
                {
                    break;
                }
                if start.elapsed() > JOIN_WAIT {
                    return Err(format!("{name} did not get into play"));
                }
                tokio::time::sleep(POLL).await;
            }
        }
        Ok(())
    }

    /// Stops the bots and waits until they are gone.
    async fn leave(&self) {
        for name in &self.names {
            let _ = self.fleet.call("stop", json!({"bot": name})).await;
        }
        let start = Instant::now();
        while start.elapsed() < JOIN_WAIT {
            let list = self
                .fleet
                .call("list_bots", json!({}))
                .await
                .unwrap_or_default();
            let left = list.get("bots").and_then(Value::as_array).is_none_or(|b| {
                !b.iter().any(|e| {
                    e.get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|n| self.names.iter().any(|m| m == n))
                        && e.get("phase").and_then(Value::as_str) != Some("ended")
                })
            });
            if left {
                break;
            }
            tokio::time::sleep(POLL).await;
        }
        // The fleet forgets ended bots on its next look; a new spawn with the name waits.
        tokio::time::sleep(Duration::from_secs(2)).await;
    }

    /// Setup and play; the result line.
    async fn play(&mut self) -> Value {
        let started = unix();
        let mut line = json!({
            "scenario": self.sc.name,
            "dimension": self.sc.dimension,
            // Session recording covers every dimension: each play session is replayed.
            "replay": true,
            "seed": self.seed,
            "started": started,
            "bots": self.names,
        });
        let target = match self.setup().await {
            Ok(t) => t,
            Err(e) => {
                line["result"] = json!("setup_failed");
                line["reason"] = json!(e);
                return line;
            }
        };
        line["target"] = json!(target);
        self.leave().await;
        tokio::time::sleep(SESSION_GAP).await;
        if let Err(e) = self.join(false).await {
            line["result"] = json!("setup_failed");
            line["reason"] = json!(e);
            return line;
        }
        let lead = self.names[0].clone();
        let mark = format!("soul session mark scenario:{}", self.sc.name);
        let mut errors = Vec::new();
        if let Err(e) = self.command(&lead, &mark).await {
            errors.push(e);
        }
        for c in &self.sc.commands {
            if let Err(e) = self.command(&lead, c).await {
                errors.push(e);
            }
        }
        let (ticks, bots) = self.watch().await;
        line["ticks"] = json!(ticks);
        line["bots"] = Value::Array(bots);
        line["ended"] = json!(unix());
        if !errors.is_empty() {
            line["errors"] = json!(errors);
        }
        line
    }

    /// The setup session: the place, each bot in it with its items and game mode, the world's
    /// time, weather and difficulty. The target the bots stand around.
    async fn setup(&self) -> Result<[i32; 3], String> {
        self.join(true).await?;
        let sc = self.sc;
        let lead = &self.names[0];
        for name in &self.names {
            self.fresh(name).await?;
            self.command(name, "gamemode spectator").await?;
        }
        let s = self.status(lead).await.unwrap_or_default();
        let mode = s.get("game_mode").map(Value::to_string).unwrap_or_default();
        if !(mode.contains("spectator") || mode == "3") {
            return Err(format!(
                "{lead} is in game mode {mode} after /gamemode spectator: no operator rights?"
            ));
        }
        let [x, y, z] = self.target().await?;
        let n = i32::try_from(self.names.len()).unwrap_or(1);
        for (i, name) in self.names.iter().enumerate() {
            let i = i32::try_from(i).unwrap_or(0);
            let bx = x + sc.spread * (2 * i - (n - 1)) / 2;
            self.command(name, &sc.in_dim(&format!("tp @s {bx} {y} {z}")))
                .await?;
            let [px, py, pz] = self.stand(name, [bx, y, z]).await?;
            self.command(
                name,
                &sc.in_dim(&format!(
                    "tp @s {} {py} {}",
                    crate::centre(px),
                    crate::centre(pz)
                )),
            )
            .await?;
            self.outfit(name).await?;
        }
        if let Some(t) = sc.time {
            self.command(lead, &format!("time set {t}")).await?;
        }
        if let Some(w) = &sc.weather {
            self.command(lead, &format!("weather {w}")).await?;
        }
        if let Some(d) = &sc.difficulty {
            self.command(lead, &format!("difficulty {d}")).await?;
        }
        for c in &sc.setup {
            self.command(lead, c).await?;
        }
        // The game mode last: until here every bot waits as a spectator (out of reach of the
        // mobs around, which a bot in survival would have to fight before the play starts).
        for name in &self.names {
            self.command(name, &format!("gamemode {}", sc.game_mode))
                .await?;
        }
        // Let the server apply the last commands before the bots leave.
        tokio::time::sleep(Duration::from_secs(2)).await;
        Ok([x, y, z])
    }

    /// A fresh player like one who joins for the first time (full health, food 20 with the
    /// saturation of a new player, no effects, no experience; the recording keeps only
    /// position, game mode, food and items): an empty inventory and a respawn.
    async fn fresh(&self, name: &str) -> Result<(), String> {
        self.command(name, "gamemode survival").await?;
        self.command(name, "clear @s").await?;
        let mut rx = self.fleet.subscribe();
        self.command(name, "kill @s").await?;
        let start = Instant::now();
        let mut died = false;
        let mut retried = false;
        while start.elapsed() < JOIN_WAIT {
            tokio::time::sleep(POLL).await;
            loop {
                match rx.try_recv() {
                    Ok(e) => {
                        died |= e.get("kind").and_then(Value::as_str) == Some("death")
                            && e.get("bot").and_then(Value::as_str) == Some(name);
                    }
                    Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
            let s = self.status(name).await.unwrap_or_default();
            let dead = s.get("dead").and_then(Value::as_bool).unwrap_or(false);
            died |= dead;
            let health = s.get("health").and_then(Value::as_f64).unwrap_or(0.0);
            if died && !dead && health >= 20.0 {
                return Ok(());
            }
            if !died && start.elapsed() > Duration::from_secs(20) {
                return Err(format!("{name} did not die on /kill: no operator rights?"));
            }
            if !died && start.elapsed() > Duration::from_secs(8) && !retried {
                // Just respawned or the command went missing: once more.
                retried = true;
                self.command(name, "kill @s").await?;
            }
        }
        Err(format!("{name} did not respawn"))
    }

    /// Items, armour and no effects (the game mode comes at the end of the setup).
    async fn outfit(&self, name: &str) -> Result<(), String> {
        self.command(name, "clear @s").await?;
        for item in &self.sc.items {
            let mut parts = item.split_whitespace();
            let id = parts.next().ok_or("empty item")?;
            let count = parts.next().unwrap_or("1");
            self.command(name, &format!("give @s {id} {count}")).await?;
        }
        for a in &self.sc.armour {
            let slot = armour_slot(a)?;
            self.command(
                name,
                &format!("item replace entity @s armor.{slot} with {a}"),
            )
            .await?;
        }
        self.command(name, "effect clear @s").await?;
        // The play session starts with the first hotbar slot in hand, as the recording assumes.
        self.call("select_slot", name, json!({"slot": 0})).await?;
        Ok(())
    }

    /// The scenario's target: fixed, or found with `/locate structure` by the first bot.
    async fn target(&self) -> Result<[i32; 3], String> {
        let sc = self.sc;
        if let Some(at) = sc.at {
            return Ok(at);
        }
        let structure = sc.structure.as_deref().unwrap_or_default();
        let lead = &self.names[0];
        let last = self
            .call("read_chat", lead, json!({"limit": 1}))
            .await?
            .get("last_seq")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        self.command(lead, &sc.in_dim(&format!("locate structure {structure}")))
            .await?;
        let start = Instant::now();
        while start.elapsed() < LOCATE_WAIT {
            let chat = self
                .call("read_chat", lead, json!({"since": last, "limit": 20}))
                .await?;
            let lines = chat.get("lines").and_then(Value::as_array).cloned();
            for l in lines.unwrap_or_default() {
                let text = l.get("text").and_then(Value::as_str).unwrap_or_default();
                if let Some((x, y, z)) = located(text) {
                    let y = sc.y.or(y).unwrap_or(64);
                    return Ok([x + sc.offset[0], y, z + sc.offset[1]]);
                }
                let lower = text.to_lowercase();
                if lower.contains("could not find") || lower.contains("unknown") {
                    return Err(format!("locate {structure}: {text}"));
                }
            }
            tokio::time::sleep(POLL).await;
        }
        Err(format!("locate {structure}: no answer"))
    }

    /// Waits for the chunks around `at` and finds a dry place to stand there: the same place
    /// twice in a row (chunks that are still coming in can make a wall look like air).
    async fn stand(&self, name: &str, [x, y, z]: [i32; 3]) -> Result<[i32; 3], String> {
        let start = Instant::now();
        let mut last = Value::Null;
        let mut before: Option<[i32; 3]> = None;
        while start.elapsed() < CHUNK_WAIT {
            tokio::time::sleep(Duration::from_secs(2)).await;
            last = self
                .call("stand", name, json!({"x": x, "y": y, "z": z, "radius": self.sc.radius, "water": self.sc.water}))
                .await?;
            if let Some(p) = last.get("pos").and_then(Value::as_array) {
                let c = |i: usize| {
                    p.get(i)
                        .and_then(Value::as_i64)
                        .and_then(|v| i32::try_from(v).ok())
                        .unwrap_or(0)
                };
                let pos = [c(0), c(1), c(2)];
                if before == Some(pos) {
                    return Ok(pos);
                }
                before = Some(pos);
            }
        }
        Err(format!("no place to stand around {x} {y} {z}: {last}"))
    }

    /// Plays until every goal ended, the duration is over or the server stops answering:
    /// the ticks played and each bot's result.
    async fn watch(&mut self) -> (u64, Vec<Value>) {
        // Only deaths from now on: the setup's own respawns are no result.
        self.rx = self.fleet.subscribe();
        let mut outcomes = vec![Outcome::default(); self.names.len()];
        for (o, name) in outcomes.iter_mut().zip(&self.names) {
            let s = self.status(name).await.unwrap_or_default();
            if let Some(why) = misplaced(&s, &self.sc.dimension) {
                o.result = Some(("setup_failed", Some(why)));
                let _ = self.fleet.call("stop", json!({"bot": name})).await;
            }
        }
        let lead = self.names[0].clone();
        let first_tick = self
            .status(&lead)
            .await
            .and_then(|s| s.get("tick").and_then(Value::as_u64))
            .unwrap_or(0);
        let mut ticks = 0;
        let wall = Instant::now();
        // A slow server gets three times the duration in real time, then the run ends.
        let wall_limit = Duration::from_millis(self.sc.duration.saturating_mul(150)) + JOIN_WAIT;
        loop {
            tokio::time::sleep(POLL).await;
            // A dead bot leaves: it would respawn far away at the world spawn, and the
            // recording keeps it where it died.
            for name in self.drain(&mut outcomes) {
                let _ = self.fleet.call("stop", json!({"bot": name})).await;
            }
            let mut statuses = Vec::new();
            for name in &self.names {
                statuses.push(self.status(name).await);
            }
            self.trace(&statuses, ticks);
            if let Some(t) = statuses[0]
                .as_ref()
                .and_then(|s| s.get("tick"))
                .and_then(Value::as_u64)
            {
                ticks = t.saturating_sub(first_tick);
            }
            for (o, s) in outcomes.iter_mut().zip(&statuses) {
                if o.result.is_some() {
                    continue;
                }
                let state = s.as_ref().and_then(|s| s.get("goal_state"));
                o.result = match state {
                    Some(Value::Object(m)) if m.contains_key("done") => Some(("done", None)),
                    Some(Value::Object(m)) if m.contains_key("failed") => Some((
                        "failed",
                        m.get("reason").and_then(Value::as_str).map(str::to_owned),
                    )),
                    _ if s.is_none() => Some(("gone", None)),
                    _ => None,
                };
            }
            if outcomes.iter().all(|o| o.result.is_some())
                || ticks >= self.sc.duration
                || wall.elapsed() > wall_limit
            {
                break;
            }
        }
        let mut bots = Vec::new();
        for (name, o) in self.names.iter().zip(&outcomes) {
            bots.push(self.bot_result(name, o).await);
        }
        (ticks, bots)
    }

    /// One line per playing bot every two seconds in the log: where it is, how it fares and
    /// what it does (the play session's timeline next to its decisions).
    fn trace(&self, statuses: &[Option<Value>], ticks: u64) {
        let Some(path) = &self.log else {
            return;
        };
        if ticks % 40 >= 20 {
            return;
        }
        for (name, s) in self.names.iter().zip(statuses) {
            let Some(s) = s else {
                continue;
            };
            let field = |k: &str| s.get(k).cloned().unwrap_or(Value::Null);
            append(
                path,
                &json!({
                    "bot": name, "kind": "trace", "scenario": self.sc.name, "tick": ticks,
                    "pos": field("pos"), "health": field("health"), "food": field("food"),
                    "air": field("air"), "reflex": field("reflex"), "activity": field("activity"),
                }),
            );
        }
    }

    /// A bot's result with what the runner reads of it at the end.
    async fn bot_result(&self, name: &str, o: &Outcome) -> Value {
        let (result, reason) = o.result.clone().unwrap_or(("timeout", None));
        let status = self.status(name).await.unwrap_or_default();
        let inv = self
            .call("inventory", name, json!({}))
            .await
            .unwrap_or_default();
        let totals = inv
            .get("totals")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(Map::new);
        json!({
            "bot": name,
            "goal": status.get("goal"),
            "result": result,
            "reason": reason,
            "deaths": o.deaths,
            "health": status.get("health"),
            "pos": status.get("pos"),
            "dimension": status.get("dimension"),
            "items": totals,
        })
    }

    /// Deaths from the log: the bots that died since the last look. Their decisions, notes
    /// and deaths go to the scenario log meanwhile.
    fn drain(&mut self, outcomes: &mut [Outcome]) -> Vec<String> {
        let mut died = Vec::new();
        let mut lines = Vec::new();
        loop {
            let e = match self.rx.try_recv() {
                Ok(e) => e,
                Err(broadcast::error::TryRecvError::Lagged(_)) => continue,
                Err(_) => break,
            };
            let kind = e.get("kind").and_then(Value::as_str);
            let bot = e.get("bot").and_then(Value::as_str).unwrap_or_default();
            let ours = self.names.iter().any(|n| n == bot);
            if ours && matches!(kind, Some("decision" | "note" | "death")) {
                let mut l = (*e).clone();
                l["scenario"] = json!(self.sc.name);
                lines.push(l);
            }
            if kind != Some("death") {
                continue;
            }
            if let Some(i) = self.names.iter().position(|n| n == bot) {
                outcomes[i].deaths += 1;
                let text = e.get("text").and_then(Value::as_str).map(str::to_owned);
                outcomes[i].result.get_or_insert(("died", text));
                died.push(bot.to_owned());
            }
        }
        if let Some(path) = &self.log {
            for l in &lines {
                append(path, l);
            }
        }
        died
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locate_answers_parse() {
        assert_eq!(
            located("The nearest minecraft:ancient_city is at [-1520, ~, 864] (1800 blocks away)"),
            Some((-1520, None, 864))
        );
        assert_eq!(located("at [1, 2, 3]"), Some((1, Some(2), 3)));
        assert_eq!(located("nothing"), None);
    }

    #[test]
    fn a_bot_out_of_place_does_not_play() {
        let ok = json!({"dead": false, "health": 20.0, "dimension": "minecraft:the_end"});
        assert_eq!(misplaced(&ok, "the_end"), None);
        assert!(misplaced(&ok, "overworld").is_some());
        assert!(
            misplaced(
                &json!({"dead": true, "dimension": "minecraft:the_end"}),
                "the_end"
            )
            .is_some()
        );
    }

    #[test]
    fn catalogue_loads() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scenarios");
        let mut n = 0;
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.path().extension().is_some_and(|x| x == "toml") {
                let s = Scenario::load(&e.path());
                assert!(s.is_ok(), "{s:?}");
                n += 1;
            }
        }
        assert!(n >= 10);
    }
}
