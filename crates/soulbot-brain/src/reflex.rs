//! Reflexes: urgent behaviour that pre-empts the goal, highest priority first.

use soulbot_net::BlockPos;
use soulbot_path::Goal as PathGoal;
use soulbot_world::{BlockView, Entity};

use crate::skills::{CollectDrops, Eat, Fight, Flee, GoTo, PlaceNearby, Respawn, Sleep};
use crate::{Ctx, Skill, Status};

/// The reflexes, in priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Respawn,
    EscapeLava,
    Surface,
    AvoidCreeper,
    Flee,
    Fight,
    Eat,
    Sleep,
    Torch,
    Collect,
}

const KINDS: usize = 10;

/// A reflex that wants to run, with what it needs.
#[derive(Debug)]
pub enum Want {
    Respawn,
    EscapeLava,
    Surface,
    AvoidCreeper(BlockPos),
    Flee(BlockPos),
    Fight(i32),
    Eat,
    Sleep,
    Torch(u16),
    Collect,
}

impl Want {
    pub fn kind(&self) -> Kind {
        match self {
            Want::Respawn => Kind::Respawn,
            Want::EscapeLava => Kind::EscapeLava,
            Want::Surface => Kind::Surface,
            Want::AvoidCreeper(_) => Kind::AvoidCreeper,
            Want::Flee(_) => Kind::Flee,
            Want::Fight(_) => Kind::Fight,
            Want::Eat => Kind::Eat,
            Want::Sleep => Kind::Sleep,
            Want::Torch(_) => Kind::Torch,
            Want::Collect => Kind::Collect,
        }
    }

    pub fn into_skill(self) -> Box<dyn Skill> {
        match self {
            Want::Respawn => Box::new(Respawn::default()),
            Want::EscapeLava => Box::new(Escape::default()),
            Want::Surface => Box::new(Surface),
            Want::AvoidCreeper(p) => Box::new(Flee::new(p, 9.0)),
            Want::Flee(p) => Box::new(Flee::new(p, 16.0)),
            Want::Fight(id) => Box::new(Fight::new(id)),
            Want::Eat => Box::new(Eat::default()),
            Want::Sleep => Box::new(Sleep::default()),
            Want::Torch(item) => Box::new(PlaceNearby::new(item)),
            Want::Collect => Box::new(CollectDrops::around_bot(6.0, 100)),
        }
    }
}

/// Which reflexes may run, and when they were last given up.
#[derive(Debug, Clone)]
pub struct Reflexes {
    pub enabled: [bool; KINDS],
    cooldown_until: [u64; KINDS],
}

impl Default for Reflexes {
    fn default() -> Self {
        Self {
            enabled: [true; KINDS],
            cooldown_until: [0; KINDS],
        }
    }
}

fn index(k: Kind) -> usize {
    k as usize
}

impl Reflexes {
    /// Pauses a reflex (after it failed, or after a one-off run).
    pub fn cool_down(&mut self, kind: Kind, until: u64) {
        if let Some(c) = self.cooldown_until.get_mut(index(kind)) {
            *c = until;
        }
    }

    fn ready(&self, kind: Kind, tick: u64) -> bool {
        self.enabled.get(index(kind)).copied().unwrap_or(false)
            && self
                .cooldown_until
                .get(index(kind))
                .is_none_or(|&c| tick >= c)
    }

    /// The most urgent reflex that wants to run (`current` keeps running when still wanted).
    pub fn wanted(&self, ctx: &Ctx<'_>, current: Option<Kind>) -> Option<Want> {
        let w = ctx.world;
        let t = ctx.tick;
        let ok = |k: Kind| self.ready(k, t);
        if w.player.dead {
            return ok(Kind::Respawn).then_some(Want::Respawn);
        }
        if ctx.body.in_lava && ok(Kind::EscapeLava) {
            return Some(Want::EscapeLava);
        }
        if ctx.body.eyes_in_water && ok(Kind::Surface) {
            return Some(Want::Surface);
        }
        let me = ctx.body.pos;
        if ok(Kind::AvoidCreeper)
            && let Some(c) = w.nearby_entities(5.0, |e| e.name() == "creeper").first()
        {
            return Some(Want::AvoidCreeper(block_of(c)));
        }
        let fighting = current == Some(Kind::Fight);
        let hostile = w
            .nearby_entities(if fighting { 16.0 } else { 8.0 }, aggressive)
            .first()
            .map(|e| (e.id, block_of(e), e.dist_sq(me)));
        if let Some((id, pos, d2)) = hostile {
            if w.player.health <= 8.0 && ok(Kind::Flee) {
                return Some(Want::Flee(pos));
            }
            if ok(Kind::Fight) && (fighting || d2 <= 36.0) {
                return Some(Want::Fight(id));
            }
        }
        let eating = current == Some(Kind::Eat);
        let hungry = w.player.food <= 14 || (w.player.health < 14.0 && w.player.food < 18);
        if (eating || hungry) && ok(Kind::Eat) && has_food(ctx) {
            return Some(Want::Eat);
        }
        if current == Some(Kind::Sleep) && w.is_night() {
            return Some(Want::Sleep);
        }
        if ok(Kind::Sleep) && w.is_night() && t.is_multiple_of(100) && bed_nearby(ctx) {
            return Some(Want::Sleep);
        }
        if current == Some(Kind::Torch) {
            return torch_item().map(Want::Torch);
        }
        if ok(Kind::Torch) && t.is_multiple_of(40) && needs_torch(ctx) {
            return torch_item().map(Want::Torch);
        }
        if current == Some(Kind::Collect) {
            return Some(Want::Collect);
        }
        if ok(Kind::Collect) && t.is_multiple_of(20) && w.menu.is_none() && drops_nearby(ctx) {
            return Some(Want::Collect);
        }
        None
    }
}

fn block_of(e: &Entity) -> BlockPos {
    BlockPos::containing(e.pos[0], e.pos[1] + 0.1, e.pos[2])
}

/// Monsters that attack on sight (endermen and piglins only when provoked).
fn aggressive(e: &Entity) -> bool {
    e.is_hostile()
        && !matches!(
            e.name(),
            "enderman"
                | "piglin"
                | "zombified_piglin"
                | "creeper"
                | "ghast"
                | "slime"
                | "magma_cube"
        )
}

fn has_food(ctx: &Ctx<'_>) -> bool {
    ctx.world
        .inventory
        .find(|i| crate::util::safe_food_value(i) > 0)
        .is_some()
}

fn bed_nearby(ctx: &Ctx<'_>) -> bool {
    let beds = ctx.data.block_tags.get("minecraft:beds");
    let quiet = ctx.world.nearby_entities(12.0, aggressive).is_empty();
    quiet
        && !ctx
            .world
            .find_blocks(ctx.world.feet(), 24, 1, |s| {
                beds.binary_search(&s.block().0).is_ok()
            })
            .is_empty()
}

fn torch_item() -> Option<u16> {
    soulbot_data::item("torch")
}

/// Underground (a roof within 16 blocks) with no torch within 7 blocks, and torches at hand.
fn needs_torch(ctx: &Ctx<'_>) -> bool {
    let Some(torch) = torch_item() else {
        return false;
    };
    if ctx.world.inventory.count(torch) == 0 || ctx.world.menu.is_some() {
        return false;
    }
    let feet = ctx.world.feet();
    let roofed = (2..16).any(|dy| {
        ctx.world
            .state(feet.offset(0, dy, 0))
            .is_some_and(|s| !s.is_air() && s.fluid_state().is_empty())
    });
    if !roofed || feet.y > 50 {
        return false;
    }
    let lights = ["torch", "wall_torch", "lantern", "glowstone"]
        .iter()
        .filter_map(|n| soulbot_data::block(n))
        .collect::<Vec<_>>();
    ctx.world
        .find_blocks(feet, 7, 1, |s| lights.contains(&s.block().0))
        .is_empty()
}

fn drops_nearby(ctx: &Ctx<'_>) -> bool {
    ctx.world.inventory.free_slots() > 0
        && !ctx
            .world
            .nearby_entities(4.0, |e| e.name() == "item")
            .is_empty()
}

/// Gets out of lava: jump and head for the nearest solid ground.
#[derive(Debug, Default)]
struct Escape {
    walk: Option<GoTo>,
}

impl Skill for Escape {
    fn name(&self) -> String {
        "escape lava".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if !ctx.body.in_lava {
            return Status::Done;
        }
        ctx.out.controls.jump = true;
        let feet = ctx.world.feet();
        let w = self
            .walk
            .get_or_insert_with(|| GoTo::new(PathGoal::Away(feet, 3.0), "out of lava").walk_only());
        if w.tick(ctx) != Status::Running {
            self.walk = None;
        }
        ctx.out.controls.jump = true;
        Status::Running
    }
}

/// Swims up until the head is above water.
#[derive(Debug)]
struct Surface;

impl Skill for Surface {
    fn name(&self) -> String {
        "surface".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if !ctx.body.eyes_in_water {
            return Status::Done;
        }
        ctx.out.controls.jump = true;
        ctx.out.controls.forward = if ctx.body.horizontal_collision {
            0.0
        } else {
            0.3
        };
        Status::Running
    }
}
