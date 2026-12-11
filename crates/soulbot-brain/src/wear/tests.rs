use std::sync::Arc;

use soulbot_data::{BlockId, BlockState, GameData};
use soulbot_net::{ItemStack, Session};
use soulbot_physics::Body;
use soulbot_trace::Rng;
use soulbot_world::{SectionPool, World, slot};
use soulshale_protocol::codec::write_varint;
use soulshale_protocol::components::ids;

use super::*;
use crate::planner::{Next, spare_first};
use crate::{Ctx, Output};

fn item(name: &str) -> u16 {
    soulbot_data::item(name).unwrap()
}

fn block(name: &str) -> BlockState {
    BlockId(soulbot_data::block(name).unwrap()).default_state()
}

fn varint(v: i32) -> Box<[u8]> {
    let mut out = Vec::new();
    write_varint(&mut out, v);
    out.into_boxed_slice()
}

/// A stack of one `name` with `remaining` uses left (`None`: new).
fn tool(name: &str, remaining: Option<u32>) -> ItemStack {
    let mut s = ItemStack::new(item(name), 1);
    if let Some(r) = remaining {
        let max = u32::from(soulbot_data::ItemId(s.item).info().max_damage);
        let damage = i32::try_from(max - r).unwrap();
        s.patch_mut().set(ids::DAMAGE, varint(damage));
    }
    s
}

fn enchant(mut s: ItemStack) -> ItemStack {
    // One enchantment (network id 0, level 3).
    s.patch_mut()
        .set(ids::ENCHANTMENTS, vec![1, 0, 3].into_boxed_slice());
    s
}

fn world_with(stacks: Vec<ItemStack>) -> World {
    let data = GameData::load().unwrap();
    let mut w = World::new(data, SectionPool::new(), Session::default());
    for (i, s) in stacks.into_iter().enumerate() {
        w.inventory.set(slot::HOTBAR + i, s);
    }
    w
}

fn spare(world: &World, state: BlockState, need: u32) -> Option<Next> {
    let body = Body::default();
    let mut rng = Rng::new(1);
    let mut out = Output::default();
    let data = Arc::clone(&world.data);
    let ctx = Ctx {
        world,
        body: &body,
        data: &data,
        rng: &mut rng,
        tick: 1,
        out: &mut out,
        keep: &[],
        avoid: &[],
        avoid_mobs: &[],
        head: None,
    };
    spare_first(&ctx, state, need)
}

fn chosen(world: &World, state: BlockState) -> Option<&'static str> {
    best_tool_slot(world, &world.data, state)
        .map(|s| soulbot_data::item_name(world.inventory.get(s).item))
}

#[test]
fn the_cheapest_adequate_tool_is_chosen() {
    let w = world_with(vec![
        tool("diamond_pickaxe", None),
        tool("wooden_pickaxe", None),
        tool("stone_pickaxe", None),
        tool("diamond_shovel", None),
        tool("wooden_shovel", None),
    ]);
    // Stone: not the diamond pickaxe a stone one handles.
    assert_eq!(chosen(&w, block("stone")), Some("stone_pickaxe"));
    // Obsidian needs the diamond pickaxe.
    assert_eq!(chosen(&w, block("obsidian")), Some("diamond_pickaxe"));
    // Dirt: a wooden shovel, not the diamond one.
    assert_eq!(chosen(&w, block("dirt")), Some("wooden_shovel"));
    // Dirt with pickaxes only: the hand, no pickaxe wear for nothing.
    let picks = world_with(vec![
        tool("iron_pickaxe", None),
        tool("wooden_pickaxe", None),
    ]);
    assert_eq!(chosen(&picks, block("dirt")), None);
    // Of two equal tools the more worn one is used up first.
    let two = world_with(vec![
        tool("stone_pickaxe", Some(120)),
        tool("stone_pickaxe", Some(30)),
    ]);
    assert_eq!(
        best_tool_slot(&two, &two.data, block("stone")),
        Some(slot::HOTBAR + 1)
    );
}

#[test]
fn an_enchanted_tool_is_not_broken() {
    let fresh = enchant(tool("iron_pickaxe", None));
    let r = reserve(&fresh);
    assert!(precious(&fresh) && r >= 8);
    // At its reserve the enchanted pickaxe is put aside: the hand, and it does not count.
    let w = world_with(vec![enchant(tool("iron_pickaxe", Some(r)))]);
    assert_eq!(chosen(&w, block("stone")), None);
    assert_eq!(usable_count(&w, item("iron_pickaxe")), 0);
    assert_eq!(uses_left_for(&w, &w.data, block("stone")), 0);
    // One use above the reserve it still works.
    let w = world_with(vec![enchant(tool("iron_pickaxe", Some(r + 1)))]);
    assert_eq!(chosen(&w, block("stone")), Some("iron_pickaxe"));
    assert_eq!(uses_left_for(&w, &w.data, block("stone")), 1);
    // A cheap pickaxe is used until it breaks.
    let w = world_with(vec![tool("wooden_pickaxe", Some(1))]);
    assert_eq!(chosen(&w, block("stone")), Some("wooden_pickaxe"));
    // Diamond gear is kept back too; plain iron is not.
    assert!(reserve(&tool("diamond_sword", None)) > 0);
    assert_eq!(reserve(&tool("iron_sword", None)), 0);
}

#[test]
fn a_spare_is_made_before_the_tool_breaks() {
    let stone = block("stone");
    let kit = |remaining| {
        world_with(vec![
            tool("wooden_pickaxe", remaining),
            ItemStack::new(item("cobblestone"), 3),
            ItemStack::new(item("stick"), 2),
            ItemStack::new(item("crafting_table"), 1),
        ])
    };
    // Five uses left, ten blocks to go: a stone pickaxe from what the bot carries.
    match spare(&kit(Some(5)), stone, 10) {
        Some(Next::Do(s)) => assert_eq!(s.name(), "craft stone_pickaxe x1"),
        other => panic!("{other:?}"),
    }
    // Enough uses for the job, or plenty left: no spare yet.
    assert!(spare(&kit(Some(5)), stone, 4).is_none());
    assert!(spare(&kit(None), stone, 100).is_none());
    // Blocks that need no tool need no spare.
    assert!(spare(&kit(Some(1)), block("dirt"), 10).is_none());
}

#[test]
fn worn_copies_are_combined_and_armour_comes_off() {
    let w = world_with(vec![
        tool("stone_pickaxe", Some(40)),
        tool("stone_pickaxe", Some(50)),
    ]);
    assert_eq!(
        upkeep(&w, &w.data, false),
        Some(Upkeep::Combine(slot::HOTBAR, slot::HOTBAR + 1))
    );
    // Together more than new: keep using them.
    let w = world_with(vec![
        tool("stone_pickaxe", Some(100)),
        tool("stone_pickaxe", Some(100)),
    ]);
    assert_eq!(upkeep(&w, &w.data, false), None);
    // Enchanted copies would lose their enchantments.
    let w = world_with(vec![
        enchant(tool("stone_pickaxe", Some(10))),
        tool("stone_pickaxe", Some(10)),
    ]);
    assert_eq!(upkeep(&w, &w.data, false), None);
    // A diamond chestplate at its reserve comes off.
    let mut w = world_with(vec![]);
    let chest = tool("diamond_chestplate", Some(5));
    w.inventory.set(slot::ARMOR + 1, chest);
    assert_eq!(
        upkeep(&w, &w.data, false),
        Some(Upkeep::TakeOff(slot::ARMOR + 1))
    );
    // An anvil repair with a diamond and levels to pay.
    let mut w = world_with(vec![
        enchant(tool("diamond_pickaxe", Some(700))),
        ItemStack::new(item("diamond"), 2),
    ]);
    assert_eq!(upkeep(&w, &w.data, true), None);
    w.player.xp_level = 5;
    assert_eq!(upkeep(&w, &w.data, true), Some(Upkeep::Anvil(slot::HOTBAR)));
    assert_eq!(upkeep(&w, &w.data, false), None);
}

#[test]
fn a_broken_tool_is_noticed() {
    let mut w = world_with(vec![tool("wooden_pickaxe", Some(1))]);
    let mut watch = HandWatch::default();
    assert!(!watch.broke(&w));
    w.inventory.set(slot::HOTBAR, ItemStack::EMPTY);
    assert!(watch.broke(&w));
    assert!(!watch.broke(&w));
}
