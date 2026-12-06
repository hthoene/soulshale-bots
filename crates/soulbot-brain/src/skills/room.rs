//! Room in a full inventory, the way a player makes it: turn away from where the items lie,
//! stand still, open the inventory and throw the cheapest junk stack out (the keep ranking of
//! [`crate::value`]; protected items never go).

use soulbot_net::out::ClickMode;

use crate::{Action, Ctx, Skill, Status};

/// Ticks to turn away before the throw (the head turns smoothly).
const TURN_TICKS: u32 = 6;
/// Ticks to wait for the server to empty the slot.
const ANSWER_TICKS: u32 = 20;

/// Throws the cheapest junk stack away.
#[derive(Debug, Default)]
pub struct MakeRoom {
    yaw: Option<f32>,
    slot: Option<(usize, u16)>,
    ticks: u32,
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
        let Some((s, _)) = crate::value::cheapest_junk(ctx.data, ctx.world, ctx.keep) else {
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
