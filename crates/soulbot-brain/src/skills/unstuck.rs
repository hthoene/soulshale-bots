//! Getting out of a hole, pit, pool or enclosed space like a player: a staircase dug up (or
//! a pillar of cheap blocks) to the rim, then a few steps away.

use soulbot_path::{Goal as PathGoal, escape_goal};

use super::GoTo;
use crate::util;
use crate::{Ctx, Skill, Status};

/// Longest an escape may take.
const MAX_TICKS: u32 = 2400;

#[derive(Debug, Default)]
pub struct Unstuck {
    walk: Option<GoTo>,
    /// The rim was reached; now away from the hole.
    out: bool,
    ticks: u32,
}

impl Skill for Unstuck {
    fn name(&self) -> String {
        "get unstuck".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        if self.ticks > MAX_TICKS {
            return Status::Failed("still stuck".to_owned());
        }
        let walk = self.walk.get_or_insert_with(|| {
            let feet = util::standing_block(ctx);
            let goal = if self.out {
                PathGoal::Away(feet, 3.0)
            } else {
                escape_goal(ctx.world, ctx.data, feet)
            };
            GoTo::new(goal, "out")
        });
        match walk.tick(ctx) {
            Status::Running => Status::Running,
            Status::Done if !self.out && matches!(walk.goal(), PathGoal::Y(_)) => {
                self.out = true;
                self.walk = None;
                Status::Running
            }
            other => other,
        }
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(w) = self.walk.as_mut() {
            w.cancel(ctx);
        }
    }
}
