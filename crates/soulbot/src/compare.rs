//! Compare mode: the same bot (name, seed, goal) on two servers, tick by tick.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};
use soulbot_trace::{Recorder, TickRecord, compare};
use tokio::sync::mpsc;

use crate::bot::{self, BotConfig, Record};
use crate::fleet::{Fleet, goal_spec, seed_of};

/// What to compare.
#[derive(Debug, Clone)]
pub struct CompareSpec {
    pub a: (String, u16),
    pub b: (String, u16),
    pub name: String,
    pub seed: u64,
    pub goal: Value,
    pub ticks: u64,
    pub tolerance: i64,
    pub view_distance: i8,
    pub out_dir: Option<PathBuf>,
    /// Commands both bots run before the first decision (same start: `tp @s 0 80 0 0 0`).
    pub setup: Vec<String>,
}

/// `host:port`.
pub fn parse_addr(s: &str) -> Result<(String, u16), String> {
    let (h, p) = s
        .rsplit_once(':')
        .ok_or_else(|| format!("{s}: expected host:port"))?;
    Ok((
        h.to_owned(),
        p.parse().map_err(|_| format!("{s}: bad port"))?,
    ))
}

pub async fn run_call(fleet: &Fleet, p: &Value) -> Result<Value, String> {
    let s = |k: &str| {
        p.get(k)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("missing \"{k}\""))
    };
    let name = p
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("compare")
        .to_owned();
    let spec = CompareSpec {
        a: parse_addr(s("a")?)?,
        b: parse_addr(s("b")?)?,
        seed: p
            .get("seed")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| seed_of(&name)),
        name,
        goal: goal_spec(p.get("goal"))?,
        ticks: p
            .get("ticks")
            .and_then(Value::as_u64)
            .unwrap_or(1200)
            .clamp(1, 72_000),
        tolerance: p.get("tolerance").and_then(Value::as_i64).unwrap_or(0),
        view_distance: fleet.defaults().view_distance,
        out_dir: p.get("out_dir").and_then(Value::as_str).map(PathBuf::from),
        setup: p
            .get("setup")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
    };
    run(&fleet.shared, &spec).await
}

/// Runs both bots at the same time and compares their records.
pub async fn run(shared: &bot::Shared, spec: &CompareSpec) -> Result<Value, String> {
    shared.goals.create(&spec.goal)?;
    let make = |(host, port): &(String, u16)| BotConfig {
        name: spec.name.clone(),
        host: host.clone(),
        port: *port,
        seed: spec.seed,
        goal: spec.goal.clone(),
        view_distance: spec.view_distance,
        decline_resource_packs: false,
        reflexes: soulbot_brain::reflex::Switches::ALL,
        humanlike: false,
        record: Record::Memory,
        max_ticks: Some(spec.ticks),
        progress_file: None,
        delay: Duration::ZERO,
        setup: spec.setup.clone(),
    };
    // The senders stay alive until both runs end, so neither bot sees a closed channel.
    let (txa, rxa) = mpsc::channel(4);
    let (txb, rxb) = mpsc::channel(4);
    // A bot's run future is large; boxed, it does not grow every caller's future.
    let (a, b) = tokio::join!(
        Box::pin(bot::run(make(&spec.a), shared.clone(), rxa)),
        Box::pin(bot::run(make(&spec.b), shared.clone(), rxb))
    );
    drop((txa, txb));
    if let Some(dir) = &spec.out_dir {
        write(dir, "a.jsonl", &a.records)?;
        write(dir, "b.jsonl", &b.records)?;
    }
    let result = compare(&a.records, &b.records, spec.tolerance);
    Ok(json!({
        "a": {"server": format!("{}:{}", spec.a.0, spec.a.1), "ticks": a.ticks, "ended": a.reason},
        "b": {"server": format!("{}:{}", spec.b.0, spec.b.1), "ticks": b.ticks, "ended": b.reason},
        "seed": spec.seed,
        "goal": spec.goal,
        "ticks_compared": result.ticks_compared,
        "identical": result.divergence.is_none() && a.ticks == b.ticks,
        "first_divergence": result.divergence,
    }))
}

fn write(dir: &std::path::Path, file: &str, records: &[TickRecord]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let f = std::fs::File::create(dir.join(file)).map_err(|e| e.to_string())?;
    let mut r = Recorder::new(std::io::BufWriter::new(f));
    for t in records {
        r.record(t).map_err(|e| e.to_string())?;
    }
    r.flush().map_err(|e| e.to_string())
}
