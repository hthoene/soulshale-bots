//! Player movement like the Vanilla client (`LivingEntity.aiStep`/`travel`, `Entity.move`):
//! input, jumping, walking and sprinting with block friction, gravity and air drag, swimming
//! in water and lava, climbing, step-up and axis-by-axis collision with the blocks' collision
//! shapes. The result is what the client would send, so the server accepts the moves.
//!
//! Unloaded chunks count as solid: a bot never walks or falls into the unknown.

mod collide;

use soulbot_data::{BlockState, GameData};
use soulbot_net::BlockPos;
use soulbot_world::BlockView;

pub use collide::{Aabb, block_boxes, collide, is_free};

/// Half the width and the height of a standing player.
pub const HALF_WIDTH: f64 = 0.3;
pub const HEIGHT: f64 = 1.8;
pub const EYE_HEIGHT: f64 = 1.62;
/// Vanilla's `maxUpStep` of players.
pub const STEP_HEIGHT: f64 = 0.6;
const GRAVITY: f64 = 0.08;
const BASE_SPEED: f64 = 0.1;
const SPRINT_FACTOR: f64 = 1.3;
const JUMP_POWER: f64 = 0.42;
const FLUID_JUMP_THRESHOLD: f64 = 0.4;

/// What the bot presses this tick.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Controls {
    /// -1 (back) .. 1 (forward).
    pub forward: f32,
    /// -1 (right) .. 1 (left), like Vanilla's `xxa`.
    pub strafe: f32,
    pub jump: bool,
    pub sprint: bool,
    pub sneak: bool,
    /// Using an item (eating, blocking, drawing a bow) slows walking to 20 %.
    pub using_item: bool,
}

/// The moving player.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Body {
    pub pos: [f64; 3],
    pub velocity: [f64; 3],
    /// Yaw and pitch in degrees.
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub horizontal_collision: bool,
    pub fall_distance: f64,
    pub jump_delay: u8,
    pub sprinting: bool,
    pub in_water: bool,
    pub in_lava: bool,
    pub eyes_in_water: bool,
    /// The sneak key is held: on the ground the body stops at edges instead of falling.
    pub sneaking: bool,
    /// The amplifier of a levitation effect on the player (a shulker's bullet): the body
    /// rises instead of falling, like the client does it (`LivingEntity.travel`).
    pub levitation: Option<i32>,
}

/// Facts of one tick for the caller.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Moved {
    /// Distance fallen when the bot landed this tick (0 otherwise).
    pub landed_after: f64,
}

impl Body {
    pub fn at(pos: [f64; 3]) -> Self {
        Self {
            pos,
            ..Self::default()
        }
    }

    pub fn aabb(&self) -> Aabb {
        Aabb::player(self.pos)
    }

    pub fn eye(&self) -> [f64; 3] {
        [self.pos[0], self.pos[1] + EYE_HEIGHT, self.pos[2]]
    }

    pub fn block(&self) -> BlockPos {
        BlockPos::containing(self.pos[0], self.pos[1], self.pos[2])
    }

    /// Turns to look at `target`.
    pub fn look_at(&mut self, target: [f64; 3]) {
        let (yaw, pitch) = look_angles(self.eye(), target);
        self.yaw = yaw;
        self.pitch = pitch;
    }

    /// One client tick. Returns facts the caller may need (fall damage).
    pub fn tick(&mut self, c: &Controls, world: &impl BlockView, data: &GameData) -> Moved {
        self.jump_delay = self.jump_delay.saturating_sub(1);
        self.sneaking = c.sneak;
        // Tiny velocities are cut, players by horizontal length.
        let v = &mut self.velocity;
        if v[0] * v[0] + v[2] * v[2] < 9.0e-6 {
            v[0] = 0.0;
            v[2] = 0.0;
        }
        if v[1].abs() < 0.003 {
            v[1] = 0.0;
        }
        self.update_fluids(world);
        let mut input = [f64::from(c.strafe), 0.0, f64::from(c.forward)];
        let len = (input[0] * input[0] + input[2] * input[2]).sqrt();
        if len > 1.0 {
            input = [input[0] / len, 0.0, input[2] / len];
        }
        let slow = if c.using_item {
            0.2
        } else if c.sneak {
            0.3
        } else {
            1.0
        };
        input = [input[0] * slow * 0.98, 0.0, input[2] * slow * 0.98];
        self.sprinting = c.sprint && c.forward > 0.0 && !c.sneak && !c.using_item;
        self.jump(c, world, data);
        // `LocalPlayer.goDownInWater`: the sneak key sinks the body in water.
        if c.sneak && self.in_water {
            self.velocity[1] -= 0.04;
        }
        let speed = BASE_SPEED * if self.sprinting { SPRINT_FACTOR } else { 1.0 };
        let was_on_ground = self.on_ground;
        let fall_before = self.fall_distance;
        if self.in_water || self.in_lava {
            self.travel_fluid(input, world);
        } else {
            self.travel_air(input, speed, c, world, data);
        }
        let mut moved = Moved::default();
        if self.on_ground {
            if !was_on_ground {
                moved.landed_after = fall_before;
            }
            self.fall_distance = 0.0;
        }
        if self.in_water || on_climbable(world, data, self.block()) {
            self.fall_distance = 0.0;
        }
        moved
    }

    fn jump(&mut self, c: &Controls, world: &impl BlockView, data: &GameData) {
        if !c.jump {
            self.jump_delay = 0;
            return;
        }
        let fluid = fluid_height(world, &self.aabb(), self.in_lava);
        let in_water_deep = self.in_water && fluid > 0.0;
        let swims =
            (in_water_deep || self.in_lava) && !(self.on_ground && fluid <= FLUID_JUMP_THRESHOLD);
        if swims {
            self.velocity[1] += 0.04;
        } else if (self.on_ground || (in_water_deep && fluid <= FLUID_JUMP_THRESHOLD))
            && self.jump_delay == 0
        {
            let power = JUMP_POWER * f64::from(jump_factor(world, data, self));
            self.velocity[1] = self.velocity[1].max(power);
            if self.sprinting {
                let a = f64::from(self.yaw).to_radians();
                self.velocity[0] -= a.sin() * 0.2;
                self.velocity[2] += a.cos() * 0.2;
            }
            self.jump_delay = 10;
        }
    }

    fn travel_air(
        &mut self,
        input: [f64; 3],
        speed: f64,
        c: &Controls,
        world: &impl BlockView,
        data: &GameData,
    ) {
        let below = BlockPos::containing(self.pos[0], self.pos[1] - 0.500_001, self.pos[2]);
        let block_friction = if self.on_ground {
            friction(world, below)
        } else {
            1.0
        };
        let accel = if self.on_ground {
            if block_friction > 0.6 {
                speed * (0.216_000_02 / (block_friction * block_friction * block_friction))
            } else {
                speed
            }
        } else if self.sprinting {
            0.025_999_999
        } else {
            0.02
        };
        self.move_relative(accel, input);
        let climbing = on_climbable(world, data, self.block());
        if climbing {
            self.velocity[0] = self.velocity[0].clamp(-0.15, 0.15);
            self.velocity[2] = self.velocity[2].clamp(-0.15, 0.15);
            self.velocity[1] = self.velocity[1].max(-0.15);
            if self.velocity[1] < 0.0 && c.sneak {
                self.velocity[1] = 0.0;
            }
        }
        self.do_move(world, data);
        if (self.horizontal_collision || c.jump) && climbing {
            self.velocity[1] = 0.2;
        }
        let loaded = world.state(below).is_some();
        let mut vy = self.velocity[1];
        if let Some(amp) = self.levitation {
            vy += (0.05 * f64::from(amp + 1) - vy) * 0.2;
        } else if loaded {
            vy -= GRAVITY;
        } else {
            vy = -0.1;
        }
        let f = block_friction * 0.91;
        self.velocity = [self.velocity[0] * f, vy * 0.98, self.velocity[2] * f];
    }

    fn travel_fluid(&mut self, input: [f64; 3], world: &impl BlockView) {
        let falling = self.velocity[1] <= 0.0;
        let old_y = self.pos[1];
        if self.in_water {
            let slow = if self.sprinting { 0.9 } else { 0.8 };
            self.move_relative(0.02, input);
            self.do_move_plain(world);
            let mut v = self.velocity;
            v = [v[0] * slow, v[1] * 0.8, v[2] * slow];
            if !self.sprinting {
                v[1] = fluid_fall(v[1], falling);
            }
            self.velocity = v;
        } else {
            self.move_relative(0.02, input);
            self.do_move_plain(world);
            let shallow = fluid_height(world, &self.aabb(), true) <= FLUID_JUMP_THRESHOLD;
            if shallow {
                let v = self.velocity;
                self.velocity = [v[0] * 0.5, v[1] * 0.8, v[2] * 0.5];
                if !self.sprinting {
                    self.velocity[1] = fluid_fall(self.velocity[1], falling);
                }
            } else {
                self.velocity = self.velocity.map(|x| x * 0.5);
            }
            self.velocity[1] -= GRAVITY / 4.0;
        }
        // Jump out of the fluid onto a ledge.
        let v = self.velocity;
        if self.horizontal_collision
            && is_free(
                world,
                &self
                    .aabb()
                    .moved(v[0], v[1] + 0.6 - self.pos[1] + old_y, v[2]),
            )
        {
            self.velocity[1] = 0.3;
        }
    }

    /// `Entity.moveRelative`: input rotated by yaw, scaled by `speed`.
    fn move_relative(&mut self, speed: f64, input: [f64; 3]) {
        let len_sq = input[0] * input[0] + input[2] * input[2];
        if len_sq < 1.0e-7 {
            return;
        }
        let mut i = input;
        if len_sq > 1.0 {
            let l = len_sq.sqrt();
            i = [i[0] / l, 0.0, i[2] / l];
        }
        let (x, z) = (i[0] * speed, i[2] * speed);
        let a = f64::from(self.yaw).to_radians();
        let (sin, cos) = (a.sin(), a.cos());
        self.velocity[0] += x * cos - z * sin;
        self.velocity[2] += z * cos + x * sin;
    }

    fn do_move(&mut self, world: &impl BlockView, data: &GameData) {
        self.do_move_plain(world);
        let factor = speed_factor(world, data, self);
        if factor < 1.0 {
            self.velocity[0] *= factor;
            self.velocity[2] *= factor;
        }
    }

    /// `Entity.move` for `MoverType.SELF`: collide, move, update collision flags and velocity.
    fn do_move_plain(&mut self, world: &impl BlockView) {
        let want = self.back_off_from_edge(world, self.velocity);
        let got = collide(world, &self.aabb(), want, self.on_ground, STEP_HEIGHT);
        self.pos = [
            self.pos[0] + got[0],
            self.pos[1] + got[1],
            self.pos[2] + got[2],
        ];
        let x_hit = (want[0] - got[0]).abs() >= 1.0e-5;
        let z_hit = (want[2] - got[2]).abs() >= 1.0e-5;
        self.horizontal_collision = x_hit || z_hit;
        let y_hit = want[1] != got[1];
        self.on_ground = y_hit && want[1] < 0.0;
        if got[1] < 0.0 && !self.on_ground {
            self.fall_distance -= got[1];
        }
        if x_hit {
            self.velocity[0] = 0.0;
        }
        if z_hit {
            self.velocity[2] = 0.0;
        }
        if y_hit {
            self.velocity[1] = 0.0;
        }
    }

    /// `Player.maybeBackOffFromEdge`: a sneaking player on the ground does not move off an
    /// edge where it would fall farther than a step; the movement shrinks in 0.05 steps.
    fn back_off_from_edge(&self, world: &impl BlockView, d: [f64; 3]) -> [f64; 3] {
        let step = STEP_HEIGHT;
        let can_fall = |dx: f64, dz: f64, h: f64| {
            let bb = self.aabb();
            let area = Aabb {
                min: [
                    bb.min[0] + 1.0e-7 + dx,
                    bb.min[1] - h - 1.0e-7,
                    bb.min[2] + 1.0e-7 + dz,
                ],
                max: [bb.max[0] - 1.0e-7 + dx, bb.min[1], bb.max[2] - 1.0e-7 + dz],
            };
            !block_boxes(world, &area)
                .iter()
                .any(|b| b.intersects(&area))
        };
        let above_ground = self.on_ground
            || (self.fall_distance < step && !can_fall(0.0, 0.0, step - self.fall_distance));
        if !self.sneaking || d[1] > 0.0 || !above_ground {
            return d;
        }
        let (mut x, mut z) = (d[0], d[2]);
        let (sx, sz) = (0.05f64.copysign(x), 0.05f64.copysign(z));
        while x != 0.0 && can_fall(x, 0.0, step) {
            if x.abs() <= 0.05 {
                x = 0.0;
                break;
            }
            x -= sx;
        }
        while z != 0.0 && can_fall(0.0, z, step) {
            if z.abs() <= 0.05 {
                z = 0.0;
                break;
            }
            z -= sz;
        }
        while x != 0.0 && z != 0.0 && can_fall(x, z, step) {
            x = if x.abs() <= 0.05 { 0.0 } else { x - sx };
            z = if z.abs() <= 0.05 { 0.0 } else { z - sz };
        }
        [x, d[1], z]
    }

    fn update_fluids(&mut self, world: &impl BlockView) {
        let bb = self.aabb().deflate(0.001);
        self.in_water = fluid_in(world, &bb, false);
        self.in_lava = fluid_in(world, &bb, true);
        let eye = self.eye();
        let eye_block = BlockPos::containing(eye[0], eye[1], eye[2]);
        self.eyes_in_water = world.state(eye_block).is_some_and(|s| {
            let f = s.fluid_state();
            !f.is_empty() && !is_lava(s) && {
                let top = f64::from(eye_block.y) + f64::from(f.info().own_height);
                eye[1] < top
            }
        });
    }
}

/// Yaw and pitch (degrees) to look from `from` at `to`.
pub fn look_angles(from: [f64; 3], to: [f64; 3]) -> (f32, f32) {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let h = (d[0] * d[0] + d[2] * d[2]).sqrt();
    let yaw = (-d[0]).atan2(d[2]).to_degrees();
    let pitch = (-d[1]).atan2(h).to_degrees();
    #[allow(clippy::cast_possible_truncation, reason = "angles fit f32")]
    (yaw as f32, pitch as f32)
}

/// `getFluidFallingAdjustedMovement` for players.
fn fluid_fall(vy: f64, falling: bool) -> f64 {
    let g16 = GRAVITY / 16.0;
    if falling && (vy - 0.005).abs() >= 0.003 && (vy - g16).abs() < 0.003 {
        -0.003
    } else {
        vy - g16
    }
}

fn is_lava(s: BlockState) -> bool {
    let f = s.fluid_state();
    !f.is_empty()
        && soulbot_data::tables::registry::FLUID
            .name(f.info().fluid)
            .is_some_and(|n| n.contains("lava"))
}

/// Whether any block in `bb` holds water (`lava` = false) or lava reaching into the box.
fn fluid_in(world: &impl BlockView, bb: &Aabb, lava: bool) -> bool {
    for_blocks(bb, |p| {
        let Some(s) = world.state(p) else {
            return false;
        };
        let f = s.fluid_state();
        if f.is_empty() || is_lava(s) != lava {
            return false;
        }
        let top = f64::from(p.y) + f64::from(f.info().own_height);
        top >= bb.min[1]
    })
}

/// How deep the box is in the fluid (0 = not in it).
fn fluid_height(world: &impl BlockView, bb: &Aabb, lava: bool) -> f64 {
    let mut best: f64 = 0.0;
    for_blocks(&bb.deflate(0.001), |p| {
        if let Some(s) = world.state(p) {
            let f = s.fluid_state();
            if !f.is_empty() && is_lava(s) == lava {
                let top = f64::from(p.y) + f64::from(f.info().own_height);
                if top >= bb.min[1] {
                    best = best.max(top - bb.min[1]);
                }
            }
        }
        false
    });
    best
}

/// Calls `f` for every block position the box touches until it returns true.
fn for_blocks(bb: &Aabb, mut f: impl FnMut(BlockPos) -> bool) -> bool {
    let lo = BlockPos::containing(bb.min[0], bb.min[1], bb.min[2]);
    let hi = BlockPos::containing(bb.max[0], bb.max[1], bb.max[2]);
    for x in lo.x..=hi.x {
        for y in lo.y..=hi.y {
            for z in lo.z..=hi.z {
                if f(BlockPos::new(x, y, z)) {
                    return true;
                }
            }
        }
    }
    false
}

fn friction(world: &impl BlockView, pos: BlockPos) -> f64 {
    world
        .state(pos)
        .map_or(0.6, |s| f64::from(s.block().info().friction))
}

/// `getBlockSpeedFactor`: the block at the feet, or below when that one has none.
fn speed_factor(world: &impl BlockView, _data: &GameData, body: &Body) -> f64 {
    let feet = body.block();
    let at = world
        .state(feet)
        .map_or(1.0, |s| s.block().info().speed_factor);
    let water = world
        .state(feet)
        .is_some_and(|s| !s.fluid_state().is_empty());
    if water || at != 1.0 {
        return f64::from(at);
    }
    let below = BlockPos::containing(body.pos[0], body.pos[1] - 0.500_001, body.pos[2]);
    world
        .state(below)
        .map_or(1.0, |s| f64::from(s.block().info().speed_factor))
}

fn jump_factor(world: &impl BlockView, _data: &GameData, body: &Body) -> f32 {
    let at = world
        .state(body.block())
        .map_or(1.0, |s| s.block().info().jump_factor);
    if at != 1.0 {
        return at;
    }
    let below = BlockPos::containing(body.pos[0], body.pos[1] - 0.500_001, body.pos[2]);
    world
        .state(below)
        .map_or(1.0, |s| s.block().info().jump_factor)
}

/// Whether the block at `pos` is climbable (`#minecraft:climbable`).
pub fn on_climbable(world: &impl BlockView, data: &GameData, pos: BlockPos) -> bool {
    world
        .state(pos)
        .is_some_and(|s| data.block_in("minecraft:climbable", s.block().0))
}

#[cfg(test)]
mod tests;
