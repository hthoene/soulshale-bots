//! Handing items to a player: walk up to them, face them and toss the items.

use crate::skills::Follow;
use crate::util::{self, Held};
use crate::{Action, Ctx, Skill, Status};

/// Ticks between two tosses (the server updates the inventory in between).
const TOSS_PAUSE: u32 = 4;

/// Walks to `player` and tosses `count` of an item (or everything) towards them.
#[derive(Debug)]
pub struct Give {
    player: String,
    /// `None`: everything in the inventory (armor stays on).
    item: Option<u16>,
    /// Items still to toss (counted at the start for "everything").
    left: Option<u32>,
    come: Follow,
    arrived: bool,
    wait: u32,
    given: u32,
}

impl Give {
    pub fn new(player: impl Into<String>, item: Option<u16>, count: u32) -> Self {
        let player = player.into();
        Self {
            come: Follow::new(player.clone(), 2.5).until_close(),
            player,
            item,
            left: item.map(|_| count),
            arrived: false,
            wait: 0,
            given: 0,
        }
    }

    fn wanted(&self, item: u16) -> bool {
        item != 0 && self.item.is_none_or(|w| w == item)
    }

    fn what(&self) -> String {
        self.item.map_or_else(
            || "anything".to_owned(),
            |i| {
                soulbot_data::item_name(i)
                    .trim_start_matches("minecraft:")
                    .to_owned()
            },
        )
    }
}

impl Skill for Give {
    fn name(&self) -> String {
        format!("give {} to {}", self.what(), self.player)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if let Some(e) = ctx.world.player_entity(&self.player) {
            let target = [e.pos[0], e.pos[1] + 1.0, e.pos[2]];
            if e.dist_sq(ctx.body.pos) > 5.0 * 5.0 {
                self.arrived = false;
            } else if self.arrived {
                ctx.out.look_at(ctx.body, target);
            }
        }
        if !self.arrived {
            match self.come.tick(ctx) {
                Status::Running => return Status::Running,
                Status::Done => {
                    // Face the player first: the server throws along the last rotation sent.
                    self.arrived = true;
                    self.wait = TOSS_PAUSE;
                }
                Status::Failed(why) => return Status::Failed(why),
            }
        }
        if self.wait > 0 {
            self.wait -= 1;
            return Status::Running;
        }
        let inv = &ctx.world.inventory;
        let left = *self.left.get_or_insert_with(|| inv.count_where(|i| i != 0));
        let Some(slot) = (left > 0).then(|| inv.find(|i| self.wanted(i))).flatten() else {
            return if self.given > 0 {
                Status::Done
            } else {
                Status::Failed(format!("I don't have {}", self.what()))
            };
        };
        let item = inv.get(slot).item;
        match util::hold(ctx, |i| i == item) {
            Held::Ready => {}
            Held::Pending => return Status::Running,
            Held::Missing => return Status::Failed(format!("I don't have {}", self.what())),
        }
        let hand = ctx.world.inventory.main_hand();
        if hand.item != item {
            // The new selection shows in the next tick.
            return Status::Running;
        }
        let count = u32::try_from(hand.count).unwrap_or(0);
        let (action, n) = if left >= count {
            (Action::DropStack, count)
        } else {
            (Action::DropOne, 1)
        };
        ctx.out.act(action);
        self.left = Some(left.saturating_sub(n));
        self.given += n;
        self.wait = TOSS_PAUSE;
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        self.come.cancel(ctx);
    }
}
