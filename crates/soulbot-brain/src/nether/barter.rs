//! Bartering with piglins like a player: a golden armour piece on (else they attack), gold
//! ingots (carried, or nuggets from nether gold ore mined where no piglin sees it: mining
//! gold angers them), a gold ingot handed to an adult piglin, its loot picked up once it has
//! looked at the gold long enough.

use serde_json::{Value, json};
use soulbot_data::GameData;
use soulbot_net::BlockPos;
use soulbot_net::out::Hand;

use crate::career::Journey;
use crate::planner::{self, Next};
use crate::skills::{Approach, CollectDrops, Explore};
use crate::util::{self, Held};
use crate::{Action, Ctx, Goal, Plan, Skill, Status};

/// How far a piglin is looked for.
const PIGLIN_SIGHT: f64 = 40.0;
/// Piglins in a box of this half-size around a player who mines gold see it (and attack).
const PIGLIN_WATCH: f64 = 16.0;
/// Ticks a piglin may take to take the gold and admire it before throwing its loot (Vanilla
/// admires for 119 ticks), with a margin.
const ADMIRE_LIMIT: u64 = 220;
/// How a failed walk to a piglin starts.
const APPROACH: &str = "cannot get to the piglin";
/// Failed steps in a row before the goal gives up.
const MAX_FAILS: u32 = 8;
/// A piglin is bartered with only this far from every brute (brutes attack on sight).
const BRUTE_ROOM: f64 = 16.0;

fn named(name: &str) -> u16 {
    soulbot_data::item(name).unwrap_or(0)
}

fn is_golden_armour(item: u16) -> bool {
    let n = soulbot_data::item_name(item);
    n.starts_with("golden_")
        && ["helmet", "chestplate", "leggings", "boots"]
            .iter()
            .any(|p| n.ends_with(p))
}

/// Whether the bot carries or wears a golden armour piece.
fn has_golden_armour(ctx: &Ctx<'_>) -> bool {
    ctx.world
        .inventory
        .totals()
        .iter()
        .any(|&(i, _)| is_golden_armour(i))
}

/// A piglin (not a zombified one) within the box of half-size `radius` around one of
/// `points` (Vanilla angers the piglins in a box around the player).
fn piglin_near(ctx: &Ctx<'_>, points: &[[f64; 3]], radius: f64) -> Option<[f64; 3]> {
    let inside = |e: [f64; 3], p: [f64; 3]| (0..3).all(|i| (e[i] - p[i]).abs() <= radius);
    ctx.world
        .entities
        .values()
        .filter(|e| matches!(e.name(), "piglin" | "piglin_brute"))
        .find(|e| points.iter().any(|&p| inside(e.pos, p)))
        .map(|e| e.pos)
}

/// A step that would break a block piglins guard (gold, chests) where a piglin is close
/// enough to see it: the block is left alone for a while, like a careful player does.
pub fn angers_piglins(ctx: &mut Ctx<'_>, skill: &dyn Skill) -> bool {
    let Some(target) = skill.target() else {
        return false;
    };
    let guarded = soulbot_world::BlockView::state(ctx.world, target).is_some_and(|s| {
        ctx.data
            .block_in("minecraft:guarded_by_piglins", s.block().0)
    });
    if !guarded {
        return false;
    }
    // Around the block and the bot (it digs from up to a few blocks away), with a margin
    // for piglins walking closer meanwhile.
    let points = [util::center(target), ctx.body.pos];
    let Some(piglin) = piglin_near(ctx, &points, PIGLIN_WATCH + 4.0) else {
        return false;
    };
    ctx.out.decide(format!(
        "not breaking {target}: a piglin at {:.0} {:.0} {:.0} would see it",
        piglin[0], piglin[1], piglin[2]
    ));
    ctx.out.unreachable.push(target);
    true
}

/// The goal `barter`: `count` barters with piglins.
#[derive(Debug)]
pub struct BarterGoal {
    count: u32,
    done: u32,
    /// Piglins that did not take the gold (young ones, busy ones).
    refused: Vec<i32>,
    search: Option<Journey>,
    fails: u32,
    /// What the barters brought (item name, count), observed in the inventory.
    got: Vec<(String, u32)>,
    result: std::sync::Arc<std::sync::Mutex<Vec<(u16, u32)>>>,
}

impl BarterGoal {
    pub fn new(v: &Value) -> Self {
        let count = v
            .get("count")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(1)
            .max(1);
        Self {
            count,
            done: 0,
            refused: Vec::new(),
            search: None,
            fails: 0,
            got: Vec::new(),
            result: std::sync::Arc::default(),
        }
    }

    /// The next step towards `want` gold ingots, never at the cost of angry piglins.
    fn gold(ctx: &mut Ctx<'_>, want: u32) -> Plan {
        match planner::next_step(ctx, named("gold_ingot"), want) {
            Next::Do(s) if angers_piglins(ctx, s.as_ref()) => Plan::Wait,
            // Not gold from zombified piglins: one hit turns the whole group on the bot.
            Next::Do(s) if s.target_mob().is_some() => {
                let ore: Vec<u16> = soulbot_data::block("nether_gold_ore").into_iter().collect();
                Plan::Skill(Box::new(Explore::surface(32, 1).looking_for(ore)))
            }
            Next::Do(s) => Plan::Skill(s),
            Next::Have => Plan::Wait,
            Next::Impossible(e) => Plan::Failed(format!("no gold to barter with: {e}")),
        }
    }

    fn search(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        let search = self.search.get_or_insert_with(|| {
            let h = ctx.rng.range_f64(0.0, 360.0);
            ctx.out
                .decide(format!("barter: looking for piglins at heading {h:.0}°"));
            Journey::new(200, Some(h))
        });
        match search.next(ctx) {
            Plan::Done | Plan::Failed(_) => {
                self.search = None;
                Plan::Wait
            }
            p => p,
        }
    }
}

/// Registers the goal type `barter`.
pub fn register(r: &mut crate::GoalRegistry) {
    r.register(
        "barter",
        "In the Nether: barter with piglins {count} times (a golden armour piece on, gold ingots carried or made from nether gold ore no piglin sees mined, loot picked up).",
        |v| Ok(Box::new(BarterGoal::new(v))),
    );
}

impl Goal for BarterGoal {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        format!("barter {}/{}", self.done, self.count)
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if self.done >= self.count {
            return Plan::Done;
        }
        if !super::is_nether(ctx.world) {
            return Plan::Failed("not in the Nether".to_owned());
        }
        if self.fails >= MAX_FAILS {
            return Plan::Failed(format!("{MAX_FAILS} failed steps in a row"));
        }
        let gold = ctx.world.inventory.count(named("gold_ingot"));
        let left = self.count - self.done;
        if !has_golden_armour(ctx) {
            // Piglins attack a player without gold on: boots first (the cheapest piece).
            if gold >= 4
                && let Some(s) = planner::craft_now(ctx, named("golden_boots"), 1)
            {
                return Plan::Skill(s);
            }
            return Self::gold(ctx, 4 + left);
        }
        if gold == 0 {
            return Self::gold(ctx, left);
        }
        let refused = &self.refused;
        // Never next to a brute: it attacks whoever wears gold.
        let brutes: Vec<[f64; 3]> = ctx
            .world
            .nearby_entities(PIGLIN_SIGHT + BRUTE_ROOM, |e| e.name() == "piglin_brute")
            .iter()
            .map(|e| e.pos)
            .collect();
        let piglin = ctx
            .world
            .nearby_entities(PIGLIN_SIGHT, |e| {
                e.name() == "piglin"
                    && !e.aggressive
                    && !refused.contains(&e.id)
                    && !crate::skills::avoided_mob(ctx, e.id)
                    && brutes.iter().all(|b| {
                        let d = [b[0] - e.pos[0], b[1] - e.pos[1], b[2] - e.pos[2]];
                        d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > BRUTE_ROOM * BRUTE_ROOM
                    })
            })
            .first()
            .map(|e| e.id);
        if piglin.is_none() && !brutes.is_empty() {
            ctx.out.decide(format!(
                "barter: {} piglin brute(s) about, only piglins {BRUTE_ROOM:.0} blocks away from them",
                brutes.len()
            ));
        }
        match piglin {
            Some(id) => {
                self.search = None;
                Plan::Skill(Box::new(Barter::new(id, self.result.clone())))
            }
            None => self.search(ctx),
        }
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if let Some(s) = self.search.as_mut() {
            s.finished(skill, status);
        }
        if skill.starts_with("barter with") {
            let loot = std::mem::take(
                &mut *self
                    .result
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            match status {
                Status::Done => {
                    self.done += 1;
                    for (i, n) in loot {
                        let name = soulbot_data::item_name(i).to_owned();
                        match self.got.iter_mut().find(|(g, _)| *g == name) {
                            Some((_, c)) => *c += n,
                            None => self.got.push((name, n)),
                        }
                    }
                }
                Status::Failed(e) if e.starts_with("refused") => {
                    if let Some(id) = skill.rsplit(' ').next().and_then(|n| n.parse::<i32>().ok()) {
                        self.refused.push(id);
                    }
                }
                _ => {}
            }
        }
        match status {
            // A piglin no path leads to is left alone (the next one is tried); that is no
            // failure of the bartering.
            Status::Failed(e) if e.starts_with(APPROACH) => {}
            Status::Failed(_) => self.fails += 1,
            Status::Done => self.fails = 0,
            Status::Running => {}
        }
    }

    fn keeps(&self, _data: &GameData) -> Vec<u16> {
        ["gold_ingot", "gold_nugget", "golden_boots", "ender_pearl"]
            .into_iter()
            .filter_map(soulbot_data::item)
            .collect()
    }

    fn plan(&self) -> Option<Value> {
        Some(json!({
            "barters": self.done,
            "count": self.count,
            "loot_picked_up": self.got,
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Approach,
    Give,
    Admire,
    Collect,
}

/// One barter: walk to the piglin, hand it a gold ingot, wait while it admires the gold,
/// pick up what it throws. Done only when items that appeared next to the piglin after it
/// took the gold are in the inventory.
#[derive(Debug)]
pub struct Barter {
    piglin: i32,
    phase: Phase,
    approach: Approach,
    gold_before: u32,
    given_at: u64,
    /// Item entities near the piglin before it got the gold (not its loot).
    before: Vec<i32>,
    /// Loot seen: item entity and its item.
    loot: Vec<(i32, u16)>,
    /// Inventory counts of the loot's items before it was picked up.
    counts: Vec<(u16, u32)>,
    admiring_seen: bool,
    /// The gold left the bot's inventory.
    taken: bool,
    last_pos: [f64; 3],
    collect: Option<CollectDrops>,
    result: std::sync::Arc<std::sync::Mutex<Vec<(u16, u32)>>>,
}

impl Barter {
    pub fn new(piglin: i32, result: std::sync::Arc<std::sync::Mutex<Vec<(u16, u32)>>>) -> Self {
        Self {
            piglin,
            phase: Phase::Approach,
            approach: Approach::new(piglin),
            gold_before: 0,
            given_at: 0,
            before: Vec::new(),
            loot: Vec::new(),
            counts: Vec::new(),
            admiring_seen: false,
            taken: false,
            last_pos: [0.0; 3],
            collect: None,
            result,
        }
    }

    fn items_near(ctx: &Ctx<'_>, p: [f64; 3], r: f64) -> Vec<(i32, Option<u16>)> {
        ctx.world
            .entities
            .values()
            .filter(|e| e.name() == "item" && e.dist_sq(p) <= r * r)
            .map(|e| (e.id, e.item.as_ref().map(|s| s.item)))
            .collect()
    }

    fn admire(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let gold = named("gold_ingot");
        if let Some(e) = ctx.world.entities.get(&self.piglin) {
            self.last_pos = e.pos;
            let eye = [e.pos[0], e.pos[1] + e.height() * 0.85, e.pos[2]];
            ctx.out.look_at(ctx.body, eye);
            if e.hands[1] == Some(gold) {
                self.admiring_seen = true;
            }
        }
        let since = ctx.tick.saturating_sub(self.given_at);
        if since >= 10 && !self.taken {
            if ctx.world.inventory.count(gold) >= self.gold_before {
                return Status::Failed(
                    "refused: the piglin did not take the gold (a young one, or busy)".to_owned(),
                );
            }
            self.taken = true;
        }
        for (id, item) in Self::items_near(ctx, self.last_pos, 8.0) {
            if let Some(item) = item
                && !self.before.contains(&id)
                && !self.loot.iter().any(|(l, _)| *l == id)
            {
                self.loot.push((id, item));
            }
        }
        let offhand_gold = ctx
            .world
            .entities
            .get(&self.piglin)
            .is_some_and(|e| e.hands[1] == Some(gold));
        let thrown = self.admiring_seen && !offhand_gold && !self.loot.is_empty();
        if thrown || since > ADMIRE_LIMIT {
            if self.loot.is_empty() {
                return Status::Failed("the piglin took the gold but no loot came out".to_owned());
            }
            let inv = &ctx.world.inventory;
            self.counts = self.loot.iter().map(|&(_, i)| (i, inv.count(i))).collect();
            self.counts.sort_unstable();
            self.counts.dedup_by_key(|c| c.0);
            ctx.out.decide(format!(
                "barter: the piglin threw {}",
                self.loot
                    .iter()
                    .map(|&(_, i)| soulbot_data::item_name(i))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            let at = BlockPos::containing(self.last_pos[0], self.last_pos[1], self.last_pos[2]);
            self.collect = Some(CollectDrops::near(at, 10.0, 400));
            self.phase = Phase::Collect;
        }
        Status::Running
    }
}

impl Skill for Barter {
    fn name(&self) -> String {
        format!("barter with piglin {}", self.piglin)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let gold = named("gold_ingot");
        match self.phase {
            Phase::Approach => match self.approach.tick(ctx) {
                Status::Done => {
                    self.phase = Phase::Give;
                    Status::Running
                }
                Status::Failed(e) => Status::Failed(format!("{APPROACH}: {e}")),
                Status::Running => Status::Running,
            },
            Phase::Give => {
                let Some(e) = ctx.world.entities.get(&self.piglin) else {
                    return Status::Failed("the piglin is gone".to_owned());
                };
                if e.dist_sq(ctx.body.pos) > 3.5 * 3.5 {
                    self.approach = Approach::new(self.piglin);
                    self.phase = Phase::Approach;
                    return Status::Running;
                }
                let Some(aim) = util::entity_aim(ctx, e) else {
                    self.approach = Approach::new(self.piglin);
                    self.phase = Phase::Approach;
                    return Status::Running;
                };
                let pos = e.pos;
                ctx.out.look_at(ctx.body, aim);
                match util::hold(ctx, |i| i == gold) {
                    Held::Ready => {}
                    Held::Pending => return Status::Running,
                    Held::Missing => return Status::Failed("no gold ingot".to_owned()),
                }
                if !ctx.aimed(10.0) {
                    return Status::Running;
                }
                self.gold_before = ctx.world.inventory.count(gold);
                self.given_at = ctx.tick;
                self.last_pos = pos;
                self.before = Self::items_near(ctx, pos, 12.0)
                    .into_iter()
                    .map(|(id, _)| id)
                    .collect();
                ctx.out.act(Action::Interact {
                    entity: self.piglin,
                    hand: Hand::Main,
                });
                self.phase = Phase::Admire;
                Status::Running
            }
            Phase::Admire => self.admire(ctx),
            Phase::Collect => {
                let status = self.collect.as_mut().map_or(Status::Done, |c| c.tick(ctx));
                if status == Status::Running {
                    return Status::Running;
                }
                let inv = &ctx.world.inventory;
                let gained: Vec<(u16, u32)> = self
                    .counts
                    .iter()
                    .filter_map(|&(i, before)| {
                        let now = inv.count(i);
                        (now > before).then(|| (i, now - before))
                    })
                    .collect();
                if gained.is_empty() {
                    return Status::Failed("the loot was not picked up".to_owned());
                }
                ctx.out.decide(format!(
                    "barter: picked up {}",
                    gained
                        .iter()
                        .map(|&(i, n)| format!("{n} {}", soulbot_data::item_name(i)))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                *self
                    .result
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = gained;
                Status::Done
            }
        }
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(c) = self.collect.as_mut() {
            c.cancel(ctx);
        }
    }

    fn target_mob(&self) -> Option<i32> {
        (self.phase == Phase::Approach).then_some(self.piglin)
    }

    /// The gold is handed over: the loot is watched and collected by this step (collecting
    /// reflexes wait, so the loot counts for this barter).
    fn busy(&self) -> bool {
        matches!(self.phase, Phase::Admire | Phase::Collect)
    }
}
