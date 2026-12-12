//! Room in a full inventory, the way a player makes it: turn away from where the items lie,
//! stand still, open the inventory and throw the cheapest junk stack out (the keep ranking of
//! [`crate::value`]; protected items never go). With nothing cheap left to throw, the
//! materials go into a chest (one nearby, the one carried, or one made from planks), like
//! the storage of a base.

use soulbot_net::ItemStack;
use soulbot_net::out::ClickMode;

use super::craft::ChestTransfer;
use super::place::PlaceNearby;
use crate::value;
use crate::{Action, Ctx, Skill, Status};

/// Ticks to turn away before the throw (the head turns smoothly).
const TURN_TICKS: u32 = 6;
/// Ticks to wait for the server to empty the slot.
const ANSWER_TICKS: u32 = 20;
/// Items worth less than this are junk a player throws away without a second thought
/// (they lead to no gear, are no emergency food and of no rarity; see [`crate::value`]).
const JUNK: u32 = 500;
/// Chests (and barrels) a bot stores into, and how far it looks for one.
const STORAGE: [&str; 3] = ["chest", "trapped_chest", "barrel"];
const STORAGE_RADIUS: i32 = 16;

/// Throws the cheapest junk stack away.
#[derive(Debug, Default)]
pub struct MakeRoom {
    yaw: Option<f32>,
    slot: Option<(usize, u16)>,
    ticks: u32,
    /// Items that stay besides the goal's (the ingredients of the craft that needs the room).
    spare: Vec<u16>,
}

impl MakeRoom {
    /// Makes room without throwing any of `items` away.
    pub fn sparing(items: Vec<u16>) -> Self {
        Self {
            spare: items,
            ..Self::default()
        }
    }
}

impl Skill for MakeRoom {
    fn name(&self) -> String {
        "make room".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        if ctx.world.menu.is_some() {
            return Status::Failed("a menu is open".to_owned());
        }
        // Away from what the bot wants to pick up: the junk lands behind it.
        let yaw = *self.yaw.get_or_insert(ctx.body.yaw + 180.0);
        ctx.out.look = Some((yaw, 20.0));
        if let Some((s, item)) = self.slot {
            if ctx.world.inventory.get(s).item != item {
                return Status::Done;
            }
            return if self.ticks > TURN_TICKS + ANSWER_TICKS {
                Status::Failed("the server kept the stack".to_owned())
            } else {
                Status::Running
            };
        }
        if self.ticks < TURN_TICKS {
            return Status::Running;
        }
        let keep: Vec<u16> = ctx.keep.iter().chain(&self.spare).copied().collect();
        let Some((s, _)) = value::cheapest_junk(ctx.data, ctx.world, &keep) else {
            return Status::Failed("nothing to throw away".to_owned());
        };
        let Ok(menu_slot) = i16::try_from(s) else {
            return Status::Failed("no such slot".to_owned());
        };
        let item = ctx.world.inventory.get(s).item;
        ctx.out.note(format!(
            "inventory full: throwing away {} {}",
            ctx.world.inventory.get(s).count,
            soulbot_data::item_name(item)
        ));
        // Ctrl+Q over the slot: the whole stack.
        ctx.out.act(Action::Click {
            slot: menu_slot,
            button: 1,
            mode: ClickMode::Throw,
        });
        self.slot = Some((s, item));
        Status::Running
    }
}

/// Whether one more `item` has no place in the inventory (no free slot, no stack of it
/// with room).
pub fn no_room_for(ctx: &Ctx<'_>, item: u16) -> bool {
    !value::fits(ctx.world, &ItemStack::new(item, 1))
}

/// Makes room for a result before a craft or a smelt starts (sparing its ingredients), so
/// the result is not left in the grid or the furnace for lack of space.
#[derive(Debug, Default)]
pub(super) struct RoomFirst {
    room: Option<MakeRoom>,
    ready: bool,
}

impl RoomFirst {
    pub(super) fn is_ready(&self) -> bool {
        self.ready
    }

    /// `Some(Running)` while room is being made; `None` once the step may go on (room made,
    /// or none to make: the step then tries anyway).
    pub(super) fn tick(
        &mut self,
        ctx: &mut Ctx<'_>,
        result: u16,
        spare: impl FnOnce() -> Vec<u16>,
    ) -> Option<Status> {
        if self.ready {
            return None;
        }
        if self.room.is_none() {
            if ctx.world.menu.is_some() || !no_room_for(ctx, result) {
                self.ready = true;
                return None;
            }
            ctx.out.decide(format!(
                "inventory full: making room for {} first",
                soulbot_data::item_name(result)
            ));
            self.room = Some(MakeRoom::sparing(spare()));
        }
        let room = self.room.as_mut()?;
        match room.tick(ctx) {
            Status::Running => Some(Status::Running),
            Status::Done => {
                // One stack more if it is still full (a junk stack of the result's kind).
                self.room = None;
                if !no_room_for(ctx, result) {
                    self.ready = true;
                }
                if self.ready {
                    None
                } else {
                    Some(Status::Running)
                }
            }
            Status::Failed(e) => {
                ctx.out.note(format!("no room made: {e}"));
                self.ready = true;
                None
            }
        }
    }
}

/// Whether the inventory is full and [`Tidy`] has something to do.
pub fn wants_tidy(ctx: &Ctx<'_>) -> bool {
    ctx.world.menu.is_none()
        && ctx.world.inventory.free_slots() == 0
        && value::cheapest_junk(ctx.data, ctx.world, ctx.keep).is_some()
}

/// What a player does with a full inventory: junk out first; when only useful materials are
/// left, into a chest (the nearest one, the one carried, or one made for it), keeping the
/// blocks it builds with.
#[derive(Debug, Default)]
pub struct Tidy {
    step: Option<Box<dyn Skill>>,
    /// The chest being placed, then stored into.
    placing: Option<PlaceNearby>,
    steps: u32,
}

/// Steps one tidy-up takes at most.
const TIDY_STEPS: u32 = 4;

impl Tidy {
    fn storage_near(ctx: &Ctx<'_>) -> Option<soulbot_net::BlockPos> {
        let ids: Vec<u16> = STORAGE
            .iter()
            .filter_map(|n| soulbot_data::block(n))
            .collect();
        ctx.world
            .find_blocks(ctx.world.feet(), STORAGE_RADIUS, 1, |s| {
                ids.contains(&s.block().0)
            })
            .first()
            .copied()
    }

    /// The next step, `None` when there is nothing more to do.
    fn plan(&mut self, ctx: &mut Ctx<'_>) -> Option<Box<dyn Skill>> {
        if ctx.world.inventory.free_slots() > 0 {
            return None;
        }
        let (slot, _) = value::cheapest_junk(ctx.data, ctx.world, ctx.keep)?;
        let item = ctx.world.inventory.get(slot).item;
        // Junk by what the item is, not by the stack (a second stack of iron is no junk).
        if value::item_value(ctx.data, ctx.keep, item) < JUNK {
            return Some(Box::new(MakeRoom::default()));
        }
        // Useful materials only: stored, the building blocks stay.
        let blocks = crate::util::cheapest_scaffold(ctx.world, ctx.keep);
        if let Some(pos) = Self::storage_near(ctx) {
            ctx.out.decide(format!(
                "inventory full of materials: storing them at {pos}"
            ));
            return Some(Box::new(ChestTransfer::deposit_sparing(pos, blocks)));
        }
        let chest = soulbot_data::item("chest")?;
        if ctx.world.inventory.count(chest) > 0 {
            ctx.out
                .decide("inventory full of materials: setting a chest down for them");
            self.placing = Some(PlaceNearby::new(chest));
            return None;
        }
        // Planks (or logs) for a chest: room for it first, then the chest.
        if let Some(craft) = crate::planner::craft_now(ctx, chest, 1) {
            if no_room_for(ctx, chest) {
                return Some(Box::new(MakeRoom::default()));
            }
            return Some(craft);
        }
        // Nothing to store in: what is left is worth keeping (a craft that needs room makes
        // it then, sparing its ingredients).
        None
    }
}

impl Skill for Tidy {
    fn name(&self) -> String {
        "tidy the inventory".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if let Some(p) = self.placing.as_mut() {
            return match p.tick(ctx) {
                Status::Running => Status::Running,
                Status::Done => {
                    let blocks = crate::util::cheapest_scaffold(ctx.world, ctx.keep);
                    let placed = self.placing.take().and_then(|p| p.placed);
                    match placed {
                        Some(pos) => {
                            self.step = Some(Box::new(ChestTransfer::deposit_sparing(pos, blocks)));
                            Status::Running
                        }
                        None => Status::Failed("the chest was not placed".to_owned()),
                    }
                }
                Status::Failed(e) => Status::Failed(format!("placing a chest: {e}")),
            };
        }
        if let Some(step) = self.step.as_mut() {
            match step.tick(ctx) {
                Status::Running => return Status::Running,
                Status::Done => self.step = None,
                Status::Failed(e) => return Status::Failed(e),
            }
        }
        if self.steps >= TIDY_STEPS {
            return Status::Done;
        }
        self.steps += 1;
        self.step = self.plan(ctx);
        if self.step.is_none() && self.placing.is_none() {
            return Status::Done;
        }
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(mut s) = self.step.take() {
            s.cancel(ctx);
        }
    }
}
