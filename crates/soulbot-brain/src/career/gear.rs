//! Gearing up like a player: wood and stone tools first, then iron tools, a shield, full iron
//! armour, torches, food and a bed; diamond after that. Each piece is planned with the
//! regular item planner; what is worn or a better tier of the same piece counts as owned.

use serde_json::{Value, json};
use soulbot_data::GameData;
use soulbot_world::{World, slot};

use crate::goals::Obtain;
use crate::hunger::{ENOUGH, GetFood};
use crate::{Ctx, Goal, Plan, Skill, Status};

/// Tool tiers from worst to best (golden tools wear out too fast to count).
const TOOL_TIERS: [&str; 5] = ["wooden", "stone", "iron", "diamond", "netherite"];
/// Armour tiers from worst to best.
const ARMOUR_TIERS: [&str; 5] = ["leather", "chainmail", "iron", "diamond", "netherite"];
/// The pseudo piece for carried food.
pub const FOOD: &str = "food";
/// Torches a bot wants to carry, and the fewest that count as having torches.
const TORCHES: u32 = 16;
const TORCHES_ENOUGH: u32 = 8;
/// Ticks one piece may take before it is skipped for this round (smelting iron included).
const PIECE_TICKS: u64 = 9600;
/// Ticks one armour piece of the `armour` goal may take.
const ARMOUR_PIECE_TICKS: u64 = 36_000;

/// How far a bot gears up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Stone,
    Iron,
    Diamond,
}

impl Tier {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "stone" | "wood" | "wooden" => Some(Self::Stone),
            "iron" => Some(Self::Iron),
            "diamond" => Some(Self::Diamond),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Stone => "stone",
            Self::Iron => "iron",
            Self::Diamond => "diamond",
        }
    }

    /// The pieces in the order a player gets them.
    pub fn pieces(self) -> Vec<&'static str> {
        let mut p = vec!["stone_pickaxe", "stone_sword", "stone_axe", FOOD, "torch"];
        if self == Self::Stone {
            return p;
        }
        p.extend([
            "iron_pickaxe",
            "iron_sword",
            "shield",
            "iron_chestplate",
            "iron_leggings",
            "iron_helmet",
            "iron_boots",
            "iron_axe",
            "white_bed",
        ]);
        if self == Self::Diamond {
            p.extend([
                "diamond_pickaxe",
                "diamond_sword",
                "diamond_chestplate",
                "diamond_leggings",
                "diamond_helmet",
                "diamond_boots",
            ]);
        }
        p
    }

    /// The pieces that make the tier complete for what builds on it (the bed, shield, axe,
    /// torches and food are wanted but not required).
    pub fn core(self) -> Vec<&'static str> {
        match self {
            Self::Stone => vec!["stone_pickaxe", "stone_sword"],
            Self::Iron => vec![
                "iron_pickaxe",
                "iron_sword",
                "iron_chestplate",
                "iron_leggings",
                "iron_helmet",
                "iron_boots",
            ],
            Self::Diamond => vec![
                "diamond_pickaxe",
                "diamond_sword",
                "diamond_chestplate",
                "diamond_leggings",
                "diamond_helmet",
                "diamond_boots",
            ],
        }
    }
}

/// Item names a bot carries or wears, with counts.
pub fn owned_items(world: &World) -> Vec<(&'static str, u32)> {
    let inv = &world.inventory;
    inv.storage_slots()
        .chain(slot::ARMOR..slot::ARMOR + 4)
        .map(|s| inv.get(s))
        .filter(|s| !s.is_empty())
        .map(|s| {
            (
                soulbot_data::item_name(s.item),
                u32::try_from(s.count).unwrap_or(0),
            )
        })
        .collect()
}

/// How many of the item `name` are in `items` (name, count pairs).
pub fn count_of(items: &[(&str, u32)], name: &str) -> u32 {
    items
        .iter()
        .filter(|(i, _)| *i == name)
        .map(|(_, c)| c)
        .sum()
}

/// Whether `piece` counts as owned, given the items carried or worn (by name) and the food
/// points carried: the same piece of an equal or better tier counts, any bed counts as a bed.
pub fn has_piece(items: &[(&str, u32)], food_points: u32, piece: &str) -> bool {
    let count = |n: &str| count_of(items, n);
    if piece == FOOD {
        return food_points >= ENOUGH;
    }
    if piece == "torch" {
        return count("torch") >= TORCHES_ENOUGH;
    }
    if piece.ends_with("_bed") {
        return items.iter().any(|(i, c)| i.ends_with("_bed") && *c > 0);
    }
    let Some((material, kind)) = piece.split_once('_') else {
        return count(piece) > 0;
    };
    let ladder = if TOOL_TIERS.contains(&material) {
        &TOOL_TIERS
    } else if ARMOUR_TIERS.contains(&material) {
        &ARMOUR_TIERS
    } else {
        return count(piece) > 0;
    };
    let from = ladder.iter().position(|m| *m == material).unwrap_or(0);
    ladder[from..]
        .iter()
        .any(|m| count(&format!("{m}_{kind}")) > 0)
}

/// Food points (nutrition) of the safe food carried.
pub fn food_points(world: &World) -> u32 {
    let inv = &world.inventory;
    inv.storage_slots()
        .map(|s| inv.get(s))
        .filter(|s| !s.is_empty())
        .map(|s| {
            u32::try_from(crate::util::safe_food_value(s.item)).unwrap_or(0)
                * u32::try_from(s.count).unwrap_or(0)
        })
        .sum()
}

fn world_has(world: &World, piece: &str) -> bool {
    has_piece(&owned_items(world), food_points(world), piece)
}

/// Puts on better armour and the shield, one click at a time like a player.
#[derive(Debug, Default)]
pub struct PutOn {
    ticks: u32,
}

impl Skill for PutOn {
    fn name(&self) -> String {
        "put on gear".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        if self.ticks > 200 {
            return Status::Failed("the gear did not go on".to_owned());
        }
        if !crate::skills::equip(ctx) {
            return Status::Done;
        }
        Status::Running
    }
}

/// The piece being worked on.
#[derive(Debug)]
struct Working {
    piece: &'static str,
    goal: Box<dyn Goal>,
    since: Option<u64>,
}

/// Gets every piece of a [`Tier`] in order; a piece that fails twice or takes too long is
/// skipped for now. Done when all pieces are owned; failed (naming what is missing) when some
/// were skipped, so a later round tries them again.
#[derive(Debug)]
pub struct GearUp {
    /// What is gathered, in order, and how the goal is called (`stone`, `leather armour`).
    pieces: Vec<&'static str>,
    label: String,
    /// Ticks one piece may take before it is skipped for this round.
    piece_ticks: u64,
    working: Option<Working>,
    skipped: Vec<&'static str>,
    /// Why the last piece was skipped (named when the goal fails).
    why: Option<String>,
    failures: u32,
    /// Put on what is carried before the first piece.
    put_on: bool,
}

impl GearUp {
    pub fn new(tier: Tier) -> Self {
        Self::of(tier.pieces(), tier.name().to_owned())
    }

    fn of(pieces: Vec<&'static str>, label: String) -> Self {
        Self {
            pieces,
            label,
            piece_ticks: PIECE_TICKS,
            working: None,
            skipped: Vec::new(),
            why: None,
            failures: 0,
            put_on: true,
        }
    }

    pub fn from_spec(v: &Value) -> Result<Self, String> {
        let t = v.get("tier").and_then(Value::as_str).unwrap_or("iron");
        Tier::parse(t)
            .map(Self::new)
            .ok_or_else(|| format!("unknown tier {t} (stone, iron, diamond)"))
    }

    fn start(piece: &'static str, world: &World) -> Box<dyn Goal> {
        if piece == FOOD {
            return Box::new(GetFood::new(ENOUGH));
        }
        let want = if piece == "torch" { TORCHES } else { 1 };
        let item = soulbot_data::item(piece).unwrap_or(0);
        Box::new(Obtain::new(item, world.inventory.count(item).max(want)))
    }

    fn skip(&mut self, piece: &'static str, why: &str, ctx: &mut Ctx<'_>) {
        ctx.out
            .note(format!("gear: skipping {piece} for now: {why}"));
        self.skipped.push(piece);
        self.why = Some(format!("{piece}: {why}"));
        self.working = None;
        self.failures = 0;
    }
}

impl Goal for GearUp {
    fn name(&self) -> String {
        match &self.working {
            Some(w) => format!("gear up to {}: {} ({})", self.label, w.piece, w.goal.name()),
            None => format!("gear up to {}", self.label),
        }
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if std::mem::take(&mut self.put_on) {
            return Plan::Skill(Box::new(PutOn::default()));
        }
        for _ in 0..4 {
            if self.working.is_none() {
                let missing = self
                    .pieces
                    .iter()
                    .copied()
                    .find(|p| !self.skipped.contains(p) && !world_has(ctx.world, p));
                let Some(piece) = missing else {
                    return if self.skipped.is_empty() {
                        Plan::Done
                    } else {
                        let why = self
                            .why
                            .as_deref()
                            .map(|w| format!(" ({w})"))
                            .unwrap_or_default();
                        Plan::Failed(format!("could not get: {}{why}", self.skipped.join(", ")))
                    };
                };
                ctx.out.note(format!("gear: getting {piece}"));
                self.working = Some(Working {
                    piece,
                    goal: Self::start(piece, ctx.world),
                    since: None,
                });
            }
            let Some(w) = self.working.as_mut() else {
                continue;
            };
            let since = *w.since.get_or_insert(ctx.tick);
            let piece = w.piece;
            if ctx.tick > since + self.piece_ticks {
                self.skip(piece, "took too long", ctx);
                continue;
            }
            match w.goal.next(ctx) {
                Plan::Done => {
                    // Wear what is new before going on.
                    self.working = None;
                    self.failures = 0;
                    return Plan::Skill(Box::new(PutOn::default()));
                }
                Plan::Failed(why) => self.skip(piece, &why, ctx),
                other => return other,
            }
        }
        Plan::Wait
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if skill == "put on gear" {
            return;
        }
        if let Some(w) = self.working.as_mut() {
            w.goal.finished(skill, status);
        }
        if matches!(status, Status::Failed(_)) {
            self.failures += 1;
            if self.failures >= 8
                && let Some(w) = self.working.take()
            {
                // Too many failed steps for one piece: the next round tries it again.
                self.skipped.push(w.piece);
                self.why = Some(format!("{}: 8 failed steps", w.piece));
                self.failures = 0;
            }
        } else {
            self.failures = 0;
        }
    }

    fn keeps(&self, data: &GameData) -> Vec<u16> {
        let mut k: Vec<u16> = self
            .pieces
            .iter()
            .filter_map(|p| soulbot_data::item(p))
            .collect();
        if let Some(w) = &self.working {
            k.extend(w.goal.keeps(data));
        }
        k
    }

    fn progress(&self) -> Option<Value> {
        Some(json!({"tier": self.label, "working": self.working.as_ref().map(|w| w.piece)}))
    }
}

/// A full set of armour, chestplate first (it protects most), each piece worn once it is
/// there (`{pieces: n}`: the next `n` pieces not owned yet): `{material}` leather, iron or
/// diamond; by default iron once the bot can mine iron (a
/// stone pickaxe or better, or iron carried), leather before that.
#[derive(Debug)]
pub struct Armour {
    material: Option<&'static str>,
    /// Only this many of the pieces not owned yet (`{pieces}`).
    pieces: Option<usize>,
    inner: Option<GearUp>,
}

impl Armour {
    pub fn from_spec(v: &Value) -> Result<Self, String> {
        let material = match v.get("material").and_then(Value::as_str) {
            None => None,
            Some("leather") => Some("leather"),
            Some("iron") => Some("iron"),
            Some("diamond") => Some("diamond"),
            Some(m) => {
                return Err(format!(
                    "unknown armour material {m} (leather, iron, diamond)"
                ));
            }
        };
        Ok(Self {
            material,
            pieces: v
                .get("pieces")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok()),
            inner: None,
        })
    }

    fn gear(&mut self, world: &World) -> &mut GearUp {
        let material = self.material.unwrap_or_else(|| {
            let items = owned_items(world);
            let iron = ["stone_pickaxe", "iron_ingot", "raw_iron"]
                .iter()
                .any(|p| has_piece(&items, 0, p));
            if iron { "iron" } else { "leather" }
        });
        let limit = self.pieces;
        self.inner.get_or_insert_with(|| {
            let items = owned_items(world);
            let pieces = ["chestplate", "leggings", "helmet", "boots"]
                .iter()
                .filter_map(|p| soulbot_data::item(&format!("{material}_{p}")))
                .map(soulbot_data::item_name)
                .filter(|p| limit.is_none() || !has_piece(&items, 0, p))
                .take(limit.unwrap_or(4))
                .collect();
            // Eight leather is a herd of cows; eight iron a mine: a piece takes its time.
            GearUp {
                piece_ticks: ARMOUR_PIECE_TICKS,
                ..GearUp::of(pieces, format!("{material} armour"))
            }
        })
    }
}

impl Goal for Armour {
    fn name(&self) -> String {
        self.inner
            .as_ref()
            .map_or_else(|| "armour".to_owned(), GearUp::name)
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        self.gear(ctx.world).next(ctx)
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if let Some(g) = self.inner.as_mut() {
            g.finished(skill, status);
        }
    }

    fn keeps(&self, data: &GameData) -> Vec<u16> {
        self.inner.as_ref().map_or_else(Vec::new, |g| g.keeps(data))
    }
}
