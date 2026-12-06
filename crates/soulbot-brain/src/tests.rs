use std::sync::Arc;

use serde_json::json;
use soulbot_data::GameData;
use soulbot_net::{ItemStack, Session};
use soulbot_physics::Body;
use soulbot_trace::Rng;
use soulbot_world::{SectionPool, World, slot};

use crate::goals::parse_spec;
use crate::planner::{Next, next_step};
use crate::{Ctx, GoalRegistry, Output};

fn item(name: &str) -> u16 {
    soulbot_data::item(name).unwrap()
}

fn world_with(items: &[(&str, i32)]) -> World {
    let data = GameData::load().unwrap();
    let mut w = World::new(data, SectionPool::new(), Session::default());
    for (i, (name, count)) in items.iter().enumerate() {
        w.inventory
            .set(slot::HOTBAR + i, ItemStack::new(item(name), *count));
    }
    w
}

fn plan(world: &World, want: &str, count: u32) -> Next {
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
        head: None,
    };
    next_step(&ctx, item(want), count)
}

#[test]
fn short_specs_parse() {
    assert_eq!(
        parse_spec("obtain:iron_ingot:3").unwrap(),
        json!({"type": "obtain", "item": "iron_ingot", "count": 3})
    );
    assert_eq!(
        parse_spec("goto:10,64,-5").unwrap(),
        json!({"type": "goto", "x": 10, "y": 64, "z": -5})
    );
    assert_eq!(parse_spec("follow:Alex").unwrap()["player"], "Alex");
    assert_eq!(parse_spec(r#"{"type":"idle"}"#).unwrap()["type"], "idle");
}

#[test]
fn registry_builds_goals_and_rejects_bad_specs() {
    let r = GoalRegistry::default();
    for spec in [
        "idle",
        "obtain:bread:2",
        "mine:oak_log:4",
        "kill:zombie:1",
        "follow:Alex",
        "goto:1,2,3",
        "build:wall:cobblestone:3",
        "fish:2",
        "chat",
        "explore",
        "travel:600",
        "gear:iron",
        "career",
    ] {
        r.create(&parse_spec(spec).unwrap()).unwrap();
    }
    assert!(
        r.create(&json!({"type": "obtain", "item": "no_such_item"}))
            .is_err()
    );
    assert!(r.create(&json!({"type": "no_such_goal"})).is_err());
    let seq = json!({"type": "sequence", "goals": [{"type": "idle"}, {"type": "obtain", "item": "stick"}]});
    assert!(r.create(&seq).unwrap().name().starts_with("sequence"));
    let chat = json!({"type": "chat", "goal": {"type": "explore"}});
    assert!(
        r.create(&chat)
            .unwrap()
            .name()
            .starts_with("chat: explore far")
    );
    // `come here` builds the target from a player's position (decimals).
    assert!(
        r.create(&json!({"type": "goto", "x": -4.5, "y": 80.0, "z": 0.5}))
            .is_ok()
    );
}

#[test]
fn planner_has_what_is_in_the_inventory() {
    let w = world_with(&[("stick", 4)]);
    assert!(matches!(plan(&w, "stick", 4), Next::Have));
}

#[test]
fn planner_crafts_from_the_inventory() {
    let w = world_with(&[("oak_log", 1)]);
    match plan(&w, "oak_planks", 4) {
        Next::Do(s) => assert!(s.name().contains("craft oak_planks"), "{}", s.name()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn planner_explores_when_nothing_is_known() {
    // An empty world: logs are needed for planks and none is in sight.
    let w = world_with(&[]);
    match plan(&w, "crafting_table", 1) {
        Next::Do(s) => assert_eq!(s.name(), "explore"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn reflex_switches_parse() {
    use crate::reflex::{Kind, Switches};
    let all = Switches::ALL;
    assert_eq!(all.apply(&json!(false)).unwrap(), Switches::NONE);
    assert_eq!(all.apply(&json!("none")).unwrap(), Switches::NONE);
    let only = all.apply(&json!("respawn,eat")).unwrap();
    assert_eq!(only.names(), vec!["respawn", "eat"]);
    assert_eq!(all.apply(&json!(["respawn", "eat"])).unwrap(), only);
    let without = all.apply(&json!("-fight,-flee")).unwrap();
    assert!(!without.is_on(Kind::Fight) && !without.is_on(Kind::Flee));
    assert!(without.is_on(Kind::Eat));
    assert_eq!(all.apply(&json!("all,-fight,-flee")).unwrap(), without);
    let changed = only.apply(&json!({"eat": false, "pickup": true})).unwrap();
    assert_eq!(changed.names(), vec!["respawn", "pickup"]);
    assert!(all.apply(&json!("fly")).is_err());
    assert!(all.apply(&json!({"eat": 1})).is_err());
    for k in Kind::ALL {
        assert_eq!(Kind::from_name(k.name()), Some(k));
    }
}

#[test]
fn looking_straight_down_keeps_the_yaw() {
    let body = Body {
        yaw: 63.0,
        ..Body::default()
    };
    let mut out = Output::default();
    let eye = body.eye();
    // A target right below the eyes (a pillar or a drop onto the block below): no new yaw.
    out.look_at(&body, [eye[0] + 1e-9, eye[1] - 2.0, eye[2] - 1e-9]);
    let (yaw, pitch) = out.look.unwrap();
    assert!((yaw - 63.0).abs() < 1e-4, "{yaw}");
    assert!(pitch > 80.0, "{pitch}");
    out.look_at(&body, [eye[0] + 3.0, eye[1], eye[2]]);
    assert!((out.look.unwrap().0 + 90.0).abs() < 1e-3);
}
