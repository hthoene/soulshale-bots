//! Arena test: how well a bot fights mobs. For each gear tier and mob, a fresh bot (fixed
//! seed per run) stands on a walled platform high in the sky at night, the mob is summoned
//! eight blocks away and the bot fights it (goal `kill`, the group with its reflexes alone).
//! Each run records whether the bot survived, the ticks until the last mob died and the
//! damage it took. The bot needs operator rights for the setup commands.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use soulbot_control::Backend;

use crate::fleet::Fleet;

mod night;

/// Height of the arena floor.
const FLOOR_Y: i32 = 200;
/// Half the inner width of the arena.
const HALF: i32 = 11;
/// Height of the barrier roof above the floor (room to pillar up).
const ROOF: i32 = 8;
/// Ticks between two looks at the fight.
const STEP: u64 = 5;

/// What to run.
#[derive(Debug, Clone)]
pub struct ArenaSpec {
    pub name: String,
    pub gear: Vec<String>,
    pub mobs: Vec<String>,
    pub runs: u64,
    pub seed: u64,
    /// Ticks a fight may take.
    pub timeout: u64,
    /// Keep each fight's per-tick record here (`<gear>-<mob>-<seed>.jsonl`).
    pub record: Option<std::path::PathBuf>,
    /// The night test instead of the mob fights.
    pub night: bool,
    /// Reflex switch spec for the bot (default: all on).
    pub reflexes: Option<String>,
}

/// The gear tiers: items given to the inventory (the bot equips armour and the shield itself).
pub const GEAR: &[(&str, &[&str])] = &[
    ("none", &[]),
    ("stone", &["stone_sword", "bread 8"]),
    (
        "iron",
        &[
            "iron_sword",
            "iron_axe",
            "shield",
            "bow",
            "arrow 32",
            "iron_helmet",
            "iron_chestplate",
            "iron_leggings",
            "iron_boots",
            "bread 8",
            "cobblestone 32",
        ],
    ),
];

/// The mob scenarios: name and the summons (entity, offset x, offset z, NBT).
/// A summon: entity, offset x, offset z, NBT.
pub type Summon = (&'static str, i32, i32, &'static str);

pub const MOBS: &[(&str, &[Summon])] = &[
    ("zombie", &[("zombie", 0, 8, "")]),
    ("skeleton", &[("skeleton", 0, 8, BOW)]),
    ("spider", &[("spider", 0, 8, "")]),
    ("creeper", &[("creeper", 0, 8, "")]),
    ("enderman", &[("enderman", 0, 8, "")]),
    ("drowned", &[("drowned", 0, 8, "")]),
    ("witch", &[("witch", 0, 8, "")]),
    ("pillager", &[("pillager", 0, 8, CROSSBOW)]),
    ("slime", &[("slime", 0, 8, "Size:1")]),
    // Over the void beyond the platform's edge, out of reach on foot.
    ("blaze", &[("blaze", 0, 9, "")]),
    (
        "group",
        &[
            ("zombie", -6, 7, ""),
            ("zombie", 6, 7, ""),
            ("zombie", 0, -9, ""),
            ("skeleton", 9, -6, BOW),
            ("skeleton", -9, -6, BOW),
            ("spider", -9, 0, ""),
            ("creeper", 9, 2, ""),
        ],
    ),
];

const BOW: &str = "equipment:{mainhand:{id:\"minecraft:bow\",count:1}}";
const CROSSBOW: &str = "equipment:{mainhand:{id:\"minecraft:crossbow\",count:1}}";

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Won,
    Died,
    Timeout,
}

/// One run's result.
#[derive(Debug, Clone)]
struct Run {
    gear: String,
    mob: String,
    run: u64,
    seed: u64,
    end: End,
    ticks: u64,
    damage: f64,
    /// The server's judgement of the bot's hits (the status `hits`).
    hits: Value,
}

impl Run {
    fn json(&self) -> Value {
        json!({
            "gear": self.gear,
            "mob": self.mob,
            "run": self.run,
            "seed": self.seed,
            "end": format!("{:?}", self.end).to_lowercase(),
            "ticks": self.ticks,
            "damage": self.damage,
            "hits": self.hits,
        })
    }
}

/// Runs every scenario and prints one JSON line per run, then a summary table.
pub async fn run(fleet: &Arc<Fleet>, spec: &ArenaSpec) -> Result<Value, String> {
    for g in &spec.gear {
        if !GEAR.iter().any(|(n, _)| n == g) {
            return Err(format!("unknown gear {g} (none, stone, iron)"));
        }
    }
    for m in &spec.mobs {
        if !MOBS.iter().any(|(n, _)| n == m) {
            return Err(format!("unknown mob scenario {m}"));
        }
    }
    // The bot's log (notes, deaths, chat) goes to stderr, for looking into a fight.
    let mut log = fleet.subscribe();
    tokio::spawn(async move {
        loop {
            match log.recv().await {
                Ok(e) => eprintln!("{e}"),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    if spec.night {
        return night::run(fleet, spec).await;
    }
    let mut center = None;
    let mut runs = Vec::new();
    for gear in &spec.gear {
        for mob in &spec.mobs {
            for i in 0..spec.runs {
                let seed = spec.seed + i;
                let r = one(fleet, spec, gear, mob, seed, &mut center).await?;
                let r = Run {
                    gear: gear.clone(),
                    mob: mob.clone(),
                    run: i,
                    seed,
                    end: r.0,
                    ticks: r.1,
                    damage: r.2,
                    hits: r.3,
                };
                println!("{}", r.json());
                runs.push(r);
            }
        }
    }
    Ok(summary(&runs))
}

/// One fight: spawn, set up, fight, stop. Returns (end, ticks, damage, hits).
async fn one(
    fleet: &Arc<Fleet>,
    spec: &ArenaSpec,
    gear: &str,
    mob: &str,
    seed: u64,
    center: &mut Option<(i32, i32)>,
) -> Result<(End, u64, f64, Value), String> {
    let bot = spec.name.as_str();
    let goal = if mob == "group" {
        json!({"type": "idle"})
    } else {
        json!({"type": "kill", "entity": mob, "count": 1})
    };
    let mut params = json!({"name": bot, "seed": seed, "goal": {"type": "idle"}});
    if let Some(r) = &spec.reflexes {
        params["reflexes"] = json!(r);
    }
    if let Some(dir) = &spec.record {
        let file = dir.join(format!("{gear}-{mob}-{seed}.jsonl"));
        params["record"] = json!(file.to_string_lossy());
    }
    fleet.call("spawn_bot", params).await?;
    let result = async {
        let status = ready(fleet, bot).await?;
        let (cx, cz) = *center.get_or_insert_with(|| {
            let p = status.get("pos").and_then(Value::as_array);
            let c = |i: usize| {
                p.and_then(|p| p.get(i))
                    .and_then(Value::as_f64)
                    .map_or(0, |v| v.floor() as i32)
            };
            (c(0), c(2))
        });
        setup(fleet, bot, gear, mob, cx, cz).await?;
        fleet
            .call("set_goal", json!({"bot": bot, "goal": goal}))
            .await?;
        let (end, ticks, damage) = watch(fleet, bot, mob, spec.timeout).await?;
        let status = fleet.call("status", json!({"bot": bot})).await?;
        let hits = status.get("hits").cloned().unwrap_or(Value::Null);
        Ok((end, ticks, damage, hits))
    }
    .await;
    let _ = fleet.call("stop", json!({"bot": bot})).await;
    gone(fleet, bot).await;
    result
}

/// Waits until the bot plays and is alive; its status.
async fn ready(fleet: &Arc<Fleet>, bot: &str) -> Result<Value, String> {
    let alive = |s: &Value| {
        s.get("phase").and_then(Value::as_str) == Some("playing")
            && s.get("dead").and_then(Value::as_bool) == Some(false)
    };
    for _ in 0..300 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Ok(s) = fleet.call("status", json!({"bot": bot})).await
            && alive(&s)
        {
            // A bot that died in the last run learns so a moment after joining and
            // respawns: still alive a second and a half later counts.
            ticks(fleet, bot, 30).await?;
            let s = fleet.call("status", json!({"bot": bot})).await?;
            if alive(&s) {
                return Ok(s);
            }
        }
    }
    Err(format!("{bot} did not join"))
}

/// Waits until the bot's task has ended, so the name is free again.
async fn gone(fleet: &Arc<Fleet>, bot: &str) {
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let list = fleet.call("list_bots", json!({})).await.unwrap_or_default();
        let running = list.get("bots").and_then(Value::as_array).is_some_and(|b| {
            b.iter().any(|e| {
                e.get("name").and_then(Value::as_str) == Some(bot)
                    && e.get("phase").and_then(Value::as_str) != Some("ended")
            })
        });
        if !running {
            break;
        }
    }
    // Let the server see the old connection close.
    tokio::time::sleep(Duration::from_millis(500)).await;
}

async fn command(fleet: &Arc<Fleet>, bot: &str, c: &str) -> Result<(), String> {
    fleet
        .call("run_command", json!({"bot": bot, "command": c}))
        .await
        .map(drop)
}

async fn ticks(fleet: &Arc<Fleet>, bot: &str, t: u64) -> Result<(), String> {
    fleet
        .call("wait_ticks", json!({"bot": bot, "ticks": t}))
        .await
        .map(drop)
}

/// Builds the arena, resets the bot and gives it the gear, then summons the mobs.
async fn setup(
    fleet: &Arc<Fleet>,
    bot: &str,
    gear: &str,
    mob: &str,
    cx: i32,
    cz: i32,
) -> Result<(), String> {
    let (y, h) = (FLOOR_Y, HALF);
    // The bot is at the arena or near the world spawn it was built over, so its chunks
    // are loaded: build first, then teleport onto it.
    let mut cmds = vec![
        "gamemode survival".to_owned(),
        "gamerule spawn_mobs false".to_owned(),
        "gamerule advance_time false".to_owned(),
        "gamerule mob_griefing false".to_owned(),
        "time set 18000".to_owned(),
        "weather clear".to_owned(),
        format!(
            "fill {} {y} {} {} {} {} barrier hollow",
            cx - h - 1,
            cz - h - 1,
            cx + h + 1,
            y + ROOF,
            cz + h + 1
        ),
        format!(
            "fill {} {y} {} {} {y} {} stone",
            cx - h,
            cz - h,
            cx + h,
            cz + h
        ),
        format!("tp @s {cx}.5 {} {cz}.5 0 0", y + 1),
        "kill @e[type=!player,distance=..48]".to_owned(),
        "clear @s".to_owned(),
        "effect clear @s".to_owned(),
        "effect give @s instant_health 1 10 true".to_owned(),
        "effect give @s saturation 1 20 true".to_owned(),
    ];
    if mob == "blaze" {
        // The far part of the floor is void (the blaze hovers there), and a short wall
        // stands near the bot (cover).
        cmds.insert(
            8,
            format!(
                "fill {} {y} {} {} {y} {} air",
                cx - h,
                cz + 4,
                cx + h,
                cz + h
            ),
        );
        cmds.insert(
            9,
            format!(
                "fill {} {} {} {} {} {} stone",
                cx - 2,
                y + 1,
                cz - 3,
                cx + 2,
                y + 2,
                cz - 3
            ),
        );
    }
    let items = GEAR
        .iter()
        .find(|(n, _)| *n == gear)
        .map_or(&[][..], |g| g.1);
    for i in items {
        cmds.push(format!("give @s {i}"));
    }
    for c in &cmds {
        command(fleet, bot, c).await?;
    }
    ticks(fleet, bot, 40).await?;
    let summons = MOBS
        .iter()
        .find(|(n, _)| *n == mob)
        .map_or(&[][..], |m| m.1);
    for (kind, dx, dz, nbt) in summons {
        // Any NBT skips the random spawn equipment, so every run meets the same mob.
        let nbt = if nbt.is_empty() {
            "PersistenceRequired:1b".to_owned()
        } else {
            format!("PersistenceRequired:1b,{nbt}")
        };
        command(
            fleet,
            bot,
            &format!(
                "summon {kind} {}.5 {} {}.5 {{{nbt}}}",
                cx + dx,
                y + 1,
                cz + dz
            ),
        )
        .await?;
    }
    ticks(fleet, bot, 5).await
}

/// Follows the fight until the mobs are dead, the bot died or the time is up.
async fn watch(
    fleet: &Arc<Fleet>,
    bot: &str,
    mob: &str,
    timeout: u64,
) -> Result<(End, u64, f64), String> {
    let kinds: Vec<&str> = MOBS
        .iter()
        .find(|(n, _)| *n == mob)
        .map(|m| m.1.iter().map(|s| s.0).collect())
        .unwrap_or_default();
    let mut damage = 0.0;
    let mut last: Option<f64> = None;
    let mut elapsed = 0;
    let mut seen = false;
    while elapsed < timeout {
        ticks(fleet, bot, STEP).await?;
        elapsed += STEP;
        let s = fleet.call("status", json!({"bot": bot})).await?;
        let health = s.get("health").and_then(Value::as_f64).unwrap_or(0.0);
        if let Some(l) = last
            && health < l
        {
            damage += l - health;
        }
        last = Some(health);
        if s.get("dead").and_then(Value::as_bool) == Some(true) || health <= 0.0 {
            return Ok((End::Died, elapsed, round(damage)));
        }
        let near = fleet
            .call(
                "nearby",
                json!({"bot": bot, "type": "living", "radius": 40, "limit": 64}),
            )
            .await?;
        let alive = near
            .get("entities")
            .and_then(Value::as_array)
            .map_or(0, |list| {
                list.iter()
                    .filter(|e| {
                        let t = e.get("type").and_then(Value::as_str).unwrap_or("");
                        let hp = e.get("health").and_then(Value::as_f64);
                        kinds.contains(&t) && hp.is_none_or(|h| h > 0.0)
                    })
                    .count()
            });
        seen |= alive > 0;
        if seen && alive == 0 {
            return Ok((End::Won, elapsed, round(damage)));
        }
    }
    Ok((End::Timeout, elapsed, round(damage)))
}

fn round(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Per gear and mob: survival rate, mean ticks to kill (won runs), mean damage taken.
fn summary(runs: &[Run]) -> Value {
    let mut rows = Vec::new();
    let mut keys: Vec<(&str, &str)> = runs.iter().map(|r| (&*r.gear, &*r.mob)).collect();
    keys.dedup();
    for (gear, mob) in keys {
        let set: Vec<&Run> = runs
            .iter()
            .filter(|r| r.gear == gear && r.mob == mob)
            .collect();
        let n = set.len() as f64;
        let won: Vec<&&Run> = set.iter().filter(|r| r.end == End::Won).collect();
        let survived = set.iter().filter(|r| r.end != End::Died).count();
        let ttk = (!won.is_empty())
            .then(|| won.iter().map(|r| r.ticks as f64).sum::<f64>() / won.len() as f64 / 20.0);
        rows.push(json!({
            "gear": gear,
            "mob": mob,
            "runs": set.len(),
            "won": won.len(),
            "survived": survived,
            "kill_seconds": ttk.map(round),
            "damage": round(set.iter().map(|r| r.damage).sum::<f64>() / n),
        }));
    }
    json!({"summary": rows})
}
