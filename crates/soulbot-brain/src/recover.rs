//! Recovering at low health like a player: the work stops, the bot eats so natural
//! regeneration runs, and waits somewhere safe (dug in by night) until it has healed, instead
//! of mining on with two hearts.
//!
//! The [`Recover`] goal is a need of the bot like hunger: the [`crate::Brain`] parks the main
//! goal while it runs. A bot that cannot heal (food bar below [`HEALS`] and nothing to eat)
//! gets food first ([`crate::hunger`]) instead.

use soulbot_world::BlockView;

use crate::hunger::HEALS;
use crate::skills::{Eat, Shelter, Wait};
use crate::util;
use crate::{Ctx, Goal, Plan};

/// At or below this health (four hearts) the bot stops its work to recover.
pub const LOW: f32 = 8.0;
/// Health (eight hearts) at which a recovering bot goes back to its work.
pub const HEALED: f32 = 16.0;
/// Ticks a recovery may take before the bot goes on anyway (five minutes).
const MAX_TICKS: u64 = 6000;
/// Ticks of one short rest where the bot stands.
const REST: u32 = 100;

/// Whether natural regeneration can run: a food bar of [`HEALS`], or food to fill it.
pub fn can_heal(ctx: &Ctx<'_>) -> bool {
    ctx.world.player.food >= HEALS || util::food_to_eat(ctx.world).is_some()
}

/// Low on health, alive, in survival, and able to heal.
pub fn needs_rest(ctx: &Ctx<'_>) -> bool {
    let p = &ctx.world.player;
    !p.dead && p.game_mode % 2 == 0 && p.health <= LOW && can_heal(ctx)
}

/// Eats and rests until healed (see the module).
#[derive(Debug, Default)]
pub struct Recover {
    started: Option<u64>,
}

impl Goal for Recover {
    fn name(&self) -> String {
        "recover health".to_owned()
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        let started = *self.started.get_or_insert(ctx.tick);
        let p = &ctx.world.player;
        if p.dead || p.health >= HEALED {
            return Plan::Done;
        }
        if !can_heal(ctx) {
            // Hunger takes over (getting food is the way to heal now).
            return Plan::Failed("cannot heal: no food".to_owned());
        }
        if ctx.tick > started + MAX_TICKS {
            return Plan::Failed(format!(
                "health still {:.0} after {} s",
                p.health,
                MAX_TICKS / 20
            ));
        }
        if p.food < 20 && util::food_to_eat(ctx.world).is_some() {
            return Plan::Skill(Box::new(Eat::default()));
        }
        // By night out in the open mobs keep spawning around a waiting bot: dug in, it heals
        // in peace (the shelter ends by itself once healed and quiet, or by day).
        if ctx.world.is_night() && !roofed(ctx) && Shelter::possible(ctx) {
            return Plan::Skill(Box::new(Shelter::new()));
        }
        Plan::Skill(Box::new(Wait::new(REST, "healing")))
    }
}

/// A block over the head within a few blocks (a cave, a roof): nothing spawns right there.
fn roofed(ctx: &Ctx<'_>) -> bool {
    let feet = ctx.world.feet();
    (2..6).any(|dy| {
        ctx.world
            .state(feet.offset(0, dy, 0))
            .is_some_and(|s| !s.collision_shape().is_empty())
    })
}
