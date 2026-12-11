//! Direct control from the API: direct actions and their answers, reflex switches, the
//! humanlike layer and looking at entities.

use serde_json::{Value, json};
use soulbot_brain::direct::{Direct, EntityRef};
use soulbot_brain::{Ctx, Output, Status};
use tokio::sync::oneshot;

use super::Bot;
use super::human::Human;

/// Where the answer of a direct action goes.
pub(super) type Reply = oneshot::Sender<Result<Value, String>>;

impl Bot {
    /// Orders a direct action. With `wait` the answer comes when it ended.
    pub(super) fn direct(&mut self, d: Direct, wait: bool, tx: Reply) -> Result<(), String> {
        let mut out = Output::default();
        let r = {
            let mut ctx = Ctx {
                world: &self.world,
                body: &self.body,
                data: &self.shared.data,
                rng: &mut self.rng,
                tick: self.tick,
                out: &mut out,
                keep: &[],
                avoid: &[],
                avoid_mobs: &[],
                head: self.human.as_ref().and_then(|h| h.shown()),
            };
            self.brain.order(d, &mut ctx)
        };
        for a in &out.actions {
            self.action(a)?;
        }
        match r {
            Err(e) => {
                let _ = tx.send(Err(e));
            }
            Ok(None) => {
                let _ = tx.send(Ok(json!({"status": "done", "tick": self.tick})));
            }
            Ok(Some(_)) if wait => self.replies.push_back(Some(tx)),
            Ok(Some(name)) => {
                let _ = tx.send(Ok(json!({"started": name, "tick": self.tick})));
                self.replies.push_back(None);
            }
        }
        self.answer_direct();
        Ok(())
    }

    /// Answers and logs the direct actions that ended (they end in the order they started).
    pub(super) fn answer_direct(&mut self) {
        for r in self.brain.take_direct_results() {
            let (status, reason) = match &r.status {
                Status::Failed(why) => ("failed", Some(why.clone())),
                _ => ("done", None),
            };
            self.log(
                "action",
                match &reason {
                    Some(why) => format!("{status}: {}: {why}", r.action),
                    None => format!("{status}: {}", r.action),
                },
            );
            let v = json!({
                "action": r.action,
                "status": status,
                "reason": reason,
                "started": r.started,
                "ended": r.ended,
            });
            if let Some(Some(tx)) = self.replies.pop_front() {
                let _ = tx.send(Ok(v));
            }
        }
    }

    pub(super) fn set_reflexes(&mut self, spec: &Value) -> Result<Value, String> {
        let s = self.brain.reflexes.switches.apply(spec)?;
        self.brain.reflexes.switches = s;
        Ok(json!({"reflexes": s.names()}))
    }

    pub(super) fn set_humanlike(&mut self, on: bool) {
        self.brain.humanlike = on;
        match (&self.human, on) {
            (None, true) => self.human = Some(Box::new(Human::new(self.cfg.seed))),
            (Some(_), false) => self.human = None,
            _ => {}
        }
    }

    pub(super) fn look_at_entity(&mut self, r: &EntityRef) -> Result<String, String> {
        let e = r
            .resolve(&self.world)
            .ok_or_else(|| format!("{r} is not in view"))?;
        let target = [e.pos[0], e.pos[1] + e.height() * 0.85, e.pos[2]];
        let text = format!("looking at {} {}", e.name(), e.id);
        self.look_override = Some(soulbot_physics::look_angles(self.body.eye(), target));
        Ok(text)
    }
}
