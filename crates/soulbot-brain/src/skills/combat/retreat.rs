//! Getting away from mobs: run (sprinting) where the ground is safe and the mobs are not,
//! shield up when one is close and there is no way out.

use soulbot_net::BlockPos;
use soulbot_world::{BlockView, World};

use super::{gear, is_threat};
use crate::{Action, Ctx, Skill, Status};

/// Ticks without getting farther away before the bot counts as cornered.
const CORNERED_AFTER: u32 = 30;

/// Whether the bot can take a step from `from` in direction `(dx, dz)` (unit): no wall it
/// cannot jump, a floor at most three blocks down, no lava, fire or (when `dry`) water.
pub fn safe_step(world: &World, from: [f64; 3], dx: f64, dz: f64, dry: bool) -> bool {
    let at = |d: f64| BlockPos::containing(from[0] + dx * d, from[1] + 0.01, from[2] + dz * d);
    [0.8, 1.6].into_iter().all(|d| {
        let p = at(d);
        let solid = |p: BlockPos| {
            world
                .state(p)
                .is_some_and(|s| !s.collision_shape().is_empty())
        };
        let bad = |p: BlockPos| {
            world.state(p).is_none_or(|s| {
                let n = soulbot_data::block_name(s.block().0);
                matches!(
                    n,
                    "lava"
                        | "fire"
                        | "soul_fire"
                        | "cactus"
                        | "magma_block"
                        | "sweet_berry_bush"
                        | "powder_snow"
                ) || (dry && !s.fluid_state().is_empty())
            })
        };
        // A one-block step can be jumped; two blocks are a wall.
        let wall = solid(p.offset(0, 1, 0)) && (solid(p) || solid(p.offset(0, 2, 0)));
        if wall || bad(p) {
            return false;
        }
        let floor = (0..=3)
            .map(|dy| p.offset(0, -dy, 0))
            .find(|q| solid(*q) || bad(*q));
        floor.is_some_and(|q| !bad(q) && !bad(q.offset(0, 1, 0)))
    })
}

/// Where the bot's feet are for judging steps: its position, or in a jump the ground under
/// it (from the top of a jump, the top of a two-block wall looks like a step).
pub fn ground_pos(world: &World, pos: [f64; 3], on_ground: bool) -> [f64; 3] {
    if on_ground {
        return pos;
    }
    let feet = BlockPos::containing(pos[0], pos[1] + 0.01, pos[2]);
    (0..=2)
        .map(|d| feet.offset(0, -d, 0))
        .find(|q| {
            world
                .state(q.offset(0, -1, 0))
                .is_some_and(|s| !s.collision_shape().is_empty())
        })
        .map_or(pos, |q| [pos[0], f64::from(q.y), pos[2]])
}

/// The direction to run: away from the threats, the safest open way nearest to that.
pub fn escape_dir(
    world: &World,
    me: [f64; 3],
    threats: &[[f64; 3]],
    dry: bool,
) -> Option<(f64, f64)> {
    let mut away = (0.0, 0.0);
    for t in threats {
        let (dx, dz) = (me[0] - t[0], me[2] - t[2]);
        let d2 = (dx * dx + dz * dz).max(0.25);
        away.0 += dx / d2;
        away.1 += dz / d2;
    }
    let len = (away.0 * away.0 + away.1 * away.1).sqrt();
    let (ax, az) = if len < 1e-6 {
        (0.0, 1.0)
    } else {
        (away.0 / len, away.1 / len)
    };
    (0..16)
        .map(|i| {
            let a = f64::from(i) * std::f64::consts::TAU / 16.0;
            (a.cos(), a.sin())
        })
        .filter(|&(dx, dz)| dx * ax + dz * az > -0.2 && safe_step(world, me, dx, dz, dry))
        .max_by(|a, b| (a.0 * ax + a.1 * az).total_cmp(&(b.0 * ax + b.1 * az)))
}

/// Runs from a mob until it is `distance` away (and from other threats on the way).
#[derive(Debug)]
pub struct Retreat {
    from: i32,
    distance: f64,
    best: f64,
    stalled: u32,
    blocking: bool,
}

impl Retreat {
    pub fn new(from: i32, distance: f64) -> Self {
        Self {
            from,
            distance,
            best: 0.0,
            stalled: 0,
            blocking: false,
        }
    }

    fn release(&mut self, ctx: &mut Ctx<'_>) {
        if self.blocking {
            ctx.out.act(Action::ReleaseUse);
            self.blocking = false;
        }
    }
}

impl Skill for Retreat {
    fn name(&self) -> String {
        format!("retreat from {}", self.from)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let me = ctx.body.pos;
        let Some(src) = ctx.world.entities.get(&self.from) else {
            self.release(ctx);
            return Status::Done;
        };
        let d = src.dist_sq(me).sqrt();
        if d >= self.distance {
            self.release(ctx);
            return Status::Done;
        }
        if d > self.best + 0.05 {
            self.best = d;
            self.stalled = 0;
        } else {
            self.stalled += 1;
        }
        let threats: Vec<[f64; 3]> = ctx
            .world
            .nearby_entities(self.distance, |e| {
                e.id == self.from || is_threat(e, ctx.world, ctx.tick)
            })
            .iter()
            .map(|e| e.pos)
            .collect();
        let close = d < 3.0;
        let ground = ground_pos(ctx.world, me, ctx.body.on_ground);
        let dir = escape_dir(ctx.world, ground, &threats, !ctx.body.in_water);
        if self.stalled > CORNERED_AFTER * 2 {
            // Cornered: running does not help any more, fighting back does.
            self.release(ctx);
            return Status::Failed("cornered".to_owned());
        }
        if (dir.is_none() || self.stalled > CORNERED_AFTER) && close && gear::has_shield(ctx.world)
        {
            // Nowhere to go: face it behind the shield.
            ctx.out.look_at(ctx.body, src.center());
            if !self.blocking {
                ctx.out.act(Action::UseItem(soulbot_net::out::Hand::Off));
                self.blocking = true;
            }
            ctx.out.controls.using_item = true;
            ctx.out.controls.forward = -1.0;
            return Status::Running;
        }
        self.release(ctx);
        let Some((dx, dz)) = dir else {
            return Status::Running;
        };
        ctx.out.look_at(
            ctx.body,
            [me[0] + dx * 8.0, ctx.body.eye()[1], me[2] + dz * 8.0],
        );
        let c = &mut ctx.out.controls;
        c.forward = 1.0;
        c.sprint = ctx.world.player.food > 6;
        c.jump = ctx.body.horizontal_collision || ctx.body.in_water;
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        self.release(ctx);
    }
}
