//! Vanilla game data for the bots.
//!
//! The per-block, per-item and per-entity tables come from `soulshale-data` (generated from the
//! pinned Vanilla version, re-exported as [`tables`]). Recipes, tags, loot tables and dimension
//! types are read from the same version's server jar at build time (`build.rs`) and parsed once
//! into a [`GameData`], which all bots of a process share through an `Arc`.

mod fuel;
mod loot;
mod mining;
mod recipe;
mod repair;
mod tags;

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::Value;

pub use fuel::burn_ticks;
pub use loot::Drop;
pub use mining::{break_ticks, destroy_progress_per_tick, is_correct_tool, tool_speed};
pub use recipe::{Ingredient, Recipe, RecipeKind};
pub use repair::repair_materials;
pub use soulshale_data as tables;
pub use soulshale_data::block::{BlockId, BlockState};
pub use soulshale_data::item::ItemId;
pub use tags::TagSet;

/// The raw document written by `build.rs`.
const VANILLA_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/vanilla.json"));

/// Height range of a dimension type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DimensionType {
    pub min_y: i32,
    pub height: i32,
}

/// Everything the bots read from Vanilla's data, parsed once per process.
#[derive(Debug)]
pub struct GameData {
    pub block_tags: TagSet,
    pub item_tags: TagSet,
    pub entity_tags: TagSet,
    pub recipes: Vec<Recipe>,
    /// Recipe indices by result item id.
    by_result: HashMap<u16, Vec<usize>>,
    /// Possible drops by block id (silk touch and shears excluded).
    block_drops: Vec<Vec<Drop>>,
    /// Possible drops by entity type id.
    entity_drops: HashMap<u16, Vec<Drop>>,
    dimensions: HashMap<String, DimensionType>,
    /// `en_us` translations by key.
    lang: HashMap<String, String>,
}

impl GameData {
    /// The English text of a translation key.
    pub fn translate(&self, key: &str) -> Option<String> {
        self.lang.get(key).cloned()
    }

    /// Parses the embedded data. Fails only if the build produced a broken document.
    pub fn load() -> Result<Arc<Self>, String> {
        let doc: Value = serde_json::from_str(VANILLA_JSON).map_err(|e| e.to_string())?;
        let section = |key: &str| doc.get(key).and_then(Value::as_object);
        let empty = serde_json::Map::new();
        let block_tags = TagSet::parse(section("block_tags").unwrap_or(&empty), |n| {
            BlockId::by_name(n).map(|b| b.0)
        });
        let item_tags = TagSet::parse(section("item_tags").unwrap_or(&empty), |n| {
            ItemId::by_name(n).map(|i| i.0)
        });
        let entity_tags = TagSet::parse(section("entity_tags").unwrap_or(&empty), |n| {
            soulshale_data::entity::EntityTypeId::by_name(n).map(|e| e.0)
        });
        let recipes = recipe::parse_all(section("recipe").unwrap_or(&empty), &item_tags);
        let mut by_result: HashMap<u16, Vec<usize>> = HashMap::new();
        for (i, r) in recipes.iter().enumerate() {
            by_result.entry(r.result).or_default().push(i);
        }
        let block_drops = loot::block_drops(section("block_loot").unwrap_or(&empty), &item_tags);
        let entity_drops = loot::entity_drops(section("entity_loot").unwrap_or(&empty), &item_tags);
        let dimensions = section("dimension_type")
            .unwrap_or(&empty)
            .iter()
            .filter_map(|(name, v)| {
                let min_y = i32::try_from(v.get("min_y")?.as_i64()?).ok()?;
                let height = i32::try_from(v.get("height")?.as_i64()?).ok()?;
                Some((name.clone(), DimensionType { min_y, height }))
            })
            .collect();
        let lang = section("lang")
            .unwrap_or(&empty)
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect();
        Ok(Arc::new(Self {
            lang,
            block_tags,
            item_tags,
            entity_tags,
            recipes,
            by_result,
            block_drops,
            entity_drops,
            dimensions,
        }))
    }

    /// Recipes that make `item`.
    pub fn recipes_for(&self, item: u16) -> impl Iterator<Item = &Recipe> {
        self.by_result
            .get(&item)
            .into_iter()
            .flatten()
            .filter_map(|&i| self.recipes.get(i))
    }

    /// What breaking `block` without silk touch or shears can give.
    pub fn block_drops(&self, block: u16) -> &[Drop] {
        self.block_drops
            .get(usize::from(block))
            .map_or(&[], Vec::as_slice)
    }

    /// Blocks whose drops include `item`.
    pub fn blocks_dropping(&self, item: u16) -> impl Iterator<Item = u16> + '_ {
        self.block_drops
            .iter()
            .enumerate()
            .filter(move |(_, d)| d.iter().any(|d| d.item == item))
            .filter_map(|(b, _)| u16::try_from(b).ok())
    }

    /// What killing an entity of `entity_type` can give.
    pub fn entity_drops(&self, entity_type: u16) -> &[Drop] {
        self.entity_drops
            .get(&entity_type)
            .map_or(&[], Vec::as_slice)
    }

    /// Entity types whose drops include `item`.
    pub fn entities_dropping(&self, item: u16) -> impl Iterator<Item = u16> + '_ {
        self.entity_drops
            .iter()
            .filter(move |(_, d)| d.iter().any(|d| d.item == item))
            .map(|(&t, _)| t)
    }

    /// Height range of a dimension type by name (`minecraft:overworld`).
    pub fn dimension(&self, name: &str) -> Option<DimensionType> {
        self.dimensions.get(name).copied()
    }

    /// Whether `item` is in the item tag `tag` (without `#`).
    pub fn item_in(&self, tag: &str, item: u16) -> bool {
        self.item_tags.contains(tag, item)
    }

    /// Whether `block` is in the block tag `tag` (without `#`).
    pub fn block_in(&self, tag: &str, block: u16) -> bool {
        self.block_tags.contains(tag, block)
    }
}

/// Item id by registry name (`minecraft:` may be left out).
pub fn item(name: &str) -> Option<u16> {
    let full = qualify(name);
    ItemId::by_name(&full).map(|i| i.0)
}

/// Block id by registry name (`minecraft:` may be left out).
pub fn block(name: &str) -> Option<u16> {
    let full = qualify(name);
    BlockId::by_name(&full).map(|b| b.0)
}

/// Entity type id by registry name (`minecraft:` may be left out).
pub fn entity_type(name: &str) -> Option<u16> {
    let full = qualify(name);
    soulshale_data::entity::EntityTypeId::by_name(&full).map(|e| e.0)
}

/// Item name without the `minecraft:` namespace (`?` for unknown ids).
pub fn item_name(item: u16) -> &'static str {
    soulshale_data::item::ITEMS
        .get(usize::from(item))
        .map_or("?", |i| i.name.trim_start_matches("minecraft:"))
}

/// Block name without the `minecraft:` namespace (`?` for unknown ids).
pub fn block_name(block: u16) -> &'static str {
    soulshale_data::block::BLOCKS
        .get(usize::from(block))
        .map_or("?", |b| b.name.trim_start_matches("minecraft:"))
}

/// Entity type name without the `minecraft:` namespace (`?` for unknown ids).
pub fn entity_name(entity_type: u16) -> &'static str {
    soulshale_data::entity::ENTITY_TYPES
        .get(usize::from(entity_type))
        .map_or("?", |e| e.name.trim_start_matches("minecraft:"))
}

/// `name` with the `minecraft:` namespace when it has none.
pub fn qualify(name: &str) -> String {
    let name = name.trim_start_matches('#');
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

#[cfg(test)]
mod tests;
