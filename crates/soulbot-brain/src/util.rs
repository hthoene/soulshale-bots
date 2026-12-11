//! Helpers shared by skills: item selection, tools, faces, scaffold blocks, food, weapons.

use soulbot_data::{BlockState, GameData};
use soulbot_net::out::{ClickMode, Hand};
use soulbot_net::{BlockPos, Face};
use soulbot_path::Options;
use soulbot_world::sight::{self, Hit};
use soulbot_world::{World, slot};

use crate::{Action, Ctx};

/// Blocks bots use for bridges and pillars, cheapest first (any of them will do).
const SCAFFOLD: &[&str] = &[
    "dirt",
    "cobblestone",
    "cobbled_deepslate",
    "netherrack",
    "granite",
    "diorite",
    "andesite",
    "tuff",
    "stone",
    "deepslate",
    "sandstone",
    "blackstone",
    "basalt",
    "end_stone",
];

/// Item ids of the scaffold blocks, cheapest first, without the items the goal collects.
pub fn scaffold_items(keep: &[u16]) -> Vec<u16> {
    SCAFFOLD
        .iter()
        .filter_map(|n| soulbot_data::item(n))
        .filter(|i| !keep.contains(i))
        .collect()
}

pub fn scaffold_count(world: &World, keep: &[u16]) -> u32 {
    let items = scaffold_items(keep);
    world.inventory.count_where(|i| items.contains(&i))
}

/// The cheapest scaffold block the bot carries, by the keep ranking ([`crate::value`]).
pub fn cheapest_scaffold(world: &World, keep: &[u16]) -> Option<u16> {
    scaffold_items(keep)
        .into_iter()
        .enumerate()
        .filter(|&(_, i)| world.inventory.count(i) > 0)
        .min_by_key(|&(n, i)| (crate::value::item_value(&world.data, keep, i), n))
        .map(|(_, i)| i)
}

/// Path options from what the bot carries (`keep`: items not to build with).
pub fn path_options(world: &World, keep: &[u16], dig: bool, place: bool) -> Options {
    let mut tools: Vec<u16> = world
        .inventory
        .storage_slots()
        .map(|s| world.inventory.get(s))
        .filter(|s| crate::wear::usable(s))
        .map(|s| s.item)
        .filter(|&i| i != 0 && soulbot_data::ItemId(i).tool().is_some())
        .collect();
    tools.sort_unstable();
    tools.dedup();
    let health = world.player.health;
    Options {
        tools,
        can_dig: dig,
        scaffold_blocks: if place {
            scaffold_count(world, keep)
        } else {
            0
        },
        // Falling 3 blocks is free; each further block costs a heart.
        max_drop: if health > 14.0 { 4 } else { 3 },
        max_nodes: 20_000,
        avoid: Vec::new(),
    }
}

/// The easiest to get to of the blocks matching `pred` within `radius` (near, not far below,
/// not under water), without the ones the bot failed to get to lately ([`Ctx::avoid`]).
pub fn nearest_block(
    ctx: &Ctx<'_>,
    radius: i32,
    pred: impl Fn(BlockState) -> bool,
) -> Option<BlockPos> {
    let avoided = |p: &BlockPos| {
        ctx.avoid
            .iter()
            .any(|(q, until)| q == p && ctx.tick < *until)
    };
    // Under water or lava (a fluid up to three blocks above it, or beside it and above that): a
    // player does not dive to the bottom of a lake for a block that is on land too.
    let water = |p: BlockPos| {
        soulbot_world::BlockView::state(ctx.world, p).is_some_and(|s| !s.fluid_state().is_empty())
    };
    let submerged = |p: &BlockPos| {
        // Digging down to it would let the water in.
        (1..=3).any(|d| water(p.offset(0, d, 0)))
            || [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|&(x, z)| {
                let side = p.offset(x, 0, z);
                water(side) && water(side.up())
            })
    };
    // Over a drop: its item would fall far or into lava, and the hole it leaves is a way
    // down (a floor block over the Nether's lava sea); and lava beside it runs into the hole.
    let lava = |p: BlockPos| {
        soulbot_world::BlockView::state(ctx.world, p)
            .is_some_and(|s| soulbot_data::block_name(s.block().0) == "lava")
    };
    let over_drop = |p: &BlockPos| {
        let open_below = (1..=4)
            .map(|d| p.offset(0, -d, 0))
            .take_while(|b| {
                soulbot_world::BlockView::state(ctx.world, *b)
                    .is_some_and(|s| s.collision_shape().is_empty())
            })
            .collect::<Vec<_>>();
        open_below.len() == 4
            || open_below.iter().any(|b| lava(*b))
            || [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .any(|&(x, z)| lava(p.offset(x, 0, z)))
    };
    // Like a player: one at hand before one far below (no digging forty blocks down for a
    // log when a tree stands a little farther away).
    let feet = ctx.world.feet();
    let cost = |p: &BlockPos| {
        let (dx, dy, dz) = (
            f64::from(p.x - feet.x),
            f64::from(p.y - feet.y),
            f64::from(p.z - feet.z),
        );
        let climb = if dy < -2.0 {
            3.0 * (-dy - 2.0)
        } else if dy > 3.0 {
            1.5 * (dy - 3.0)
        } else {
            0.0
        };
        // A block with no open face is dug out first.
        let buried = [
            (0, 1, 0),
            (0, -1, 0),
            (1, 0, 0),
            (-1, 0, 0),
            (0, 0, 1),
            (0, 0, -1),
        ]
        .iter()
        .all(|&(x, y, z)| {
            soulbot_world::BlockView::state(ctx.world, p.offset(x, y, z))
                .is_none_or(|s| !s.collision_shape().is_empty())
        });
        dx.hypot(dz) + dy.abs() + climb + if buried { BURIED_COST } else { 0.0 }
    };
    ctx.world
        .find_blocks(feet, radius, CANDIDATES + ctx.avoid.len(), pred)
        .into_iter()
        .filter(|p| !avoided(p) && !submerged(p) && !over_drop(p))
        .min_by(|a, b| cost(a).total_cmp(&cost(b)))
}

/// The nearest blocks compared for the one that is easiest to get to.
const CANDIDATES: usize = 512;
/// Extra blocks of distance a buried block counts (it has to be dug out first).
const BURIED_COST: f64 = 6.0;

/// Centre of a block.
pub fn center(pos: BlockPos) -> [f64; 3] {
    [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.5,
        f64::from(pos.z) + 0.5,
    ]
}

/// The face of `pos` that looks towards `eye`.
pub fn face_towards(eye: [f64; 3], pos: BlockPos) -> Face {
    let c = center(pos);
    let d = [eye[0] - c[0], eye[1] - c[1], eye[2] - c[2]];
    let (ax, ay, az) = (d[0].abs(), d[1].abs(), d[2].abs());
    if ay >= ax && ay >= az {
        if d[1] > 0.0 { Face::Up } else { Face::Down }
    } else if ax >= az {
        if d[0] > 0.0 { Face::East } else { Face::West }
    } else if d[2] > 0.0 {
        Face::South
    } else {
        Face::North
    }
}

/// Centre of a face of a block.
pub fn face_center(pos: BlockPos, face: Face) -> [f64; 3] {
    let c = center(pos);
    let (x, y, z) = face.normal();
    [
        c[0] + f64::from(x) * 0.5,
        c[1] + f64::from(y) * 0.5,
        c[2] + f64::from(z) * 0.5,
    ]
}

/// Whether the eyes reach the block (Vanilla's block interaction range is 4.5).
pub fn in_reach(eye: [f64; 3], pos: BlockPos, reach: f64) -> bool {
    let c = center(pos);
    let d = (0..3).map(|i| (eye[i] - c[i]).powi(2)).sum::<f64>();
    d <= reach * reach
}

/// Most ticks a humanlike bot waits for its head to reach the aim before it clicks anyway.
const AIM_WAIT: u32 = 12;
/// A humanlike bot clicks when its head points this close (degrees) to the aim.
pub const AIM_DEGREES: f32 = 6.0;

/// Whether the bot may click now: a humanlike head first turns to the aim (players look,
/// then click), at most [`AIM_WAIT`] ticks. `waited` counts the ticks of this wait.
pub fn aim_first(ctx: &Ctx<'_>, deg: f32, waited: &mut u32) -> bool {
    if ctx.aimed(deg) || *waited >= AIM_WAIT {
        *waited = 0;
        return true;
    }
    *waited += 1;
    false
}

/// Result of trying to hold an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// It is in the main hand now (the selection packet goes out this tick).
    Ready,
    /// Moving it to the hotbar; try again next tick.
    Pending,
    Missing,
}

/// Puts an item matching `pred` into the main hand (precious items at their durability
/// reserve stay put, see [`crate::wear`]).
pub fn hold(ctx: &mut Ctx<'_>, pred: impl Fn(u16) -> bool) -> Held {
    hold_stack(ctx, |s| pred(s.item) && crate::wear::usable(s))
}

/// Puts an item matching `pred` into the main hand, also a worn precious one (direct
/// commands).
pub fn hold_any(ctx: &mut Ctx<'_>, pred: impl Fn(u16) -> bool) -> Held {
    hold_stack(ctx, |s| pred(s.item))
}

/// Puts the stack in storage slot `src` into the main hand.
pub fn hold_slot(ctx: &mut Ctx<'_>, src: usize) -> Held {
    let inv = &ctx.world.inventory;
    if inv.get(src).is_empty() {
        return Held::Missing;
    }
    if (slot::HOTBAR..slot::HOTBAR + 9).contains(&src) {
        let h = u8::try_from(src - slot::HOTBAR).unwrap_or(0);
        if h != inv.selected {
            ctx.out.act(Action::Select(h));
        }
        return Held::Ready;
    }
    if !(slot::MAIN..slot::HOTBAR).contains(&src) {
        return Held::Missing;
    }
    swap_to_hotbar(ctx, src)
}

/// Empties the main hand of a tool that would wear on `state` (an empty hotbar slot or one
/// with an item that does not wear); `Ready` also when there is no such slot.
pub fn free_hand(ctx: &mut Ctx<'_>, state: BlockState) -> Held {
    let inv = &ctx.world.inventory;
    let wears = |s: &soulbot_net::ItemStack| {
        !s.is_empty()
            && soulbot_world::Durability::of(s).is_some()
            && soulbot_data::ItemId(s.item).tool().is_some()
    };
    if state.misc().destroy_speed <= 0.0 || !wears(inv.main_hand()) {
        return Held::Ready;
    }
    if let Some(h) = (0..9u8).find(|&h| !wears(inv.get(slot::HOTBAR + usize::from(h)))) {
        ctx.out.act(Action::Select(h));
    }
    Held::Ready
}

/// Puts a stack matching `pred` into the main hand.
fn hold_stack(ctx: &mut Ctx<'_>, pred: impl Fn(&soulbot_net::ItemStack) -> bool) -> Held {
    let inv = &ctx.world.inventory;
    if !inv.main_hand().is_empty() && pred(inv.main_hand()) {
        return Held::Ready;
    }
    for h in 0..9u8 {
        let s = inv.get(slot::HOTBAR + usize::from(h));
        if !s.is_empty() && pred(s) {
            ctx.out.act(Action::Select(h));
            return Held::Ready;
        }
    }
    let Some(src) = (slot::MAIN..slot::HOTBAR).find(|&s| {
        let st = inv.get(s);
        !st.is_empty() && pred(st)
    }) else {
        return Held::Missing;
    };
    swap_to_hotbar(ctx, src)
}

/// Swaps main-inventory slot `src` into the hotbar and selects it.
fn swap_to_hotbar(ctx: &mut Ctx<'_>, src: usize) -> Held {
    let inv = &ctx.world.inventory;
    if ctx.world.menu.is_some() {
        ctx.out.act(Action::CloseMenu);
        return Held::Pending;
    }
    // Swap into the first empty hotbar slot, else the selected one.
    let target = (0..9u8)
        .find(|&h| inv.get(slot::HOTBAR + usize::from(h)).is_empty())
        .unwrap_or(inv.selected);
    ctx.out.act(Action::Click {
        slot: i16::try_from(src).unwrap_or(0),
        button: i8::try_from(target).unwrap_or(0),
        mode: ClickMode::Swap,
    });
    ctx.out.act(Action::Select(target));
    Held::Pending
}

/// The tool the bot uses for `state` (0 = the hand): one that makes it drop, the cheapest
/// by time and wear ([`crate::wear::best_tool_slot`]).
pub fn best_tool(world: &World, data: &GameData, state: BlockState) -> u16 {
    crate::wear::best_tool_slot(world, data, state).map_or(0, |s| world.inventory.get(s).item)
}

/// Ticks between attacks with `item` in hand (`20 / attack speed`).
pub fn attack_interval(item: u16) -> u64 {
    let ticks = attack_delay(item).ceil();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "capped at 100 above; a negative or NaN delay saturates to 0"
    )]
    let ticks = if ticks > 100.0 { 100 } else { ticks as u64 };
    ticks
}

/// `getCurrentItemAttackStrengthDelay` with `item` in hand: `20 / attack speed` ticks (the
/// item's own modifiers on the base 4).
pub fn attack_delay(item: u16) -> f64 {
    let speed_attr = soulbot_data::tables::registry::ATTRIBUTE.id("minecraft:attack_speed");
    let mut speed = 4.0;
    if item != 0 {
        for m in soulbot_data::ItemId(item).info().modifiers {
            if Some(m.attribute) == speed_attr && m.operation == 0 {
                speed += m.amount;
            }
        }
    }
    20.0 / speed.max(0.5)
}

/// Attack damage bonus of `item` (sword > axe > hand).
pub fn attack_damage(item: u16) -> f64 {
    let dmg_attr = soulbot_data::tables::registry::ATTRIBUTE.id("minecraft:attack_damage");
    if item == 0 {
        return 0.0;
    }
    soulbot_data::ItemId(item)
        .info()
        .modifiers
        .iter()
        .filter(|m| Some(m.attribute) == dmg_attr && m.operation == 0)
        .map(|m| m.amount)
        .sum()
}

/// Nutrition of a food that is safe to eat (no harmful effects), 0 otherwise.
pub fn safe_food_value(item: u16) -> i32 {
    let info = soulbot_data::ItemId(item).info();
    let Some(food) = info.food else {
        return 0;
    };
    let harmful = info
        .consumable
        .is_some_and(|c| !c.on_consume_effects.is_empty());
    if harmful { 0 } else { food.nutrition }
}

/// At or below this food level a bot without safe food eats emergency food that only makes
/// hungry (rotten flesh, raw chicken).
pub const EMERGENCY_FOOD_LEVEL: i32 = 6;
/// At or below this food level (with health to spare) also food that poisons (spider eyes,
/// poisonous potatoes).
pub const POISON_FOOD_LEVEL: i32 = 3;

/// What to eat now: the best safe food; without any, emergency food when the hunger is bad
/// enough (hunger-only food first, more nutrition first).
pub fn food_to_eat(world: &World) -> Option<u16> {
    let inv = &world.inventory;
    let held = || {
        inv.storage_slots()
            .map(|s| inv.get(s))
            .filter(|s| !s.is_empty())
            .map(|s| s.item)
    };
    let safe = held()
        .filter(|&i| safe_food_value(i) > 0)
        .max_by_key(|&i| (safe_food_value(i), std::cmp::Reverse(i)));
    if safe.is_some() {
        return safe;
    }
    let p = &world.player;
    let poison_ok = p.food <= POISON_FOOD_LEVEL && p.health > 10.0;
    if p.food > EMERGENCY_FOOD_LEVEL {
        return None;
    }
    held()
        .filter_map(|i| crate::value::emergency_food(i).map(|(n, poison)| (i, n, poison)))
        .filter(|&(_, _, poison)| !poison || poison_ok)
        .max_by_key(|&(i, n, poison)| (!poison, n, std::cmp::Reverse(i)))
        .map(|(i, _, _)| i)
}

/// The direction from `from` to the adjacent `to` as a face of `from`.
pub fn face_between(from: BlockPos, to: BlockPos) -> Option<Face> {
    Face::ALL.into_iter().find(|f| {
        let (x, y, z) = f.normal();
        from.offset(x, y, z) == to
    })
}

/// A neighbour of `pos` that can hold a placed block, and the face to click.
pub fn support_for(world: &World, pos: BlockPos) -> Option<(BlockPos, Face)> {
    sight::supports(world, pos).next()
}

/// The face to click to place a block at `pos`: a face of a neighbour that holds it and
/// that the view ray hits first (a client cannot place against a face it does not see).
pub fn place_aim(ctx: &Ctx<'_>, pos: BlockPos) -> Option<Hit> {
    sight::aim_place(ctx.world, ctx.body.eye(), pos, sight::BLOCK_REACH)
}

/// The visible point of the block at `pos` to look at for a click on it.
pub fn block_aim(ctx: &Ctx<'_>, pos: BlockPos) -> Option<Hit> {
    sight::aim_block(ctx.world, ctx.body.eye(), pos, None, sight::BLOCK_REACH)
}

/// Looks at the hit and right-clicks it there, with its real face and cursor position.
pub fn click_on(ctx: &mut Ctx<'_>, hit: &Hit, hand: Hand) {
    ctx.out.look_at(ctx.body, hit.point);
    ctx.out.act(Action::UseOn {
        hand,
        pos: hit.pos,
        face: hit.face,
        cursor: hit.cursor(),
    });
}

/// Right-clicks the block at `pos` (opens, uses it) where the view ray hits it first.
pub fn use_block(ctx: &mut Ctx<'_>, pos: BlockPos, hand: Hand) -> Result<(), String> {
    let hit = block_aim(ctx, pos).ok_or_else(|| format!("{pos} is not in view"))?;
    click_on(ctx, &hit, hand);
    Ok(())
}

/// The point of an entity to look at for a hit or a click: one the view ray reaches within
/// the entity interaction range before any block (blocks hide entities from the pick).
pub fn entity_aim(ctx: &Ctx<'_>, e: &soulbot_world::Entity) -> Option<[f64; 3]> {
    let (min, max) = entity_box(e);
    sight::aim_box(ctx.world, ctx.body.eye(), min, max, sight::ENTITY_REACH)
}

/// The bounding box of an entity.
pub fn entity_box(e: &soulbot_world::Entity) -> ([f64; 3], [f64; 3]) {
    let hw = e.width() / 2.0;
    (
        [e.pos[0] - hw, e.pos[1], e.pos[2] - hw],
        [e.pos[0] + hw, e.pos[1] + e.height(), e.pos[2] + hw],
    )
}

/// The feet block. Bobbing at the surface, the feet are briefly above the water: the
/// swimmer is still in the water's top block (it cannot stand on the air above it).
pub fn feet_block(ctx: &Ctx<'_>) -> BlockPos {
    use soulbot_world::BlockView;
    let feet = ctx.world.feet();
    let water = |p: BlockPos| ctx.world.state(p).is_some_and(soulbot_path::is_water);
    if ctx.body.in_water && !ctx.body.on_ground && !water(feet) && water(feet.down()) {
        feet.down()
    } else {
        feet
    }
}

/// The block the bot stands in for planning: its feet block, or, when it stands on the edge
/// of a neighbour (no floor right below), the overlapped block that has a floor.
pub fn standing_block(ctx: &Ctx<'_>) -> BlockPos {
    let feet = feet_block(ctx);
    if soulbot_path::can_stand(ctx.world, ctx.data, feet) || !ctx.body.on_ground {
        return feet;
    }
    let p = ctx.body.pos;
    let y = p[1] + 1e-3;
    let corners = [
        (-0.299, -0.299),
        (0.299, -0.299),
        (-0.299, 0.299),
        (0.299, 0.299),
    ];
    corners
        .iter()
        .map(|(dx, dz)| BlockPos::containing(p[0] + dx, y, p[2] + dz))
        .find(|b| soulbot_path::can_stand(ctx.world, ctx.data, *b))
        .unwrap_or(feet)
}
