//! Serverbound play packets as bodies (packet id + fields), ready for
//! [`crate::Connection::queue_body`].

use soulshale_protocol::codec::{Encode, write_str, write_varint};
use soulshale_protocol::components_nbt::hash;
use soulshale_protocol::ids::play::serverbound as id;
use soulshale_protocol::item::{InstalledRegistries, ItemStack};

use crate::{BlockPos, Face};

/// A packet body under construction.
#[derive(Debug)]
pub struct Body(pub Vec<u8>);

impl Body {
    fn new(packet: i32) -> Self {
        let mut b = Vec::with_capacity(32);
        write_varint(&mut b, packet);
        Self(b)
    }

    fn varint(mut self, v: i32) -> Self {
        write_varint(&mut self.0, v);
        self
    }

    fn put<T: Encode + ?Sized>(mut self, v: &T) -> Self {
        v.encode(&mut self.0);
        self
    }

    fn str(mut self, s: &str) -> Self {
        write_str(&mut self.0, s);
        self
    }

    fn byte(mut self, b: u8) -> Self {
        self.0.push(b);
        self
    }
}

/// Hands of `InteractionHand`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hand {
    Main = 0,
    Off = 1,
}

/// `ServerboundPlayerActionPacket.Action`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DigAction {
    Start = 0,
    Abort = 2,
    Stop = 3,
    DropAll = 4,
    DropOne = 5,
    ReleaseUseItem = 6,
    // 26.4 put `CANCEL_USE_ITEM` (7) before it.
    SwapOffhand = 8,
}

/// `ServerboundPlayerCommandPacket.Action`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    StopSleeping = 0,
    StartSprinting = 1,
    StopSprinting = 2,
}

/// `ContainerInput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickMode {
    Pickup = 0,
    QuickMove = 1,
    Swap = 2,
    Throw = 4,
}

/// Movement flags of the `move_player_*` packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MoveFlags {
    pub on_ground: bool,
    pub horizontal_collision: bool,
}

impl MoveFlags {
    fn bits(self) -> u8 {
        u8::from(self.on_ground) | (u8::from(self.horizontal_collision) << 1)
    }
}

/// Keys pressed this tick (`player_input`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Keys {
    pub forward: bool,
    pub backward: bool,
    pub left: bool,
    pub right: bool,
    pub jump: bool,
    pub shift: bool,
    pub sprint: bool,
}

impl Keys {
    pub fn bits(self) -> u8 {
        [
            self.forward,
            self.backward,
            self.left,
            self.right,
            self.jump,
            self.shift,
            self.sprint,
        ]
        .iter()
        .rev()
        .fold(0u8, |acc, b| (acc << 1) | u8::from(*b))
    }
}

pub fn keep_alive(v: i64) -> Body {
    Body::new(id::KEEP_ALIVE).put(&v)
}

pub fn pong(v: i32) -> Body {
    Body::new(id::PONG).put(&v)
}

pub fn accept_teleport(teleport: i32, pos: [f64; 3], rot: [f32; 2]) -> Body {
    Body::new(id::ACCEPT_TELEPORTATION)
        .varint(teleport)
        .put(&pos[0])
        .put(&pos[1])
        .put(&pos[2])
        .put(&rot[0])
        .put(&rot[1])
}

pub fn move_pos_rot(pos: [f64; 3], rot: [f32; 2], flags: MoveFlags) -> Body {
    Body::new(id::MOVE_PLAYER_POS_ROT)
        .put(&pos[0])
        .put(&pos[1])
        .put(&pos[2])
        .put(&rot[0])
        .put(&rot[1])
        .byte(flags.bits())
}

pub fn move_pos(pos: [f64; 3], flags: MoveFlags) -> Body {
    Body::new(id::MOVE_PLAYER_POS)
        .put(&pos[0])
        .put(&pos[1])
        .put(&pos[2])
        .byte(flags.bits())
}

pub fn move_rot(rot: [f32; 2], flags: MoveFlags) -> Body {
    Body::new(id::MOVE_PLAYER_ROT)
        .put(&rot[0])
        .put(&rot[1])
        .byte(flags.bits())
}

pub fn move_status(flags: MoveFlags) -> Body {
    Body::new(id::MOVE_PLAYER_STATUS_ONLY).byte(flags.bits())
}

pub fn player_input(keys: Keys) -> Body {
    Body::new(id::PLAYER_INPUT).byte(keys.bits())
}

pub fn client_tick_end() -> Body {
    Body::new(id::CLIENT_TICK_END)
}

pub fn player_loaded() -> Body {
    Body::new(id::PLAYER_LOADED)
}

pub fn chunk_batch_received(chunks_per_tick: f32) -> Body {
    Body::new(id::CHUNK_BATCH_RECEIVED).put(&chunks_per_tick)
}

pub fn player_command(entity: i32, action: Command) -> Body {
    Body::new(id::PLAYER_COMMAND)
        .varint(entity)
        .varint(action as i32)
        .varint(0)
}

pub fn player_action(action: DigAction, pos: BlockPos, face: Face, sequence: i32) -> Body {
    Body::new(id::PLAYER_ACTION)
        .varint(action as i32)
        .put(&pos.pack())
        .byte(face as u8)
        .varint(sequence)
}

/// `use_item_on`: `cursor` is the hit point inside the block (0..1 per axis).
pub fn use_item_on(hand: Hand, pos: BlockPos, face: Face, cursor: [f32; 3], sequence: i32) -> Body {
    Body::new(id::USE_ITEM_ON)
        .varint(hand as i32)
        .put(&pos.pack())
        .varint(face as i32)
        .put(&cursor[0])
        .put(&cursor[1])
        .put(&cursor[2])
        .put(&false)
        .put(&false)
        .varint(sequence)
}

pub fn use_item(hand: Hand, sequence: i32, rot: [f32; 2]) -> Body {
    Body::new(id::USE_ITEM)
        .varint(hand as i32)
        .varint(sequence)
        .put(&rot[0])
        .put(&rot[1])
}

pub fn set_carried_item(slot: i16) -> Body {
    Body::new(id::SET_CARRIED_ITEM).put(&slot)
}

pub fn attack(entity: i32) -> Body {
    Body::new(id::ATTACK).varint(entity)
}

/// `interact` at the entity's origin (`location` zero, low-precision encoding).
pub fn interact(entity: i32, hand: Hand, sneaking: bool) -> Body {
    Body::new(id::INTERACT)
        .varint(entity)
        .varint(hand as i32)
        .byte(0)
        .put(&sneaking)
}

/// `punch`: the arm swings (a swing at nothing; it resets the attack strength).
pub fn punch() -> Body {
    Body::new(id::PUNCH)
}

pub fn respawn() -> Body {
    Body::new(id::CLIENT_COMMAND).varint(0)
}

/// An unsigned chat message (offline mode: no profile key, no signature).
pub fn chat(message: &str) -> Body {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
    Body::new(id::CHAT)
        .str(message)
        .put(&millis)
        .put(&0i64)
        .put(&false)
        .varint(0)
        .byte(0)
        .byte(0)
        .byte(0)
        .byte(0)
}

/// A command without the leading `/` (unsigned: offline mode has no signing keys).
pub fn chat_command(command: &str) -> Body {
    Body::new(id::CHAT_COMMAND).str(command)
}

pub fn command_suggestion(request: i32, text: &str) -> Body {
    Body::new(id::COMMAND_SUGGESTION).varint(request).str(text)
}

pub fn container_close(container: i32) -> Body {
    Body::new(id::CONTAINER_CLOSE).varint(container)
}

pub fn container_button(container: i32, button: i32) -> Body {
    Body::new(id::CONTAINER_BUTTON_CLICK)
        .varint(container)
        .varint(button)
}

pub fn select_trade(index: i32) -> Body {
    Body::new(id::SELECT_TRADE).varint(index)
}

pub fn rename_item(name: &str) -> Body {
    Body::new(id::RENAME_ITEM).str(name)
}

/// `container_click` with the client's predicted slot changes and carried stack, as hashes.
pub fn container_click(
    container: i32,
    state_id: i32,
    slot: i16,
    button: i8,
    mode: ClickMode,
    changed: &[(i16, ItemStack)],
    carried: &ItemStack,
) -> Body {
    let mut b = Body::new(id::CONTAINER_CLICK)
        .varint(container)
        .varint(state_id)
        .put(&slot)
        .put(&button)
        .varint(mode as i32);
    write_varint(&mut b.0, i32::try_from(changed.len()).unwrap_or(0));
    for (s, stack) in changed {
        s.encode(&mut b.0);
        hashed_stack(&mut b.0, stack);
    }
    hashed_stack(&mut b.0, carried);
    b
}

/// `HashedStack`: optional (item, count, hashed component patch).
fn hashed_stack(out: &mut Vec<u8>, stack: &ItemStack) {
    if stack.is_empty() {
        out.push(0);
        return;
    }
    out.push(1);
    write_varint(out, i32::from(stack.item));
    write_varint(out, stack.count);
    let (added, removed): (Vec<(u16, i32)>, Vec<u16>) = match stack.patch() {
        Some(p) => (
            p.added
                .iter()
                .filter_map(|(t, v)| Some((*t, hash(*t, v, &InstalledRegistries).ok()?)))
                .collect(),
            p.removed.clone(),
        ),
        None => (Vec::new(), Vec::new()),
    };
    write_varint(out, i32::try_from(added.len()).unwrap_or(0));
    for (t, h) in added {
        write_varint(out, i32::from(t));
        h.encode(out);
    }
    write_varint(out, i32::try_from(removed.len()).unwrap_or(0));
    for t in removed {
        write_varint(out, i32::from(t));
    }
}
