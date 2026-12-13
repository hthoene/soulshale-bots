//! Goals and their construction from JSON specs.
//!
//! A spec is an object with a `type` and its parameters, e.g.
//! `{"type": "obtain", "item": "iron_ingot", "count": 1}`; the short form `obtain:iron_ingot:1`
//! works on the command line. New goal types are added with [`GoalRegistry::register`].

use std::collections::{BTreeMap, VecDeque};

use serde_json::{Value, json};
use soulbot_data::GameData;
use soulbot_net::BlockPos;
use soulbot_path::Goal as PathGoal;

use crate::planner::{self, Next};
use crate::skills::{
    ChestTransfer, Enchant, Explore, Farm, Fight, Fish, Follow, GoTo, MineBlock, Place, Sleep,
    UsePortal, Wait, assess, fights_back, is_threat,
};
use crate::{Ctx, Goal, Plan, Skill, Status};

/// A goal spec as JSON.
pub type GoalSpec = Value;

type Factory = fn(&Value) -> Result<Box<dyn Goal>, String>;

/// Goal types by name.
#[derive(Debug, Clone)]
pub struct GoalRegistry {
    factories: BTreeMap<String, (Factory, &'static str)>,
}

impl Default for GoalRegistry {
    fn default() -> Self {
        let mut r = Self {
            factories: BTreeMap::new(),
        };
        r.register("idle", "Do nothing; reflexes still run.", |_| {
            Ok(Box::new(Idle))
        });
        r.register(
            "obtain",
            "Get items: {item, count}. Plans mining, crafting, smelting, hunting.",
            |v| {
                Ok(Box::new(Obtain::new(
                    item_param(v, "item")?,
                    count_param(v),
                )))
            },
        );
        r.register(
            "goto",
            "Walk to {x, y, z} (digging and building as needed).",
            |v| {
                let goal = PathGoal::Near(pos_param(v)?, f64_param(v, "radius", 1.0));
                Ok(Box::new(Once::remake("goto", move || {
                    GoTo::new(goal, "target")
                })))
            },
        );
        r.register("follow", "Follow a player: {player, distance}.", |v| {
            Ok(Box::new(Repeat::new("follow", {
                let p = str_param(v, "player")?;
                let d = f64_param(v, "distance", 3.0);
                move || Box::new(Follow::new(p.clone(), d)) as Box<dyn Skill>
            })))
        });
        r.register(
            "food",
            "Get safe food, whatever is easiest here (cook, harvest, hunt, fish): {points} food points (default 12).",
            |v| {
                let points = v
                    .get("points")
                    .or_else(|| v.get("count"))
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(crate::hunger::ENOUGH);
                Ok(Box::new(crate::hunger::GetFood::new(points)))
            },
        );
        crate::career::register(&mut r);
        r.register("mine", "Mine blocks: {block, count}.", |v| {
            Ok(Box::new(Mine::new(
                block_param(v, "block")?,
                count_param(v),
            )))
        });
        r.register(
            "kill",
            "Kill entities: {entity, count} (the ender dragon: see dragon).",
            |v| {
                let kind = entity_param(v, "entity")?;
                if soulbot_data::entity_name(kind) == "ender_dragon" {
                    return Ok(Box::new(crate::dragon::DragonGoal::new(count_param(v))));
                }
                Ok(Box::new(Kill::new(kind, count_param(v))))
            },
        );
        r.register("farm", "Harvest and replant ripe crops: {radius}.", |v| {
            let radius =
                i32::try_from(v.get("radius").and_then(Value::as_i64).unwrap_or(16)).unwrap_or(16);
            Ok(Box::new(Repeat::new("farm", move || {
                Box::new(Farm::new(radius)) as Box<dyn Skill>
            })))
        });
        r.register(
            "build",
            "Build a shape of blocks: {block, shape: pillar|wall|floor|hut, size, x?, y?, z?}.",
            |v| Ok(Box::new(Build::new(v)?)),
        );
        r.register(
            "trade",
            "Buy items from villagers: {item, count}; goes to the villager whose offers (seen on its trade screen) or profession sell it, paying with what the bot carries.",
            |v| {
                Ok(Box::new(crate::trading::TradeGoal::new(
                    item_param(v, "item")?,
                    count_param(v),
                )))
            },
        );
        r.register("breed", "Breed two animals until a young one comes: {entity?} (default: the kind with the most animals around); gets their food first.", |v| {
            Ok(Box::new(crate::breeding::BreedGoal::new(v)?))
        });
        r.register("fish", "Fish: {count}.", |v| {
            Ok(Box::new(Once::new("fish", Fish::new(count_param(v)))))
        });
        r.register(
            "enchant",
            "Enchant an item at a table nearby: {item}.",
            |v| {
                Ok(Box::new(Once::new(
                    "enchant",
                    Enchant::new(item_param(v, "item")?),
                )))
            },
        );
        r.register("portal", "Walk into the nearest portal.", |_| {
            Ok(Box::new(Once::new("portal", UsePortal::default())))
        });
        crate::nether::register(&mut r);
        crate::stronghold::register(&mut r);
        crate::end_portal::register(&mut r);
        crate::dragon::register(&mut r);
        r.register(
            "unstuck",
            "Get out of a hole, pit or enclosed space (dig a staircase or pillar up, step away).",
            |_| {
                Ok(Box::new(Once::new(
                    "unstuck",
                    crate::skills::Unstuck::default(),
                )))
            },
        );
        r.register("sleep", "Sleep in a bed until morning.", |_| {
            Ok(Box::new(Once::new("sleep", Sleep::default())))
        });
        register_chests(&mut r);
        r.register("chat", "Obey chat: '<name|bots> follow me|come here|stop|continue|get <item> [n]|craft <item> [n]|give me <item|all> [n]|mine <block> [n]|goto x y z|help'. {goal?}: worked on while no command runs; {end?: true}: done or failed with that goal.", |v| {
            Ok(Box::new(crate::chat::ChatControl::new(v)?))
        });
        r.register(
            "sequence",
            "Run goals in order: {goals: [spec, ...]}.",
            |v| Ok(Box::new(Sequence::new(v)?)),
        );
        r
    }
}

impl GoalRegistry {
    pub fn register(&mut self, name: &str, help: &'static str, f: Factory) {
        self.factories.insert(name.to_owned(), (f, help));
    }

    /// Goal types with their help text.
    pub fn list(&self) -> Vec<(String, &'static str)> {
        self.factories
            .iter()
            .map(|(k, (_, h))| (k.clone(), *h))
            .collect()
    }

    pub fn create(&self, spec: &Value) -> Result<Box<dyn Goal>, String> {
        let kind = spec
            .get("type")
            .and_then(Value::as_str)
            .ok_or("goal needs a \"type\"")?;
        let (f, _) = self
            .factories
            .get(kind)
            .ok_or_else(|| format!("unknown goal type {kind}"))?;
        f(spec)
    }
}

/// Registers the goal types `store` and `take`.
fn register_chests(r: &mut GoalRegistry) {
    r.register("store", "Put items into the nearest chest: {item?}.", |v| {
        Ok(Box::new(ChestGoal {
            item: v
                .get("item")
                .and_then(Value::as_str)
                .and_then(soulbot_data::item),
            count: 0,
            deposit: true,
            done: false,
            visited: Vec::new(),
            start: None,
        }))
    });
    r.register(
            "take",
            "Take items from chests: {item, count}; looks into one chest after the other (nearest first) until it has them.",
            |v| {
                Ok(Box::new(ChestGoal {
                    item: Some(item_param(v, "item")?),
                    count: count_param(v),
                    deposit: false,
                    done: false,
                    visited: Vec::new(),
                    start: None,
                }))
            },
        );
}

/// Parses the short form `type:arg:arg` (`obtain:iron_ingot:2`, `goto:10,64,-5`,
/// `follow:Steve`, `mine:oak_log:5`) or JSON.
pub fn parse_spec(text: &str) -> Result<Value, String> {
    let t = text.trim();
    if t.starts_with('{') {
        return serde_json::from_str(t).map_err(|e| e.to_string());
    }
    let mut parts = t.split(':');
    let kind = parts.next().unwrap_or("idle");
    let a = parts.next();
    let b = parts.next();
    let count = b.and_then(|c| c.parse::<u64>().ok()).unwrap_or(1);
    Ok(match kind {
        "obtain" | "trade" | "take" | "enchant" => {
            json!({"type": kind, "item": a.unwrap_or(""), "count": count})
        }
        "mine" => json!({"type": kind, "block": a.unwrap_or(""), "count": count}),
        "kill" | "breed" => json!({"type": kind, "entity": a.unwrap_or(""), "count": count}),
        "follow" => json!({"type": kind, "player": a.unwrap_or("")}),
        "goto" => {
            let c: Vec<i64> = a
                .unwrap_or("")
                .split(',')
                .filter_map(|v| v.trim().parse().ok())
                .collect();
            json!({"type": kind, "x": c.first(), "y": c.get(1), "z": c.get(2)})
        }
        "fish" => {
            json!({"type": kind, "count": a.and_then(|c| c.parse::<u64>().ok()).unwrap_or(1)})
        }
        "travel" => match a.and_then(|c| c.parse::<u64>().ok()) {
            Some(distance) => json!({"type": kind, "distance": distance}),
            None => json!({"type": kind}),
        },
        "gear" => json!({"type": kind, "tier": a.unwrap_or("iron")}),
        "armour" => match a {
            Some(m) => json!({"type": kind, "material": m}),
            None => json!({"type": kind}),
        },
        "food" => match a.and_then(|c| c.parse::<u64>().ok()) {
            Some(points) => json!({"type": kind, "points": points}),
            None => json!({"type": kind}),
        },
        "build" => {
            json!({"type": kind, "shape": a.unwrap_or("pillar"), "block": b.unwrap_or("cobblestone"), "size": parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(3)})
        }
        other => json!({"type": other}),
    })
}

fn str_param(v: &Value, key: &str) -> Result<String, String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing \"{key}\""))
}

fn item_param(v: &Value, key: &str) -> Result<u16, String> {
    let n = str_param(v, key)?;
    soulbot_data::item(&n).ok_or_else(|| format!("unknown item {n}"))
}

fn block_param(v: &Value, key: &str) -> Result<u16, String> {
    let n = str_param(v, key)?;
    soulbot_data::block(&n).ok_or_else(|| format!("unknown block {n}"))
}

fn entity_param(v: &Value, key: &str) -> Result<u16, String> {
    let n = str_param(v, key)?;
    soulbot_data::entity_type(&n).ok_or_else(|| format!("unknown entity {n}"))
}

fn count_param(v: &Value) -> u32 {
    v.get("count")
        .and_then(Value::as_u64)
        .and_then(|c| u32::try_from(c).ok())
        .unwrap_or(1)
        .max(1)
}

fn f64_param(v: &Value, key: &str, default: f64) -> f64 {
    v.get(key).and_then(Value::as_f64).unwrap_or(default)
}

fn pos_param(v: &Value) -> Result<BlockPos, String> {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a finite, floored coordinate; out-of-range values saturate and fail the i32 check"
    )]
    let c = |k: &str| {
        // Whole numbers or decimals (block coordinates of a player's position).
        v.get(k)
            .and_then(|n| {
                n.as_i64().or_else(|| {
                    n.as_f64()
                        .filter(|f| f.is_finite())
                        .map(|f| f.floor() as i64)
                })
            })
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| format!("missing \"{k}\""))
    };
    Ok(BlockPos::new(c("x")?, c("y")?, c("z")?))
}

/// Does nothing.
#[derive(Debug)]
pub struct Idle;

impl Goal for Idle {
    fn name(&self) -> String {
        "idle".to_owned()
    }

    fn next(&mut self, _ctx: &mut Ctx<'_>) -> Plan {
        Plan::Wait
    }

    fn upkeep(&self) -> bool {
        false
    }
}

/// Runs one skill; done when it succeeds, failed when it fails. Made with [`Once::remake`],
/// a skill that a reflex interrupted (eating, a fight) is made anew and goes on.
pub struct Once<S: Skill + 'static> {
    label: &'static str,
    skill: Option<S>,
    make: Option<Box<dyn Fn() -> S + Send>>,
    done: bool,
    failures: u32,
    last_error: String,
}

impl<S: Skill + 'static> std::fmt::Debug for Once<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Once")
            .field("label", &self.label)
            .field("skill", &self.skill)
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}

impl<S: Skill + 'static> Once<S> {
    pub fn new(label: &'static str, skill: S) -> Self {
        Self {
            label,
            skill: Some(skill),
            make: None,
            done: false,
            failures: 0,
            last_error: String::new(),
        }
    }

    /// Like [`Once::new`], but an interrupted skill is made again with `make`.
    pub fn remake(label: &'static str, make: impl Fn() -> S + Send + 'static) -> Self {
        Self {
            label,
            skill: Some(make()),
            make: Some(Box::new(make)),
            done: false,
            failures: 0,
            last_error: String::new(),
        }
    }
}

/// A skill handed to the brain that reports back through the goal.
#[derive(Debug)]
struct Shared<S: Skill> {
    inner: S,
}

impl<S: Skill> Skill for Shared<S> {
    fn name(&self) -> String {
        self.inner.name()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.inner.tick(ctx)
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        self.inner.cancel(ctx);
    }
}

impl<S: Skill + 'static> Goal for Once<S> {
    fn name(&self) -> String {
        self.label.to_owned()
    }

    fn next(&mut self, _ctx: &mut Ctx<'_>) -> Plan {
        if self.done {
            return Plan::Done;
        }
        if self.failures >= 3 {
            return Plan::Failed(self.last_error.clone());
        }
        match self
            .skill
            .take()
            .or_else(|| self.make.as_ref().map(|m| m()))
        {
            Some(s) => Plan::Skill(Box::new(Shared { inner: s })),
            None => {
                // The skill was used up (interrupted, and it cannot be made again).
                Plan::Failed(if self.last_error.is_empty() {
                    "interrupted".to_owned()
                } else {
                    self.last_error.clone()
                })
            }
        }
    }

    fn finished(&mut self, _skill: &str, status: &Status) {
        match status {
            Status::Done => self.done = true,
            Status::Failed(e) => {
                self.failures = 3;
                self.last_error.clone_from(e);
            }
            Status::Running => {}
        }
    }
}

/// Runs a fresh skill again and again (follow, explore, farm).
pub struct Repeat {
    label: &'static str,
    make: Box<dyn FnMut() -> Box<dyn Skill> + Send>,
    pause: u32,
}

impl std::fmt::Debug for Repeat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Repeat")
            .field("label", &self.label)
            .field("pause", &self.pause)
            .finish_non_exhaustive()
    }
}

impl Repeat {
    pub fn new(label: &'static str, make: impl FnMut() -> Box<dyn Skill> + Send + 'static) -> Self {
        Self {
            label,
            make: Box::new(make),
            pause: 0,
        }
    }
}

impl Goal for Repeat {
    fn name(&self) -> String {
        self.label.to_owned()
    }

    fn next(&mut self, _ctx: &mut Ctx<'_>) -> Plan {
        if self.pause > 0 {
            let p = self.pause;
            self.pause = 0;
            return Plan::Skill(Box::new(Wait::new(p, "between rounds")));
        }
        self.pause = 40;
        Plan::Skill((self.make)())
    }
}

/// Have `count` of an item.
#[derive(Debug)]
pub struct Obtain {
    item: u16,
    count: u32,
    /// The last failed step and how often it failed in a row.
    failing: Option<(String, u32)>,
    /// Steps that failed in a row, whichever they were.
    in_row: u32,
}

impl Obtain {
    pub fn new(item: u16, count: u32) -> Self {
        Self {
            item,
            count,
            failing: None,
            in_row: 0,
        }
    }
}

/// Different steps that may fail in a row (one block after the other out of reach) before
/// the bot moves somewhere else.
pub const FAILED_IN_ROW: u32 = 4;

impl Goal for Obtain {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        format!(
            "obtain {} {}",
            self.count,
            soulbot_data::item_name(self.item)
        )
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if let Some((step, n)) = &self.failing
            && *n >= 2
        {
            // The same step failed twice where the bot stands: move a few blocks first.
            ctx.out
                .note(format!("moving on after `{step}` failed {n} times"));
            self.failing = None;
            return Plan::Skill(Box::new(Explore::surface(8, 1)));
        }
        if self.in_row >= FAILED_IN_ROW {
            // Nothing around here works out (out of reach, under water): another place.
            ctx.out
                .note(format!("moving on after {} failed steps", self.in_row));
            self.in_row = 0;
            return Plan::Skill(Box::new(Explore::surface(16, 1)));
        }
        match planner::next_step(ctx, self.item, self.count) {
            Next::Have => Plan::Done,
            Next::Do(s) => Plan::Skill(s),
            Next::Impossible(why) => {
                ctx.out.note(format!("cannot plan: {why}"));
                // Look around a bit and try again: new chunks may hold what is missing.
                Plan::Skill(Box::new(Explore::surface(32, 1)))
            }
        }
    }

    fn keeps(&self, _data: &GameData) -> Vec<u16> {
        vec![self.item]
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if matches!(status, Status::Failed(_)) {
            self.in_row += 1;
            match &mut self.failing {
                Some((s, n)) if s == skill => *n += 1,
                _ => self.failing = Some((skill.to_owned(), 1)),
            }
        } else {
            self.failing = None;
            self.in_row = 0;
        }
    }
}

/// Mine `count` blocks of a kind.
#[derive(Debug)]
pub struct Mine {
    block: u16,
    count: u32,
    mined: u32,
}

impl Mine {
    pub fn new(block: u16, count: u32) -> Self {
        Self {
            block,
            count,
            mined: 0,
        }
    }
}

impl Goal for Mine {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        format!(
            "mine {}/{} {}",
            self.mined,
            self.count,
            soulbot_data::block_name(self.block)
        )
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if self.mined >= self.count {
            return Plan::Done;
        }
        let b = self.block;
        match crate::util::nearest_block(ctx, 48, |s| s.block().0 == b) {
            // Like a player: first the tool the block needs to drop anything.
            Some(p) => match planner::tool_first(ctx, p) {
                Some(Next::Do(s)) => Plan::Skill(s),
                Some(Next::Impossible(why)) => {
                    ctx.out.note(format!("no tool for {}: {why}", self.name()));
                    Plan::Skill(Box::new(Explore::surface(32, 1)))
                }
                Some(Next::Have) | None => {
                    // A spare before the tool runs out with blocks still to go.
                    let left = self.count - self.mined;
                    match soulbot_world::BlockView::state(ctx.world, p)
                        .and_then(|s| planner::spare_first(ctx, s, left))
                    {
                        Some(Next::Do(s)) => Plan::Skill(s),
                        _ => Plan::Skill(Box::new(MineBlock::new(p))),
                    }
                }
            },
            None => Plan::Skill(Box::new(Explore::surface(48, 1))),
        }
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if skill.starts_with("mine") && *status == Status::Done {
            self.mined += 1;
        }
    }

    fn keeps(&self, data: &GameData) -> Vec<u16> {
        data.block_drops(self.block)
            .iter()
            .map(|d| d.item)
            .collect()
    }

    fn progress(&self) -> Option<Value> {
        Some(json!({"mined": self.mined}))
    }

    fn resume(&mut self, progress: &Value) {
        self.mined = progress_u32(progress, "mined").min(self.count);
    }
}

fn progress_u32(v: &Value, key: &str) -> u32 {
    v.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0)
}

/// Kill `count` entities of a type. A kill counts only when the bot saw the target die
/// (its health at 0): a mob that ran, flew or teleported out of sight is no kill.
#[derive(Debug)]
pub struct Kill {
    kind: u16,
    count: u32,
    killed: u32,
    /// The target of the last fight, once that fight ended as done.
    fought: Option<i32>,
    /// The target of the running fight.
    target: Option<i32>,
    /// The spawner the bot waits at for the mobs to come, since when it is on its way, and
    /// since when it waits there.
    camp: Option<(BlockPos, u64, Option<u64>)>,
    /// Spawners waited at long enough.
    camped: Vec<BlockPos>,
}

/// Ticks a bot waits at a spawner (one that spawns in its sight within this time).
const CAMP_TICKS: u64 = 900;
/// How near a spawner the bot waits (monster spawners wake within 16 blocks, trial spawners
/// within 14 and in their sight).
const CAMP_NEAR: f64 = 6.0;

impl Kill {
    pub fn new(kind: u16, count: u32) -> Self {
        Self {
            kind,
            count,
            killed: 0,
            fought: None,
            target: None,
            camp: None,
            camped: Vec::new(),
        }
    }

    /// No such mob in sight: a monster comes from a spawner (a dungeon's, a mineshaft's
    /// cave spider spawner, a trial spawner), so the bot goes to the nearest spawner it knows
    /// and waits there a while, like a player who hunts at the spawner.
    fn at_spawner(&mut self, ctx: &mut Ctx<'_>) -> Option<Plan> {
        let monster = soulbot_data::tables::entity::ENTITY_TYPES
            .get(usize::from(self.kind))
            .is_some_and(|i| i.category == "monster");
        if !monster {
            return None;
        }
        let feet = ctx.world.feet();
        if let Some((at, left, arrived)) = self.camp {
            let near = at.dist_sq(feet) <= 64;
            let arrived = arrived.or(near.then_some(ctx.tick));
            let waiting = arrived.is_some_and(|t| ctx.tick < t + CAMP_TICKS);
            let on_the_way = arrived.is_none() && ctx.tick < left + CAMP_TICKS;
            if waiting || on_the_way {
                self.camp = Some((at, left, arrived));
                if !near {
                    return Some(Plan::Skill(Box::new(GoTo::new(
                        PathGoal::Near(at, CAMP_NEAR),
                        "back to the spawner",
                    ))));
                }
                return Some(Plan::Skill(Box::new(Wait::new(
                    20,
                    "waiting at the spawner for mobs",
                ))));
            }
            self.camp = None;
            self.camped.push(at);
        }
        let ids: Vec<u16> = ["spawner", "trial_spawner"]
            .iter()
            .filter_map(|n| soulbot_data::block(n))
            .collect();
        let camped = &self.camped;
        let eye = ctx.body.eye();
        // Only a spawner the bot has seen: in its sight, or close by (heard).
        let seen = |p: &BlockPos| {
            let mid = [
                f64::from(p.x) + 0.5,
                f64::from(p.y) + 0.5,
                f64::from(p.z) + 0.5,
            ];
            p.dist_sq(feet) <= 16 * 16
                || soulbot_world::sight::clip(ctx.world, eye, mid).is_none_or(|h| h.pos == *p)
        };
        let spawner = ctx
            .world
            .find_blocks(feet, 48, 16, |s| ids.contains(&s.block().0))
            .into_iter()
            .find(|p| !camped.contains(p) && seen(p))?;
        ctx.out.decide(format!(
            "no {} in sight: waiting at the spawner at {spawner}",
            soulbot_data::entity_name(self.kind)
        ));
        self.camp = Some((spawner, ctx.tick, None));
        Some(Plan::Skill(Box::new(GoTo::new(
            PathGoal::Near(spawner, CAMP_NEAR),
            "to the spawner",
        ))))
    }
}

impl Goal for Kill {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        format!(
            "kill {}/{} {}",
            self.killed,
            self.count,
            soulbot_data::entity_name(self.kind)
        )
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        // A dead mob stays in the world for its death animation; one that is gone left.
        if let Some(id) = self.fought.take()
            && ctx
                .world
                .entities
                .get(&id)
                .is_some_and(|e| e.health.is_some_and(|h| h <= 0.0))
        {
            self.killed += 1;
        }
        if self.killed >= self.count {
            return Plan::Done;
        }
        let k = self.kind;
        match ctx
            .world
            .nearby_entities(48.0, |e| {
                e.kind == k && !crate::skills::avoided_mob(ctx, e.id)
            })
            .first()
        {
            // A calm mob the bot cannot beat with what it carries is left alone (attacking a
            // neutral one only turns it on the bot); one that attacks is fought anyway.
            Some(e)
                if fights_back(e)
                    && !is_threat(e, ctx.world, ctx.tick)
                    && assess::against(ctx, e.id).ratio >= 1.0 =>
            {
                Plan::Failed(format!(
                    "not attacking the {}: by the bot's own estimate it cannot win with what it \
                     carries (health {:.0})",
                    e.name(),
                    ctx.world.player.health
                ))
            }
            Some(e) => {
                self.target = Some(e.id);
                Plan::Skill(Box::new(Fight::new(e.id)))
            }
            None => self
                .at_spawner(ctx)
                .unwrap_or_else(|| Plan::Skill(Box::new(Explore::surface(48, 1)))),
        }
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        let target = self.target.take();
        if skill.starts_with("fight") && *status == Status::Done {
            self.fought = target;
        }
    }

    fn progress(&self) -> Option<Value> {
        Some(json!({"killed": self.killed}))
    }

    fn resume(&mut self, progress: &Value) {
        self.killed = progress_u32(progress, "killed").min(self.count);
    }
}

/// Build a simple shape out of one block type.
#[derive(Debug)]
pub struct Build {
    item: u16,
    shape: String,
    size: i32,
    origin: Option<BlockPos>,
    todo: VecDeque<BlockPos>,
    planned: bool,
}

impl Build {
    fn new(v: &Value) -> Result<Self, String> {
        let origin = pos_param(v).ok();
        Ok(Self {
            item: item_param(v, "block")?,
            shape: v
                .get("shape")
                .and_then(Value::as_str)
                .unwrap_or("pillar")
                .to_owned(),
            size: i32::try_from(v.get("size").and_then(Value::as_i64).unwrap_or(3))
                .unwrap_or(3)
                .clamp(1, 16),
            origin,
            todo: VecDeque::new(),
            planned: false,
        })
    }

    fn layout(&self, o: BlockPos) -> Vec<BlockPos> {
        let s = self.size;
        let mut out = Vec::new();
        match self.shape.as_str() {
            "wall" => (0..s).for_each(|y| (0..s).for_each(|x| out.push(o.offset(x, y, 0)))),
            "floor" => (0..s).for_each(|x| (0..s).for_each(|z| out.push(o.offset(x, -1, z)))),
            "hut" => {
                for y in 0..3 {
                    for x in 0..s {
                        for z in 0..s {
                            let edge = x == 0 || z == 0 || x == s - 1 || z == s - 1;
                            let door = x == s / 2 && z == 0 && y < 2;
                            if edge && !door {
                                out.push(o.offset(x, y, z));
                            }
                        }
                    }
                }
                (0..s).for_each(|x| (0..s).for_each(|z| out.push(o.offset(x, 3, z))));
            }
            _ => (0..s).for_each(|y| out.push(o.offset(0, y, 0))),
        }
        out
    }
}

impl Goal for Build {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        format!(
            "build {} of {} ({} left)",
            self.shape,
            soulbot_data::item_name(self.item),
            self.todo.len()
        )
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        use soulbot_world::BlockView;
        if !self.planned {
            let o = *self
                .origin
                .get_or_insert_with(|| ctx.world.feet().offset(2, 0, 2));
            self.todo = self.layout(o).into();
            self.planned = true;
        }
        let block = soulbot_data::ItemId(self.item).block().map(|b| b.0);
        while let Some(&p) = self.todo.front() {
            if ctx
                .world
                .state(p)
                .is_some_and(|s| Some(s.block().0) == block)
            {
                self.todo.pop_front();
            } else {
                break;
            }
        }
        let Some(&p) = self.todo.front() else {
            return Plan::Done;
        };
        if ctx.world.inventory.count(self.item) == 0 {
            return match planner::next_step(
                ctx,
                self.item,
                u32::try_from(self.todo.len()).unwrap_or(1),
            ) {
                Next::Do(s) => Plan::Skill(s),
                Next::Have => Plan::Wait,
                Next::Impossible(e) => Plan::Failed(e),
            };
        }
        Plan::Skill(Box::new(Place::new(p, self.item)))
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        // A block that cannot be placed is skipped.
        if skill.starts_with("place") && matches!(status, Status::Failed(_)) {
            self.todo.pop_front();
        }
    }

    fn keeps(&self, _data: &GameData) -> Vec<u16> {
        vec![self.item]
    }

    /// The origin: after a restart the same building is finished (placed blocks are skipped).
    fn progress(&self) -> Option<Value> {
        let o = self.origin?;
        Some(json!({"origin": [o.x, o.y, o.z]}))
    }

    fn resume(&mut self, progress: &Value) {
        let c: Vec<i32> = progress
            .get("origin")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_i64().and_then(|n| i32::try_from(n).ok()))
            .collect();
        if let [x, y, z] = c[..] {
            self.origin = Some(BlockPos::new(x, y, z));
            self.planned = false;
        }
    }
}

/// Store into or take from the nearest chest.
#[derive(Debug)]
struct ChestGoal {
    item: Option<u16>,
    count: u32,
    deposit: bool,
    done: bool,
    /// Containers looked into (taking).
    visited: Vec<BlockPos>,
    /// The item carried when taking started.
    start: Option<u32>,
}

/// Containers a take goal looks into before it gives up.
const TAKE_CHESTS: usize = 10;

impl Goal for ChestGoal {
    fn name(&self) -> String {
        if self.deposit {
            "store".to_owned()
        } else {
            "take".to_owned()
        }
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if self.done {
            return Plan::Done;
        }
        if !self.deposit {
            let item = self.item.unwrap_or(0);
            let have = ctx.world.inventory.count(item);
            let start = *self.start.get_or_insert(have);
            if have >= start + self.count {
                return Plan::Done;
            }
            if self.visited.len() >= TAKE_CHESTS {
                return Plan::Failed(format!(
                    "not enough in the {} containers looked into",
                    self.visited.len()
                ));
            }
        }
        let chests: Vec<u16> = ["chest", "trapped_chest", "barrel"]
            .iter()
            .filter_map(|n| soulbot_data::block(n))
            .collect();
        let visited = &self.visited;
        let Some(&pos) = ctx
            .world
            .find_blocks(ctx.world.feet(), 32, TAKE_CHESTS + 1, |s| {
                chests.contains(&s.block().0)
            })
            .iter()
            .find(|p| !visited.contains(p))
        else {
            return Plan::Failed(if self.visited.is_empty() {
                "no chest nearby".to_owned()
            } else {
                format!("not enough in the {} containers nearby", self.visited.len())
            });
        };
        self.visited.push(pos);
        self.done = self.deposit;
        Plan::Skill(if self.deposit {
            Box::new(ChestTransfer::deposit(pos, self.item))
        } else {
            Box::new(ChestTransfer::withdraw(
                pos,
                self.item.unwrap_or(0),
                self.count,
            ))
        })
    }
}

/// Goals one after another.
#[derive(Debug)]
pub struct Sequence {
    goals: VecDeque<Box<dyn Goal>>,
    /// Goals finished so far.
    done: usize,
}

impl Sequence {
    fn new(v: &Value) -> Result<Self, String> {
        let registry = GoalRegistry::default();
        let goals = v
            .get("goals")
            .and_then(Value::as_array)
            .ok_or("missing \"goals\"")?
            .iter()
            .map(|g| registry.create(g))
            .collect::<Result<VecDeque<_>, _>>()?;
        Ok(Self { goals, done: 0 })
    }
}

impl Goal for Sequence {
    fn name(&self) -> String {
        self.goals.front().map_or_else(
            || "sequence done".to_owned(),
            |g| format!("sequence: {}", g.name()),
        )
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        loop {
            let Some(g) = self.goals.front_mut() else {
                return Plan::Done;
            };
            match g.next(ctx) {
                Plan::Done => {
                    self.goals.pop_front();
                    self.done += 1;
                }
                other => return other,
            }
        }
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if let Some(g) = self.goals.front_mut() {
            g.finished(skill, status);
        }
    }

    fn interrupt(&mut self, ctx: &mut Ctx<'_>) -> bool {
        self.goals.front_mut().is_some_and(|g| g.interrupt(ctx))
    }

    fn keeps(&self, data: &GameData) -> Vec<u16> {
        self.goals.iter().flat_map(|g| g.keeps(data)).collect()
    }

    fn progress(&self) -> Option<Value> {
        let current = self.goals.front().and_then(|g| g.progress());
        Some(json!({"done": self.done, "current": current}))
    }

    fn plan(&self) -> Option<Value> {
        self.goals.front().and_then(|g| g.plan())
    }

    fn resume(&mut self, progress: &Value) {
        let done = usize::try_from(progress_u32(progress, "done")).unwrap_or(0);
        while self.done < done && self.goals.pop_front().is_some() {
            self.done += 1;
        }
        if let (Some(g), Some(c)) = (self.goals.front_mut(), progress.get("current"))
            && !c.is_null()
        {
            g.resume(c);
        }
    }
}
