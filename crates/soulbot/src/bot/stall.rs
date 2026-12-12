//! Guard against one action repeated without any effect: the arm swinging at a block that
//! never breaks, attacks on a mob that never shows a hit. A player would stop and do
//! something else; the bot drops the step and logs a hang with what it saw. Both are facts
//! from the packets: the block state the server last sent, the damage events and health of
//! the target.

use soulbot_brain::{Action, Output};
use soulbot_data::BlockState;
use soulbot_net::BlockPos;
use soulbot_world::{BlockView, World};

/// Ticks the arm may swing at one unchanged block: longer than any dig the brain allows (the
/// dig skill gives up after 60 s).
pub(super) const DIG_STALL_TICKS: u64 = 1300;
/// Attacks on one living target in a row without a sign that any of them hurt it.
pub(super) const ATTACK_STALL: u32 = 10;
/// Attacks further apart than this are not one series.
const ATTACK_GAP_TICKS: u64 = 600;

#[derive(Debug, Clone, Copy)]
struct Swinging {
    pos: BlockPos,
    state: Option<BlockState>,
    since: u64,
}

#[derive(Debug, Clone, Copy)]
struct Attacking {
    id: i32,
    count: u32,
    /// The target's last damage event and health when the series began.
    hurt_tick: u64,
    health: Option<f32>,
    since: u64,
    last: u64,
}

/// What one bot repeats, and since when.
#[derive(Debug, Default)]
pub(super) struct Stall {
    dig: Option<Swinging>,
    attack: Option<Attacking>,
}

impl Stall {
    /// Looks at what the bot does this tick: a description of the hang once the same action
    /// went on without effect for too long (the series starts over then).
    pub(super) fn check(&mut self, out: &Output, world: &World, tick: u64) -> Option<String> {
        if let Some(h) = self.dig(out.digging, world, tick) {
            return Some(h);
        }
        out.actions.iter().find_map(|a| match a {
            Action::Attack(id) => self.attack(*id, world, tick),
            _ => None,
        })
    }

    fn dig(&mut self, pos: Option<BlockPos>, world: &World, tick: u64) -> Option<String> {
        let Some(pos) = pos else {
            self.dig = None;
            return None;
        };
        let state = world.state(pos);
        let s = match self.dig {
            Some(s) if s.pos == pos && s.state == state => s,
            _ => *self.dig.insert(Swinging {
                pos,
                state,
                since: tick,
            }),
        };
        let ticks = tick - s.since;
        if ticks < DIG_STALL_TICKS {
            return None;
        }
        self.dig = None;
        let name = state.map_or("unknown (not loaded)", |b| {
            soulbot_data::block_name(b.block().0)
        });
        Some(format!(
            "swinging at {name} at {pos} for {} s without it breaking",
            ticks / 20
        ))
    }

    fn attack(&mut self, id: i32, world: &World, tick: u64) -> Option<String> {
        let Some(e) = world.entities.get(&id).filter(|e| e.is_living()) else {
            // Projectiles knocked back and the like show no hits.
            self.attack = None;
            return None;
        };
        let fresh = Attacking {
            id,
            count: 1,
            hurt_tick: e.hurt_tick,
            health: e.health,
            since: tick,
            last: tick,
        };
        let a = match self.attack.as_mut() {
            Some(a)
                if a.id == id
                    && tick - a.last <= ATTACK_GAP_TICKS
                    && a.hurt_tick == e.hurt_tick
                    && !e.health.zip(a.health).is_some_and(|(now, was)| now < was) =>
            {
                a.count += 1;
                a.last = tick;
                a
            }
            _ => self.attack.insert(fresh),
        };
        if a.count < ATTACK_STALL {
            return None;
        }
        let a = self.attack.take()?;
        let me = world.player.pos;
        let dist =
            ((e.pos[0] - me[0]).powi(2) + (e.pos[1] - me[1]).powi(2) + (e.pos[2] - me[2]).powi(2))
                .sqrt();
        let health = a
            .health
            .map_or_else(|| "unknown".to_owned(), |h| format!("{h:.1}"));
        Some(format!(
            "{} attacks on {} {id} in {} s without a damage event or lower health (health {health}, {dist:.1} blocks away)",
            a.count,
            e.name(),
            (tick - a.since) / 20
        ))
    }
}

#[cfg(test)]
mod tests;
