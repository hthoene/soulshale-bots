//! Finding a stronghold like a player: eyes of ender (blaze powder and ender pearls), one
//! thrown into the open sky shows the way, a second one thrown some way to the side crosses
//! the first line at the stronghold; on the way the eyes that drop are picked up again.
//! Where an eye sinks into the ground the bot digs down (through the sea floor when the
//! stronghold lies under the sea) until the stronghold's walls or the End portal frames are
//! in view and walks into the portal room. Entering the End is not part of it.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use soulbot_data::GameData;
use soulbot_net::BlockPos;
use soulbot_net::out::Hand;
use soulbot_path::Goal as PathGoal;
use soulbot_world::sight;

use crate::career::Journey;
use crate::planner::{self, Next};
use crate::skills::{CollectDrops, Explore, GoTo, SeaShaft};
use crate::util::{self, Held};
use crate::{Action, Ctx, Goal, Plan, Skill, Status};

/// How far End portal frames are looked for (about the view distance).
const FRAME_SIGHT: i32 = 96;
/// How far the bot walks to the side of the first line for the second throw.
const SIDE_STEP: f64 = 40.0;
/// The step that walks to the side of the first line.
const SIDE_WALK: &str = "to the side for a second eye";
/// Within this distance of the crossing the bot throws again to see the eye sink (Vanilla's
/// eye goes down within 12 blocks of the stronghold).
const NEAR: f64 = 8.0;
/// From this distance on the crossing is gone to by path instead of in travel legs.
const PATH_NEAR: f64 = 64.0;
/// The longest travel leg between two checks of the heading.
const TRAVEL_LEG: f64 = 400.0;
/// How far down the bot digs in one go at the stronghold (they lie deep, far below the
/// view of the frames from the surface).
const DIG_STEP: i32 = 24;
/// From this distance on the portal room is gone to by path (squared blocks are compared).
const ROOM_PATH: i64 = 40;
/// The walk into the portal room.
const ROOM_WALK: &str = "the End portal room";
/// Health below which the bot heals before a dive.
const HEAL_FIRST: f32 = 14.0;
/// Tries to pick up one dropped eye before it is left where it is (under water, in lava).
const PICKUP_TRIES: u32 = 3;
/// How close stronghold walls must be to count as reached while digging down.
const WALL_SIGHT: i32 = 16;
/// Searches around the stronghold before the goal gives up.
const MAX_SEARCHES: u32 = 4;
/// Failed steps in a row before the goal gives up.
const MAX_FAILS: u32 = 8;
/// Ticks an eye of ender flies before it drops or breaks (Vanilla: 80), with a margin.
const EYE_LIFE: u64 = 100;

fn named(name: &str) -> u16 {
    soulbot_data::item(name).unwrap_or(0)
}

/// What one thrown eye showed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sighting {
    /// Where it was thrown (x, z).
    pub from: [f64; 2],
    /// The unit direction it flew (x, z).
    pub dir: [f64; 2],
    /// It went down instead of up: the stronghold is right there.
    pub sank: bool,
    /// Where it was seen last (x, z).
    pub end: [f64; 2],
}

/// Where two sightings cross ahead of both throws (none: nearly parallel).
pub fn crossing(a: &Sighting, b: &Sighting) -> Option<[f64; 2]> {
    let cross = a.dir[0] * b.dir[1] - a.dir[1] * b.dir[0];
    // Below about half a degree the crossing is too uncertain.
    if cross.abs() < 0.009 {
        return None;
    }
    let d = [b.from[0] - a.from[0], b.from[1] - a.from[1]];
    let t = (d[0] * b.dir[1] - d[1] * b.dir[0]) / cross;
    let s = (d[0] * a.dir[1] - d[1] * a.dir[0]) / cross;
    if t <= 0.0 || s <= 0.0 || t > 20_000.0 {
        return None;
    }
    Some([a.from[0] + a.dir[0] * t, a.from[1] + a.dir[1] * t])
}

/// The crossing of a new sighting with the earlier one it makes the widest angle with,
/// among those thrown at least 16 blocks away (lines from nearly the same place cross
/// anywhere).
pub fn best_crossing(earlier: &[Sighting], s: &Sighting) -> Option<[f64; 2]> {
    earlier
        .iter()
        .filter(|e| !e.sank && (e.from[0] - s.from[0]).hypot(e.from[1] - s.from[1]) >= 16.0)
        .filter_map(|e| {
            let angle = (e.dir[0] * s.dir[1] - e.dir[1] * s.dir[0]).abs();
            crossing(e, s).map(|c| (angle, c))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, c)| c)
}

/// Blocks strongholds are built of.
fn stronghold_blocks() -> Vec<u16> {
    [
        "stone_bricks",
        "mossy_stone_bricks",
        "cracked_stone_bricks",
        "infested_stone_bricks",
        "infested_mossy_stone_bricks",
        "infested_cracked_stone_bricks",
    ]
    .into_iter()
    .filter_map(soulbot_data::block)
    .collect()
}

/// The goal `stronghold`.
#[derive(Debug)]
pub struct Stronghold {
    /// Eyes to have before the first throw, when they can be made.
    eyes: u32,
    stocked: bool,
    sightings: Vec<Sighting>,
    estimate: Option<[f64; 2]>,
    /// The eye sank here: the stronghold is below.
    close: Option<[f64; 2]>,
    /// The side of the first line walked to (1 or -1), and failed walks there.
    side: Option<f64>,
    side_tries: u32,
    journey: Option<Journey>,
    /// Digging down at the stronghold has begun (the column is left for good).
    dug_in: bool,
    /// A throw where the lines crossed did not sink: the stronghold is close.
    near_miss: bool,
    /// Dropped eyes (entity ids), once per try to pick one up.
    pickups: Vec<i32>,
    /// A dive for the sea shaft was given up: a breath before the next.
    dived: bool,
    searches: u32,
    fails: u32,
    frame: Option<BlockPos>,
    slot: Arc<Mutex<Option<Sighting>>>,
}

impl Stronghold {
    pub fn new(v: &Value) -> Self {
        let eyes = v
            .get("eyes")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(2)
            .max(1);
        Self {
            eyes,
            stocked: false,
            sightings: Vec::new(),
            estimate: None,
            close: None,
            side: None,
            side_tries: 0,
            journey: None,
            dug_in: false,
            near_miss: false,
            pickups: Vec::new(),
            dived: false,
            searches: 0,
            fails: 0,
            frame: None,
            slot: Arc::default(),
        }
    }

    fn take_sighting(&mut self, ctx: &mut Ctx<'_>) {
        let Some(s) = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        else {
            return;
        };
        if s.sank {
            ctx.out.decide(format!(
                "stronghold: the eye sank at {:.0} {:.0}, digging down there",
                s.end[0], s.end[1]
            ));
            self.close = Some(s.end);
            self.journey = None;
        } else {
            ctx.out.decide(format!(
                "stronghold: the eye flew towards heading {:.0}°",
                s.dir[1].atan2(s.dir[0]).to_degrees().rem_euclid(360.0)
            ));
            if let Some(c) = best_crossing(&self.sightings, &s) {
                ctx.out.decide(format!(
                    "stronghold: the two lines cross at {:.0} {:.0}",
                    c[0], c[1]
                ));
                self.estimate = Some(c);
            }
        }
        self.sightings.push(s);
        self.journey = None;
    }

    /// End portal frames in view: the room is there.
    fn portal_room(&mut self, ctx: &mut Ctx<'_>) -> Option<Plan> {
        let frame = soulbot_data::block("end_portal_frame")?;
        let world = ctx.world;
        let feet = world.feet();
        let frames = world.find_blocks(feet, FRAME_SIGHT, 12, |s| s.block().0 == frame);
        let first = *frames.first()?;
        if self.frame.is_none() {
            ctx.out
                .decide(format!("stronghold: End portal frames in view at {first}"));
        }
        self.frame = Some(first);
        if feet.dist_sq(first) <= 25 {
            let with_eye = frames
                .iter()
                .filter(|&&p| {
                    soulbot_world::BlockView::state(world, p)
                        .is_some_and(|s| s.value_by_name("eye").is_some_and(|v| v == "true"))
                })
                .count();
            ctx.out.decide(format!(
                "stronghold: in the End portal room, {} frames seen, {with_eye} with an eye",
                frames.len()
            ));
            return Some(Plan::Done);
        }
        // Far below or under the sea: digging down comes first (at the frames when no eye
        // has sunk yet).
        if self.close.is_none() {
            self.close = Some([f64::from(first.x) + 0.5, f64::from(first.z) + 0.5]);
        }
        if ctx.body.in_water || !self.dug_in || feet.dist_sq(first) > ROOM_PATH * ROOM_PATH {
            return None;
        }
        Some(Plan::Skill(Box::new(GoTo::new(
            PathGoal::Near(first.up(), 3.0),
            ROOM_WALK,
        ))))
    }

    /// Eyes to throw: made before the first throw (as many as wanted that can be made with
    /// what is in reach), later only when none is left.
    fn eyes_first(&mut self, ctx: &mut Ctx<'_>) -> Option<Plan> {
        let eye = named("ender_eye");
        let have = ctx.world.inventory.count(eye);
        if !self.stocked && have < self.eyes {
            match planner::probe(ctx, eye, self.eyes) {
                Next::Do(s) => return Some(Plan::Skill(s)),
                Next::Have | Next::Impossible(_) => self.stocked = true,
            }
        }
        if have > 0 {
            return None;
        }
        Some(match planner::next_step(ctx, eye, 1) {
            Next::Do(s) => Plan::Skill(s),
            Next::Have => Plan::Wait,
            Next::Impossible(e) => {
                Plan::Failed(format!("no eye of ender left and none can be made: {e}"))
            }
        })
    }

    /// Down at the place the eye sank (a dry shaft through the sea floor first when it is
    /// under water) until the stronghold's walls are close, then into it and around.
    fn dig_down(&mut self, ctx: &mut Ctx<'_>, at: [f64; 2]) -> Plan {
        let feet = ctx.world.feet();
        let (x, z) = (soulbot_net::floor_i32(at[0]), soulbot_net::floor_i32(at[1]));
        // In the sea above the stronghold: a dry shaft through the sea floor at the column.
        if ctx.body.in_water {
            let (dx, dz) = (f64::from(feet.x - x), f64::from(feet.z - z));
            if dx.hypot(dz) > 3.0 {
                return Plan::Skill(Box::new(GoTo::new(
                    PathGoal::Column(x, z, 2.0),
                    "where the eye sank",
                )));
            }
            if ctx.world.player.health < HEAL_FIRST {
                // Hurt: healing up at the surface first (a dive costs air and some health).
                return Plan::Wait;
            }
            ctx.out
                .decide("stronghold: under the sea, a dry shaft through the sea floor".to_owned());
            let shaft = SeaShaft::new(feet.x, feet.z);
            return Plan::Skill(Box::new(if self.dived {
                shaft.after_dive()
            } else {
                shaft
            }));
        }
        let bricks = stronghold_blocks();
        let wall = util::nearest_block(ctx, WALL_SIGHT, |s| bricks.contains(&s.block().0));
        if let Some(b) = wall {
            if !self.dug_in {
                ctx.out
                    .decide(format!("stronghold: its walls are in view at {b}"));
                self.dug_in = true;
            }
            if self.searches == 0 && feet.dist_sq(b) > 9 {
                self.searches = 1;
                return Plan::Skill(Box::new(GoTo::new(
                    PathGoal::Near(b, 2.5),
                    "into the stronghold",
                )));
            }
        } else if !self.dug_in {
            let (dx, dz) = (f64::from(feet.x - x), f64::from(feet.z - z));
            if dx.hypot(dz) > 3.0 {
                return Plan::Skill(Box::new(GoTo::new(
                    PathGoal::Column(x, z, 2.0),
                    "where the eye sank",
                )));
            }
            self.dug_in = true;
        }
        let bottom = ctx.world.min_y + 6;
        // The frames are known: down to their level, then to them.
        if let Some(f) = self.frame {
            let level = f.y + 1;
            if feet.y > level + 2 {
                return Plan::Skill(Box::new(GoTo::new(
                    PathGoal::Y((feet.y - DIG_STEP).max(level)),
                    "down to the stronghold",
                )));
            }
            return Plan::Skill(Box::new(GoTo::new(PathGoal::Near(f.up(), 3.0), ROOM_WALK)));
        }
        if wall.is_none() && feet.y > bottom {
            let to = (feet.y - DIG_STEP).max(bottom);
            return Plan::Skill(Box::new(GoTo::new(
                PathGoal::Y(to),
                "down to the stronghold",
            )));
        }
        if self.searches >= MAX_SEARCHES {
            return Plan::Failed(format!(
                "no End portal frames in view after digging down and {MAX_SEARCHES} searches around"
            ));
        }
        self.searches += 1;
        let frames: Vec<u16> = soulbot_data::block("end_portal_frame")
            .into_iter()
            .collect();
        Plan::Skill(Box::new(
            Explore::underground(feet.y, 32, 1).looking_for(frames),
        ))
    }

    /// On towards `target` (x, z) in legs.
    fn travel(&mut self, ctx: &mut Ctx<'_>, target: [f64; 2], stop_short: f64) -> Plan {
        let p = ctx.body.pos;
        let (dx, dz) = (target[0] - p[0], target[1] - p[2]);
        let dist = dx.hypot(dz);
        let journey = self.journey.get_or_insert_with(|| {
            let heading = dz.atan2(dx).to_degrees().rem_euclid(360.0);
            let leg = (dist - stop_short).clamp(8.0, TRAVEL_LEG);
            ctx.out.decide(format!(
                "stronghold: {dist:.0} blocks to go at heading {heading:.0}°"
            ));
            // Whole blocks, a few hundred at most.
            Journey::new(
                u32::try_from(soulbot_net::floor_i32(leg)).unwrap_or(8),
                Some(heading),
            )
        });
        match journey.next(ctx) {
            Plan::Done | Plan::Failed(_) => {
                self.journey = None;
                Plan::Wait
            }
            p => p,
        }
    }

    /// A throw from firm ground: the eye is watched for a few seconds, and one thrown from
    /// the water is lost there.
    fn throw(&self, ctx: &Ctx<'_>) -> Plan {
        // Swimming, the eye is thrown with the head above the water (it falls into the
        // water then and floats there).
        if ctx.body.eyes_in_water || (!ctx.body.on_ground && !ctx.body.in_water) {
            return Plan::Wait;
        }
        Plan::Skill(Box::new(ThrowEye::new(self.slot.clone())))
    }

    /// The next throw or the way to it.
    fn locate(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        let p = ctx.body.pos;
        let Some(last) = self.sightings.last().copied() else {
            return self.throw(ctx);
        };
        let from_last = (p[0] - last.from[0]).hypot(p[2] - last.from[1]);
        if let Some(est) = self.estimate {
            let dist = (est[0] - p[0]).hypot(est[1] - p[2]);
            if dist > PATH_NEAR {
                return self.travel(ctx, est, PATH_NEAR / 2.0);
            }
            if dist > NEAR {
                self.journey = None;
                return Plan::Skill(Box::new(GoTo::new(
                    PathGoal::Column(
                        soulbot_net::floor_i32(est[0]),
                        soulbot_net::floor_i32(est[1]),
                        NEAR / 2.0,
                    ),
                    "to where the lines cross",
                )));
            }
            if from_last > NEAR {
                return self.throw(ctx);
            }
            // Thrown here and it did not sink: the crossing was off; a new one comes with
            // this line, else on along it a short way.
            self.estimate = None;
            self.near_miss = true;
            return Plan::Wait;
        }
        if self.sightings.len() == 1 && self.side_tries < 3 {
            // To the side of the first line, for a second line that crosses it.
            let perp = [-last.dir[1], last.dir[0]];
            let off = (p[0] - last.from[0]) * perp[0] + (p[2] - last.from[1]) * perp[1];
            if off.abs() >= SIDE_STEP * 0.6 {
                return self.throw(ctx);
            }
            let side = *self
                .side
                .get_or_insert_with(|| if ctx.rng.chance(0.5) { 1.0 } else { -1.0 });
            let at = BlockPos::new(
                soulbot_net::floor_i32(last.from[0] + perp[0] * SIDE_STEP * side),
                ctx.world.feet().y,
                soulbot_net::floor_i32(last.from[1] + perp[1] * SIDE_STEP * side),
            );
            return Plan::Skill(Box::new(GoTo::new(PathGoal::Near(at, 6.0), SIDE_WALK)));
        }
        // No crossing (yet): along the last line and throw again (close to the stronghold
        // after a throw that missed it, a short way).
        let leg = if self.near_miss { 24.0 } else { TRAVEL_LEG };
        if from_last >= leg * 0.75 || (self.sightings.len() == 1 && from_last >= 16.0) {
            return self.throw(ctx);
        }
        let ahead = [
            last.from[0] + last.dir[0] * (from_last + leg),
            last.from[1] + last.dir[1] * (from_last + leg),
        ];
        self.travel(ctx, ahead, 0.0)
    }
}

/// Registers the goal type `stronghold`.
pub fn register(r: &mut crate::GoalRegistry) {
    r.register(
        "stronghold",
        "In the Overworld: find a stronghold's End portal room with eyes of ender ({eyes?}: made first when possible, default 2): throw, walk aside, throw again, travel to where the lines cross, dig down where an eye sinks, walk to the portal frames.",
        |v| Ok(Box::new(Stronghold::new(v))),
    );
}

impl Goal for Stronghold {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        format!("stronghold ({} eyes thrown)", self.sightings.len())
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if !ctx.world.dimension.ends_with("overworld") {
            return Plan::Failed("not in the Overworld".to_owned());
        }
        if self.fails >= MAX_FAILS {
            return Plan::Failed(format!("{MAX_FAILS} failed steps in a row"));
        }
        self.take_sighting(ctx);
        if let Some(plan) = self.portal_room(ctx) {
            return plan;
        }
        // A dropped eye is picked up again (it is worth a blaze rod and a pearl).
        let eye = named("ender_eye");
        if let Some(e) = ctx
            .world
            .nearby_entities(24.0, |e| e.item.as_ref().is_some_and(|s| s.item == eye))
            .first()
        {
            let at = BlockPos::containing(e.pos[0], e.pos[1] + 0.1, e.pos[2]);
            let tries = self.pickups.iter().filter(|&&id| id == e.id).count();
            if !crate::skills::avoided(ctx, at) && tries < PICKUP_TRIES as usize {
                self.pickups.push(e.id);
                return Plan::Skill(Box::new(CollectDrops::near(at, 3.0, 400)));
            }
        }
        if let Some(at) = self.close {
            return self.dig_down(ctx, at);
        }
        if let Some(plan) = self.eyes_first(ctx) {
            return plan;
        }
        self.locate(ctx)
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if let Some(j) = self.journey.as_mut() {
            j.finished(skill, status);
        }
        if skill.contains("dry shaft") {
            self.dived = matches!(status, Status::Failed(_));
        }
        if skill.ends_with(SIDE_WALK) && matches!(status, Status::Failed(_)) {
            // Blocked that way: the other side next time.
            self.side_tries += 1;
            self.side = self.side.map(|s| -s);
        }
        match status {
            Status::Failed(_) => self.fails += 1,
            Status::Done => self.fails = 0,
            Status::Running => {}
        }
    }

    fn keeps(&self, _data: &GameData) -> Vec<u16> {
        ["ender_eye", "ender_pearl", "blaze_powder", "blaze_rod"]
            .into_iter()
            .filter_map(soulbot_data::item)
            .collect()
    }

    fn plan(&self) -> Option<Value> {
        let xz = |p: Option<[f64; 2]>| p.map(|p| [p[0].round(), p[1].round()]);
        Some(json!({
            "eyes_thrown": self.sightings.len(),
            "lines_cross_at": xz(self.estimate),
            "eye_sank_at": xz(self.close),
            "frame_seen_at": self.frame.map(|p| [p.x, p.y, p.z]),
        }))
    }
}

/// Throws an eye of ender into the open sky and watches where it flies.
#[derive(Debug)]
pub struct ThrowEye {
    slot: Arc<Mutex<Option<Sighting>>>,
    look: Option<(f32, f32)>,
    waited: u32,
    thrown_at: Option<u64>,
    from: [f64; 3],
    eyes_before: u32,
    existing: Vec<i32>,
    eye: Option<i32>,
    first: [f64; 3],
    last: [f64; 3],
}

impl ThrowEye {
    pub fn new(slot: Arc<Mutex<Option<Sighting>>>) -> Self {
        Self {
            slot,
            look: None,
            waited: 0,
            thrown_at: None,
            from: [0.0; 3],
            eyes_before: 0,
            existing: Vec::new(),
            eye: None,
            first: [0.0; 3],
            last: [0.0; 3],
        }
    }

    fn eye_ids(ctx: &Ctx<'_>) -> Vec<i32> {
        ctx.world
            .entities
            .values()
            .filter(|e| e.name() == "eye_of_ender")
            .map(|e| e.id)
            .collect()
    }

    /// A look upwards whose view ray hits no block within reach (a click there uses the
    /// item instead of a block).
    fn open_sky(ctx: &Ctx<'_>) -> Option<(f32, f32)> {
        let eye = ctx.body.eye();
        let start = ctx.body.yaw;
        (0..8u8)
            .map(|i| start + f32::from(i) * 45.0)
            .flat_map(|yaw| [(yaw, -35.0), (yaw, -60.0)])
            .find(|&(yaw, pitch)| {
                sight::crosshair(ctx.world, eye, yaw, pitch, sight::BLOCK_REACH).is_none()
            })
    }

    fn watch(&mut self, ctx: &mut Ctx<'_>, thrown: u64) -> Status {
        let since = ctx.tick.saturating_sub(thrown);
        if self.eye.is_none() {
            let from = self.from;
            self.eye = ctx
                .world
                .nearby_entities(64.0, |e| {
                    e.name() == "eye_of_ender"
                        && !self.existing.contains(&e.id)
                        && e.dist_sq(from) <= 6.0 * 6.0
                })
                .first()
                .map(|e| e.id);
            if let Some(e) = self.eye.and_then(|id| ctx.world.entities.get(&id)) {
                self.first = e.pos;
                self.last = e.pos;
            } else if since > 20 {
                let eyes = ctx.world.inventory.count(named("ender_eye"));
                return Status::Failed(if eyes >= self.eyes_before {
                    "the eye was not thrown (the server knows no stronghold)".to_owned()
                } else {
                    "the thrown eye was not seen".to_owned()
                });
            }
            return Status::Running;
        }
        let alive = self.eye.and_then(|id| ctx.world.entities.get(&id));
        if let Some(e) = alive {
            self.last = e.pos;
            ctx.out.look_at(ctx.body, e.pos);
        }
        if alive.is_some() && since < EYE_LIFE {
            return Status::Running;
        }
        if self.conclude(1.0) {
            Status::Done
        } else {
            Status::Failed("the eye did not move".to_owned())
        }
    }

    /// What the eye showed, into the goal's slot, once it moved at least `min` blocks to a
    /// side or went down.
    fn conclude(&mut self, min: f64) -> bool {
        if self.eye.is_none() {
            return false;
        }
        let d = [self.last[0] - self.first[0], self.last[2] - self.first[2]];
        let len = d[0].hypot(d[1]);
        let sank = self.last[1] < self.first[1] - 0.5;
        if len < min && !sank {
            return false;
        }
        let dir = if len > 0.0 {
            [d[0] / len, d[1] / len]
        } else {
            [0.0, 0.0]
        };
        *self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Sighting {
            from: [self.first[0], self.first[2]],
            dir,
            sank: sank || len < 1.0,
            end: [self.last[0], self.last[2]],
        });
        self.eye = None;
        true
    }
}

impl Skill for ThrowEye {
    fn name(&self) -> String {
        "throw an eye of ender".to_owned()
    }

    /// Interrupted while the eye flies: what it showed so far counts when it went far
    /// enough to tell the way.
    fn cancel(&mut self, _ctx: &mut Ctx<'_>) {
        self.conclude(3.0);
    }

    /// Thrown: the eye is being watched.
    fn busy(&self) -> bool {
        self.thrown_at.is_some()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        // Swimming: the head stays above the water.
        ctx.out.controls.jump = ctx.body.in_water;
        if let Some(t) = self.thrown_at {
            return self.watch(ctx, t);
        }
        let eye = named("ender_eye");
        match util::hold(ctx, |i| i == eye) {
            Held::Ready => {}
            Held::Pending => return Status::Running,
            Held::Missing => return Status::Failed("no eye of ender".to_owned()),
        }
        if self.look.is_none() {
            self.look = Self::open_sky(ctx);
            if self.look.is_none() {
                return Status::Failed("no open sky to throw an eye into".to_owned());
            }
        }
        let Some((yaw, pitch)) = self.look else {
            return Status::Running;
        };
        ctx.out.look = Some((yaw, pitch));
        ctx.out.steering = false;
        if !util::aim_first(ctx, 4.0, &mut self.waited) {
            return Status::Running;
        }
        self.eyes_before = ctx.world.inventory.count(eye);
        self.existing = Self::eye_ids(ctx);
        let p = ctx.body.pos;
        self.from = [p[0], p[1] + 0.9, p[2]];
        ctx.out.act(Action::UseItem(Hand::Main));
        self.thrown_at = Some(ctx.tick);
        Status::Running
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_lines_cross_ahead() {
        let a = Sighting {
            from: [0.0, 0.0],
            dir: [1.0, 0.0],
            sank: false,
            end: [10.0, 0.0],
        };
        let inv = 1.0 / 2f64.sqrt();
        let b = Sighting {
            from: [0.0, 100.0],
            dir: [inv, -inv],
            sank: false,
            end: [7.0, 93.0],
        };
        let c = crossing(&a, &b).unwrap_or([0.0, 0.0]);
        assert!((c[0] - 100.0).abs() < 1e-6 && c[1].abs() < 1e-6, "{c:?}");
        // Parallel lines and lines that cross behind a throw give nothing.
        assert!(crossing(&a, &a).is_none());
        let behind = Sighting {
            dir: [-inv, -inv],
            ..b
        };
        assert!(crossing(&a, &behind).is_none());
    }
}
