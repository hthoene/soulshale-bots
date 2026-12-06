//! Direct actions: single steps the control API orders (`attack`, `walk_to`, `place_block`,
//! …). Each is parsed from JSON ([`Direct::parse`]), checked against the world when it is
//! ordered ([`Brain::order`]) and then runs as a skill in place of the goal until it ends.
//! Reflexes still come first; switch them off for full control.

mod steps;

use serde_json::Value;
use soulbot_net::out::{ClickMode, Hand};
use soulbot_net::{BlockPos, Face};
use soulbot_physics::Controls;
use soulbot_world::{Entity, World, slot};

use crate::{Action, Brain, Ctx, Skill, Toggles};
use steps::{Consume, Keys, OpenAt, PlaceAt, Steps, UseHold, WalkTo};

/// Most ticks a timed direct action may run.
pub const MAX_TICKS: u32 = 6000;

/// Which entity an action means.
#[derive(Debug, Clone, PartialEq)]
pub enum EntityRef {
    Id(i32),
    Uuid(u128),
    Player(String),
    /// The nearest entity of a type.
    Nearest(u16),
}

impl EntityRef {
    /// From `entity` (network id or UUID), `player` (name) or `type` (nearest of the type).
    pub fn parse(p: &Value) -> Result<EntityRef, String> {
        if let Some(e) = p.get("entity") {
            if let Some(id) = e.as_i64() {
                return i32::try_from(id)
                    .map(EntityRef::Id)
                    .map_err(|_| "entity id out of range".to_owned());
            }
            let s = e.as_str().ok_or("entity: an id or a UUID")?;
            if let Ok(id) = s.parse::<i32>() {
                return Ok(EntityRef::Id(id));
            }
            return parse_uuid(s)
                .map(EntityRef::Uuid)
                .ok_or_else(|| format!("entity {s:?}: not an id or a UUID"));
        }
        if let Some(name) = p.get("player").and_then(Value::as_str) {
            return Ok(EntityRef::Player(name.to_owned()));
        }
        if let Some(t) = p.get("type").and_then(Value::as_str) {
            return entity_type(t).map(EntityRef::Nearest);
        }
        Err("name the entity: `entity` (id or UUID), `player` or `type`".to_owned())
    }

    /// The entity in view, if any (the nearest one for a type, ties by id).
    pub fn resolve<'w>(&self, world: &'w World) -> Option<&'w Entity> {
        match self {
            EntityRef::Id(id) => world.entities.get(id),
            EntityRef::Uuid(u) => world.entities.values().find(|e| e.uuid == *u),
            EntityRef::Player(name) => world.player_entity(name),
            EntityRef::Nearest(kind) => world
                .nearby_entities(f64::MAX.sqrt(), |e| e.kind == *kind)
                .first()
                .copied(),
        }
    }
}

impl std::fmt::Display for EntityRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EntityRef::Id(id) => write!(f, "entity {id}"),
            EntityRef::Uuid(u) => write!(f, "entity {}", format_uuid(*u)),
            EntityRef::Player(n) => write!(f, "player {n}"),
            EntityRef::Nearest(k) => write!(f, "nearest {}", soulbot_data::entity_name(*k)),
        }
    }
}

/// A UUID with or without dashes.
pub fn parse_uuid(s: &str) -> Option<u128> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    (hex.len() == 32)
        .then(|| u128::from_str_radix(&hex, 16).ok())
        .flatten()
}

/// The usual dashed form of a UUID.
pub fn format_uuid(u: u128) -> String {
    let h = format!("{u:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// An entity type by name (`zombie`, `minecraft:zombie`).
pub fn entity_type(name: &str) -> Result<u16, String> {
    soulbot_data::entity_type(name.trim_start_matches("minecraft:"))
        .ok_or_else(|| format!("unknown entity type {name:?}"))
}

/// An item by name (`stone`, `minecraft:stone`).
pub fn item_id(name: &str) -> Result<u16, String> {
    soulbot_data::item(name.trim_start_matches("minecraft:"))
        .ok_or_else(|| format!("unknown item {name:?}"))
}

/// Where an `equip` puts an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EquipSlot {
    Hand,
    Offhand,
    /// Armour: moved to its slot with a shift-click.
    Armor,
}

/// A direct action, parsed from the control API.
#[derive(Debug, Clone, PartialEq)]
pub enum Direct {
    /// Keys held for `ticks` ticks (`move`, `jump`, `swim`, `dismount`).
    Move {
        label: &'static str,
        controls: Controls,
        ticks: u32,
        look: Option<(f32, f32)>,
    },
    /// Straight to a point, without the path planner.
    WalkTo {
        target: [f64; 3],
        has_y: bool,
        sprint: bool,
        jump: bool,
        tolerance: f64,
        max_ticks: u32,
    },
    Toggle {
        sneak: Option<bool>,
        sprint: Option<bool>,
    },
    StopMoving,
    Attack(EntityRef),
    UseItem {
        hand: Hand,
        item: Option<u16>,
        ticks: u32,
    },
    UseOnBlock {
        pos: BlockPos,
        face: Option<Face>,
        hand: Hand,
        item: Option<u16>,
    },
    UseOnEntity {
        target: EntityRef,
        hand: Hand,
        item: Option<u16>,
    },
    PlaceBlock {
        pos: BlockPos,
        item: u16,
    },
    BreakBlock(BlockPos),
    SelectSlot(u8),
    Drop {
        item: Option<u16>,
        all: bool,
    },
    OpenContainer(BlockPos),
    CloseContainer,
    ClickSlot {
        slot: i16,
        button: i8,
        mode: ClickMode,
    },
    SelectTrade(i32),
    Craft {
        item: u16,
        count: u32,
    },
    Consume(Option<u16>),
    Equip {
        item: u16,
        to: EquipSlot,
    },
    SwapHands,
    Respawn,
}

/// The method names of the direct actions.
pub const METHODS: &[&str] = &[
    "move",
    "walk_to",
    "jump",
    "sneak",
    "sprint",
    "swim",
    "dismount",
    "stop_moving",
    "attack",
    "use_item",
    "use_on_block",
    "use_on_entity",
    "interact",
    "place_block",
    "break_block",
    "select_slot",
    "drop_item",
    "open_container",
    "close_container",
    "click_slot",
    "select_trade",
    "craft",
    "consume",
    "equip",
    "swap_hands",
    "respawn",
];

fn num(p: &Value, key: &str) -> Result<f64, String> {
    p.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .ok_or_else(|| format!("missing number \"{key}\""))
}

fn opt_num(p: &Value, key: &str) -> Result<Option<f64>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => num(p, key).map(Some),
    }
}

fn flag(p: &Value, key: &str, default: bool) -> bool {
    p.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn ticks(p: &Value, default: u32) -> Result<u32, String> {
    ticks_of(p, "ticks", default)
}

fn ticks_of(p: &Value, key: &str, default: u32) -> Result<u32, String> {
    let t = opt_num(p, key)?.unwrap_or(f64::from(default));
    if !(0.0..=f64::from(MAX_TICKS)).contains(&t) {
        return Err(format!("{key}: 0..={MAX_TICKS}"));
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked to be in 0..=MAX_TICKS"
    )]
    Ok(t as u32)
}

fn block_pos(p: &Value) -> Result<BlockPos, String> {
    let c = |k| {
        let v = num(p, k)?;
        if v.abs() > 3.0e7 {
            return Err(format!("{k} out of the world"));
        }
        #[allow(
            clippy::cast_possible_truncation,
            reason = "checked to be within the world border"
        )]
        Ok(v.floor() as i32)
    };
    Ok(BlockPos::new(c("x")?, c("y")?, c("z")?))
}

fn opt_item(p: &Value) -> Result<Option<u16>, String> {
    p.get("item")
        .and_then(Value::as_str)
        .map(item_id)
        .transpose()
}

fn item(p: &Value) -> Result<u16, String> {
    opt_item(p)?.ok_or_else(|| "missing \"item\"".to_owned())
}

fn hand(p: &Value) -> Result<Hand, String> {
    match p.get("hand").and_then(Value::as_str) {
        None | Some("main" | "main_hand") => Ok(Hand::Main),
        Some("off" | "offhand" | "off_hand") => Ok(Hand::Off),
        Some(h) => Err(format!("hand {h:?}: main or off")),
    }
}

fn face(p: &Value) -> Result<Option<Face>, String> {
    let Some(f) = p.get("face").and_then(Value::as_str) else {
        return Ok(None);
    };
    Face::ALL
        .into_iter()
        .find(|x| format!("{x:?}").eq_ignore_ascii_case(f))
        .map(Some)
        .ok_or_else(|| format!("face {f:?}: down, up, north, south, west or east"))
}

fn axis(p: &Value, key: &str) -> Result<f32, String> {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "clamped to -1..=1 before narrowing"
    )]
    Ok(opt_num(p, key)?.unwrap_or(0.0).clamp(-1.0, 1.0) as f32)
}

fn look(p: &Value) -> Result<Option<(f32, f32)>, String> {
    let yaw = opt_num(p, "yaw")?;
    let pitch = opt_num(p, "pitch")?;
    if yaw.is_none() && pitch.is_none() {
        return Ok(None);
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "angles in degrees, wrapped and clamped first"
    )]
    Ok(Some((
        yaw.unwrap_or(0.0).rem_euclid(360.0) as f32,
        pitch.unwrap_or(0.0).clamp(-90.0, 90.0) as f32,
    )))
}

fn keys(label: &'static str, controls: Controls, ticks: u32) -> Direct {
    Direct::Move {
        label,
        controls,
        ticks,
        look: None,
    }
}

impl Direct {
    /// Parses a direct action; `Ok(None)` when `method` is not one.
    pub fn parse(method: &str, p: &Value) -> Result<Option<Direct>, String> {
        if let Some(d) = Self::parse_movement(method, p)? {
            return Ok(Some(d));
        }
        Self::parse_hands(method, p)
    }

    fn parse_movement(method: &str, p: &Value) -> Result<Option<Direct>, String> {
        let d = match method {
            "move" => Direct::Move {
                label: "move",
                controls: Controls {
                    forward: axis(p, "forward")?,
                    strafe: axis(p, "strafe")?,
                    jump: flag(p, "jump", false),
                    sneak: flag(p, "sneak", false),
                    sprint: flag(p, "sprint", false),
                    using_item: false,
                },
                ticks: ticks(p, 1)?.max(1),
                look: look(p)?,
            },
            "walk_to" => {
                let y = opt_num(p, "y")?;
                Direct::WalkTo {
                    target: [num(p, "x")?, y.unwrap_or(0.0), num(p, "z")?],
                    has_y: y.is_some(),
                    sprint: flag(p, "sprint", false),
                    jump: flag(p, "jump", true),
                    tolerance: opt_num(p, "tolerance")?.unwrap_or(0.3).clamp(0.05, 16.0),
                    max_ticks: ticks_of(p, "max_ticks", 600)?.max(1),
                }
            }
            "jump" => keys(
                "jump",
                Controls {
                    jump: true,
                    ..Controls::default()
                },
                ticks(p, 1)?.max(1),
            ),
            "swim" => {
                let c = match p.get("direction").and_then(Value::as_str).unwrap_or("up") {
                    "up" => Controls {
                        jump: true,
                        ..Controls::default()
                    },
                    "down" => Controls {
                        sneak: true,
                        ..Controls::default()
                    },
                    "forward" => Controls {
                        forward: 1.0,
                        sprint: true,
                        ..Controls::default()
                    },
                    d => return Err(format!("direction {d:?}: up, down or forward")),
                };
                keys("swim", c, ticks(p, 20)?.max(1))
            }
            "dismount" => keys(
                "dismount",
                Controls {
                    sneak: true,
                    ..Controls::default()
                },
                1,
            ),
            "sneak" => Direct::Toggle {
                sneak: Some(flag(p, "on", true)),
                sprint: None,
            },
            "sprint" => Direct::Toggle {
                sneak: None,
                sprint: Some(flag(p, "on", true)),
            },
            "stop_moving" => Direct::StopMoving,
            _ => return Ok(None),
        };
        Ok(Some(d))
    }

    fn parse_hands(method: &str, p: &Value) -> Result<Option<Direct>, String> {
        let d = match method {
            "attack" => Direct::Attack(EntityRef::parse(p)?),
            "use_item" => Direct::UseItem {
                hand: hand(p)?,
                item: opt_item(p)?,
                ticks: ticks(p, 0)?,
            },
            "use_on_block" => Direct::UseOnBlock {
                pos: block_pos(p)?,
                face: face(p)?,
                hand: hand(p)?,
                item: opt_item(p)?,
            },
            "use_on_entity" | "interact" => Direct::UseOnEntity {
                target: EntityRef::parse(p)?,
                hand: hand(p)?,
                item: opt_item(p)?,
            },
            "place_block" => Direct::PlaceBlock {
                pos: block_pos(p)?,
                item: item(p)?,
            },
            "break_block" => Direct::BreakBlock(block_pos(p)?),
            "select_slot" => {
                let s = num(p, "slot")?;
                if !(0.0..=8.0).contains(&s) {
                    return Err("slot: 0..=8".to_owned());
                }
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "checked to be in 0..=8"
                )]
                Direct::SelectSlot(s as u8)
            }
            "drop_item" => Direct::Drop {
                item: opt_item(p)?,
                all: flag(p, "all", false),
            },
            "open_container" => Direct::OpenContainer(block_pos(p)?),
            "close_container" => Direct::CloseContainer,
            "click_slot" => Self::parse_click(p)?,
            "select_trade" => {
                let i = num(p, "index")?;
                if !(0.0..256.0).contains(&i) {
                    return Err("index: 0..=255".to_owned());
                }
                #[allow(clippy::cast_possible_truncation, reason = "checked to be in 0..256")]
                Direct::SelectTrade(i as i32)
            }
            "craft" => Direct::Craft {
                item: item(p)?,
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "clamped to 1..=64"
                )]
                count: opt_num(p, "count")?.unwrap_or(1.0).clamp(1.0, 64.0) as u32,
            },
            "consume" => Direct::Consume(opt_item(p)?),
            "equip" => Direct::Equip {
                item: item(p)?,
                to: match p.get("slot").and_then(Value::as_str).unwrap_or("hand") {
                    "hand" | "main" => EquipSlot::Hand,
                    "offhand" | "off" => EquipSlot::Offhand,
                    "armor" | "head" | "chest" | "legs" | "feet" => EquipSlot::Armor,
                    s => return Err(format!("slot {s:?}: hand, offhand or armor")),
                },
            },
            "swap_hands" => Direct::SwapHands,
            "respawn" => Direct::Respawn,
            _ => return Ok(None),
        };
        Ok(Some(d))
    }

    fn parse_click(p: &Value) -> Result<Direct, String> {
        let slot = num(p, "slot")?;
        let button = opt_num(p, "button")?.unwrap_or(0.0);
        if !(-999.0..=1000.0).contains(&slot) || !(0.0..=40.0).contains(&button) {
            return Err("slot or button out of range".to_owned());
        }
        let mode = match p.get("mode").and_then(Value::as_str).unwrap_or("pickup") {
            "pickup" => ClickMode::Pickup,
            "shift" | "quick_move" => ClickMode::QuickMove,
            "swap" => ClickMode::Swap,
            "throw" => ClickMode::Throw,
            m => return Err(format!("mode {m:?}: pickup, shift, swap or throw")),
        };
        #[allow(
            clippy::cast_possible_truncation,
            reason = "slot and button checked to fit"
        )]
        Ok(Direct::ClickSlot {
            slot: slot as i16,
            button: button as i8,
            mode,
        })
    }

    /// The skill that carries the action out, checked against the current world.
    fn into_skill(self, ctx: &Ctx<'_>) -> Result<Box<dyn Skill>, String> {
        let w = ctx.world;
        let s: Box<dyn Skill> = match self {
            Direct::Move {
                label,
                controls,
                ticks,
                look,
            } => Box::new(Keys::new(label, controls, ticks, look)),
            Direct::WalkTo {
                target,
                has_y,
                sprint,
                jump,
                tolerance,
                max_ticks,
            } => Box::new(WalkTo {
                target,
                has_y,
                sprint,
                jump,
                tolerance,
                max_ticks,
                ticks: 0,
            }),
            Direct::Attack(target) => {
                let e = target
                    .resolve(w)
                    .ok_or_else(|| format!("{target} is not in view"))?;
                Box::new(Steps::at_entity(
                    format!("attack {} {}", e.name(), e.id),
                    e.id,
                    vec![Action::Attack(e.id)],
                ))
            }
            Direct::UseItem { hand, item, ticks } => Box::new(UseHold::new(hand, item, ticks)),
            Direct::UseOnBlock {
                pos,
                face,
                hand,
                item,
            } => use_on_block(ctx, pos, face, hand, item)?,
            Direct::UseOnEntity { target, hand, item } => {
                let e = target
                    .resolve(w)
                    .ok_or_else(|| format!("{target} is not in view"))?;
                let mut s = Steps::at_entity(
                    format!("interact {} {}", e.name(), e.id),
                    e.id,
                    vec![Action::Interact { entity: e.id, hand }],
                );
                s.item = item;
                Box::new(s)
            }
            Direct::PlaceBlock { pos, item } => Box::new(PlaceAt::new(pos, item)),
            Direct::BreakBlock(pos) => Box::new(crate::skills::Dig::new(pos)),
            Direct::OpenContainer(pos) => Box::new(OpenAt::new(pos)),
            Direct::Craft { item, count } => craft(ctx, item, count)?,
            Direct::Consume(item) => Box::new(Consume::new(item)),
            Direct::Respawn => Box::new(crate::skills::Respawn::default()),
            other => Box::new(Self::inventory_step(other, w)?),
        };
        Ok(s)
    }

    /// Hotbar, drops, menus and equipment: one step each.
    fn inventory_step(d: Direct, w: &World) -> Result<Steps, String> {
        let s = match d {
            Direct::SelectSlot(slot) => {
                Steps::new(format!("select {slot}"), vec![Action::Select(slot)])
            }
            Direct::Drop { item, all } => {
                let mut s = Steps::new(
                    "drop".to_owned(),
                    vec![if all {
                        Action::DropStack
                    } else {
                        Action::DropOne
                    }],
                );
                s.item = item;
                s
            }
            Direct::CloseContainer => Steps::new("close".to_owned(), vec![Action::CloseMenu]),
            Direct::ClickSlot { slot, button, mode } => Steps::new(
                format!("click {slot}"),
                vec![Action::Click { slot, button, mode }],
            ),
            Direct::SelectTrade(i) => {
                if w.menu.as_ref().is_none_or(|m| m.offers.is_empty()) {
                    return Err("no trading menu is open".to_owned());
                }
                Steps::new(format!("trade {i}"), vec![Action::SelectTrade(i)])
            }
            Direct::SwapHands => Steps::new("swap hands".to_owned(), vec![Action::SwapOffhand]),
            Direct::Equip { item, to } => equip(w, item, to)?,
            other => return Err(format!("{other:?} is not an inventory step")),
        };
        Ok(s)
    }
}

fn equip(w: &World, item: u16, to: EquipSlot) -> Result<Steps, String> {
    let name = soulbot_data::item_name(item);
    let mut s = match to {
        EquipSlot::Hand => Steps::new(format!("hold {name}"), Vec::new()),
        EquipSlot::Offhand => Steps::new(format!("offhand {name}"), vec![Action::SwapOffhand]),
        EquipSlot::Armor => {
            if w.menu.is_some() {
                return Err("close the open menu first".to_owned());
            }
            let from = (slot::MAIN..slot::OFFHAND)
                .find(|&i| w.inventory.get(i).item == item && !w.inventory.get(i).is_empty())
                .ok_or_else(|| format!("no {name}"))?;
            Steps::new(
                format!("wear {name}"),
                vec![Action::Click {
                    slot: i16::try_from(from).unwrap_or(0),
                    button: 0,
                    mode: ClickMode::QuickMove,
                }],
            )
        }
    };
    if to != EquipSlot::Armor {
        s.item = Some(item);
    }
    Ok(s)
}

/// Crafts with the first recipe for `item` whose ingredients the bot has (else the first).
/// A click on a block: only where the view ray hits it first, on a face in view.
fn use_on_block(
    ctx: &Ctx<'_>,
    pos: BlockPos,
    face: Option<Face>,
    hand: Hand,
    item: Option<u16>,
) -> Result<Box<dyn Skill>, String> {
    let reach = soulbot_world::sight::BLOCK_REACH;
    let hit = soulbot_world::sight::aim_block(ctx.world, ctx.body.eye(), pos, face, reach)
        .ok_or_else(|| match face {
            Some(f) => format!("the {f:?} face of {pos} is not in view"),
            None => format!("{pos} is out of reach or not in view"),
        })?;
    let mut s = Steps::new(
        format!("use on {pos}"),
        vec![Action::UseOn {
            hand,
            pos,
            face: hit.face,
            cursor: hit.cursor(),
        }],
    );
    s.look = Some(hit.point);
    s.item = item;
    Ok(Box::new(s))
}

fn craft(ctx: &Ctx<'_>, item: u16, count: u32) -> Result<Box<dyn Skill>, String> {
    let inv = &ctx.world.inventory;
    let has = |r: &&soulbot_data::Recipe| {
        r.ingredient_counts()
            .iter()
            .all(|(ing, n)| inv.count_where(|i| ing.matches(i)) >= *n)
    };
    let recipes: Vec<_> = ctx
        .data
        .recipes_for(item)
        .filter(|r| matches!(r.kind, soulbot_data::RecipeKind::Crafting { .. }))
        .collect();
    let recipe = recipes
        .iter()
        .find(|r| has(r))
        .or(recipes.first())
        .ok_or_else(|| format!("no crafting recipe makes {}", soulbot_data::item_name(item)))?;
    let times = count.div_ceil(u32::from(recipe.count.max(1)));
    Ok(Box::new(crate::skills::Craft::new(
        (*recipe).clone(),
        times,
    )))
}

impl Brain {
    /// Carries out a direct action. `Ok(Some(name))`: it runs as a skill from now on (its
    /// result comes from [`Brain::take_direct_results`]); `Ok(None)`: done at once.
    pub fn order(&mut self, d: Direct, ctx: &mut Ctx<'_>) -> Result<Option<String>, String> {
        match d {
            Direct::Toggle { sneak, sprint } => {
                self.toggles.sneak = sneak.unwrap_or(self.toggles.sneak);
                self.toggles.sprint = sprint.unwrap_or(self.toggles.sprint);
                Ok(None)
            }
            Direct::StopMoving => {
                self.cancel_direct(ctx, "stopped");
                self.toggles = Toggles::default();
                Ok(None)
            }
            other => {
                let skill = other.into_skill(ctx)?;
                let name = skill.name();
                self.start_direct(skill, ctx);
                Ok(Some(name))
            }
        }
    }
}

#[cfg(test)]
mod tests;
