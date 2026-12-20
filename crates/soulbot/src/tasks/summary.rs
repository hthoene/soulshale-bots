//! The summary of task rotations on one or more servers: per server and task how often it
//! was done, failed, ran out of time or hung, how long it took, the top causes of hangs, and
//! where the servers differ. A task that succeeds on Vanilla but not on the other server (or
//! the other way round) is a server finding; one that fails on both is a bot finding.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use serde_json::{Value, json};

/// The server results are compared against.
const REFERENCE: &str = "vanilla";
/// Attempts per server a comparison needs.
const MIN_ATTEMPTS: u64 = 2;
/// Difference in success rate that counts as a deviation.
const RATE_GAP: f64 = 0.5;
/// Median time ratio that counts as a deviation.
const SLOWER: f64 = 2.0;
/// Highest chance (one-sided Fisher exact test) that a success-rate gap is random. Deaths and
/// cave luck make single attempts noisy: 2/2 against 2/4 is not a server difference.
const SIGNIFICANCE: f64 = 0.05;

#[derive(Debug, Default)]
struct Row {
    attempts: u64,
    done: u64,
    failed: u64,
    timeout: u64,
    stuck: u64,
    trivial: u64,
    /// Reported done without the evidence (items, armour, distance) to show for it.
    unverified: u64,
    /// Ended by a death in a dangerous task.
    died: u64,
    /// Successes the bot claimed (done or unverified), and of them what the server showed:
    /// verified, refuted, unverifiable (nothing on the server proves it), unavailable (no
    /// server check ran).
    claimed: u64,
    verified: u64,
    refuted: u64,
    unverifiable: u64,
    unavailable: u64,
    /// Difficulty points of the claimed and of the verified successes.
    claimed_points: u64,
    verified_points: u64,
    deaths: u64,
    seconds: Vec<u64>,
    /// Seconds of all attempts, and of them in aimless minutes and in water.
    spent: u64,
    aimless: u64,
    water: u64,
    reasons: BTreeMap<String, u64>,
}

impl Row {
    fn rate(&self) -> f64 {
        if self.attempts == 0 {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss, reason = "task counts are small")]
        let r = self.done as f64 / self.attempts as f64;
        r
    }

    fn median(&self) -> Option<u64> {
        let mut s = self.seconds.clone();
        s.sort_unstable();
        s.get(s.len() / 2).copied()
    }

    fn json(&self) -> Value {
        json!({
            "attempts": self.attempts,
            "done": self.done,
            "failed": self.failed,
            "timeout": self.timeout,
            "stuck": self.stuck,
            "trivial": self.trivial,
            "unverified": self.unverified,
            "died": self.died,
            "claimed": self.claimed,
            "verified": self.verified,
            "refuted": self.refuted,
            "unverifiable": self.unverifiable,
            "unavailable": self.unavailable,
            "claimed_points": self.claimed_points,
            "verified_points": self.verified_points,
            "deaths": self.deaths,
            "seconds": self.spent,
            "aimless_seconds": self.aimless,
            "water_seconds": self.water,
            "success_rate": (self.rate() * 100.0).round() / 100.0,
            "median_seconds": self.median(),
            "reasons": self.reasons,
        })
    }
}

#[derive(Debug, Default)]
struct Server {
    tasks: BTreeMap<String, Row>,
    causes: BTreeMap<String, u64>,
    /// (task, cause, detail) → count.
    hangs: BTreeMap<(String, String, String), u64>,
}

fn lines(path: &PathBuf) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Reads the results in `dirs` (their `tasks.jsonl` and `stuck.jsonl`) from unix second
/// `since` on.
fn collect(dirs: &[PathBuf], since: u64) -> BTreeMap<String, Server> {
    let mut servers: BTreeMap<String, Server> = BTreeMap::new();
    let recent = |v: &Value| v.get("at").and_then(Value::as_u64).unwrap_or(0) >= since;
    for dir in dirs {
        for t in lines(&dir.join("tasks.jsonl")).iter().filter(|v| recent(v)) {
            let server = servers.entry(str_of(t, "server").to_owned()).or_default();
            let row = server
                .tasks
                .entry(str_of(t, "task").to_owned())
                .or_default();
            let result = str_of(t, "result");
            if result == "trivial" {
                row.trivial += 1;
                continue;
            }
            let n = |k: &str| t.get(k).and_then(Value::as_u64).unwrap_or(0);
            row.attempts += 1;
            row.deaths += n("deaths");
            row.spent += n("seconds");
            row.aimless += n("aimless_seconds");
            row.water += n("water_seconds");
            if matches!(result, "done" | "unverified") {
                let points = t.get("points").and_then(Value::as_u64).unwrap_or(1);
                row.claimed += 1;
                row.claimed_points += points;
                match str_of(t, "server_check") {
                    "verified" => {
                        row.verified += 1;
                        row.verified_points += points;
                    }
                    "refuted" => row.refuted += 1,
                    "unverifiable" => row.unverifiable += 1,
                    _ => row.unavailable += 1,
                }
            }
            match result {
                "unverified" => row.unverified += 1,
                "died" => row.died += 1,
                "done" => {
                    row.done += 1;
                    row.seconds
                        .push(t.get("seconds").and_then(Value::as_u64).unwrap_or(0));
                }
                "failed" => row.failed += 1,
                "timeout" => row.timeout += 1,
                _ => row.stuck += 1,
            }
            if result != "done" {
                let reason = str_of(t, "reason");
                let reason: String = reason.chars().take(120).collect();
                *row.reasons
                    .entry(format!("{result}: {reason}"))
                    .or_default() += 1;
            }
        }
        for s in lines(&dir.join("stuck.jsonl")).iter().filter(|v| recent(v)) {
            let server = servers.entry(str_of(s, "server").to_owned()).or_default();
            let cause = str_of(s, "cause").to_owned();
            *server.causes.entry(cause.clone()).or_default() += 1;
            let detail: String = str_of(s, "detail").chars().take(160).collect();
            *server
                .hangs
                .entry((str_of(s, "task").to_owned(), cause, detail))
                .or_default() += 1;
        }
    }
    servers
}

/// `ln(n choose k)`.
fn ln_choose(n: u64, k: u64) -> f64 {
    #[allow(clippy::cast_precision_loss, reason = "task counts are small")]
    let ln_factorial = |n: u64| (2..=n).map(|i| (i as f64).ln()).sum::<f64>();
    ln_factorial(n) - ln_factorial(k) - ln_factorial(n - k)
}

/// One-sided Fisher exact test: the chance that `a` succeeds at least `a.done` times when both
/// rows share their successes at random.
fn chance_better(a: &Row, b: &Row) -> f64 {
    let k = a.done + b.done;
    let total = ln_choose(a.attempts + b.attempts, k);
    (a.done..=k.min(a.attempts))
        .filter(|&x| k - x <= b.attempts)
        .map(|x| (ln_choose(a.attempts, x) + ln_choose(b.attempts, k - x) - total).exp())
        .sum()
}

/// One task compared between the reference and another server.
fn compare(task: &str, other: &str, r: &Row, o: &Row) -> Option<Value> {
    if r.attempts < MIN_ATTEMPTS || o.attempts < MIN_ATTEMPTS {
        return None;
    }
    let (rr, or) = (r.rate(), o.rate());
    let what = |row: &Row| format!("{}/{} done", row.done, row.attempts);
    let (finding, text) = if rr - or >= RATE_GAP && chance_better(r, o) <= SIGNIFICANCE {
        (
            "server",
            format!(
                "succeeds on {REFERENCE} ({}), fails on {other} ({}); {other}: {}",
                what(r),
                what(o),
                o.reasons.keys().cloned().collect::<Vec<_>>().join("; ")
            ),
        )
    } else if or - rr >= RATE_GAP && chance_better(o, r) <= SIGNIFICANCE {
        (
            "server",
            format!(
                "succeeds on {other} ({}), fails on {REFERENCE} ({}); {REFERENCE}: {}",
                what(o),
                what(r),
                r.reasons.keys().cloned().collect::<Vec<_>>().join("; ")
            ),
        )
    } else if rr < 0.5 && or < 0.5 {
        (
            "bot",
            format!(
                "fails on both ({REFERENCE} {}, {other} {})",
                what(r),
                what(o)
            ),
        )
    } else {
        let slower = match (r.median(), o.median()) {
            #[allow(clippy::cast_precision_loss, reason = "seconds of one task")]
            (Some(a), Some(b)) if r.done >= MIN_ATTEMPTS && o.done >= MIN_ATTEMPTS => {
                let (a, b) = (a.max(1) as f64, b.max(1) as f64);
                if b / a >= SLOWER {
                    Some(format!(
                        "{b:.0} s on {other} against {a:.0} s on {REFERENCE}"
                    ))
                } else if a / b >= SLOWER {
                    Some(format!(
                        "{a:.0} s on {REFERENCE} against {b:.0} s on {other}"
                    ))
                } else {
                    None
                }
            }
            _ => None,
        };
        ("slower", slower?)
    };
    Some(json!({"task": task, "server": other, "finding": finding, "what": text}))
}

/// The summary as JSON.
pub fn summarize(dirs: &[PathBuf], since: u64, until: u64) -> Value {
    let servers = collect(dirs, since);
    let mut findings = Vec::new();
    if let Some(reference) = servers.get(REFERENCE) {
        for (label, s) in servers.iter().filter(|(l, _)| *l != REFERENCE) {
            for (task, o) in &s.tasks {
                if let Some(r) = reference.tasks.get(task)
                    && let Some(f) = compare(task, label, r, o)
                {
                    findings.push(f);
                }
            }
        }
    }
    let per_server: serde_json::Map<String, Value> = servers
        .iter()
        .map(|(label, s)| {
            let mut hangs: Vec<(&(String, String, String), &u64)> = s.hangs.iter().collect();
            hangs.sort_by(|a, b| b.1.cmp(a.1));
            let sum = |f: &dyn Fn(&Row) -> u64| s.tasks.values().map(f).sum::<u64>();
            (
                label.clone(),
                json!({
                    "attempts": sum(&|r| r.attempts),
                    "done": sum(&|r| r.done),
                    "failed": sum(&|r| r.failed),
                    "timeout": sum(&|r| r.timeout),
                    "stuck": sum(&|r| r.stuck),
                    "trivial": sum(&|r| r.trivial),
                    "unverified": sum(&|r| r.unverified),
                    "died": sum(&|r| r.died),
                    "claimed": sum(&|r| r.claimed),
                    "verified": sum(&|r| r.verified),
                    "refuted": sum(&|r| r.refuted),
                    "unverifiable": sum(&|r| r.unverifiable),
                    "unavailable": sum(&|r| r.unavailable),
                    "claimed_points": sum(&|r| r.claimed_points),
                    "verified_points": sum(&|r| r.verified_points),
                    "deaths": sum(&|r| r.deaths),
                    "seconds": sum(&|r| r.spent),
                    "aimless_seconds": sum(&|r| r.aimless),
                    "water_seconds": sum(&|r| r.water),
                    "tasks": s.tasks.iter().map(|(k, r)| (k.clone(), r.json())).collect::<serde_json::Map<_, _>>(),
                    "stuck_causes": s.causes,
                    "top_hangs": hangs.iter().take(10).map(|((t, c, d), n)| json!({"task": t, "cause": c, "detail": d, "count": n})).collect::<Vec<_>>(),
                }),
            )
        })
        .collect();
    json!({"from": since, "to": until, "servers": per_server, "findings": findings})
}

/// The summary as Markdown.
pub fn markdown(summary: &Value) -> String {
    let mut out = String::from("# Bot task rotation\n\n");
    let empty = serde_json::Map::new();
    let servers = summary
        .get("servers")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let labels: Vec<&String> = servers.keys().collect();
    let _ = writeln!(
        out,
        "Period: unix {} to {}.\n",
        summary.get("from").unwrap_or(&Value::Null),
        summary.get("to").unwrap_or(&Value::Null)
    );
    out.push_str("Claimed: the bot reported the task done. Verified: the server itself (read over RCON at the start and the end of the task: inventory, armour, position, kill and breeding statistics) shows the success; refuted: it shows it did not happen; unverifiable: nothing on the server proves this kind of task (a hut, a night's sleep); unavailable: no server check ran. Points weight each success by the task's difficulty. Done additionally needs the bot's own evidence (items carried, armour worn, distance); trivial tasks (done when given) are not attempts. Died: a dangerous task ended by a death. Aimless: minutes without any item gained or used, walking back and forth or exploring again and again.\n\n");
    out.push_str("| Server | Tasks | Claimed | Verified | Refuted | Unverifiable | Unavailable | Points claimed | Points verified |\n|---|---|---|---|---|---|---|---|---|\n");
    for (l, s) in servers {
        let n = |k: &str| s.get(k).and_then(Value::as_u64).unwrap_or(0);
        let _ = writeln!(
            out,
            "| {l} | {} | {} | {} | {} | {} | {} | {} | {} |",
            n("attempts"),
            n("claimed"),
            n("verified"),
            n("refuted"),
            n("unverifiable"),
            n("unavailable"),
            n("claimed_points"),
            n("verified_points")
        );
    }
    out.push('\n');
    out.push_str("| Server | Tasks | Done | Unverified | Failed | Timeout | Stuck | Died | Trivial | Deaths | Aimless | In water |\n|---|---|---|---|---|---|---|---|---|---|---|---|\n");
    for (l, s) in servers {
        let n = |k: &str| s.get(k).and_then(Value::as_u64).unwrap_or(0);
        let share = |k: &str| {
            #[allow(clippy::cast_precision_loss, reason = "seconds of a day")]
            let p = n(k) as f64 * 100.0 / n("seconds").max(1) as f64;
            format!("{p:.0} %")
        };
        let _ = writeln!(
            out,
            "| {l} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            n("attempts"),
            n("done"),
            n("unverified"),
            n("failed"),
            n("timeout"),
            n("stuck"),
            n("died"),
            n("trivial"),
            n("deaths"),
            share("aimless_seconds"),
            share("water_seconds")
        );
    }
    let mut tasks: Vec<&String> = servers
        .values()
        .filter_map(|s| s.get("tasks").and_then(Value::as_object))
        .flat_map(|t| t.keys())
        .collect();
    tasks.sort();
    tasks.dedup();
    out.push_str(
        "\n## Tasks (done/attempts, server-verified, median seconds of the successes)\n\n| Task |",
    );
    for l in &labels {
        let _ = write!(out, " {l} |");
    }
    out.push_str("\n|---|");
    out.push_str(&"---|".repeat(labels.len()));
    out.push('\n');
    for t in tasks {
        let _ = write!(out, "| {t} |");
        for l in &labels {
            let row = servers
                .get(*l)
                .and_then(|s| s.get("tasks"))
                .and_then(|x| x.get(t));
            let cell = row.map_or_else(
                || "–".to_owned(),
                |r| {
                    let n = |k: &str| r.get(k).and_then(Value::as_u64).unwrap_or(0);
                    let med = r
                        .get("median_seconds")
                        .and_then(Value::as_u64)
                        .map(|m| format!(", {m} s"))
                        .unwrap_or_default();
                    format!(
                        "{}/{} ({} verified){med}",
                        n("done"),
                        n("attempts"),
                        n("verified")
                    )
                },
            );
            let _ = write!(out, " {cell} |");
        }
        out.push('\n');
    }
    out.push_str("\n## Findings\n\n");
    let findings = summary.get("findings").and_then(Value::as_array);
    if findings.is_none_or(Vec::is_empty) {
        out.push_str("None (or too few attempts to compare).\n");
    }
    for f in findings.into_iter().flatten() {
        let _ = writeln!(
            out,
            "- **{}** ({} finding): {}",
            str_of(f, "task"),
            str_of(f, "finding"),
            str_of(f, "what")
        );
    }
    out.push_str("\n## Hangs\n");
    for (l, s) in servers {
        let _ = writeln!(out, "\n### {l}\n");
        if let Some(c) = s.get("stuck_causes").and_then(Value::as_object) {
            let causes: Vec<String> = c.iter().map(|(k, v)| format!("{k} {v}")).collect();
            let _ = writeln!(
                out,
                "Causes: {}\n",
                if causes.is_empty() {
                    "none".to_owned()
                } else {
                    causes.join(", ")
                }
            );
        }
        for h in s
            .get("top_hangs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let _ = writeln!(
                out,
                "- {}× {} in {}: {}",
                h.get("count").and_then(Value::as_u64).unwrap_or(0),
                str_of(h, "cause"),
                str_of(h, "task"),
                str_of(h, "detail")
            );
        }
    }
    out
}

/// `YYYY-MM-DD` (UTC) of a unix second.
pub fn date(unix: u64) -> String {
    // Days to a civil date (proleptic Gregorian calendar).
    let z = i64::try_from(unix / 86_400).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(done: u64, attempts: u64) -> Row {
        Row {
            attempts,
            done,
            ..Row::default()
        }
    }

    #[test]
    fn small_random_gaps_are_no_server_finding() {
        // 2/2 against 2/4 (two deaths by skeletons) is chance, 8/8 against 1/8 is not.
        let f = compare("diamonds", "soulshale", &row(2, 2), &row(2, 4));
        assert!(f.is_none_or(|f| f["finding"] != "server"));
        let f = compare("diamonds", "soulshale", &row(8, 8), &row(1, 8));
        assert_eq!(f.map(|f| f["finding"].clone()), Some(json!("server")));
        let f = compare("diamonds", "soulshale", &row(1, 8), &row(8, 8));
        assert_eq!(f.map(|f| f["finding"].clone()), Some(json!("server")));
    }
}
