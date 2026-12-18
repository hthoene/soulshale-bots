//! Using things: trading with villagers, farming, breeding, fishing, enchanting, portals.

use soulbot_net::BlockPos;
use soulbot_net::out::{ClickMode, Hand};
use soulbot_path::Goal as PathGoal;
use soulbot_world::BlockView;

use super::dig::MineBlock;
use super::movement::GoTo;
use super::place::Place;
use crate::util::{self, Held};
use crate::{Action, Ctx, Skill, Status};

/// Walks next to an entity and right-clicks it with what `hold` selects.
#[derive(Debug)]
pub(crate) struct Approach {
    pub(crate) entity: i32,
    walk: Option<GoTo>,
    replan_at: u64,
    /// Ticks the entity was close but hidden behind blocks.
    hidden: u32,
}

/// Ticks [`Approach`] tries to get a view of a close entity hidden behind blocks.
const HIDDEN_LIMIT: u32 = 100;

impl Approach {
    pub(crate) fn new(entity: i32) -> Self {
        Self {
            entity,
            walk: None,
            replan_at: 0,
            hidden: 0,
        }
    }

    /// Done when the entity is within 2.5 blocks and no block hides it from the eyes (it
    /// looks at it then, for the click).
    pub(crate) fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let Some(e) = ctx.world.entities.get(&self.entity) else {
            return Status::Failed("entity gone".to_owned());
        };
        if e.dist_sq(ctx.body.pos) <= 2.5 * 2.5 {
            if let Some(aim) = util::entity_aim(ctx, e) {
                ctx.out.look_at(ctx.body, aim);
                return Status::Done;
            }
            self.hidden += 1;
            if self.hidden > HIDDEN_LIMIT {
                return Status::Failed(format!("{} is behind blocks", e.name()));
            }
        }
        let pos = BlockPos::containing(e.pos[0], e.pos[1] + 0.1, e.pos[2]);
        if self.walk.is_none() || ctx.tick >= self.replan_at {
            // Hidden behind blocks: closer, where it can be seen.
            let near = if self.hidden > 0 { 1.0 } else { 2.0 };
            self.walk = Some(GoTo::new(PathGoal::Near(pos, near), "entity").walk_only());
            self.replan_at = ctx.tick + 20;
        }
        if let Some(w) = self.walk.as_mut()
            && let Status::Failed(e) = w.tick(ctx)
        {
            return Status::Failed(e);
        }
        Status::Running
    }
}

/// Offers seen on trade screens: the villager and its offers.
pub type SeenOffers = std::sync::Arc<std::sync::Mutex<Vec<(i32, Vec<soulbot_net::MerchantOffer>)>>>;

/// Ticks the offers may come after the trade screen opened.
const OFFERS_WAIT: u64 = 20;

/// Buys `count` of `item` from a villager or wandering trader.
#[derive(Debug)]
pub struct Trade {
    villager: i32,
    item: u16,
    count: u32,
    approach: Approach,
    opened_at: Option<u64>,
    bought: u32,
    wait: u32,
    seen: Option<SeenOffers>,
    /// The bought items are on the cursor, to be put into the inventory.
    carrying: bool,
}

impl Trade {
    pub fn new(villager: i32, item: u16, count: u32) -> Self {
        Self {
            villager,
            item,
            count,
            approach: Approach::new(villager),
            opened_at: None,
            bought: 0,
            wait: 0,
            seen: None,
            carrying: false,
        }
    }

    /// Reports the villager's offers into `seen` once its trade screen shows them.
    #[must_use]
    pub fn reporting(mut self, seen: SeenOffers) -> Self {
        self.seen = Some(seen);
        self
    }
}

impl Skill for Trade {
    fn name(&self) -> String {
        format!("trade for {}", soulbot_data::item_name(self.item))
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if self.wait > 0 {
            self.wait -= 1;
            return Status::Running;
        }
        let Some(menu) = ctx
            .world
            .menu
            .as_ref()
            .filter(|m| m.kind.ends_with("merchant"))
        else {
            if self.opened_at.is_some_and(|t| ctx.tick > t + 40) {
                return Status::Failed("the trade screen did not open".to_owned());
            }
            if self.opened_at.is_some() {
                return Status::Running;
            }
            match self.approach.tick(ctx) {
                Status::Done => {}
                other => return other,
            }
            ctx.out.act(Action::Interact {
                entity: self.villager,
                hand: Hand::Main,
            });
            self.opened_at = Some(ctx.tick);
            return Status::Running;
        };
        if self.carrying {
            self.carrying = false;
            self.wait = 3;
            let to = ctx
                .world
                .inventory
                .empty_slot()
                .and_then(|p| menu.menu_slot_of_player(p));
            if let Some(slot) = to.and_then(|s| i16::try_from(s).ok()) {
                ctx.out.act(Action::Click {
                    slot,
                    button: 0,
                    mode: ClickMode::Pickup,
                });
            }
            return Status::Running;
        }
        if self.bought >= self.count {
            ctx.out.act(Action::CloseMenu);
            return Status::Done;
        }
        if menu.offers.is_empty() {
            // The offers come in their own packet after the screen.
            if self.opened_at.is_some_and(|t| ctx.tick > t + OFFERS_WAIT) {
                ctx.out.act(Action::CloseMenu);
                return Status::Failed("the trade screen shows no offers".to_owned());
            }
            return Status::Running;
        }
        if let Some(seen) = self.seen.take() {
            let mut list = seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            list.retain(|(v, _)| *v != self.villager);
            list.push((self.villager, menu.offers.clone()));
        }
        let inv = &ctx.world.inventory;
        let offer = menu.offers.iter().enumerate().find(|(_, o)| {
            o.result.item == self.item
                && !o.out_of_stock
                && inv.count(o.cost_a.0) >= u32::try_from(o.cost_a.1).unwrap_or(u32::MAX)
                && o.cost_b
                    .is_none_or(|(i, n)| inv.count(i) >= u32::try_from(n).unwrap_or(u32::MAX))
        });
        let Some((index, offer)) = offer else {
            ctx.out.act(Action::CloseMenu);
            let why = if menu.offers.iter().any(|o| o.result.item == self.item) {
                "out of stock or too expensive"
            } else {
                "no such offer"
            };
            return Status::Failed(why.to_owned());
        };
        let per = u32::try_from(offer.result.count).unwrap_or(1).max(1);
        ctx.out
            .act(Action::SelectTrade(i32::try_from(index).unwrap_or(0)));
        // One trade at a time, like a player who wants only so many (a shift-click would
        // trade away every emerald): the result onto the cursor, then into a free slot.
        let free = inv.empty_slot().and_then(|p| menu.menu_slot_of_player(p));
        ctx.out.act(Action::Click {
            slot: 2,
            button: 0,
            mode: if free.is_some() {
                ClickMode::Pickup
            } else {
                ClickMode::QuickMove
            },
        });
        self.carrying = free.is_some();
        self.bought += per;
        self.wait = 5;
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        ctx.out.act(Action::CloseMenu);
    }
}

/// Harvests mature crops nearby and plants them again.
#[derive(Debug)]
pub struct Farm {
    radius: i32,
    step: Option<Box<dyn Skill>>,
    replant: Option<(BlockPos, u16)>,
    done: u32,
}

impl Farm {
    pub fn new(radius: i32) -> Self {
        Self {
            radius,
            step: None,
            replant: None,
            done: 0,
        }
    }

    /// A crop state at its highest age.
    fn mature(state: soulbot_data::BlockState) -> bool {
        let Some(age) = state.value_by_name("age") else {
            return false;
        };
        let name = soulbot_data::block_name(state.block().0);
        let max = match name {
            "wheat" | "carrots" | "potatoes" => "7",
            "beetroots" | "nether_wart" => "3",
            _ => return false,
        };
        age == max
    }
}

impl Skill for Farm {
    fn name(&self) -> String {
        "farm".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if let Some(s) = self.step.as_mut() {
            if s.tick(ctx) == Status::Running {
                return Status::Running;
            }
            self.step = None;
            if let Some((pos, seed)) = self.replant.take()
                && ctx.world.inventory.count(seed) > 0
            {
                self.step = Some(Box::new(Place::new(pos, seed)));
                return Status::Running;
            }
        }
        let crops = ctx
            .world
            .find_blocks(ctx.world.feet(), self.radius, 1, Self::mature);
        let Some(&pos) = crops.first() else {
            return if self.done > 0 {
                Status::Done
            } else {
                Status::Failed("no ripe crops".to_owned())
            };
        };
        let crop = ctx.world.state(pos).map_or(0, |s| s.block().0);
        // The seed item is the crop block's item (wheat seeds for wheat, carrots for carrots).
        let seed = soulbot_data::tables::block::BLOCKS
            .get(usize::from(crop))
            .map(|b| b.item)
            .filter(|&i| i != u16::MAX)
            .or_else(|| soulbot_data::item("wheat_seeds"));
        if let Some(seed) = seed {
            self.replant = Some((pos, seed));
        }
        self.done += 1;
        self.step = Some(Box::new(MineBlock::new(pos)));
        Status::Running
    }

    fn busy(&self) -> bool {
        self.step.as_ref().is_some_and(|s| s.busy())
    }
}

/// Feeds two animals of a kind so they breed.
#[derive(Debug)]
pub struct Breed {
    kind: u16,
    fed: Vec<i32>,
    approach: Option<Approach>,
    wait: u32,
}

impl Breed {
    pub fn new(kind: u16) -> Self {
        Self {
            kind,
            fed: Vec::new(),
            approach: None,
            wait: 0,
        }
    }
}

impl Skill for Breed {
    fn name(&self) -> String {
        format!("breed {}", soulbot_data::entity_name(self.kind))
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if self.wait > 0 {
            self.wait -= 1;
            return Status::Running;
        }
        if self.fed.len() >= 2 {
            return Status::Done;
        }
        // Breeding food is data: the `<animal>_food` item tag.
        let tag = format!("minecraft:{}_food", soulbot_data::entity_name(self.kind));
        let foods = ctx.data.item_tags.get(&tag).to_vec();
        if foods.is_empty() {
            return Status::Failed(format!("no food tag {tag}"));
        }
        if self.approach.is_none() {
            let kind = self.kind;
            let fed = self.fed.clone();
            let target = ctx
                .world
                .nearby_entities(24.0, |e| e.kind == kind && !fed.contains(&e.id))
                .first()
                .map(|e| e.id);
            let Some(target) = target else {
                return Status::Failed("not enough animals".to_owned());
            };
            self.approach = Some(Approach::new(target));
        }
        let Some(a) = self.approach.as_mut() else {
            return Status::Running;
        };
        match a.tick(ctx) {
            Status::Done => {}
            Status::Failed(e) => {
                self.approach = None;
                return Status::Failed(e);
            }
            Status::Running => return Status::Running,
        }
        match util::hold(ctx, |i| foods.contains(&i)) {
            Held::Ready => {}
            Held::Pending => return Status::Running,
            Held::Missing => return Status::Failed("no breeding food".to_owned()),
        }
        let id = a.entity;
        ctx.out.act(Action::Interact {
            entity: id,
            hand: Hand::Main,
        });
        self.fed.push(id);
        self.approach = None;
        self.wait = 5;
        Status::Running
    }
}

/// Fishes until `count` catches: cast, wait for the bobber to dip, reel in.
#[derive(Debug)]
pub struct Fish {
    count: u32,
    caught: u32,
    cast_at: Option<u64>,
    bobber: Option<(i32, f64)>,
}

impl Fish {
    pub fn new(count: u32) -> Self {
        Self {
            count,
            caught: 0,
            cast_at: None,
            bobber: None,
        }
    }
}

impl Skill for Fish {
    fn name(&self) -> String {
        format!("fish {}/{}", self.caught, self.count)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if self.caught >= self.count {
            return Status::Done;
        }
        let Some(rod) = soulbot_data::item("fishing_rod") else {
            return Status::Failed("no fishing rod item".to_owned());
        };
        match util::hold(ctx, |i| i == rod) {
            Held::Ready => {}
            Held::Pending => return Status::Running,
            Held::Missing => return Status::Failed("no fishing rod".to_owned()),
        }
        let Some(cast) = self.cast_at else {
            ctx.out.act(Action::UseItem(Hand::Main));
            self.cast_at = Some(ctx.tick);
            self.bobber = None;
            return Status::Running;
        };
        let me = ctx.world.player.entity_id;
        let _ = me;
        // The nearest bobber is ours (its owner is in the spawn data the model drops).
        if self.bobber.is_none() && ctx.tick > cast + 5 {
            self.bobber = ctx
                .world
                .nearby_entities(32.0, |e| e.name() == "fishing_bobber")
                .first()
                .map(|e| (e.id, e.pos[1]));
        }
        let Some((id, rest_y)) = self.bobber else {
            if ctx.tick > cast + 60 {
                self.cast_at = None;
            }
            return Status::Running;
        };
        let Some(b) = ctx.world.entities.get(&id) else {
            self.cast_at = None;
            return Status::Running;
        };
        // Settled on the water: remember its height; a bite pulls it down.
        if ctx.tick < cast + 40 {
            self.bobber = Some((id, b.pos[1]));
            return Status::Running;
        }
        let bite = b.pos[1] < rest_y - 0.15;
        if bite || ctx.tick > cast + 1200 {
            ctx.out.act(Action::UseItem(Hand::Main));
            if bite {
                self.caught += 1;
            }
            self.cast_at = None;
        }
        Status::Running
    }
}

/// Enchants the item in `slot_item` at an enchanting table with lapis lazuli.
#[derive(Debug)]
pub struct Enchant {
    item: u16,
    phase: u32,
    table: Option<BlockPos>,
    walk: Option<GoTo>,
    wait: u32,
}

impl Enchant {
    pub fn new(item: u16) -> Self {
        Self {
            item,
            phase: 0,
            table: None,
            walk: None,
            wait: 0,
        }
    }
}

impl Skill for Enchant {
    fn name(&self) -> String {
        format!("enchant {}", soulbot_data::item_name(self.item))
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if self.wait > 0 {
            self.wait -= 1;
            return Status::Running;
        }
        let Some(lapis) = soulbot_data::item("lapis_lazuli") else {
            return Status::Failed("no lapis item".to_owned());
        };
        if self.table.is_none() {
            let Some(id) = soulbot_data::block("enchanting_table") else {
                return Status::Failed("no enchanting table block".to_owned());
            };
            self.table = ctx
                .world
                .find_blocks(ctx.world.feet(), 24, 1, |s| s.block().0 == id)
                .first()
                .copied();
        }
        let Some(table) = self.table else {
            return Status::Failed("no enchanting table nearby".to_owned());
        };
        let menu = ctx
            .world
            .menu
            .as_ref()
            .filter(|m| m.kind.ends_with("enchantment"));
        let Some(menu) = menu else {
            let hit = util::block_aim(ctx, table);
            let Some(hit) = hit.filter(|_| util::in_reach(ctx.body.eye(), table, 4.0)) else {
                let w = self
                    .walk
                    .get_or_insert_with(|| GoTo::new(PathGoal::Reach(table, 3.5), "table"));
                return match w.tick(ctx) {
                    Status::Failed(e) => Status::Failed(e),
                    Status::Done if hit.is_none() => {
                        Status::Failed(format!("{table} is not in view"))
                    }
                    _ => Status::Running,
                };
            };
            util::click_on(ctx, &hit, Hand::Main);
            self.wait = 10;
            return Status::Running;
        };
        let own = menu.own_slots();
        let find = |item: u16| {
            (own..menu.slots.len()).find(|&s| menu.get(s).item == item && !menu.get(s).is_empty())
        };
        let shift = |s: usize| Action::Click {
            slot: i16::try_from(s).unwrap_or(0),
            button: 0,
            mode: ClickMode::QuickMove,
        };
        self.phase += 1;
        self.wait = 5;
        match self.phase {
            1 => match find(self.item) {
                Some(s) => ctx.out.act(shift(s)),
                None => return Status::Failed("item not in inventory".to_owned()),
            },
            2 => match find(lapis) {
                Some(s) => ctx.out.act(shift(s)),
                None => return Status::Failed("no lapis lazuli".to_owned()),
            },
            3 => {
                // The best option the bot can pay for: costs are container data 0..=2.
                let level = ctx.world.player.xp_level;
                let choice = (0..3i16).rev().find(|&i| {
                    let cost = menu.data(i);
                    cost > 0 && i32::from(cost) <= level
                });
                let Some(choice) = choice else {
                    ctx.out.act(Action::CloseMenu);
                    return Status::Failed("not enough levels".to_owned());
                };
                ctx.out.act(Action::MenuButton(i32::from(choice)));
            }
            4 => ctx.out.act(shift(0)),
            _ => {
                ctx.out.act(Action::CloseMenu);
                return Status::Done;
            }
        }
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        ctx.out.act(Action::CloseMenu);
    }
}

/// Walks into the nearest Nether or End portal and waits for the dimension change. A
/// portal does not take a player who stayed in it since arriving: after a while in it the
/// bot steps out and in again, like a player does.
#[derive(Debug, Default)]
pub struct UsePortal {
    from: Option<String>,
    walk: Option<GoTo>,
    inside_since: Option<u64>,
    out: Option<GoTo>,
    steps_out: u32,
}

/// Ticks in a portal before the bot steps out and in again (Vanilla takes a player in
/// survival after 80 ticks).
const PORTAL_PATIENCE: u64 = 140;

impl Skill for UsePortal {
    fn name(&self) -> String {
        "use portal".to_owned()
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        for w in [self.walk.as_mut(), self.out.as_mut()]
            .into_iter()
            .flatten()
        {
            w.cancel(ctx);
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let from = self.from.get_or_insert_with(|| ctx.world.dimension.clone());
        if &ctx.world.dimension != from {
            return Status::Done;
        }
        if let Some(w) = self.out.as_mut() {
            if w.tick(ctx) == Status::Running {
                return Status::Running;
            }
            self.out = None;
        }
        let portal = |s: soulbot_data::BlockState| {
            matches!(
                soulbot_data::block_name(s.block().0),
                "nether_portal" | "end_portal"
            )
        };
        let feet = ctx.world.feet();
        if ctx.world.state(feet).is_some_and(portal) {
            let since = *self.inside_since.get_or_insert(ctx.tick);
            if ctx.tick > since + PORTAL_PATIENCE {
                self.steps_out += 1;
                if self.steps_out > 3 {
                    return Status::Failed("the portal did not take the bot".to_owned());
                }
                self.inside_since = None;
                self.walk = None;
                self.out = Some(GoTo::new(PathGoal::Away(feet, 2.5), "out of the portal"));
            }
            return Status::Running;
        }
        self.inside_since = None;
        if self.walk.is_none() {
            let found = ctx.world.find_blocks(feet, 48, 1, portal);
            let Some(&p) = found.first() else {
                return Status::Failed("no portal nearby".to_owned());
            };
            self.walk = Some(GoTo::new(PathGoal::Block(p), "portal"));
        }
        match self.walk.as_mut().map(|w| w.tick(ctx)) {
            Some(Status::Failed(e)) => Status::Failed(e),
            // Arrived next to it (pushed, or the block changed): walk in again.
            Some(Status::Done) => {
                self.walk = None;
                Status::Running
            }
            _ => Status::Running,
        }
    }
}
