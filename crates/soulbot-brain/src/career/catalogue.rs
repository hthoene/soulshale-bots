//! The career's catalogue: which goal comes next, from what the bot has and sees (facts),
//! what it did (history) and its seed. Pure, so a seed's choices can be tested.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use soulbot_trace::Rng;

use super::gear::{Tier, count_of, has_piece};

/// What the bot has and sees when it chooses, all observed.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// Items carried or worn, by name.
    pub items: Vec<(&'static str, u32)>,
    /// Food points of the safe food carried.
    pub food_points: u32,
    pub free_slots: usize,
    pub night: bool,
    pub overworld: bool,
    pub xp_level: i32,
    /// Animals within [`SIGHT`] blocks by entity name.
    pub animals: BTreeMap<&'static str, u32>,
    pub villager: bool,
    /// Blocks of interest known within [`SIGHT`] blocks (water, portal, crops, table, chest).
    pub blocks: Vec<&'static str>,
    /// Breeding food per animal kind (from the `<animal>_food` item tags), best first.
    pub breeding_food: BTreeMap<&'static str, Vec<&'static str>>,
}

/// How far the facts about the surroundings reach (blocks).
pub const SIGHT: i32 = 32;

impl Facts {
    fn count(&self, name: &str) -> u32 {
        count_of(&self.items, name)
    }

    fn has(&self, piece: &str) -> bool {
        has_piece(&self.items, self.food_points, piece)
    }

    fn sees(&self, block: &str) -> bool {
        self.blocks.contains(&block)
    }

    /// The pieces of `tier`'s core that are missing.
    pub fn missing(&self, tier: Tier) -> Vec<&'static str> {
        tier.core().into_iter().filter(|p| !self.has(p)).collect()
    }
}

/// What the career did so far.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct History {
    /// Rounds chosen so far.
    pub round: u32,
    pub done: BTreeMap<String, u32>,
    pub failed: BTreeMap<String, u32>,
    /// The latest chosen steps, newest last.
    pub recent: Vec<String>,
}

/// How many recent steps are remembered.
pub const RECENT: usize = 8;

impl History {
    fn failures(&self, id: &str) -> u32 {
        self.failed.get(id).copied().unwrap_or(0)
    }

    /// Steps since `id` was chosen last (`None`: not among the recent ones).
    fn since(&self, id: &str) -> Option<usize> {
        self.recent.iter().rev().position(|r| r == id)
    }
}

/// The next step: its id, goal spec, the facts it was chosen on and a tick budget.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub id: &'static str,
    pub spec: Value,
    pub why: String,
    pub ticks: u64,
}

/// Every step id the catalogue hands out.
const IDS: [&str; 22] = [
    "gear_stone",
    "gear_iron",
    "gear_diamond",
    "travel",
    "food",
    "sleep",
    "mine_coal",
    "mine_iron",
    "mine_diamond",
    "hunt",
    "breed",
    "farm",
    "shelter",
    "trade",
    "fish",
    "enchanting_table",
    "enchant",
    "nether_prep",
    "nether",
    "craft",
    "storage",
    "resumed",
];

/// The id of a saved step (`resumed` for one this version does not know).
pub fn known_id(id: &str) -> &'static str {
    IDS.into_iter().find(|i| *i == id).unwrap_or("resumed")
}

/// Share of bots that start with something else than gearing up.
const OTHER_OPENER: f64 = 0.2;
/// A step that failed this often is only chosen by chance after that.
const STUBBORN: u32 = 3;

fn mix(seed: u64, a: u64) -> u64 {
    seed ^ a.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(17)
}

/// The step after `history`, given the bot's `facts`; the same inputs give the same choice.
pub fn choose(seed: u64, facts: &Facts, history: &History) -> Choice {
    let mut rng = Rng::new(mix(seed, u64::from(history.round) + 1));
    if history.round == 0 && Rng::new(mix(seed, 0)).chance(OTHER_OPENER) {
        // Some bots start with something else than gear (whatever the place offers).
        let mut options: Vec<Choice> = candidates(facts, history, &mut rng)
            .into_iter()
            .map(|(c, _)| c)
            .filter(|c| !c.id.starts_with("gear_"))
            .collect();
        let n = u64::try_from(options.len()).unwrap_or(0);
        if n > 0 {
            let i = usize::try_from(rng.below(n)).unwrap_or(0);
            let mut c = options.swap_remove(i);
            c.why = format!("seeded opener: {}", c.why);
            return c;
        }
    }
    let iron = facts.missing(Tier::Iron);
    if !iron.is_empty()
        && history.failures("gear_iron") < STUBBORN
        && history.recent.last().is_none_or(|r| r != "gear_iron")
    {
        return gear_choice(Tier::Iron, &iron);
    }
    let options = candidates(facts, history, &mut rng);
    let total: u32 = options.iter().map(|(_, w)| w).sum();
    let mut pick = u32::try_from(rng.below(u64::from(total))).unwrap_or(0);
    for (c, w) in options {
        if pick < w {
            return c;
        }
        pick -= w;
    }
    travel(&mut rng, "nothing else to do here")
}

fn gear_choice(tier: Tier, missing: &[&str]) -> Choice {
    let id = match tier {
        Tier::Stone => "gear_stone",
        Tier::Iron => "gear_iron",
        Tier::Diamond => "gear_diamond",
    };
    Choice {
        id,
        spec: json!({"type": "gear", "tier": tier.name()}),
        why: format!("missing: {}", missing.join(", ")),
        ticks: 72_000,
    }
}

fn travel(rng: &mut Rng, why: &str) -> Choice {
    let distance = 300 + rng.below(700);
    let heading = rng.below(360);
    Choice {
        id: "travel",
        spec: json!({"type": "travel", "distance": distance, "heading": heading}),
        why: format!("{why}; seeded heading {heading}°, {distance} blocks"),
        ticks: distance * 20 + 1200,
    }
}

fn obtain(id: &'static str, item: &str, count: u32, why: String, ticks: u64) -> Choice {
    Choice {
        id,
        spec: json!({"type": "obtain", "item": item, "count": count}),
        why,
        ticks,
    }
}

/// Cheap blocks a full inventory may put into a chest.
const BULK: [&str; 10] = [
    "cobblestone",
    "dirt",
    "gravel",
    "sand",
    "granite",
    "diorite",
    "andesite",
    "cobbled_deepslate",
    "tuff",
    "netherrack",
];

/// Useful things a player crafts once.
const CRAFTS: [&str; 6] = ["chest", "furnace", "bucket", "shears", "compass", "clock"];

/// Steps whose prerequisites hold, with weights (a step failing often weighs less; the one
/// just done is left out).
fn candidates(facts: &Facts, history: &History, rng: &mut Rng) -> Vec<(Choice, u32)> {
    let mut out: Vec<(Choice, u32)> = Vec::new();
    let mut add = |c: Choice, w: u32| out.push((c, w));
    let iron_done = facts.missing(Tier::Iron).is_empty();
    let stone_pick = facts.has("stone_pickaxe");
    let iron_pick = facts.has("iron_pickaxe");
    let diamond_pick = facts.has("diamond_pickaxe");

    add(travel(rng, "travel to new chunks and biomes"), 3);
    if facts.food_points < 12 {
        add(
            Choice {
                id: "food",
                spec: json!({"type": "food", "points": 20}),
                why: format!("carrying {} food points", facts.food_points),
                ticks: 9600,
            },
            5,
        );
    }
    if facts.night && facts.has("white_bed") {
        add(
            Choice {
                id: "sleep",
                spec: json!({"type": "sleep"}),
                why: "night, carrying a bed".to_owned(),
                ticks: 2400,
            },
            4,
        );
    }
    let iron = facts.missing(Tier::Iron);
    if !iron.is_empty() {
        // Gearing up is forced first; after repeated failures it stays a weighted option.
        add(gear_choice(Tier::Iron, &iron), 3);
    }
    if iron_done {
        let missing = facts.missing(Tier::Diamond);
        if !missing.is_empty() {
            add(gear_choice(Tier::Diamond, &missing), 3);
        }
    }
    if facts.has("wooden_pickaxe") && facts.count("coal") < 16 {
        let why = format!("carrying {} coal", facts.count("coal"));
        add(
            obtain("mine_coal", "coal", facts.count("coal") + 16, why, 12_000),
            2,
        );
    }
    if stone_pick {
        let n = facts.count("iron_ingot");
        let why = format!("carrying {n} iron ingots and a stone pickaxe or better");
        add(obtain("mine_iron", "iron_ingot", n + 8, why, 18_000), 2);
    }
    if iron_pick {
        let n = facts.count("diamond");
        let why = format!("carrying {n} diamonds and an iron pickaxe or better");
        add(obtain("mine_diamond", "diamond", n + 3, why, 24_000), 2);
    }
    hunt(facts, &mut add);
    if let Some(crop) = ["wheat", "carrots", "potatoes", "beetroots"]
        .into_iter()
        .find(|c| facts.sees(c))
    {
        add(
            Choice {
                id: "farm",
                spec: json!({"type": "farm", "radius": 24}),
                why: format!("{crop} within {SIGHT} blocks"),
                ticks: 3600,
            },
            2,
        );
    }
    if stone_pick && history.since("shelter").is_none() && history.round > 0 {
        add(
            Choice {
                id: "shelter",
                spec: json!({"type": "build", "shape": "hut", "block": "cobblestone", "size": 5}),
                why: format!("no shelter among the last {RECENT} steps"),
                ticks: 18_000,
            },
            1,
        );
    }
    social(facts, &mut add);
    nether_and_magic(facts, iron_done, diamond_pick, &mut add);
    if stone_pick && let Some(&item) = CRAFTS.iter().find(|c| facts.count(c) == 0) {
        add(
            obtain("craft", item, 1, format!("carrying no {item}"), 9600),
            1,
        );
    }
    storage(facts, &mut add);
    out.retain(|(c, _)| history.recent.last().is_none_or(|r| r != c.id));
    for (c, w) in &mut out {
        let f = history.failures(c.id);
        if f >= STUBBORN {
            *w = 1;
        } else {
            *w = (*w * 2).div_ceil(1 + f);
        }
    }
    out
}

fn hunt(facts: &Facts, add: &mut impl FnMut(Choice, u32)) {
    let Some((&animal, &n)) = facts
        .animals
        .iter()
        .filter(|(a, _)| ["cow", "pig", "sheep", "chicken", "rabbit"].contains(a))
        .max_by_key(|(a, n)| (**n, std::cmp::Reverse(**a)))
    else {
        return;
    };
    if facts.has("wooden_sword") {
        add(
            Choice {
                id: "hunt",
                spec: json!({"type": "kill", "entity": animal, "count": 2.min(n)}),
                why: format!("{n} {animal} within {SIGHT} blocks, carrying a sword"),
                ticks: 4800,
            },
            2,
        );
    }
    if n >= 2
        && let Some(food) = facts.breeding_food.get(animal).and_then(|f| f.first())
    {
        add(
            Choice {
                id: "breed",
                spec: json!({"type": "sequence", "goals": [
                    {"type": "obtain", "item": food, "count": 2},
                    {"type": "breed", "entity": animal},
                ]}),
                why: format!("{n} {animal} within {SIGHT} blocks; they eat {food}"),
                ticks: 7200,
            },
            1,
        );
    }
}

fn social(facts: &Facts, add: &mut impl FnMut(Choice, u32)) {
    if facts.villager
        && let Some((good, n)) = [("coal", 15), ("wheat", 20), ("paper", 24), ("stick", 32)]
            .into_iter()
            .find(|(g, n)| facts.count(g) >= *n)
    {
        add(
            Choice {
                id: "trade",
                spec: json!({"type": "trade", "item": "emerald", "count": 1}),
                why: format!(
                    "a villager within {SIGHT} blocks; carrying {} {good} (at least {n})",
                    facts.count(good)
                ),
                ticks: 2400,
            },
            2,
        );
    }
    if facts.sees("water") && (facts.count("fishing_rod") > 0 || facts.count("string") >= 2) {
        add(
            Choice {
                id: "fish",
                spec: json!({"type": "sequence", "goals": [
                    {"type": "obtain", "item": "fishing_rod", "count": 1},
                    {"type": "fish", "count": 3},
                ]}),
                why: format!("water within {SIGHT} blocks; carrying a rod or string"),
                ticks: 7200,
            },
            1,
        );
    }
}

fn nether_and_magic(
    facts: &Facts,
    iron_done: bool,
    diamond_pick: bool,
    add: &mut impl FnMut(Choice, u32),
) {
    let table_near = facts.sees("enchanting_table");
    if diamond_pick && !table_near && facts.count("enchanting_table") == 0 {
        add(
            Choice {
                id: "enchanting_table",
                spec: json!({"type": "sequence", "goals": [
                    {"type": "obtain", "item": "enchanting_table", "count": 1},
                    {"type": "build", "shape": "pillar", "block": "enchanting_table", "size": 1},
                ]}),
                why: "carrying a diamond pickaxe or better; no enchanting table".to_owned(),
                ticks: 18_000,
            },
            2,
        );
    }
    if table_near
        && facts.count("lapis_lazuli") > 0
        && facts.xp_level >= 1
        && let Some(item) = [
            "diamond_sword",
            "iron_sword",
            "diamond_pickaxe",
            "iron_pickaxe",
        ]
        .into_iter()
        .find(|i| facts.count(i) > 0)
    {
        add(
            Choice {
                id: "enchant",
                spec: json!({"type": "enchant", "item": item}),
                why: format!(
                    "an enchanting table within {SIGHT} blocks, lapis, level {}",
                    facts.xp_level
                ),
                ticks: 2400,
            },
            2,
        );
    }
    if !iron_done || !facts.overworld {
        return;
    }
    let lighter = facts.count("flint_and_steel") > 0;
    if diamond_pick && (!lighter || facts.count("obsidian") < 10) {
        add(
            Choice {
                id: "nether_prep",
                spec: json!({"type": "sequence", "goals": [
                    {"type": "obtain", "item": "flint_and_steel", "count": 1},
                    {"type": "obtain", "item": "obsidian", "count": 10},
                ]}),
                why:
                    "iron gear complete, carrying a diamond pickaxe; no flint and steel or obsidian"
                        .to_owned(),
                ticks: 24_000,
            },
            1,
        );
    }
    if facts.sees("nether_portal") && facts.food_points >= 20 {
        add(
            Choice {
                id: "nether",
                spec: json!({"type": "portal"}),
                why: format!(
                    "a lit portal within {SIGHT} blocks; iron gear complete; {} food points",
                    facts.food_points
                ),
                ticks: 2400,
            },
            3,
        );
    }
}

fn storage(facts: &Facts, add: &mut impl FnMut(Choice, u32)) {
    if facts.free_slots >= 6 {
        return;
    }
    let bulk: Vec<&str> = BULK.into_iter().filter(|b| facts.count(b) > 0).collect();
    if bulk.is_empty() {
        return;
    }
    let mut goals = Vec::new();
    if !facts.sees("chest") {
        goals.push(json!({"type": "build", "shape": "pillar", "block": "chest", "size": 1}));
    }
    goals.extend(bulk.iter().map(|b| json!({"type": "store", "item": b})));
    add(
        Choice {
            id: "storage",
            spec: json!({"type": "sequence", "goals": goals}),
            why: format!(
                "{} free slots; carrying {}",
                facts.free_slots,
                bulk.join(", ")
            ),
            ticks: 3600,
        },
        6,
    );
}
