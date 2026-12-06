//! The skills behind direct actions: keys for some ticks, a straight walk, one-off steps,
//! using and consuming items, placing a block and opening a container in reach.

use soulbot_net::BlockPos;
use soulbot_net::out::Hand;
use soulbot_path::passable;
use soulbot_physics::Controls;
use soulbot_world::BlockView;

use crate::util::{self, Held};
use crate::{Action, Ctx, Skill, Status};

/// Ticks a step may wait for an item to reach the hand.
const HOLD_TRIES: u32 = 20;
/// Ticks an opened container or a consumed item may take.
const WAIT_LIMIT: u32 = 100;

/// Holds `item` in the main hand when one is asked for: `None` when ready, else the status.
fn hold(ctx: &mut Ctx<'_>, item: Option<u16>, tries: &mut u32) -> Option<Status> {
    let item = item?;
    match util::hold_any(ctx, |i| i == item) {
        Held::Ready => None,
        Held::Pending => {
            *tries += 1;
            Some(if *tries > HOLD_TRIES {
                Status::Failed("could not take the item into the hand".to_owned())
            } else {
                Status::Running
            })
        }
        Held::Missing => Some(Status::Failed(format!(
            "no {}",
            soulbot_data::item_name(item)
        ))),
    }
}

/// Presses keys for a number of ticks.
#[derive(Debug)]
pub(super) struct Keys {
    label: &'static str,
    controls: Controls,
    ticks: u32,
    look: Option<(f32, f32)>,
    done: u32,
}

impl Keys {
    pub(super) fn new(
        label: &'static str,
        controls: Controls,
        ticks: u32,
        look: Option<(f32, f32)>,
    ) -> Self {
        Self {
            label,
            controls,
            ticks,
            look,
            done: 0,
        }
    }
}

impl Skill for Keys {
    fn name(&self) -> String {
        format!("{} {} ticks", self.label, self.ticks)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if let Some(l) = self.look {
            ctx.out.look = Some(l);
        }
        ctx.out.controls = self.controls;
        self.done += 1;
        if self.done >= self.ticks {
            Status::Done
        } else {
            Status::Running
        }
    }
}

/// Walks straight towards a point (no path planning), jumping when blocked.
#[derive(Debug)]
pub(super) struct WalkTo {
    pub(super) target: [f64; 3],
    pub(super) has_y: bool,
    pub(super) sprint: bool,
    pub(super) jump: bool,
    pub(super) tolerance: f64,
    pub(super) max_ticks: u32,
    pub(super) ticks: u32,
}

impl Skill for WalkTo {
    fn name(&self) -> String {
        let [x, y, z] = self.target;
        if self.has_y {
            format!("walk to {x:.2} {y:.2} {z:.2}")
        } else {
            format!("walk to {x:.2} {z:.2}")
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let p = ctx.body.pos;
        let (dx, dz) = (self.target[0] - p[0], self.target[2] - p[2]);
        let d = (dx * dx + dz * dz).sqrt();
        let dy_ok = !self.has_y || (self.target[1] - p[1]).abs() <= 1.0;
        if d <= self.tolerance && dy_ok {
            return Status::Done;
        }
        self.ticks += 1;
        if self.ticks > self.max_ticks {
            return Status::Failed(format!("not there after {} ticks", self.max_ticks));
        }
        let eye = ctx.body.eye();
        let (yaw, _) = soulbot_physics::look_angles(eye, [self.target[0], eye[1], self.target[2]]);
        ctx.out.look = Some((yaw, ctx.body.pitch));
        let c = &mut ctx.out.controls;
        // Slow down close to the point so the bot stops there instead of overshooting.
        #[allow(clippy::cast_possible_truncation, reason = "a factor in 0.2..=1")]
        let speed = (d / 1.5).clamp(0.2, 1.0) as f32;
        c.forward = speed;
        c.sprint = self.sprint && d > 3.0;
        c.jump = self.jump && ctx.body.horizontal_collision && ctx.body.on_ground;
        Status::Running
    }
}

/// One step: hold an item if asked, face the target, send the actions.
#[derive(Debug)]
pub(super) struct Steps {
    label: String,
    actions: Vec<Action>,
    pub(super) item: Option<u16>,
    pub(super) look: Option<[f64; 3]>,
    entity: Option<i32>,
    tries: u32,
}

impl Steps {
    pub(super) fn new(label: String, actions: Vec<Action>) -> Self {
        Self {
            label,
            actions,
            item: None,
            look: None,
            entity: None,
            tries: 0,
        }
    }

    /// A step aimed at an entity (it must still be in view when the step runs).
    pub(super) fn at_entity(label: String, entity: i32, actions: Vec<Action>) -> Self {
        let mut s = Self::new(label, actions);
        s.entity = Some(entity);
        s
    }
}

impl Skill for Steps {
    fn name(&self) -> String {
        self.label.clone()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if let Some(s) = hold(ctx, self.item, &mut self.tries) {
            return s;
        }
        if let Some(id) = self.entity {
            let Some(e) = ctx.world.entities.get(&id) else {
                return Status::Failed(format!("entity {id} is gone"));
            };
            // Only what the view ray reaches before any block can be hit or clicked.
            let Some(aim) = util::entity_aim(ctx, e) else {
                return Status::Failed(format!(
                    "{} {id} is out of reach or behind blocks",
                    e.name()
                ));
            };
            ctx.out.look_at(ctx.body, aim);
        } else if let Some(t) = self.look {
            ctx.out.look_at(ctx.body, t);
        }
        for a in self.actions.drain(..) {
            ctx.out.act(a);
        }
        Status::Done
    }
}

/// Uses the item in a hand, held for `ticks` ticks (0: a click) and released then.
#[derive(Debug)]
pub(super) struct UseHold {
    hand: Hand,
    item: Option<u16>,
    ticks: u32,
    used: Option<u32>,
    tries: u32,
}

impl UseHold {
    pub(super) fn new(hand: Hand, item: Option<u16>, ticks: u32) -> Self {
        Self {
            hand,
            item,
            ticks,
            used: None,
            tries: 0,
        }
    }
}

impl Skill for UseHold {
    fn name(&self) -> String {
        format!("use {:?} hand {} ticks", self.hand, self.ticks)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let Some(n) = self.used.as_mut() else {
            if let Some(s) = hold(ctx, self.item, &mut self.tries) {
                return s;
            }
            ctx.out.act(Action::UseItem(self.hand));
            if self.ticks == 0 {
                return Status::Done;
            }
            ctx.out.controls.using_item = true;
            self.used = Some(0);
            return Status::Running;
        };
        *n += 1;
        if *n >= self.ticks {
            ctx.out.act(Action::ReleaseUse);
            return Status::Done;
        }
        ctx.out.controls.using_item = true;
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if self.used.is_some() {
            ctx.out.act(Action::ReleaseUse);
        }
    }
}

/// Eats or drinks an item (the one in the hand without `item`) until it is used up.
#[derive(Debug)]
pub(super) struct Consume {
    item: Option<u16>,
    started: Option<(u32, u16, u32)>,
    tries: u32,
}

impl Consume {
    pub(super) fn new(item: Option<u16>) -> Self {
        Self {
            item,
            started: None,
            tries: 0,
        }
    }
}

impl Skill for Consume {
    fn name(&self) -> String {
        match self.item {
            Some(i) => format!("consume {}", soulbot_data::item_name(i)),
            None => "consume".to_owned(),
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let inv = &ctx.world.inventory;
        let Some((ticks, item, before)) = self.started.as_mut() else {
            if let Some(s) = hold(ctx, self.item, &mut self.tries) {
                return s;
            }
            let held = ctx.world.inventory.main_hand();
            if held.is_empty() {
                return Status::Failed("nothing in the hand".to_owned());
            }
            self.started = Some((0, held.item, ctx.world.inventory.count(held.item)));
            ctx.out.act(Action::UseItem(Hand::Main));
            ctx.out.controls.using_item = true;
            return Status::Running;
        };
        *ticks += 1;
        if inv.count(*item) < *before {
            return Status::Done;
        }
        if *ticks > WAIT_LIMIT {
            ctx.out.act(Action::ReleaseUse);
            return Status::Failed("it was not consumed".to_owned());
        }
        ctx.out.controls.using_item = true;
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if self.started.is_some() {
            ctx.out.act(Action::ReleaseUse);
        }
    }
}

/// Places a block in reach against a solid neighbour.
#[derive(Debug)]
pub(super) struct PlaceAt {
    pos: BlockPos,
    item: u16,
    tries: u32,
    sent: Option<u32>,
}

impl PlaceAt {
    pub(super) fn new(pos: BlockPos, item: u16) -> Self {
        Self {
            pos,
            item,
            tries: 0,
            sent: None,
        }
    }
}

impl Skill for PlaceAt {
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
        if let Some(n) = self.sent.as_mut() {
            // Waiting for the server's block update.
            *n += 1;
            let block = soulbot_data::ItemId(self.item).block().map(|b| b.0);
            return if Some(state.block().0) == block || !passable(state) {
                Status::Done
            } else if *n > 20 {
                Status::Failed("the block was not placed".to_owned())
            } else {
                Status::Running
            };
        }
        if !passable(state) && !state.has(soulbot_data::tables::block::flags::REPLACEABLE) {
            return Status::Failed(format!("{} is occupied", self.pos));
        }
        if !util::in_reach(ctx.body.eye(), self.pos, 4.5) {
            return Status::Failed(format!("{} out of reach", self.pos));
        }
        if let Some(s) = hold(ctx, Some(self.item), &mut self.tries) {
            return s;
        }
        if util::support_for(ctx.world, self.pos).is_none() {
            return Status::Failed(format!("nothing to place {} against", self.pos));
        }
        let Some(hit) = util::place_aim(ctx, self.pos) else {
            return Status::Failed(format!("no face to place {} against is in view", self.pos));
        };
        util::click_on(ctx, &hit, Hand::Main);
        self.sent = Some(0);
        Status::Running
    }
}

/// Opens the container (chest, furnace, crafting table, …) at a block in reach.
#[derive(Debug)]
pub(super) struct OpenAt {
    pos: BlockPos,
    waited: Option<u32>,
}

impl OpenAt {
    pub(super) fn new(pos: BlockPos) -> Self {
        Self { pos, waited: None }
    }
}

impl Skill for OpenAt {
    fn name(&self) -> String {
        format!("open {}", self.pos)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if let Some(n) = self.waited.as_mut() {
            *n += 1;
            return match &ctx.world.menu {
                Some(_) => Status::Done,
                None if *n > WAIT_LIMIT => Status::Failed("no menu opened".to_owned()),
                None => Status::Running,
            };
        }
        if !util::in_reach(ctx.body.eye(), self.pos, 4.5) {
            return Status::Failed(format!("{} out of reach", self.pos));
        }
        if let Err(e) = util::use_block(ctx, self.pos, Hand::Main) {
            return Status::Failed(e);
        }
        self.waited = Some(0);
        Status::Running
    }
}
