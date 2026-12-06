//! Placing blocks.

use soulbot_net::BlockPos;
use soulbot_net::out::Hand;
use soulbot_path::{Goal as PathGoal, passable};
use soulbot_world::BlockView;

use super::movement::GoTo;
use crate::util::{self, Held};
use crate::{Action, Ctx, Skill, Status};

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
        if !util::in_reach(ctx.body.eye(), self.pos, 4.0) {
            let w = self.walk.get_or_insert_with(|| {
                GoTo::new(PathGoal::Reach(self.pos, 3.5), self.pos.to_string())
            });
            return match w.tick(ctx) {
                Status::Failed(e) => Status::Failed(e),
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
        let Some((support, face)) = util::support_for(ctx.world, self.pos) else {
            return Status::Failed(format!("nothing to place {} against", self.pos));
        };
        ctx.out.look_at(ctx.body, util::face_center(support, face));
        if !util::aim_first(ctx, util::AIM_DEGREES, &mut self.aim_wait) {
            return Status::Running;
        }
        self.tries += 1;
        if self.tries > 5 {
            return Status::Failed("placing did not work".to_owned());
        }
        ctx.out.act(Action::UseOn {
            hand: Hand::Main,
            pos: support,
            face,
            cursor: [0.5, 0.5, 0.5],
        });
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
}

impl PlaceNearby {
    pub fn new(item: u16) -> Self {
        Self {
            item,
            place: None,
            placed: None,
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
                        spots.push(p);
                    }
                }
            }
        }
        spots.sort_by_key(|p| (p.dist_sq(feet), p.x, p.y, p.z));
        spots.into_iter().next()
    }
}

impl Skill for PlaceNearby {
    fn name(&self) -> String {
        format!("place {}", soulbot_data::item_name(self.item))
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if self.place.is_none() {
            let Some(spot) = Self::spot(ctx) else {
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
