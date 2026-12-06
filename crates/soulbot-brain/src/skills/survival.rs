//! Staying alive: eating, fighting (sword, shield, bow), sleeping, respawning.

use soulbot_net::BlockPos;
use soulbot_net::out::Hand;
use soulbot_path::Goal as PathGoal;
use soulbot_world::slot;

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

/// Eats the best safe food until full or out of food.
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
        let best = inv
            .storage_slots()
            .map(|s| inv.get(s))
            .filter(|s| !s.is_empty() && util::safe_food_value(s.item) > 0)
            .max_by_key(|s| (util::safe_food_value(s.item), std::cmp::Reverse(s.item)))
            .map(|s| s.item);
        let Some(item) = best else {
            return Status::Failed("no food".to_owned());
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

/// Fights one entity: melee with the best weapon, the shield while waiting for the
/// cooldown, the bow from a distance.
#[derive(Debug)]
pub struct Fight {
    target: i32,
    last_attack: u64,
    walk: Option<GoTo>,
    replan_at: u64,
    blocking: bool,
    drawing: Option<u64>,
    started: u64,
}

impl Fight {
    pub fn new(target: i32) -> Self {
        Self {
            target,
            last_attack: 0,
            walk: None,
            replan_at: 0,
            blocking: false,
            drawing: None,
            started: 0,
        }
    }

    fn stop_using(&mut self, ctx: &mut Ctx<'_>) {
        if self.blocking || self.drawing.is_some() {
            ctx.out.act(Action::ReleaseUse);
            self.blocking = false;
            self.drawing = None;
        }
    }

    fn bow(&mut self, ctx: &mut Ctx<'_>, aim: [f64; 3], dist: f64) -> bool {
        let bow = soulbot_data::item("bow");
        let arrows = soulbot_data::item("arrow").map_or(0, |a| ctx.world.inventory.count(a));
        let Some(bow) = bow else { return false };
        if arrows == 0 || ctx.world.inventory.count(bow) == 0 || dist < 7.0 || dist > 30.0 {
            return false;
        }
        if util::hold(ctx, |i| i == bow) != Held::Ready {
            return true;
        }
        // Aim above the target to make up for the arrow's drop.
        let lift = dist * dist * 0.0045;
        ctx.out.look_at(ctx.body, [aim[0], aim[1] + lift, aim[2]]);
        ctx.out.controls.using_item = true;
        match self.drawing {
            None => {
                ctx.out.act(Action::UseItem(Hand::Main));
                self.drawing = Some(ctx.tick);
            }
            Some(at) if ctx.tick >= at + 22 => {
                ctx.out.act(Action::ReleaseUse);
                self.drawing = None;
            }
            Some(_) => {}
        }
        true
    }
}

impl Skill for Fight {
    fn name(&self) -> String {
        format!("fight {}", self.target)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if self.started == 0 {
            self.started = ctx.tick;
        }
        let Some(target) = ctx.world.entities.get(&self.target) else {
            self.stop_using(ctx);
            return Status::Done;
        };
        if ctx.tick > self.started + 1200 {
            self.stop_using(ctx);
            return Status::Failed("fight takes too long".to_owned());
        }
        let aim = target.center();
        let eye = ctx.body.eye();
        let dist = (0..3)
            .map(|i| (aim[i] - eye[i]).powi(2))
            .sum::<f64>()
            .sqrt();
        if self.bow(ctx, aim, dist) {
            return Status::Running;
        }
        ctx.out.look_at(ctx.body, aim);
        // Best melee weapon in hand.
        let inv = &ctx.world.inventory;
        let weapon = inv
            .storage_slots()
            .map(|s| inv.get(s).item)
            .filter(|&i| i != 0 && util::attack_damage(i) > 0.0)
            .max_by(|a, b| {
                util::attack_damage(*a)
                    .total_cmp(&util::attack_damage(*b))
                    .then(b.cmp(a))
            });
        if let Some(w) = weapon
            && util::hold(ctx, |i| i == w) == Held::Pending
        {
            return Status::Running;
        }
        let interval = util::attack_interval(ctx.world.inventory.main_hand().item);
        let ready = ctx.tick >= self.last_attack + interval;
        if dist <= 3.0 {
            if ready {
                self.stop_using(ctx);
                ctx.out.act(Action::Attack(self.target));
                self.last_attack = ctx.tick;
            } else if !self.blocking
                && soulbot_data::item("shield")
                    .is_some_and(|s| ctx.world.inventory.get(slot::OFFHAND).item == s)
            {
                ctx.out.act(Action::UseItem(Hand::Off));
                self.blocking = true;
            }
            if self.blocking {
                ctx.out.controls.using_item = true;
            }
            // Back off a little while waiting so the mob does not get the first hit.
            ctx.out.controls.forward = if ready { 0.5 } else { -0.3 };
            return Status::Running;
        }
        // Close in.
        let pos = BlockPos::containing(target.pos[0], target.pos[1] + 0.1, target.pos[2]);
        if self.walk.is_none() || ctx.tick >= self.replan_at {
            self.walk = Some(GoTo::new(PathGoal::Near(pos, 2.0), "target").walk_only());
            self.replan_at = ctx.tick + 10;
        }
        if let Some(w) = self.walk.as_mut()
            && w.tick(ctx) != Status::Running
        {
            self.walk = None;
        }
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        self.stop_using(ctx);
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
        if !util::in_reach(ctx.body.eye(), bed, 3.5) {
            let w = self
                .walk
                .get_or_insert_with(|| GoTo::new(PathGoal::Reach(bed, 3.0), "bed"));
            return match w.tick(ctx) {
                Status::Failed(e) => Status::Failed(e),
                _ => Status::Running,
            };
        }
        ctx.out.look_at(ctx.body, util::center(bed));
        ctx.out.act(Action::UseOn {
            hand: Hand::Main,
            pos: bed,
            face: soulbot_net::Face::Up,
            cursor: [0.5, 0.5, 0.5],
        });
        self.used_at = Some(ctx.tick);
        Status::Running
    }
}
