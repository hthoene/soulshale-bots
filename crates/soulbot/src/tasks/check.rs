//! Checking a task's success on the server itself: what the player carries and wears, where
//! it stands and its statistics (kills, animals bred), read over RCON at the start and the
//! end of the task and compared. This is independent of the bot (its claim and its own view
//! of the world), so a success counts as verified only when the server shows it.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::rcon::Rcon;
use super::snbt;

/// Wait before a second try of a refused server read.
const RETRY: std::time::Duration = std::time::Duration::from_secs(2);

/// What the server shows of the player at one moment.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Item name (without namespace) → count, over all inventory slots.
    pub items: BTreeMap<String, u64>,
    /// Armour pieces worn.
    pub armour: u32,
    pub pos: Option<[f64; 3]>,
    /// Statistic objective → the player's score.
    pub scores: BTreeMap<String, i64>,
}

/// The server's verdict on a reported success.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    Verified(String),
    Refuted(String),
    /// Nothing the server shows proves this kind of task (a hut, a night's sleep).
    Unverifiable,
}

impl Verdict {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Verified(_) => "verified",
            Self::Refuted(_) => "refuted",
            Self::Unverifiable => "unverifiable",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Verified(d) | Self::Refuted(d) => Some(d),
            Self::Unverifiable => None,
        }
    }
}

/// Reads snapshots of one player over RCON.
#[derive(Debug)]
pub struct ServerCheck {
    rcon: Rcon,
    player: String,
    objectives: BTreeSet<String>,
}

/// The task a goal stands for (a Nether trip carries it inside).
fn inner(goal: &Value) -> &Value {
    match goal.get("task") {
        Some(t) if goal.get("type").and_then(Value::as_str) == Some("nether") => t,
        _ => goal,
    }
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn num(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

/// The statistic a goal's success shows in: (objective, criterion).
fn statistic(goal: &Value) -> Option<(String, String)> {
    let g = inner(goal);
    match str_of(g, "type") {
        "kill" => {
            let e = str_of(g, "entity");
            let short: String = e.chars().take(11).collect();
            Some((
                format!("sb_k_{short}"),
                format!("minecraft.killed:minecraft.{e}"),
            ))
        }
        "breed" => Some((
            "sb_bred".to_owned(),
            "minecraft.custom:minecraft.animals_bred".to_owned(),
        )),
        _ => None,
    }
}

impl ServerCheck {
    pub fn new(addr: String, password: String, player: String) -> Self {
        Self {
            rcon: Rcon::new(addr, password),
            player,
            objectives: BTreeSet::new(),
        }
    }

    async fn data(&mut self, path: &str) -> Result<Value, String> {
        let cmd = format!("data get entity {} {path}", self.player);
        let reply = self.rcon.command(&cmd).await?;
        snbt::entity_data(&reply).ok_or_else(|| format!("{cmd}: {}", reply.trim()))
    }

    /// What the server shows now (with the statistic `goal` needs). The connection is only
    /// held while reading (a server may limit the connections of one address, and many bots
    /// share it); a refused or broken one is tried once more.
    pub async fn snapshot(&mut self, goal: &Value) -> Result<Snapshot, String> {
        let mut r = self.read(goal).await;
        self.rcon.close();
        if r.is_err() {
            tokio::time::sleep(RETRY).await;
            r = self.read(goal).await;
            self.rcon.close();
        }
        r
    }

    async fn read(&mut self, goal: &Value) -> Result<Snapshot, String> {
        let mut s = Snapshot::default();
        for item in self
            .data("Inventory")
            .await?
            .as_array()
            .into_iter()
            .flatten()
        {
            let id = str_of(item, "id");
            let id = id.strip_prefix("minecraft:").unwrap_or(id);
            let n = item.get("count").and_then(Value::as_u64).unwrap_or(1);
            *s.items.entry(id.to_owned()).or_default() += n;
        }
        // No armour worn: the server may have no `equipment` at all.
        if let Ok(eq) = self.data("equipment").await {
            s.armour = ["head", "chest", "legs", "feet"]
                .iter()
                .filter(|k| eq.get(**k).is_some())
                .count()
                .try_into()
                .unwrap_or(0);
        }
        let pos = self.data("Pos").await?;
        let p = pos
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_f64).collect::<Vec<_>>());
        if let Some(&[x, y, z]) = p.as_deref() {
            s.pos = Some([x, y, z]);
        }
        if let Some((objective, criterion)) = statistic(goal) {
            if !self.objectives.contains(&objective) {
                // Made once; "already exists" is fine too.
                let _ = self
                    .rcon
                    .command(&format!(
                        "scoreboard objectives add {objective} {criterion}"
                    ))
                    .await?;
                self.objectives.insert(objective.clone());
            }
            let reply = self
                .rcon
                .command(&format!(
                    "scoreboard players get {} {objective}",
                    self.player
                ))
                .await?;
            s.scores.insert(objective, score(&reply));
        }
        Ok(s)
    }
}

/// The score in a `scoreboard players get` reply (`X has 3 [obj]`); none yet is 0.
fn score(reply: &str) -> i64 {
    reply
        .split_once(" has ")
        .and_then(|(_, r)| r.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// Safe food points carried.
fn food_points(items: &BTreeMap<String, u64>) -> u64 {
    items
        .iter()
        .filter_map(|(k, n)| {
            let v = soulbot_brain::util::safe_food_value(soulbot_data::item(k)?);
            Some(u64::try_from(v).unwrap_or(0) * n)
        })
        .sum()
}

/// Compares the snapshots of a task's start and end against what its goal asked for.
pub fn verdict(goal: &Value, start: &Snapshot, end: &Snapshot) -> Verdict {
    let g = inner(goal);
    let have = |s: &Snapshot, item: &str| s.items.get(item).copied().unwrap_or(0);
    let judge = |ok: bool, detail: String| {
        if ok {
            Verdict::Verified(detail)
        } else {
            Verdict::Refuted(detail)
        }
    };
    match str_of(g, "type") {
        "obtain" | "fortress" => {
            let item = str_of(g, "item");
            let want = num(g, "count").max(1);
            let (a, b) = (have(start, item), have(end, item));
            judge(
                b >= want && b > a,
                format!("server: {b} of {want} {item} (had {a} at the start)"),
            )
        }
        "trade" => {
            let item = str_of(g, "item");
            let want = num(g, "count").max(1);
            let (a, b) = (have(start, item), have(end, item));
            judge(
                b >= a + want,
                format!("server: {b} {item} (had {a} at the start, wanted {want} more)"),
            )
        }
        "food" => {
            let want = num(g, "points").max(1);
            let got = food_points(&end.items);
            judge(
                got >= want,
                format!("server: {got} of {want} food points carried"),
            )
        }
        "armour" => {
            let want = (start.armour + u32::try_from(num(g, "pieces").max(1)).unwrap_or(1)).min(4);
            judge(
                end.armour >= want,
                format!(
                    "server: wears {} pieces (had {}, wanted {want})",
                    end.armour, start.armour
                ),
            )
        }
        "travel" => {
            let want = g.get("distance").and_then(Value::as_f64).unwrap_or(0.0);
            match (start.pos, end.pos) {
                (Some(a), Some(b)) => {
                    let got = (a[0] - b[0]).hypot(a[2] - b[2]);
                    // The goal counts the way, the check the straight line.
                    judge(
                        got >= want * 0.8,
                        format!("server: {got:.0} of {want:.0} blocks from the start"),
                    )
                }
                _ => Verdict::Refuted("server: no position".to_owned()),
            }
        }
        _ => match statistic(goal) {
            Some((objective, _)) => {
                let want = i64::try_from(num(g, "count").max(1)).unwrap_or(1);
                let a = start.scores.get(&objective).copied().unwrap_or(0);
                let b = end.scores.get(&objective).copied().unwrap_or(0);
                judge(
                    b - a >= want,
                    format!("server statistic {objective}: +{} (wanted {want})", b - a),
                )
            }
            None => Verdict::Unverifiable,
        },
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn snap(items: &[(&str, u64)], armour: u32) -> Snapshot {
        Snapshot {
            items: items.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect(),
            armour,
            ..Snapshot::default()
        }
    }

    #[test]
    fn verdicts_need_the_server_to_show_the_gain() {
        let goal = json!({"type": "obtain", "item": "coal", "count": 10});
        let start = snap(&[("coal", 2)], 0);
        assert_eq!(
            verdict(&goal, &start, &snap(&[("coal", 10)], 0)).label(),
            "verified"
        );
        assert_eq!(
            verdict(&goal, &start, &snap(&[("coal", 9)], 0)).label(),
            "refuted"
        );
        // Already carried at the start is no success of this task.
        let full = snap(&[("coal", 10)], 0);
        assert_eq!(verdict(&goal, &full, &full).label(), "refuted");
        let nether =
            json!({"type": "nether", "task": {"type": "obtain", "item": "quartz", "count": 6}});
        assert_eq!(
            verdict(&nether, &snap(&[], 0), &snap(&[("quartz", 6)], 0)).label(),
            "verified"
        );
        let armour = json!({"type": "armour", "pieces": 1});
        assert_eq!(
            verdict(&armour, &snap(&[], 1), &snap(&[], 2)).label(),
            "verified"
        );
        assert_eq!(
            verdict(&armour, &snap(&[], 1), &snap(&[], 1)).label(),
            "refuted"
        );
        let kill = json!({"type": "kill", "entity": "zombie", "count": 1});
        let mut a = snap(&[], 0);
        a.scores.insert("sb_k_zombie".to_owned(), 4);
        let mut b = a.clone();
        assert_eq!(verdict(&kill, &a, &b).label(), "refuted");
        b.scores.insert("sb_k_zombie".to_owned(), 5);
        assert_eq!(verdict(&kill, &a, &b).label(), "verified");
        let hut = json!({"type": "build", "shape": "hut"});
        assert_eq!(verdict(&hut, &a, &b), Verdict::Unverifiable);
        assert_eq!(score("Arena01 has 3 [sb_k_zombie]"), 3);
        assert_eq!(
            score("Can't get value of sb_k_zombie for Arena01; none is set"),
            0
        );
    }
}
