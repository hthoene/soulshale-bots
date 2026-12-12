//! Stuck detection: is the bot still getting somewhere with its task? It watches the bot's
//! position, inventory, health, reflexes and decisions and names the first sign of a hang:
//! no progress for minutes, the same step failing again and again, a health spiral (low
//! health while fleeing and fighting by turns), repeated deaths, an action repeated without
//! any effect (the bot reports that one itself and drops the step).

use std::collections::VecDeque;

use serde_json::{Map, Value, json};

/// Ticks without moving away or a change of the inventory that count as no progress.
pub const NO_PROGRESS: u64 = 3 * 1200;
/// The window repeated decisions are counted in.
const WINDOW: u64 = 5 * 1200;
/// The same failed step this often in the window is a hang.
const SAME_FAILURE: usize = 4;
/// The same decision this often in the window without any item gained is a loop.
const SAME_DECISION: usize = 10;
/// Blocks the bot must get away from where it last made progress.
const MOVED: f64 = 8.0;
/// Health at or below which the bot is in danger.
const LOW_HEALTH: f64 = 6.0;
/// Ticks of low health with fleeing and fighting by turns that make a spiral.
const SPIRAL: u64 = 1200;
/// Reflex switches in that time that make it a spiral.
const SPIRAL_SWITCHES: usize = 4;
/// Deaths in one task that count as a hang.
const DEATHS: u32 = 3;
/// Log events kept for the report.
const KEEP: usize = 40;

/// A sign of a hang.
#[derive(Debug, Clone, PartialEq)]
pub struct Stuck {
    /// `no_progress`, `repeated_failure`, `path_failure`, `loop`, `health_spiral`, `deaths`,
    /// `action_loop`.
    pub cause: &'static str,
    pub detail: String,
}

/// What the watch sees of the bot at one poll.
#[derive(Debug, Clone, Default)]
pub struct Sample {
    /// Ticks into the task.
    pub ticks: u64,
    pub pos: Option<[f64; 3]>,
    pub health: f64,
    pub reflex: Option<String>,
    pub totals: Map<String, Value>,
}

#[derive(Debug, Default)]
pub struct Watch {
    anchor: Option<([f64; 3], u64)>,
    totals: Option<Map<String, Value>>,
    changed_at: u64,
    low_since: Option<u64>,
    /// (ticks into the task, kind, text), newest last.
    events: VecDeque<(u64, String, String)>,
    pub deaths: u32,
    now: u64,
    /// The bot's last report of an action repeated without effect, not yet a sign.
    hang: Option<String>,
}

/// A decision text without its parenthesised parts (node counts, ticks), so the same step on
/// the same target matches itself.
fn key(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0u32;
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.trim().to_owned()
}

impl Watch {
    /// Starts over (a new task, or after a recovery): what happened before does not count.
    pub fn reset(&mut self, ticks: u64) {
        let deaths = self.deaths;
        *self = Self {
            changed_at: ticks,
            now: ticks,
            deaths,
            ..Self::default()
        };
    }

    /// A log event of the bot.
    pub fn event(&mut self, kind: &str, text: &str) {
        match kind {
            "death" => self.deaths += 1,
            "hang" => self.hang = Some(text.to_owned()),
            _ => {}
        }
        self.events
            .push_back((self.now, kind.to_owned(), text.to_owned()));
        while self.events.len() > 4 * KEEP {
            self.events.pop_front();
        }
    }

    /// The last log events, oldest first (for the report).
    pub fn recent(&self) -> Vec<Value> {
        let skip = self.events.len().saturating_sub(KEEP);
        self.events
            .iter()
            .skip(skip)
            .map(|(t, k, x)| json!({"ticks": t, "kind": k, "text": x}))
            .collect()
    }

    /// Takes a sample; returns a sign of a hang if there is one.
    pub fn sample(&mut self, s: &Sample) -> Option<Stuck> {
        self.now = s.ticks;
        let now = s.ticks;
        if let Some(p) = s.pos {
            match self.anchor {
                Some((a, _)) if dist(a, p) <= MOVED => {}
                _ => self.anchor = Some((p, now)),
            }
        }
        if self.totals.as_ref() != Some(&s.totals) {
            if self.totals.is_some() {
                self.changed_at = now;
            }
            self.totals = Some(s.totals.clone());
        }
        let resting = matches!(s.reflex.as_deref(), Some("shelter" | "sleep"));
        if resting {
            // Sitting out the night in a shelter or a bed is progress of its own.
            self.changed_at = now;
        }
        if let Some(detail) = self.hang.take() {
            return Some(Stuck {
                cause: "action_loop",
                detail,
            });
        }
        if self.deaths >= DEATHS {
            return Some(Stuck {
                cause: "deaths",
                detail: format!("{} deaths in this task", self.deaths),
            });
        }
        if let Some(st) = self.spiral(s) {
            return Some(st);
        }
        if let Some(st) = self.repeats() {
            return Some(st);
        }
        let moved_at = self.anchor.map_or(now, |(_, t)| t);
        let since = now.saturating_sub(moved_at.max(self.changed_at));
        (since >= NO_PROGRESS).then(|| Stuck {
            cause: "no_progress",
            detail: format!(
                "no {MOVED} blocks away and no item gained or used for {} s",
                since / 20
            ),
        })
    }

    fn spiral(&mut self, s: &Sample) -> Option<Stuck> {
        if s.health > LOW_HEALTH || s.health <= 0.0 {
            self.low_since = None;
            return None;
        }
        let since = *self.low_since.get_or_insert(s.ticks);
        if s.ticks.saturating_sub(since) < SPIRAL {
            return None;
        }
        let switches = self
            .events
            .iter()
            .filter(|(t, k, x)| *t >= since && k == "decision" && x.starts_with("reflex "))
            .count();
        (switches >= SPIRAL_SWITCHES).then(|| Stuck {
            cause: "health_spiral",
            detail: format!(
                "health at most {LOW_HEALTH} for {} s with {switches} reflex switches",
                s.ticks.saturating_sub(since) / 20
            ),
        })
    }

    fn repeats(&self) -> Option<Stuck> {
        let from = self.now.saturating_sub(WINDOW);
        let recent: Vec<(String, &str)> = self
            .events
            .iter()
            .filter(|(t, k, _)| *t >= from && (k == "decision" || k == "note"))
            .map(|(_, _, x)| (key(x), x.as_str()))
            .collect();
        // Moving on (exploring, travelling) is getting somewhere even when the same step
        // starts again and again.
        let gained = self.changed_at >= from || self.anchor.is_some_and(|(_, t)| t >= from);
        for (i, (k, text)) in recent.iter().enumerate() {
            // Count each step once, at its first occurrence.
            if recent[..i].iter().any(|(x, _)| x == k) {
                continue;
            }
            let n = recent.iter().filter(|(x, _)| x == k).count();
            let failure = k.contains("failed") || k.contains("no path");
            if failure && n >= SAME_FAILURE {
                let cause = if k.contains("no path") {
                    "path_failure"
                } else {
                    "repeated_failure"
                };
                return Some(Stuck {
                    cause,
                    detail: format!("{n}× in {} s: {text}", WINDOW / 20),
                });
            }
            if !gained && n >= SAME_DECISION {
                return Some(Stuck {
                    cause: "loop",
                    detail: format!("{n}× in {} s, nothing gained: {text}", WINDOW / 20),
                });
            }
        }
        None
    }
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::{Sample, Watch};

    #[test]
    fn a_hang_the_bot_reports_is_an_action_loop() {
        let mut w = Watch::default();
        let s = Sample {
            ticks: 100,
            pos: Some([0.0, 64.0, 0.0]),
            health: 20.0,
            ..Sample::default()
        };
        assert_eq!(w.sample(&s), None);
        w.event("hang", "10 attacks on cod 5 in 6 s without a damage event");
        let st = w.sample(&s).expect("a sign of a hang");
        assert_eq!(st.cause, "action_loop");
        assert!(st.detail.starts_with("10 attacks"));
        assert_eq!(w.sample(&s), None, "reported once");
    }
}
