use std::sync::Arc;

use serde_json::json;
use soulbot_data::GameData;
use soulbot_net::{BlockPos, Event, ItemStack, Session};
use soulbot_physics::Body;
use soulbot_trace::Rng;
use soulbot_world::{SectionPool, World, slot};

use crate::goals::parse_spec;
use crate::planner::{Next, next_step};
use crate::skills::{Digger, Explore};
use crate::{Ctx, GoalRegistry, Output, Skill, Status};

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
        avoid: &[],
        avoid_mobs: &[],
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

/// An empty (air) world around the origin: chunks -2..=2, with `blocks` set.
fn air_world(blocks: &[(BlockPos, &str)]) -> World {
    let mut w = world_with(&[]);
    // Per section: block count, fluid count, single-value blocks (air), single-value biomes.
    let sections = [0u8, 0, 0, 0, 0, 0, 0, 0].repeat(24);
    for x in -2..=2 {
        for z in -2..=2 {
            w.apply(&Event::Chunk {
                x,
                z,
                sections: sections.clone(),
            });
        }
    }
    for (p, name) in blocks {
        let b = soulbot_data::block(name).unwrap();
        w.set_block(*p, soulbot_data::BlockId(b).default_state().0);
    }
    w
}

/// Stone from y=60 up to `top` in a 16x16 square around the origin.
fn ground(top: i32) -> Vec<(BlockPos, &'static str)> {
    let mut v = Vec::new();
    for x in -8..8 {
        for z in -8..8 {
            for y in 60..=top {
                v.push((BlockPos::new(x, y, z), "stone"));
            }
        }
    }
    v
}

fn with_ctx<R>(
    world: &World,
    body: &Body,
    tick: u64,
    avoid: &[(BlockPos, u64)],
    f: impl FnOnce(&mut Ctx<'_>) -> R,
) -> R {
    let mut rng = Rng::new(1);
    let mut out = Output::default();
    let data = Arc::clone(&world.data);
    let mut ctx = Ctx {
        world,
        body,
        data: &data,
        rng: &mut rng,
        tick,
        out: &mut out,
        keep: &[],
        avoid,
        avoid_mobs: &[],
        head: None,
    };
    f(&mut ctx)
}

fn body_at(world: &mut World, pos: [f64; 3]) -> Body {
    world.player.pos = pos;
    Body {
        pos,
        on_ground: true,
        ..Body::default()
    }
}

#[test]
fn grass_hiding_a_block_is_dug_not_skipped() {
    // Grass has no collision but stops the view ray: it must really be dug, else the bot
    // "clears" it every tick forever.
    let mut blocks = ground(64);
    blocks.push((BlockPos::new(0, 65, 2), "short_grass"));
    let mut w = air_world(&blocks);
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let mut d = Digger::new(BlockPos::new(0, 65, 2));
    let status = with_ctx(&w, &body, 1, &[], |ctx| d.tick(ctx));
    assert_eq!(status, Status::Running);
}

#[test]
fn planner_leaves_a_block_it_failed_to_reach() {
    let mut blocks = ground(64);
    blocks.retain(|(p, _)| p.y < 64 || p.x.abs() > 4 || p.z.abs() > 4);
    let mut w = air_world(&blocks);
    w.inventory
        .set(slot::HOTBAR, ItemStack::new(item("wooden_pickaxe"), 1));
    let body = body_at(&mut w, [0.5, 64.0, 0.5]);
    let first = with_ctx(&w, &body, 1, &[], |ctx| {
        next_step(ctx, item("cobblestone"), 1)
    });
    let Next::Do(s) = first else {
        panic!("expected a step, got {first:?}")
    };
    let skipped = s.target().expect("mining a block");
    let avoid = [(skipped, 100)];
    let next = with_ctx(&w, &body, 1, &avoid, |ctx| {
        next_step(ctx, item("cobblestone"), 1)
    });
    let Next::Do(s) = next else {
        panic!("expected a step, got {next:?}")
    };
    let other = s.target().expect("mining a block");
    assert_ne!(other, skipped);
    // Once the time is up, the nearest block is fine again.
    let later = with_ctx(&w, &body, 200, &avoid, |ctx| {
        next_step(ctx, item("cobblestone"), 1)
    });
    let Next::Do(s) = later else {
        panic!("expected a step, got {later:?}")
    };
    assert_eq!(s.target(), Some(skipped));
}

#[test]
fn a_short_explore_leg_walks_off() {
    let mut w = air_world(&ground(64));
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let data = Arc::clone(&w.data);
    // Every direction: the leg's goal is never where the bot already stands.
    for seed in 0..32 {
        let mut rng = Rng::new(seed);
        let mut out = Output::default();
        let mut ctx = Ctx {
            world: &w,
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
        let mut e = Explore::surface(8, 1);
        for t in 1..6 {
            ctx.tick = t;
            let status = e.tick(&mut ctx);
            assert_eq!(
                status,
                Status::Running,
                "seed {seed}: ended at tick {t} unmoved"
            );
        }
    }
}

#[test]
fn shut_in_weak_bot_holds_instead_of_fleeing() {
    // A two-deep hole in the ground, a zombie up on the surface.
    let mut blocks = ground(66);
    blocks.retain(|(p, _)| !(p.x == 0 && p.z == 0 && p.y >= 65));
    let mut w = air_world(&blocks);
    w.player.health = 3.0;
    w.player.food = 20;
    w.inventory
        .set(slot::HOTBAR, ItemStack::new(item("cobblestone"), 16));
    w.apply(&Event::AddEntity {
        id: 7,
        uuid: 7,
        kind: soulbot_data::entity_type("zombie").unwrap(),
        pos: [6.5, 67.0, 0.5],
        data: 0,
        yaw: 0.0,
    });
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let want = with_ctx(&w, &body, 100, &[], |ctx| {
        crate::reflex::Reflexes::default().wanted(ctx, None)
    });
    assert!(matches!(want, Some(crate::reflex::Want::Hold)), "{want:?}");
}

#[test]
fn a_zombie_in_a_cave_far_below_is_no_hopeless_fight() {
    let mut w = air_world(&ground(64));
    w.player.health = 20.0;
    w.player.food = 20;
    w.inventory
        .set(slot::HOTBAR, ItemStack::new(item("stone_sword"), 1));
    w.apply(&Event::AddEntity {
        id: 7,
        uuid: 7,
        kind: soulbot_data::entity_type("zombie").unwrap(),
        pos: [3.5, 51.0, 0.5],
        data: 0,
        yaw: 0.0,
    });
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let odds = with_ctx(&w, &body, 100, &[], |ctx| {
        crate::skills::assess::assess(ctx)
    });
    assert!(odds.ratio < 1.0, "{odds:?}");
}

#[test]
fn rare_drops_are_not_hunted() {
    // A zombie drops a carrot only now and then: no way to get carrots.
    let mut w = air_world(&ground(64));
    w.apply(&Event::AddEntity {
        id: 7,
        uuid: 7,
        kind: soulbot_data::entity_type("zombie").unwrap(),
        pos: [3.5, 65.0, 0.5],
        data: 0,
        yaw: 0.0,
    });
    w.apply(&Event::AddEntity {
        id: 8,
        uuid: 8,
        kind: soulbot_data::entity_type("cow").unwrap(),
        pos: [6.5, 65.0, 0.5],
        data: 0,
        yaw: 0.0,
    });
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let carrot = with_ctx(&w, &body, 1, &[], |ctx| {
        crate::planner::probe(ctx, item("carrot"), 1)
    });
    assert!(matches!(carrot, Next::Impossible(_)), "{carrot:?}");
    let beef = with_ctx(&w, &body, 1, &[], |ctx| {
        crate::planner::probe(ctx, item("beef"), 1)
    });
    let Next::Do(s) = beef else {
        panic!("expected a hunt, got {beef:?}")
    };
    assert_eq!(s.name(), "fight 8");
}

#[test]
fn chance_drops_are_mined_when_nothing_drops_them_for_sure() {
    // Flint comes from gravel only now and then: gravel is dug until it drops.
    let mut blocks = ground(64);
    blocks.push((BlockPos::new(3, 65, 0), "gravel"));
    let mut w = air_world(&blocks);
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let flint = with_ctx(&w, &body, 1, &[], |ctx| next_step(ctx, item("flint"), 1));
    let Next::Do(s) = flint else {
        panic!("expected a step, got {flint:?}")
    };
    assert_eq!(s.target(), Some(BlockPos::new(3, 65, 0)));
}

#[test]
fn planner_leaves_blocks_under_water() {
    // A pool over the stone around the bot, dry stone only at the edge (x = -8); a second
    // layer below, so no block is over a drop.
    let mut blocks: Vec<_> = ground(64)
        .into_iter()
        .filter(|(p, _)| p.y == 63 || (p.y == 64 && (p.x != 0 || p.z != 0)))
        .collect();
    for x in -7..8 {
        for z in -8..8 {
            if x != 0 || z != 0 {
                blocks.push((BlockPos::new(x, 65, z), "water"));
            }
        }
    }
    blocks.push((BlockPos::new(0, 65, 0), "oak_planks"));
    let mut w = air_world(&blocks);
    w.inventory
        .set(slot::HOTBAR, ItemStack::new(item("wooden_pickaxe"), 1));
    let body = body_at(&mut w, [0.5, 66.0, 0.5]);
    let next = with_ctx(&w, &body, 1, &[], |ctx| {
        next_step(ctx, item("cobblestone"), 1)
    });
    let Next::Do(s) = next else {
        panic!("expected a step, got {next:?}")
    };
    let target = s.target().expect("mining a block");
    assert_eq!(target.x, -8, "{target:?} is under water");
}

#[test]
fn planner_leaves_floor_blocks_over_lava() {
    // A one-block floor over a lava sea (the Nether), solid below only at the edge (x = -8):
    // a block whose hole would open onto the lava is left alone.
    let mut blocks: Vec<_> = ground(64)
        .into_iter()
        .filter(|(p, _)| p.y == 64 || (p.y == 63 && p.x == -8))
        .collect();
    for x in -7..8 {
        for z in -8..8 {
            blocks.push((BlockPos::new(x, 63, z), "lava"));
        }
    }
    let mut w = air_world(&blocks);
    w.inventory
        .set(slot::HOTBAR, ItemStack::new(item("wooden_pickaxe"), 1));
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let next = with_ctx(&w, &body, 1, &[], |ctx| {
        next_step(ctx, item("cobblestone"), 1)
    });
    let Next::Do(s) = next else {
        panic!("expected a step, got {next:?}")
    };
    let target = s.target().expect("mining a block");
    assert_eq!(target.x, -8, "{target:?} is over the lava");
}

#[test]
fn a_recipe_is_only_started_when_every_ingredient_has_a_way() {
    // Logs for the bowl, but no beetroots anywhere: no soup, so no bowl either.
    let mut blocks = ground(64);
    for y in 65..69 {
        blocks.push((BlockPos::new(3, y, 3), "oak_log"));
    }
    let mut w = air_world(&blocks);
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let soup = with_ctx(&w, &body, 1, &[], |ctx| {
        crate::planner::probe(ctx, item("beetroot_soup"), 1)
    });
    assert!(matches!(soup, Next::Impossible(_)), "{soup:?}");
    let bowl = with_ctx(&w, &body, 1, &[], |ctx| {
        crate::planner::probe(ctx, item("bowl"), 1)
    });
    assert!(matches!(bowl, Next::Do(_)), "{bowl:?}");
}

#[test]
fn a_dig_that_fails_after_it_started_is_aborted_and_the_arm_stops() {
    // Stone dug by hand, then the bot is knocked out of reach: the dig must end with an
    // abort, and the output no longer says it digs (else the arm swings on forever).
    let target = BlockPos::new(0, 65, 2);
    let mut blocks = ground(64);
    blocks.push((target, "stone"));
    let mut w = air_world(&blocks);
    let near = body_at(&mut w, [0.5, 65.0, 0.5]);
    let far = Body {
        pos: [0.5, 65.0, -6.5],
        on_ground: true,
        ..Body::default()
    };
    let data = Arc::clone(&w.data);
    let mut rng = Rng::new(1);
    let mut d = Digger::new(target);
    let mut tick = |d: &mut Digger, body: &Body, tick: u64| {
        let mut out = Output::default();
        let mut ctx = Ctx {
            world: &w,
            body,
            data: &data,
            rng: &mut rng,
            tick,
            out: &mut out,
            keep: &[],
            avoid: &[],
            avoid_mobs: &[],
            head: None,
        };
        let status = d.tick(&mut ctx);
        (status, out)
    };
    let mut t = 1;
    while !d.started() {
        assert!(t < 40, "the dig never started");
        assert_eq!(tick(&mut d, &near, t).0, Status::Running);
        t += 1;
    }
    let (status, out) = tick(&mut d, &near, t);
    assert_eq!(status, Status::Running);
    assert_eq!(out.digging, Some(target), "the arm swings while it digs");
    let (status, out) = tick(&mut d, &far, t + 1);
    assert!(matches!(status, Status::Failed(_)), "{status:?}");
    assert_eq!(out.digging, None);
    assert!(out.actions.iter().any(|a| matches!(
        a,
        crate::Action::Dig {
            action: soulbot_net::out::DigAction::Abort,
            pos,
            ..
        } if *pos == target
    )));
}

// Survival guards: each failure class of bots that did not survive like players.

fn zone(from: BlockPos, to: BlockPos, name: &'static str) -> Vec<(BlockPos, &'static str)> {
    let mut v = Vec::new();
    for x in from.x..=to.x {
        for y in from.y..=to.y {
            for z in from.z..=to.z {
                v.push((BlockPos::new(x, y, z), name));
            }
        }
    }
    v
}

fn brain_tick(brain: &mut crate::Brain, world: &World, body: &Body, tick: u64) -> Output {
    let mut rng = Rng::new(1);
    let mut out = Output::default();
    let data = Arc::clone(&world.data);
    let mut ctx = Ctx {
        world,
        body,
        data: &data,
        rng: &mut rng,
        tick,
        out: &mut out,
        keep: &[],
        avoid: &[],
        avoid_mobs: &[],
        head: None,
    };
    brain.tick(&mut ctx);
    out
}

#[test]
fn low_health_stops_the_work_to_recover_and_goes_back_healed() {
    let mut w = air_world(&ground(64));
    w.player.health = 6.0;
    w.player.food = 20;
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let goal = GoalRegistry::default()
        .create(&parse_spec("obtain:cobblestone:1").unwrap())
        .unwrap();
    let mut brain = crate::Brain::new(goal);
    let out = brain_tick(&mut brain, &w, &body, 1);
    assert!(
        brain.goal_name().contains("first: recover health"),
        "{} {:?}",
        brain.goal_name(),
        out.decisions
    );
    w.player.health = 16.0;
    // The rest in progress ends, then the healed bot goes back to its work.
    for t in 2..=200 {
        brain_tick(&mut brain, &w, &body, t);
    }
    assert!(
        !brain.goal_name().contains("recover"),
        "{}",
        brain.goal_name()
    );
}

#[test]
fn under_a_roof_the_bot_swims_to_air_instead_of_drowning() {
    // Water under a stone roof; the only air is up through a hole three blocks away.
    let mut blocks = ground(60);
    blocks.extend(zone(
        BlockPos::new(-6, 61, -6),
        BlockPos::new(6, 63, 6),
        "water",
    ));
    blocks.extend(zone(
        BlockPos::new(-6, 64, -6),
        BlockPos::new(6, 64, 6),
        "stone",
    ));
    let mut w = air_world(&blocks);
    w.set_block(BlockPos::new(3, 64, 0), 0);
    w.player.air = 60;
    let mut body = body_at(&mut w, [0.5, 62.0, 0.5]);
    body.on_ground = false;
    body.in_water = true;
    body.eyes_in_water = true;
    assert_eq!(
        crate::reflex::nearest_air(&w, BlockPos::new(0, 63, 0)),
        Some(BlockPos::new(3, 64, 0))
    );
    let (name, forward) = with_ctx(&w, &body, 100, &[], |ctx| {
        let want = crate::reflex::Reflexes::default().wanted(ctx, None);
        let mut s = want.expect("the air reflex").into_skill();
        assert_eq!(s.tick(ctx), Status::Running);
        (s.name(), ctx.out.controls.forward)
    });
    assert!(name.contains("swim to air at"), "{name}");
    assert!(forward > 0.5, "{forward}");
}

/// A bot behind a wall, a skeleton on the other side.
fn standoff_world(health: f32, food: i32) -> (World, Body) {
    let mut blocks = ground(64);
    blocks.extend(zone(
        BlockPos::new(2, 65, -4),
        BlockPos::new(2, 67, 4),
        "stone",
    ));
    let mut w = air_world(&blocks);
    w.player.health = health;
    w.player.food = food;
    w.apply(&Event::AddEntity {
        id: 7,
        uuid: 7,
        kind: soulbot_data::entity_type("skeleton").unwrap(),
        pos: [8.5, 65.0, 0.5],
        data: 0,
        yaw: 0.0,
    });
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    (w, body)
}

#[test]
fn a_standoff_with_a_shooter_ends_by_leaving_its_range() {
    let (w, body) = standoff_world(3.0, 20);
    let mut d = crate::skills::Disengage::new(7);
    with_ctx(&w, &body, 100, &[], |ctx| {
        assert_eq!(d.tick(ctx), Status::Running);
    });
    assert!(d.name().contains("take cover"), "{}", d.name());
    // A minute in cover without healing: the skeleton is not going anywhere.
    let note = with_ctx(&w, &body, 100 + 1300, &[], |ctx| {
        assert_eq!(d.tick(ctx), Status::Running);
        ctx.out.notes.join("; ")
    });
    assert!(note.contains("standoff"), "{note}");
    assert!(d.name().contains("run from"), "{}", d.name());
}

#[test]
fn a_hurt_bot_in_cover_eats() {
    let (mut w, body) = standoff_world(3.0, 14);
    w.inventory
        .set(slot::HOTBAR, ItemStack::new(item("bread"), 4));
    let mut d = crate::skills::Disengage::new(7);
    let actions = with_ctx(&w, &body, 100, &[], |ctx| {
        assert_eq!(d.tick(ctx), Status::Running);
        ctx.out.actions.clone()
    });
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, crate::Action::UseItem(_))),
        "{actions:?}"
    );
}

/// A goal that repeats a step without any effect.
#[derive(Debug)]
struct Spin;

impl crate::Goal for Spin {
    fn name(&self) -> String {
        "spin".to_owned()
    }

    fn next(&mut self, _ctx: &mut Ctx<'_>) -> crate::Plan {
        crate::Plan::Skill(Box::new(crate::skills::Wait::new(40, "spin")))
    }

    fn expects_progress(&self) -> bool {
        true
    }
}

#[test]
fn a_goal_without_progress_tries_another_place_then_gives_up() {
    let mut w = air_world(&ground(64));
    // A food reserve carried (no reserve run in between).
    w.inventory
        .set(slot::HOTBAR, ItemStack::new(item("cooked_beef"), 4));
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let mut brain = crate::Brain::new(Box::new(Spin));
    let mut moved_at = None;
    for t in 1..=3 * crate::progress::STALL {
        let out = brain_tick(&mut brain, &w, &body, t);
        if moved_at.is_none()
            && out
                .decisions
                .iter()
                .any(|d| d.contains("trying another place"))
        {
            moved_at = Some(t);
        }
        if !matches!(brain.state, crate::GoalState::Active) {
            break;
        }
    }
    let moved = moved_at.expect("another place tried");
    assert!(
        (crate::progress::STALL..crate::progress::STALL + 40).contains(&moved),
        "{moved}"
    );
    match &brain.state {
        crate::GoalState::Failed { reason, tick } => {
            assert!(reason.contains("no progress"), "{reason}");
            assert!(*tick >= 2 * crate::progress::STALL, "{tick}");
        }
        s => panic!("{s:?}"),
    }
}

/// A way that swims on purpose and never ends (a long swim to the shore).
#[derive(Debug)]
struct Swim;

impl Skill for Swim {
    fn name(&self) -> String {
        "swim".to_owned()
    }

    fn tick(&mut self, _ctx: &mut Ctx<'_>) -> Status {
        Status::Running
    }

    fn holds_breath(&self) -> bool {
        true
    }
}

#[derive(Debug)]
struct SwimGoal;

impl crate::Goal for SwimGoal {
    fn name(&self) -> String {
        "swim".to_owned()
    }

    fn next(&mut self, _ctx: &mut Ctx<'_>) -> crate::Plan {
        crate::Plan::Skill(Box::new(Swim))
    }
}

#[test]
fn a_swim_dips_under_without_restarting_but_surfaces_before_the_air_runs_out() {
    // Before, every dip under water dropped the way to the shore and planned it again (an
    // exploration every two seconds); the server's air value never came down (none sent).
    let mut w = air_world(&ground(60));
    let mut body = body_at(&mut w, [0.5, 61.0, 0.5]);
    let mut brain = crate::Brain::new(Box::new(SwimGoal));
    // The swim starts at the surface, then the head dips under.
    brain_tick(&mut brain, &w, &body, 1);
    body.in_water = true;
    body.eyes_in_water = true;
    let mut surfaced = None;
    for t in 2..=260 {
        let out = brain_tick(&mut brain, &w, &body, t);
        if out.decisions.iter().any(|d| d.starts_with("reflex air")) {
            surfaced = Some(t);
            break;
        }
    }
    let t = surfaced.expect("surfaces in time");
    let used = soulbot_world::MAX_AIR - crate::LOW_AIR;
    assert!((u64::try_from(used).unwrap()..=212).contains(&t), "{t}");
}

// Night, food reserve and a full inventory: what players do before it goes wrong.

#[test]
fn nightfall_without_armour_stops_the_outdoor_work_for_a_shelter() {
    let mut w = air_world(&zone(
        BlockPos::new(-8, 58, -8),
        BlockPos::new(7, 64, 7),
        "dirt",
    ));
    w.player.food = 20;
    w.inventory
        .set(slot::HOTBAR, ItemStack::new(item("cooked_beef"), 8));
    w.day_time = 12_100;
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let goal = || {
        GoalRegistry::default()
            .create(&parse_spec("obtain:oak_log:4").unwrap())
            .unwrap()
    };
    let mut brain = crate::Brain::new(goal());
    let out = brain_tick(&mut brain, &w, &body, 1);
    assert!(
        brain.goal_name().contains("first: shelter for the night"),
        "{} {:?}",
        brain.goal_name(),
        out.decisions
    );
    // The shelter digs in where the bot stands (dirt below).
    assert!(
        out.decisions.iter().any(|d| d.contains("start shelter")),
        "{:?}",
        out.decisions
    );
    brain_tick(&mut brain, &w, &body, 2);
    assert!(
        brain.activity().starts_with("shelter"),
        "{}",
        brain.activity()
    );

    // Armoured, it works on through the night.
    let armour = [(1, "iron_chestplate"), (2, "iron_leggings")];
    for (i, a) in armour {
        w.inventory.set(slot::ARMOR + i, ItemStack::new(item(a), 1));
    }
    let mut brain = crate::Brain::new(goal());
    brain_tick(&mut brain, &w, &body, 1);
    assert!(
        !brain.goal_name().contains("night"),
        "{}",
        brain.goal_name()
    );
    for (i, _) in armour {
        w.inventory.set(slot::ARMOR + i, ItemStack::EMPTY);
    }

    // Under a roof (a cave, a mine) the work goes on too.
    let stone = soulbot_data::BlockId(soulbot_data::block("stone").unwrap())
        .default_state()
        .0;
    let air = soulbot_data::BlockId(soulbot_data::block("air").unwrap())
        .default_state()
        .0;
    let roof = zone(BlockPos::new(-2, 70, -2), BlockPos::new(2, 70, 2), "stone");
    for (p, _) in &roof {
        w.set_block(*p, stone);
    }
    let mut brain = crate::Brain::new(goal());
    brain_tick(&mut brain, &w, &body, 1);
    assert!(
        !brain.goal_name().contains("night"),
        "{}",
        brain.goal_name()
    );
    for (p, _) in &roof {
        w.set_block(*p, air);
    }

    // By day nothing stops it.
    w.day_time = 6_000;
    let mut brain = crate::Brain::new(goal());
    brain_tick(&mut brain, &w, &body, 1);
    assert!(
        !brain.goal_name().contains("night"),
        "{}",
        brain.goal_name()
    );
}

#[test]
fn a_bot_low_on_food_tops_its_reserve_up_by_day_and_snacks_to_keep_healing() {
    let mut w = air_world(&ground(64));
    w.player.food = 20;
    w.day_time = 1_000;
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let goal = GoalRegistry::default()
        .create(&parse_spec("obtain:oak_log:4").unwrap())
        .unwrap();
    let mut brain = crate::Brain::new(goal);
    let out = brain_tick(&mut brain, &w, &body, 1);
    assert!(
        brain.goal_name().contains("first: food reserve"),
        "{} {:?}",
        brain.goal_name(),
        out.decisions
    );
    // With a reserve carried, no run.
    w.inventory
        .set(slot::HOTBAR, ItemStack::new(item("cooked_beef"), 4));
    let goal = GoalRegistry::default()
        .create(&parse_spec("obtain:oak_log:4").unwrap())
        .unwrap();
    let mut brain = crate::Brain::new(goal);
    brain_tick(&mut brain, &w, &body, 1);
    assert!(
        !brain.goal_name().contains("reserve"),
        "{}",
        brain.goal_name()
    );

    // A food bar of 15 with bread at hand: eaten now (no waste), so natural regeneration
    // keeps working; with steak only (8 points) the bar waits until it fits.
    w.player.food = 15;
    w.inventory
        .set(slot::HOTBAR, ItemStack::new(item("bread"), 4));
    let wants = |world: &World| {
        with_ctx(world, &body, 20, &[], |ctx| {
            crate::reflex::Reflexes::default()
                .wanted(ctx, None)
                .map(|w| w.kind())
        })
    };
    assert_eq!(wants(&w), Some(crate::reflex::Kind::Eat));
    w.inventory
        .set(slot::HOTBAR, ItemStack::new(item("cooked_beef"), 4));
    assert_eq!(wants(&w), None);
}

#[test]
fn raw_meat_cooks_into_the_better_food() {
    let w = world_with(&[]);
    assert_eq!(
        crate::hunger::cooked_form(&w.data, item("beef")),
        Some(item("cooked_beef"))
    );
    assert_eq!(crate::hunger::cooked_form(&w.data, item("bread")), None);
}

fn full_of(fill: &str, extra: &[(usize, &str, i32)]) -> World {
    let mut w = air_world(&ground(64));
    for s in slot::MAIN..slot::OFFHAND {
        w.inventory.set(s, ItemStack::new(item(fill), 64));
    }
    for &(s, name, n) in extra {
        w.inventory.set(s, ItemStack::new(item(name), n));
    }
    w
}

#[test]
fn a_craft_in_a_full_inventory_makes_room_first_and_spares_its_ingredients() {
    use crate::skills::{Craft, MakeRoom};
    let mut w = full_of("dirt", &[(slot::HOTBAR, "oak_planks", 2)]);
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let recipe = w
        .data
        .recipes_for(item("stick"))
        .find(|r| r.fits_inventory())
        .unwrap()
        .clone();
    let mut craft = Craft::new(recipe, 1);
    let mut thrown = None;
    for t in 1..20 {
        let actions = with_ctx(&w, &body, t, &[], |ctx| {
            craft.tick(ctx);
            ctx.out.actions.clone()
        });
        if let Some(crate::Action::Click {
            slot,
            mode: soulbot_net::out::ClickMode::Throw,
            ..
        }) = actions.first()
        {
            thrown = Some(*slot);
            break;
        }
    }
    let thrown = usize::try_from(thrown.expect("no room made")).unwrap();
    assert_eq!(w.inventory.get(thrown).item, item("dirt"));

    // The ingredients stay even when they are the cheapest stack.
    let w = full_of("dirt", &[(slot::HOTBAR, "gravel", 64)]);
    let mut room = MakeRoom::sparing(vec![item("dirt")]);
    let mut thrown = None;
    for t in 1..20 {
        let actions = with_ctx(&w, &body, t, &[], |ctx| {
            room.tick(ctx);
            ctx.out.actions.clone()
        });
        if let Some(crate::Action::Click { slot, .. }) = actions.first() {
            thrown = Some(*slot);
            break;
        }
    }
    assert_eq!(thrown, i16::try_from(slot::HOTBAR).ok());
}

#[test]
fn a_full_inventory_of_materials_goes_into_a_chest_and_junk_is_thrown() {
    use crate::skills::{Tidy, wants_tidy};
    let mut w = full_of("dirt", &[]);
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    assert!(with_ctx(&w, &body, 1, &[], |ctx| wants_tidy(ctx)));
    let mut materials = full_of("raw_iron", &[]);
    let chest = BlockPos::new(2, 65, 0);
    materials.set_block(
        chest,
        soulbot_data::BlockId(soulbot_data::block("chest").unwrap())
            .default_state()
            .0,
    );
    let mut tidy = Tidy::default();
    let body = body_at(&mut materials, [0.5, 65.0, 0.5]);
    let decisions = with_ctx(&materials, &body, 1, &[], |ctx| {
        tidy.tick(ctx);
        ctx.out.decisions.clone()
    });
    assert!(
        decisions
            .iter()
            .any(|d| d.contains(&format!("storing them at {chest}"))),
        "{decisions:?}"
    );
}

#[test]
fn an_idle_bot_leaves_its_gear_and_needs_alone() {
    // Armour in the hotbar would be put on and the night spent in a shelter by a working
    // bot; a remote-controlled idle bot does nothing of its own.
    let mut w = air_world(&ground(64));
    w.day_time = 13_000;
    w.player.food = 4;
    w.inventory
        .set(slot::HOTBAR, ItemStack::new(item("iron_helmet"), 1));
    let body = body_at(&mut w, [0.5, 65.0, 0.5]);
    let goal = GoalRegistry::default()
        .create(&parse_spec("idle").unwrap())
        .unwrap();
    let mut brain = crate::Brain::new(goal);
    for t in 1..=300 {
        let out = brain_tick(&mut brain, &w, &body, t);
        assert!(
            out.actions.is_empty() && out.decisions.is_empty(),
            "tick {t}: {:?}",
            out.decisions
        );
    }
}
