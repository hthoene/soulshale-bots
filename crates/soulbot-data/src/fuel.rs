//! Furnace fuel. Vanilla keeps its burn times in code (`FuelValues`), not in data, so this table
//! mirrors the entries bots use: (item or `#tag`, burn ticks), first match wins.

use crate::GameData;

const FUELS: &[(&str, u32)] = &[
    ("minecraft:lava_bucket", 20000),
    ("minecraft:coal_block", 16000),
    ("minecraft:blaze_rod", 2400),
    ("minecraft:coal", 1600),
    ("minecraft:charcoal", 1600),
    ("#minecraft:logs_that_burn", 300),
    ("#minecraft:bamboo_blocks", 300),
    ("#minecraft:planks", 300),
    ("#minecraft:wooden_stairs", 300),
    ("#minecraft:wooden_slabs", 150),
    ("#minecraft:wooden_fences", 300),
    ("#minecraft:fence_gates", 300),
    ("minecraft:crafting_table", 300),
    ("minecraft:bookshelf", 300),
    ("minecraft:chest", 300),
    ("#minecraft:wooden_tools", 200),
    ("minecraft:stick", 100),
    ("#minecraft:saplings", 100),
    ("#minecraft:wool", 100),
    ("minecraft:dried_kelp_block", 4001),
    ("minecraft:bamboo", 50),
];

/// Ticks `item` burns in a furnace, 0 if it is no fuel.
pub fn burn_ticks(data: &GameData, item: u16) -> u32 {
    for (name, ticks) in FUELS {
        let hit = match name.strip_prefix('#') {
            Some(tag) => data.item_in(tag, item),
            None => crate::item(name) == Some(item),
        };
        if hit {
            return *ticks;
        }
    }
    0
}
