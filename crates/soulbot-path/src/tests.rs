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

#[test]
fn digs_stairs_out_of_a_deep_hole_without_blocks() {
    let data = GameData::load().unwrap();
    let mut w = world();
    // A 1x1 hole six blocks deep in stone; nothing to build with.
    for y in -6..0 {
        w.blocks.insert(BlockPos::new(0, y, 0), state("air"));
    }
    let feet = BlockPos::new(0, -6, 0);
    assert!(enclosed(&w, &data, feet));
    let goal = escape_goal(&w, &data, feet);
    assert_eq!(goal, Goal::Y(0));
    let p = find_path(
        &w,
        &data,
        feet,
        &goal,
        &Options {
            scaffold_blocks: 0,
            ..Options::default()
        },
    );
    assert!(p.complete, "{p:?}");
    assert!(p.steps.iter().any(|s| !s.breaks.is_empty()));
    assert!(p.steps.iter().all(|s| s.place.is_none()));
    assert_eq!(p.steps.last().map(|s| s.to.y), Some(0));
    // Out on flat ground nothing is enclosed.
    assert!(!enclosed(&world(), &data, BlockPos::new(0, 0, 0)));
}

/// A pool of water at y = 0 (x and z in -3..=3) in a wall two blocks high (y = 0 and 1):
/// one block more than a swimmer can jump out of.
fn high_bank_pool() -> Test {
    let mut w = world();
    for x in -4i32..=4 {
        for z in -4i32..=4 {
            let edge = x.abs() == 4 || z.abs() == 4;
            let (feet, head) = if edge {
                ("dirt", "dirt")
            } else {
                ("water", "air")
            };
            w.blocks.insert(BlockPos::new(x, 0, z), state(feet));
            w.blocks.insert(BlockPos::new(x, 1, z), state(head));
        }
    }
    w
}

/// Every move out of the water is one a Vanilla swimmer can make: up onto a block whose top
/// is at most one above the water's block, standing on the bank, a placed step or a dug one.
fn exits_are_possible(w: &Test, start: BlockPos, p: &Path) {
    let mut from = start;
    for s in &p.steps {
        let water = w.state(from).is_some_and(moves::is_water);
        if water && s.to.y > from.y {
            assert!(s.to.y == from.y + 1, "{from} -> {:?}", s);
            if s.kind != MoveKind::SwimUp {
                let floor = w.state(s.to.down()).is_some_and(standable);
                assert!(floor || s.place == Some(s.to.down()), "{from} -> {:?}", s);
            }
        }
        if s.kind == MoveKind::SwimUp {
            assert!(w.state(s.to).is_some_and(moves::is_water), "{:?}", s);
        }
        from = s.to;
    }
}

#[test]
fn a_bank_too_high_is_never_jumped_out_of() {
    let data = GameData::load().unwrap();
    let w = high_bank_pool();
    let start = BlockPos::new(0, 0, 0);
    let goal = Goal::Block(BlockPos::new(8, 0, 0));
    let walk = Options {
        can_dig: false,
        scaffold_blocks: 0,
        ..Options::default()
    };
    // Without digging or building there is no way out (and no plan pretends there is one).
    let p = find_path(&w, &data, start, &goal, &walk);
    assert!(!p.complete, "{p:?}");
    assert!(p.steps.iter().all(|s| s.to.y <= 0), "{p:?}");
    exits_are_possible(&w, start, &p);
    assert!(enclosed(&w, &data, start));
    // Next to the bank the way out is up to its top.
    let shore = BlockPos::new(3, 0, 0);
    assert_eq!(escape_goal(&w, &data, shore), Goal::Y(2));

    // A low place in the bank: the swimmer swims along to it.
    let mut low = high_bank_pool();
    low.blocks.insert(BlockPos::new(4, 1, 2), state("air"));
    let p = find_path(&low, &data, start, &goal, &walk);
    assert!(p.complete, "{p:?}");
    assert!(
        p.steps.iter().any(|s| s.to == BlockPos::new(4, 1, 2)),
        "{p:?}"
    );
    exits_are_possible(&low, start, &p);

    // With blocks: a step placed into the water, against a solid face.
    let build = Options {
        can_dig: false,
        scaffold_blocks: 16,
        ..Options::default()
    };
    let p = find_path(&w, &data, start, &goal, &build);
    assert!(p.complete, "{p:?}");
    let placed = p.steps.iter().find_map(|s| s.place).expect("a placed step");
    assert!(w.state(placed).is_some_and(moves::is_water), "{placed}");
    exits_are_possible(&w, start, &p);

    // With a shovel and nothing to build with: a step dug into the bank.
    let dig = Options {
        tools: vec![soulbot_data::item("wooden_shovel").unwrap()],
        scaffold_blocks: 0,
        ..Options::default()
    };
    let p = find_path(&w, &data, start, &goal, &dig);
    assert!(p.complete, "{p:?}");
    assert!(p.steps.iter().any(|s| !s.breaks.is_empty()), "{p:?}");
    assert!(p.steps.iter().all(|s| s.place.is_none()));
    exits_are_possible(&w, start, &p);
}

#[test]
fn reach_ends_where_the_block_is_in_view() {
    let data = GameData::load().unwrap();
    let mut w = world();
    let target = BlockPos::new(4, 0, 0);
    w.blocks.insert(target, state("iron_ore"));
    // A wall right in front of it: from the near side it is in reach but hidden.
    for y in 0..3 {
        w.blocks.insert(BlockPos::new(3, y, 0), state("stone"));
    }
    let goal = Goal::Reach(target, 4.0);
    assert!(!goal.reached(&w, BlockPos::new(1, 0, 0)));
    let p = find_path(
        &w,
        &data,
        BlockPos::new(0, 0, 0),
        &goal,
        &Options::default(),
    );
    assert!(p.complete);
    let end = p.steps.last().unwrap().to;
    let eye = [
        f64::from(end.x) + 0.5,
        f64::from(end.y) + 1.62,
        f64::from(end.z) + 0.5,
    ];
    let reach = soulbot_world::sight::BLOCK_REACH;
    assert!(soulbot_world::sight::aim_block(&w, eye, target, None, reach).is_some());
}
