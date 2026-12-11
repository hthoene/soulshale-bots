//! Placing blocks.

use soulbot_net::BlockPos;
use soulbot_net::out::Hand;
use soulbot_path::{Goal as PathGoal, passable};
use soulbot_world::BlockView;

use super::movement::GoTo;
use crate::util::{self, Held};
use crate::{Ctx, Skill, Status};

/// Places a block of `item` at `pos` (walks into reach first).
#[derive(Debug)]
pub struct Place {
    pos: BlockPos,
    item: u16,
    walk: Option<GoTo>,
    tries: u32,
    wait: u32,
    aim_wait: u32,
}

impl Place {
    pub fn new(pos: BlockPos, item: u16) -> Self {
        Self {
            pos,
            item,
            walk: None,
            tries: 0,
            wait: 0,
            aim_wait: 0,
        }
    }
}

impl Skill for Place {
    fn name(&self) -> String {
        format!(
            "place {} at {}",
            soulbot_data::item_name(self.item),
            self.pos
        )
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let Some(state) = ctx.world.state(self.pos) else {
            return Status::Failed("not loaded".to_owned());
        };
        let block = soulbot_data::ItemId(self.item).block().map(|b| b.0);
        if Some(state.block().0) == block {
            return Status::Done;
        }
        if !passable(state) && !state.has(soulbot_data::tables::block::flags::REPLACEABLE) {
            return Status::Failed(format!("{} is occupied", self.pos));
        }
        if self.wait > 0 {
            self.wait -= 1;
            return Status::Running;
        }
        if !util::in_reach(ctx.body.eye(), self.pos, 4.0)
            || util::place_aim(ctx, self.pos).is_none()
        {
            let w = self.walk.get_or_insert_with(|| {
                GoTo::new(PathGoal::Reach(self.pos, 3.5), self.pos.to_string())
            });
            return match w.tick(ctx) {
                Status::Failed(e) => Status::Failed(e),
                // Arrived, and still nothing to place against in view from here.
                Status::Done if util::place_aim(ctx, self.pos).is_none() => {
                    Status::Failed(format!("no face to place {} against is in view", self.pos))
                }
                _ => Status::Running,
            };
        }
        // Never place into the space the bot stands in.
        let feet = ctx.world.feet();
        if self.pos == feet || self.pos == feet.up() {
            return Status::Failed("would place into the bot".to_owned());
        }
        let item = self.item;
        match util::hold(ctx, |i| i == item) {
            Held::Ready => {}
            Held::Pending => return Status::Running,
            Held::Missing => {
                return Status::Failed(format!("no {}", soulbot_data::item_name(item)));
            }
        }
        if util::support_for(ctx.world, self.pos).is_none() {
            return Status::Failed(format!("nothing to place {} against", self.pos));
        }
        let Some(hit) = util::place_aim(ctx, self.pos) else {
            return Status::Failed(format!("no face to place {} against is in view", self.pos));
        };
        ctx.out.look_at(ctx.body, hit.point);
        if !util::aim_first(ctx, util::AIM_DEGREES, &mut self.aim_wait) {
            return Status::Running;
        }
        self.tries += 1;
        if self.tries > 5 {
            return Status::Failed("placing did not work".to_owned());
        }
        util::click_on(ctx, &hit, Hand::Main);
        self.wait = 6;
        Status::Running
    }
}

/// Places a block of `item` somewhere next to the bot (crafting tables, furnaces, torches).
#[derive(Debug)]
pub struct PlaceNearby {
    item: u16,
    place: Option<Place>,
    /// Where it ended up.
    pub placed: Option<BlockPos>,
    /// No room here: a few steps away first (once).
    room: Option<Box<GoTo>>,
    moved: bool,
}

impl PlaceNearby {
    pub fn new(item: u16) -> Self {
        Self {
            item,
            place: None,
            placed: None,
            room: None,
            moved: false,
        }
    }

    /// A free spot with a floor, near the bot but not where it stands.
    pub fn spot(ctx: &Ctx<'_>) -> Option<BlockPos> {
        let feet = ctx.world.feet();
        let body = ctx.body.aabb();
        let mut spots = Vec::new();
        for dy in [0, -1, 1] {
            for dx in -2..=2 {
                for dz in -2..=2 {
                    let p = feet.offset(dx, dy, dz);
                    // The server refuses blocks that would overlap the player.
                    let block = soulbot_physics::Aabb {
                        min: [f64::from(p.x), f64::from(p.y), f64::from(p.z)],
                        max: [f64::from(p.x + 1), f64::from(p.y + 1), f64::from(p.z + 1)],
                    };
                    if block.intersects(&body) {
                        continue;
                    }
                    let free = ctx
                        .world
                        .state(p)
                        .is_some_and(|s| passable(s) && s.fluid_state().is_empty());
                    let floor = ctx
                        .world
                        .state(p.down())
                        .is_some_and(soulbot_path::standable);
                    if free && floor {
                        // Spots placed against a face in view first: no walking around.
                        spots.push((util::place_aim(ctx, p).is_none(), p));
                    }
                }
            }
        }
        spots.sort_by_key(|&(hidden, p)| (hidden, p.dist_sq(feet), p.x, p.y, p.z));
        spots.into_iter().next().map(|(_, p)| p)
    }
}

impl Skill for PlaceNearby {
    fn name(&self) -> String {
        format!("place {}", soulbot_data::item_name(self.item))
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(w) = self.room.as_mut() {
            w.cancel(ctx);
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if let Some(walk) = self.room.as_mut() {
            if walk.tick(ctx) == Status::Running {
                return Status::Running;
            }
            self.room = None;
        }
        if self.place.is_none() {
            let Some(spot) = Self::spot(ctx) else {
                if !self.moved {
                    // Nowhere to put it here (a tree top, a narrow shaft): a few steps away,
                    // then look again.
                    self.moved = true;
                    let away = PathGoal::Away(ctx.world.feet(), 4.0);
                    self.room = Some(Box::new(GoTo::new(away, "room")));
                    return Status::Running;
                }
                return Status::Failed("no free spot nearby".to_owned());
            };
            self.place = Some(Place::new(spot, self.item));
            self.placed = Some(spot);
        }
        match self.place.as_mut().map(|p| p.tick(ctx)) {
            Some(Status::Failed(e)) => {
                self.place = None;
                Status::Failed(e)
            }
            Some(s) => s,
            None => Status::Running,
        }
    }
}
