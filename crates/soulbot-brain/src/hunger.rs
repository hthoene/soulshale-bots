//! Food like a skilled player gets it: the best food that what the bot has and sees leads to
//! (craft or cook what it carries, harvest crops and berries in sight, hunt animals in sight,
//! fish), else it explores for food. Safe food only: food with harmful effects (rotten flesh,
//! raw chicken, spider eyes, …) is never chosen. Precious food (golden apples and anything
//! made from precious metals or gems) is never made.
//!
//! The [`GetFood`] goal serves the `food` goal type and the bot's hunger: a hungry bot that
//! carries nothing to eat gets food first and then goes back to its goal.

use soulbot_data::GameData;

use crate::planner::{self, Next};
use crate::skills::Explore;
use crate::util;
use crate::{Ctx, Goal, Plan, Status};

/// At or below this food level a bot without food gets some first.
pub const HUNGRY: i32 = 6;
/// Food points a hungry bot gets before it goes back to its goal.
pub const ENOUGH: u32 = 12;
/// Ticks before a food that could not be reached is tried again.
const RETRY_TICKS: u64 = 600;

/// Food points (nutrition) of the safe food in the inventory.
pub fn food_points(ctx: &Ctx<'_>) -> u32 {
    let inv = &ctx.world.inventory;
    inv.storage_slots()
        .map(|s| inv.get(s))
        .filter(|s| !s.is_empty())
        .map(|s| {
            u32::try_from(util::safe_food_value(s.item)).unwrap_or(0)
                * u32::try_from(s.count).unwrap_or(0)
        })
        .sum()
}

/// At or below this health a bot that cannot heal (natural regeneration needs a food level of
/// [`HEALS`]) gets food first: walking around on a heart for an hour is what no player does.
pub const HURT: f32 = 10.0;
/// The food level natural regeneration needs.
pub const HEALS: i32 = 18;

/// Hungry (or hurt without healing) and nothing safe to eat in the inventory.
pub fn needs_food(ctx: &Ctx<'_>) -> bool {
    let p = &ctx.world.player;
    let hurt = p.health <= HURT && p.food < HEALS;
    !p.dead && p.game_mode % 2 == 0 && (p.food <= HUNGRY || hurt) && food_points(ctx) == 0
}

/// Below this many food points carried a bot tops its reserve up by day, before hunger
/// stops its natural regeneration (one cooked steak is 8).
pub const RESERVE_LOW: u32 = 8;
/// The food points a bot keeps in reserve: three or four cooked meals.
pub const RESERVE: u32 = 24;
/// Ticks a reserve run may take before the bot goes back to its work (two minutes).
const RESERVE_TICKS: u64 = 2400;

/// Daylight, alive, in survival, not swimming, and the food carried runs low: time to get more before
/// it is needed (hunger in the night, or at a food bar below 18 that stops the healing).
pub fn wants_reserve(ctx: &Ctx<'_>) -> bool {
    let p = &ctx.world.player;
    !p.dead
        && p.game_mode % 2 == 0
        && !ctx.body.in_water
        && !crate::night::dark_hours(ctx.world)
        && food_points(ctx) < RESERVE_LOW
}

/// What raw food carried in the inventory cooks into: the better safe food of a cooking
/// recipe that takes it.
pub fn cooked_form(data: &GameData, item: u16) -> Option<u16> {
    let raw = util::safe_food_value(item);
    data.recipes
        .iter()
        .filter(|r| match &r.kind {
            soulbot_data::RecipeKind::Cooking { input, .. } => input.0.contains(&item),
            _ => false,
        })
        .map(|r| r.result)
        .find(|&r| util::safe_food_value(r) > raw)
}

/// Safe, everyday foods, best first (nutrition plus saturation).
fn candidates(data: &GameData) -> Vec<u16> {
    let precious = data.item_tags.get("minecraft:beacon_payment_items");
    let made_of_precious = |item: u16| {
        data.recipes_for(item).any(|r| {
            r.ingredient_counts().iter().any(|(ing, _)| {
                ing.0.iter().any(|&i| {
                    precious.contains(&i)
                        || data.recipes_for(i).any(|r2| {
                            r2.ingredient_counts()
                                .iter()
                                .any(|(g, _)| g.0.iter().any(|j| precious.contains(j)))
                        })
                })
            })
        })
    };
    let mut foods: Vec<(i64, u16)> = soulbot_data::tables::item::ITEMS
        .iter()
        .enumerate()
        .filter_map(|(i, info)| {
            let id = u16::try_from(i).ok()?;
            let food = info.food?;
            let common = matches!(info.rarity, soulbot_data::tables::item::Rarity::Common);
            (common && util::safe_food_value(id) > 0 && !made_of_precious(id)).then(|| {
                #[allow(clippy::cast_possible_truncation, reason = "small food values")]
                let score = i64::from(food.nutrition) * 10 + (food.saturation * 10.0) as i64;
                (-score, id)
            })
        })
        .collect();
    foods.sort_unstable();
    foods.into_iter().map(|(_, id)| id).collect()
}

/// Food that only drops now and then from blocks (apples from leaves): breaking hundreds of
/// leaves is no way to feed oneself; animals, crops and bushes are.
fn chance_only(data: &GameData, item: u16) -> bool {
    let mut blocks = data.blocks_dropping(item).peekable();
    blocks.peek().is_some()
        && data.recipes_for(item).next().is_none()
        && !blocks.any(|b| {
            data.block_drops(b)
                .iter()
                .any(|d| d.item == item && d.certain)
        })
}

/// Gets safe food until the inventory holds `points` food points.
#[derive(Debug)]
pub struct GetFood {
    points: u32,
    foods: Option<Vec<u16>>,
    /// Foods nothing in sight leads to, and when to try them again.
    unreachable: Vec<(u16, u64)>,
    /// Steps that failed in a row.
    in_row: u32,
    /// A reserve run (see [`GetFood::reserve`]): cooks what it carries raw, and ends after
    /// [`RESERVE_TICKS`] whatever it got.
    reserve: bool,
    started: Option<u64>,
}

impl GetFood {
    pub fn new(points: u32) -> Self {
        Self {
            points: points.max(1),
            foods: None,
            unreachable: Vec::new(),
            in_row: 0,
            reserve: false,
            started: None,
        }
    }

    /// Tops the food carried up to [`RESERVE`] points, raw meat and fish cooked first.
    pub fn reserve() -> Self {
        Self {
            reserve: true,
            ..Self::new(RESERVE)
        }
    }

    /// A step that cooks raw food the bot carries (a furnace nearby, or one it makes), if
    /// there is one.
    fn cook(&mut self, ctx: &Ctx<'_>) -> Option<Box<dyn crate::Skill>> {
        let inv = &ctx.world.inventory;
        let raw: Vec<u16> = inv
            .storage_slots()
            .map(|s| inv.get(s).item)
            .filter(|&i| i != 0 && util::safe_food_value(i) > 0)
            .collect();
        for item in raw {
            let Some(cooked) = cooked_form(ctx.data, item) else {
                continue;
            };
            if self.unreachable.iter().any(|(i, _)| *i == cooked) {
                continue;
            }
            let count = inv.count(cooked) + inv.count(item);
            match planner::probe(ctx, cooked, count) {
                Next::Do(step) => return Some(step),
                Next::Have => {}
                Next::Impossible(_) => self.unreachable.push((cooked, ctx.tick + RETRY_TICKS)),
            }
        }
        None
    }
}

impl Goal for GetFood {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        if self.reserve {
            format!("food reserve ({} points)", self.points)
        } else {
            format!("get food ({} points)", self.points)
        }
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        let started = *self.started.get_or_insert(ctx.tick);
        if self.reserve {
            if ctx.tick > started + RESERVE_TICKS {
                return Plan::Done;
            }
            self.unreachable.retain(|(_, until)| ctx.tick < *until);
            if let Some(step) = self.cook(ctx) {
                ctx.out.note(format!("food reserve: {}", step.name()));
                return Plan::Skill(step);
            }
        }
        let have = food_points(ctx);
        if have >= self.points {
            return Plan::Done;
        }
        if self.in_row >= crate::goals::FAILED_IN_ROW {
            // Nothing around here works out (out of reach, under water): another place.
            ctx.out.note(format!(
                "food: moving on after {} failed steps",
                self.in_row
            ));
            self.in_row = 0;
            return Plan::Skill(Box::new(Explore::surface(16, 1)));
        }
        let foods = self.foods.get_or_insert_with(|| candidates(ctx.data));
        self.unreachable.retain(|(_, until)| ctx.tick < *until);
        for &item in foods.iter() {
            if self.unreachable.iter().any(|(i, _)| *i == item) || chance_only(ctx.data, item) {
                continue;
            }
            let nutrition = u32::try_from(util::safe_food_value(item))
                .unwrap_or(1)
                .max(1);
            let more = (self.points - have).div_ceil(nutrition);
            let count = ctx.world.inventory.count(item) + more;
            match planner::probe(ctx, item, count) {
                Next::Do(step) => {
                    ctx.out.note(format!(
                        "food: {} via {}",
                        soulbot_data::item_name(item),
                        step.name()
                    ));
                    return Plan::Skill(step);
                }
                Next::Have => return Plan::Done,
                Next::Impossible(_) => self.unreachable.push((item, ctx.tick + RETRY_TICKS)),
            }
        }
        // Nothing in sight leads to food: look around for animals, crops and bushes.
        Plan::Skill(Box::new(Explore::surface(48, 1)))
    }

    fn finished(&mut self, _skill: &str, status: &Status) {
        if matches!(status, Status::Failed(_)) {
            self.in_row += 1;
        } else {
            self.in_row = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everyday_safe_food_only() {
        let data = GameData::load().unwrap();
        let foods = candidates(&data);
        let has = |n: &str| soulbot_data::item(n).is_some_and(|i| foods.contains(&i));
        for good in [
            "cooked_beef",
            "bread",
            "baked_potato",
            "apple",
            "carrot",
            "cooked_cod",
        ] {
            assert!(has(good), "{good}");
        }
        for bad in [
            "rotten_flesh",
            "spider_eye",
            "chicken",
            "golden_apple",
            "enchanted_golden_apple",
            "golden_carrot",
        ] {
            assert!(!has(bad), "{bad}");
        }
        let pos = |n: &str| foods.iter().position(|&i| Some(i) == soulbot_data::item(n));
        assert!(pos("cooked_beef") < pos("bread"));
        assert!(pos("bread") < pos("apple"));
    }
}
