//! The End portal room: eyes of ender into the frames that have none, until the portal
//! opens, then (when asked) into the portal. A player stands in the room's ring and fills
//! one frame after the other from where each is in reach and in view.

use serde_json::{Value, json};
use soulbot_data::{BlockState, GameData};
use soulbot_net::BlockPos;
use soulbot_net::out::Hand;
use soulbot_path::Goal as PathGoal;
use soulbot_world::BlockView;

use crate::skills::{GoTo, UsePortal};
use crate::util::{self, Held};
use crate::{Ctx, Goal, Plan, Skill, Status};

/// How far frames are looked for (a portal room is about 11 blocks across).
const SIGHT: i32 = 20;
/// Failed steps in a row after which the goal gives up.
const MAX_FAILS: u32 = 6;

fn frame_block() -> Option<u16> {
    soulbot_data::block("end_portal_frame")
}

fn has_eye(s: BlockState) -> bool {
    s.value_by_name("eye").is_some_and(|v| v == "true")
}

/// The goal `end_portal`.
#[derive(Debug)]
pub struct EndPortal {
    enter: bool,
    filled: u32,
    fails: u32,
    entering: bool,
}

impl EndPortal {
    pub fn new(v: &Value) -> Self {
        Self {
            enter: v.get("enter").and_then(Value::as_bool).unwrap_or(false),
            filled: 0,
            fails: 0,
            entering: false,
        }
    }
}

impl Goal for EndPortal {
    fn name(&self) -> String {
        format!("end portal ({} eyes set)", self.filled)
    }

    fn expects_progress(&self) -> bool {
        true
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if self.entering {
            return if ctx.world.dimension.ends_with("the_end") {
                Plan::Done
            } else {
                Plan::Failed("the portal did not take the bot".to_owned())
            };
        }
        if self.fails >= MAX_FAILS {
            return Plan::Failed(format!("{MAX_FAILS} failed steps in a row"));
        }
        let Some(frame) = frame_block() else {
            return Plan::Failed("no end_portal_frame in the data".to_owned());
        };
        let feet = ctx.world.feet();
        let open = soulbot_data::block("end_portal").is_some_and(|portal| {
            !ctx.world
                .find_blocks(feet, SIGHT, 1, |s| s.block().0 == portal)
                .is_empty()
        });
        if open {
            if !self.enter {
                return Plan::Done;
            }
            self.entering = true;
            return Plan::Skill(Box::new(UsePortal::default()));
        }
        let frames = ctx
            .world
            .find_blocks(feet, SIGHT, 12, |s| s.block().0 == frame);
        if frames.is_empty() {
            return Plan::Failed("no End portal frames in view".to_owned());
        }
        let empty = frames
            .iter()
            .copied()
            .find(|&p| ctx.world.state(p).is_some_and(|s| !has_eye(s)));
        let Some(target) = empty else {
            // All frames carry an eye and no portal shows yet: the server sends it next.
            return Plan::Wait;
        };
        let eye = soulbot_data::item("ender_eye").unwrap_or(u16::MAX);
        if ctx.world.inventory.count(eye) == 0 {
            return Plan::Failed(format!(
                "no eyes of ender left, {} frames still empty",
                frames
                    .iter()
                    .filter(|&&p| ctx.world.state(p).is_some_and(|s| !has_eye(s)))
                    .count()
            ));
        }
        Plan::Skill(Box::new(FillFrame::new(target, eye)))
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        match status {
            Status::Done if skill.starts_with("fill frame") => {
                self.filled += 1;
                self.fails = 0;
            }
            Status::Done | Status::Running => {}
            Status::Failed(_) => self.fails += 1,
        }
    }

    fn keeps(&self, _data: &GameData) -> Vec<u16> {
        soulbot_data::item("ender_eye").into_iter().collect()
    }

    fn plan(&self) -> Option<Value> {
        Some(json!({"eyes_set": self.filled, "enter": self.enter}))
    }
}

/// Puts an eye of ender into the frame at `pos`: walks to where it is in reach and in view,
/// holds an eye and right-clicks the frame's top.
#[derive(Debug)]
pub struct FillFrame {
    pos: BlockPos,
    eye: u16,
    walk: Option<GoTo>,
    tries: u32,
    wait: u32,
    aim_wait: u32,
}

impl FillFrame {
    pub fn new(pos: BlockPos, eye: u16) -> Self {
        Self {
            pos,
            eye,
            walk: None,
            tries: 0,
            wait: 0,
            aim_wait: 0,
        }
    }
}

impl Skill for FillFrame {
    fn name(&self) -> String {
        format!("fill frame at {}", self.pos)
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(w) = self.walk.as_mut() {
            w.cancel(ctx);
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let Some(state) = ctx.world.state(self.pos) else {
            return Status::Failed("not loaded".to_owned());
        };
        if has_eye(state) {
            return Status::Done;
        }
        if frame_block() != Some(state.block().0) {
            return Status::Failed(format!("{} is no End portal frame", self.pos));
        }
        if self.wait > 0 {
            self.wait -= 1;
            return Status::Running;
        }
        if !util::in_reach(ctx.body.eye(), self.pos, 4.0)
            || util::block_aim(ctx, self.pos).is_none()
        {
            let pos = self.pos;
            let w = self
                .walk
                .get_or_insert_with(|| GoTo::new(PathGoal::Reach(pos, 3.5), pos.to_string()));
            return match w.tick(ctx) {
                Status::Failed(e) => Status::Failed(e),
                Status::Done if util::block_aim(ctx, pos).is_none() => {
                    Status::Failed(format!("the frame at {pos} is not in view"))
                }
                Status::Done => {
                    self.walk = None;
                    Status::Running
                }
                Status::Running => Status::Running,
            };
        }
        let eye = self.eye;
        match util::hold(ctx, |i| i == eye) {
            Held::Ready => {}
            Held::Pending => return Status::Running,
            Held::Missing => return Status::Failed("no eye of ender".to_owned()),
        }
        let Some(hit) = util::block_aim(ctx, self.pos) else {
            return Status::Running;
        };
        ctx.out.look_at(ctx.body, hit.point);
        if !util::aim_first(ctx, util::AIM_DEGREES, &mut self.aim_wait) {
            return Status::Running;
        }
        self.tries += 1;
        if self.tries > 5 {
            return Status::Failed("the frame took no eye".to_owned());
        }
        util::click_on(ctx, &hit, Hand::Main);
        self.wait = 6;
        Status::Running
    }
}

/// Registers the goal type `end_portal`.
pub fn register(r: &mut crate::GoalRegistry) {
    r.register(
        "end_portal",
        "In the End portal room: put eyes of ender into the frames that have none until the portal opens; {enter?: true} then walks into it.",
        |v| Ok(Box::new(EndPortal::new(v))),
    );
}
