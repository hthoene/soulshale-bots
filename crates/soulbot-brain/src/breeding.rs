//! The goal `breed`: a pair of animals fed until a young one comes, like a player does it:
//! the kind (given, else the one with the most animals around), its food from the
//! `<animal>_food` item tag (what is carried, else the cheapest to get), two fed, then
//! waiting until the herd counts one more.

use serde_json::{Value, json};

use crate::planner::{self, Next};
use soulbot_net::BlockPos;
use soulbot_path::Goal as PathGoal;

use crate::skills::{Breed, Explore, GoTo, Wait};
use crate::{Ctx, Goal, Plan, Status};

/// How far the bot counts animals.
const HERD: f64 = 24.0;
/// How far the bot counts the herd to notice a young one.
const COUNT: f64 = 48.0;
/// Ticks the young one may take after both are fed.
const BIRTH_TICKS: u64 = 600;
/// Feeding attempts before the goal gives up.
const TRIES: u32 = 3;
/// How far the bot looks for a herd when none is around (all it has seen).
const SEARCH: f64 = 96.0;
/// Legs walked to find animals before the goal gives up.
const SEARCH_LEGS: u32 = 4;

#[derive(Debug)]
pub struct BreedGoal {
    kind: Option<u16>,
    /// Where the herd was when the goal chose it (food may be far away).
    herd_at: Option<BlockPos>,
    /// The herd's size before the feeding, and the tick the feeding ended.
    fed: Option<(usize, u64)>,
    before: usize,
    /// The feeding just ended (its tick is taken at the next step).
    just_fed: bool,
    tries: u32,
    last_error: Option<String>,
    /// Legs walked to find animals.
    searched: u32,
    /// The bot chose the kind (none was given).
    chosen: bool,
    /// Kinds whose food the bot has no way to.
    excluded: Vec<u16>,
}

impl BreedGoal {
    pub fn new(v: &Value) -> Result<Self, String> {
        let kind = match v.get("entity").and_then(Value::as_str) {
            Some(n) => {
                Some(soulbot_data::entity_type(n).ok_or_else(|| format!("unknown entity {n}"))?)
            }
            None => None,
        };
        Ok(Self {
            kind,
            herd_at: None,
            fed: None,
            before: 0,
            just_fed: false,
            tries: 0,
            last_error: None,
            searched: 0,
            chosen: false,
            excluded: Vec::new(),
        })
    }
}

fn foods(ctx: &Ctx<'_>, kind: u16) -> Vec<u16> {
    let tag = format!("minecraft:{}_food", soulbot_data::entity_name(kind));
    ctx.data.item_tags.get(&tag).to_vec()
}

fn herd(ctx: &Ctx<'_>, kind: u16) -> usize {
    ctx.world.nearby_entities(COUNT, |e| e.kind == kind).len()
}

/// The kind to breed: one whose food is carried first (a player with wheat breeds the
/// cows), then the one with the most animals around (ties: seeded); and where its herd is.
fn choose_kind(ctx: &mut Ctx<'_>, radius: f64, excluded: &[u16]) -> Option<(u16, BlockPos)> {
    let mut counts: Vec<(u16, usize, BlockPos)> = Vec::new();
    for e in ctx
        .world
        .nearby_entities(radius, |e| !excluded.contains(&e.kind))
    {
        match counts.iter_mut().find(|(k, _, _)| *k == e.kind) {
            Some(c) => c.1 += 1,
            None => counts.push((
                e.kind,
                1,
                BlockPos::containing(e.pos[0], e.pos[1], e.pos[2]),
            )),
        }
    }
    let inv = &ctx.world.inventory;
    let fed = |k: u16| {
        let f = foods(ctx, k);
        inv.count_where(|i| f.contains(&i)) >= 2
    };
    counts.retain(|&(k, n, _)| n >= 2 && !foods(ctx, k).is_empty());
    let best = counts.iter().map(|c| (fed(c.0), c.1)).max()?;
    counts.retain(|c| (fed(c.0), c.1) == best);
    counts.sort_unstable_by_key(|c| c.0);
    let i = usize::try_from(ctx.rng.below(counts.len() as u64)).unwrap_or(0);
    counts.get(i).map(|c| (c.0, c.2))
}

impl Goal for BreedGoal {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        match self.kind {
            Some(k) => format!("breed {}", soulbot_data::entity_name(k)),
            None => "breed animals".to_owned(),
        }
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        let kind = match self.kind {
            Some(k) => k,
            // Around first, then as far as the bot has seen, then walking to find some.
            None => match choose_kind(ctx, HERD, &self.excluded)
                .or_else(|| choose_kind(ctx, SEARCH, &self.excluded))
            {
                Some((k, at)) => {
                    self.herd_at = Some(at);
                    self.chosen = true;
                    *self.kind.insert(k)
                }
                None if self.searched < SEARCH_LEGS => {
                    self.searched += 1;
                    ctx.out.decide(format!(
                        "breed: no two animals of a kind within {SEARCH:.0} blocks, looking \
                         further (leg {} of {SEARCH_LEGS})",
                        self.searched
                    ));
                    return Plan::Skill(Box::new(Explore::surface(48, 1)));
                }
                None => {
                    return Plan::Failed(format!(
                        "no two animals of a kind found ({} legs walked)",
                        self.searched
                    ));
                }
            },
        };
        if self.herd_at.is_none() {
            self.herd_at = ctx
                .world
                .nearby_entities(HERD, |e| e.kind == kind)
                .first()
                .map(|e| BlockPos::containing(e.pos[0], e.pos[1], e.pos[2]));
        }
        if std::mem::take(&mut self.just_fed) {
            self.fed = Some((self.before, ctx.tick));
        }
        if let Some((before, at)) = self.fed {
            if herd(ctx, kind) > before {
                return Plan::Done;
            }
            if ctx.tick < at + BIRTH_TICKS {
                return Plan::Skill(Box::new(Wait::new(20, "waiting for the young one")));
            }
            self.fed = None;
            self.last_error = Some("no young one came".to_owned());
        }
        if self.tries >= TRIES {
            let why = self.last_error.clone().unwrap_or_default();
            return Plan::Failed(format!("breeding did not work: {why}"));
        }
        let food = foods(ctx, kind);
        if food.is_empty() {
            return Plan::Failed("the animal eats nothing".to_owned());
        }
        let inv = &ctx.world.inventory;
        if inv.count_where(|i| food.contains(&i)) < 2 {
            // Carried first, then seeds (from grass), then by name.
            let mut order = food.clone();
            order.sort_by_key(|&i| {
                (
                    inv.count(i) == 0,
                    soulbot_data::item_name(i) != "wheat_seeds",
                    soulbot_data::item_name(i),
                )
            });
            // The first food there is a way to; none: another kind when the bot chose this
            // one (a player without wheat breeds the chickens with seeds instead).
            let mut why = String::new();
            for &f in &order {
                match planner::next_step(ctx, f, inv.count(f) + 2) {
                    Next::Do(s) => return Plan::Skill(s),
                    Next::Have => return Plan::Wait,
                    Next::Impossible(e) => why = e,
                }
            }
            if self.chosen {
                ctx.out.decide(format!(
                    "breed: no way to the food of the {} ({why}), another kind",
                    soulbot_data::entity_name(kind)
                ));
                self.excluded.push(kind);
                self.kind = None;
                self.herd_at = None;
                return Plan::Wait;
            }
            return Plan::Failed(why);
        }
        // Back to the herd when the food was elsewhere.
        if ctx.world.nearby_entities(HERD, |e| e.kind == kind).len() < 2
            && let Some(at) = self.herd_at
            && at.dist_sq(ctx.world.feet()) > 64
        {
            return Plan::Skill(Box::new(GoTo::new(PathGoal::Near(at, 4.0), "the herd")));
        }
        self.tries += 1;
        self.before = herd(ctx, kind);
        Plan::Skill(Box::new(Breed::new(kind)))
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if !skill.starts_with("breed") {
            return;
        }
        match status {
            Status::Done => self.just_fed = true,
            Status::Failed(e) => self.last_error = Some(e.clone()),
            Status::Running => {}
        }
    }

    fn plan(&self) -> Option<Value> {
        Some(json!({
            "kind": self.kind.map(soulbot_data::entity_name),
            "herd_before": self.before,
            "tries": self.tries,
        }))
    }
}
