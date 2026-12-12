//! The night like a player without armour spends it: before monsters spawn the outdoor work
//! stops, and the bot sleeps in a bed (one nearby, or the one it carries) or digs itself in,
//! closes the hole and waits there for the morning. Work under a roof (a cave, a mine, a
//! house) goes on, and an armoured bot keeps working and fights what comes (the fight
//! reflexes).
//!
//! The [`Night`] goal is a need of the bot like hunger: the [`crate::Brain`] parks the main
//! goal while it runs.

use soulbot_world::{BlockView, World};

use crate::skills::{Explore, Shelter, Sleep, Wait};
use crate::{Ctx, Goal, Plan, Status};

/// Time of day at which an exposed bot stops its work: half a minute before the first
/// monsters spawn in clear weather (12542), time to dig in.
pub const DUSK: i64 = 12_000;
/// Time of day at which monsters stop spawning and the morning comes.
pub const DAWN: i64 = 23_460;
/// Worn armour points from which a bot works on through the night (half of full iron, the
/// same bar at which it holds its ground behind a shield).
pub const GEARED: f64 = 8.0;
/// Blocks above the head looked at for a roof.
const ROOF: i32 = 16;
/// Moves to another spot when the ground here cannot be dug into.
const MOVES: u32 = 4;

/// Between dusk and dawn in a dimension with a day.
pub fn dark_hours(world: &World) -> bool {
    let d = &world.dimension;
    !d.ends_with("the_nether")
        && !d.ends_with("the_end")
        && (DUSK..DAWN).contains(&world.time_of_day())
}

/// Wearing armour good enough to fight through the night.
pub fn geared(world: &World) -> bool {
    crate::skills::assess::worn_armor(world) >= GEARED
}

/// Under the open sky: no solid block (leaves do not count, monsters spawn under trees)
/// within [`ROOF`] blocks above the head.
pub fn exposed(ctx: &Ctx<'_>) -> bool {
    let leaves = ctx.data.block_tags.get("minecraft:leaves");
    let feet = ctx.world.feet();
    !(2..=ROOF).any(|dy| {
        ctx.world.state(feet.offset(0, dy, 0)).is_some_and(|s| {
            !s.collision_shape().is_empty()
                && s.fluid_state().is_empty()
                && leaves.binary_search(&s.block().0).is_err()
        })
    })
}

/// Dusk or night out in the open without armour, alive and in survival: the bot shelters.
pub fn needs_shelter(ctx: &Ctx<'_>) -> bool {
    let p = &ctx.world.player;
    !p.dead
        && p.game_mode % 2 == 0
        && dark_hours(ctx.world)
        && !geared(ctx.world)
        && !ctx.body.in_water
        && exposed(ctx)
}

fn bed_at_hand(ctx: &Ctx<'_>) -> bool {
    let blocks = ctx.data.block_tags.get("minecraft:beds");
    let items = ctx.data.item_tags.get("minecraft:beds");
    ctx.world
        .inventory
        .find(|i| items.binary_search(&i).is_ok())
        .is_some()
        || !ctx
            .world
            .find_blocks(ctx.world.feet(), 24, 1, |s| {
                blocks.binary_search(&s.block().0).is_ok()
            })
            .is_empty()
}

/// Spends the night safely (see the module).
#[derive(Debug, Default)]
pub struct Night {
    /// The bed refused (monsters near, too far): dug in instead.
    no_bed: bool,
    /// Moves to find ground to dig into.
    moves: u32,
}

impl Goal for Night {
    fn name(&self) -> String {
        "shelter for the night".to_owned()
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        let w = ctx.world;
        if w.player.dead || !dark_hours(w) || geared(w) {
            return Plan::Done;
        }
        if !self.no_bed && bed_at_hand(ctx) {
            // Beds only work from nightfall: until then the bot waits next to it.
            return Plan::Skill(if w.is_night() {
                Box::new(Sleep::default())
            } else {
                Box::new(Wait::new(100, "dusk: waiting to sleep"))
            });
        }
        if !exposed(ctx) {
            // A roof over the head already (a cave, a house, the closed shelter): nothing
            // falls on the bot from the sky; whatever walks in is met by the reflexes.
            return Plan::Done;
        }
        if Shelter::possible(ctx) {
            return Plan::Skill(Box::new(Shelter::for_night()));
        }
        if self.moves < MOVES {
            self.moves += 1;
            return Plan::Skill(Box::new(Explore::surface(8, 1)));
        }
        Plan::Failed("no ground to dig in for the night".to_owned())
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if skill == "sleep" && matches!(status, Status::Failed(_)) {
            self.no_bed = true;
        }
    }
}
