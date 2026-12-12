//! A Nether fortress like a player works it: travel in one direction over there until its
//! dark bricks come into view (turning away from bastions), into the fortress, to the blaze
//! spawner and fight the blazes that come for their rods, or along its corridors to the
//! nether wart that grows in its stair rooms.

use serde_json::{Value, json};
use soulbot_data::GameData;
use soulbot_net::BlockPos;
use soulbot_path::Goal as PathGoal;
use soulbot_world::sight;

use crate::career::Journey;
use crate::planner::{self, Next};
use crate::skills::{GoTo, MineBlock};
use crate::{Ctx, Goal, Plan, Skill, Status};

/// How far the bot looks for fortress bricks and bastions (about the view distance).
const SIGHT: i32 = 96;
/// A search leg in one heading before it is checked again.
const SEARCH_LEG: u32 = 400;
/// How close to the spawner the bot waits for blazes, the spawner in view (they spawn within
/// four blocks of it, and only while a player is within 16).
const SPAWNER_STAND: f64 = 7.0;
/// Where the bot waits when the spawner cannot be got close to: still within its range.
const SPAWNER_RANGE: f64 = 13.0;
/// Ticks the bot waits at the spawner for a blaze before it looks again.
const SPAWNER_WAIT: u32 = 900;
/// The walk to the blaze spawner.
const SPAWNER_WALK: &str = "the blaze spawner";
/// Failed steps in a row before the goal gives up.
const MAX_FAILS: u32 = 8;
/// Fortress spots walked to before the bot has seen it all.
const MAX_SPOTS: usize = 24;

/// Blocks only fortresses are built of.
fn fortress_blocks() -> Vec<u16> {
    ["nether_bricks", "nether_brick_fence", "nether_brick_stairs"]
        .into_iter()
        .filter_map(soulbot_data::block)
        .collect()
}

/// Blocks of bastions (piglin brutes, lava): kept away from on the search.
fn bastion_blocks() -> Vec<u16> {
    [
        "gilded_blackstone",
        "polished_blackstone_bricks",
        "cracked_polished_blackstone_bricks",
    ]
    .into_iter()
    .filter_map(soulbot_data::block)
    .collect()
}

/// The goal `fortress`: `count` of `item` (blaze rods or nether wart) from a fortress.
#[derive(Debug)]
pub struct Fortress {
    item: u16,
    count: u32,
    /// The search heading in degrees (0: +x, 90: +z).
    heading: Option<f64>,
    search: Option<Journey>,
    /// A fortress brick seen, the blaze spawner of it.
    bricks: Option<BlockPos>,
    spawner: Option<BlockPos>,
    /// Fortress spots walked to (the next one is somewhere else).
    visited: Vec<BlockPos>,
    fails: u32,
    /// Walks to the spawner that failed: then a place farther off, still in its range.
    spawner_fails: u32,
}

impl Fortress {
    pub fn new(v: &Value) -> Result<Self, String> {
        let name = v.get("item").and_then(Value::as_str).unwrap_or("blaze_rod");
        let item = soulbot_data::item(name).ok_or_else(|| format!("unknown item {name}"))?;
        if !matches!(soulbot_data::item_name(item), "blaze_rod" | "nether_wart") {
            return Err(format!(
                "a fortress gives blaze_rod or nether_wart, not {name}"
            ));
        }
        let count = v
            .get("count")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(1)
            .max(1);
        Ok(Self {
            item,
            count,
            heading: None,
            search: None,
            bricks: None,
            spawner: None,
            visited: Vec::new(),
            fails: 0,
            spawner_fails: 0,
        })
    }

    fn rods(&self) -> bool {
        soulbot_data::item_name(self.item) == "blaze_rod"
    }

    /// The nearest fortress brick in view.
    fn look_for_fortress(&mut self, ctx: &mut Ctx<'_>) {
        let bricks = fortress_blocks();
        let feet = ctx.world.feet();
        if let Some(p) = ctx
            .world
            .find_blocks(feet, SIGHT, 1, |s| bricks.contains(&s.block().0))
            .first()
            .copied()
        {
            if self.bricks.is_none() {
                ctx.out
                    .decide(format!("fortress: its bricks are in view at {p}"));
                self.search = None;
            }
            self.bricks = Some(p);
        }
    }

    /// A blaze spawner with fortress bricks around it.
    fn look_for_spawner(&mut self, ctx: &mut Ctx<'_>) {
        if self.spawner.is_some() {
            return;
        }
        let Some(spawner) = soulbot_data::block("spawner") else {
            return;
        };
        let bricks = fortress_blocks();
        let world = ctx.world;
        let found = world
            .find_blocks(world.feet(), SIGHT, 4, |s| s.block().0 == spawner)
            .into_iter()
            .find(|&p| {
                !world
                    .find_blocks(p, 6, 1, |s| bricks.contains(&s.block().0))
                    .is_empty()
            });
        if let Some(p) = found {
            ctx.out.decide(format!("fortress: a blaze spawner at {p}"));
            self.spawner = Some(p);
        }
    }

    /// Travelling on in one heading; away from a bastion in view.
    fn search(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        let feet = ctx.world.feet();
        let bastion = bastion_blocks();
        let near_bastion = ctx
            .world
            .find_blocks(feet, 40, 1, |s| bastion.contains(&s.block().0))
            .first()
            .copied();
        let heading = *self
            .heading
            .get_or_insert_with(|| ctx.rng.range_f64(0.0, 360.0));
        if let Some(b) = near_bastion {
            let away = f64::from(feet.z - b.z)
                .atan2(f64::from(feet.x - b.x))
                .to_degrees();
            let turn = (away - heading + 180.0).rem_euclid(360.0) - 180.0;
            if turn.abs() > 60.0 {
                ctx.out
                    .decide(format!("fortress search: a bastion at {b}, turning away"));
                self.heading = Some(away.rem_euclid(360.0));
                self.search = None;
            }
        }
        let heading = self.heading.unwrap_or(heading);
        let search = self.search.get_or_insert_with(|| {
            ctx.out.decide(format!(
                "fortress search: travelling at heading {heading:.0}°"
            ));
            Journey::new(SEARCH_LEG, Some(heading))
        });
        match search.next(ctx) {
            Plan::Skill(s) => Plan::Skill(s),
            Plan::Wait => Plan::Wait,
            // A leg done or blocked for good: on in a new heading (a seeded turn).
            Plan::Done | Plan::Failed(_) => {
                let turn = ctx.rng.range_f64(45.0, 135.0);
                let side = if ctx.rng.chance(0.5) { 1.0 } else { -1.0 };
                self.heading = Some((heading + side * turn).rem_euclid(360.0));
                self.search = None;
                Plan::Wait
            }
        }
    }

    /// In the fortress: the spawner for blazes, else on to a part of it not walked yet.
    fn in_fortress(&mut self, ctx: &mut Ctx<'_>, fortress: BlockPos) -> Plan {
        let feet = ctx.world.feet();
        if self.rods() {
            self.look_for_spawner(ctx);
            if let Some(sp) = self.spawner {
                // Close with the spawner in view, else (that way failed) anywhere in its
                // range with it in view: the blazes come to the bot.
                let stand = if self.spawner_fails.is_multiple_of(2) {
                    SPAWNER_STAND
                } else {
                    SPAWNER_RANGE
                };
                let eye = ctx.body.eye();
                let at = crate::util::center(sp);
                let d = (at[0] - eye[0]).hypot(at[1] - eye[1]).hypot(at[2] - eye[2]);
                let in_view = sight::aim_block(ctx.world, eye, sp, None, stand).is_some();
                if d > stand || !in_view {
                    return Plan::Skill(Box::new(GoTo::new(
                        PathGoal::Reach(sp, stand),
                        SPAWNER_WALK,
                    )));
                }
                return Plan::Skill(Box::new(AtSpawner::new(sp)));
            }
        }
        if self.visited.len() >= MAX_SPOTS {
            return Plan::Failed(format!(
                "walked {MAX_SPOTS} parts of the fortress without {} {}",
                self.count,
                soulbot_data::item_name(self.item)
            ));
        }
        let bricks = fortress_blocks();
        let visited = &self.visited;
        let spots = ctx
            .world
            .find_blocks(feet, 64, 256, |s| bricks.contains(&s.block().0));
        let fresh: Vec<BlockPos> = spots
            .into_iter()
            .filter(|p| p.dist_sq(feet) >= 12 * 12)
            .filter(|p| visited.iter().all(|v| v.dist_sq(*p) >= 16 * 16))
            .filter(|p| !crate::skills::avoided(ctx, *p))
            .collect();
        let target = if fresh.is_empty() {
            fortress
        } else {
            // The nearest of a few, picked at random: no two bots walk it the same way.
            let n = u64::try_from(fresh.len().min(4)).unwrap_or(1);
            fresh[usize::try_from(ctx.rng.below(n)).unwrap_or(0)]
        };
        self.visited.push(target);
        Plan::Skill(Box::new(GoTo::new(
            PathGoal::Near(target.up(), 3.0),
            "through the fortress",
        )))
    }
}

/// Registers the goal type `fortress`.
pub fn register(r: &mut crate::GoalRegistry) {
    r.register(
        "fortress",
        "In the Nether: find a fortress (travel in one heading, away from bastions) and get {item: blaze_rod|nether_wart, count} there (blazes at the spawner, wart in the stair rooms).",
        |v| Ok(Box::new(Fortress::new(v)?)),
    );
}

impl Goal for Fortress {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        format!(
            "fortress: {} {}",
            self.count,
            soulbot_data::item_name(self.item)
        )
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if ctx.world.inventory.count(self.item) >= self.count {
            return Plan::Done;
        }
        if !super::is_nether(ctx.world) {
            return Plan::Failed("not in the Nether".to_owned());
        }
        if self.fails >= MAX_FAILS {
            return Plan::Failed(format!("{MAX_FAILS} failed steps in a row"));
        }
        // What is in sight first: a blaze to fight, wart to pick. Blazes behind walls (in
        // the spawner's room above) are not hunted: the way to them is the spawner's.
        let hidden_blazes = self.rods() && {
            let eye = ctx.body.eye();
            let blazes = ctx.world.nearby_entities(24.0, |e| e.name() == "blaze");
            !blazes.is_empty()
                && blazes
                    .iter()
                    .all(|e| !crate::skills::line_clear(ctx.world, eye, e.center()))
        };
        if !hidden_blazes && let Next::Do(s) = planner::probe(ctx, self.item, self.count) {
            return Plan::Skill(s);
        }
        // Rods are the aim, but wart growing close by is picked on the way (a player brews
        // with it later).
        if self.rods()
            && let (Some(wart_item), Some(wart)) = (
                soulbot_data::item("nether_wart"),
                soulbot_data::block("nether_wart"),
            )
            && ctx.world.inventory.count(wart_item) == 0
            && let Some(p) = crate::util::nearest_block(ctx, 12, |s| s.block().0 == wart)
        {
            return Plan::Skill(Box::new(MineBlock::new(p)));
        }
        self.look_for_fortress(ctx);
        match self.bricks {
            Some(f) => self.in_fortress(ctx, f),
            None => self.search(ctx),
        }
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if let Some(s) = self.search.as_mut() {
            s.finished(skill, status);
        }
        if skill.ends_with(SPAWNER_WALK) && matches!(status, Status::Failed(_)) {
            self.spawner_fails += 1;
        }
        match status {
            Status::Failed(_) => self.fails += 1,
            Status::Done => self.fails = 0,
            Status::Running => {}
        }
    }

    fn keeps(&self, _data: &GameData) -> Vec<u16> {
        let mut k = vec![self.item];
        k.extend(
            ["blaze_rod", "nether_wart"]
                .into_iter()
                .filter_map(soulbot_data::item),
        );
        k
    }

    fn plan(&self) -> Option<Value> {
        let at = |p: Option<BlockPos>| p.map(|p| [p.x, p.y, p.z]);
        Some(json!({
            "item": soulbot_data::item_name(self.item),
            "count": self.count,
            "fortress_seen_at": at(self.bricks),
            "spawner_seen_at": at(self.spawner),
            "search_heading": self.heading.map(f64::round),
            "spots_walked": self.visited.len(),
        }))
    }
}

/// Waits at the spawner, watching it, until a blaze is in sight (or a while has passed).
#[derive(Debug)]
pub struct AtSpawner {
    spawner: BlockPos,
    ticks: u32,
}

impl AtSpawner {
    pub fn new(spawner: BlockPos) -> Self {
        Self { spawner, ticks: 0 }
    }
}

impl Skill for AtSpawner {
    fn name(&self) -> String {
        format!("wait for blazes at the spawner {}", self.spawner)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        let blaze = !ctx
            .world
            .nearby_entities(24.0, |e| {
                e.name() == "blaze" && !crate::skills::avoided_mob(ctx, e.id)
            })
            .is_empty();
        if blaze || self.ticks > SPAWNER_WAIT {
            return Status::Done;
        }
        if self.ticks % 40 == 1 {
            ctx.out.look_at(ctx.body, crate::util::center(self.spawner));
        }
        Status::Running
    }
}
