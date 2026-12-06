use std::collections::HashMap;

use super::*;

/// A test world: everything at y < 0 is stone, plus extra blocks.
struct Flat {
    extra: HashMap<BlockPos, BlockState>,
}

impl BlockView for Flat {
    fn state(&self, pos: BlockPos) -> Option<BlockState> {
        if let Some(s) = self.extra.get(&pos) {
            return Some(*s);
        }
        let name = if pos.y < 0 { "stone" } else { "air" };
        Some(soulbot_data::BlockId(soulbot_data::block(name).unwrap()).default_state())
    }
}

fn flat() -> Flat {
    Flat {
        extra: HashMap::new(),
    }
}

fn state(name: &str) -> BlockState {
    soulbot_data::BlockId(soulbot_data::block(name).unwrap()).default_state()
}

#[test]
fn standing_still_stays_on_ground() {
    let data = GameData::load().unwrap();
    let mut b = Body::at([0.5, 0.0, 0.5]);
    b.on_ground = true;
    for _ in 0..20 {
        b.tick(&Controls::default(), &flat(), &data);
    }
    assert_eq!(b.pos, [0.5, 0.0, 0.5]);
    assert!(b.on_ground);
}

#[test]
fn walking_reaches_vanilla_speed() {
    let data = GameData::load().unwrap();
    let mut b = Body::at([0.5, 0.0, 0.5]);
    b.on_ground = true;
    let c = Controls {
        forward: 1.0,
        ..Controls::default()
    };
    for _ in 0..40 {
        b.tick(&c, &flat(), &data);
    }
    let z0 = b.pos[2];
    b.tick(&c, &flat(), &data);
    // 4.317 blocks per second.
    assert!(
        ((b.pos[2] - z0) * 20.0 - 4.317).abs() < 0.01,
        "{}",
        (b.pos[2] - z0) * 20.0
    );
}

#[test]
fn jump_peaks_at_1_25_and_lands() {
    let data = GameData::load().unwrap();
    let mut b = Body::at([0.5, 0.0, 0.5]);
    b.on_ground = true;
    let jump = Controls {
        jump: true,
        ..Controls::default()
    };
    b.tick(&jump, &flat(), &data);
    let mut peak: f64 = 0.0;
    for _ in 0..30 {
        b.tick(&Controls::default(), &flat(), &data);
        peak = peak.max(b.pos[1]);
    }
    assert!((peak - 1.2522).abs() < 0.001, "{peak}");
    assert_eq!(b.pos[1], 0.0);
    assert!(b.on_ground);
}

#[test]
fn walls_stop_and_slabs_are_stepped_up() {
    let data = GameData::load().unwrap();
    let mut world = flat();
    world.extra.insert(BlockPos::new(0, 0, 2), state("stone"));
    world.extra.insert(BlockPos::new(0, 1, 2), state("stone"));
    let mut b = Body::at([0.5, 0.0, 0.5]);
    b.on_ground = true;
    let c = Controls {
        forward: 1.0,
        ..Controls::default()
    };
    for _ in 0..40 {
        b.tick(&c, &world, &data);
    }
    assert!((b.pos[2] - 1.7).abs() < 1e-6, "{}", b.pos[2]);
    assert!(b.horizontal_collision);

    let mut world = flat();
    world
        .extra
        .insert(BlockPos::new(0, 0, 2), state("stone_slab"));
    let mut b = Body::at([0.5, 0.0, 0.5]);
    b.on_ground = true;
    for _ in 0..40 {
        b.tick(&c, &world, &data);
    }
    assert!(b.pos[2] > 3.0);
    assert!((b.pos[1] - 0.5).abs() < 1e-6 || b.pos[2] > 3.3);
}

#[test]
fn falling_counts_distance() {
    let data = GameData::load().unwrap();
    let mut b = Body::at([0.5, 10.0, 0.5]);
    let mut landed = 0.0;
    for _ in 0..60 {
        let m = b.tick(&Controls::default(), &flat(), &data);
        if m.landed_after > 0.0 {
            landed = m.landed_after;
        }
    }
    // Like Vanilla, the landing tick's own movement does not count.
    assert!(landed > 9.5 && landed < 10.0, "{landed}");
    assert_eq!(b.pos[1], 0.0);
}

/// A swimmer pressing forward and jump against a bank (`height` blocks of stone above the
/// pool floor's level) for ten seconds: the feet's final and highest y, and the final z.
fn swim_against_bank(height: i32) -> [f64; 3] {
    let data = GameData::load().unwrap();
    let mut w = flat();
    for x in -1..=1 {
        for z in -2..=0 {
            w.extra.insert(BlockPos::new(x, 0, z), state("water"));
        }
        for y in 0..height {
            w.extra.insert(BlockPos::new(x, y, 1), state("stone"));
        }
        for z in 2..=3 {
            w.extra
                .insert(BlockPos::new(x, height - 1, z), state("stone"));
        }
    }
    let mut b = Body::at([0.5, 0.5, -0.5]);
    let c = Controls {
        forward: 1.0,
        jump: true,
        ..Controls::default()
    };
    let mut top = b.pos[1];
    for _ in 0..200 {
        b.tick(&c, &w, &data);
        top = top.max(b.pos[1]);
    }
    [b.pos[1], top, b.pos[2]]
}

#[test]
fn water_exit_jump_clears_only_a_one_block_bank() {
    // The bank's top one block above the water's block: out (Vanilla's exit jump).
    let low = swim_against_bank(1);
    assert!(low[2] > 1.0 && low[0] >= 1.0, "{low:?}");
    // One block higher: the exit jump keeps bouncing the swimmer up the bank, but its feet
    // never reach the top, however long it tries.
    let high = swim_against_bank(2);
    assert!(high[2] < 1.0 && high[1] < 2.0, "{high:?}");
}
