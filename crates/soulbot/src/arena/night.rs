//! Night test: does a bot keep working through a night and fight only what it can beat? A
//! fresh bot (fixed seed per run) with a work goal (mine the hay pile in the middle) stands
//! on a walled dirt platform high in the sky at night, with a short wall (cover) and a dead
//! end (one mob at a time reaches the bot in it). Every 45 seconds a bigger wave of mobs is
//! summoned at the walls, each its own encounter (what is left of the last wave is removed;
//! the bot's health carries over). Each run records whether the bot died, how much of the
//! night it worked, what it mined and how often it fought, retreated and sheltered.

use std::sync::Arc;

use serde_json::{Value, json};
use soulbot_control::Backend;

use super::{ArenaSpec, GEAR, command, gone, ready, round, ticks};
use crate::fleet::Fleet;

const FLOOR_Y: i32 = 200;
const HALF: i32 = 30;
const ROOF: i32 = 10;
/// Ticks between waves.
const WAVE: u64 = 900;
const STEP: u64 = 5;

/// The waves: (entity, count).
const WAVES: &[&[(&str, u32)]] = &[
    &[("zombie", 1)],
    &[("zombie", 2)],
    &[("zombie", 2), ("skeleton", 1)],
    &[("zombie", 3), ("skeleton", 1), ("spider", 1)],
    &[
        ("zombie", 4),
        ("skeleton", 2),
        ("creeper", 1),
        ("spider", 1),
    ],
    &[
        ("zombie", 5),
        ("skeleton", 2),
        ("creeper", 1),
        ("spider", 2),
    ],
];

/// What one run did.
#[derive(Debug, Default)]
struct Night {
    died: Option<u64>,
    ticks: u64,
    working: u64,
    fighting: u64,
    retreating: u64,
    sheltered: u64,
    retreats: u32,
    shelters: u32,
    mined: u64,
    damage: f64,
    waves: usize,
}

/// Runs the night per gear tier and run; one JSON line per run, then a summary.
pub async fn run(fleet: &Arc<Fleet>, spec: &ArenaSpec) -> Result<Value, String> {
    let mut center = None;
    let mut rows = Vec::new();
    for gear in &spec.gear {
        let mut runs = Vec::new();
        for i in 0..spec.runs {
            let seed = spec.seed + i;
            let n = one(fleet, spec, gear, seed, &mut center).await?;
            let line = json!({
                "gear": gear,
                "scenario": "night",
                "run": i,
                "seed": seed,
                "died": n.died,
                "waves": n.waves,
                "ticks": n.ticks,
                "worked": share(n.working, n.ticks),
                "fought": share(n.fighting, n.ticks),
                "retreated": share(n.retreating, n.ticks),
                "sheltered": share(n.sheltered, n.ticks),
                "retreats": n.retreats,
                "shelters": n.shelters,
                "mined": n.mined,
                "damage": round(n.damage),
            });
            println!("{line}");
            runs.push(n);
        }
        #[allow(clippy::cast_precision_loss, reason = "a handful of runs")]
        let k = runs.len().max(1) as f64;
        let mean = |f: &dyn Fn(&Night) -> f64| round(runs.iter().map(f).sum::<f64>() / k);
        #[allow(
            clippy::cast_precision_loss,
            reason = "waves and mined blocks per night are small"
        )]
        rows.push(json!({
            "gear": gear,
            "runs": runs.len(),
            "deaths": runs.iter().filter(|n| n.died.is_some()).count(),
            "waves_survived": mean(&|n| n.waves as f64),
            "worked": mean(&|n| share(n.working, n.ticks)),
            "fought": mean(&|n| share(n.fighting, n.ticks)),
            "retreats": mean(&|n| f64::from(n.retreats)),
            "shelters": mean(&|n| f64::from(n.shelters)),
            "mined": mean(&|n| n.mined as f64),
            "damage": mean(&|n| n.damage),
        }));
    }
    Ok(json!({"summary": rows}))
}

#[allow(
    clippy::cast_precision_loss,
    reason = "tick counts of one night are far below 2^53"
)]
fn share(part: u64, all: u64) -> f64 {
    if all == 0 {
        0.0
    } else {
        (part as f64 / all as f64 * 100.0).round() / 100.0
    }
}

async fn one(
    fleet: &Arc<Fleet>,
    spec: &ArenaSpec,
    gear: &str,
    seed: u64,
    center: &mut Option<(i32, i32)>,
) -> Result<Night, String> {
    let bot = spec.name.as_str();
    let mut params = json!({"name": bot, "seed": seed, "goal": {"type": "idle"}});
    if let Some(r) = &spec.reflexes {
        params["reflexes"] = json!(r);
    }
    if let Some(dir) = &spec.record {
        let file = dir.join(format!("{gear}-night-{seed}.jsonl"));
        params["record"] = json!(file.to_string_lossy());
    }
    fleet.call("spawn_bot", params).await?;
    let result = async {
        let status = ready(fleet, bot).await?;
        let c = *center.get_or_insert_with(|| {
            let p = status.get("pos").and_then(Value::as_array);
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a block coordinate of the bot; the cast saturates"
            )]
            let c = |i: usize| {
                p.and_then(|p| p.get(i))
                    .and_then(Value::as_f64)
                    .map_or(0, |v| v.floor() as i32)
            };
            (c(0), c(2))
        });
        setup(fleet, bot, gear, c).await?;
        fleet
            .call(
                "set_goal",
                json!({"bot": bot, "goal": {"type": "mine", "block": "hay_block", "count": 1000}}),
            )
            .await?;
        watch(fleet, bot, seed, c).await
    }
    .await;
    let _ = fleet.call("stop", json!({"bot": bot})).await;
    gone(fleet, bot).await;
    result
}

async fn setup(
    fleet: &Arc<Fleet>,
    bot: &str,
    gear: &str,
    (cx, cz): (i32, i32),
) -> Result<(), String> {
    let (y, h) = (FLOOR_Y, HALF);
    let mut cmds = vec![
        "gamemode survival".to_owned(),
        "gamerule spawn_mobs false".to_owned(),
        "gamerule advance_time false".to_owned(),
        "gamerule mob_griefing false".to_owned(),
        "time set 18000".to_owned(),
        "weather clear".to_owned(),
        // Barrier walls (no roof: the bot only builds two blocks up), a dirt floor five
        // blocks thick (room to dig in), the air above cleared (fills are capped at 32768
        // blocks, hence the pieces).
        format!(
            "fill {} {} {} {} {} {} barrier",
            cx - h - 1,
            y - 5,
            cz - h - 1,
            cx + h + 1,
            y + ROOF,
            cz - h - 1
        ),
        format!(
            "fill {} {} {} {} {} {} barrier",
            cx - h - 1,
            y - 5,
            cz + h + 1,
            cx + h + 1,
            y + ROOF,
            cz + h + 1
        ),
        format!(
            "fill {} {} {} {} {} {} barrier",
            cx - h - 1,
            y - 5,
            cz - h,
            cx - h - 1,
            y + ROOF,
            cz + h
        ),
        format!(
            "fill {} {} {} {} {} {} barrier",
            cx + h + 1,
            y - 5,
            cz - h,
            cx + h + 1,
            y + ROOF,
            cz + h
        ),
        format!(
            "fill {} {} {} {} {y} {} dirt",
            cx - h,
            y - 4,
            cz - h,
            cx + h,
            cz + h
        ),
        format!(
            "fill {} {} {} {} {} {} air",
            cx - h,
            y + 1,
            cz - h,
            cx + h,
            y + 5,
            cz + h
        ),
        format!(
            "fill {} {} {} {} {} {} air",
            cx - h,
            y + 6,
            cz - h,
            cx + h,
            y + ROOF,
            cz + h
        ),
        // Work: a pile of hay bales in the middle (quick by hand, does not fall).
        format!(
            "fill {} {} {} {} {} {} hay_block",
            cx - 4,
            y + 1,
            cz - 4,
            cx + 4,
            y + 2,
            cz + 4
        ),
        // Cover: a short wall, two blocks high.
        format!(
            "fill {} {} {} {} {} {} stone",
            cx + 6,
            y + 1,
            cz - 7,
            cx + 6,
            y + 2,
            cz - 3
        ),
        // A dead end towards the middle at (cx - 6, cz + 6).
        format!(
            "fill {} {} {} {} {} {} stone",
            cx - 7,
            y + 1,
            cz + 6,
            cx - 7,
            y + 2,
            cz + 6
        ),
        format!(
            "fill {} {} {} {} {} {} stone",
            cx - 5,
            y + 1,
            cz + 6,
            cx - 5,
            y + 2,
            cz + 6
        ),
        format!(
            "fill {} {} {} {} {} {} stone",
            cx - 6,
            y + 1,
            cz + 7,
            cx - 6,
            y + 2,
            cz + 7
        ),
        format!(
            "tp @s {} {} {} 0 0",
            crate::centre(cx),
            y + 1,
            crate::centre(cz - 6)
        ),
        "kill @e[type=!player,distance=..96]".to_owned(),
        "clear @s".to_owned(),
        "effect clear @s".to_owned(),
        "effect give @s instant_health 1 10 true".to_owned(),
        "effect give @s saturation 1 20 true".to_owned(),
    ];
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
    ticks(fleet, bot, 40).await
}

/// Summons a wave at the walls (positions from the seed).
async fn summon(
    fleet: &Arc<Fleet>,
    bot: &str,
    wave: usize,
    seed: u64,
    (cx, cz): (i32, i32),
) -> Result<(), String> {
    let mut n = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ wave as u64;
    let Some(mobs) = WAVES.get(wave) else {
        return Ok(());
    };
    for (kind, count) in *mobs {
        for _ in 0..*count {
            n = n
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let side = (n >> 33) % 4;
            let edge = HALF - 2;
            #[allow(
                clippy::cast_sign_loss,
                clippy::cast_possible_truncation,
                reason = "`edge` is a small positive constant, so the modulus and result are small"
            )]
            let along = ((n >> 40) % (2 * edge as u64 + 1)) as i32 - edge;
            let (dx, dz) = match side {
                0 => (along, edge),
                1 => (along, -edge),
                2 => (edge, along),
                _ => (-edge, along),
            };
            let nbt = if *kind == "skeleton" {
                "PersistenceRequired:1b,equipment:{mainhand:{id:\"minecraft:bow\",count:1}}"
            } else {
                "PersistenceRequired:1b"
            };
            command(
                fleet,
                bot,
                &format!(
                    "summon {kind} {} {} {} {{{nbt}}}",
                    crate::centre(cx + dx),
                    FLOOR_Y + 1,
                    crate::centre(cz + dz)
                ),
            )
            .await?;
        }
    }
    Ok(())
}

/// Follows the night: a wave every [`WAVE`] ticks, the bot's activity every few ticks.
async fn watch(fleet: &Arc<Fleet>, bot: &str, seed: u64, c: (i32, i32)) -> Result<Night, String> {
    let mut n = Night::default();
    let mut last: Option<f64> = None;
    let mut prev = String::new();
    let mut before = Value::Null;
    for wave in 0..WAVES.len() {
        if wave > 0 {
            // Each wave is its own encounter: what is left of the last one is gone.
            command(fleet, bot, "kill @e[type=!player,type=!item,distance=..96]").await?;
        }
        summon(fleet, bot, wave, seed, c).await?;
        let mut t = 0;
        while t < WAVE {
            ticks(fleet, bot, STEP).await?;
            t += STEP;
            n.ticks += STEP;
            let s = fleet.call("status", json!({"bot": bot})).await?;
            let health = s.get("health").and_then(Value::as_f64).unwrap_or(0.0);
            if let Some(l) = last
                && health < l
            {
                n.damage += l - health;
            }
            last = Some(health);
            if s.get("dead").and_then(Value::as_bool) == Some(true) || health <= 0.0 {
                // What it had mined before (its inventory dropped). Where and doing what it
                // was just before goes to the log, for looking into the death.
                n.died = Some(n.ticks);
                let field = |k: &str| before.get(k).cloned().unwrap_or(Value::Null);
                eprintln!(
                    "{}",
                    json!({"kind": "night_death", "wave": wave, "seed": seed, "pos": field("pos"),
                        "health": field("health"), "food": field("food"), "reflex": field("reflex"),
                        "activity": field("activity")})
                );
                return Ok(n);
            }
            if n.ticks.is_multiple_of(100) {
                n.mined = mined(fleet, bot).await.max(n.mined);
            }
            let kind = activity(&s);
            before = s.clone();
            match kind {
                "fight" => n.fighting += STEP,
                "retreat" => n.retreating += STEP,
                "shelter" => n.sheltered += STEP,
                "work" => n.working += STEP,
                _ => {}
            }
            if kind != prev {
                n.retreats += u32::from(kind == "retreat");
                n.shelters += u32::from(kind == "shelter");
                prev = kind.to_owned();
            }
        }
        n.waves = wave + 1;
    }
    n.mined = mined(fleet, bot).await;
    Ok(n)
}

/// What the bot does: a combat reflex (`fight`; `retreat` also counts fleeing and running
/// from creepers; `shelter`), another reflex (`other`: eating, picking up), its work or
/// nothing (`idle`: the goal ended).
fn activity(s: &Value) -> &'static str {
    match s.get("reflex").and_then(Value::as_str) {
        Some("fight") => "fight",
        Some("retreat" | "flee" | "creeper") => "retreat",
        Some("shelter") => "shelter",
        Some(_) => "other",
        None if s.get("goal_state").and_then(Value::as_str) == Some("active") => "work",
        None => "idle",
    }
}

async fn mined(fleet: &Arc<Fleet>, bot: &str) -> u64 {
    let inv = fleet
        .call("inventory", json!({"bot": bot}))
        .await
        .unwrap_or_default();
    inv.get("totals")
        .and_then(|t| t.get("hay_block"))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}
