//! What repairs an item at an anvil: its default `minecraft:repairable` component.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::GameData;

/// `repairable.items` of every item that has one, by item name (a tag with `#`, or an item).
fn repairable() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| {
        const KEY: &str = "\"minecraft:repairable\":{\"items\":\"";
        soulshale_data::raw::ITEMS_JSON
            .lines()
            .filter_map(|line| {
                let rest = line.strip_prefix("{\"name\":\"")?;
                let (name, _) = rest.split_once('"')?;
                let (_, after) = line.split_once(KEY)?;
                let (items, _) = after.split_once('"')?;
                Some((name, items))
            })
            .collect()
    })
}

/// Items that repair `item` at an anvil (each one restores a quarter of its durability).
pub fn repair_materials(data: &GameData, item: u16) -> Vec<u16> {
    let name = soulshale_data::item::ITEMS
        .get(usize::from(item))
        .map_or("", |i| i.name);
    match repairable().get(name) {
        Some(tag) if tag.starts_with('#') => data.item_tags.get(tag).to_vec(),
        Some(one) => crate::item(one).into_iter().collect(),
        None => Vec::new(),
    }
}
