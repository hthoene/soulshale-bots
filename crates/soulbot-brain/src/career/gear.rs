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
/// Ticks one armour piece of the `armour` goal may take (time is left for the other
/// material).
const ARMOUR_PIECE_TICKS: u64 = 24_000;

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
    fn expects_progress(&self) -> bool {
        true
    }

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
/// there (`{pieces: n}`: the next `n` pieces not owned yet, the ones the carried material
/// makes first, else the cheapest): `{material}` leather, iron or diamond; by default the
/// material at hand: leather carried or cows in sight, else iron (from a pickaxe on up),
/// and the other one when the first does not work out.
#[derive(Debug)]
pub struct Armour {
    material: Option<&'static str>,
    /// Only this many of the pieces not owned yet (`{pieces}`).
    pieces: Option<usize>,
    inner: Option<GearUp>,
    /// Materials tried already (a set that failed falls back to the next one).
    tried: Vec<&'static str>,
    /// A weapon first when the bot has none (hunting for leather, the nights on the way),
    /// until that is settled.
    weapon: Option<GearUp>,
    armed: bool,
}

/// The armour pieces, best protection first.
const ARMOUR_PIECES: [&str; 4] = ["chestplate", "leggings", "helmet", "boots"];

/// The item an armour material is made of.
fn material_item(material: &str) -> &'static str {
    match material {
        "leather" => "leather",
        "diamond" => "diamond",
        _ => "iron_ingot",
    }
}

/// How many of the material a piece takes (from its recipe).
fn piece_cost(data: &GameData, piece: u16) -> u32 {
    data.recipes_for(piece).next().map_or(u32::MAX, |r| {
        r.ingredient_counts().iter().map(|(_, n)| n).sum()
    })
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
            tried: Vec::new(),
            weapon: None,
            armed: false,
        })
    }

    /// The material to use: what is carried (enough for a piece), leather with animals that
    /// drop it in sight, iron with a pickaxe that mines it; one not tried yet.
    fn choose_material(&self, ctx: &Ctx<'_>) -> Option<&'static str> {
        if let Some(m) = self.material {
            return (!self.tried.contains(&m)).then_some(m);
        }
        let items = owned_items(ctx.world);
        let iron = count_of(&items, "iron_ingot") + count_of(&items, "raw_iron");
        let leather = count_of(&items, "leather");
        let animals = soulbot_data::item("leather").is_some_and(|l| {
            let kinds: Vec<u16> = ctx.data.entities_dropping(l).collect();
            !ctx.world
                .nearby_entities(32.0, |e| {
                    kinds.contains(&e.kind) && !crate::skills::avoided_mob(ctx, e.id)
                })
                .is_empty()
        });
        // Cows in sight are the quicker way; without them, stone and iron are everywhere.
        let order = if leather >= 4 || (animals && iron < 4) {
            ["leather", "iron"]
        } else {
            ["iron", "leather"]
        };
        order.into_iter().find(|m| !self.tried.contains(m))
    }

    /// The pieces of `material` to get, in order.
    fn pieces_of(&self, ctx: &Ctx<'_>, material: &str) -> Vec<&'static str> {
        let items = owned_items(ctx.world);
        let mut pieces: Vec<(&'static str, u32)> = ARMOUR_PIECES
            .iter()
            .filter_map(|p| soulbot_data::item(&format!("{material}_{p}")))
            .map(|i| (soulbot_data::item_name(i), piece_cost(ctx.data, i)))
            .filter(|(p, _)| self.pieces.is_none() || !has_piece(&items, 0, p))
            .collect();
        if self.pieces.is_some() {
            // A few pieces: what the carried material makes (the best of those), else the
            // cheapest first, so the goal is met soon.
            let have = count_of(&items, material_item(material));
            pieces.sort_by_key(|&(_, cost)| {
                if cost <= have {
                    (0, u32::MAX - cost)
                } else {
                    (1, cost)
                }
            });
        }
        pieces
            .into_iter()
            .map(|(p, _)| p)
            .take(self.pieces.unwrap_or(4))
            .collect()
    }

    fn gear(&mut self, ctx: &Ctx<'_>) -> Option<&mut GearUp> {
        if self.inner.is_none() {
            let material = self.choose_material(ctx)?;
            self.tried.push(material);
            let pieces = self.pieces_of(ctx, material);
            // Eight leather is a herd of cows; eight iron a mine: a piece takes its time.
            self.inner = Some(GearUp {
                piece_ticks: ARMOUR_PIECE_TICKS,
                ..GearUp::of(pieces, format!("{material} armour"))
            });
        }
        self.inner.as_mut()
    }
}

impl Goal for Armour {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        self.inner
            .as_ref()
            .map_or_else(|| "armour".to_owned(), GearUp::name)
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if !self.armed {
            let items = owned_items(ctx.world);
            self.armed = ["wooden_sword", "wooden_axe"]
                .iter()
                .any(|p| has_piece(&items, 0, p));
            if !self.armed {
                let piece = if has_piece(&items, 0, "stone_pickaxe") {
                    "stone_sword"
                } else {
                    "wooden_sword"
                };
                let g = self
                    .weapon
                    .get_or_insert_with(|| GearUp::of(vec![piece], "a weapon".to_owned()));
                match g.next(ctx) {
                    Plan::Done | Plan::Failed(_) => {
                        self.armed = true;
                        self.weapon = None;
                    }
                    other => return other,
                }
            }
        }
        let Some(gear) = self.gear(ctx) else {
            return Plan::Failed("no armour material left to try".to_owned());
        };
        match gear.next(ctx) {
            Plan::Failed(why) if self.material.is_none() && self.tried.len() < 2 => {
                // The material did not work out here: the other one.
                ctx.out
                    .note(format!("armour: {why}; trying another material"));
                self.inner = None;
                Plan::Wait
            }
            other => other,
        }
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if let Some(g) = self.weapon.as_mut() {
            g.finished(skill, status);
        } else if let Some(g) = self.inner.as_mut() {
            g.finished(skill, status);
        }
    }

    fn keeps(&self, data: &GameData) -> Vec<u16> {
        self.inner.as_ref().map_or_else(Vec::new, |g| g.keeps(data))
    }
}
