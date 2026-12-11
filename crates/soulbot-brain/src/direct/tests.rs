use serde_json::json;
use soulbot_net::BlockPos;
use soulbot_net::out::{ClickMode, Hand};

use super::{Direct, EntityRef, EquipSlot, METHODS, format_uuid, parse_uuid};

fn parse(method: &str, p: &serde_json::Value) -> Result<Option<Direct>, String> {
    Direct::parse(method, p)
}

#[test]
fn every_method_parses_with_its_parameters() {
    let full = json!({
        "x": 1.5, "y": 64, "z": -3.2, "entity": 7, "item": "stone", "slot": 3,
        "index": 0, "direction": "up", "forward": 1
    });
    for m in METHODS {
        let d = parse(m, &full).unwrap_or_else(|e| panic!("{m}: {e}"));
        assert!(d.is_some(), "{m} is not parsed");
    }
    assert_eq!(parse("status", &json!({})).unwrap(), None);
}

#[test]
fn parses_positions_entities_and_items() {
    assert_eq!(
        parse("break_block", &json!({"x": 1.5, "y": 64, "z": -3.2})).unwrap(),
        Some(Direct::BreakBlock(BlockPos::new(1, 64, -4)))
    );
    assert_eq!(
        parse("attack", &json!({"type": "minecraft:zombie"})).unwrap(),
        Some(Direct::Attack(EntityRef::Nearest(
            soulbot_data::entity_type("zombie").unwrap()
        )))
    );
    assert_eq!(
        parse("use_on_entity", &json!({"player": "Alex", "hand": "off"})).unwrap(),
        Some(Direct::UseOnEntity {
            target: EntityRef::Player("Alex".into()),
            hand: Hand::Off,
            item: None
        })
    );
    assert_eq!(
        parse("equip", &json!({"item": "iron_helmet", "slot": "head"})).unwrap(),
        Some(Direct::Equip {
            item: soulbot_data::item("iron_helmet").unwrap(),
            to: EquipSlot::Armor
        })
    );
    assert_eq!(
        parse("click_slot", &json!({"slot": 36, "mode": "shift"})).unwrap(),
        Some(Direct::ClickSlot {
            slot: 36,
            button: 0,
            mode: ClickMode::QuickMove
        })
    );
}

#[test]
fn rejects_bad_parameters() {
    assert!(parse("break_block", &json!({"x": 1, "y": 2})).is_err());
    assert!(
        parse(
            "place_block",
            &json!({"x": 1, "y": 2, "z": 3, "item": "nope"})
        )
        .is_err()
    );
    assert!(parse("attack", &json!({})).is_err());
    assert!(parse("attack", &json!({"entity": "zz"})).is_err());
    assert!(parse("select_slot", &json!({"slot": 9})).is_err());
    assert!(parse("move", &json!({"ticks": 1_000_000})).is_err());
    assert!(parse("swim", &json!({"direction": "sideways"})).is_err());
    assert!(parse("use_item", &json!({"hand": "left"})).is_err());
    assert!(parse("break_block", &json!({"x": 1e12, "y": 2, "z": 3})).is_err());
}

#[test]
fn uuids_round_trip() {
    let s = "0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9";
    let u = parse_uuid(s).unwrap();
    assert_eq!(format_uuid(u), s);
    assert_eq!(parse_uuid(&s.replace('-', "")), Some(u));
    assert_eq!(parse_uuid("1234"), None);
    assert_eq!(
        EntityRef::parse(&json!({"entity": s})).unwrap(),
        EntityRef::Uuid(u)
    );
}
