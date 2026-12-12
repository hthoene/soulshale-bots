//! A way down through the sea floor, like a player who dives: on the bottom three blocks
//! are dug out and the top of the hole is closed above the head against its walls, so the
//! water in it drains and the way on down is dry. The air is counted: a dive that runs out of it is given up and the bot swims up;
//! the next dive goes on with what is dug already.

use soulbot_net::BlockPos;
use soulbot_path::{is_water, passable};
use soulbot_world::BlockView;

use super::{Digger, Place};
use crate::util;
use crate::{Ctx, Skill, Status};

/// Ticks of air under water (Vanilla's air supply).
const AIR: u32 = 300;
/// Ticks of drowning (a hit of 2 every second) a dive may cost, the way up included: a dive
/// to a deep sea floor and the digging there take about all the air.
const DROWN_TOLERANCE: u32 = 80;
/// Blocks a player rises per tick swimming up (jump held), a little below the real speed.
const RISE_PER_TICK: f64 = 0.17;
/// Health below which a dive is given up at once.
const LOW_HEALTH: f32 = 12.0;
/// Ticks breathing with the head above water before a dive (air comes back 4 per tick).
const BREATHE: u32 = 60;
/// Ticks the whole shaft may take.
const LIMIT: u32 = 3000;
/// Ticks the water in the closed hole may take to drain.
const DRAIN: u32 = 100;

/// Digs a dry way down through the sea floor at a column.
#[derive(Debug)]
pub struct SeaShaft {
    x: i32,
    z: i32,
    /// The top block of the sea floor at the column.
    floor: Option<i32>,
    /// Ticks the eyes have been under water in a row.
    under: u32,
    /// Ticks still to breathe at the surface before the dive.
    breathe: u32,
    dig: Option<Digger>,
    place: Option<Place>,
    ticks: u32,
    sealed_at: Option<u32>,
}

impl SeaShaft {
    /// After a dive that ran out of air: a breath at the surface first.
    #[must_use]
    pub fn after_dive(mut self) -> Self {
        self.breathe = BREATHE;
        self
    }

    pub fn new(x: i32, z: i32) -> Self {
        Self {
            x,
            z,
            floor: None,
            under: 0,
            breathe: 0,
            dig: None,
            place: None,
            ticks: 0,
            sealed_at: None,
        }
    }

    /// The top solid block below the water at the column, under `from`.
    fn find_floor(&self, ctx: &Ctx<'_>, from: i32) -> Option<i32> {
        let w = ctx.world;
        (w.min_y..=from).rev().find(|&y| {
            w.state(BlockPos::new(self.x, y, self.z))
                .is_some_and(|s| !passable(s) && !is_water(s))
        })
    }

    /// Over the column: drift there while sinking.
    fn centre(&self, ctx: &mut Ctx<'_>) -> bool {
        let p = ctx.body.pos;
        let (dx, dz) = (
            f64::from(self.x) + 0.5 - p[0],
            f64::from(self.z) + 0.5 - p[2],
        );
        if dx.hypot(dz) <= 0.3 {
            return true;
        }
        #[allow(clippy::cast_possible_truncation, reason = "an angle")]
        let yaw = (-dx).atan2(dz).to_degrees() as f32;
        ctx.out.steer(yaw);
        ctx.out.controls.forward = 0.5;
        false
    }

    /// Ticks the swim up from here takes.
    fn rise_ticks(ctx: &Ctx<'_>) -> u32 {
        let eye = ctx.body.eye();
        let (x, z) = (
            soulbot_net::floor_i32(eye[0]),
            soulbot_net::floor_i32(eye[2]),
        );
        let mut top = soulbot_net::floor_i32(eye[1]);
        while top < ctx.world.min_y + ctx.world.height
            && ctx
                .world
                .state(BlockPos::new(x, top, z))
                .is_some_and(is_water)
        {
            top += 1;
        }
        let height = (f64::from(top) - eye[1]).max(0.0);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a few hundred ticks at most"
        )]
        let t = (height / RISE_PER_TICK).ceil() as u32;
        t
    }
}

impl Skill for SeaShaft {
    fn name(&self) -> String {
        format!(
            "dig a dry shaft through the sea floor at {} {}",
            self.x, self.z
        )
    }

    fn holds_breath(&self) -> bool {
        self.breathe == 0 && self.sealed_at.is_none()
    }

    fn busy(&self) -> bool {
        self.dig.as_ref().is_some_and(Digger::started)
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(d) = self.dig.take() {
            d.abort(ctx);
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        if self.ticks > LIMIT {
            return Status::Failed("the shaft through the sea floor takes too long".to_owned());
        }
        let feet = ctx.world.feet();
        let Some(floor) = self.floor.or_else(|| self.find_floor(ctx, feet.y)) else {
            return Status::Failed("no sea floor below".to_owned());
        };
        self.floor = Some(floor);
        // In the closed hole: done once the water in it has drained.
        if let Some(at) = self.sealed_at {
            if !ctx.body.in_water {
                return Status::Done;
            }
            if self.ticks > at + DRAIN {
                return Status::Failed("the water in the shaft does not drain".to_owned());
            }
            return Status::Running;
        }
        if self.breathe > 0 {
            // A deep breath first, the head above water (the reflex brings it up).
            if !ctx.body.eyes_in_water {
                self.breathe -= 1;
            }
            ctx.out.controls.jump = ctx.body.in_water;
            return Status::Running;
        }
        self.under = if ctx.body.eyes_in_water {
            self.under + 1
        } else {
            0
        };
        if self.under + Self::rise_ticks(ctx) > AIR + DROWN_TOLERANCE
            || ctx.world.player.health < LOW_HEALTH
        {
            // Up for air (the reflex swims up); the work done stays for the next dive.
            if let Some(d) = self.dig.take() {
                d.abort(ctx);
            }
            return Status::Failed("out of air on the sea floor".to_owned());
        }
        let Some(item) = util::cheapest_scaffold(ctx.world, ctx.keep) else {
            return Status::Failed("no block to close the shaft with".to_owned());
        };
        // The top of the hole, closed against its walls once the bot is two below it.
        let lid = BlockPos::new(self.x, floor, self.z);
        if let Some(p) = self.place.as_mut() {
            match p.tick(ctx) {
                Status::Running => return Status::Running,
                Status::Done => {
                    self.place = None;
                    ctx.out
                        .decide("sea shaft: closed above the head".to_owned());
                    self.sealed_at = Some(self.ticks);
                    return Status::Running;
                }
                Status::Failed(e) => return Status::Failed(format!("sea shaft: {e}")),
            }
        }
        if let Some(d) = self.dig.as_mut() {
            match d.tick(ctx) {
                Status::Running => return Status::Running,
                Status::Done => self.dig = None,
                Status::Failed(e) => return Status::Failed(format!("sea shaft: {e}")),
            }
        }
        // Down to the floor over the column, and each block dug only standing (digging
        // afloat is five times slower).
        let over = self.centre(ctx);
        if feet.y > floor + 1 || !ctx.body.on_ground {
            ctx.out.controls.sneak = true;
            return Status::Running;
        }
        if !over {
            return Status::Running;
        }
        if feet.y >= floor - 1 {
            self.dig = Some(Digger::new(feet.down()));
            return Status::Running;
        }
        self.place = Some(Place::new(lid, item));
        Status::Running
    }
}
