//! A water bucket against a long fall (knocked off a pillar or ledge, the end of a
//! levitation): the bucket in hand, the eyes on the ground below, the water poured onto it
//! just before the landing, and scooped up again once down. Like a player, only with what a
//! client can do: the bucket is used with the look on the ground within reach.

use soulbot_net::BlockPos;
use soulbot_net::out::Hand;
use soulbot_world::{BlockView, sight};

use crate::util::{self, Held};
use crate::{Action, Ctx, Skill, Status};

/// A fall longer than this hurts (Vanilla: three blocks are free, a heart per block more).
const HURTS: f64 = 4.0;
/// How far below the feet the ground is looked for.
const DEPTH: i32 = 64;
/// Ticks to wait for the water before scooping it up again.
const SETTLE: u32 = 4;

fn water_bucket() -> u16 {
    soulbot_data::item("water_bucket").unwrap_or(0)
}

/// The top of the first block with a collision shape below the feet (within [`DEPTH`]).
fn ground_below(ctx: &Ctx<'_>) -> Option<BlockPos> {
    let feet = ctx.world.feet();
    (1..=DEPTH).map(|d| feet.offset(0, -d, 0)).find(|&p| {
        ctx.world
            .state(p)
            .is_some_and(|s| !s.collision_shape().is_empty() || !s.fluid_state().is_empty())
    })
}

/// Whether the bot falls far enough to get hurt onto dry ground and carries a water bucket
/// (not in the Nether, where water boils away).
pub fn wanted(ctx: &Ctx<'_>) -> bool {
    let b = ctx.body;
    if b.on_ground || b.in_water || b.in_lava || b.velocity[1] > -0.3 || b.levitation.is_some() {
        return false;
    }
    if ctx.world.inventory.count(water_bucket()) == 0 || ctx.world.dimension.ends_with("the_nether")
    {
        return false;
    }
    let Some(ground) = ground_below(ctx) else {
        return false;
    };
    let dry = ctx
        .world
        .state(ground)
        .is_some_and(|s| s.fluid_state().is_empty());
    let drop = b.pos[1] - f64::from(ground.y + 1);
    dry && b.fall_distance + drop > HURTS
}

/// The clutch itself.
#[derive(Debug, Default)]
pub struct Clutch {
    /// Where the water went (the block above the ground).
    poured: Option<BlockPos>,
    settle: u32,
    scooped: bool,
}

impl Skill for Clutch {
    fn name(&self) -> String {
        "water bucket clutch".to_owned()
    }

    fn busy(&self) -> bool {
        true
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let landed = ctx.body.on_ground || ctx.body.in_water;
        if let Some(water) = self.poured.filter(|_| landed) {
            // Down: the water back into the bucket.
            if self.settle < SETTLE {
                self.settle += 1;
                return Status::Running;
            }
            if self.scooped || ctx.world.inventory.count(water_bucket()) > 0 {
                return Status::Done;
            }
            let Some(bucket) = soulbot_data::item("bucket") else {
                return Status::Done;
            };
            if util::hold(ctx, |i| i == bucket) != Held::Ready {
                return Status::Running;
            }
            let surface = [
                f64::from(water.x) + 0.5,
                f64::from(water.y) + 0.5,
                f64::from(water.z) + 0.5,
            ];
            ctx.out.look_at(ctx.body, surface);
            if ctx.aimed(5.0) {
                ctx.out.act(Action::UseItem(Hand::Main));
                self.scooped = true;
            }
            return Status::Running;
        }
        if landed {
            return Status::Done;
        }
        let Some(ground) = ground_below(ctx) else {
            return Status::Failed("no ground below".to_owned());
        };
        if util::hold(ctx, |i| i == water_bucket()) != Held::Ready {
            return Status::Running;
        }
        let top = [ctx.body.pos[0], f64::from(ground.y) + 1.0, ctx.body.pos[2]];
        ctx.out.look_at(ctx.body, top);
        let eye = ctx.body.eye();
        // Poured as soon as the ground is within reach (the server's ray from the eyes
        // has to meet it), with the look on it.
        if self.poured.is_none() && eye[1] - top[1] <= sight::BLOCK_REACH - 0.2 && ctx.aimed(5.0) {
            ctx.out.act(Action::UseItem(Hand::Main));
            self.poured = Some(ground.up());
        }
        Status::Running
    }
}
