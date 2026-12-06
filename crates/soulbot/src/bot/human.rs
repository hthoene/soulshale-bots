//! Looking like a person to those who watch (`humanlike`): the head turns smoothly instead of
//! snapping and glances at players, mobs and sounds nearby; the arm swings while digging;
//! long straight sprints become sprint-jumps; the bot crouches when it places blocks at an
//! edge; its chat replies come a little later. The head only changes what others see: the
//! body keeps moving where the brain steers it. All choices come from the bot's seed.

use std::collections::VecDeque;

use soulbot_brain::{Action, Output};
use soulbot_net::BlockPos;
use soulbot_net::out::DigAction;
use soulbot_physics::Body;
use soulbot_trace::Rng;
use soulbot_world::{BlockView, World};

/// Most degrees the head turns per tick.
const MAX_YAW_STEP: f32 = 30.0;
const MAX_PITCH_STEP: f32 = 20.0;
/// Share of the remaining turn done per tick (ease out).
const EASE: f32 = 0.4;
/// Below this the head stops turning (no jitter).
const DEAD_ZONE: f32 = 0.5;
/// Ticks after the brain's last look before the head may wander.
const LOOK_HOLD: u64 = 20;
/// Ticks between arm swings while digging (the Vanilla client swings every tick).
const SWING_EVERY: u64 = 1;

#[derive(Debug, Clone, Copy)]
enum Target {
    Entity(i32),
    Point([f64; 3]),
    Angles(f32, f32),
}

#[derive(Debug)]
struct Glance {
    target: Target,
    until: u64,
}

/// The humanlike state of one bot.
#[derive(Debug)]
pub(super) struct Human {
    rng: Rng,
    shown: Option<[f32; 2]>,
    glance: Option<Glance>,
    last_look: u64,
    straight: u32,
    last_yaw: f32,
    digging: Option<BlockPos>,
    chat: VecDeque<(u64, Action)>,
    last_due: u64,
}

fn wrap(d: f32) -> f32 {
    (d + 180.0).rem_euclid(360.0) - 180.0
}

fn approach(cur: f32, target: f32, max: f32) -> f32 {
    let d = wrap(target - cur);
    if d.abs() < DEAD_ZONE {
        cur + d
    } else {
        cur + (d * EASE).clamp(-max, max)
    }
}

impl Human {
    pub(super) fn new(seed: u64) -> Self {
        Self {
            rng: Rng::new(seed ^ 0x6875_6d61_6e6c_696b),
            shown: None,
            glance: None,
            last_look: 0,
            straight: 0,
            last_yaw: 0.0,
            digging: None,
            chat: VecDeque::new(),
            last_due: 0,
        }
    }

    /// The rotation others see, once the head has one.
    pub(super) fn shown(&self) -> Option<[f32; 2]> {
        self.shown
    }

    /// The head jumps to `rot` (teleports, item uses that carry their own rotation).
    pub(super) fn snap(&mut self, rot: [f32; 2]) {
        self.shown = Some(rot);
    }

    /// Shapes the brain's output before it is carried out; true when the arm swings.
    pub(super) fn shape(
        &mut self,
        out: &mut Output,
        body: &Body,
        world: &World,
        tick: u64,
    ) -> bool {
        self.delay_chat(out, tick);
        self.sprint_jump(out, body, world);
        let placing = out
            .actions
            .iter()
            .any(|a| matches!(a, Action::UseOn { .. }));
        if placing && body.on_ground && at_edge(world, body) {
            out.controls.sneak = true;
        }
        for a in &out.actions {
            if let Action::Dig { action, pos, .. } = a {
                self.digging = (*action == DigAction::Start).then_some(*pos);
            }
        }
        if let Some(p) = self.digging
            && world
                .state(p)
                .is_none_or(|s| s.is_air() || s.collision_shape().is_empty())
        {
            self.digging = None;
        }
        self.digging.is_some() && tick.is_multiple_of(SWING_EVERY)
    }

    /// Chat the brain sends goes out a little later, in order, as if typed.
    fn delay_chat(&mut self, out: &mut Output, tick: u64) {
        let mut kept = Vec::with_capacity(out.actions.len());
        for a in out.actions.drain(..) {
            if let Action::Chat(m) = &a {
                let typing = u64::try_from(m.len() / 2).unwrap_or(60).min(60);
                let due = (tick + 15 + self.rng.below(25) + typing).max(self.last_due + 1);
                self.last_due = due;
                self.chat.push_back((due, a));
            } else {
                kept.push(a);
            }
        }
        while self.chat.front().is_some_and(|(due, _)| *due <= tick) {
            if let Some((_, a)) = self.chat.pop_front() {
                kept.push(a);
            }
        }
        out.actions = kept;
    }

    /// On a long straight sprint over flat, open ground: jump whenever on the ground.
    fn sprint_jump(&mut self, out: &mut Output, body: &Body, world: &World) {
        let c = &mut out.controls;
        let yaw = out.look.map_or(body.yaw, |l| l.0);
        if c.forward > 0.0 && c.strafe == 0.0 && wrap(yaw - self.last_yaw).abs() < 3.0 {
            self.straight = self.straight.saturating_add(1);
        } else {
            self.straight = 0;
        }
        self.last_yaw = yaw;
        if c.sprint
            && !c.jump
            && !c.sneak
            && !c.using_item
            && body.on_ground
            && !body.in_water
            && self.straight >= 10
            && open_ahead(world, body.pos, yaw)
        {
            c.jump = true;
        }
    }

    /// The rotation others see this tick. `looked`: the brain or the API turned the body.
    pub(super) fn rotation(
        &mut self,
        looked: bool,
        moving: bool,
        body: &Body,
        world: &World,
        tick: u64,
    ) -> [f32; 2] {
        let body_rot = [body.yaw, body.pitch];
        let cur = *self.shown.get_or_insert(body_rot);
        if looked {
            self.last_look = tick;
            self.glance = None;
        }
        let target = if looked || tick < self.last_look + LOOK_HOLD {
            body_rot
        } else if moving {
            self.glance = None;
            [body.yaw, 8.0]
        } else {
            self.idle_target(body, world, tick).unwrap_or(body_rot)
        };
        let next = [
            approach(cur[0], target[0], MAX_YAW_STEP),
            approach(cur[1], target[1], MAX_PITCH_STEP).clamp(-90.0, 90.0),
        ];
        self.shown = Some(next);
        next
    }

    /// Where an idle bot looks: a glance at a player, a sound, a mob or somewhere around.
    fn idle_target(&mut self, body: &Body, world: &World, tick: u64) -> Option<[f32; 2]> {
        if self.glance.as_ref().is_none_or(|g| tick >= g.until) {
            self.glance = self.pick_glance(body, world, tick);
        }
        let g = self.glance.as_ref()?;
        let point = match g.target {
            Target::Angles(y, p) => return Some([y, p]),
            Target::Point(p) => p,
            Target::Entity(id) => match world.entities.get(&id) {
                Some(e) => [e.pos[0], e.pos[1] + e.height() * 0.85, e.pos[2]],
                None => {
                    self.glance = None;
                    return None;
                }
            },
        };
        let (y, p) = soulbot_physics::look_angles(body.eye(), point);
        Some([y, p])
    }

    fn pick_glance(&mut self, body: &Body, world: &World, tick: u64) -> Option<Glance> {
        let me = world.player.entity_id;
        let player = world
            .nearby_entities(8.0, |e| e.is_player() && e.id != me)
            .first()
            .map(|e| e.id);
        if let Some(id) = player
            && self.rng.chance(0.05)
        {
            let until = tick + 40 + self.rng.below(60);
            return Some(Glance {
                target: Target::Entity(id),
                until,
            });
        }
        if let Some((pos, at)) = world.last_sound
            && tick <= at + 2
            && dist_sq(pos, body.pos) < 256.0
            && self.rng.chance(0.5)
        {
            let until = tick + 20 + self.rng.below(20);
            return Some(Glance {
                target: Target::Point(pos),
                until,
            });
        }
        let mob = world
            // Never an enderman: looking at one makes it attack.
            .nearby_entities(6.0, |e| {
                e.is_living() && !e.is_player() && e.name() != "enderman"
            })
            .first()
            .map(|e| e.id);
        if let Some(id) = mob
            && self.rng.chance(0.02)
        {
            let until = tick + 30 + self.rng.below(30);
            return Some(Glance {
                target: Target::Entity(id),
                until,
            });
        }
        if self.rng.chance(1.0 / 80.0) {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "angles in degrees within ±70"
            )]
            let (dy, p) = (
                self.rng.range_f64(-70.0, 70.0) as f32,
                self.rng.range_f64(-15.0, 20.0) as f32,
            );
            let until = tick + 30 + self.rng.below(50);
            return Some(Glance {
                target: Target::Angles(body.yaw + dy, p),
                until,
            });
        }
        None
    }
}

fn dist_sq(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum()
}

fn solid(world: &World, p: BlockPos) -> bool {
    world
        .state(p)
        .is_some_and(|s| !s.collision_shape().is_empty() && s.fluid_state().is_empty())
}

fn free(world: &World, p: BlockPos) -> bool {
    world
        .state(p)
        .is_some_and(|s| s.collision_shape().is_empty() && s.fluid_state().is_empty())
}

/// Four blocks ahead are flat floor with room to jump.
fn open_ahead(world: &World, pos: [f64; 3], yaw: f32) -> bool {
    let r = f64::from(yaw).to_radians();
    let (dx, dz) = (-r.sin(), r.cos());
    (1..=4).all(|i| {
        let d = f64::from(i);
        let p = BlockPos::containing(pos[0] + dx * d, pos[1] + 0.01, pos[2] + dz * d);
        solid(world, p.down()) && free(world, p) && free(world, p.up()) && free(world, p.up().up())
    })
}

/// Floor missing next to the bot on some side.
fn at_edge(world: &World, body: &Body) -> bool {
    let p = body.pos;
    [(0.5, 0.0), (-0.5, 0.0), (0.0, 0.5), (0.0, -0.5)]
        .iter()
        .any(|(dx, dz)| {
            let b = BlockPos::containing(p[0] + dx, p[1] - 0.5, p[2] + dz);
            world
                .state(b)
                .is_some_and(|s| s.collision_shape().is_empty())
        })
}

#[cfg(test)]
mod tests {
    use super::{approach, wrap};

    #[test]
    fn turns_smoothly_the_short_way() {
        assert!((wrap(350.0) + 10.0).abs() < 1e-4);
        // 170° to the left is turned 30° at most per tick, the short way round.
        let a = approach(0.0, -170.0, 30.0);
        assert!((a + 30.0).abs() < 1e-4);
        let b = approach(10.0, 20.0, 30.0);
        assert!((b - 14.0).abs() < 1e-4);
        // Close enough: exact, no jitter.
        assert!((approach(10.0, 10.3, 30.0) - 10.3).abs() < 1e-4);
        assert!((approach(0.0, 359.8, 30.0) + 0.2).abs() < 1e-3);
        // Across ±180°: 179° to -179° is 2° to the right, not 358° to the left.
        let c = approach(179.0, -179.0, 30.0);
        assert!(c > 179.0 && c <= 181.0, "{c}");
        let d = approach(-179.0, 179.0, 30.0);
        assert!((-181.0..-179.0).contains(&d), "{d}");
        // Wound up angles (several turns) still take the short way.
        // (900° is 180°; -175° is 5° further to the right.)
        let e = approach(900.0, -175.0, 30.0);
        assert!(e > 900.0 && e <= 905.0, "{e}");
        // Following a target for many ticks never sweeps more than the difference.
        let mut cur = 170.0_f32;
        let mut swept = 0.0_f32;
        for _ in 0..50 {
            let next = approach(cur, -170.0, 30.0);
            swept += (next - cur).abs();
            cur = next;
        }
        assert!(swept <= 20.5, "{swept}");
    }
}
