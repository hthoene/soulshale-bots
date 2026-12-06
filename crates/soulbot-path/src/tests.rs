use std::collections::HashMap;

use super::*;

struct Test {
    blocks: HashMap<BlockPos, BlockState>,
}

impl BlockView for Test {
    fn state(&self, pos: BlockPos) -> Option<BlockState> {
        if let Some(s) = self.blocks.get(&pos) {
            return Some(*s);
        }
        Some(state(if pos.y < 0 { "stone" } else { "air" }))
    }
}

fn state(name: &str) -> BlockState {
    soulbot_data::BlockId(soulbot_data::block(name).unwrap()).default_state()
}

fn world() -> Test {
    Test {
        blocks: HashMap::new(),
    }
}

#[test]
fn walks_straight_on_flat_ground() {
    let data = GameData::load().unwrap();
    let p = find_path(
        &world(),
        &data,
        BlockPos::new(0, 0, 0),
        &Goal::Block(BlockPos::new(5, 0, 0)),
        &Options::default(),
    );
    assert!(p.complete);
    assert_eq!(p.steps.len(), 5);
    assert!(
        p.steps
            .iter()
            .all(|s| s.breaks.is_empty() && s.place.is_none())
    );
}

#[test]
fn climbs_a_step_and_avoids_lava() {
    let data = GameData::load().unwrap();
    let mut w = world();
    for z in -3..=3 {
        w.blocks.insert(BlockPos::new(2, -1, z), state("lava"));
    }
    w.blocks.insert(BlockPos::new(2, -1, 4), state("stone"));
    w.blocks.insert(BlockPos::new(2, 0, 4), state("stone"));
    let p = find_path(
        &w,
        &data,
        BlockPos::new(0, 0, 0),
        &Goal::Block(BlockPos::new(4, 0, 0)),
        &Options {
            can_dig: false,
            ..Options::default()
        },
    );
    assert!(p.complete);
    // Around the lava: through z = 4 or beyond, with a jump onto the stone.
    assert!(p.steps.iter().all(|s| s.to.x != 2 || s.to.z.abs() > 3));
}

#[test]
fn digs_through_a_wall_and_bridges_a_gap() {
    let data = GameData::load().unwrap();
    let mut w = world();
    for z in -20..=20 {
        for y in 0..4 {
            w.blocks.insert(BlockPos::new(2, y, z), state("dirt"));
        }
    }
    let shovel = soulbot_data::item("wooden_shovel").unwrap();
    let p = find_path(
        &w,
        &data,
        BlockPos::new(0, 0, 0),
        &Goal::Block(BlockPos::new(4, 0, 0)),
        &Options {
            tools: vec![shovel],
            ..Options::default()
        },
    );
    assert!(p.complete);
    assert!(p.steps.iter().any(|s| !s.breaks.is_empty()));

    let mut w = world();
    for z in -30..=30 {
        for y in -10..0 {
            w.blocks.insert(BlockPos::new(2, y, z), state("air"));
        }
    }
    let p = find_path(
        &w,
        &data,
        BlockPos::new(0, 0, 0),
        &Goal::Block(BlockPos::new(4, 0, 0)),
        &Options {
            scaffold_blocks: 10,
            can_dig: false,
            ..Options::default()
        },
    );
    assert!(p.complete);
    assert!(p.steps.iter().any(|s| s.place.is_some()));
}

#[test]
fn search_is_deterministic() {
    let data = GameData::load().unwrap();
    let goal = Goal::Near(BlockPos::new(12, 0, -7), 1.0);
    let a = find_path(
        &world(),
        &data,
        BlockPos::new(0, 0, 0),
        &goal,
        &Options::default(),
    );
    let b = find_path(
        &world(),
        &data,
        BlockPos::new(0, 0, 0),
        &goal,
        &Options::default(),
    );
    assert_eq!(a, b);
}
