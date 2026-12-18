//! Buckets: filling one at a fluid source and pouring one out, like a player (look at the
//! fluid or the block, right-click).

use soulbot_net::out::Hand;
use soulbot_net::{BlockPos, Face};
use soulbot_path::Goal as PathGoal;
use soulbot_world::{BlockView, sight};

use super::movement::GoTo;
use crate::util::{self, Held};
use crate::{Action, Ctx, Skill, Status};

/// Ticks to wait for the server after a click.
const SETTLE: u32 = 6;
/// Clicks before the skill gives up.
const TRIES: u32 = 4;

/// Whether `s` is a source block of `fluid` (`water`, `lava`).
pub fn is_source(s: soulbot_data::BlockState, fluid: &str) -> bool {
    soulbot_data::block_name(s.block().0) == fluid && s.value_by_name("level") == Some("0")
}

/// The point on the surface of the fluid source at `pos` a player looks at to scoop it.
fn surface(pos: BlockPos) -> [f64; 3] {
    [
        f64::from(pos.x) + 0.5,
        f64::from(pos.y) + 0.8,
        f64::from(pos.z) + 0.5,
    ]
}

/// Whether the eye sees the fluid surface at `pos` within reach (no block in between).
fn sees_surface(ctx: &Ctx<'_>, pos: BlockPos) -> bool {
    let eye = ctx.body.eye();
    let p = surface(pos);
    let d = (p[0] - eye[0]).hypot(p[1] - eye[1]).hypot(p[2] - eye[2]);
    d <= sight::BLOCK_REACH - 0.3 && sight::clear(ctx.world, eye, p)
}

/// Fills an empty bucket at the nearest source of `fluid` whose surface is open.
#[derive(Debug)]
pub struct FillBucket {
    fluid: &'static str,
    /// Sources not to take (lava poured into a mould).
    skip: Vec<BlockPos>,
    target: Option<BlockPos>,
    walk: Option<GoTo>,
    had: Option<u32>,
    tries: u32,
    wait: u32,
    aim_wait: u32,
}

impl FillBucket {
    pub fn new(fluid: &'static str) -> Self {
        Self {
            fluid,
            skip: Vec::new(),
            target: None,
            walk: None,
            had: None,
            tries: 0,
            wait: 0,
            aim_wait: 0,
        }
    }

    /// Leaves these sources alone.
    #[must_use]
    pub fn skipping(mut self, skip: Vec<BlockPos>) -> Self {
        self.skip = skip;
        self
    }

    /// The nearest open source of `fluid` within `radius` that is not in `skip` (none: no
    /// such fluid known).
    pub fn find(ctx: &Ctx<'_>, fluid: &str, radius: i32, skip: &[BlockPos]) -> Option<BlockPos> {
        let w = ctx.world;
        w.find_blocks(w.feet(), radius, 32, |s| is_source(s, fluid))
            .into_iter()
            .filter(|p| !crate::skills::avoided(ctx, *p) && !skip.contains(p))
            .find(|p| {
                w.state(p.up())
                    .is_some_and(|s| soulbot_path::passable(s) && s.fluid_state().is_empty())
            })
    }
}

impl Skill for FillBucket {
    fn name(&self) -> String {
        format!("fill a bucket with {}", self.fluid)
    }

    fn target(&self) -> Option<BlockPos> {
        self.target
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(w) = self.walk.as_mut() {
            w.cancel(ctx);
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let filled = soulbot_data::item(&format!("{}_bucket", self.fluid)).unwrap_or(0);
        let have = ctx.world.inventory.count(filled);
        let had = *self.had.get_or_insert(have);
        if have > had {
            return Status::Done;
        }
        if self.wait > 0 {
            self.wait -= 1;
            return Status::Running;
        }
        let fluid = self.fluid;
        // The source may be gone (scooped, frozen, turned to obsidian): another one.
        if self
            .target
            .is_none_or(|t| !ctx.world.state(t).is_some_and(|s| is_source(s, fluid)))
        {
            self.target = Self::find(ctx, fluid, 32, &self.skip);
            self.walk = None;
        }
        let Some(t) = self.target else {
            return Status::Failed(format!("no {fluid} source nearby"));
        };
        if !sees_surface(ctx, t) {
            let w = self
                .walk
                .get_or_insert_with(|| GoTo::new(PathGoal::Near(t.up(), 2.0), fluid));
            return match w.tick(ctx) {
                Status::Running => Status::Running,
                Status::Failed(e) => Status::Failed(e),
                Status::Done if sees_surface(ctx, t) => Status::Running,
                Status::Done => Status::Failed(format!("the {fluid} at {t} is out of reach")),
            };
        }
        let bucket = soulbot_data::item("bucket").unwrap_or(0);
        match util::hold(ctx, |i| i == bucket) {
            Held::Ready => {}
            Held::Pending => return Status::Running,
            Held::Missing => return Status::Failed("no empty bucket".to_owned()),
        }
        ctx.out.look_at(ctx.body, surface(t));
        if !util::aim_first(ctx, 2.0, &mut self.aim_wait) {
            return Status::Running;
        }
        self.tries += 1;
        if self.tries > TRIES {
            return Status::Failed(format!("the {fluid} at {t} did not fill the bucket"));
        }
        ctx.out.act(Action::UseItem(Hand::Main));
        self.wait = SETTLE;
        Status::Running
    }
}

/// Pours a full bucket (`water_bucket`, `lava_bucket`) onto the top face of the block at
/// `onto`: the fluid lands in the space above it.
#[derive(Debug)]
pub struct PourBucket {
    item: u16,
    onto: BlockPos,
    walk: Option<GoTo>,
    had: Option<u32>,
    tries: u32,
    wait: u32,
    aim_wait: u32,
}

impl PourBucket {
    pub fn new(item: u16, onto: BlockPos) -> Self {
        Self {
            item,
            onto,
            walk: None,
            had: None,
            tries: 0,
            wait: 0,
            aim_wait: 0,
        }
    }
}

impl Skill for PourBucket {
    fn name(&self) -> String {
        format!(
            "pour {} onto {}",
            soulbot_data::item_name(self.item),
            self.onto
        )
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(w) = self.walk.as_mut() {
            w.cancel(ctx);
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let have = ctx.world.inventory.count(self.item);
        let had = *self.had.get_or_insert(have);
        if have < had {
            return Status::Done;
        }
        if self.wait > 0 {
            self.wait -= 1;
            return Status::Running;
        }
        // Never onto the place the bot stands in (lava would burn it).
        let into = self.onto.up();
        let cell = soulbot_physics::Aabb {
            min: [f64::from(into.x), f64::from(into.y), f64::from(into.z)],
            max: [
                f64::from(into.x + 1),
                f64::from(into.y + 1),
                f64::from(into.z + 1),
            ],
        };
        if cell.intersects(&ctx.body.aabb()) {
            let w = self
                .walk
                .get_or_insert_with(|| GoTo::new(PathGoal::Away(into, 2.0), "aside"));
            if let Status::Failed(e) = w.tick(ctx) {
                return Status::Failed(e);
            }
            return Status::Running;
        }
        let eye = ctx.body.eye();
        let Some(hit) = sight::aim_block(ctx.world, eye, self.onto, Some(Face::Up), 4.0) else {
            let goal = PathGoal::Reach(self.onto, 3.5);
            let w = self.walk.get_or_insert_with(|| GoTo::new(goal, "pour"));
            return match w.tick(ctx) {
                Status::Running => Status::Running,
                Status::Failed(e) => Status::Failed(e),
                Status::Done => {
                    self.walk = None;
                    self.tries += 1;
                    if self.tries > TRIES {
                        Status::Failed(format!("the top of {} is not in view", self.onto))
                    } else {
                        Status::Running
                    }
                }
            };
        };
        let item = self.item;
        match util::hold(ctx, |i| i == item) {
            Held::Ready => {}
            Held::Pending => return Status::Running,
            Held::Missing => {
                return Status::Failed(format!("no {}", soulbot_data::item_name(item)));
            }
        }
        ctx.out.look_at(ctx.body, hit.point);
        if !util::aim_first(ctx, 2.0, &mut self.aim_wait) {
            return Status::Running;
        }
        self.tries += 1;
        if self.tries > TRIES {
            return Status::Failed(format!("pouring onto {} did not work", self.onto));
        }
        // The client tries the block first (a bucket does nothing there), then the item.
        util::click_on(ctx, &hit, Hand::Main);
        ctx.out.act(Action::UseItem(Hand::Main));
        self.wait = SETTLE;
        Status::Running
    }
}
