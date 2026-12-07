use super::*;

#[test]
fn iron_ingot_comes_from_raw_iron_and_iron_ore() {
    let data = GameData::load().unwrap();
    let ingot = item("iron_ingot").unwrap();
    let raw = item("raw_iron").unwrap();
    assert!(data.recipes_for(ingot).any(|r| matches!(&r.kind,
        RecipeKind::Cooking { station: "furnace", input, .. } if input.matches(raw))));
    let ore = block("iron_ore").unwrap();
    assert!(
        data.block_drops(ore)
            .iter()
            .any(|d| d.item == raw && d.certain)
    );
    assert!(data.blocks_dropping(raw).any(|b| b == ore));
}

#[test]
fn stone_needs_a_pickaxe() {
    let data = GameData::load().unwrap();
    let stone = BlockId(block("stone").unwrap()).default_state();
    let pick = item("wooden_pickaxe").unwrap();
    assert!(!is_correct_tool(&data, 0, stone));
    assert!(is_correct_tool(&data, pick, stone));
    assert_eq!(mining::break_ticks(&data, pick, stone), Some(23));
    let cobble = item("cobblestone").unwrap();
    assert!(
        data.block_drops(stone.block().0)
            .iter()
            .any(|d| d.item == cobble)
    );
}

#[test]
fn planks_burn_and_overworld_is_384_high() {
    let data = GameData::load().unwrap();
    assert_eq!(burn_ticks(&data, item("oak_planks").unwrap()), 300);
    assert_eq!(burn_ticks(&data, item("dirt").unwrap()), 0);
    let o = data.dimension("minecraft:overworld").unwrap();
    assert_eq!((o.min_y, o.height), (-64, 384));
}

#[test]
fn chance_drops_are_not_certain() {
    let data = GameData::load().unwrap();
    let certain = |drops: &[loot::Drop], name: &str| {
        let i = item(name).unwrap();
        drops.iter().find(|d| d.item == i).map(|d| d.certain)
    };
    let zombie = data.entity_drops(entity_type("zombie").unwrap());
    assert_eq!(certain(zombie, "rotten_flesh"), Some(true));
    assert_eq!(certain(zombie, "carrot"), Some(false));
    assert_eq!(certain(zombie, "iron_ingot"), Some(false));
    let gravel = data.block_drops(block("gravel").unwrap());
    assert_eq!(certain(gravel, "flint"), Some(false));
    let leaves = data.block_drops(block("oak_leaves").unwrap());
    assert_eq!(certain(leaves, "apple"), Some(false));
}
