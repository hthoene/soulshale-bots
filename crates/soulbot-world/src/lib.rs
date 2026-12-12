//! The bot's picture of the world, built only from what the server sent: chunks and blocks,
//! entities, the inventory and open menus, health, food, experience and time.
//!
//! Chunk sections are shared between the bots of a process through a [`SectionPool`]; a bot
//! only keeps the chunks the server keeps loaded for it (it forgets them on
//! `forget_level_chunk`), so memory follows the view distance.

mod chunk;
pub mod durability;
mod entity;
mod inventory;
pub mod sight;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use soulbot_data::{BlockState, GameData};
use soulbot_net::event::Spawn;
use soulbot_net::{BlockPos, ChatKind, Event, ItemStack, Locator, Session};

pub use chunk::{Chunk, Section, SectionPool};
pub use durability::Durability;
pub use entity::Entity;
pub use inventory::{Inventory, Menu, slot};

/// Chat lines kept per bot.
const CHAT_HISTORY: usize = 256;

/// Read access to blocks, for physics and pathfinding.
pub trait BlockView {
    /// The state at `pos`; `None` if the chunk is not loaded.
    fn state(&self, pos: BlockPos) -> Option<BlockState>;
}

/// One received chat line.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatLine {
    /// Running number of the line (for `since` queries).
    pub seq: u64,
    pub tick: u64,
    pub kind: ChatKind,
    pub sender: Option<String>,
    /// The chat type of player chat (`chat`, `msg_command_incoming`, `say_command`, …).
    pub via: Option<String>,
    pub text: String,
}

/// Ticks of breath of a full air supply.
pub const MAX_AIR: i32 = 300;

/// The player's own state.
#[derive(Debug, Clone, Default)]
pub struct Player {
    pub entity_id: i32,
    pub pos: [f64; 3],
    pub velocity: [f64; 3],
    /// Yaw and pitch in degrees.
    pub rot: [f32; 2],
    pub on_ground: bool,
    pub health: f32,
    pub food: i32,
    pub saturation: f32,
    pub xp_level: i32,
    pub game_mode: i32,
    pub dead: bool,
    /// Entity pose id (2: sleeping).
    pub pose: i32,
    /// Set by the server's `player_position` until the bot confirmed it.
    pub spawned: bool,
    /// The entity that last hurt the player (-1: none, e.g. a fall) and the tick.
    pub attacker: Option<(i32, u64)>,
    /// The tick the bot last threw items away (it does not pick them up again at once).
    pub tossed_at: Option<u64>,
    /// Items the bot threw away and when (it does not collect them again for a while).
    pub tossed: Vec<(u16, u64)>,
    /// Ticks of breath left (300 when full), as the server last sent it.
    pub air: i32,
    /// Active effects (`minecraft:mob_effect` id, amplifier) as the server sent them.
    pub effects: Vec<(i32, i32)>,
}

impl Player {
    /// The amplifier of an active effect (`levitation`, `slow_falling`, …).
    pub fn effect(&self, name: &str) -> Option<i32> {
        let id =
            i32::from(soulbot_data::tables::registry::MOB_EFFECT.id(&format!("minecraft:{name}"))?);
        self.effects.iter().find(|e| e.0 == id).map(|e| e.1)
    }
}

/// How the server judged a player's hit, from the sound `Player.attack` plays where the
/// attacker stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttackSound {
    Crit,
    Strong,
    Weak,
    Sweep,
    Knockback,
    NoDamage,
}

impl AttackSound {
    const NAMES: [(&'static str, Self); 6] = [
        ("minecraft:entity.player.attack.crit", Self::Crit),
        ("minecraft:entity.player.attack.strong", Self::Strong),
        ("minecraft:entity.player.attack.weak", Self::Weak),
        ("minecraft:entity.player.attack.sweep", Self::Sweep),
        ("minecraft:entity.player.attack.knockback", Self::Knockback),
        ("minecraft:entity.player.attack.nodamage", Self::NoDamage),
    ];

    /// The attack sound with this `minecraft:sound_event` id.
    pub fn of(id: u16) -> Option<Self> {
        let name = soulbot_data::tables::registry::SOUND_EVENT.name(id)?;
        Self::NAMES
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, k)| *k)
    }
}

/// Everything a bot knows.
#[derive(Debug)]
pub struct World {
    pub data: Arc<GameData>,
    pool: Arc<SectionPool>,
    session: Session,
    pub dimension: String,
    pub min_y: i32,
    pub height: i32,
    chunks: HashMap<(i32, i32), Chunk>,
    pub entities: HashMap<i32, Entity>,
    pub player: Player,
    pub inventory: Inventory,
    pub menu: Option<Menu>,
    pub game_time: i64,
    /// Time of day in ticks (0 = sunrise, 13000 = night), when the server sent a clock.
    pub day_time: i64,
    day_rate: f32,
    pub raining: bool,
    pub chat: VecDeque<ChatLine>,
    chat_seq: u64,
    /// The bot's current tick (set by the runtime, used to stamp chat lines and hits).
    pub tick: u64,
    /// Last block-changing sequence the server acknowledged.
    pub acked_sequence: i32,
    pub last_death_message: Option<String>,
    /// The last sound heard: where and at which bot tick.
    pub last_sound: Option<([f64; 3], u64)>,
    /// Attack sounds heard since the runtime last took them: bot tick, position, kind.
    pub attack_sounds: Vec<(u64, [f64; 3], AttackSound)>,
    /// Players in the tab list: uuid → name.
    pub players: HashMap<u128, String>,
    /// Where the locator bar shows players: uuid → locator.
    pub waypoints: HashMap<u128, Locator>,
}

impl World {
    pub fn new(data: Arc<GameData>, pool: Arc<SectionPool>, session: Session) -> Self {
        Self {
            data,
            pool,
            session,
            dimension: String::new(),
            min_y: -64,
            height: 384,
            chunks: HashMap::new(),
            entities: HashMap::new(),
            player: Player {
                health: 20.0,
                food: 20,
                air: MAX_AIR,
                ..Player::default()
            },
            inventory: Inventory::default(),
            menu: None,
            game_time: 0,
            day_time: 0,
            day_rate: 1.0,
            raining: false,
            chat: VecDeque::new(),
            chat_seq: 0,
            tick: 0,
            acked_sequence: 0,
            last_death_message: None,
            last_sound: None,
            attack_sounds: Vec::new(),
            players: HashMap::new(),
            waypoints: HashMap::new(),
        }
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// The enchantments of `stack` with their names (`mending`, without the namespace) from
    /// the session's registry; `#id` when the server did not name one.
    pub fn enchantments(&self, stack: &soulbot_net::ItemStack) -> Vec<(String, i32)> {
        durability::enchantment_ids(stack)
            .into_iter()
            .map(|(id, level)| {
                let name = self.session.entry("minecraft:enchantment", id).map_or_else(
                    || format!("#{id}"),
                    |n| n.trim_start_matches("minecraft:").to_owned(),
                );
                (name, level)
            })
            .collect()
    }

    pub fn set_session(&mut self, session: Session) {
        self.session = session;
    }

    fn section_count(&self) -> usize {
        usize::try_from(self.height / 16).unwrap_or(24)
    }

    fn enter(&mut self, spawn: &Spawn) {
        let dim_name = self
            .session
            .entry("minecraft:dimension_type", spawn.dimension_type)
            .map(str::to_owned);
        let dim = dim_name
            .as_deref()
            .and_then(|n| self.data.dimension(n))
            .or_else(|| self.data.dimension("minecraft:overworld"));
        if let Some(d) = dim {
            self.min_y = d.min_y;
            self.height = d.height;
        }
        self.dimension.clone_from(&spawn.dimension);
        self.player.game_mode = spawn.game_mode;
        self.chunks.clear();
        self.entities.clear();
        self.waypoints.clear();
        self.menu = None;
    }

    /// Applies an event to the model. Events the runtime must answer (keep-alive, teleports)
    /// are only recorded here where they change the model.
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::Login { entity_id, spawn } => {
                self.player.entity_id = *entity_id;
                self.enter(spawn);
            }
            Event::Respawn(spawn) => {
                if spawn.dimension != self.dimension {
                    self.enter(spawn);
                }
                self.player.game_mode = spawn.game_mode;
                self.player.dead = false;
                self.player.air = MAX_AIR;
                self.player.effects.clear();
            }
            Event::Chunk { x, z, sections } => {
                let biomes = self
                    .session
                    .registry("minecraft:worldgen/biome")
                    .len()
                    .max(1);
                if let Ok(chunk) = Chunk::decode(sections, self.section_count(), biomes, &self.pool)
                {
                    self.chunks.insert((*x, *z), chunk);
                }
            }
            Event::ForgetChunk { x, z } => {
                self.chunks.remove(&(*x, *z));
            }
            Event::BlockUpdate { pos, state } => {
                self.set_block(*pos, u16::try_from(*state).unwrap_or(0));
            }
            Event::SectionBlocks { section, changes } => self.apply_section(*section, changes),
            Event::BlockChangedAck(seq) => self.acked_sequence = *seq,
            Event::Health {
                health,
                food,
                saturation,
            } => {
                self.player.health = *health;
                self.player.food = *food;
                self.player.saturation = *saturation;
                if *health <= 0.0 {
                    self.player.dead = true;
                }
            }
            Event::Experience { level, .. } => self.player.xp_level = *level,
            Event::Time { game_time, clock } => {
                self.game_time = *game_time;
                if let Some((total, rate)) = clock {
                    self.day_time = *total;
                    self.day_rate = *rate;
                }
            }
            Event::GameEvent { event, param } => match event {
                1 => self.raining = true,
                2 => self.raining = false,
                3 => {
                    // Game mode change: the parameter is the mode id.
                    let mode = param.round();
                    self.player.game_mode = if mode >= 3.0 {
                        3
                    } else if mode >= 2.0 {
                        2
                    } else {
                        i32::from(mode >= 1.0)
                    };
                }
                _ => {}
            },
            Event::Chat {
                kind,
                text,
                sender,
                chat_type,
            } => {
                let data = Arc::clone(&self.data);
                let lang = |k: &str| data.translate(k);
                let sender = sender.as_ref().map(|s| s.to_string_in(&lang));
                let via = chat_type.and_then(|id| {
                    let name = self.session.entry("minecraft:chat_type", id)?;
                    Some(name.trim_start_matches("minecraft:").to_owned())
                });
                self.push_chat(*kind, &text.to_string_in(&lang), sender, via);
            }
            Event::PlayerInfo(list) => {
                for (uuid, name) in list {
                    self.players.insert(*uuid, name.clone());
                }
            }
            Event::PlayerRemove(list) => {
                for uuid in list {
                    self.players.remove(uuid);
                    self.waypoints.remove(uuid);
                }
            }
            Event::Waypoint { uuid, target } => match target {
                Some(t) => {
                    self.waypoints.insert(*uuid, *t);
                }
                None => {
                    self.waypoints.remove(uuid);
                }
            },
            Event::Death { message } => {
                self.player.dead = true;
                let data = Arc::clone(&self.data);
                self.last_death_message = Some(message.to_string_in(&|k: &str| data.translate(k)));
            }
            _ => {
                self.apply_entities(event);
                self.apply_inventory(event);
            }
        }
    }

    fn push_chat(
        &mut self,
        kind: ChatKind,
        text: &str,
        sender: Option<String>,
        via: Option<String>,
    ) {
        self.chat_seq += 1;
        self.chat.push_back(ChatLine {
            seq: self.chat_seq,
            tick: self.tick,
            kind,
            sender,
            via,
            text: text.to_owned(),
        });
        while self.chat.len() > CHAT_HISTORY {
            self.chat.pop_front();
        }
    }

    fn apply_section(&mut self, section: [i32; 3], changes: &[(u16, u32)]) {
        let [sx, sy, sz] = section;
        let index = (sy * 16 - self.min_y) / 16;
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let Some(chunk) = self.chunks.get_mut(&(sx, sz)) else {
            return;
        };
        let Some(slot) = chunk.sections.get_mut(index) else {
            return;
        };
        // Local packed position: x << 8 | z << 4 | y; the section index is y << 8 | z << 4 | x.
        let updated = slot.with_many(changes.iter().map(|&(local, state)| {
            let x = usize::from(local >> 8 & 15);
            let z = usize::from(local >> 4 & 15);
            let y = usize::from(local & 15);
            (y << 8 | z << 4 | x, u16::try_from(state).unwrap_or(0))
        }));
        *slot = self.pool.intern(updated);
    }

    fn apply_entities(&mut self, event: &Event) {
        match event {
            Event::AddEntity {
                id,
                uuid,
                kind,
                pos,
                yaw,
                ..
            } => {
                self.entities.insert(
                    *id,
                    Entity {
                        id: *id,
                        uuid: *uuid,
                        kind: *kind,
                        pos: *pos,
                        pos_tick: self.tick,
                        velocity: [0.0; 3],
                        item: None,
                        pose: 0,
                        health: None,
                        hurt_tick: 0,
                        using_item: false,
                        hands: [None; 2],
                        using_since: 0,
                        aggressive: false,
                        swell: 0,
                        size: 0,
                        yaw: *yaw,
                        profession: None,
                        peek: 0,
                        beam_target: 0,
                        radius: 0.0,
                        phase: None,
                    },
                );
            }
            Event::MoveEntity { id, delta, yaw } => {
                if let Some(e) = self.entities.get_mut(id) {
                    for (p, d) in e.pos.iter_mut().zip(delta) {
                        *p += d;
                    }
                    e.pos_tick = self.tick;
                    if let Some(y) = yaw {
                        e.yaw = *y;
                    }
                }
            }
            Event::EntityYaw { id, yaw } => {
                if let Some(e) = self.entities.get_mut(id) {
                    e.yaw = *yaw;
                }
            }
            Event::EntityAt { id, pos, yaw } => {
                if let Some(e) = self.entities.get_mut(id) {
                    e.pos = *pos;
                    e.pos_tick = self.tick;
                    if let Some(y) = yaw {
                        e.yaw = *y;
                    }
                }
            }
            Event::Effect {
                id,
                effect,
                amplifier,
            } if *id == self.player.entity_id => {
                let fx = &mut self.player.effects;
                fx.retain(|e| e.0 != *effect);
                fx.push((*effect, *amplifier));
            }
            Event::EffectGone { id, effect } if *id == self.player.entity_id => {
                self.player.effects.retain(|e| e.0 != *effect);
            }
            Event::RemoveEntities(ids) => {
                for id in ids {
                    self.entities.remove(id);
                }
            }
            Event::EntityMotion { id, velocity } => {
                if *id == self.player.entity_id {
                    self.player.velocity = *velocity;
                } else if let Some(e) = self.entities.get_mut(id) {
                    e.velocity = *velocity;
                }
            }
            Event::EntityData { .. } => self.apply_entity_data(event),
            Event::Equipment { id, slots } => {
                if let Some(e) = self.entities.get_mut(id) {
                    for (slot, stack) in slots {
                        // Equipment slot ordinals: 0 main hand, 1 offhand.
                        if let Some(h) = e.hands.get_mut(usize::from(*slot)) {
                            *h = Some(stack.item);
                        }
                    }
                }
            }
            Event::Sound { pos, sound } => {
                self.last_sound = Some((*pos, self.tick));
                if let Some(kind) = sound.and_then(AttackSound::of)
                    && self.attack_sounds.len() < 256
                {
                    self.attack_sounds.push((self.tick, *pos, kind));
                }
            }
            Event::Damage {
                entity,
                source_cause,
            } => {
                if *entity == self.player.entity_id {
                    self.player.attacker = Some((*source_cause, self.tick));
                } else if let Some(e) = self.entities.get_mut(entity) {
                    e.hurt_tick = self.tick;
                }
            }
            _ => {}
        }
    }

    /// `set_entity_data` of the player or another entity.
    fn apply_entity_data(&mut self, event: &Event) {
        let Event::EntityData {
            id,
            item,
            pose,
            health,
            living_flags,
            mob_flags,
            int16,
            air,
            villager,
            byte17,
            int17,
            float8,
        } = event
        else {
            return;
        };
        if *id == self.player.entity_id {
            if let Some(p) = pose {
                self.player.pose = *p;
            }
            if let Some(a) = air {
                self.player.air = *a;
            }
        }
        if let Some(e) = self.entities.get_mut(id) {
            if let Some(i) = item {
                e.item = Some(i.clone());
            }
            if let Some(p) = pose {
                e.pose = *p;
            }
            if health.is_some() && e.is_living() {
                e.health = *health;
            }
            if let Some(f) = living_flags {
                let using = f & 1 != 0;
                if using && !e.using_item {
                    e.using_since = self.tick;
                }
                e.using_item = using;
            }
            if let Some(f) = mob_flags
                && !e.is_player()
            {
                e.aggressive = f & 4 != 0;
            }
            if let Some(v) = villager {
                e.profession = u16::try_from(v[1]).ok();
            }
            if let Some(b) = byte17 {
                e.peek = *b;
            }
            if let Some(t) = int17 {
                e.beam_target = *t;
            }
            if let Some(r) = float8
                && e.name() == "area_effect_cloud"
            {
                e.radius = *r;
            }
            if let Some(v) = int16 {
                // Index 16: a creeper's fuse, a slime's size.
                if e.name() == "creeper" {
                    e.swell = *v;
                } else if e.is_slime() {
                    e.size = *v;
                } else if e.name() == "ender_dragon" {
                    e.phase = Some(*v);
                }
            }
        }
    }

    fn apply_inventory(&mut self, event: &Event) {
        match event {
            Event::ContainerContent {
                container,
                state_id,
                items,
                carried,
            } => {
                if *container == 0 {
                    self.inventory.slots.clone_from(items);
                    self.inventory
                        .slots
                        .resize(slot::COUNT, ItemStack::default());
                    self.inventory.state_id = *state_id;
                } else if let Some(m) = self.menu.as_mut().filter(|m| m.id == *container) {
                    m.slots.clone_from(items);
                    m.state_id = *state_id;
                    m.ready = true;
                    for s in m.own_slots()..m.slots.len() {
                        if let Some(p) = m.player_slot(s) {
                            self.inventory.set(p, m.get(s).clone());
                        }
                    }
                }
                self.inventory.carried = carried.clone();
            }
            Event::ContainerSlot {
                container,
                state_id,
                slot: s,
                item,
            } => {
                let Ok(s) = usize::try_from(*s) else {
                    return;
                };
                if *container == 0 {
                    self.inventory.set(s, item.clone());
                    self.inventory.state_id = *state_id;
                } else if let Some(m) = self.menu.as_mut().filter(|m| m.id == *container) {
                    if let Some(slot) = m.slots.get_mut(s) {
                        *slot = item.clone();
                    }
                    m.state_id = *state_id;
                    if let Some(p) = m.player_slot(s) {
                        self.inventory.set(p, item.clone());
                    }
                }
            }
            Event::Cursor(item) => self.inventory.carried = item.clone(),
            Event::InventorySlot { slot: s, item } => {
                if let Some(m) = Inventory::menu_slot_of_inventory_index(*s) {
                    self.inventory.set(m, item.clone());
                }
            }
            Event::HeldSlot(s) => {
                self.inventory.selected = u8::try_from(*s).unwrap_or(0).min(8);
            }
            Event::OpenScreen {
                container,
                menu,
                title,
            } => {
                let kind = soulbot_data::tables::registry::MENU
                    .name(u16::try_from(*menu).unwrap_or(u16::MAX))
                    .unwrap_or("?")
                    .to_owned();
                self.menu = Some(Menu {
                    id: *container,
                    kind,
                    title: title.clone(),
                    ..Menu::default()
                });
            }
            Event::ContainerClose(id) => {
                if self.menu.as_ref().is_some_and(|m| m.id == *id) {
                    self.menu = None;
                }
            }
            Event::ContainerData {
                container,
                property,
                value,
            } => {
                if let Some(m) = self.menu.as_mut().filter(|m| m.id == *container) {
                    match m.data.iter_mut().find(|(p, _)| p == property) {
                        Some((_, v)) => *v = *value,
                        None => m.data.push((*property, *value)),
                    }
                }
            }
            Event::MerchantOffers {
                container, offers, ..
            } => {
                if let Some(m) = self.menu.as_mut().filter(|m| m.id == *container) {
                    m.offers.clone_from(offers);
                }
            }
            _ => {}
        }
    }

    /// Advances the local clocks by one tick (between `set_time` packets).
    pub fn advance_time(&mut self) {
        self.game_time += 1;
        if self.day_rate > 0.0 {
            self.day_time += 1;
        }
    }

    /// Time of day within the day (0..24000).
    pub fn time_of_day(&self) -> i64 {
        self.day_time.rem_euclid(24000)
    }

    /// Whether monsters spawn in the open and beds can be used.
    pub fn is_night(&self) -> bool {
        (12542..23460).contains(&self.time_of_day())
    }

    /// Sets a block locally (server updates and the bot's own predictions).
    pub fn set_block(&mut self, pos: BlockPos, state: u16) {
        let (cx, cz) = (pos.x >> 4, pos.z >> 4);
        let index = (pos.y - self.min_y) >> 4;
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        let Some(chunk) = self.chunks.get_mut(&(cx, cz)) else {
            return;
        };
        let Some(slot) = chunk.sections.get_mut(index) else {
            return;
        };
        let local = local_index(pos);
        let updated = slot.with(local, state);
        *slot = self.pool.intern(updated);
    }

    pub fn is_loaded(&self, x: i32, z: i32) -> bool {
        self.chunks.contains_key(&(x >> 4, z >> 4))
    }

    pub fn loaded_chunks(&self) -> usize {
        self.chunks.len()
    }

    /// Heap bytes of chunk sections this bot alone holds (shared ones are not counted).
    pub fn own_chunk_bytes(&self) -> usize {
        self.chunks
            .values()
            .flat_map(|c| c.sections.iter())
            .filter(|s| Arc::strong_count(s) == 2)
            .map(|s| s.heap_bytes())
            .sum::<usize>()
            + self.chunks.len() * (24 * 8 + 64)
    }

    /// Block states the bot knows within `radius` of `center`, nearest first, matching `pred`.
    /// Search order is deterministic (by distance, then x, y, z).
    pub fn find_blocks(
        &self,
        center: BlockPos,
        radius: i32,
        max: usize,
        pred: impl Fn(BlockState) -> bool,
    ) -> Vec<BlockPos> {
        let mut found = Vec::new();
        let r = radius;
        let min_y = (center.y - r).max(self.min_y);
        let max_y = (center.y + r).min(self.min_y + self.height - 1);
        for (&(cx, cz), chunk) in &self.chunks {
            let (bx, bz) = (cx * 16, cz * 16);
            if bx + 15 < center.x - r
                || bx > center.x + r
                || bz + 15 < center.z - r
                || bz > center.z + r
            {
                continue;
            }
            for (si, section) in chunk.sections.iter().enumerate() {
                let sy = self.min_y + i32::try_from(si).unwrap_or(0) * 16;
                if sy + 15 < min_y || sy > max_y {
                    continue;
                }
                match &**section {
                    Section::Single(s) if !pred(BlockState(*s)) => continue,
                    Section::Packed { palette, .. }
                        if !palette.is_empty() && !palette.iter().any(|&s| pred(BlockState(s))) =>
                    {
                        continue;
                    }
                    _ => {}
                }
                for i in 0..4096usize {
                    let s = section.get(i);
                    if !pred(BlockState(s)) {
                        continue;
                    }
                    let lx = i32::try_from(i & 15).unwrap_or(0);
                    let lz = i32::try_from(i >> 4 & 15).unwrap_or(0);
                    let ly = i32::try_from(i >> 8).unwrap_or(0);
                    let p = BlockPos::new(bx + lx, sy + ly, bz + lz);
                    if (p.x - center.x).abs() <= r
                        && (p.y - center.y).abs() <= r
                        && (p.z - center.z).abs() <= r
                    {
                        found.push(p);
                    }
                }
            }
        }
        found.sort_by_key(|p| (p.dist_sq(center), p.x, p.y, p.z));
        found.truncate(max);
        found
    }

    /// Entities sorted by distance to the player (ties by id), matching `pred`.
    pub fn nearby_entities(&self, radius: f64, pred: impl Fn(&Entity) -> bool) -> Vec<&Entity> {
        let p = self.player.pos;
        let mut out: Vec<&Entity> = self
            .entities
            .values()
            .filter(|e| e.dist_sq(p) <= radius * radius && pred(e))
            .collect();
        out.sort_by(|a, b| a.dist_sq(p).total_cmp(&b.dist_sq(p)).then(a.id.cmp(&b.id)));
        out
    }

    /// The UUID of the player called `name`, if it is in the tab list.
    pub fn player_uuid(&self, name: &str) -> Option<u128> {
        self.players
            .iter()
            .find(|(_, n)| n.eq_ignore_ascii_case(name))
            .map(|(u, _)| *u)
    }

    /// The entity of the player called `name`, if it is in view.
    pub fn player_entity(&self, name: &str) -> Option<&Entity> {
        let uuid = self.player_uuid(name)?;
        self.entities.values().find(|e| e.uuid == uuid)
    }

    /// The block the player stands in.
    pub fn feet(&self) -> BlockPos {
        let p = self.player.pos;
        BlockPos::containing(p[0], p[1] + 1e-3, p[2])
    }
}

fn local_index(pos: BlockPos) -> usize {
    let x = usize::try_from(pos.x & 15).unwrap_or(0);
    let y = usize::try_from(pos.y & 15).unwrap_or(0);
    let z = usize::try_from(pos.z & 15).unwrap_or(0);
    y << 8 | z << 4 | x
}

impl BlockView for World {
    fn state(&self, pos: BlockPos) -> Option<BlockState> {
        if pos.y < self.min_y || pos.y >= self.min_y + self.height {
            return Some(BlockState(0));
        }
        let chunk = self.chunks.get(&(pos.x >> 4, pos.z >> 4))?;
        let index = usize::try_from((pos.y - self.min_y) >> 4).ok()?;
        let section = chunk.sections.get(index)?;
        Some(BlockState(section.get(local_index(pos))))
    }
}
