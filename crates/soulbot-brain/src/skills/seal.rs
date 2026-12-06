//! Sealing water that pours into a tunnel, like a player: the source (or the hole it pours
//! through) gets a cheap block, instead of working on against the current.

use std::collections::{HashSet, VecDeque};

use soulbot_net::BlockPos;
use soulbot_path::{is_water, passable};
use soulbot_world::BlockView;

use super::Place;
use crate::util;
use crate::{Ctx, Skill, Status};

/// Blocks a seal may be placed from (eyes to the block's centre, below the 4.5 reach).
const REACH: f64 = 4.0;
/// Water blocks looked at; a body of water larger than this is a lake, not a leak.
const MAX_WATER: usize = 48;
/// More sources than this nearby: open water that a block does not stop.
const MAX_SOURCES: usize = 3;

/// Where water leaks into the space the bot is in, worth one block to stop: the bot stands
/// in flowing water under a roof (a tunnel or cave), and a source within reach feeds it
/// (else the hole above the head it pours through). `None` in open water (lakes, rivers,
/// the sea): there a block changes nothing.
pub fn leak(ctx: &Ctx<'_>) -> Option<BlockPos> {
    if !ctx.body.in_water {
        return None;
    }
    let w = ctx.world;
    let feet = util::feet_block(ctx);
    let water = |p: BlockPos| w.state(p).filter(|s| is_water(*s));
    let flowing = [feet, feet.up()]
        .iter()
        .any(|&p| water(p).is_some_and(|s| !s.fluid_state().info().source));
    let roofed = (2..=5).any(|dy| {
        w.state(feet.offset(0, dy, 0))
            .is_some_and(|s| !passable(s) && s.fluid_state().is_empty())
    });
    if !flowing || !roofed || util::cheapest_scaffold(w, ctx.keep).is_none() {
        return None;
    }
    let body = occupied(ctx);
    let eye = ctx.body.eye();
    let mut seen: HashSet<BlockPos> = HashSet::new();
    let mut queue: VecDeque<BlockPos> = body
        .iter()
        .copied()
        .filter(|&p| water(p).is_some())
        .collect();
    seen.extend(queue.iter().copied());
    let mut sources = Vec::new();
    let mut holes = Vec::new();
    while let Some(p) = queue.pop_front() {
        if seen.len() > MAX_WATER {
            return None;
        }
        let Some(s) = water(p) else {
            continue;
        };
        let info = s.fluid_state().info();
        let usable = !body.contains(&p)
            && util::in_reach(eye, p, REACH)
            && util::support_for(w, p).is_some();
        if info.source {
            sources.push((p, usable));
        } else if usable && p.y >= feet.y + 2 {
            holes.push(p);
        }
        for (x, y, z) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 0, 1),
            (0, 0, -1),
            (0, 1, 0),
            (0, -1, 0),
        ] {
            let n = p.offset(x, y, z);
            if water(n).is_some() && util::in_reach(eye, n, REACH + 2.0) && seen.insert(n) {
                queue.push_back(n);
            }
        }
    }
    if sources.len() > MAX_SOURCES {
        return None;
    }
    let near = |p: &BlockPos| {
        let c = util::center(*p);
        (0..3).map(|i| (c[i] - eye[i]).powi(2)).sum::<f64>()
    };
    let source = sources
        .iter()
        .filter(|(_, usable)| *usable)
        .map(|(p, _)| *p)
        .min_by(|a, b| near(a).total_cmp(&near(b)));
    // The highest hole is closest to where the water comes from.
    source.or_else(|| {
        holes
            .iter()
            .copied()
            .max_by_key(|p| (p.y, std::cmp::Reverse(p.x), p.z))
    })
}

/// The blocks the bot's box overlaps (never placed into).
fn occupied(ctx: &Ctx<'_>) -> Vec<BlockPos> {
    let p = ctx.body.pos;
    let lo = BlockPos::containing(p[0] - 0.3, p[1], p[2] - 0.3);
    let hi = BlockPos::containing(p[0] + 0.3, p[1] + 1.8, p[2] + 0.3);
    let mut out = Vec::new();
    for x in lo.x..=hi.x {
        for y in lo.y..=hi.y {
            for z in lo.z..=hi.z {
                out.push(BlockPos::new(x, y, z));
            }
        }
    }
    out
}

/// Places the cheapest spare block into a leak found by [`leak`].
#[derive(Debug)]
pub struct SealWater {
    target: BlockPos,
    place: Option<Place>,
}

impl SealWater {
    pub fn new(target: BlockPos) -> Self {
        Self {
            target,
            place: None,
        }
    }
}

impl Skill for SealWater {
    fn name(&self) -> String {
        format!("seal water at {}", self.target)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if !ctx.world.state(self.target).is_some_and(is_water) {
            return Status::Done;
        }
        if self.place.is_none() {
            let Some(item) = util::cheapest_scaffold(ctx.world, ctx.keep) else {
                return Status::Failed("no block to spare".to_owned());
            };
            self.place = Some(Place::new(self.target, item));
        }
        match self.place.as_mut().map(|p| p.tick(ctx)) {
            Some(Status::Running) | None => Status::Running,
            Some(other) => other,
        }
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(p) = self.place.as_mut() {
            p.cancel(ctx);
        }
    }
}
