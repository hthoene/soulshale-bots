use soulbot_brain::{Action, Output};
use soulbot_data::GameData;
use soulbot_net::{BlockPos, Event, Session};
use soulbot_world::{SectionPool, World};

use super::{ATTACK_STALL, DIG_STALL_TICKS, Stall};

fn world() -> World {
    let mut w = World::new(
        GameData::load().unwrap(),
        SectionPool::new(),
        Session::default(),
    );
    w.apply(&Event::AddEntity {
        id: 7,
        uuid: 7,
        kind: soulbot_data::entity_type("zombie").unwrap(),
        pos: [2.5, 64.0, 0.5],
        data: 0,
        yaw: 0.0,
    });
    w
}

fn attack(id: i32) -> Output {
    Output {
        actions: vec![Action::Attack(id)],
        ..Output::default()
    }
}

#[test]
fn swinging_at_a_block_that_never_breaks_is_a_hang() {
    let w = world();
    let mut stall = Stall::default();
    let out = Output {
        digging: Some(BlockPos::new(1, 64, 0)),
        ..Output::default()
    };
    for tick in 0..DIG_STALL_TICKS {
        assert_eq!(stall.check(&out, &w, tick), None, "tick {tick}");
    }
    let hang = stall.check(&out, &w, DIG_STALL_TICKS).expect("a hang");
    assert!(hang.contains("without it breaking"), "{hang}");
    // A pause in the swinging starts the series over.
    assert_eq!(stall.check(&Output::default(), &w, 2000), None);
    assert_eq!(stall.check(&out, &w, 2001), None);
}

#[test]
fn attacks_that_never_hurt_are_a_hang_but_hits_are_not() {
    let mut w = world();
    let mut stall = Stall::default();
    // Every hit answered by a damage event: a long fight, no hang.
    for i in 0..3 * u64::from(ATTACK_STALL) {
        let tick = 10 + i * 12;
        assert_eq!(stall.check(&attack(7), &w, tick), None);
        w.tick = tick + 1;
        w.apply(&Event::Damage {
            entity: 7,
            source_cause: 0,
        });
    }
    // Then no hit shows any more.
    let start = 1000;
    for i in 0..u64::from(ATTACK_STALL) - 1 {
        assert_eq!(stall.check(&attack(7), &w, start + i * 12), None);
    }
    let hang = stall
        .check(&attack(7), &w, start + u64::from(ATTACK_STALL) * 12)
        .expect("a hang");
    assert!(hang.contains("zombie 7"), "{hang}");
    // Something that is not a living mob (a fireball knocked back) never counts.
    for i in 0..2 * u64::from(ATTACK_STALL) {
        assert_eq!(stall.check(&attack(99), &w, 2000 + i), None);
    }
}
