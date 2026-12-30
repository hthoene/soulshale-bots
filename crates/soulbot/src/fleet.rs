//! The fleet: all bots of a process behind the control [`Backend`].

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use soulbot_brain::direct::{Direct, EntityRef};
use soulbot_brain::goals::parse_spec;
use soulbot_brain::reflex::Switches;
use soulbot_control::Backend;
use tokio::sync::{Mutex, broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::bot::perceive::Perception;
use crate::bot::wait::Until;
use crate::bot::{self, BotConfig, Outcome, Query, Record, Request, Shared};
use crate::compare;

/// How long a query may wait for a bot.
const QUERY_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a direct action may take before the call gives up waiting (it keeps running).
const ACTION_TIMEOUT: Duration = Duration::from_secs(330);
/// Requests a bot may have waiting.
const QUEUE: usize = 64;

/// Defaults for spawned bots.
#[derive(Debug, Clone)]
pub struct Defaults {
    pub host: String,
    pub port: u16,
    pub view_distance: i8,
    /// Decline the servers' resource packs.
    pub decline_resource_packs: bool,
    pub reflexes: Switches,
    pub humanlike: bool,
    /// Pause between the logins of bots spawned together.
    pub stagger: Duration,
    /// Directory for each bot's goal progress (`<name>.json`), kept across restarts.
    pub state_dir: Option<PathBuf>,
}

#[derive(Debug)]
struct Handle {
    tx: mpsc::Sender<Request>,
    task: Option<JoinHandle<Outcome>>,
    ended: Option<String>,
}

/// All bots of this process.
#[derive(Debug)]
pub struct Fleet {
    pub shared: Shared,
    defaults: Defaults,
    bots: Mutex<BTreeMap<String, Handle>>,
}

/// A spec from a JSON value or a short-form string.
pub fn goal_spec(v: Option<&Value>) -> Result<Value, String> {
    match v {
        None | Some(Value::Null) => Ok(json!({"type": "idle"})),
        Some(Value::String(s)) => parse_spec(s),
        Some(v) => Ok(v.clone()),
    }
}

/// A seed from a name, so a bot keeps its seed across runs when none is given.
pub fn seed_of(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn str_arg<'a>(p: &'a Value, key: &str) -> Result<&'a str, String> {
    p.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing \"{key}\""))
}

impl Fleet {
    pub fn new(shared: Shared, defaults: Defaults) -> Arc<Self> {
        Arc::new(Self {
            shared,
            defaults,
            bots: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn defaults(&self) -> &Defaults {
        &self.defaults
    }

    /// Starts a bot task.
    pub async fn spawn(&self, cfg: BotConfig) -> Result<(), String> {
        let mut bots = self.bots.lock().await;
        if bots
            .get(&cfg.name)
            .is_some_and(|h| h.ended.is_none() && h.task.as_ref().is_some_and(|t| !t.is_finished()))
        {
            return Err(format!("a bot called {} is running", cfg.name));
        }
        if cfg.name.is_empty()
            || cfg.name.len() > 16
            || !cfg
                .name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(format!(
                "invalid player name {:?} (1-16 of a-z, 0-9, _)",
                cfg.name
            ));
        }
        let (tx, rx) = mpsc::channel(QUEUE);
        let name = cfg.name.clone();
        let task = tokio::spawn(bot::run(cfg, self.shared.clone(), rx));
        bots.insert(
            name,
            Handle {
                tx,
                task: Some(task),
                ended: None,
            },
        );
        Ok(())
    }

    /// Names of bots matching `bot` (`*`: all running).
    async fn targets(&self, bot: &str) -> Result<Vec<(String, mpsc::Sender<Request>)>, String> {
        let bots = self.bots.lock().await;
        let out: Vec<_> = bots
            .iter()
            .filter(|(n, h)| (bot == "*" || n.as_str() == bot) && h.ended.is_none())
            .map(|(n, h)| (n.clone(), h.tx.clone()))
            .collect();
        if out.is_empty() {
            return Err(format!("no running bot {bot}"));
        }
        Ok(out)
    }

    async fn one(&self, bot: &str) -> Result<mpsc::Sender<Request>, String> {
        if bot == "*" {
            return Err("name one bot".into());
        }
        Ok(self.targets(bot).await?.remove(0).1)
    }

    async fn ask<T>(
        tx: &mpsc::Sender<Request>,
        make: impl FnOnce(oneshot::Sender<T>) -> Request,
    ) -> Result<T, String> {
        Self::ask_for(tx, QUERY_TIMEOUT, make).await
    }

    async fn ask_for<T>(
        tx: &mpsc::Sender<Request>,
        timeout: Duration,
        make: impl FnOnce(oneshot::Sender<T>) -> Request,
    ) -> Result<T, String> {
        let (otx, orx) = oneshot::channel();
        tx.send(make(otx))
            .await
            .map_err(|_| "bot has ended".to_owned())?;
        tokio::time::timeout(timeout, orx)
            .await
            .map_err(|_| "bot did not answer in time".to_owned())?
            .map_err(|_| "bot has ended".to_owned())
    }

    async fn query(&self, bot: &str, q: Query) -> Result<Value, String> {
        let tx = self.one(bot).await?;
        Self::ask(&tx, |o| Request::Query(q, o)).await
    }

    /// Collects ended bots' reasons.
    async fn reap(&self) {
        let mut bots = self.bots.lock().await;
        for h in bots.values_mut() {
            if h.task.as_ref().is_some_and(JoinHandle::is_finished)
                && let Some(t) = h.task.take()
            {
                h.ended = Some(
                    t.await
                        .map_or_else(|e| format!("crashed: {e}"), |o| o.reason),
                );
            }
        }
    }

    async fn list(&self) -> Value {
        self.reap().await;
        let entries: Vec<(String, Option<String>, mpsc::Sender<Request>)> = {
            let bots = self.bots.lock().await;
            bots.iter()
                .map(|(n, h)| (n.clone(), h.ended.clone(), h.tx.clone()))
                .collect()
        };
        let mut out = Vec::with_capacity(entries.len());
        for (name, ended, tx) in entries {
            let v = match ended {
                Some(reason) => json!({"name": name, "phase": "ended", "reason": reason}),
                None => match Self::ask(&tx, |o| Request::Query(Query::Status, o)).await {
                    Ok(s) => json!({
                        "name": name,
                        "phase": s.get("phase"),
                        "goal": s.get("goal"),
                        "goal_state": s.get("goal_state"),
                        "activity": s.get("activity"),
                        "health": s.get("health"),
                        "pos": s.get("pos"),
                    }),
                    Err(e) => json!({"name": name, "phase": e}),
                },
            };
            out.push(v);
        }
        json!({"bots": out})
    }

    async fn spawn_call(&self, p: &Value) -> Result<Value, String> {
        let name = str_arg(p, "name")?;
        let count = p
            .get("count")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .clamp(1, 10_000);
        let goal = goal_spec(p.get("goal"))?;
        self.shared.goals.create(&goal)?;
        let host = p
            .get("host")
            .and_then(Value::as_str)
            .unwrap_or(&self.defaults.host)
            .to_owned();
        let port = p
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|v| u16::try_from(v).ok())
            .unwrap_or(self.defaults.port);
        let view = p
            .get("view_distance")
            .and_then(Value::as_i64)
            .and_then(|v| i8::try_from(v).ok())
            .unwrap_or(self.defaults.view_distance);
        let mut names = Vec::new();
        for i in 0..count {
            let n = if count == 1 {
                name.to_owned()
            } else {
                format!("{name}_{}", i + 1)
            };
            let seed = p
                .get("seed")
                .and_then(Value::as_u64)
                .map_or_else(|| seed_of(&n), |s| s + i);
            let record = match p.get("record").and_then(Value::as_str) {
                Some(path) if count == 1 => Record::File(PathBuf::from(path)),
                Some(dir) => Record::File(PathBuf::from(dir).join(format!("{n}.jsonl"))),
                None => Record::Off,
            };
            let delay = self.defaults.stagger * u32::try_from(i).unwrap_or(0);
            let reflexes = match p.get("reflexes") {
                None | Some(Value::Null) => self.defaults.reflexes,
                Some(spec) => self.defaults.reflexes.apply(spec)?,
            };
            self.spawn(BotConfig {
                name: n.clone(),
                host: host.clone(),
                port,
                seed,
                goal: goal.clone(),
                view_distance: view,
                decline_resource_packs: p
                    .get("decline_resource_packs")
                    .and_then(Value::as_bool)
                    .unwrap_or(self.defaults.decline_resource_packs),
                reflexes,
                humanlike: p
                    .get("humanlike")
                    .and_then(Value::as_bool)
                    .unwrap_or(self.defaults.humanlike),
                record,
                max_ticks: None,
                delay,
                setup: Vec::new(),
                progress_file: self
                    .defaults
                    .state_dir
                    .as_ref()
                    .map(|d| d.join(format!("{n}.json"))),
            })
            .await?;
            names.push(n);
        }
        Ok(json!({"spawned": names}))
    }

    async fn set_goal(&self, p: &Value) -> Result<Value, String> {
        let goal = goal_spec(p.get("goal"))?;
        let mut done = serde_json::Map::new();
        for (name, tx) in self.targets(str_arg(p, "bot")?).await? {
            let g = goal.clone();
            let r = Self::ask(&tx, |o| Request::SetGoal(g, o))
                .await
                .and_then(|r| r);
            done.insert(name, r.map_or_else(|e| json!({"error": e}), |g| json!(g)));
        }
        Ok(Value::Object(done))
    }

    async fn send(
        &self,
        p: &Value,
        make: impl Fn(String) -> Request,
        key: &str,
    ) -> Result<Value, String> {
        let text = str_arg(p, key)?;
        let mut sent = Vec::new();
        for (name, tx) in self.targets(str_arg(p, "bot")?).await? {
            tx.send(make(text.to_owned()))
                .await
                .map_err(|_| "bot has ended".to_owned())?;
            sent.push(name);
        }
        Ok(json!({"sent": sent}))
    }

    async fn stop(&self, bot: &str) -> Result<Value, String> {
        let targets = self.targets(bot).await?;
        for (_, tx) in &targets {
            let _ = tx.send(Request::Stop).await;
        }
        Ok(json!({"stopped": targets.into_iter().map(|(n, _)| n).collect::<Vec<_>>()}))
    }

    async fn memory(&self) -> Value {
        let bots = self
            .bots
            .lock()
            .await
            .values()
            .filter(|h| h.ended.is_none())
            .count();
        let rss = crate::memory::resident_bytes();
        #[allow(
            clippy::cast_precision_loss,
            reason = "a memory size rounded to 0.01 MiB"
        )]
        let mib = |b: u64| (b as f64 / 1_048_576.0 * 100.0).round() / 100.0;
        json!({
            "resident_mib": rss.map(mib),
            "bots": bots,
            "mib_per_bot": rss.filter(|_| bots > 0).map(|r| mib(r / bots as u64)),
            "shared_sections": self.shared.pool.live(),
        })
    }

    async fn look_at(&self, p: &Value) -> Result<Value, String> {
        let tx = self.one(str_arg(p, "bot")?).await?;
        if ["entity", "player", "type"]
            .iter()
            .any(|k| p.get(k).is_some())
        {
            let r = EntityRef::parse(p)?;
            let r = Self::ask(&tx, |o| Request::LookAtEntity(r, o)).await??;
            return Ok(json!(r));
        }
        let c = |k: &str| {
            p.get(k)
                .and_then(Value::as_f64)
                .ok_or_else(|| format!("missing \"{k}\""))
        };
        let target = [c("x")?, c("y")?, c("z")?];
        tx.send(Request::LookAt(target))
            .await
            .map_err(|_| "bot has ended".to_owned())?;
        Ok(json!("ok"))
    }
}

impl Fleet {
    async fn set_reflexes(&self, p: &Value) -> Result<Value, String> {
        let spec = p.get("reflexes").ok_or("missing \"reflexes\"")?;
        let mut done = serde_json::Map::new();
        for (name, tx) in self.targets(str_arg(p, "bot")?).await? {
            let s = spec.clone();
            let r = Self::ask(&tx, |o| Request::SetReflexes(s, o))
                .await
                .and_then(|r| r);
            done.insert(name, r.unwrap_or_else(|e| json!({"error": e})));
        }
        Ok(Value::Object(done))
    }

    async fn set_humanlike(&self, p: &Value) -> Result<Value, String> {
        let on = p
            .get("on")
            .and_then(Value::as_bool)
            .ok_or("missing \"on\"")?;
        let mut set = Vec::new();
        for (name, tx) in self.targets(str_arg(p, "bot")?).await? {
            tx.send(Request::SetHumanlike(on))
                .await
                .map_err(|_| "bot has ended".to_owned())?;
            set.push(name);
        }
        Ok(json!({"humanlike": on, "bots": set}))
    }

    async fn wait(&self, p: &Value, until: Until) -> Result<Value, String> {
        let tx = self.one(str_arg(p, "bot")?).await?;
        // Ticks slow down with the server: give it twice the time, plus a margin.
        let timeout = Duration::from_millis(until.timeout.saturating_mul(100)) + QUERY_TIMEOUT * 2;
        Self::ask_for(&tx, timeout, |o| Request::Wait(until, o)).await
    }

    /// Perception queries and direct actions.
    async fn bot_method(&self, method: &str, p: &Value) -> Result<Value, String> {
        if let Some(q) = Perception::parse(method, p)? {
            let tx = self.one(str_arg(p, "bot")?).await?;
            return Self::ask(&tx, |o| Request::Perceive(q, o)).await?;
        }
        if let Some(d) = Direct::parse(method, p)? {
            let wait = p.get("wait").and_then(Value::as_bool).unwrap_or(true);
            let tx = self.one(str_arg(p, "bot")?).await?;
            return Self::ask_for(&tx, ACTION_TIMEOUT, |o| Request::Direct(d, wait, o)).await?;
        }
        Err(format!("unknown method {method}"))
    }
}

impl Backend for Fleet {
    async fn call(&self, method: &str, p: Value) -> Result<Value, String> {
        let bot = || str_arg(&p, "bot");
        match method {
            "list_bots" => Ok(self.list().await),
            "spawn_bot" => self.spawn_call(&p).await,
            "set_goal" => self.set_goal(&p).await,
            "goals" => Ok(json!(
                self.shared
                    .goals
                    .list()
                    .into_iter()
                    .map(|(n, h)| json!({"type": n, "help": h}))
                    .collect::<Vec<_>>()
            )),
            "status" => match p.get("bot").and_then(Value::as_str) {
                Some(b) if b != "*" => self.query(b, Query::Status).await,
                _ => Ok(self.list().await),
            },
            "inventory" => self.query(bot()?, Query::Inventory).await,
            "where" | "look" => self.query(bot()?, Query::Where).await,
            "look_at" => self.look_at(&p).await,
            "send_chat" | "chat" => self.send(&p, Request::Chat, "message").await,
            "run_command" | "command" => self.send(&p, Request::Command, "command").await,
            "suggest" => {
                let tx = self.one(bot()?).await?;
                let text = str_arg(&p, "text")?.to_owned();
                Self::ask(&tx, |o| Request::Suggest(text, o)).await?
            }
            "read_chat" => {
                let q = Query::Chat {
                    since: p.get("since").and_then(Value::as_u64).unwrap_or(0),
                    limit: p
                        .get("limit")
                        .and_then(Value::as_u64)
                        .map_or(50, |l| usize::try_from(l).unwrap_or(50)),
                    filter: p.get("filter").and_then(Value::as_str).map(str::to_owned),
                    kinds: p
                        .get("kinds")
                        .and_then(Value::as_array)
                        .map(|k| {
                            k.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                };
                self.query(bot()?, q).await
            }
            "stop" => self.stop(bot()?).await,
            "memory" => Ok(self.memory().await),
            "run_compare" => compare::run_call(self, &p).await,
            "set_reflexes" => self.set_reflexes(&p).await,
            "set_humanlike" => self.set_humanlike(&p).await,
            "wait_ticks" => self.wait(&p, Until::parse_ticks(&p)?).await,
            "wait_until" => self.wait(&p, Until::parse(&p)?).await,
            "subscribe" => Err(
                "subscribe is a stream: use `soulbot ctl logs`, GET /events or the MCP tool".into(),
            ),
            other => self.bot_method(other, &p).await,
        }
    }

    fn subscribe(&self) -> broadcast::Receiver<Arc<Value>> {
        self.shared.log.subscribe()
    }
}
