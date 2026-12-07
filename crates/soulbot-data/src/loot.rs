//! What blocks and entities drop: the item entries of their loot tables, read without silk
//! touch and shears (a bot plans with plain tools).

use std::collections::HashMap;

use serde_json::{Map, Value};

use crate::tags::TagSet;

/// A possible drop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drop {
    pub item: u16,
    /// Dropped every time (no random chance condition on the way to it).
    pub certain: bool,
}

pub fn block_drops(files: &Map<String, Value>, item_tags: &TagSet) -> Vec<Vec<Drop>> {
    let count = soulshale_data::block::BLOCKS.len();
    let mut out = vec![Vec::new(); count];
    for (name, table) in files {
        let Some(block) = crate::block(name) else {
            continue;
        };
        if let Some(slot) = out.get_mut(usize::from(block)) {
            *slot = drops(table, item_tags);
        }
    }
    out
}

pub fn entity_drops(files: &Map<String, Value>, item_tags: &TagSet) -> HashMap<u16, Vec<Drop>> {
    files
        .iter()
        .filter_map(|(name, table)| Some((crate::entity_type(name)?, drops(table, item_tags))))
        .collect()
}

fn drops(table: &Value, item_tags: &TagSet) -> Vec<Drop> {
    let mut out = Vec::new();
    for pool in table
        .get("pools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let certain = !has_chance(pool);
        for entry in pool
            .get("entries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            entry_drops(entry, certain, item_tags, &mut out);
        }
    }
    out.sort_by_key(|d| (d.item, !d.certain));
    out.dedup_by_key(|d| d.item);
    out
}

fn entry_drops(entry: &Value, certain: bool, item_tags: &TagSet, out: &mut Vec<Drop>) {
    if needs_special_tool(entry) {
        return;
    }
    let certain = certain && !has_chance(entry);
    match entry.get("type").and_then(Value::as_str) {
        Some("minecraft:item") => {
            if let Some(item) = entry
                .get("name")
                .and_then(Value::as_str)
                .and_then(crate::item)
            {
                out.push(Drop { item, certain });
            }
        }
        Some("minecraft:tag") => {
            if let Some(tag) = entry.get("name").and_then(Value::as_str) {
                out.extend(item_tags.get(tag).iter().map(|&item| Drop {
                    item,
                    certain: false,
                }));
            }
        }
        Some("minecraft:alternatives") => {
            // The first child that applies wins: without silk touch or shears that is the
            // first child without such a condition.
            if let Some(child) = entry
                .get("children")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|c| !needs_special_tool(c))
            {
                entry_drops(child, certain, item_tags, out);
            }
        }
        Some("minecraft:group" | "minecraft:sequence") => {
            for child in entry
                .get("children")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                entry_drops(child, certain, item_tags, out);
            }
        }
        _ => {}
    }
}

/// The conditions of a pool or entry as text: a list (`conditions`) or a single one
/// (`condition`: an object, or a reference to a predicate file by name).
fn conditions(v: &Value) -> Option<String> {
    let text: Vec<String> = ["conditions", "condition"]
        .iter()
        .filter_map(|k| v.get(*k))
        .map(Value::to_string)
        .collect();
    (!text.is_empty()).then(|| text.concat())
}

/// Whether `entry` only applies with silk touch or shears.
fn needs_special_tool(entry: &Value) -> bool {
    conditions(entry).is_some_and(|t| {
        t.contains("silk_touch") || t.contains("minecraft:shears") || t.contains("can_shear")
    })
}

/// Whether a pool's or entry's conditions contain a random chance (or a block state check,
/// which makes the drop depend on the state, or a check of the entity, like a zombie riding
/// a horse).
fn has_chance(v: &Value) -> bool {
    conditions(v).is_some_and(|t| {
        t.contains("random_chance")
            || t.contains("table_bonus")
            || t.contains("block_state")
            || t.contains("entity_properties")
    })
}
