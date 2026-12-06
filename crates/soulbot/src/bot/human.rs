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

/// The head turns like a hand on a mouse: it speeds up by at most `accel` degrees per tick
/// each tick and slows down in time to stop on the target, so a moving target is followed
/// without stops. Each turn draws its acceleration from a range (quick: aims and walking;
/// relaxed: glances). Numbers from session recordings of players in survival (turns of 30°
/// or more: median 8 ticks, peak speed median 19°/tick, 90th percentile 45°/tick).
const QUICK_ACCEL: (f64, f64) = (3.5, 8.0);
const RELAXED_ACCEL: (f64, f64) = (1.5, 3.5);
const QUICK_MAX: f32 = 45.0;
const RELAXED_MAX: f32 = 25.0;
/// The head stays still while the target is this close (degrees): aiming, holding an aim,
/// walking, idle. Players do not follow every small change (they turn on 44 % of ticks).
const SLACK_AIM: f32 = 0.8;
const SLACK_HOLD: f32 = 2.0;
const SLACK_WALK: f32 = 4.0;
/// Smaller differences are closed at once.
const NUDGE: f32 = 2.0;
/// Ticks after the brain's last aim before the head may wander; short steps between two
/// pieces of work (a step to the drops, to the next log) keep the head where it was.
const LOOK_HOLD: u64 = 40;
/// Ticks between arm swings while digging (the Vanilla client swings every tick).
const SWING_EVERY: u64 = 1;
/// Chance per walking tick to glance aside, and the largest angle of such a glance (keeps
/// the forward key, so sprinting goes on). Subtle on purpose: a bot, not a player.
const SIDE_GLANCE: f64 = 1.0 / 400.0;
const SIDE_MAX: f64 = 30.0;

/// What the head follows this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    /// The brain or the API aims (digging, placing, fighting, looking at something).
    Aim,
    /// The brain steers the walk.
    Steer,
    /// The brain did not turn.
    Free,
}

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
    vel: [f32; 2],
    accel: f32,
    glance: Option<Glance>,
    walk_pitch: f32,
    walk_until: u64,
    side: Option<(f32, u64)>,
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

impl Human {
    pub(super) fn new(seed: u64) -> Self {
        Self {
            rng: Rng::new(seed ^ 0x6875_6d61_6e6c_696b),
            shown: None,
            vel: [0.0; 2],
            accel: 0.0,
            glance: None,
            walk_pitch: 0.0,
            walk_until: 0,
            side: None,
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
        self.vel = [0.0; 2];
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
            && self.straight >= 6
            && open_ahead(world, body.pos, yaw)
        {
            c.jump = true;
        }
    }

    /// The rotation others see this tick.
    pub(super) fn rotation(
        &mut self,
        look: Look,
        moving: bool,
        body: &Body,
        world: &World,
        tick: u64,
    ) -> [f32; 2] {
        let body_rot = [body.yaw, body.pitch];
        let cur = *self.shown.get_or_insert(body_rot);
        if look == Look::Aim {
            self.last_look = tick;
            self.glance = None;
        }
        let (target, quick, slack) = match look {
            Look::Aim => (body_rot, true, SLACK_AIM),
            // Quick: players walk where they look, so the head keeps up with the way.
            Look::Steer | Look::Free if moving && tick < self.last_look + LOOK_HOLD => {
                self.glance = None;
                ([body.yaw, cur[1]], true, SLACK_WALK)
            }
            Look::Steer => {
                self.glance = None;
                (self.walk_target(body, tick), true, SLACK_WALK)
            }
            Look::Free if tick < self.last_look + LOOK_HOLD => (body_rot, true, SLACK_HOLD),
            Look::Free if moving => {
                self.glance = None;
                (self.walk_target(body, tick), true, SLACK_WALK)
            }
            Look::Free => (
                self.idle_target(body, world, tick).unwrap_or(body_rot),
                false,
                SLACK_HOLD,
            ),
        };
        let next = self.turn_to(cur, [target[0], target[1].clamp(-90.0, 90.0)], quick, slack);
        let next = [next[0], next[1].clamp(-90.0, 90.0)];
        self.shown = Some(next);
        next
    }

    /// One tick of the head towards `target`.
    fn turn_to(&mut self, cur: [f32; 2], target: [f32; 2], quick: bool, slack: f32) -> [f32; 2] {
        let d = [wrap(target[0] - cur[0]), target[1] - cur[1]];
        let dist = d[0].hypot(d[1]);
        let still = self.vel[0].hypot(self.vel[1]) < 1e-3;
        if still {
            if dist <= slack {
                return cur;
            }
            if dist <= NUDGE {
                return target;
            }
            // A new turn: how briskly this one goes.
            let (lo, hi) = if quick { QUICK_ACCEL } else { RELAXED_ACCEL };
            #[allow(
                clippy::cast_possible_truncation,
                reason = "degrees per tick² below 10"
            )]
            {
                self.accel = self.rng.range_f64(lo, hi) as f32;
            }
        }
        let a = self.accel.max(0.5);
        let max = if quick { QUICK_MAX } else { RELAXED_MAX };
        // The speed from which the head still stops on the target in whole ticks
        // (v + (v - a) + … <= dist), towards it.
        let want = (((a * a + 8.0 * a * dist).sqrt() - a) * 0.5).min(max);
        let scale = if dist > 1e-6 { want / dist } else { 0.0 };
        let dv = [d[0] * scale - self.vel[0], d[1] * scale - self.vel[1]];
        let n = dv[0].hypot(dv[1]);
        let k = if n > a { a / n } else { 1.0 };
        self.vel = [self.vel[0] + dv[0] * k, self.vel[1] + dv[1] * k];
        let next = [cur[0] + self.vel[0], cur[1] + self.vel[1]];
        let left = wrap(target[0] - next[0]).hypot(target[1] - next[1]);
        if left < 0.3 || (left <= NUDGE && self.vel[0].hypot(self.vel[1]) <= a) {
            self.vel = [0.0; 2];
            return target;
        }
        if !(-90.0..=90.0).contains(&next[1]) {
            self.vel[1] = 0.0;
        }
        next
    }

    /// Where a walking bot looks: along the way, the pitch of the moment (mostly a little
    /// down, sometimes at the ground ahead), now and then a short glance aside.
    fn walk_target(&mut self, body: &Body, tick: u64) -> [f32; 2] {
        if tick >= self.walk_until {
            // Mostly a little down, like players (median 6°), without their wide spread.
            let r = self.rng.range_f64(0.0, 1.0);
            let p = if r < 0.1 {
                self.rng.range_f64(-5.0, 0.0)
            } else if r < 0.85 {
                self.rng.range_f64(0.0, 10.0)
            } else {
                self.rng.range_f64(10.0, 25.0)
            };
            #[allow(clippy::cast_possible_truncation, reason = "degrees within ±25")]
            {
                self.walk_pitch = p as f32;
            }
            self.walk_until = tick + 60 + self.rng.below(160);
        }
        if self.side.is_some_and(|(_, until)| tick >= until) {
            self.side = None;
        }
        if self.side.is_none() && self.rng.chance(SIDE_GLANCE) {
            let a = self.rng.range_f64(10.0, SIDE_MAX);
            let a = if self.rng.chance(0.5) { a } else { -a };
            #[allow(clippy::cast_possible_truncation, reason = "degrees within ±30")]
            let a = a as f32;
            self.side = Some((a, tick + 8 + self.rng.below(25)));
        }
        let off = self.side.map_or(0.0, |(a, _)| a);
        [body.yaw + off, self.walk_pitch]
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
            && self.rng.chance(0.02)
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
            && self.rng.chance(0.25)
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
            && self.rng.chance(0.01)
        {
            let until = tick + 30 + self.rng.below(30);
            return Some(Glance {
                target: Target::Entity(id),
                until,
            });
        }
        if self.rng.chance(1.0 / 250.0) {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "angles in degrees within ±35"
            )]
            let (dy, p) = (
                self.rng.range_f64(-35.0, 35.0) as f32,
                self.rng.range_f64(-10.0, 12.0) as f32,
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

/// Movement keys (forward, strafe as in the controls) that move a player looking along
/// `head` the way `forward`/`strafe` move a body looking along `yaw`, rounded to the eight
/// key directions: what a player presses who walks one way and looks a little another.
pub(super) fn keys_for_head(forward: f32, strafe: f32, yaw: f32, head: f32) -> (f32, f32) {
    let sign = |v: f32| {
        if v > 0.0 {
            1.0
        } else if v < 0.0 {
            -1.0
        } else {
            0.0
        }
    };
    let (f, s) = (sign(forward), sign(strafe));
    if f == 0.0 && s == 0.0 {
        return (0.0, 0.0);
    }
    let r = wrap(head - yaw).to_radians();
    let (sin, cos) = r.sin_cos();
    let hf = f * cos - s * sin;
    let hs = s * cos + f * sin;
    let n = hf.hypot(hs);
    let key = |v: f32| {
        if v / n > 0.38 {
            1.0
        } else if v / n < -0.38 {
            -1.0
        } else {
            0.0
        }
    };
    (key(hf), key(hs))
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
    use super::{Human, keys_for_head, wrap};

    #[test]
    fn turns_smoothly_the_short_way() {
        assert!((wrap(350.0) + 10.0).abs() < 1e-4);
        let mut h = Human::new(7);
        // 170° to the left across ±180°, wound up angles: the short way, speeding up and
        // slowing down, never further than the difference (plus a small correction).
        for (from, to) in [
            (170.0_f32, -170.0_f32),
            (-179.0, 179.0),
            (900.0, -175.0),
            (0.0, -170.0),
        ] {
            h.vel = [0.0; 2];
            let mut cur = [from, 0.0];
            let mut speeds = Vec::new();
            for _ in 0..60 {
                let next = h.turn_to(cur, [to, 0.0], true, 0.8);
                speeds.push(wrap(next[0] - cur[0]).abs());
                cur = next;
            }
            assert!(wrap(cur[0] - to).abs() <= 0.8, "{from} -> {to}: {cur:?}");
            let swept: f32 = speeds.iter().sum();
            let diff = wrap(to - from).abs();
            assert!(swept <= diff + 10.0, "{from} -> {to}: swept {swept}");
            if diff > 100.0 {
                let peak = speeds.iter().copied().fold(0.0, f32::max);
                assert!(speeds[0] < peak * 0.5, "{speeds:?}");
            }
        }
    }

    #[test]
    fn keys_follow_the_head() {
        // Walking straight, head along the way: forward.
        assert_eq!(keys_for_head(1.0, 0.0, 30.0, 30.0), (1.0, 0.0));
        // Head 90° to the right of the way (yaw grows clockwise): the way is to its left.
        assert_eq!(keys_for_head(1.0, 0.0, 0.0, 90.0), (0.0, 1.0));
        // 40° aside: still forward, plus the side key.
        assert_eq!(keys_for_head(1.0, 0.0, 0.0, -40.0), (1.0, -1.0));
        assert_eq!(keys_for_head(0.0, 0.0, 0.0, 90.0), (0.0, 0.0));
    }
}
