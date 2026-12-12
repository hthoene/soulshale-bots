//! Staying alive: eating, sleeping, respawning (fighting is in `combat`).

use soulbot_net::BlockPos;
use soulbot_net::out::Hand;
use soulbot_path::Goal as PathGoal;

use super::movement::GoTo;
use crate::util::{self, Held};
use crate::{Action, Ctx, Skill, Status};

/// Does nothing for a number of ticks.
#[derive(Debug)]
pub struct Wait {
    left: u32,
    why: String,
}

impl Wait {
    pub fn new(ticks: u32, why: impl Into<String>) -> Self {
        Self {
            left: ticks,
            why: why.into(),
        }
    }
}

impl Skill for Wait {
    fn name(&self) -> String {
        format!("wait ({})", self.why)
    }

    fn tick(&mut self, _ctx: &mut Ctx<'_>) -> Status {
        if self.left == 0 {
            return Status::Done;
        }
        self.left -= 1;
        Status::Running
    }
}

/// Clicks "respawn" after death.
#[derive(Debug, Default)]
pub struct Respawn {
    ticks: u32,
}

impl Skill for Respawn {
    fn name(&self) -> String {
        "respawn".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        if !ctx.world.player.dead {
            return Status::Done;
        }
        // Like a player reading the death screen for a second.
        if self.ticks % 40 == 20 {
            ctx.out.act(Action::Respawn);
        }
        Status::Running
    }
}

/// Eats the best safe food until full or out of food; emergency food only when hunger is bad
/// and nothing else is left.
#[derive(Debug, Default)]
pub struct Eat {
    using_since: Option<u64>,
    food_before: i32,
    count_before: u32,
    item: u16,
}

impl Skill for Eat {
    fn name(&self) -> String {
        "eat".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        // Swimming, a meal keeps the head above water (sinking would end it half-eaten).
        ctx.out.controls.jump = ctx.body.in_water;
        let inv = &ctx.world.inventory;
        if let Some(since) = self.using_since {
            ctx.out.controls.using_item = true;
            let done = ctx.world.player.food > self.food_before
                || inv.count(self.item) < self.count_before;
            if done {
                self.using_since = None;
                return if ctx.world.player.food >= 20 {
                    Status::Done
                } else {
                    Status::Running
                };
            }
            if ctx.tick > since + 80 {
                ctx.out.act(Action::ReleaseUse);
                return Status::Failed("eating did not finish".to_owned());
            }
            return Status::Running;
        }
        if ctx.world.player.food >= 20 {
            return Status::Done;
        }
        // Safe food; emergency food (rotten flesh, …) only when nothing else is left.
        let Some(item) = util::food_to_eat(ctx.world) else {
            // Emergency food stops once the worst hunger is gone.
            return if self.item != 0 {
                Status::Done
            } else {
                Status::Failed("no food".to_owned())
            };
        };
        match util::hold(ctx, |i| i == item) {
            Held::Ready => {}
            Held::Pending => return Status::Running,
            Held::Missing => return Status::Failed("no food".to_owned()),
        }
        self.item = item;
        self.food_before = ctx.world.player.food;
        self.count_before = ctx.world.inventory.count(item);
        ctx.out.act(Action::UseItem(Hand::Main));
        ctx.out.controls.using_item = true;
        self.using_since = Some(ctx.tick);
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if self.using_since.is_some() {
            ctx.out.act(Action::ReleaseUse);
        }
    }
}

/// `Pose.SLEEPING`.
const SLEEPING_POSE: i32 = 2;

/// Sleeps in a bed nearby (or one from the inventory) until morning.
#[derive(Debug, Default)]
pub struct Sleep {
    bed: Option<BlockPos>,
    walk: Option<GoTo>,
    used_at: Option<u64>,
    placing: Option<super::place::PlaceNearby>,
}

impl Skill for Sleep {
    fn name(&self) -> String {
        "sleep".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if !ctx.world.is_night() {
            return Status::Done;
        }
        if let Some(at) = self.used_at {
            // Sleeping (pose 2) until the night is skipped; the server refuses with a message
            // (monsters nearby, too far, occupied) and the pose stays.
            if ctx.world.player.pose == SLEEPING_POSE {
                return if ctx.tick > at + 2400 {
                    Status::Done
                } else {
                    Status::Running
                };
            }
            if ctx.tick > at + 20 {
                let why = ctx
                    .world
                    .chat
                    .iter()
                    .rev()
                    .find(|l| l.tick >= at)
                    .map_or_else(
                        || "the bed refused".to_owned(),
                        |l| format!("the bed refused: {}", l.text),
                    );
                return Status::Failed(why);
            }
            return Status::Running;
        }
        if self.bed.is_none() {
            let beds = ctx.data.block_tags.get("minecraft:beds");
            self.bed = ctx
                .world
                .find_blocks(ctx.world.feet(), 32, 1, |s| {
                    beds.binary_search(&s.block().0).is_ok()
                })
                .first()
                .copied();
        }
        let Some(bed) = self.bed else {
            let beds = ctx.data.item_tags.get("minecraft:beds");
            let item = ctx.world.inventory.find(|i| beds.binary_search(&i).is_ok());
            let Some(slot) = item else {
                return Status::Failed("no bed".to_owned());
            };
            let item = ctx.world.inventory.get(slot).item;
            let p = self
                .placing
                .get_or_insert_with(|| super::place::PlaceNearby::new(item));
            return match p.tick(ctx) {
                Status::Done => {
                    self.bed = p.placed;
                    Status::Running
                }
                other => other,
            };
        };
        let hit = util::block_aim(ctx, bed);
        let Some(hit) = hit.filter(|_| util::in_reach(ctx.body.eye(), bed, 3.5)) else {
            let w = self
                .walk
                .get_or_insert_with(|| GoTo::new(PathGoal::Reach(bed, 3.0), "bed"));
            return match w.tick(ctx) {
                Status::Failed(e) => Status::Failed(e),
                Status::Done if hit.is_none() => Status::Failed(format!("{bed} is not in view")),
                _ => Status::Running,
            };
        };
        util::click_on(ctx, &hit, Hand::Main);
        self.used_at = Some(ctx.tick);
        Status::Running
    }
}
