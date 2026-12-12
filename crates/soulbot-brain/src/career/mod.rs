//! The default career: what a bot does when nobody gave it a goal. Like a player it gears up
//! first (wood, stone, iron: tools, shield, armour, torches, food, a bed), then works through
//! a weighted catalogue of goals whose prerequisites hold (travelling far, mining, hunting,
//! farming, a shelter, trading, breeding, fishing, enchanting, a Nether trip, crafting,
//! storage). Choices are seeded by the bot's seed, so a run can be repeated; some bots start
//! with something else than gear. Progress survives restarts; an explicit goal replaces it.

mod catalogue;
mod gear;
mod journey;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use serde_json::{Value, json};
use soulbot_data::GameData;

pub use catalogue::{Choice, Facts, History, SIGHT, choose};
pub use gear::{Armour, GearUp, PutOn, Tier, has_piece};
pub use journey::Journey;

use crate::{Ctx, Goal, GoalRegistry, Plan, Status};

/// Registers `career`, `gear`, `armour`, `travel` and `explore`.
pub fn register(r: &mut GoalRegistry) {
    r.register(
        "explore",
        "Explore on and on along a seeded heading that drifts slowly (new chunks and biomes, no circling): {heading?} degrees.",
        |v| Ok(Box::new(Journey::new(0, v.get("heading").and_then(Value::as_f64)))),
    );
    r.register(
        "travel",
        "Travel far in one direction: {distance} blocks (default 500), {heading?} degrees (default seeded).",
        |v| Ok(Box::new(Journey::from_spec(v, 500))),
    );
    r.register(
        "gear",
        "Gear up like a player: {tier: stone|iron|diamond} (tools, shield, armour worn, torches, food, a bed).",
        |v| Ok(Box::new(GearUp::from_spec(v)?)),
    );
    r.register(
        "armour",
        "Make or find a full set of armour and wear it, a weapon first: {material?: leather|iron|diamond} (default what is at hand: leather carried or cows in sight, else iron; the other one when that fails), {pieces?: n} only the next n pieces not owned yet (what the carried material makes, else the cheapest).",
        |v| Ok(Box::new(Armour::from_spec(v)?)),
    );
    r.register(
        "career",
        "The default: gear up to iron, then a seeded, weighted list of goals whose prerequisites hold (travel, mine, hunt, farm, shelter, trade, breed, fish, enchant, Nether, craft, storage). {seed?}: default the bot's seed.",
        |v| Ok(Box::new(Career::new(v))),
    );
}

/// Sets the bot's `seed` in every career spec that has none (also inside chat and sequences),
/// so a bot's career follows its seed and its saved progress matches the spec.
pub fn seed_spec(spec: &mut Value, seed: u64) {
    match spec {
        Value::Object(m) => {
            if m.get("type").and_then(Value::as_str) == Some("career") && !m.contains_key("seed") {
                m.insert("seed".to_owned(), json!(seed));
            }
            m.values_mut().for_each(|v| seed_spec(v, seed));
        }
        Value::Array(a) => a.iter_mut().for_each(|v| seed_spec(v, seed)),
        _ => {}
    }
}

impl Facts {
    /// What the bot has and sees now.
    pub fn observe(ctx: &Ctx<'_>) -> Self {
        let w = ctx.world;
        let feet = w.feet();
        let mut animals: BTreeMap<&'static str, u32> = BTreeMap::new();
        let mut villager = false;
        for e in w.nearby_entities(f64::from(SIGHT), |_| true) {
            match e.name() {
                "villager" => villager = true,
                n @ ("cow" | "pig" | "sheep" | "chicken" | "rabbit") => {
                    *animals.entry(n).or_default() += 1;
                }
                _ => {}
            }
        }
        let items = gear::owned_items(w);
        let breeding_food = animals
            .keys()
            .map(|&a| {
                let tag = format!("minecraft:{a}_food");
                let mut foods: Vec<&'static str> = ctx
                    .data
                    .item_tags
                    .get(&tag)
                    .iter()
                    .map(|&i| soulbot_data::item_name(i))
                    .collect();
                // What is carried first, then the cheapest to get (seeds from grass).
                foods.sort_by_key(|f| (gear::count_of(&items, f) == 0, *f != "wheat_seeds", *f));
                (a, foods)
            })
            .collect();
        let blocks = [
            "water",
            "nether_portal",
            "enchanting_table",
            "chest",
            "wheat",
            "carrots",
            "potatoes",
            "beetroots",
        ]
        .into_iter()
        .filter(|n| {
            soulbot_data::block(n).is_some_and(|b| {
                !w.find_blocks(feet, SIGHT, 1, |s| s.block().0 == b)
                    .is_empty()
            })
        })
        .collect();
        Self {
            food_points: gear::food_points(w),
            free_slots: w.inventory.free_slots(),
            night: w.is_night(),
            overworld: w.dimension.ends_with("overworld"),
            xp_level: w.player.xp_level,
            items,
            animals,
            villager,
            blocks,
            breeding_food,
        }
    }
}

/// The step that runs.
#[derive(Debug)]
struct Current {
    choice: Choice,
    goal: Box<dyn Goal>,
    started: Option<u64>,
}

/// The default career (goal type `career`).
#[derive(Debug)]
pub struct Career {
    seed: u64,
    history: History,
    current: Option<Current>,
}

impl Career {
    pub fn new(v: &Value) -> Self {
        Self {
            seed: v.get("seed").and_then(Value::as_u64).unwrap_or(0),
            history: History::default(),
            current: None,
        }
    }

    fn start(&mut self, choice: Choice, ctx: &mut Ctx<'_>) {
        self.history.round += 1;
        self.history.recent.push(choice.id.to_owned());
        let excess = self.history.recent.len().saturating_sub(catalogue::RECENT);
        self.history.recent.drain(..excess);
        match GoalRegistry::default().create(&choice.spec) {
            Ok(goal) => {
                ctx.out
                    .note(format!("career: {} because {}", choice.id, choice.why));
                self.current = Some(Current {
                    choice,
                    goal,
                    started: None,
                });
            }
            Err(e) => {
                ctx.out
                    .note(format!("career: {} cannot start: {e}", choice.id));
                *self.history.failed.entry(choice.id.to_owned()).or_default() += 1;
            }
        }
    }

    fn end(&mut self, ok: bool, why: &str, ctx: &mut Ctx<'_>) {
        let Some(c) = self.current.take() else {
            return;
        };
        let id = c.choice.id.to_owned();
        if ok {
            ctx.out.note(format!("career: {id} done"));
            *self.history.done.entry(id).or_default() += 1;
        } else {
            ctx.out.note(format!("career: {id} ended: {why}"));
            *self.history.failed.entry(id).or_default() += 1;
        }
    }
}

impl Goal for Career {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        match &self.current {
            Some(c) => format!("career: {}", c.goal.name()),
            None => "career: choosing".to_owned(),
        }
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        for _ in 0..4 {
            if self.current.is_none() {
                let facts = Facts::observe(ctx);
                let choice = choose(self.seed, &facts, &self.history);
                self.start(choice, ctx);
                continue;
            }
            let Some(c) = self.current.as_mut() else {
                continue;
            };
            let started = *c.started.get_or_insert(ctx.tick);
            if ctx.tick > started + c.choice.ticks {
                self.end(false, "took too long", ctx);
                continue;
            }
            match c.goal.next(ctx) {
                Plan::Done => self.end(true, "", ctx),
                Plan::Failed(why) => self.end(false, &why, ctx),
                other => return other,
            }
        }
        Plan::Wait
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if let Some(c) = self.current.as_mut() {
            c.goal.finished(skill, status);
        }
    }

    fn interrupt(&mut self, ctx: &mut Ctx<'_>) -> bool {
        self.current.as_mut().is_some_and(|c| c.goal.interrupt(ctx))
    }

    /// A step that keeps failing is dropped; the career goes on with another one.
    fn give_up(&mut self, reason: &str, ctx: &mut Ctx<'_>) -> bool {
        self.end(false, reason, ctx);
        true
    }

    fn keeps(&self, data: &GameData) -> Vec<u16> {
        // Gear is never building material, whatever the step.
        let mut k: Vec<u16> = Tier::Diamond
            .pieces()
            .into_iter()
            .filter_map(soulbot_data::item)
            .collect();
        if let Some(c) = &self.current {
            k.extend(c.goal.keeps(data));
        }
        k
    }

    fn progress(&self) -> Option<Value> {
        let h = &self.history;
        Some(json!({
            "round": h.round,
            "done": h.done,
            "failed": h.failed,
            "recent": h.recent,
            "current": self.current.as_ref().map(|c| json!({
                "id": c.choice.id,
                "spec": c.choice.spec,
                "why": c.choice.why,
                "ticks": c.choice.ticks,
                "progress": c.goal.progress(),
            })),
        }))
    }

    fn resume(&mut self, progress: &Value) {
        let h = &mut self.history;
        h.round = progress
            .get("round")
            .and_then(Value::as_u64)
            .and_then(|r| u32::try_from(r).ok())
            .unwrap_or(0);
        let counts = |k: &str| -> BTreeMap<String, u32> {
            progress
                .get(k)
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default()
        };
        h.done = counts("done");
        h.failed = counts("failed");
        h.recent = progress
            .get("recent")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let Some(c) = progress.get("current").filter(|c| !c.is_null()) else {
            return;
        };
        let (Some(id), Some(spec)) = (c.get("id").and_then(Value::as_str), c.get("spec")) else {
            return;
        };
        let Ok(mut goal) = GoalRegistry::default().create(spec) else {
            return;
        };
        if let Some(p) = c.get("progress").filter(|p| !p.is_null()) {
            goal.resume(p);
        }
        self.current = Some(Current {
            choice: Choice {
                id: catalogue::known_id(id),
                spec: spec.clone(),
                why: c
                    .get("why")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                ticks: c.get("ticks").and_then(Value::as_u64).unwrap_or(12_000),
            },
            goal,
            started: None,
        });
    }

    fn plan(&self) -> Option<Value> {
        let h = &self.history;
        Some(json!({
            "kind": "career",
            "seed": self.seed,
            "step": self.current.as_ref().map(|c| json!({
                "id": c.choice.id,
                "goal": c.goal.name(),
                "why": c.choice.why,
                "started_tick": c.started,
                "budget_ticks": c.choice.ticks,
            })),
            "steps_chosen": h.round,
            "done": h.done,
            "failed": h.failed,
            "recent": h.recent,
        }))
    }
}
