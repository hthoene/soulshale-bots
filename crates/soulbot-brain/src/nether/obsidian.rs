//! Getting obsidian like a player with a diamond pickaxe and two buckets: mine obsidian
//! that lies around, or make it. Making it: a one-block hole in the ground next to the bot,
//! lava poured into it, water poured on the block beyond so it runs over the lava (which
//! turns into obsidian), the water scooped up again and the obsidian mined. The hole stays
//! for the next block.

use soulbot_net::BlockPos;
use soulbot_world::{BlockView, World};

use crate::planner::{self, Next};
use crate::skills::{Dig, Explore, FillBucket, MineBlock, PourBucket, Wait, avoided, is_source};
use crate::{Ctx, Plan, Skill};

/// How far the bot looks for obsidian, lava and water.
const NEAR: i32 = 32;
/// The depth of the lava lakes deep down in the Overworld.
const LAVA_LEVEL: i32 = -54;

/// The mould: the hole the lava goes into and the block the water is poured onto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mould {
    hole: BlockPos,
    spill: BlockPos,
}

/// Hands out the next step towards one more obsidian block.
#[derive(Debug, Default)]
pub struct Caster {
    mould: Option<Mould>,
}

fn named(name: &str) -> u16 {
    soulbot_data::item(name).unwrap_or(0)
}

fn block_is(world: &World, p: BlockPos, name: &str) -> bool {
    world
        .state(p)
        .is_some_and(|s| soulbot_data::block_name(s.block().0) == name)
}

fn solid(world: &World, p: BlockPos) -> bool {
    world
        .state(p)
        .is_some_and(|s| soulbot_path::standable(s) && s.fluid_state().is_empty())
}

/// Plain air (no plant whose upper half would be in the way of the view).
fn air(world: &World, p: BlockPos) -> bool {
    world
        .state(p)
        .is_some_and(|s| matches!(soulbot_data::block_name(s.block().0), "air" | "cave_air"))
}

fn open(world: &World, p: BlockPos) -> bool {
    world
        .state(p)
        .is_some_and(|s| soulbot_path::passable(s) && s.fluid_state().is_empty())
}

/// Obsidian to mine nearby: not part of a portal frame (a portal next to it) and with no
/// fluid below it that the drop would fall into.
fn loose_obsidian(ctx: &Ctx<'_>, skip: &[BlockPos]) -> Option<BlockPos> {
    let w = ctx.world;
    let obsidian = soulbot_data::block("obsidian")?;
    w.find_blocks(w.feet(), NEAR, 16, |s| s.block().0 == obsidian)
        .into_iter()
        .filter(|p| !avoided(ctx, *p) && !skip.contains(p))
        .find(|p| {
            let framed = soulbot_net::Face::ALL.into_iter().any(|f| {
                let (x, y, z) = f.normal();
                block_is(w, p.offset(x, y, z), "nether_portal")
            });
            !framed
                && w.state(p.down())
                    .is_some_and(|s| s.fluid_state().is_empty())
        })
}

impl Caster {
    /// A step failed: another mould next time (this one may be out of view or reach).
    pub fn failed(&mut self) {
        self.mould = None;
    }

    /// The next step towards one more obsidian; `skip`: obsidian not to take (a frame being
    /// built).
    pub fn next(&mut self, ctx: &mut Ctx<'_>, skip: &[BlockPos]) -> Plan {
        let pick = named("diamond_pickaxe");
        if let Some(p) = self.mould.map(|m| m.hole)
            && block_is(ctx.world, p, "obsidian")
        {
            return self.harvest(ctx, p);
        }
        // The pickaxe first: without one, neither found nor made obsidian drops.
        if ctx
            .world
            .inventory
            .count_where(|i| i == pick || i == named("netherite_pickaxe"))
            == 0
        {
            return step(planner::next_step(ctx, pick, 1));
        }
        if let Some(p) = loose_obsidian(ctx, skip) {
            return Plan::Skill(Box::new(MineBlock::new(p)));
        }
        let inv = &ctx.world.inventory;
        let (water, lava, empty) = (
            inv.count(named("water_bucket")),
            inv.count(named("lava_bucket")),
            inv.count(named("bucket")),
        );
        if water + lava + empty < 2 {
            return step(planner::next_step(ctx, named("bucket"), empty + 1));
        }
        let mould: Vec<BlockPos> = self
            .mould
            .map(|m| vec![m.hole, m.spill.up()])
            .unwrap_or_default();
        // Lava already in the mould: the water is what is missing.
        let poured = self.mould.is_some_and(|m| {
            ctx.world
                .state(m.hole)
                .is_some_and(|s| is_source(s, "lava"))
        });
        if poured
            && let Some(m) = self.mould
            && ctx
                .world
                .state(m.spill.up())
                .is_some_and(|s| is_source(s, "water"))
        {
            // The water was just poured: it runs over the lava in a moment.
            return Plan::Skill(Box::new(Wait::new(5, "water running over the lava")));
        }
        if water == 0 {
            return fetch(ctx, "water", &mould);
        }
        if lava == 0 && !poured {
            return fetch(ctx, "lava", &mould);
        }
        self.cast(ctx)
    }

    /// The made obsidian: the water back into the bucket first, then the block.
    fn harvest(&mut self, ctx: &mut Ctx<'_>, hole: BlockPos) -> Plan {
        if let Some(m) = self.mould {
            let water_on_top = ctx
                .world
                .state(m.spill.up())
                .is_some_and(|s| is_source(s, "water"));
            if water_on_top && ctx.world.inventory.count(named("bucket")) > 0 {
                return Plan::Skill(Box::new(FillBucket::new("water")));
            }
        }
        Plan::Skill(Box::new(MineBlock::new(hole)))
    }

    /// One step of the cast with both buckets full.
    fn cast(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        let w = ctx.world;
        if self.mould.is_none_or(|m| !valid(w, m)) {
            self.mould = find_mould(ctx);
        }
        let Some(m) = self.mould else {
            // No firm ground here: a few steps elsewhere and look again.
            return Plan::Skill(Box::new(Explore::surface(8, 1)));
        };
        if open(w, m.hole) {
            return Plan::Skill(Box::new(PourBucket::new(
                named("lava_bucket"),
                m.hole.down(),
            )));
        }
        if w.state(m.hole).is_some_and(|s| is_source(s, "lava")) {
            return Plan::Skill(Box::new(PourBucket::new(named("water_bucket"), m.spill)));
        }
        // Still the ground block: dig the hole (the drop stays in it; no need to step in).
        Plan::Skill(Box::new(Dig::new(m.hole)))
    }
}

/// A planner answer as a plan.
fn step(next: Next) -> Plan {
    match next {
        Next::Do(s) => Plan::Skill(s),
        Next::Have => Plan::Wait,
        Next::Impossible(e) => Plan::Failed(e),
    }
}

/// Fills a bucket with `fluid`, after looking for it when none is known nearby (water on
/// the surface, lava in the lakes deep down).
fn fetch(ctx: &Ctx<'_>, fluid: &'static str, skip: &[BlockPos]) -> Plan {
    if FillBucket::find(ctx, fluid, NEAR, skip).is_some() {
        return Plan::Skill(Box::new(FillBucket::new(fluid).skipping(skip.to_vec())));
    }
    let Some(block) = soulbot_data::block(fluid) else {
        return Plan::Failed(format!("no {fluid} block"));
    };
    let explore: Box<dyn Skill> = if fluid == "lava" {
        let y = LAVA_LEVEL.max(ctx.world.min_y + 5);
        Box::new(Explore::underground(y, 24, 3).looking_for(vec![block]))
    } else {
        Box::new(Explore::surface(48, 2).looking_for(vec![block]))
    };
    Plan::Skill(explore)
}

/// Whether the mould still works: the hole has firm walls and floor, room above it and the
/// spill block next to it.
fn valid(w: &World, m: Mould) -> bool {
    let walls = [(1, 0), (-1, 0), (0, 1), (0, -1)]
        .into_iter()
        .all(|(x, z)| solid(w, m.hole.offset(x, 0, z)));
    walls
        && solid(w, m.hole.down())
        && air(w, m.hole.up())
        && solid(w, m.spill)
        && air(w, m.spill.up())
        && air(w, m.spill.up().up())
}

/// A mould right next to where the bot stands: the ground block beside its feet becomes
/// the hole, the one beyond it takes the water.
fn find_mould(ctx: &Ctx<'_>) -> Option<Mould> {
    let w = ctx.world;
    let floor = w.feet().down();
    if !solid(w, floor) {
        return None;
    }
    [(1, 0), (-1, 0), (0, 1), (0, -1)]
        .into_iter()
        .map(|(x, z)| Mould {
            hole: floor.offset(x, 0, z),
            spill: floor.offset(2 * x, 0, 2 * z),
        })
        .find(|&m| {
            let diggable = w.state(m.hole).is_some_and(|s| {
                let d = s.misc().destroy_speed;
                (0.0..5.0).contains(&d)
            });
            diggable && valid(w, m)
        })
}
