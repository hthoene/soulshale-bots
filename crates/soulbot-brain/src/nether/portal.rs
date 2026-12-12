//! A nether portal frame: where to put it, in which order its blocks go, and lighting it.
//!
//! The frame is 4 wide and 5 high; the ten obsidian blocks a player needs, and cheap blocks
//! in the corners (they only hold the blocks next to them). It stands on the ground; the bot
//! builds the low part from the ground two blocks in front of it (not so close that its body
//! is in the way of a block), pillars up there for the sides and the top (a player's eyes do not see the top face of a block above them), comes
//! down again and lights the frame from the ground with flint and steel.

use soulbot_net::out::Hand;
use soulbot_net::{BlockPos, Face};
use soulbot_world::{BlockView, World, sight};

use crate::util::{self, Held};
use crate::{Ctx, Skill, Status};

/// Obsidian in a frame without corners.
pub const OBSIDIAN: u32 = 10;
/// Cheap blocks the build uses: four corners and a pillar of three to stand on.
pub const SCAFFOLD: u32 = 8;

/// A planned frame: `origin` is the bottom left corner on the ground, the frame runs along
/// `axis` (one block per step) and `front` points to where the bot stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub origin: BlockPos,
    pub axis: (i32, i32),
    pub front: (i32, i32),
}

/// What a frame cell holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cell {
    Obsidian,
    /// A corner: any solid block.
    Corner,
}

/// The cells in building order, with the height the bot's feet stand at (above the ground
/// in front) when it places them.
const ORDER: [(i32, i32, Cell, i32); 14] = [
    (0, 0, Cell::Corner, 0),
    (3, 0, Cell::Corner, 0),
    (1, 0, Cell::Obsidian, 0),
    (2, 0, Cell::Obsidian, 0),
    (0, 1, Cell::Obsidian, 0),
    (3, 1, Cell::Obsidian, 0),
    (0, 2, Cell::Obsidian, 2),
    (0, 3, Cell::Obsidian, 2),
    (3, 2, Cell::Obsidian, 2),
    (3, 3, Cell::Obsidian, 2),
    (0, 4, Cell::Corner, 3),
    (3, 4, Cell::Corner, 3),
    (1, 4, Cell::Obsidian, 3),
    (2, 4, Cell::Obsidian, 3),
];

fn is_air(s: soulbot_data::BlockState) -> bool {
    matches!(soulbot_data::block_name(s.block().0), "air" | "cave_air")
}

/// Air, or a plant broken with a punch (grass, flowers): a player clears it away.
fn clearable(s: soulbot_data::BlockState) -> bool {
    is_air(s)
        || (s.has(soulbot_data::tables::block::flags::REPLACEABLE)
            && s.fluid_state().is_empty()
            && s.misc().destroy_speed == 0.0)
}

fn solid(s: soulbot_data::BlockState) -> bool {
    soulbot_path::standable(s) && s.fluid_state().is_empty()
}

impl Frame {
    /// The cell `i` blocks along the frame and `j` up.
    pub fn cell(&self, i: i32, j: i32) -> BlockPos {
        self.origin.offset(self.axis.0 * i, j, self.axis.1 * i)
    }

    /// Where the bot stands to build and light it: in front of the second column.
    pub fn stand(&self) -> BlockPos {
        self.cell(1, 0)
            .offset(2 * self.front.0, 0, 2 * self.front.1)
    }

    /// The inside of the frame (where the portal appears).
    pub fn inside(&self) -> impl Iterator<Item = BlockPos> + '_ {
        (1..=2).flat_map(move |i| (1..=3).map(move |j| self.cell(i, j)))
    }

    /// The next cell to fill and the height to stand at for it (`None`: the frame is
    /// complete).
    pub fn next_cell(&self, world: &World) -> Option<(BlockPos, Cell, i32)> {
        let obsidian = soulbot_data::block("obsidian");
        ORDER.iter().find_map(|&(i, j, cell, h)| {
            let p = self.cell(i, j);
            let s = world.state(p)?;
            let done = match cell {
                Cell::Obsidian => Some(s.block().0) == obsidian,
                Cell::Corner => solid(s),
            };
            (!done).then_some((p, cell, h))
        })
    }

    /// A plant inside the frame to break first (a portal needs air inside).
    pub fn to_clear(&self, world: &World) -> Option<BlockPos> {
        self.inside()
            .find(|&p| world.state(p).is_some_and(|s| !is_air(s)))
    }

    /// Whether a portal burns inside.
    pub fn lit(&self, world: &World) -> bool {
        let portal = soulbot_data::block("nether_portal");
        world
            .state(self.cell(1, 1))
            .is_some_and(|s| Some(s.block().0) == portal)
    }

    /// Whether the frame fits here: firm ground under it, nothing in the way of its obsidian
    /// and inside, room to stand in front and to pillar up there.
    fn fits(&self, world: &World, data: &soulbot_data::GameData) -> bool {
        let state = |p: BlockPos| world.state(p);
        for i in 0..4 {
            if !state(self.cell(i, -1)).is_some_and(solid) {
                return false;
            }
            for j in 0..5 {
                let corner = (i == 0 || i == 3) && (j == 0 || j == 4);
                let ok = state(self.cell(i, j))
                    .is_some_and(|s| clearable(s) || (corner && s.fluid_state().is_empty()));
                if !ok {
                    return false;
                }
            }
        }
        // The row in front open (the view to the frame and the way in), the stand beyond it
        // firm with room to pillar up.
        let front_open = (0..4).all(|i| {
            (0..5).all(|j| {
                state(self.cell(i, j).offset(self.front.0, 0, self.front.1))
                    .is_some_and(|s| s.collision_shape().is_empty() && s.fluid_state().is_empty())
            })
        });
        let stand = self.stand();
        front_open
            && soulbot_path::can_stand(world, data, stand)
            && (2..=4).all(|h| state(stand.offset(0, h, 0)).is_some_and(is_air))
    }

    /// The nearest place for a frame within a few blocks of the bot, on its level or up to
    /// two above or below, not at one of the `banned` origins.
    pub fn find(world: &World, data: &soulbot_data::GameData, banned: &[BlockPos]) -> Option<Self> {
        let feet = world.feet();
        let mut best: Option<(i64, Self)> = None;
        for dy in [0, -1, 1, -2, 2] {
            for dx in -8..=8 {
                for dz in -8..=8 {
                    let origin = feet.offset(dx, dy, dz);
                    if banned.contains(&origin) {
                        continue;
                    }
                    for (axis, front) in [
                        ((1, 0), (0, -1)),
                        ((1, 0), (0, 1)),
                        ((0, 1), (-1, 0)),
                        ((0, 1), (1, 0)),
                    ] {
                        let f = Self {
                            origin,
                            axis,
                            front,
                        };
                        let d = f.stand().dist_sq(feet);
                        if best.as_ref().is_some_and(|(b, _)| *b <= d) {
                            continue;
                        }
                        if f.fits(world, data) {
                            best = Some((d, f));
                        }
                    }
                }
            }
        }
        best.map(|(_, f)| f)
    }
}

/// Lights a finished frame: flint and steel on the top face of a bottom obsidian block.
#[derive(Debug)]
pub struct Light {
    frame: Frame,
    tries: u32,
    wait: u32,
    aim_wait: u32,
}

impl Light {
    pub fn new(frame: Frame) -> Self {
        Self {
            frame,
            tries: 0,
            wait: 0,
            aim_wait: 0,
        }
    }
}

impl Skill for Light {
    fn name(&self) -> String {
        format!("light the portal at {}", self.frame.origin)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if self.frame.lit(ctx.world) {
            return Status::Done;
        }
        if self.wait > 0 {
            self.wait -= 1;
            return Status::Running;
        }
        let eye = ctx.body.eye();
        let hit = [self.frame.cell(1, 0), self.frame.cell(2, 0)]
            .into_iter()
            .find_map(|p| sight::aim_block(ctx.world, eye, p, Some(Face::Up), sight::BLOCK_REACH));
        let Some(hit) = hit else {
            return Status::Failed("the bottom of the frame is not in view".to_owned());
        };
        let Some(lighter) = soulbot_data::item("flint_and_steel") else {
            return Status::Failed("no flint and steel item".to_owned());
        };
        match util::hold(ctx, |i| i == lighter) {
            Held::Ready => {}
            Held::Pending => return Status::Running,
            Held::Missing => return Status::Failed("no flint and steel".to_owned()),
        }
        ctx.out.look_at(ctx.body, hit.point);
        if !util::aim_first(ctx, util::AIM_DEGREES, &mut self.aim_wait) {
            return Status::Running;
        }
        self.tries += 1;
        if self.tries > 3 {
            return Status::Failed("the frame did not light".to_owned());
        }
        util::click_on(ctx, &hit, Hand::Main);
        self.wait = 10;
        Status::Running
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_cells_follow_the_axis() {
        let f = Frame {
            origin: BlockPos::new(10, 64, 10),
            axis: (0, 1),
            front: (-1, 0),
        };
        assert_eq!(f.cell(3, 4), BlockPos::new(10, 68, 13));
        assert_eq!(f.stand(), BlockPos::new(8, 64, 11));
        assert_eq!(f.inside().count(), 6);
        let obsidian = ORDER.iter().filter(|o| o.2 == Cell::Obsidian).count();
        assert_eq!(u32::try_from(obsidian).ok(), Some(OBSIDIAN));
    }
}
