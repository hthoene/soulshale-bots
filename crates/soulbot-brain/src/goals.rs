//! Goals and their construction from JSON specs.
//!
//! A spec is an object with a `type` and its parameters, e.g.
//! `{"type": "obtain", "item": "iron_ingot", "count": 1}`; the short form `obtain:iron_ingot:1`
//! works on the command line. New goal types are added with [`GoalRegistry::register`].

use std::collections::{BTreeMap, VecDeque};

use serde_json::{Value, json};
use soulbot_net::BlockPos;
use soulbot_path::Goal as PathGoal;

use crate::planner::{self, Next};
use crate::skills::{
    Breed, ChestTransfer, Enchant, Explore, Farm, Fight, Fish, Follow, GoTo, MineBlock, Place,
    Sleep, Trade, UsePortal, Wait,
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
                Ok(Box::new(Once::new(
                    "goto",
                    GoTo::new(
                        PathGoal::Near(pos_param(v)?, f64_param(v, "radius", 1.0)),
                        "target",
                    ),
                )))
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
            "explore",
            "Wander around in seeded random directions.",
            |v| {
                let d = i32::try_from(v.get("distance").and_then(Value::as_i64).unwrap_or(48))
                    .unwrap_or(48);
                Ok(Box::new(Repeat::new("explore", move || {
                    Box::new(Explore::surface(d, 1)) as Box<dyn Skill>
                })))
            },
        );
        r.register("mine", "Mine blocks: {block, count}.", |v| {
            Ok(Box::new(Mine::new(
                block_param(v, "block")?,
                count_param(v),
            )))
        });
        r.register("kill", "Kill entities: {entity, count}.", |v| {
            Ok(Box::new(Kill::new(
                entity_param(v, "entity")?,
                count_param(v),
            )))
        });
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
            "Buy items from the nearest villager: {item, count}.",
            |v| {
                Ok(Box::new(TradeGoal {
                    item: item_param(v, "item")?,
                    count: count_param(v),
                    tried: 0,
                }))
            },
        );
        r.register("breed", "Breed two animals: {entity}.", |v| {
            let kind = entity_param(v, "entity")?;
            Ok(Box::new(Once::new("breed", Breed::new(kind))))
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
        r.register("sleep", "Sleep in a bed until morning.", |_| {
            Ok(Box::new(Once::new("sleep", Sleep::default())))
        });
        r.register("store", "Put items into the nearest chest: {item?}.", |v| {
            Ok(Box::new(ChestGoal {
                item: v
                    .get("item")
                    .and_then(Value::as_str)
                    .and_then(soulbot_data::item),
                count: 0,
                deposit: true,
                done: false,
            }))
        });
        r.register(
            "take",
            "Take items from the nearest chest: {item, count}.",
            |v| {
                Ok(Box::new(ChestGoal {
                    item: Some(item_param(v, "item")?),
                    count: count_param(v),
                    deposit: false,
                    done: false,
                }))
            },
        );
        r.register("chat", "Obey chat: '<name|bots> follow me|come here|stop|continue|get <item> [n]|goto x y z|mine <block> [n]'. {goal?}: worked on while no command runs.", |v| {
            Ok(Box::new(ChatControl::new(v)?))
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
}

/// Runs one skill; done when it succeeds, retried a few times when it fails.
#[derive(Debug)]
pub struct Once<S: Skill + 'static> {
    label: &'static str,
    skill: Option<S>,
    done: bool,
    failures: u32,
    last_error: String,
}

impl<S: Skill + 'static> Once<S> {
    pub fn new(label: &'static str, skill: S) -> Self {
        Self {
            label,
            skill: Some(skill),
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
        match self.skill.take() {
            Some(s) => Plan::Skill(Box::new(Shared { inner: s })),
            None => {
                // The skill was used up: failures were counted in `finished`.
                Plan::Failed(self.last_error.clone())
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
            .finish()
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
}

impl Obtain {
    pub fn new(item: u16, count: u32) -> Self {
        Self {
            item,
            count,
            failing: None,
        }
    }
}

impl Goal for Obtain {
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

    fn finished(&mut self, skill: &str, status: &Status) {
        match status {
            Status::Failed(_) => match &mut self.failing {
                Some((s, n)) if s == skill => *n += 1,
                _ => self.failing = Some((skill.to_owned(), 1)),
            },
            _ => self.failing = None,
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
        match ctx
            .world
            .find_blocks(ctx.world.feet(), 48, 1, |s| s.block().0 == b)
            .first()
        {
            Some(&p) => Plan::Skill(Box::new(MineBlock::new(p))),
            None => Plan::Skill(Box::new(Explore::surface(48, 1))),
        }
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if skill.starts_with("mine") && *status == Status::Done {
            self.mined += 1;
        }
    }
}

/// Kill `count` entities of a type.
#[derive(Debug)]
pub struct Kill {
    kind: u16,
    count: u32,
    killed: u32,
}

impl Kill {
    pub fn new(kind: u16, count: u32) -> Self {
        Self {
            kind,
            count,
            killed: 0,
        }
    }
}

impl Goal for Kill {
    fn name(&self) -> String {
        format!(
            "kill {}/{} {}",
            self.killed,
            self.count,
            soulbot_data::entity_name(self.kind)
        )
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if self.killed >= self.count {
            return Plan::Done;
        }
        let k = self.kind;
        match ctx.world.nearby_entities(48.0, |e| e.kind == k).first() {
            Some(e) => Plan::Skill(Box::new(Fight::new(e.id))),
            None => Plan::Skill(Box::new(Explore::surface(48, 1))),
        }
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if skill.starts_with("fight") && *status == Status::Done {
            self.killed += 1;
        }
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
    fn name(&self) -> String {
        format!(
            "build {} of {} ({} left)",
            self.shape,
            soulbot_data::item_name(self.item),
            self.todo.len()
        )
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if !self.planned {
            let o = self
                .origin
                .unwrap_or_else(|| ctx.world.feet().offset(2, 0, 2));
            self.todo = self.layout(o).into();
            self.planned = true;
        }
        use soulbot_world::BlockView;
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
}

/// Buy from the nearest villager.
#[derive(Debug)]
struct TradeGoal {
    item: u16,
    count: u32,
    tried: u32,
}

impl Goal for TradeGoal {
    fn name(&self) -> String {
        format!(
            "trade for {} {}",
            self.count,
            soulbot_data::item_name(self.item)
        )
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if ctx.world.inventory.count(self.item) >= self.count {
            return Plan::Done;
        }
        if self.tried >= 3 {
            return Plan::Failed("no villager sells it".to_owned());
        }
        self.tried += 1;
        let v = ctx
            .world
            .nearby_entities(48.0, |e| {
                matches!(e.name(), "villager" | "wandering_trader")
            })
            .first()
            .map(|e| e.id);
        match v {
            Some(id) => Plan::Skill(Box::new(Trade::new(id, self.item, self.count))),
            None => Plan::Skill(Box::new(Explore::surface(48, 1))),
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
}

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
        let chests: Vec<u16> = ["chest", "trapped_chest", "barrel"]
            .iter()
            .filter_map(|n| soulbot_data::block(n))
            .collect();
        let Some(&pos) = ctx
            .world
            .find_blocks(ctx.world.feet(), 32, 1, |s| chests.contains(&s.block().0))
            .first()
        else {
            return Plan::Failed("no chest nearby".to_owned());
        };
        self.done = true;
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
        Ok(Self { goals })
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
}

/// Obeys chat commands addressed to the bot (its name) or to all bots (`bots`).
#[derive(Debug, Default)]
pub struct ChatControl {
    inner: Option<Box<dyn Goal>>,
    /// Worked on while no chat command runs; resumed when one ends or on `continue`.
    background: Option<Box<dyn Goal>>,
    seen: u64,
    last_sender: Option<String>,
}

impl ChatControl {
    fn new(v: &Value) -> Result<Self, String> {
        let background = match v.get("goal") {
            Some(g) => Some(GoalRegistry::default().create(g)?),
            None => None,
        };
        Ok(Self {
            background,
            ..Self::default()
        })
    }

    /// The goal that runs now: the chat command, else the background goal.
    fn active(&mut self) -> Option<&mut Box<dyn Goal>> {
        if self.inner.is_some() {
            self.inner.as_mut()
        } else {
            self.background.as_mut()
        }
    }

    fn command(&mut self, ctx: &mut Ctx<'_>, sender: &str, text: &str) -> Option<Box<dyn Goal>> {
        let words: Vec<&str> = text.split_whitespace().collect();
        let registry = GoalRegistry::default();
        let spec = match words.as_slice() {
            ["follow", "me", ..] => json!({"type": "follow", "player": sender}),
            ["come", "here", ..] => {
                let e = ctx.world.player_entity(sender)?;
                json!({"type": "goto", "x": e.pos[0].floor(), "y": e.pos[1].floor(), "z": e.pos[2].floor()})
            }
            ["stop", ..] => json!({"type": "idle"}),
            ["continue", ..] => {
                let name = self.background.as_ref()?.name();
                ctx.out.act(crate::Action::Chat(format!("ok: {name}")));
                return None;
            }
            ["get", item, rest @ ..] => {
                json!({"type": "obtain", "item": item, "count": rest.first().and_then(|c| c.parse::<u64>().ok()).unwrap_or(1)})
            }
            ["mine", block, rest @ ..] => {
                json!({"type": "mine", "block": block, "count": rest.first().and_then(|c| c.parse::<u64>().ok()).unwrap_or(1)})
            }
            ["goto", x, y, z, ..] => {
                json!({"type": "goto", "x": x.parse::<i64>().ok()?, "y": y.parse::<i64>().ok()?, "z": z.parse::<i64>().ok()?})
            }
            _ => return None,
        };
        let goal = registry.create(&spec).ok()?;
        ctx.out
            .act(crate::Action::Chat(format!("ok: {}", goal.name())));
        Some(goal)
    }
}

impl Goal for ChatControl {
    fn name(&self) -> String {
        match self.inner.as_ref().or(self.background.as_ref()) {
            Some(g) => format!("chat: {}", g.name()),
            None => "chat: listening".to_owned(),
        }
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        loop {
            let commanded = self.inner.is_some();
            match self.active().map(|g| g.next(ctx)) {
                None => return Plan::Wait,
                Some(Plan::Done | Plan::Failed(_)) if commanded => self.inner = None,
                Some(Plan::Done | Plan::Failed(_)) => {
                    self.background = None;
                    return Plan::Wait;
                }
                Some(p) => return p,
            }
        }
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if let Some(g) = self.active() {
            g.finished(skill, status);
        }
    }

    fn interrupt(&mut self, ctx: &mut Ctx<'_>) -> bool {
        let me = ctx
            .world
            .players
            .get(&ctx.world.session().uuid)
            .cloned()
            .unwrap_or_default();
        let lines: Vec<(u64, String, String)> = ctx
            .world
            .chat
            .iter()
            .filter(|l| l.seq > self.seen && l.sender.is_some())
            .map(|l| (l.seq, l.sender.clone().unwrap_or_default(), l.text.clone()))
            .collect();
        let mut changed = false;
        for (seq, sender, text) in lines {
            self.seen = seq;
            if sender == me {
                continue;
            }
            let lower = text.to_lowercase();
            let rest = if let Some(r) = lower.strip_prefix(&format!("{} ", me.to_lowercase())) {
                r.to_owned()
            } else if let Some(r) = lower.strip_prefix("bots ") {
                r.to_owned()
            } else {
                continue;
            };
            if rest.trim() == "continue" && self.inner.is_some() {
                self.inner = None;
                changed = true;
            }
            if let Some(goal) = self.command(ctx, &sender, &rest) {
                self.inner = Some(goal);
                self.last_sender = Some(sender);
                changed = true;
            }
        }
        changed || self.active().is_some_and(|g| g.interrupt(ctx))
    }
}
