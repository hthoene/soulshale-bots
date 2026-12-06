//! `wait_ticks` and `wait_until`: answers that come when a number of bot ticks has passed or
//! a condition holds, so a remote script can step a test tick by tick.

use serde_json::{Value, json};
use soulbot_brain::GoalState;
use soulbot_brain::direct::EntityRef;
use tokio::sync::oneshot;

use super::Bot;

/// Longest wait (ticks): one hour.
pub const MAX_WAIT: u64 = 72_000;
/// Default timeout of `wait_until` (ticks).
const DEFAULT_TIMEOUT: u64 = 600;

/// Something to wait for.
#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    Ticks(u64),
    ChatContains(String),
    Position {
        pos: [f64; 3],
        radius: f64,
    },
    HealthBelow(f32),
    EntityGone(EntityRef),
    /// No direct action runs.
    Idle,
    /// The goal is done or failed.
    GoalDone,
}

impl Condition {
    fn name(&self) -> &'static str {
        match self {
            Condition::Ticks(_) => "ticks",
            Condition::ChatContains(_) => "chat_contains",
            Condition::Position { .. } => "position",
            Condition::HealthBelow(_) => "health_below",
            Condition::EntityGone(_) => "entity_gone",
            Condition::Idle => "idle",
            Condition::GoalDone => "goal_done",
        }
    }
}

/// Conditions (any one ends the wait) and a timeout in ticks.
#[derive(Debug, Clone, PartialEq)]
pub struct Until {
    pub any: Vec<Condition>,
    pub timeout: u64,
}

fn ticks(v: Option<&Value>, key: &str) -> Result<Option<u64>, String> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .filter(|t| (1..=MAX_WAIT).contains(t))
            .map(Some)
            .ok_or_else(|| format!("{key}: 1..={MAX_WAIT} ticks")),
    }
}

fn position(v: &Value) -> Result<[f64; 3], String> {
    let c: Vec<f64> = match v {
        Value::Array(a) => a.iter().filter_map(Value::as_f64).collect(),
        Value::Object(_) => ["x", "y", "z"]
            .iter()
            .filter_map(|k| v.get(*k).and_then(Value::as_f64))
            .collect(),
        _ => Vec::new(),
    };
    match c[..] {
        [x, y, z] if c.iter().all(|v| v.is_finite()) => Ok([x, y, z]),
        _ => Err("position: [x, y, z] or {x, y, z}".to_owned()),
    }
}

impl Until {
    /// `wait_ticks`: `ticks`.
    pub fn parse_ticks(p: &Value) -> Result<Until, String> {
        let t = ticks(p.get("ticks"), "ticks")?.ok_or("missing \"ticks\"")?;
        Ok(Until {
            any: vec![Condition::Ticks(t)],
            timeout: t,
        })
    }

    /// `wait_until`: one or more of `chat_contains`, `position` (+ `radius`), `health_below`,
    /// `entity_gone`, `idle`, `goal_done`, `ticks`; `timeout` in ticks.
    pub fn parse(p: &Value) -> Result<Until, String> {
        let mut any = Vec::new();
        if let Some(t) = p.get("chat_contains").and_then(Value::as_str) {
            any.push(Condition::ChatContains(t.to_lowercase()));
        }
        if let Some(v) = p.get("position") {
            let radius = p
                .get("radius")
                .and_then(Value::as_f64)
                .unwrap_or(1.0)
                .clamp(0.01, 1000.0);
            any.push(Condition::Position {
                pos: position(v)?,
                radius,
            });
        }
        if let Some(h) = p.get("health_below") {
            let h = h.as_f64().ok_or("health_below: a number")?;
            #[allow(
                clippy::cast_possible_truncation,
                reason = "health is a float in the protocol"
            )]
            any.push(Condition::HealthBelow(h as f32));
        }
        if let Some(e) = p.get("entity_gone") {
            let r = if e.is_object() {
                EntityRef::parse(e)?
            } else {
                EntityRef::parse(&json!({"entity": e}))?
            };
            any.push(Condition::EntityGone(r));
        }
        if p.get("idle").and_then(Value::as_bool) == Some(true) {
            any.push(Condition::Idle);
        }
        if p.get("goal_done").and_then(Value::as_bool) == Some(true) {
            any.push(Condition::GoalDone);
        }
        if let Some(t) = ticks(p.get("ticks"), "ticks")? {
            any.push(Condition::Ticks(t));
        }
        if any.is_empty() {
            return Err("name a condition: chat_contains, position, health_below, entity_gone, idle, goal_done or ticks".to_owned());
        }
        let timeout = ticks(p.get("timeout"), "timeout")?.unwrap_or(DEFAULT_TIMEOUT);
        Ok(Until { any, timeout })
    }
}

/// A wait in progress.
#[derive(Debug)]
pub(super) struct Waiter {
    until: Until,
    start: u64,
    chat_seq: u64,
    tx: oneshot::Sender<Value>,
}

impl Bot {
    /// Registers a wait; it may be over at once.
    pub(super) fn add_waiter(&mut self, until: Until, tx: oneshot::Sender<Value>) {
        let w = Waiter {
            until,
            start: self.tick,
            chat_seq: self.world.chat.back().map_or(0, |l| l.seq),
            tx,
        };
        self.waiters.push(w);
        self.check_waiters();
    }

    /// Answers the waits that are over.
    pub(super) fn check_waiters(&mut self) {
        if self.waiters.is_empty() {
            return;
        }
        let waiters = std::mem::take(&mut self.waiters);
        for w in waiters {
            if w.tx.is_closed() {
                continue;
            }
            let waited = self.tick - w.start;
            let hit = w.until.any.iter().find_map(|c| self.holds(c, &w));
            let answer = match hit {
                Some((name, detail)) => {
                    json!({"ok": true, "matched": name, "tick": self.tick, "waited": waited, "detail": detail})
                }
                None if waited >= w.until.timeout => {
                    json!({"ok": false, "reason": "timeout", "tick": self.tick, "waited": waited})
                }
                None => {
                    self.waiters.push(w);
                    continue;
                }
            };
            let _ = w.tx.send(answer);
        }
    }

    /// Whether a condition holds: its name and what matched.
    fn holds(&self, c: &Condition, w: &Waiter) -> Option<(&'static str, Value)> {
        let ok = match c {
            Condition::Ticks(t) => self.tick - w.start >= *t,
            Condition::ChatContains(text) => {
                let line = self.world.chat.iter().find(|l| {
                    l.seq > w.chat_seq
                        && (l.text.to_lowercase().contains(text)
                            || l.sender
                                .as_ref()
                                .is_some_and(|s| s.to_lowercase().contains(text)))
                })?;
                return Some((
                    c.name(),
                    json!({"seq": line.seq, "sender": line.sender, "text": line.text}),
                ));
            }
            Condition::Position { pos, radius } => {
                let p = self.body.pos;
                let d2: f64 = (0..3).map(|i| (p[i] - pos[i]).powi(2)).sum();
                d2 <= radius * radius
            }
            Condition::HealthBelow(h) => self.world.player.health < *h,
            Condition::EntityGone(r) => r.resolve(&self.world).is_none(),
            Condition::Idle => self.brain.direct_action().is_none(),
            Condition::GoalDone => !matches!(self.brain.state, GoalState::Active),
        };
        ok.then(|| (c.name(), Value::Null))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Condition, Until};
    use soulbot_brain::direct::EntityRef;

    #[test]
    fn parses_conditions() {
        let u = Until::parse(&json!({
            "chat_contains": "Hello", "position": [1, 2, 3], "radius": 2,
            "health_below": 5, "entity_gone": 12, "idle": true, "timeout": 100
        }))
        .unwrap();
        assert_eq!(u.timeout, 100);
        assert_eq!(
            u.any,
            vec![
                Condition::ChatContains("hello".into()),
                Condition::Position {
                    pos: [1.0, 2.0, 3.0],
                    radius: 2.0
                },
                Condition::HealthBelow(5.0),
                Condition::EntityGone(EntityRef::Id(12)),
                Condition::Idle,
            ]
        );
        let p = Until::parse(&json!({"position": {"x": 1, "y": 2, "z": 3}, "goal_done": true}))
            .unwrap();
        assert_eq!(p.timeout, 600);
        assert_eq!(p.any.len(), 2);
        assert_eq!(
            Until::parse_ticks(&json!({"ticks": 20})).unwrap().any,
            vec![Condition::Ticks(20)]
        );
    }

    #[test]
    fn rejects_bad_waits() {
        assert!(Until::parse(&json!({})).is_err());
        assert!(Until::parse(&json!({"idle": true, "timeout": 0})).is_err());
        assert!(Until::parse(&json!({"position": [1, 2]})).is_err());
        assert!(Until::parse_ticks(&json!({"ticks": 1_000_000})).is_err());
        assert!(Until::parse_ticks(&json!({})).is_err());
    }
}
