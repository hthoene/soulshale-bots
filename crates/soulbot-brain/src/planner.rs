//! The planner: what to do next to have `count` of an item, from recipes, loot tables and
//! what the bot carries and sees. It is reactive: it returns only the first step; after that
//! step the world is different and the planner is asked again.
//!
//! Order of preference: craft or smelt with what is in the inventory, mine a known natural
//! source, craft or smelt after obtaining the ingredients, hunt an animal that drops it, and
//! last explore (on the surface, or underground for ores).

use soulbot_data::{BlockState, Ingredient, RecipeKind, burn_ticks, is_correct_tool};
use soulbot_net::BlockPos;

use crate::skills::{Craft, Explore, Fight, MineBlock, Smelt};
use crate::{Ctx, Skill};

/// Deepest chain of sub-goals.
const MAX_DEPTH: usize = 14;
/// How far the bot looks for blocks.
const SEARCH_RADIUS: i32 = 48;
/// The lowest height the bot strip-mines at in the Nether: a few blocks over its lava sea.
const NETHER_SAFE_Y: i32 = 36;

/// The planner's answer.
#[derive(Debug)]
pub enum Next {
    Have,
    Do(Box<dyn Skill>),
    Impossible(String),
}

/// One planning run.
#[derive(Debug)]
pub struct Planner<'c, 'a> {
    ctx: &'c Ctx<'a>,
    explore: bool,
    visiting: Vec<u16>,
}

/// The first step towards having `count` of `item`.
pub fn next_step(ctx: &Ctx<'_>, item: u16, count: u32) -> Next {
    let mut p = Planner {
        ctx,
        explore: false,
        visiting: Vec::new(),
    };
    match p.obtain(item, count, 0) {
        Next::Impossible(_) => {
            p.explore = true;
            p.visiting.clear();
            p.obtain(item, count, 0)
        }
        other => other,
    }
}

/// The first step towards `count` of `item` with what is known around the bot now, without
/// exploring (`Impossible` when nothing in sight leads there).
pub fn probe(ctx: &Ctx<'_>, item: u16, count: u32) -> Next {
    let mut p = Planner {
        ctx,
        explore: false,
        visiting: Vec::new(),
    };
    p.obtain(item, count, 0)
}

/// A crafting step that makes `count` of `item` from what the bot carries right now (a
/// diamond from a diamond block), if there is one.
pub fn craft_now(ctx: &Ctx<'_>, item: u16, count: u32) -> Option<Box<dyn Skill>> {
    let mut p = Planner {
        ctx,
        explore: false,
        visiting: Vec::new(),
    };
    p.craft(item, count, 0, false)
}

/// Before mining the block at `pos`: the first step towards the cheapest tool that makes it
/// drop anything, when the bot carries none (`None`: the bot has a fitting tool or the block
/// needs none).
pub fn tool_first(ctx: &Ctx<'_>, pos: BlockPos) -> Option<Next> {
    let state = soulbot_world::BlockView::state(ctx.world, pos)?;
    let tool = crate::util::best_tool(ctx.world, ctx.data, state);
    if is_correct_tool(ctx.data, tool, state) {
        return None;
    }
    let mut p = Planner {
        ctx,
        explore: false,
        visiting: Vec::new(),
    };
    let needed = p.tool_for(state)?;
    match p.obtain(needed, 1, 1) {
        Next::Impossible(_) => {
            p.explore = true;
            p.visiting.clear();
            Some(p.obtain(needed, 1, 1))
        }
        other => Some(other),
    }
}

/// Before breaking `need` more blocks like `state`: the first step towards a spare tool when
/// the tools the bot carries are about to run out (they have fewer uses left than the job
/// needs, and few). `None`: enough uses, the block needs no tool, or no spare can be made.
pub fn spare_first(ctx: &Ctx<'_>, state: BlockState, need: u32) -> Option<Next> {
    let mut p = Planner {
        ctx,
        explore: false,
        visiting: Vec::new(),
    };
    p.spare_tool(state, need, 1)
}

impl Planner<'_, '_> {
    /// How many of `item` the bot has (precious tools at their durability reserve do not
    /// count: they are kept for repair).
    fn have(&self, item: u16) -> u32 {
        crate::wear::usable_count(self.ctx.world, item)
    }

    /// See [`spare_first`].
    fn spare_tool(&mut self, state: BlockState, need: u32, depth: usize) -> Option<Next> {
        let data = self.ctx.data;
        let world = self.ctx.world;
        if is_correct_tool(data, 0, state) || need == 0 {
            return None;
        }
        let left = crate::wear::uses_left_for(world, data, state);
        if left == 0 || left >= need || left > crate::wear::SPARE_LEAD {
            return None;
        }
        // The best non-precious tool that can be crafted right now, else the cheapest.
        let mut tools = self.correct_tools(state);
        tools.retain(|&(tier, _)| tier < crate::wear::PRECIOUS_TIER);
        for &(_, id) in tools.iter().rev() {
            if let Some(s) = self.craft(id, self.have(id) + 1, depth, false) {
                return Some(Next::Do(s));
            }
        }
        let needed = self.tool_for(state)?;
        match self.obtain(needed, self.have(needed) + 1, depth) {
            Next::Do(s) => Some(Next::Do(s)),
            Next::Have | Next::Impossible(_) => None,
        }
    }

    fn have_any(&self, ing: &Ingredient) -> u32 {
        self.ctx.world.inventory.count_where(|i| ing.matches(i))
    }

    fn nearest_block(&self, pred: impl Fn(BlockState) -> bool) -> Option<BlockPos> {
        crate::util::nearest_block(self.ctx, SEARCH_RADIUS, pred)
    }

    fn block_near(&self, name: &str, radius: i32) -> bool {
        soulbot_data::block(name).is_some_and(|id| {
            !self
                .ctx
                .world
                .find_blocks(self.ctx.world.feet(), radius, 1, |s| s.block().0 == id)
                .is_empty()
        })
    }

    fn obtain(&mut self, item: u16, count: u32, depth: usize) -> Next {
        let name = soulbot_data::item_name(item);
        if self.have(item) >= count {
            return Next::Have;
        }
        if depth > MAX_DEPTH {
            return Next::Impossible(format!("{name}: too many steps"));
        }
        if self.visiting.contains(&item) {
            return Next::Impossible(format!("{name}: circular"));
        }
        self.visiting.push(item);
        let result = self.obtain_inner(item, count, depth);
        self.visiting.pop();
        result
    }

    fn obtain_inner(&mut self, item: u16, count: u32, depth: usize) -> Next {
        if let Some(s) = self.craft(item, count, depth, false) {
            return Next::Do(s);
        }
        if let Some(s) = self.smelt(item, count, depth, false) {
            return Next::Do(s);
        }
        if let Some(n) = self.mine(item, count, depth) {
            return n;
        }
        if let Some(s) = self.craft(item, count, depth, true) {
            return Next::Do(s);
        }
        if let Some(s) = self.smelt(item, count, depth, true) {
            return Next::Do(s);
        }
        if let Some(s) = self.hunt(item) {
            return Next::Do(s);
        }
        if self.explore
            && let Some(n) = self.explore_for(item, depth)
        {
            return n;
        }
        Next::Impossible(format!("no way to get {}", soulbot_data::item_name(item)))
    }

    /// Whether `item` comes from nature: a block that is not the item itself, or no recipe.
    fn natural(&self, item: u16, block: u16) -> bool {
        soulbot_data::block_name(block) != soulbot_data::item_name(item)
            || self.ctx.data.recipes_for(item).next().is_none()
    }

    /// Natural, breakable blocks that drop `item` (every time when `certain`).
    fn sources(&self, item: u16, certain: bool) -> Vec<u16> {
        let data = self.ctx.data;
        let mut blocks: Vec<u16> = data
            .blocks_dropping(item)
            .filter(|&b| self.natural(item, b))
            .filter(|&b| {
                let s = soulbot_data::BlockId(b).default_state();
                s.misc().destroy_speed >= 0.0
                    && data
                        .block_drops(b)
                        .iter()
                        .any(|d| d.item == item && (d.certain || !certain))
            })
            .collect();
        blocks.sort_unstable();
        blocks
    }

    fn mine(&mut self, item: u16, count: u32, depth: usize) -> Option<Next> {
        let data = self.ctx.data;
        let certain = self.sources(item, true);
        let found = |blocks: &[u16]| {
            if blocks.is_empty() {
                return None;
            }
            self.nearest_block(|s| blocks.binary_search(&s.block().0).is_ok())
        };
        // Without a block that always drops it, one that drops it now and then is broken
        // until it does (gravel for flint), like a player does; what can be crafted is
        // crafted instead (sticks from planks, not from leaves).
        let pos = found(&certain).or_else(|| {
            if data.recipes_for(item).next().is_some() {
                return None;
            }
            found(&self.sources(item, false))
        })?;
        let state = soulbot_world::BlockView::state(self.ctx.world, pos)?;
        let tool = crate::util::best_tool(self.ctx.world, data, state);
        if !is_correct_tool(data, tool, state) {
            let needed = self.tool_for(state)?;
            return match self.obtain(needed, 1, depth + 1) {
                Next::Have => Some(Next::Do(Box::new(MineBlock::new(pos)))),
                other @ Next::Do(_) => Some(other),
                Next::Impossible(_) => None,
            };
        }
        let need = count.saturating_sub(self.have(item));
        if let Some(spare) = self.spare_tool(state, need, depth + 1) {
            return Some(spare);
        }
        Some(Next::Do(Box::new(MineBlock::new(pos))))
    }

    /// Tools that drop `state` when breaking it, by tier (cheap first).
    fn correct_tools(&self, state: BlockState) -> Vec<(usize, u16)> {
        let data = self.ctx.data;
        let mut tools: Vec<(usize, u16)> = soulbot_data::tables::item::ITEMS
            .iter()
            .enumerate()
            .filter_map(|(i, info)| {
                let id = u16::try_from(i).ok()?;
                (info.tool != u16::MAX && is_correct_tool(data, id, state))
                    .then(|| (crate::wear::tier(id), id))
            })
            .collect();
        tools.sort_unstable();
        tools
    }

    /// The cheapest tool that drops `state` when breaking it.
    fn tool_for(&self, state: BlockState) -> Option<u16> {
        self.correct_tools(state).first().map(|(_, id)| *id)
    }

    /// Picks the alternative of an ingredient that is easiest to get.
    fn choose(&self, ing: &Ingredient) -> u16 {
        let data = self.ctx.data;
        let score = |a: u16| -> (u32, u32, u32) {
            let have = self.have(a);
            let craftable = data.recipes_for(a).any(|r| {
                r.ingredient_counts()
                    .iter()
                    .all(|(i, n)| self.have_any(i) >= *n)
            });
            let visible = data
                .recipes_for(a)
                .flat_map(soulbot_data::Recipe::ingredient_counts)
                .flat_map(|(i, _)| i.0)
                .chain(std::iter::once(a))
                .any(|src| {
                    let blocks: Vec<u16> = data.blocks_dropping(src).collect();
                    !blocks.is_empty()
                        && self
                            .nearest_block(|s| blocks.contains(&s.block().0))
                            .is_some()
                });
            (have, u32::from(craftable), u32::from(visible))
        };
        let mut best: Option<((u32, u32, u32), u16)> = None;
        for &a in &ing.0 {
            let s = score(a);
            if best.is_none_or(|(bs, bi)| s > bs || (s == bs && a < bi)) {
                best = Some((s, a));
            }
        }
        best.map_or(0, |(_, a)| a)
    }

    /// Crafting. With `deep`, missing ingredients are obtained first.
    fn craft(&mut self, item: u16, count: u32, depth: usize, deep: bool) -> Option<Box<dyn Skill>> {
        let data = self.ctx.data;
        let mut recipes: Vec<_> = data
            .recipes_for(item)
            .filter(|r| matches!(r.kind, RecipeKind::Crafting { .. }))
            .filter(|r| r.ingredient_counts().iter().all(|(i, _)| !i.matches(item)))
            .cloned()
            .collect();
        recipes.sort_by_key(|r| {
            let missing = r
                .ingredient_counts()
                .iter()
                .filter(|(i, n)| self.have_any(i) < *n)
                .count();
            (missing, r.ingredient_counts().len(), r.id.clone())
        });
        let have = self.have(item);
        'recipes: for r in recipes {
            let per = u32::from(r.count).max(1);
            let crafts = (count.saturating_sub(have)).div_ceil(per).max(1);
            // Every missing ingredient must have a way before the first one is gathered (no
            // bowl for a soup whose beetroots are nowhere).
            let mut first: Option<Box<dyn Skill>> = None;
            for (ing, n) in r.ingredient_counts() {
                let need = n * crafts;
                let got = self.have_any(&ing);
                if got >= need {
                    continue;
                }
                if !deep {
                    continue 'recipes;
                }
                let alt = self.choose(&ing);
                if alt == 0 {
                    continue 'recipes;
                }
                match self.obtain(alt, self.have(alt) + need - got, depth + 1) {
                    Next::Do(s) => {
                        first.get_or_insert(s);
                    }
                    Next::Have => {}
                    Next::Impossible(_) => continue 'recipes,
                }
            }
            if !r.fits_inventory() && !self.block_near("crafting_table", 24) {
                let table = soulbot_data::item("crafting_table")?;
                if self.have(table) == 0 {
                    if !deep || self.visiting.contains(&table) {
                        continue;
                    }
                    match self.obtain(table, 1, depth + 1) {
                        Next::Do(s) => {
                            first.get_or_insert(s);
                        }
                        Next::Have => {}
                        Next::Impossible(_) => continue,
                    }
                }
            }
            return Some(first.unwrap_or_else(|| Box::new(Craft::new(r, crafts))));
        }
        None
    }

    /// Smelting in a furnace. With `deep`, input, fuel and furnace are obtained first.
    fn smelt(&mut self, item: u16, count: u32, depth: usize, deep: bool) -> Option<Box<dyn Skill>> {
        let data = self.ctx.data;
        let recipes: Vec<_> = data
            .recipes_for(item)
            .filter(|r| {
                matches!(
                    r.kind,
                    RecipeKind::Cooking {
                        station: "furnace",
                        ..
                    }
                )
            })
            .cloned()
            .collect();
        let need = count.saturating_sub(self.have(item)).max(1);
        'recipes: for r in recipes {
            let RecipeKind::Cooking {
                input, cook_ticks, ..
            } = &r.kind
            else {
                continue;
            };
            // Input, fuel and furnace must all have a way before the first is gathered.
            let mut first: Option<Box<dyn Skill>> = None;
            let got = self.have_any(input);
            if got < need {
                if !deep {
                    continue;
                }
                let alt = self.choose(input);
                match self.obtain(alt, self.have(alt) + need - got, depth + 1) {
                    Next::Do(s) => {
                        first.get_or_insert(s);
                    }
                    Next::Have => {}
                    Next::Impossible(_) => continue 'recipes,
                }
            }
            // Fuel for the whole batch.
            let burn_needed = need * cook_ticks;
            let inv = &self.ctx.world.inventory;
            let burn_have: u32 = inv
                .storage_slots()
                .map(|s| inv.get(s))
                .filter(|s| {
                    !s.is_empty()
                        && !input.matches(s.item)
                        && soulbot_data::ItemId(s.item).tool().is_none()
                })
                .map(|s| burn_ticks(data, s.item) * u32::try_from(s.count).unwrap_or(0))
                .sum();
            if burn_have < burn_needed {
                if !deep {
                    continue;
                }
                let fuel = self.fuel_choice();
                let per = burn_ticks(data, fuel).max(1);
                let more = (burn_needed - burn_have).div_ceil(per);
                match self.obtain(fuel, self.have(fuel) + more, depth + 1) {
                    Next::Do(s) => {
                        first.get_or_insert(s);
                    }
                    Next::Have => {}
                    Next::Impossible(_) => continue,
                }
            }
            if !self.block_near("furnace", 24) {
                let furnace = soulbot_data::item("furnace")?;
                if self.have(furnace) == 0 {
                    if !deep {
                        continue;
                    }
                    match self.obtain(furnace, 1, depth + 1) {
                        Next::Do(s) => {
                            first.get_or_insert(s);
                        }
                        Next::Have => {}
                        Next::Impossible(_) => continue,
                    }
                }
            }
            return Some(first.unwrap_or_else(|| Box::new(Smelt::new(r, need))));
        }
        None
    }

    /// Coal when coal ore is in sight, else planks.
    fn fuel_choice(&self) -> u16 {
        let coal_ores: Vec<u16> = ["coal_ore", "deepslate_coal_ore"]
            .iter()
            .filter_map(|n| soulbot_data::block(n))
            .collect();
        if !self
            .ctx
            .world
            .find_blocks(self.ctx.world.feet(), 24, 1, |s| {
                coal_ores.contains(&s.block().0)
            })
            .is_empty()
            && let Some(coal) = soulbot_data::item("coal")
        {
            return coal;
        }
        let planks = self.ctx.data.item_tags.get("minecraft:planks").to_vec();
        self.choose(&Ingredient(planks))
    }

    /// A mob that always drops `item` (not one that only may: a zombie's rare carrot).
    fn hunt(&self, item: u16) -> Option<Box<dyn Skill>> {
        let data = self.ctx.data;
        let kinds: Vec<u16> = data
            .entities_dropping(item)
            .filter(|&k| {
                data.entity_drops(k)
                    .iter()
                    .any(|d| d.item == item && d.certain)
            })
            .collect();
        // Not into the water after a fish (or any animal swimming): the air runs out long
        // before a sword catches it; a rod or an animal on land does better.
        let world = self.ctx.world;
        let swims = |p: [f64; 3]| {
            soulbot_world::BlockView::state(world, BlockPos::containing(p[0], p[1], p[2]))
                .is_some_and(|s| !s.fluid_state().is_empty())
        };
        let target = world
            .nearby_entities(32.0, |e| {
                kinds.contains(&e.kind)
                    && !swims(e.pos)
                    && !crate::skills::avoided_mob(self.ctx, e.id)
            })
            .first()
            .map(|e| e.id)?;
        Some(Box::new(Fight::new(target)))
    }

    fn explore_for(&mut self, item: u16, depth: usize) -> Option<Next> {
        let data = self.ctx.data;
        let sources: Vec<u16> = data
            .blocks_dropping(item)
            .filter(|&b| self.natural(item, b))
            .collect();
        if sources.is_empty() {
            return None;
        }
        let ore = sources
            .iter()
            .any(|&b| soulbot_data::block_name(b).ends_with("_ore"));
        if ore {
            // Bring the right tool before searching, so the ore drops when found.
            if let Some(&first) = sources.first() {
                let state = soulbot_data::BlockId(first).default_state();
                let tool = crate::util::best_tool(self.ctx.world, data, state);
                if !is_correct_tool(data, tool, state)
                    && let Some(needed) = self.tool_for(state)
                {
                    match self.obtain(needed, 1, depth + 1) {
                        Next::Have => {}
                        other => return Some(other),
                    }
                }
            }
            let deep = sources.iter().any(|&b| {
                let n = soulbot_data::block_name(b);
                n.contains("diamond") || n.contains("redstone") || n.contains("lapis")
            });
            let y = if crate::nether::is_nether(self.ctx.world) {
                // Over the Nether's lava sea (its surface is at y 31), where the bot is.
                self.ctx.world.feet().y.clamp(NETHER_SAFE_Y, 110)
            } else if deep {
                -54
            } else {
                16
            };
            // Stone needs a pickaxe; the planner gets one first through `mine` of stone.
            let y = y.max(self.ctx.world.min_y + 5);
            return Some(Next::Do(Box::new(
                Explore::underground(y, 24, 3).looking_for(sources),
            )));
        }
        Some(Next::Do(Box::new(
            Explore::surface(48, 2).looking_for(sources),
        )))
    }
}
