//! `soulbot`: run bots, serve the control API, speak MCP, compare servers.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};
use soulbot::bot::Shared;
use soulbot::compare::{self, CompareSpec, parse_addr};
use soulbot::fleet::{Defaults, Fleet, goal_spec, seed_of};
use soulbot_brain::reflex::Switches;
use soulbot_control::Backend;

#[derive(Debug, Parser)]
#[command(name = "soulbot", version, about = "Seeded Minecraft Java test bots")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Debug, Args, Clone)]
struct ServerArgs {
    /// Server to join (offline mode), host:port.
    #[arg(long, default_value = "127.0.0.1:25565")]
    server: String,
    /// Chunk radius the bots ask for.
    #[arg(long, default_value_t = 4)]
    view_distance: i8,
    /// Decline the server's resource packs (default: accept them, without a download).
    #[arg(long)]
    decline_resource_packs: bool,
    /// Milliseconds between the logins of bots spawned together.
    #[arg(long, default_value_t = 100)]
    stagger_ms: u64,
    /// Turn off reflexes (eat, flee, fight, sleep, …).
    #[arg(long)]
    no_reflexes: bool,
    /// Reflexes to run: `respawn,eat` (only these), `-fight,-flee` (all but these). Names:
    /// respawn, lava, air, creeper, shelter, flee, retreat, fight, eat, sleep, torch, pickup.
    #[arg(long, conflicts_with = "no_reflexes")]
    reflexes: Option<String>,
    /// Exact, machine-like movement: no smooth head turns, glances, arm swings, sprint-jumps,
    /// pauses or chat delays.
    #[arg(long)]
    no_humanlike: bool,
    /// Keep each bot's goal progress here (`<name>.json`): a restarted bot with the same goal
    /// goes on where it stopped.
    #[arg(long)]
    state_dir: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Spawn bots with a goal and print their log.
    Run {
        #[command(flatten)]
        server: ServerArgs,
        #[arg(long, default_value = "Bot")]
        name: String,
        #[arg(long, default_value_t = 1)]
        count: u64,
        /// Seed (default: from the name); bot i of a group gets seed + i.
        #[arg(long)]
        seed: Option<u64>,
        /// Goal: short form (`obtain:iron_ingot:1`) or JSON; default the seeded career.
        #[arg(long, default_value = "career")]
        goal: String,
        /// Per-tick record: a file for one bot, a directory for several.
        #[arg(long)]
        record: Option<PathBuf>,
        /// Also serve the JSON API on this address.
        #[arg(long)]
        tcp: Option<SocketAddr>,
        /// Also serve HTTP (API, events, MCP) on this address.
        #[arg(long)]
        http: Option<SocketAddr>,
        /// Exit when every bot finished or failed its goal.
        #[arg(long)]
        exit_when_done: bool,
        /// Print memory use every this many seconds.
        #[arg(long)]
        memory_every: Option<u64>,
        /// Print only goal results, deaths and ends.
        #[arg(long)]
        quiet: bool,
    },
    /// Serve the control API (JSON lines over TCP, optionally HTTP) without bots.
    Serve {
        #[command(flatten)]
        server: ServerArgs,
        #[arg(long, default_value = "127.0.0.1:7070")]
        tcp: SocketAddr,
        #[arg(long)]
        http: Option<SocketAddr>,
    },
    /// MCP server over stdio (and optionally streamable HTTP).
    Mcp {
        #[command(flatten)]
        server: ServerArgs,
        #[arg(long)]
        http: Option<SocketAddr>,
    },
    /// Call a running `soulbot serve`: `soulbot ctl status bot=Bot`, `soulbot ctl logs`.
    Ctl {
        #[arg(long, default_value = "127.0.0.1:7070")]
        addr: String,
        /// Method (tool name) or `logs`.
        method: String,
        /// Parameters as key=value (values that parse as JSON are JSON) or one JSON object.
        params: Vec<String>,
    },
    /// Run the same bot on two servers and report the first tick where they differ.
    Compare {
        #[arg(long)]
        a: String,
        #[arg(long)]
        b: String,
        #[arg(long, default_value = "Compare")]
        name: String,
        #[arg(long)]
        seed: Option<u64>,
        #[arg(long, default_value = "explore")]
        goal: String,
        #[arg(long, default_value_t = 1200)]
        ticks: u64,
        /// Position tolerance in thousandths of a block.
        #[arg(long, default_value_t = 0)]
        tolerance: i64,
        #[arg(long, default_value_t = 4)]
        view_distance: i8,
        /// Keep both records here.
        #[arg(long)]
        out_dir: Option<PathBuf>,
        /// A command both bots run before deciding (repeatable; needs operator rights), e.g.
        /// `--setup "tp @s 0.5 100 0.5 0 0" --setup "time set 1000"`.
        #[arg(long)]
        setup: Vec<String>,
    },
    /// Compare two record files.
    Diff {
        a: PathBuf,
        b: PathBuf,
        #[arg(long, default_value_t = 0)]
        tolerance: i64,
    },
    /// Fight test: a fresh bot per run against each mob with each gear tier, on a walled
    /// platform at night; prints one JSON line per run and a summary. Needs operator rights
    /// for the bot name.
    Arena {
        #[command(flatten)]
        server: ServerArgs,
        #[arg(long, default_value = "Arena")]
        name: String,
        /// Gear tiers: none, stone, iron.
        #[arg(long, value_delimiter = ',', default_value = "none,stone,iron")]
        gear: Vec<String>,
        #[allow(
            clippy::doc_markdown,
            reason = "this comment is the `--help` text, where backticks would show literally"
        )]
        /// Mob scenarios: any common hostile mob (zombie, husk, drowned, skeleton, stray,
        /// spider, cave_spider, creeper, witch, pillager, vindicator, slime, enderman, blaze,
        /// magma_cube, wither_skeleton, piglin_brute, hoglin, ghast), a mix around the bot
        /// (`zombie+skeleton`, `3zombie`), `group` or `random` (2–4 kinds per seed).
        #[arg(
            long,
            value_delimiter = ',',
            default_value = "zombie,skeleton,spider,creeper,enderman,drowned,witch,pillager,slime,blaze,group"
        )]
        mobs: Vec<String>,
        /// Runs per gear and mob (run i uses seed + i).
        #[arg(long, default_value_t = 3)]
        runs: u64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Ticks a fight may take.
        #[arg(long, default_value_t = 1200)]
        timeout: u64,
        /// Keep each fight's per-tick record in this directory.
        #[arg(long)]
        record: Option<PathBuf>,
        /// The night test (work goal, growing waves of mobs) instead of the mob fights.
        #[arg(long)]
        night: bool,
        /// Reflex switches for the bot, e.g. `-retreat,-shelter` (default: all on).
        #[arg(long)]
        reflexes: Option<String>,
    },
    /// Task rotation: one bot gets one realistic survival task after the other (wood, tools,
    /// iron, food, a shelter, armour, a night fight, …), each with a time budget; hangs are
    /// detected, reported and recovered from. Results go to `tasks.jsonl` and `stuck.jsonl`.
    Tasks {
        #[command(flatten)]
        server: ServerArgs,
        #[arg(long, default_value = "Bot")]
        name: String,
        /// Seed of the rotation and the bot (default: from the name).
        #[arg(long)]
        seed: Option<u64>,
        /// The server's name in the results (`vanilla` is the reference of comparisons).
        #[arg(long, default_value = "soulshale")]
        label: String,
        /// Directory for the results and the rotation's state.
        #[arg(long)]
        out: PathBuf,
        /// Only these task ids.
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        /// Stop after this many tasks (default: run for ever).
        #[arg(long)]
        count: Option<u64>,
        /// Also print the bot's decisions and notes (why it did what it did).
        #[arg(long)]
        verbose: bool,
        /// RCON address of the server (`host:port`): successes are checked on the server.
        #[arg(long, requires = "rcon_password_file")]
        rcon: Option<String>,
        /// File holding the RCON password.
        #[arg(long)]
        rcon_password_file: Option<PathBuf>,
        #[arg(long)]
        tcp: Option<SocketAddr>,
        #[arg(long)]
        http: Option<SocketAddr>,
    },
    /// Summary of task rotations (one result directory per bot and server): per server and
    /// task done/failed/timeout/stuck, median times, top hang causes, deviations from Vanilla.
    TasksReport {
        /// Result directories of `soulbot tasks`.
        dirs: Vec<PathBuf>,
        /// The last this many hours.
        #[arg(long, default_value_t = 24)]
        hours: u64,
        /// Write `<date>.json` and `<date>.md` here instead of printing the Markdown.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Scenarios: bots put into a situation (a structure, a dimension, gear, time, weather)
    /// play their goals while the server records the session for the Vanilla replay; one
    /// JSON line per scenario. The bots need operator rights. Files: `scenarios/*.toml`.
    Scenario {
        #[command(flatten)]
        server: ServerArgs,
        /// Scenario files, run one after the other.
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Bot names: `<prefix>1`, `<prefix>2`, …
        #[arg(long, default_value = "Scenario")]
        prefix: String,
        /// Seed of the bots (default: from the time, so runs differ).
        #[arg(long)]
        seed: Option<u64>,
        /// Append the result lines to this file.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Append the bots' decisions, notes and deaths during play to this file (JSON lines
        /// with the scenario's name): why each bot did what it did.
        #[arg(long)]
        log: Option<PathBuf>,
        #[arg(long)]
        http: Option<SocketAddr>,
    },
    /// List the goal types.
    Goals,
    /// Print the protocol version the bots speak (what a comparison checks against the servers').
    Protocol,
}

fn main() {
    let cli = Cli::parse();
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("runtime: {e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = rt.block_on(run(cli.command)) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn fleet(server: &ServerArgs) -> Result<Arc<Fleet>, String> {
    let (host, port) = parse_addr(&server.server)?;
    let reflexes = match (&server.reflexes, server.no_reflexes) {
        (_, true) => Switches::NONE,
        (Some(spec), false) => Switches::ALL.apply(&json!(spec))?,
        (None, false) => Switches::ALL,
    };
    let data = soulbot_data::GameData::load()?;
    Ok(Fleet::new(
        Shared::new(data),
        Defaults {
            host,
            port,
            view_distance: server.view_distance,
            decline_resource_packs: server.decline_resource_packs,
            reflexes,
            humanlike: !server.no_humanlike,
            stagger: Duration::from_millis(server.stagger_ms),
            state_dir: server.state_dir.clone(),
        },
    ))
}

fn listen(fleet: &Arc<Fleet>, tcp: Option<SocketAddr>, http: Option<SocketAddr>) {
    if let Some(addr) = tcp {
        let f = Arc::clone(fleet);
        tokio::spawn(async move {
            if let Err(e) = soulbot_control::tcp::serve(addr, f).await {
                eprintln!("tcp api: {e}");
            }
        });
    }
    if let Some(addr) = http {
        let f = Arc::clone(fleet);
        tokio::spawn(async move {
            if let Err(e) = soulbot_control::http::serve(addr, f).await {
                eprintln!("http api: {e}");
            }
        });
    }
}

async fn run(cmd: Cmd) -> Result<(), String> {
    match cmd {
        Cmd::Run {
            server,
            name,
            count,
            seed,
            goal,
            record,
            tcp,
            http,
            exit_when_done,
            memory_every,
            quiet,
        } => {
            let fleet = fleet(&server)?;
            listen(&fleet, tcp, http);
            let mut params =
                json!({"name": name, "count": count, "goal": goal_spec(Some(&json!(goal)))?});
            if let Some(s) = seed {
                params["seed"] = json!(s);
            }
            if let Some(r) = record {
                params["record"] = json!(r.display().to_string());
            }
            run_bots(&fleet, params, count, exit_when_done, memory_every, quiet).await
        }
        Cmd::Serve { server, tcp, http } => {
            let fleet = fleet(&server)?;
            listen(&fleet, None, http);
            eprintln!("control API on {tcp}");
            soulbot_control::tcp::serve(tcp, fleet).await
        }
        Cmd::Mcp { server, http } => {
            let fleet = fleet(&server)?;
            listen(&fleet, None, http);
            soulbot_control::mcp::serve_stdio(fleet).await
        }
        Cmd::Ctl {
            addr,
            method,
            params,
        } => ctl(&addr, &method, &params).await,
        Cmd::Compare {
            a,
            b,
            name,
            seed,
            goal,
            ticks,
            tolerance,
            view_distance,
            out_dir,
            setup,
        } => {
            let data = soulbot_data::GameData::load()?;
            let spec = CompareSpec {
                a: parse_addr(&a)?,
                b: parse_addr(&b)?,
                seed: seed.unwrap_or_else(|| seed_of(&name)),
                name,
                goal: goal_spec(Some(&json!(goal)))?,
                ticks,
                tolerance,
                view_distance,
                out_dir,
                setup,
            };
            let result = compare::run(&Shared::new(data), &spec).await?;
            println!(
                "{}",
                serde_json::to_string_pretty(&result).unwrap_or_default()
            );
            Ok(())
        }
        Cmd::Diff { a, b, tolerance } => {
            let read = |p: &PathBuf| {
                let f = std::fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
                soulbot_trace::read_record(std::io::BufReader::new(f))
                    .map_err(|e| format!("{}: {e}", p.display()))
            };
            let result = soulbot_trace::compare(&read(&a)?, &read(&b)?, tolerance);
            println!(
                "{}",
                serde_json::to_string_pretty(&result).unwrap_or_default()
            );
            Ok(())
        }
        Cmd::Arena {
            server,
            name,
            gear,
            mobs,
            runs,
            seed,
            timeout,
            record,
            night,
            reflexes,
        } => {
            let fleet = fleet(&server)?;
            if let Some(dir) = &record {
                std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            let spec = soulbot::arena::ArenaSpec {
                name,
                gear,
                mobs,
                runs,
                seed,
                timeout,
                record,
                night,
                reflexes,
            };
            let result = soulbot::arena::run(&fleet, &spec).await?;
            println!("{result}");
            Ok(())
        }
        cmd @ Cmd::Tasks { .. } => run_tasks(cmd).await,
        cmd @ Cmd::Scenario { .. } => run_scenarios(cmd).await,
        Cmd::TasksReport { dirs, hours, out } => tasks_report(&dirs, hours, out.as_deref()),
        Cmd::Goals => {
            for (name, help) in soulbot_brain::GoalRegistry::default().list() {
                println!("{name:10} {help}");
            }
            Ok(())
        }
        Cmd::Protocol => {
            println!("{}", soulshale_protocol::PROTOCOL_VERSION);
            Ok(())
        }
    }
}

async fn run_scenarios(cmd: Cmd) -> Result<(), String> {
    let Cmd::Scenario {
        server,
        files,
        prefix,
        seed,
        out,
        log,
        http,
    } = cmd
    else {
        return Ok(());
    };
    let fleet = fleet(&server)?;
    listen(&fleet, None, http);
    let seed = seed.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    });
    let spec = soulbot::scenario::ScenarioSpec {
        files,
        prefix,
        seed,
        out,
        log,
    };
    soulbot::scenario::run(&fleet, &spec).await
}

async fn run_tasks(cmd: Cmd) -> Result<(), String> {
    let Cmd::Tasks {
        server,
        name,
        seed,
        label,
        out,
        only,
        count,
        verbose,
        rcon,
        rcon_password_file,
        tcp,
        http,
    } = cmd
    else {
        return Ok(());
    };
    let rcon = match (rcon, rcon_password_file) {
        (Some(addr), Some(file)) => {
            let pass =
                std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            Some((addr, pass.trim().to_owned()))
        }
        _ => None,
    };
    let fleet = fleet(&server)?;
    listen(&fleet, tcp, http);
    let spec = soulbot::tasks::TasksSpec {
        seed: seed.unwrap_or_else(|| seed_of(&name)),
        name,
        label,
        out,
        only,
        count,
        verbose,
        rcon,
    };
    soulbot::tasks::run(&fleet, &spec).await
}

fn tasks_report(dirs: &[PathBuf], hours: u64, out: Option<&std::path::Path>) -> Result<(), String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let summary = soulbot::tasks::summary::summarize(dirs, now.saturating_sub(hours * 3600), now);
    let md = soulbot::tasks::summary::markdown(&summary);
    let Some(dir) = out else {
        print!("{md}");
        return Ok(());
    };
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let date = soulbot::tasks::summary::date(now);
    let json = serde_json::to_string_pretty(&summary).unwrap_or_default();
    for (ext, text) in [("json", json), ("md", md)] {
        let path = dir.join(format!("{date}.{ext}"));
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

/// Spawns the bots and prints their log until they are done (or forever).
async fn run_bots(
    fleet: &Arc<Fleet>,
    params: Value,
    count: u64,
    exit_when_done: bool,
    memory_every: Option<u64>,
    quiet: bool,
) -> Result<(), String> {
    let mut rx = fleet.subscribe();
    let started = Instant::now();
    fleet.call("spawn_bot", params).await?;
    if let Some(secs) = memory_every {
        let f = Arc::clone(fleet);
        tokio::spawn(async move {
            let mut t = tokio::time::interval(Duration::from_secs(secs.max(1)));
            loop {
                t.tick().await;
                if let Ok(m) = f.call("memory", json!({})).await {
                    println!("memory {m}");
                }
            }
        });
    }
    let mut finished = 0u64;
    loop {
        let event = match rx.recv().await {
            Ok(e) => e,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                eprintln!("({n} log lines dropped)");
                continue;
            }
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return Ok(()),
        };
        let kind = event.get("kind").and_then(Value::as_str).unwrap_or("");
        let important = matches!(
            kind,
            "goal" | "ended" | "death" | "spawned" | "joined" | "decision"
        );
        if !quiet || important {
            print_event(&event);
        }
        if matches!(kind, "goal" | "ended") {
            finished += 1;
            if exit_when_done && finished >= count {
                println!(
                    "all {count} bots finished after {:.1} s",
                    started.elapsed().as_secs_f64()
                );
                if let Ok(m) = fleet.call("memory", json!({})).await {
                    println!("memory {m}");
                }
                return Ok(());
            }
        }
    }
}

fn print_event(e: &Value) {
    let s = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let tick = e.get("tick").and_then(Value::as_u64).unwrap_or(0);
    let kind = s("kind");
    if kind == "chat" {
        let sender = e
            .get("sender")
            .and_then(Value::as_str)
            .map(|n| format!("<{n}> "))
            .unwrap_or_default();
        println!(
            "[{tick:>6}] {} {}: {sender}{}",
            s("bot"),
            s("chat"),
            s("text")
        );
    } else {
        println!("[{tick:>6}] {} {kind}: {}", s("bot"), s("text"));
    }
}

async fn ctl(addr: &str, method: &str, params: &[String]) -> Result<(), String> {
    let p = if let [one] = params
        && one.trim_start().starts_with('{')
    {
        serde_json::from_str(one).map_err(|e| e.to_string())?
    } else {
        let mut m = serde_json::Map::new();
        for kv in params {
            let (k, v) = kv
                .split_once('=')
                .ok_or_else(|| format!("{kv}: expected key=value"))?;
            m.insert(
                k.to_owned(),
                serde_json::from_str(v).unwrap_or_else(|_| json!(v)),
            );
        }
        Value::Object(m)
    };
    if method == "logs" {
        return soulbot_control::tcp::follow(addr, p, print_event).await;
    }
    let r = soulbot_control::tcp::call(addr, method, p).await?;
    println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default());
    Ok(())
}
