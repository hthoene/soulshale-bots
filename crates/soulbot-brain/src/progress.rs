//! Whether the goal gets anywhere, judged like a player judges their own work: items gained
//! or used (digging, crafting, smelting, placing all change the inventory) or getting
//! somewhere (away from where the bot last made progress). A goal that expects progress
//! ([`crate::Goal::expects_progress`]) and shows none for [`STALL`] ticks is stalled: the
//! [`crate::Brain`] first tries another place, then gives the goal up, instead of retrying
//! the same thing in a loop.

use soulbot_world::World;

/// Ticks without progress after which a goal is stalled (two minutes).
pub const STALL: u64 = 2400;
/// Blocks away from the last place of progress that count as getting somewhere.
const MOVED: f64 = 16.0;
/// Ticks between two looks.
const EVERY: u64 = 20;

/// What the bot carries, as (item, count) pairs in slot order.
fn carried(world: &World) -> Vec<(u16, i32)> {
    let inv = &world.inventory;
    inv.storage_slots()
        .map(|s| inv.get(s))
        .filter(|s| !s.is_empty())
        .map(|s| (s.item, s.count))
        .collect()
}

/// How a stall was handled so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stage {
    #[default]
    Working,
    /// Tried another place; a second stall gives the goal up.
    Moved,
}

/// The progress watch of the running goal.
#[derive(Debug, Default)]
pub struct Progress {
    anchor: Option<[f64; 3]>,
    items: Vec<(u16, i32)>,
    since: u64,
    next: u64,
    pub stage: Stage,
}

impl Progress {
    /// Starts over (a new goal, a need that ran, a reflex that took the time).
    pub fn reset(&mut self, world: &World, tick: u64) {
        self.anchor = Some(world.player.pos);
        self.items = carried(world);
        self.since = tick;
        self.stage = Stage::Working;
    }

    /// Time that does not count (a reflex, a need, a rest): the watch waits.
    pub fn hold(&mut self, tick: u64) {
        self.since = self.since.max(tick);
    }

    /// Takes a look now and then; true when the goal made progress since the last look.
    /// `moving_counts` is false while the bot only changes its place to try another one
    /// (that walk is no progress of the goal).
    pub fn observe(&mut self, world: &World, tick: u64, moving_counts: bool) -> bool {
        if tick < self.next {
            return false;
        }
        self.next = tick + EVERY;
        let pos = world.player.pos;
        let items = carried(world);
        let moved = self.anchor.is_none_or(|a| {
            (a[0] - pos[0]).hypot(a[2] - pos[2]) > MOVED || (a[1] - pos[1]).abs() > MOVED
        });
        let changed = items != self.items;
        self.items = items;
        if moved {
            self.anchor = Some(pos);
        }
        if changed || (moved && moving_counts) {
            self.since = tick;
            self.stage = Stage::Working;
            return true;
        }
        false
    }

    /// Ticks since the last progress.
    pub fn idle(&self, tick: u64) -> u64 {
        tick.saturating_sub(self.since)
    }
}
