//! Clientbound play packets decoded into events. Packets bots do not use are skipped; a
//! packet that fails to decode is reported as an error for that packet only.

use soulshale_protocol::codec::DecodeLimited;
use soulshale_protocol::codec::Reader;
use soulshale_protocol::ids::play::clientbound as id;
use soulshale_protocol::item::ItemStack;
use soulshale_protocol::packets::play::clientbound::{
    AddEntity, CookieRequest, DisguisedChat, EntityPositionSync, Login, MoveEntityPos,
    MoveEntityPosRot, OpenScreen, PlayerChat, PlayerPosition, PositionPath, RemoveEntities,
    ResourcePackPush, SetActionBarText, SetEntityMotion, SetEquipment, SetSubtitleText,
    SetTitleText, SpawnInfo, SystemChat, TeleportEntity, VecDelta,
};
use soulshale_protocol::text::Component;
use soulshale_protocol::types::{Identifier, Uuid};
use soulshale_protocol::{Decode, Result};

use crate::BlockPos;

/// Where a chat line came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    System,
    Player,
    ActionBar,
    Title,
    Subtitle,
}

impl ChatKind {
    pub fn name(self) -> &'static str {
        match self {
            ChatKind::System => "system",
            ChatKind::Player => "player",
            ChatKind::ActionBar => "actionbar",
            ChatKind::Title => "title",
            ChatKind::Subtitle => "subtitle",
        }
    }
}

/// A villager or wandering trader offer.
#[derive(Debug, Clone, PartialEq)]
pub struct MerchantOffer {
    pub cost_a: (u16, i32),
    pub cost_b: Option<(u16, i32)>,
    pub result: ItemStack,
    pub out_of_stock: bool,
    pub uses: i32,
    pub max_uses: i32,
    pub special_price: i32,
    pub demand: i32,
    pub price_multiplier: f32,
}

/// The server's dimension and mode after `login` or `respawn`.
#[derive(Debug, Clone, PartialEq)]
pub struct Spawn {
    /// Network id in the `dimension_type` registry.
    pub dimension_type: i32,
    pub dimension: String,
    pub game_mode: i32,
    pub sea_level: i32,
}

impl From<&SpawnInfo> for Spawn {
    fn from(s: &SpawnInfo) -> Self {
        Self {
            dimension_type: s.dimension_type,
            dimension: s.dimension.to_string(),
            game_mode: s.game_mode.id(),
            sea_level: s.sea_level,
        }
    }
}

/// Where the locator bar shows another player, as precise as the server tells.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Locator {
    /// The block the player is in (its chunk is in the bot's view).
    Block(BlockPos),
    /// The chunk the player is in (farther away).
    Chunk(i32, i32),
    /// Only the direction, as Vanilla's azimuth angle in radians (very far away).
    Azimuth(f32),
}

impl Locator {
    /// The horizontal unit direction from the receiver towards the player of an azimuth
    /// (Vanilla: `atan2` of the receiver-to-source vector rotated clockwise by 90°).
    pub fn azimuth_direction(angle: f32) -> [f64; 2] {
        let a = f64::from(angle);
        [-a.sin(), a.cos()]
    }
}

/// A decoded clientbound play packet.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    KeepAlive(i64),
    Ping(i32),
    Disconnect(String),
    StartConfiguration,
    CookieRequest(Identifier),
    ResourcePackPush {
        id: Uuid,
        url: String,
    },
    Login {
        entity_id: i32,
        spawn: Spawn,
    },
    Respawn(Spawn),
    /// `player_position`: id, absolute or relative position/velocity/rotation.
    Teleport {
        id: i32,
        pos: [f64; 3],
        delta: [f64; 3],
        rot: [f32; 2],
        relatives: i32,
    },
    ChunkBatchStart,
    ChunkBatchFinished,
    /// `level_chunk_with_light`: the section data (block entities and light are dropped).
    Chunk {
        x: i32,
        z: i32,
        sections: Vec<u8>,
    },
    ForgetChunk {
        x: i32,
        z: i32,
    },
    BlockUpdate {
        pos: BlockPos,
        state: u32,
    },
    /// `section_blocks_update`: section coordinates and `(packed local pos, state)`.
    SectionBlocks {
        section: [i32; 3],
        changes: Vec<(u16, u32)>,
    },
    BlockChangedAck(i32),
    AddEntity {
        id: i32,
        uuid: u128,
        kind: u16,
        pos: [f64; 3],
        data: i32,
        /// Body yaw in degrees.
        yaw: f32,
    },
    MoveEntity {
        id: i32,
        delta: [f64; 3],
        /// The new body yaw in degrees, when the packet carries one.
        yaw: Option<f32>,
    },
    /// `update_mob_effect`: an effect (`minecraft:mob_effect` id) on an entity, with its
    /// amplifier (0: level I).
    Effect {
        id: i32,
        effect: i32,
        amplifier: i32,
    },
    /// `remove_mob_effect`.
    EffectGone {
        id: i32,
        effect: i32,
    },
    /// `move_entity_rot`: only the body rotation changed.
    EntityYaw {
        id: i32,
        yaw: f32,
    },
    EntityAt {
        id: i32,
        yaw: Option<f32>,
        pos: [f64; 3],
    },
    RemoveEntities(Vec<i32>),
    EntityMotion {
        id: i32,
        velocity: [f64; 3],
    },
    /// `set_entity_data`: the item of an item entity, the pose (sleeping, …), the health and
    /// flags of a living entity and a creeper's fuse direction, when the packet carries them.
    EntityData {
        id: i32,
        item: Option<ItemStack>,
        pose: Option<i32>,
        health: Option<f32>,
        /// `LivingEntity.DATA_LIVING_ENTITY_FLAGS` (1: using an item).
        living_flags: Option<u8>,
        /// `Mob.DATA_MOB_FLAGS_ID` (4: aggressive); also other entities' byte at index 15.
        mob_flags: Option<u8>,
        /// The int at index 16: `Creeper.DATA_SWELL_DIR` for creepers, `Slime.DATA_ID_SIZE`
        /// for slimes and magma cubes.
        int16: Option<i32>,
        /// `Entity.DATA_AIR_SUPPLY_ID`: ticks of breath left (300 when full).
        air: Option<i32>,
        /// Villager data: type, profession and level (registry ids, level 1..=5).
        villager: Option<[i32; 3]>,
        /// The byte at index 17: `Shulker.DATA_PEEK_ID` (0 closed, up to 100 open).
        byte17: Option<u8>,
        /// The int at index 17: `Guardian.DATA_ID_ATTACK_TARGET` (0: none).
        int17: Option<i32>,
        /// The float at index 8: `AreaEffectCloud.DATA_RADIUS`.
        float8: Option<f32>,
    },
    /// `set_equipment`: what an entity wears and holds (equipment slot ordinal, stack).
    Equipment {
        id: i32,
        slots: Vec<(u8, ItemStack)>,
    },
    /// A sound at a position: its `minecraft:sound_event` id (`None`: sent inline by name).
    Sound {
        pos: [f64; 3],
        sound: Option<u16>,
    },
    EntityEvent {
        id: i32,
        event: u8,
    },
    Health {
        health: f32,
        food: i32,
        saturation: f32,
    },
    Experience {
        progress: f32,
        level: i32,
        total: i32,
    },
    ContainerContent {
        container: i32,
        state_id: i32,
        items: Vec<ItemStack>,
        carried: ItemStack,
    },
    ContainerSlot {
        container: i32,
        state_id: i32,
        slot: i16,
        item: ItemStack,
    },
    Cursor(ItemStack),
    /// `set_player_inventory`: a slot of the player's inventory by inventory index.
    InventorySlot {
        slot: i32,
        item: ItemStack,
    },
    HeldSlot(i32),
    OpenScreen {
        container: i32,
        menu: i32,
        title: String,
    },
    ContainerClose(i32),
    ContainerData {
        container: i32,
        property: i16,
        value: i16,
    },
    MerchantOffers {
        container: i32,
        offers: Vec<MerchantOffer>,
        level: i32,
    },
    /// `set_time`: game time and, when a clock is included, its total ticks and rate.
    Time {
        game_time: i64,
        clock: Option<(i64, f32)>,
    },
    GameEvent {
        event: u8,
        param: f32,
    },
    /// Chat, system messages, action bar and titles as text components (rendered with a
    /// language table by the world model).
    Chat {
        kind: ChatKind,
        text: Box<Component>,
        sender: Option<Box<Component>>,
        /// Network id in the `chat_type` registry (player chat: chat, `/msg`, `/say`, team).
        chat_type: Option<i32>,
    },
    TakeItem {
        item_entity: i32,
        collector: i32,
        amount: i32,
    },
    Damage {
        entity: i32,
        source_cause: i32,
    },
    Death {
        message: Box<Component>,
    },
    /// Players added to the tab list: (uuid, name).
    PlayerInfo(Vec<(u128, String)>),
    PlayerRemove(Vec<u128>),
    /// `waypoint`: where the locator bar shows a player (`None`: no longer shown).
    Waypoint {
        uuid: u128,
        target: Option<Locator>,
    },
    CommandSuggestions {
        id: i32,
        start: i32,
        length: i32,
        suggestions: Vec<String>,
    },
}

/// Decodes one play frame. `Ok(None)`: a packet bots do not use.
pub fn decode(frame: &[u8]) -> Result<Option<Event>> {
    let mut r = Reader::new(frame);
    let packet = r.varint()?;
    let e = match packet {
        id::KEEP_ALIVE => Event::KeepAlive(r.i64()?),
        id::PING => Event::Ping(r.i32()?),
        id::DISCONNECT => {
            let reason = soulshale_protocol::packets::play::clientbound::Disconnect::decode(&mut r)
                .map_or_else(|_| "?".to_owned(), |d| d.reason.plain());
            Event::Disconnect(reason)
        }
        id::START_CONFIGURATION => Event::StartConfiguration,
        id::COOKIE_REQUEST => Event::CookieRequest(CookieRequest::decode(&mut r)?.key),
        id::RESOURCE_PACK_PUSH => {
            let p = ResourcePackPush::decode(&mut r)?;
            Event::ResourcePackPush {
                id: p.id,
                url: p.url,
            }
        }
        id::LOGIN => {
            let l = Login::decode(&mut r)?;
            Event::Login {
                entity_id: l.entity_id,
                spawn: Spawn::from(&l.spawn),
            }
        }
        id::RESPAWN => Event::Respawn(Spawn::from(&SpawnInfo::decode(&mut r)?)),
        id::PLAYER_POSITION => {
            let p = PlayerPosition::decode(&mut r)?;
            let c = p.change;
            Event::Teleport {
                id: p.teleport_id,
                pos: [c.position.x, c.position.y, c.position.z],
                delta: [c.delta.x, c.delta.y, c.delta.z],
                rot: [c.y_rot, c.x_rot],
                relatives: p.relatives,
            }
        }
        id::CHUNK_BATCH_START => Event::ChunkBatchStart,
        id::CHUNK_BATCH_FINISHED => Event::ChunkBatchFinished,
        id::LEVEL_CHUNK_WITH_LIGHT => chunk(&mut r)?,
        id::FORGET_LEVEL_CHUNK => {
            // `ChunkPos` as one long: x in the low, z in the high 32 bits.
            let packed = r.i64()?;
            Event::ForgetChunk {
                x: low_i32(packed),
                z: low_i32(packed >> 32),
            }
        }
        id::BLOCK_UPDATE => Event::BlockUpdate {
            pos: BlockPos::unpack(r.i64()?),
            state: varint_u32(&mut r)?,
        },
        id::SECTION_BLOCKS_UPDATE => section_blocks(&mut r)?,
        id::BLOCK_CHANGED_ACK => Event::BlockChangedAck(r.varint()?),
        _ => return entities(packet, &mut r),
    };
    Ok(Some(e))
}

/// Entities, health and experience.
fn entities(packet: i32, r: &mut Reader<'_>) -> Result<Option<Event>> {
    let e = match packet {
        id::ADD_ENTITY => {
            let e = AddEntity::decode(r)?;
            Event::AddEntity {
                id: e.entity_id,
                uuid: e.uuid.0,
                kind: u16::try_from(e.entity_type).unwrap_or(u16::MAX),
                pos: [e.position.x, e.position.y, e.position.z],
                data: e.data,
                yaw: angle(e.y_rot),
            }
        }
        id::MOVE_ENTITY_POS => {
            let m = MoveEntityPos::decode(r)?;
            Event::MoveEntity {
                id: m.entity_id,
                delta: delta_blocks(&m.delta),
                yaw: None,
            }
        }
        id::MOVE_ENTITY_POS_ROT => {
            let m = MoveEntityPosRot::decode(r)?;
            Event::MoveEntity {
                id: m.entity_id,
                delta: delta_blocks(&m.delta),
                yaw: Some(angle(m.y_rot)),
            }
        }
        // Entity, effect, amplifier, duration, flags.
        id::UPDATE_MOB_EFFECT => Event::Effect {
            id: r.varint()?,
            effect: r.varint()?,
            amplifier: r.varint()?,
        },
        id::REMOVE_MOB_EFFECT => Event::EffectGone {
            id: r.varint()?,
            effect: r.varint()?,
        },
        // Entity id, yaw and pitch as angle bytes, on ground.
        id::MOVE_ENTITY_ROT => {
            let id = r.varint()?;
            #[allow(clippy::cast_possible_wrap, reason = "an angle byte")]
            let yaw = angle(r.u8()? as i8);
            Event::EntityYaw { id, yaw }
        }
        id::ENTITY_POSITION_SYNC => {
            let s = EntityPositionSync::decode(r)?;
            let p = match s.path {
                PositionPath::Linear(p) | PositionPath::OneStep(p, _, _) => p,
                PositionPath::Stepped(steps, _) => match steps.last() {
                    Some((p, _)) => *p,
                    None => return Ok(None),
                },
            };
            Event::EntityAt {
                id: s.entity_id,
                pos: [p.x, p.y, p.z],
                yaw: Some(s.y_rot),
            }
        }
        id::TELEPORT_ENTITY => {
            let t = TeleportEntity::decode(r)?;
            // Relative teleports of other entities are rare; the next sync corrects them.
            if t.relatives & 0b111 != 0 {
                return Ok(None);
            }
            let p = t.change.position;
            Event::EntityAt {
                id: t.entity_id,
                pos: [p.x, p.y, p.z],
                yaw: (t.relatives & 0b1000 == 0).then_some(t.change.y_rot),
            }
        }
        id::REMOVE_ENTITIES => Event::RemoveEntities(RemoveEntities::decode(r)?.ids.0),
        id::SET_ENTITY_MOTION => {
            let m = SetEntityMotion::decode(r)?;
            let v = m.movement.0;
            Event::EntityMotion {
                id: m.entity_id,
                velocity: [v.x, v.y, v.z],
            }
        }
        id::SET_ENTITY_DATA => return entity_data(r),
        id::SOUND => sound(r)?,
        id::SET_EQUIPMENT => {
            let m = SetEquipment::decode(r)?;
            Event::Equipment {
                id: m.entity_id,
                slots: m.slots,
            }
        }
        id::ENTITY_EVENT => Event::EntityEvent {
            id: r.i32()?,
            event: r.u8()?,
        },
        id::SET_HEALTH => Event::Health {
            health: r.f32()?,
            food: r.varint()?,
            saturation: r.f32()?,
        },
        id::SET_EXPERIENCE => Event::Experience {
            progress: r.f32()?,
            level: r.varint()?,
            total: r.varint()?,
        },
        _ => return inventory_and_more(packet, r),
    };
    Ok(Some(e))
}

/// Inventory and menus, time, deaths, the tab list, suggestions; then chat.
fn inventory_and_more(packet: i32, r: &mut Reader<'_>) -> Result<Option<Event>> {
    let e = match packet {
        id::CONTAINER_SET_CONTENT => container_content(r)?,
        id::CONTAINER_SET_SLOT => Event::ContainerSlot {
            container: r.varint()?,
            state_id: r.varint()?,
            slot: r.i16()?,
            item: ItemStack::decode_plain(r)?,
        },
        id::SET_CURSOR_ITEM => Event::Cursor(ItemStack::decode_plain(r)?),
        id::SET_PLAYER_INVENTORY => Event::InventorySlot {
            slot: r.varint()?,
            item: ItemStack::decode_plain(r)?,
        },
        id::SET_HELD_SLOT => Event::HeldSlot(r.varint()?),
        id::OPEN_SCREEN => {
            let o = OpenScreen::decode(r)?;
            Event::OpenScreen {
                container: o.container_id,
                menu: o.menu,
                title: o.title.plain(),
            }
        }
        id::CONTAINER_CLOSE => Event::ContainerClose(r.varint()?),
        id::CONTAINER_SET_DATA => Event::ContainerData {
            container: r.varint()?,
            property: r.i16()?,
            value: r.i16()?,
        },
        id::MERCHANT_OFFERS => merchant_offers(r)?,
        id::SET_TIME => time(r)?,
        id::GAME_EVENT => Event::GameEvent {
            event: r.u8()?,
            param: r.f32()?,
        },
        id::TAKE_ITEM_ENTITY => Event::TakeItem {
            item_entity: r.varint()?,
            collector: r.varint()?,
            amount: r.varint()?,
        },
        id::DAMAGE_EVENT => {
            let entity = r.varint()?;
            let _source_type = r.varint()?;
            Event::Damage {
                entity,
                source_cause: r.varint()? - 1,
            }
        }
        id::PLAYER_COMBAT_KILL => {
            let _player = r.varint()?;
            let message =
                Component::decode_limited(r, 2_097_152).unwrap_or_else(|_| Component::text(""));
            Event::Death {
                message: Box::new(message),
            }
        }
        id::PLAYER_INFO_UPDATE => {
            let u = soulshale_protocol::packets::play::clientbound::PlayerInfoUpdate::decode(r)?;
            Event::PlayerInfo(
                u.entries
                    .into_iter()
                    .filter_map(|e| Some((e.id.0, e.profile?.name)))
                    .collect(),
            )
        }
        id::PLAYER_INFO_REMOVE => Event::PlayerRemove(
            soulshale_protocol::packets::play::clientbound::PlayerInfoRemove::decode(r)?
                .ids
                .into_iter()
                .map(|u| u.0)
                .collect(),
        ),
        id::WAYPOINT => {
            use soulshale_protocol::packets::play::clientbound::{
                Waypoint, WaypointOperation, WaypointTarget,
            };
            let w = Waypoint::decode(r)?;
            let Ok(uuid) = w.id else {
                return Ok(None);
            };
            let target = match (w.operation, w.target) {
                (WaypointOperation::Untrack, _) | (_, WaypointTarget::Empty) => None,
                (_, WaypointTarget::Position { x, y, z }) => {
                    Some(Locator::Block(BlockPos::new(x, y, z)))
                }
                (_, WaypointTarget::Chunk { x, z }) => Some(Locator::Chunk(x, z)),
                (_, WaypointTarget::Azimuth(a)) => Some(Locator::Azimuth(a)),
            };
            Event::Waypoint {
                uuid: uuid.0,
                target,
            }
        }
        id::COMMAND_SUGGESTIONS => {
            let s = soulshale_protocol::packets::play::clientbound::CommandSuggestions::decode(r)?;
            Event::CommandSuggestions {
                id: s.id,
                start: s.start,
                length: s.length,
                suggestions: s.suggestions.into_iter().map(|s| s.text).collect(),
            }
        }
        _ => return chat(packet, r),
    };
    Ok(Some(e))
}

fn chat(packet: i32, r: &mut Reader<'_>) -> Result<Option<Event>> {
    let (kind, text, sender, chat_type) = match packet {
        id::SYSTEM_CHAT => {
            let m = SystemChat::decode(r)?;
            let kind = if m.overlay {
                ChatKind::ActionBar
            } else {
                ChatKind::System
            };
            (kind, m.content, None, None)
        }
        id::PLAYER_CHAT => {
            let m = PlayerChat::decode(r)?;
            let text = m
                .unsigned_content
                .unwrap_or_else(|| Component::text(m.content.clone()));
            (
                ChatKind::Player,
                text,
                Some(m.chat_type.name),
                Some(m.chat_type.chat_type),
            )
        }
        id::DISGUISED_CHAT => {
            let m = DisguisedChat::decode(r)?;
            (
                ChatKind::Player,
                m.message,
                Some(m.chat_type.name),
                Some(m.chat_type.chat_type),
            )
        }
        id::SET_ACTION_BAR_TEXT => (
            ChatKind::ActionBar,
            SetActionBarText::decode(r)?.text,
            None,
            None,
        ),
        id::SET_TITLE_TEXT => (ChatKind::Title, SetTitleText::decode(r)?.text, None, None),
        id::SET_SUBTITLE_TEXT => (
            ChatKind::Subtitle,
            SetSubtitleText::decode(r)?.text,
            None,
            None,
        ),
        _ => return Ok(None),
    };
    Ok(Some(Event::Chat {
        kind,
        text: Box::new(text),
        sender: sender.map(Box::new),
        chat_type,
    }))
}

fn low_i32(v: i64) -> i32 {
    // Truncation to the low 32 bits is the packed format.
    i32::from_ne_bytes(u32::try_from(v & 0xFFFF_FFFF).unwrap_or(0).to_ne_bytes())
}

fn varint_u32(r: &mut Reader<'_>) -> Result<u32> {
    let v = r.varint()?;
    u32::try_from(v).map_err(|_| soulshale_protocol::Error::Invalid("negative id"))
}

/// An angle byte (256 steps per turn) in degrees.
fn angle(b: i8) -> f32 {
    f32::from(b) * 360.0 / 256.0
}

fn delta_blocks(delta: &VecDelta) -> [f64; 3] {
    let mut out = [0.0; 3];
    let mut add = |d: &[i16; 3]| {
        for (o, v) in out.iter_mut().zip(d) {
            *o += f64::from(*v) / 4096.0;
        }
    };
    match delta {
        VecDelta::Linear(d) | VecDelta::OneStep(_, d, _) => add(d),
        VecDelta::Stepped(steps, _) => steps.iter().for_each(|(_, d)| add(d)),
    }
    out
}

fn chunk(r: &mut Reader<'_>) -> Result<Event> {
    let x = r.i32()?;
    let z = r.i32()?;
    // Heightmaps: (type, long array) pairs.
    let maps = r.len_prefix("heightmaps", 16, 2)?;
    for _ in 0..maps {
        let _type = r.varint()?;
        let longs = r.len_prefix("heightmap", 1024, 8)?;
        r.skip(longs * 8)?;
    }
    let len = r.len_prefix("chunk data", 2_097_152, 1)?;
    let sections = r.take(len)?.to_vec();
    Ok(Event::Chunk { x, z, sections })
}

fn section_blocks(r: &mut Reader<'_>) -> Result<Event> {
    // `SectionPos` packed: x 22 bits, z 22 bits, y 20 bits.
    let p = r.i64()?;
    let sx = p >> 42;
    let sy = (p << 44) >> 44;
    let sz = (p << 22) >> 42;
    let section = [sx, sy, sz].map(|v| i32::try_from(v).unwrap_or(0));
    let n = r.len_prefix("section changes", 4096, 1)?;
    let mut changes = Vec::with_capacity(n);
    for _ in 0..n {
        let v = r.varlong()?;
        let local = u16::try_from(v & 0xFFF).unwrap_or(0);
        let state = u32::try_from(v >> 12).unwrap_or(0);
        changes.push((local, state));
    }
    Ok(Event::SectionBlocks { section, changes })
}

/// `LivingEntity.DATA_HEALTH_ID`.
const HEALTH_INDEX: u8 = 9;
/// `LivingEntity.DATA_LIVING_ENTITY_FLAGS`.
const LIVING_FLAGS_INDEX: u8 = 8;
/// `Mob.DATA_MOB_FLAGS_ID`.
const MOB_FLAGS_INDEX: u8 = 15;
/// `Creeper.DATA_SWELL_DIR`.
const SWELL_INDEX: u8 = 16;
/// `Entity.DATA_AIR_SUPPLY_ID`.
const AIR_INDEX: u8 = 1;
/// `Shulker.DATA_PEEK_ID` (byte), `Guardian.DATA_ID_ATTACK_TARGET` (int).
const INDEX_17: u8 = 17;
/// `AreaEffectCloud.DATA_RADIUS` (float; a byte, the living flags, on living entities).
const INDEX_8: u8 = 8;

/// Entity data: the air supply, the item of item entities, the pose, the health (index 9 as a float; the
/// world model keeps it for living entities only), the living and mob flags and the int at
/// index 16. Decoding stops at the first value of a type it does not know; what was read
/// before is kept.
fn entity_data(r: &mut Reader<'_>) -> Result<Option<Event>> {
    let id = r.varint()?;
    let (mut item, mut pose, mut health) = (None, None, None);
    let (mut living_flags, mut mob_flags, mut int16) = (None, None, None);
    let mut air = None;
    let (mut villager, mut byte17, mut int17) = (None, None, None);
    let mut float8 = None;
    loop {
        let index = r.u8()?;
        if index == 0xFF {
            break;
        }
        match r.varint()? {
            0 => {
                let v = r.u8()?;
                match index {
                    LIVING_FLAGS_INDEX => living_flags = Some(v),
                    MOB_FLAGS_INDEX => mob_flags = Some(v),
                    INDEX_17 => byte17 = Some(v),
                    _ => {}
                }
            }
            8 => r.skip(1)?,
            1 => {
                let v = r.varint()?;
                match index {
                    SWELL_INDEX => int16 = Some(v),
                    AIR_INDEX => air = Some(v),
                    INDEX_17 => int17 = Some(v),
                    _ => {}
                }
            }
            12 | 14 | 15 | 19 => {
                r.varint()?;
            }
            // An optional living entity reference (a UUID), villager data (three ints).
            13 => {
                if r.u8()? != 0 {
                    r.skip(16)?;
                }
            }
            18 => {
                villager = Some([r.varint()?, r.varint()?, r.varint()?]);
            }
            // The effect particles: an empty list is read past (a server may send it with
            // every change, and a creeper's fuse comes after it); particles stop decoding.
            17 => {
                if r.varint()? != 0 {
                    break;
                }
            }
            2 => {
                r.varlong()?;
            }
            3 => {
                let v = r.f32()?;
                match index {
                    HEALTH_INDEX => health = Some(v),
                    INDEX_8 => float8 = Some(v),
                    _ => {}
                }
            }
            7 => item = Some(ItemStack::decode_plain(r)?),
            20 => pose = Some(r.varint()?),
            // String, component and optional component (a custom name), rotations, block
            // position and optional block position: skipped, the values after them count.
            4 => {
                r.string(32767)?;
            }
            5 => {
                soulshale_protocol::types::Nbt::decode_limited(r, 2_097_152)?;
            }
            6 => {
                if r.u8()? != 0 {
                    soulshale_protocol::types::Nbt::decode_limited(r, 2_097_152)?;
                }
            }
            9 => r.skip(12)?,
            10 => r.skip(8)?,
            11 => {
                if r.u8()? != 0 {
                    r.skip(8)?;
                }
            }
            _ => break,
        }
    }
    let flags = living_flags.is_some()
        || mob_flags.is_some()
        || int16.is_some()
        || air.is_some()
        || villager.is_some()
        || byte17.is_some()
        || int17.is_some()
        || float8.is_some();
    if item.is_none() && pose.is_none() && health.is_none() && !flags {
        return Ok(None);
    }
    Ok(Some(Event::EntityData {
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
    }))
}

/// `sound`: the sound event (`Holder<SoundEvent>` by id + 1 or inline) and the position.
fn sound(r: &mut Reader<'_>) -> Result<Event> {
    let holder = r.varint()?;
    let sound = if holder == 0 {
        let _name = r.string(32767)?;
        if r.u8()? != 0 {
            r.skip(4)?;
        }
        None
    } else {
        u16::try_from(holder - 1).ok()
    };
    let _source = r.varint()?;
    let mut c = [0.0; 3];
    for v in &mut c {
        *v = f64::from(r.i32()?) / 8.0;
    }
    Ok(Event::Sound { pos: c, sound })
}

fn container_content(r: &mut Reader<'_>) -> Result<Event> {
    let container = r.varint()?;
    let state_id = r.varint()?;
    let n = r.len_prefix("container items", 1024, 1)?;
    let mut items = Vec::with_capacity(n);
    for _ in 0..n {
        items.push(ItemStack::decode_plain(r)?);
    }
    let carried = ItemStack::decode_plain(r)?;
    Ok(Event::ContainerContent {
        container,
        state_id,
        items,
        carried,
    })
}

fn item_cost(r: &mut Reader<'_>) -> Result<(u16, i32)> {
    let item = u16::try_from(r.varint()?).unwrap_or(0);
    let count = r.varint()?;
    // `DataComponentExactPredicate`: typed components without length prefixes. Trades with
    // component requirements cannot be measured here.
    if r.varint()? != 0 {
        return Err(soulshale_protocol::Error::Invalid("cost with components"));
    }
    Ok((item, count))
}

fn merchant_offers(r: &mut Reader<'_>) -> Result<Event> {
    let container = r.varint()?;
    let n = r.len_prefix("offers", 256, 1)?;
    let mut offers = Vec::with_capacity(n);
    for _ in 0..n {
        let cost_a = item_cost(r)?;
        let result = ItemStack::decode_plain(r)?;
        let cost_b = if r.u8()? != 0 {
            Some(item_cost(r)?)
        } else {
            None
        };
        let out_of_stock = r.u8()? != 0;
        let uses = r.i32()?;
        let max_uses = r.i32()?;
        let _xp = r.i32()?;
        let special_price = r.i32()?;
        let price_multiplier = r.f32()?;
        let demand = r.i32()?;
        offers.push(MerchantOffer {
            cost_a,
            cost_b,
            result,
            out_of_stock,
            uses,
            max_uses,
            special_price,
            demand,
            price_multiplier,
        });
    }
    let level = r.varint()?;
    Ok(Event::MerchantOffers {
        container,
        offers,
        level,
    })
}

fn time(r: &mut Reader<'_>) -> Result<Event> {
    let game_time = r.i64()?;
    let n = r.len_prefix("clocks", 64, 1)?;
    let mut clock = None;
    for _ in 0..n {
        let _clock = r.varint()?;
        let total = r.varlong()?;
        let _partial = r.f32()?;
        let rate = r.f32()?;
        // The first clock is the overworld's day clock.
        clock.get_or_insert((total, rate));
    }
    Ok(Event::Time { game_time, clock })
}
