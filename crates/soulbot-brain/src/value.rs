//! What items are worth to a bot: one keep ranking from Vanilla's data, used wherever the bot
//! gives items up (junk thrown away when the inventory is full, blocks to build with, items
//! put into a chest).
//!
//! Protected, never given up: the goal's items, tools, weapons, armour and other gear, safe
//! food, precious items (`#beacon_payment_items`) and what is made from them, and anything
//! rarer than common. The rest
//! ranks by rarity, whether it leads to gear (an ingredient of a tool, weapon or armour recipe,
//! directly or after one more craft or smelt), whether it is emergency food, its recipe depth
//! and how many recipes use it. A spare stack (the bot has a bigger one of the same item) is
//! worth less than the first.

use std::sync::OnceLock;

use soulbot_data::tables::item::{ITEMS, Rarity};
use soulbot_data::{GameData, Recipe, RecipeKind};
use soulbot_net::ItemStack;
use soulbot_world::{World, slot};

use crate::util;

/// The value of protected items.
pub const PROTECTED: u32 = u32::MAX;

/// Recipe depth counted at most.
const MAX_DEPTH: u32 = 9;

/// The per-item part of the ranking, computed once per process from the pinned data.
#[derive(Debug)]
struct Ranking {
    base: Vec<u32>,
    protected: Vec<bool>,
}

fn ranking(data: &GameData) -> &'static Ranking {
    static RANKING: OnceLock<Ranking> = OnceLock::new();
    RANKING.get_or_init(|| build(data))
}

/// Items a recipe consumes (every alternative of every slot).
fn ingredients(r: &Recipe) -> Vec<u16> {
    match &r.kind {
        RecipeKind::Crafting { cells, .. } => cells
            .iter()
            .flatten()
            .flat_map(|i| i.0.iter().copied())
            .collect(),
        RecipeKind::Cooking { input, .. } | RecipeKind::Stonecutting { input } => input.0.clone(),
    }
}

/// Tools, weapons, armour, shields and other things worn.
fn is_gear(item: u16) -> bool {
    let i = soulbot_data::ItemId(item).info();
    i.tool != u16::MAX || i.weapon.is_some() || i.equip_slot != 255 || i.blocks_attacks.is_some()
}

fn build(data: &GameData) -> Ranking {
    let n = ITEMS.len();
    let mut uses: Vec<Vec<u16>> = vec![Vec::new(); n];
    for r in &data.recipes {
        for i in ingredients(r) {
            if let Some(u) = uses.get_mut(usize::from(i)) {
                u.push(r.result);
            }
        }
    }
    for u in &mut uses {
        u.sort_unstable();
        u.dedup();
    }
    let depth = depths(data, n);
    let gear_ingredient = |i: usize| uses[i].iter().any(|&r| is_gear(r));
    let precious = data.item_tags.get("minecraft:beacon_payment_items");
    let mut base = Vec::with_capacity(n);
    let mut protected = Vec::with_capacity(n);
    for (i, info) in ITEMS.iter().enumerate() {
        let id = u16::try_from(i).unwrap_or(u16::MAX);
        let rarity = match info.rarity {
            Rarity::Common => 0,
            Rarity::Uncommon => 1,
            Rarity::Rare => 2,
            Rarity::Epic => 3,
        };
        let leads_to_gear = gear_ingredient(i)
            || uses[i]
                .iter()
                .any(|&r| uses.get(usize::from(r)).is_some() && gear_ingredient(usize::from(r)));
        let emergency = emergency_food(id).is_some();
        let uses_count = u32::try_from(uses[i].len()).unwrap_or(u32::MAX).min(99);
        base.push(
            rarity * 10_000
                + u32::from(leads_to_gear) * 1_000
                + u32::from(emergency) * 500
                + depth[i] * 100
                + uses_count,
        );
        let made_of_precious = data
            .recipes_for(id)
            .any(|r| ingredients(r).iter().any(|i| precious.contains(i)));
        protected.push(
            rarity > 0
                || is_gear(id)
                || util::safe_food_value(id) > 0
                || precious.contains(&id)
                || made_of_precious,
        );
    }
    Ranking { base, protected }
}

/// Crafting steps from things found in the world: 0 for items no recipe makes, else one
/// more than the deepest ingredient of the shallowest recipe.
fn depths(data: &GameData, n: usize) -> Vec<u32> {
    const UNKNOWN: u32 = u32::MAX;
    let mut depth: Vec<u32> = (0..n)
        .map(|i| {
            let id = u16::try_from(i).unwrap_or(u16::MAX);
            if data.recipes_for(id).next().is_some() {
                UNKNOWN
            } else {
                0
            }
        })
        .collect();
    for _ in 0..MAX_DEPTH {
        let mut changed = false;
        for r in &data.recipes {
            let slots: Vec<&soulbot_data::Ingredient> = match &r.kind {
                RecipeKind::Crafting { cells, .. } => cells.iter().flatten().collect(),
                RecipeKind::Cooking { input, .. } | RecipeKind::Stonecutting { input } => {
                    vec![input]
                }
            };
            let deepest = slots
                .iter()
                .map(|s| {
                    s.0.iter()
                        .map(|&i| depth.get(usize::from(i)).copied().unwrap_or(UNKNOWN))
                        .min()
                        .unwrap_or(0)
                })
                .max()
                .unwrap_or(0);
            if deepest == UNKNOWN {
                continue;
            }
            let d = (deepest + 1).min(MAX_DEPTH);
            if let Some(cur) = depth.get_mut(usize::from(r.result))
                && d < *cur
            {
                *cur = d;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // Only cycles lead to it (made only from what it makes): one step.
    depth
        .into_iter()
        .map(|d| if d == UNKNOWN { 1 } else { d })
        .collect()
}

/// Whether the bot never gives `item` up (`keep`: the goal's items).
pub fn protected(data: &GameData, keep: &[u16], item: u16) -> bool {
    keep.contains(&item)
        || ranking(data)
            .protected
            .get(usize::from(item))
            .copied()
            .unwrap_or(true)
}

/// What `item` is worth to keep; [`PROTECTED`] for protected items.
pub fn item_value(data: &GameData, keep: &[u16], item: u16) -> u32 {
    if protected(data, keep, item) {
        return PROTECTED;
    }
    ranking(data)
        .base
        .get(usize::from(item))
        .copied()
        .unwrap_or(PROTECTED)
}

/// What the stack in `slot` is worth: a spare stack (another stack of the item is bigger, or
/// as big and earlier) a quarter of the item's value.
pub fn stack_value(data: &GameData, world: &World, keep: &[u16], s: usize) -> u32 {
    let inv = &world.inventory;
    let stack = inv.get(s);
    let value = item_value(data, keep, stack.item);
    if value == PROTECTED {
        return value;
    }
    let spare = inv.storage_slots().any(|o| {
        let other = inv.get(o);
        o != s
            && other.item == stack.item
            && (other.count > stack.count || (other.count == stack.count && o < s))
    });
    if spare { value / 4 } else { value }
}

/// The cheapest stack the bot may throw away (main inventory and hotbar) and its value.
pub fn cheapest_junk(data: &GameData, world: &World, keep: &[u16]) -> Option<(usize, u32)> {
    let inv = &world.inventory;
    (slot::MAIN..slot::OFFHAND)
        .filter(|&s| !inv.get(s).is_empty())
        .map(|s| (s, stack_value(data, world, keep, s)))
        .filter(|&(_, v)| v != PROTECTED)
        .min_by_key(|&(s, v)| (v, s))
}

/// Whether picking `stack` up is worth it with the inventory as it is: it fits (a free slot
/// or a stack of the same item with room), or it is worth more than the cheapest junk, which
/// then makes room.
pub fn worth_picking_up(data: &GameData, world: &World, keep: &[u16], stack: &ItemStack) -> bool {
    if fits(world, stack) {
        return true;
    }
    let value = item_value(data, keep, stack.item);
    cheapest_junk(data, world, keep).is_some_and(|(_, junk)| value > junk)
}

/// Whether `stack` goes into the inventory as it is.
pub fn fits(world: &World, stack: &ItemStack) -> bool {
    let inv = &world.inventory;
    let max = i32::from(soulbot_data::ItemId(stack.item).info().max_stack_size);
    inv.free_slots() > 0
        || inv.storage_slots().any(|s| {
            let st = inv.get(s);
            st.item == stack.item && st.count < max && st.patch == stack.patch
        })
}

/// Food with harmful effects a player still eats when nothing else is left: its nutrition and
/// whether it poisons. Only food whose effects are hunger or poison (rotten flesh, raw
/// chicken, spider eyes, poisonous potatoes); never one with other effects (pufferfish,
/// suspicious stew, chorus fruit, golden apples).
pub fn emergency_food(item: u16) -> Option<(i32, bool)> {
    use soulbot_data::tables::item::ConsumeEffectInfo;
    let info = soulbot_data::ItemId(item).info();
    let food = info.food?;
    let effects = info.consumable?.on_consume_effects;
    if effects.is_empty() || food.nutrition <= 0 {
        return None;
    }
    let mut poison = false;
    for e in effects {
        let ConsumeEffectInfo::ApplyEffects { effects, .. } = e else {
            return None;
        };
        for x in *effects {
            match x.id {
                "minecraft:hunger" => {}
                "minecraft:poison" => poison = true,
                _ => return None,
            }
        }
    }
    Some((food.nutrition, poison))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn junk_first_gear_and_food_protected() {
        let data = GameData::load().unwrap();
        let id = |n: &str| soulbot_data::item(n).unwrap();
        let v = |n: &str| item_value(&data, &[], id(n));
        assert!(v("dirt") < v("rotten_flesh"));
        assert!(v("rotten_flesh") < v("cobblestone"));
        assert!(v("cobblestone") < v("iron_ingot"));
        assert!(v("wheat_seeds") < v("oak_log"));
        for kept in [
            "diamond",
            "iron_sword",
            "bread",
            "iron_helmet",
            "shield",
            "golden_apple",
        ] {
            assert_eq!(v(kept), PROTECTED, "{kept}");
        }
        assert_eq!(item_value(&data, &[id("dirt")], id("dirt")), PROTECTED);
        assert_eq!(emergency_food(id("rotten_flesh")), Some((4, false)));
        assert_eq!(emergency_food(id("spider_eye")), Some((2, true)));
        assert_eq!(emergency_food(id("pufferfish")), None);
        assert_eq!(emergency_food(id("bread")), None);
    }
}
