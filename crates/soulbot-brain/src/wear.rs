//! Tool wear like a careful player: the cheapest tool that does the job, never a precious tool
//! on a block a cheaper one handles, a precious (diamond, netherite, enchanted, rare) item is
//! put aside before it breaks so it can be repaired, worn copies are combined, a spare is made
//! before the current tool runs out.

use soulbot_data::tables::item::Rarity;
use soulbot_data::{BlockState, GameData, break_ticks, is_correct_tool};
use soulbot_net::ItemStack;
use soulbot_world::durability::enchantment_ids;
use soulbot_world::{Durability, World, slot};

use crate::{Ctx, Skill};

/// Tool tiers from cheap to precious (item name prefixes).
pub const TIERS: &[&str] = &[
    "wooden_",
    "stone_",
    "copper_",
    "iron_",
    "golden_",
    "diamond_",
    "netherite_",
];
/// The first precious tier (`diamond_`).
pub const PRECIOUS_TIER: usize = 5;
/// What one durability point of a tier costs, in ticks of digging a player would rather
/// spend than use it up (cheap tools wear freely, diamond and netherite are kept for the
/// blocks that need them).
const POINT_COST: [u32; 7] = [1, 2, 3, 6, 4, 30, 60];
/// Point cost of damageable items outside the tiers (shears, shields, …).
const OTHER_POINT_COST: u32 = 2;
/// A spare tool is made when the uses left drop below what the job needs and below this.
pub const SPARE_LEAD: u32 = 16;

/// The tier of an item (`TIERS.len()` for items outside the tiers).
pub fn tier(item: u16) -> usize {
    let name = soulbot_data::item_name(item);
    TIERS
        .iter()
        .position(|t| name.starts_with(t))
        .unwrap_or(TIERS.len())
}

pub fn enchanted(stack: &ItemStack) -> bool {
    !enchantment_ids(stack).is_empty()
}

/// The level of enchantment `name` (`mending`) on `stack`, 0 without it.
pub fn enchantment(world: &World, stack: &ItemStack, name: &str) -> i32 {
    world
        .enchantments(stack)
        .into_iter()
        .find(|(n, _)| n == name)
        .map_or(0, |(_, l)| l)
}

/// Items worth repairing rather than wearing out: diamond and netherite gear, enchanted
/// items and items rarer than common.
pub fn precious(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && (tier(stack.item) >= PRECIOUS_TIER && tier(stack.item) < TIERS.len()
            || enchanted(stack)
            || !matches!(
                soulbot_data::ItemId(stack.item).info().rarity,
                Rarity::Common
            ))
}

/// Durability points a precious item keeps back for its repair (0 for other items: they are
/// used until they break, with a spare at hand).
pub fn reserve(stack: &ItemStack) -> u32 {
    match Durability::of(stack) {
        Some(d) if precious(stack) && !d.unbreakable => (d.max / 25).max(8),
        _ => 0,
    }
}

/// Whether the bot may use `stack` for work: anything without durability, unbreakable items,
/// and damageable items above their reserve.
pub fn usable(stack: &ItemStack) -> bool {
    match Durability::of(stack) {
        None => true,
        Some(d) => d.unbreakable || d.remaining() > reserve(stack),
    }
}

/// Uses of `stack` left before it breaks or reaches its reserve, at `per_use` points each
/// (`u32::MAX` when it does not wear). Unbreaking stretches the uses (on average).
pub fn uses_left(world: &World, stack: &ItemStack, per_use: u32) -> u32 {
    let Some(d) = Durability::of(stack) else {
        return u32::MAX;
    };
    if d.unbreakable {
        return u32::MAX;
    }
    let points = d.remaining().saturating_sub(reserve(stack));
    let unbreaking = u32::try_from(enchantment(world, stack, "unbreaking")).unwrap_or(0);
    (points / per_use.max(1)).saturating_mul(unbreaking + 1)
}

/// What one use of `stack` costs in ticks (0 for items that do not wear).
pub fn use_cost(stack: &ItemStack) -> u32 {
    match Durability::of(stack) {
        None => 0,
        Some(d) if d.unbreakable => 0,
        Some(_) => {
            let base = POINT_COST
                .get(tier(stack.item))
                .copied()
                .unwrap_or(OTHER_POINT_COST);
            if enchanted(stack) {
                base * 2 + 10
            } else {
                base
            }
        }
    }
}

/// Durability points breaking `state` with `item` uses (`Tool.damagePerBlock` for blocks
/// that are not broken instantly).
fn wear_per_block(item: u16, state: BlockState) -> u32 {
    if state.misc().destroy_speed <= 0.0 {
        return 0;
    }
    soulbot_data::ItemId(item)
        .tool()
        .map_or(0, |t| t.damage_per_block)
}

/// Ranks a tool choice: wrong for drops, ticks plus wear, a tool at all, uses left, slot.
type ToolKey = (bool, u32, bool, u32, usize);

/// Storage slots a tool can be held from (hotbar, then main; not the offhand).
fn tool_slots(world: &World) -> impl Iterator<Item = usize> + '_ {
    world
        .inventory
        .storage_slots()
        .filter(|&s| s != slot::OFFHAND)
        .filter(|&s| {
            let st = world.inventory.get(s);
            !st.is_empty() && soulbot_data::ItemId(st.item).tool().is_some() && usable(st)
        })
}

/// The tool to break `state` with: a slot, `None` for the bare hand. Tools that make the
/// block drop come first; among them the cheapest by digging time plus wear (a stone
/// pickaxe on stone rather than a diamond one, the hand on dirt rather than a pickaxe).
/// Precious tools at their reserve are never chosen; of equal tools the most worn is used
/// up first.
pub fn best_tool_slot(world: &World, data: &GameData, state: BlockState) -> Option<usize> {
    let mut best: Option<(ToolKey, Option<usize>)> = break_ticks(data, 0, state)
        .map(|t| ((!is_correct_tool(data, 0, state), t, false, 0, 0), None));
    for s in tool_slots(world) {
        let st = world.inventory.get(s);
        let Some(ticks) = break_ticks(data, st.item, state) else {
            continue;
        };
        let wrong = !is_correct_tool(data, st.item, state);
        let cost = ticks.saturating_add(use_cost(st) * wear_per_block(st.item, state));
        let left = Durability::of(st).map_or(u32::MAX, |d| d.remaining());
        let key = (wrong, cost, true, left, s);
        if best.as_ref().is_none_or(|(k, _)| key < *k) {
            best = Some((key, Some(s)));
        }
    }
    best.and_then(|(_, s)| s)
}

/// Uses left of all usable tools that make `state` drop.
pub fn uses_left_for(world: &World, data: &GameData, state: BlockState) -> u32 {
    tool_slots(world)
        .map(|s| world.inventory.get(s))
        .filter(|st| is_correct_tool(data, st.item, state))
        .map(|st| uses_left(world, st, wear_per_block(st.item, state).max(1)))
        .fold(0u32, u32::saturating_add)
}

/// How many of `item` the bot can use (precious items at their reserve do not count).
pub fn usable_count(world: &World, item: u16) -> u32 {
    let inv = &world.inventory;
    inv.storage_slots()
        .map(|s| inv.get(s))
        .filter(|s| s.item == item && !s.is_empty() && usable(s))
        .map(|s| u32::try_from(s.count).unwrap_or(0))
        .sum()
}

/// What to do for the bot's gear now, before the goal's next step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upkeep {
    /// Take off worn armour at its reserve (inventory slot).
    TakeOff(usize),
    /// Repair the item in this slot at a nearby anvil with a material the bot carries.
    Anvil(usize),
    /// Combine two worn unenchanted copies in the crafting grid (their slots).
    Combine(usize, usize),
    /// Hold a mending item at its reserve in the offhand so experience repairs it.
    Mend(usize),
}

/// Whether a worn armour piece is at its reserve.
fn armour_to_take_off(world: &World) -> Option<usize> {
    let inv = &world.inventory;
    (slot::ARMOR..slot::ARMOR + 4)
        .find(|&s| !inv.get(s).is_empty() && !usable(inv.get(s)))
        .filter(|_| inv.empty_slot().is_some())
}

/// A precious item worth an anvil repair now: at its reserve or a quarter worn, with a
/// repair material in the inventory and an anvil nearby.
fn anvil_job(world: &World, data: &GameData, anvil_near: bool) -> Option<usize> {
    if !anvil_near || world.player.xp_level < 1 {
        return None;
    }
    let inv = &world.inventory;
    inv.storage_slots()
        .filter(|&s| s != slot::OFFHAND)
        .find(|&s| {
            let st = inv.get(s);
            let Some(d) = Durability::of(st) else {
                return false;
            };
            precious(st)
                && !d.unbreakable
                && (d.damage >= d.max / 4 || !usable(st))
                && soulbot_data::repair_materials(data, st.item)
                    .iter()
                    .any(|&m| inv.count(m) > 0)
        })
}

/// Two worn, unenchanted copies of one item whose uses together fit into one (nothing is
/// wasted by combining them): the most worn pair.
fn combine_job(world: &World) -> Option<(usize, usize)> {
    let inv = &world.inventory;
    let worn: Vec<(usize, u16, Durability)> = inv
        .storage_slots()
        .filter(|&s| s != slot::OFFHAND)
        .filter_map(|s| {
            let st = inv.get(s);
            let d = Durability::of(st)?;
            (d.damaged() && st.count == 1 && !enchanted(st)).then_some((s, st.item, d))
        })
        .collect();
    let mut best: Option<(u32, usize, usize)> = None;
    for (i, a) in worn.iter().enumerate() {
        for b in worn.iter().skip(i + 1).filter(|b| b.1 == a.1) {
            let sum = a.2.remaining() + b.2.remaining() + a.2.max / 20;
            if sum <= a.2.max && best.is_none_or(|(s, _, _)| sum < s) {
                best = Some((sum, a.0, b.0));
            }
        }
    }
    best.map(|(_, a, b)| (a, b))
}

/// A mending item at its reserve that the offhand could hold (it must be empty).
fn mend_job(world: &World) -> Option<usize> {
    let inv = &world.inventory;
    if !inv.offhand().is_empty() {
        return None;
    }
    inv.storage_slots()
        .filter(|&s| s != slot::OFFHAND)
        .find(|&s| {
            let st = inv.get(s);
            !usable(st) && enchantment(world, st, "mending") > 0
        })
}

/// The most useful upkeep now, if any (`anvil_near`: an anvil is within reach of a walk).
pub fn upkeep(world: &World, data: &GameData, anvil_near: bool) -> Option<Upkeep> {
    if world.menu.is_some() {
        return None;
    }
    if let Some(s) = armour_to_take_off(world) {
        return Some(Upkeep::TakeOff(s));
    }
    if let Some(s) = anvil_job(world, data, anvil_near) {
        return Some(Upkeep::Anvil(s));
    }
    if let Some((a, b)) = combine_job(world) {
        return Some(Upkeep::Combine(a, b));
    }
    mend_job(world).map(Upkeep::Mend)
}

/// Anvils a bot looks for, and how far.
const ANVILS: [&str; 3] = ["anvil", "chipped_anvil", "damaged_anvil"];
const ANVIL_RADIUS: i32 = 24;

/// The nearest anvil block's name, if one is near.
fn anvil_near(world: &World) -> Option<&'static str> {
    let ids: Vec<u16> = ANVILS
        .iter()
        .filter_map(|n| soulbot_data::block(n))
        .collect();
    let pos = *world
        .find_blocks(world.feet(), ANVIL_RADIUS, 1, |s| {
            ids.contains(&s.block().0)
        })
        .first()?;
    let state = soulbot_world::BlockView::state(world, pos)?;
    Some(soulbot_data::block_name(state.block().0))
}

/// The upkeep step to run now ([`upkeep`]) as a skill.
pub fn upkeep_skill(ctx: &Ctx<'_>) -> Option<Box<dyn Skill>> {
    use crate::skills::{AnvilRepair, Combine, MendInOffhand, TakeOff};
    let w = ctx.world;
    // Only search for an anvil when there is something to repair at one.
    let anvil = anvil_job(w, ctx.data, true).and_then(|_| anvil_near(w));
    let job = upkeep(w, ctx.data, anvil.is_some());
    // Better armour or a shield picked up or made on the way is put on at once, whatever
    // the goal (worn-out armour comes off first).
    if !matches!(job, Some(Upkeep::TakeOff(_))) && crate::skills::wants_equip(w) {
        return Some(Box::new(crate::career::PutOn::default()));
    }
    Some(match job? {
        Upkeep::TakeOff(s) => Box::new(TakeOff::new(s)),
        Upkeep::Anvil(s) => Box::new(AnvilRepair::new(
            w.inventory.get(s).item,
            s,
            anvil.unwrap_or("anvil"),
        )),
        Upkeep::Combine(a, _) => Box::new(Combine::new(w.inventory.get(a).item)),
        Upkeep::Mend(s) => Box::new(MendInOffhand::new(w.inventory.get(s).item, s)),
    })
}

/// Watches the main hand: true when the tool in it just broke (it was about to, and the
/// selected slot is empty now), so the running step is planned again.
#[derive(Debug, Default)]
pub struct HandWatch {
    last: Option<(u8, u32)>,
}

impl HandWatch {
    pub fn broke(&mut self, world: &World) -> bool {
        let inv = &world.inventory;
        let hand = inv.main_hand();
        let broke = self
            .last
            .is_some_and(|(sel, left)| left <= 2 && sel == inv.selected && hand.is_empty());
        self.last = Durability::of(hand)
            .filter(|d| !d.unbreakable)
            .map(|d| (inv.selected, d.remaining()));
        broke
    }
}

#[cfg(test)]
mod tests;
