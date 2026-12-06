use serde_json::json;

use super::*;

fn facts(items: &[(&'static str, u32)]) -> Facts {
    Facts {
        items: items.to_vec(),
        free_slots: 30,
        overworld: true,
        ..Facts::default()
    }
}

const IRON: [(&str, u32); 6] = [
    ("iron_pickaxe", 1),
    ("iron_sword", 1),
    ("iron_chestplate", 1),
    ("iron_leggings", 1),
    ("iron_helmet", 1),
    ("iron_boots", 1),
];

#[test]
fn same_seed_same_choices() {
    let f = facts(&[("stone_pickaxe", 1)]);
    let h = History {
        round: 3,
        recent: vec!["gear_iron".to_owned()],
        ..History::default()
    };
    for seed in 0..50 {
        assert_eq!(choose(seed, &f, &h), choose(seed, &f, &h));
    }
}

#[test]
fn most_bots_gear_up_first_some_do_something_else() {
    let f = facts(&[]);
    let h = History::default();
    let gear = (0..1000u64)
        .filter(|&s| choose(s, &f, &h).id == "gear_iron")
        .count();
    assert!((700..=900).contains(&gear), "{gear} of 1000 gear up first");
    // An opener is never repeated at once: the next round gears up.
    for seed in 0..200 {
        let first = choose(seed, &f, &h);
        if first.id != "gear_iron" {
            assert!(first.why.starts_with("seeded opener"));
            let after = History {
                round: 1,
                recent: vec![first.id.to_owned()],
                ..History::default()
            };
            assert_eq!(choose(seed, &f, &after).id, "gear_iron");
        }
    }
}

#[test]
fn gear_why_names_missing_pieces() {
    let c = choose(
        7,
        &facts(&IRON[..4]),
        &History {
            round: 2,
            ..History::default()
        },
    );
    assert_eq!(c.id, "gear_iron");
    assert_eq!(c.why, "missing: iron_helmet, iron_boots");
    assert_eq!(c.spec, json!({"type": "gear", "tier": "iron"}));
}

#[test]
fn nether_only_with_iron_gear_and_food() {
    let mut f = facts(&[("stone_pickaxe", 1), ("stone_sword", 1)]);
    f.blocks = vec!["nether_portal"];
    f.food_points = 30;
    let h = |round| History {
        round,
        recent: vec!["gear_iron".to_owned()],
        ..History::default()
    };
    for seed in 0..300 {
        assert_ne!(choose(seed, &f, &h(5)).id, "nether");
    }
    let mut geared = f.clone();
    geared.items.extend(IRON);
    assert!((0..300).any(|s| choose(s, &geared, &h(5)).id == "nether"));
    geared.food_points = 4;
    assert!((0..300).all(|s| choose(s, &geared, &h(5)).id != "nether"));
}

#[test]
fn travel_goes_far_and_never_twice_in_a_row() {
    let mut f = facts(&IRON);
    f.items.push(("diamond_pickaxe", 1));
    let h = History {
        round: 4,
        recent: vec!["travel".to_owned()],
        ..History::default()
    };
    for seed in 0..200 {
        let c = choose(seed, &f, &h);
        assert_ne!(c.id, "travel");
        let fresh = History {
            round: 4,
            ..History::default()
        };
        let c = choose(seed, &f, &fresh);
        if c.id == "travel" {
            assert!(c.spec["distance"].as_u64().is_some_and(|d| d >= 300));
        }
    }
}

#[test]
fn better_tiers_count_as_owned() {
    let items = [("diamond_pickaxe", 1), ("red_bed", 1), ("torch", 9)];
    assert!(has_piece(&items, 0, "iron_pickaxe"));
    assert!(has_piece(&items, 0, "stone_pickaxe"));
    assert!(!has_piece(&items, 0, "netherite_pickaxe"));
    assert!(has_piece(&items, 0, "white_bed"));
    assert!(has_piece(&items, 0, "torch"));
    assert!(!has_piece(&items, 0, "iron_sword"));
    assert!(!has_piece(&items, 11, "food"));
    assert!(has_piece(&items, 12, "food"));
}

#[test]
fn seed_reaches_nested_careers() {
    let mut spec = json!({"type": "chat", "goal": {"type": "career"}});
    seed_spec(&mut spec, 42);
    assert_eq!(spec["goal"]["seed"], json!(42));
    let mut given = json!({"type": "career", "seed": 1});
    seed_spec(&mut given, 42);
    assert_eq!(given["seed"], json!(1));
}

#[test]
fn career_progress_round_trips() {
    let registry = GoalRegistry::default();
    let mut g = registry
        .create(&json!({"type": "career", "seed": 5}))
        .unwrap();
    let saved = json!({
        "round": 3,
        "done": {"gear_iron": 1},
        "failed": {},
        "recent": ["gear_iron", "travel"],
        "current": {"id": "travel", "spec": {"type": "travel", "distance": 400, "heading": 90},
                    "why": "x", "ticks": 9000, "progress": {"start": [10, 20], "heading": 90.0}},
    });
    g.resume(&saved);
    let p = g.progress().unwrap();
    assert_eq!(p["round"], json!(3));
    assert_eq!(p["recent"], json!(["gear_iron", "travel"]));
    assert_eq!(p["current"]["progress"]["start"], json!([10, 20]));
    assert!(g.name().starts_with("career: travel 0/400"));
}
