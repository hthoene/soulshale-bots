//! Following a player like a person would: by sight while the player is in view, else by the
//! locator bar (the exact block, the chunk or only the direction), over any distance. Flying,
//! swimming and teleporting players are followed on the ground below them; a failed path is
//! planned again (allowing building, then digging), and a player out of reach is waited for.

use soulbot_net::{BlockPos, Locator};
use soulbot_path::{Goal as PathGoal, can_stand, passable};
use soulbot_world::BlockView;

use super::GoTo;
use crate::{Action, Ctx, Skill, Status};

/// Ticks without getting closer before the bot says it cannot reach the player.
const STALL_TICKS: u64 = 600;
/// Ticks the player may be offline before following ends.
const OFFLINE_TICKS: u64 = 1200;
/// Ticks without any idea where the player is before the bot says so.
const LOST_TICKS: u64 = 100;
/// Shortest time between two new paths towards a moving target.
const REPLAN_TICKS: u64 = 20;
/// Pause after a failed path before the next try.
const RETRY_TICKS: u64 = 40;
/// How far ahead the bot heads for a player it only knows the direction of.
const DIRECTION_LEG: f64 = 64.0;

/// Where the followed player is, as well as the bot knows.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Target {
    /// In view: the player's position and the ground below it.
    Seen([f64; 3], BlockPos),
    /// A block on the ground (locator bar, or where the player was last seen).
    Block(BlockPos),
    /// Somewhere in a column (a chunk of the locator bar): x, z, radius.
    Area(i32, i32, f64),
    /// Only the direction (a horizontal unit vector).
    Direction([f64; 2]),
}

impl Target {
    /// The horizontal centre the bot heads for.
    fn center(self, from: [f64; 3]) -> [f64; 2] {
        match self {
            Target::Seen(_, g) | Target::Block(g) => [f64::from(g.x) + 0.5, f64::from(g.z) + 0.5],
            Target::Area(x, z, _) => [f64::from(x) + 0.5, f64::from(z) + 0.5],
            Target::Direction(d) => [
                from[0] + d[0] * DIRECTION_LEG,
                from[2] + d[1] * DIRECTION_LEG,
            ],
        }
    }

    /// How far the bot still is: horizontal distance, or for a direction how far it is
    /// behind along it (smaller is better in both cases).
    fn remaining(self, from: [f64; 3]) -> f64 {
        match self {
            Target::Direction(d) => -(from[0] * d[0] + from[2] * d[1]),
            _ => {
                let c = self.center(from);
                (c[0] - from[0]).hypot(c[1] - from[2])
            }
        }
    }
}

/// What the bot last told the player (said once until things change).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Said {
    Lost,
    Unreachable,
}

/// Keeps close to a player; with [`Follow::until_close`] it ends once there (`come here`).
#[derive(Debug)]
pub struct Follow {
    player: String,
    distance: f64,
    until_close: bool,
    walk: Option<(GoTo, PathGoal)>,
    replan_at: u64,
    /// 0: walk only, 1: also build, 2: also dig. Raised by failed paths, reset when close.
    effort: u8,
    /// The ground below the player when it was last seen (or shown exactly).
    last_seen: Option<BlockPos>,
    /// Progress: the best `remaining` so far, its tick and the target kind it belongs to.
    best: f64,
    progress_at: u64,
    tracked: Option<std::mem::Discriminant<Target>>,
    offline_since: Option<u64>,
    lost_since: Option<u64>,
    said: Option<Said>,
}

impl Follow {
    pub fn new(player: impl Into<String>, distance: f64) -> Self {
        Self {
            player: player.into(),
            distance: distance.max(1.5),
            until_close: false,
            walk: None,
            replan_at: 0,
            effort: 0,
            last_seen: None,
            best: f64::INFINITY,
            progress_at: 0,
            tracked: None,
            offline_since: None,
            lost_since: None,
            said: None,
        }
    }

    /// Ends (done) once the bot is close to the player.
    pub fn until_close(mut self) -> Self {
        self.until_close = true;
        self
    }

    fn say(&mut self, ctx: &mut Ctx<'_>, what: Said) {
        if self.said == Some(what) {
            return;
        }
        self.said = Some(what);
        let p = &self.player;
        let text = match what {
            Said::Lost => format!("{p}, I can't see where you are. I'll wait here."),
            Said::Unreachable => format!("{p}, I can't reach you. I'll wait here."),
        };
        ctx.out.note(text.clone());
        ctx.out.act(Action::Chat(text));
    }

    fn stop_walking(&mut self, ctx: &mut Ctx<'_>) {
        if let Some((mut w, _)) = self.walk.take() {
            w.cancel(ctx);
        }
    }

    /// Where the player is: seen, else the locator bar, else where it was last seen.
    fn locate(&mut self, ctx: &Ctx<'_>, uuid: u128) -> Option<Target> {
        if let Some(e) = ctx.world.entities.values().find(|e| e.uuid == uuid) {
            let at = BlockPos::containing(e.pos[0], e.pos[1] + 0.1, e.pos[2]);
            let g = ground(ctx, at);
            self.last_seen = Some(g);
            return Some(Target::Seen(e.pos, g));
        }
        match ctx.world.waypoints.get(&uuid) {
            Some(Locator::Block(b)) => {
                let g = ground(ctx, *b);
                self.last_seen = Some(g);
                Some(Target::Block(g))
            }
            Some(Locator::Chunk(x, z)) => Some(Target::Area(x * 16 + 8, z * 16 + 8, 8.0)),
            Some(Locator::Azimuth(a)) => Some(Target::Direction(Locator::azimuth_direction(*a))),
            None => {
                // Not shown anywhere (other dimension, hidden): go where it was last seen.
                let b = self.last_seen?;
                let target = Target::Block(b);
                (target.remaining(ctx.body.pos) > self.distance).then_some(target)
            }
        }
    }

    /// Close enough: within the distance, or on the ground right below a flying player.
    fn close(&self, ctx: &Ctx<'_>, pos: [f64; 3], ground: BlockPos) -> bool {
        let b = ctx.body.pos;
        if (0..3).map(|i| (pos[i] - b[i]).powi(2)).sum::<f64>() <= self.distance.powi(2) {
            return true;
        }
        let horizontal = (pos[0] - b[0]).hypot(pos[2] - b[2]);
        horizontal <= self.distance && (ctx.world.feet().y - ground.y).abs() <= 1
    }

    fn path_goal(&self, ctx: &Ctx<'_>, target: Target) -> PathGoal {
        let near = (self.distance - 1.0).max(1.0);
        match target {
            Target::Seen(_, g) | Target::Block(g) => PathGoal::Near(g, near),
            Target::Area(x, z, r) => PathGoal::Column(x, z, r),
            Target::Direction(_) => {
                let c = target.center(ctx.body.pos);
                #[allow(clippy::cast_possible_truncation, reason = "block coordinates")]
                PathGoal::Column(c[0].floor() as i32, c[1].floor() as i32, 8.0)
            }
        }
    }

    /// Notes progress towards the target; a new kind of target starts over.
    fn track_progress(&mut self, ctx: &mut Ctx<'_>, target: Target) {
        let kind = std::mem::discriminant(&target);
        let remaining = target.remaining(ctx.body.pos);
        if self.tracked != Some(kind) || remaining < self.best - 1.0 {
            self.tracked = Some(kind);
            self.best = remaining;
            self.progress_at = ctx.tick;
            if self.said == Some(Said::Unreachable) {
                self.said = None;
            }
        }
        if ctx.tick.saturating_sub(self.progress_at) >= STALL_TICKS {
            self.say(ctx, Said::Unreachable);
        }
    }

    fn walk_to(&mut self, ctx: &mut Ctx<'_>, goal: PathGoal) {
        let renew = ctx.tick >= self.replan_at
            && self
                .walk
                .as_ref()
                .is_none_or(|(_, old)| moved(*old, goal, ctx.body.pos));
        if renew {
            self.stop_walking(ctx);
            let w = GoTo::new(goal, &self.player);
            let w = match self.effort {
                0 => w.walk_only(),
                1 => w.no_dig(),
                _ => w,
            };
            self.walk = Some((w, goal));
            self.replan_at = ctx.tick + REPLAN_TICKS;
        }
        let Some((w, _)) = self.walk.as_mut() else {
            stay_afloat(ctx);
            return;
        };
        match w.tick(ctx) {
            Status::Running => {}
            Status::Done => self.walk = None,
            Status::Failed(why) => {
                ctx.out.note(format!("follow {}: {why}", self.player));
                self.walk = None;
                self.effort = (self.effort + 1).min(2);
                self.replan_at = ctx.tick + RETRY_TICKS;
            }
        }
    }
}

impl Skill for Follow {
    fn name(&self) -> String {
        if self.until_close {
            format!("come to {}", self.player)
        } else {
            format!("follow {}", self.player)
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let Some(uuid) = ctx.world.player_uuid(&self.player) else {
            self.stop_walking(ctx);
            stay_afloat(ctx);
            let since = *self.offline_since.get_or_insert(ctx.tick);
            if ctx.tick - since >= OFFLINE_TICKS {
                return Status::Failed(format!("{} is not online", self.player));
            }
            return Status::Running;
        };
        self.offline_since = None;
        let target = self.locate(ctx, uuid);
        if let Some(Target::Seen(pos, g)) = target
            && self.close(ctx, pos, g)
        {
            self.stop_walking(ctx);
            if self.until_close {
                return Status::Done;
            }
            ctx.out.look_at(ctx.body, [pos[0], pos[1] + 1.6, pos[2]]);
            stay_afloat(ctx);
            self.effort = 0;
            self.said = None;
            self.tracked = None;
            self.lost_since = None;
            return Status::Running;
        }
        let Some(target) = target else {
            self.stop_walking(ctx);
            stay_afloat(ctx);
            let since = *self.lost_since.get_or_insert(ctx.tick);
            if ctx.tick - since >= LOST_TICKS {
                self.say(ctx, Said::Lost);
            }
            return Status::Running;
        };
        self.lost_since = None;
        if self.said == Some(Said::Lost) {
            self.said = None;
        }
        self.track_progress(ctx, target);
        let goal = self.path_goal(ctx, target);
        self.walk_to(ctx, goal);
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        self.stop_walking(ctx);
    }
}

/// Keeps the head above water while not walking (a person treads water, it does not sink).
fn stay_afloat(ctx: &mut Ctx<'_>) {
    if ctx.body.in_water {
        ctx.out.controls.jump = true;
    }
}

/// The block on the ground below `at` (a flying player's shadow); water stops the search.
/// Unknown blocks (chunk not loaded) keep `at`.
fn ground(ctx: &Ctx<'_>, at: BlockPos) -> BlockPos {
    let mut p = at;
    for _ in 0..64 {
        let Some(s) = ctx.world.state(p) else {
            return at;
        };
        if !s.fluid_state().is_empty() || can_stand(ctx.world, ctx.data, p) {
            return p;
        }
        if !passable(s) {
            return at;
        }
        p = p.down();
    }
    at
}

/// Whether the target moved enough for a new path: a quarter of the distance, at least
/// three blocks (far targets are not re-planned for every step they take).
fn moved(old: PathGoal, new: PathGoal, from: [f64; 3]) -> bool {
    let (Some(a), Some(b)) = (goal_center(old), goal_center(new)) else {
        return true;
    };
    let shift = (a[0] - b[0]).hypot(a[1] - b[1]);
    let dist = (b[0] - from[0]).hypot(b[1] - from[2]);
    shift >= (dist / 4.0).max(3.0)
}

fn goal_center(g: PathGoal) -> Option<[f64; 2]> {
    match g {
        PathGoal::Near(b, _) => Some([f64::from(b.x) + 0.5, f64::from(b.z) + 0.5]),
        PathGoal::Column(x, z, _) => Some([f64::from(x) + 0.5, f64::from(z) + 0.5]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn azimuth_points_from_receiver_to_player() {
        // Vanilla: angle = atan2(d.z, d.x) of (receiver - source) rotated clockwise by 90°,
        // where rotateClockwise90(x, z) = (-z, x).
        for (dx, dz) in [(10.0, 0.0), (0.0, 10.0), (-7.0, 3.0), (2.0, -9.0)] {
            let (rx, rz) = (-dx, -dz); // receiver - source
            #[allow(clippy::cast_possible_truncation, reason = "Vanilla sends a float")]
            let angle = f64::atan2(rx, -rz) as f32;
            let d = Locator::azimuth_direction(angle);
            let len = f64::hypot(dx, dz);
            assert!((d[0] - dx / len).abs() < 1e-5, "{dx} {dz}: {d:?}");
            assert!((d[1] - dz / len).abs() < 1e-5, "{dx} {dz}: {d:?}");
        }
    }

    #[test]
    fn direction_progress_grows_along_the_direction() {
        let t = Target::Direction([1.0, 0.0]);
        assert!(t.remaining([10.0, 64.0, 0.0]) < t.remaining([0.0, 64.0, 0.0]));
        let far = Target::Area(100, 0, 8.0);
        assert!(far.remaining([50.0, 64.0, 0.0]) < far.remaining([0.0, 64.0, 0.0]));
    }

    #[test]
    fn far_targets_are_not_replanned_for_small_moves() {
        let from = [0.0, 64.0, 0.0];
        let a = PathGoal::Column(100, 0, 8.0);
        assert!(!moved(a, PathGoal::Column(110, 0, 8.0), from));
        assert!(moved(a, PathGoal::Column(140, 0, 8.0), from));
        let near = PathGoal::Near(BlockPos::new(4, 64, 0), 2.0);
        assert!(moved(
            near,
            PathGoal::Near(BlockPos::new(8, 64, 0), 2.0),
            from
        ));
    }
}
