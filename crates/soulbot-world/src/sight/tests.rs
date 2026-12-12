use std::collections::HashMap;

use soulbot_data::BlockState;

use super::*;

struct Test(HashMap<BlockPos, BlockState>);

impl BlockView for Test {
    fn state(&self, pos: BlockPos) -> Option<BlockState> {
        Some(
            self.0
                .get(&pos)
                .copied()
                .unwrap_or_else(|| state(if pos.y < 0 { "stone" } else { "air" })),
        )
    }
}

fn state(name: &str) -> BlockState {
    soulbot_data::BlockId(soulbot_data::block(name).unwrap()).default_state()
}

/// The eye of a player standing in block (0, 0, 0).
const EYE: [f64; 3] = [0.5, 1.62, 0.5];

#[test]
fn a_block_behind_another_is_not_in_view() {
    let ore = BlockPos::new(3, 1, 0);
    let wall = BlockPos::new(2, 1, 0);
    let mut w = Test(HashMap::new());
    w.0.insert(ore, state("iron_ore"));
    w.0.insert(wall, state("stone"));
    // Behind the wall (and the ground below it): no face of the ore is the first hit.
    assert!(aim_block(&w, EYE, ore, None, BLOCK_REACH).is_none());
    // The ray to its centre hits the wall first, on the face towards the eye.
    let h = clip(&w, EYE, [3.5, 1.5, 0.5]).unwrap();
    assert_eq!((h.pos, h.face), (wall, Face::West));
    w.0.remove(&wall);
    let h = aim_block(&w, EYE, ore, None, BLOCK_REACH).unwrap();
    assert_eq!((h.pos, h.face), (ore, Face::West));
    let c = h.cursor();
    assert!(c[0].abs() < 1e-6 && (0.0..=1.0).contains(&c[1]) && (0.0..=1.0).contains(&c[2]));
}

#[test]
fn a_partly_hidden_block_is_aimed_at_its_visible_part() {
    let target = BlockPos::new(2, 1, 0);
    let mut w = Test(HashMap::new());
    w.0.insert(target, state("stone"));
    w.0.insert(target.up(), state("stone"));
    // A slab hides the lower half of the target's face, not the upper.
    w.0.insert(BlockPos::new(1, 1, 0), state("stone_slab"));
    let h = aim_block(&w, EYE, target, None, BLOCK_REACH).unwrap();
    assert_eq!((h.pos, h.face), (target, Face::West));
    // The lower half is hidden by the slab; the aim is on the upper half (or its edge).
    let low = clip(&w, EYE, [2.0, 1.2, 0.5]).unwrap();
    assert_eq!(low.pos, BlockPos::new(1, 1, 0));
    assert!(h.point[1] >= 1.5 - 1e-9);
    // The crosshair towards that point hits exactly that block.
    let (yaw, pitch) = look(EYE, h.point);
    let c = crosshair(&w, EYE, yaw, pitch, BLOCK_REACH).unwrap();
    assert_eq!((c.pos, c.face), (target, Face::West));
}

#[test]
fn placing_needs_a_visible_support_face() {
    let mut w = Test(HashMap::new());
    // A gap at (1, -1, 0) under the next step: from the middle of the block the bot stands
    // on, the side face of its own floor is hidden; from the edge it is not.
    let gap = BlockPos::new(1, -1, 0);
    w.0.insert(gap, state("air"));
    w.0.insert(gap.down(), state("air"));
    w.0.insert(BlockPos::new(1, -1, 1), state("air"));
    w.0.insert(BlockPos::new(1, -1, -1), state("air"));
    w.0.insert(BlockPos::new(2, -1, 0), state("air"));
    assert!(aim_place(&w, EYE, gap, BLOCK_REACH).is_none());
    let edge = [1.25, 1.62, 0.5];
    let h = aim_place(&w, edge, gap, BLOCK_REACH).unwrap();
    assert_eq!((h.pos, h.face), (BlockPos::new(0, -1, 0), Face::East));
}

#[test]
fn blocks_hide_entities() {
    let mut w = Test(HashMap::new());
    let (min, max) = ([2.2, 0.0, 0.2], [2.8, 1.95, 0.8]);
    assert!(aim_box(&w, EYE, min, max, ENTITY_REACH).is_some());
    for y in 0..3 {
        w.0.insert(BlockPos::new(1, y, 0), state("stone"));
    }
    assert!(aim_box(&w, EYE, min, max, ENTITY_REACH).is_none());
    let (yaw, pitch) = look(EYE, [2.5, 1.0, 0.5]);
    assert!(!picks_box(&w, EYE, yaw, pitch, min, max, ENTITY_REACH));
}

fn look(from: [f64; 3], to: [f64; 3]) -> (f32, f32) {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let h = (d[0] * d[0] + d[2] * d[2]).sqrt();
    #[allow(clippy::cast_possible_truncation, reason = "angles")]
    (
        (-d[0]).atan2(d[2]).to_degrees() as f32,
        (-d[1]).atan2(h).to_degrees() as f32,
    )
}

#[test]
fn a_block_around_the_eyes_is_in_view() {
    // Gravel fallen onto the head: every ray hits it at once, so it can be dug.
    let head = BlockPos::new(0, 1, 0);
    let mut w = Test(HashMap::new());
    w.0.insert(head, state("gravel"));
    let h = aim_block(&w, EYE, head, None, BLOCK_REACH).unwrap();
    assert_eq!(h.pos, head);
    assert!(h.dist < 0.01, "{}", h.dist);
    assert_eq!(clip(&w, EYE, h.point).map(|c| c.pos), Some(head));
}
