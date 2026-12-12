//! Menus: crafting (inventory grid or crafting table), smelting, chests. One click per step;
//! each click waits for the server's answer (the bot does not predict slot contents, the
//! server corrects them).

use soulbot_data::{Recipe, RecipeKind, burn_ticks};
use soulbot_net::out::{ClickMode, Hand};
use soulbot_net::{BlockPos, ItemStack};
use soulbot_path::Goal as PathGoal;
use soulbot_world::{Menu, World, slot};

use super::movement::GoTo;
use super::place::PlaceNearby;
use crate::util;
use crate::{Action, Ctx, Skill, Status};

/// Ticks to wait for the answer to a click.
const CLICK_WAIT: u32 = 10;
/// Ticks to wait for a menu to open.
const OPEN_WAIT: u32 = 40;

/// The menu the bot works in: the inventory (container 0) or an open one.
#[derive(Debug, Clone, Copy)]
pub(super) struct View<'a> {
    pub(super) world: &'a World,
    pub(super) menu: Option<&'a Menu>,
}

impl<'a> View<'a> {
    pub(super) fn get(&self, s: usize) -> &'a ItemStack {
        match self.menu {
            Some(m) => m.get(s),
            None => self.world.inventory.get(s),
        }
    }

    fn state_id(&self) -> i32 {
        self.menu
            .map_or(self.world.inventory.state_id, |m| m.state_id)
    }

    /// Slots of the player's storage in this view (main then hotbar).
    fn player_slots(&self) -> Vec<usize> {
        match self.menu {
            Some(m) => (m.own_slots()..m.slots.len()).collect(),
            None => (slot::MAIN..slot::OFFHAND).collect(),
        }
    }

    fn find(&self, pred: impl Fn(u16) -> bool) -> Option<usize> {
        let mut slots = self.player_slots();
        // Smallest stacks first, so partial stacks are used up.
        slots.sort_by_key(|&s| (self.get(s).count, s));
        slots
            .into_iter()
            .find(|&s| !self.get(s).is_empty() && pred(self.get(s).item))
    }

    /// Where a carried stack of `item` goes back: a stack of it with room left (clicking a
    /// full one does nothing), else an empty slot.
    pub(super) fn put_back(&self, item: u16) -> Option<usize> {
        let max = i32::from(soulbot_data::ItemId(item).info().max_stack_size);
        self.find(|i| i == item)
            .filter(|&s| self.get(s).count < max)
            .or_else(|| self.empty())
    }

    pub(super) fn empty(&self) -> Option<usize> {
        self.player_slots()
            .into_iter()
            .find(|&s| self.get(s).is_empty())
    }
}

/// Waits for the server's answer to the last click.
#[derive(Debug, Default)]
pub(super) struct Clicker {
    waiting: Option<(i32, u32)>,
}

impl Clicker {
    /// True when the bot may click now.
    pub(super) fn ready(&mut self, view: &View<'_>) -> bool {
        match self.waiting.as_mut() {
            None => true,
            Some((state, ticks)) => {
                *ticks += 1;
                if view.state_id() != *state || *ticks > CLICK_WAIT {
                    self.waiting = None;
                    // One more tick so the rest of the answer arrives too.
                    false
                } else {
                    false
                }
            }
        }
    }

    pub(super) fn click(
        &mut self,
        ctx: &mut Ctx<'_>,
        view: &View<'_>,
        s: usize,
        button: i8,
        mode: ClickMode,
    ) {
        ctx.out.act(Action::Click {
            slot: i16::try_from(s).unwrap_or(0),
            button,
            mode,
        });
        self.waiting = Some((view.state_id(), 0));
    }
}

/// Opens the block at `pos` (crafting table, furnace, chest): walk into reach, use it, wait
/// for the menu.
#[derive(Debug)]
pub(super) struct Opener {
    pos: BlockPos,
    walk: Option<GoTo>,
    used_at: Option<u64>,
    kinds: &'static [&'static str],
}

impl Opener {
    fn new(pos: BlockPos, kinds: &'static [&'static str]) -> Self {
        Self {
            pos,
            walk: None,
            used_at: None,
            kinds,
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if let Some(m) = &ctx.world.menu
            && self.kinds.iter().any(|k| m.kind.ends_with(k))
            && m.ready
        {
            return Status::Done;
        }
        if let Some(at) = self.used_at {
            if ctx.tick > at + u64::from(OPEN_WAIT) {
                self.used_at = None;
                return Status::Failed(format!("{} did not open", self.pos));
            }
            return Status::Running;
        }
        let hit = util::block_aim(ctx, self.pos);
        if !util::in_reach(ctx.body.eye(), self.pos, 4.0) || hit.is_none() {
            let w = self.walk.get_or_insert_with(|| {
                GoTo::new(PathGoal::Reach(self.pos, 3.5), self.pos.to_string())
            });
            return match w.tick(ctx) {
                Status::Failed(e) => Status::Failed(e),
                Status::Done if hit.is_none() => {
                    Status::Failed(format!("{} is not in view", self.pos))
                }
                _ => Status::Running,
            };
        }
        if ctx.world.menu.is_some() {
            ctx.out.act(Action::CloseMenu);
            return Status::Running;
        }
        if let Some(hit) = hit {
            util::click_on(ctx, &hit, Hand::Main);
        }
        self.used_at = Some(ctx.tick);
        Status::Running
    }
}

/// Finds a station block nearby or places one from the inventory.
#[derive(Debug)]
pub(super) enum Station {
    Find,
    Place(PlaceNearby),
    Open(Opener),
    Ready,
}

impl Station {
    pub(super) fn tick(
        &mut self,
        ctx: &mut Ctx<'_>,
        block: &str,
        kinds: &'static [&'static str],
    ) -> Status {
        loop {
            match self {
                Station::Find => {
                    let Some(id) = soulbot_data::block(block) else {
                        return Status::Failed(format!("unknown block {block}"));
                    };
                    let found = ctx
                        .world
                        .find_blocks(ctx.world.feet(), 24, 1, |s| s.block().0 == id);
                    if let Some(&pos) = found.first() {
                        *self = Station::Open(Opener::new(pos, kinds));
                        continue;
                    }
                    let Some(item) = soulbot_data::item(block) else {
                        return Status::Failed(format!("no {block}"));
                    };
                    if ctx.world.inventory.count(item) == 0 {
                        return Status::Failed(format!("no {block} nearby or in the inventory"));
                    }
                    *self = Station::Place(PlaceNearby::new(item));
                }
                Station::Place(p) => {
                    return match p.tick(ctx) {
                        Status::Done => {
                            *self = match p.placed {
                                Some(pos) => Station::Open(Opener::new(pos, kinds)),
                                None => Station::Find,
                            };
                            Status::Running
                        }
                        other => other,
                    };
                }
                Station::Open(o) => {
                    return match o.tick(ctx) {
                        Status::Done => {
                            *self = Station::Ready;
                            Status::Done
                        }
                        other => other,
                    };
                }
                Station::Ready => return Status::Done,
            }
        }
    }
}

/// Crafts a recipe `times` times.
#[derive(Debug)]
pub struct Craft {
    recipe: Recipe,
    times: u32,
    station: Option<Station>,
    clicker: Clicker,
    before: Option<u32>,
    took: bool,
    closing: bool,
    room: super::room::RoomFirst,
}

impl Craft {
    pub fn new(recipe: Recipe, times: u32) -> Self {
        let station = (!recipe.fits_inventory()).then_some(Station::Find);
        Self {
            recipe,
            times: times.clamp(1, 64),
            station,
            clicker: Clicker::default(),
            before: None,
            took: false,
            closing: false,
            room: super::room::RoomFirst::default(),
        }
    }

    /// Grid slot of recipe cell `i` in a grid `grid_w` wide.
    fn grid_slot(&self, i: usize, grid_w: usize) -> Option<usize> {
        let RecipeKind::Crafting { width, .. } = &self.recipe.kind else {
            return None;
        };
        let w = usize::from(*width).max(1);
        Some(1 + (i / w) * grid_w + i % w)
    }
}

impl Skill for Craft {
    fn name(&self) -> String {
        format!(
            "craft {} x{}",
            soulbot_data::item_name(self.recipe.result),
            self.times
        )
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if self.closing {
            ctx.out.act(Action::CloseMenu);
            let have = ctx.world.inventory.count(self.recipe.result);
            return if have > self.before.unwrap_or(0) {
                Status::Done
            } else {
                Status::Failed("crafting gave nothing".to_owned())
            };
        }
        let recipe = &self.recipe;
        if let Some(status) = self
            .room
            .tick(ctx, recipe.result, || ingredient_items(recipe))
        {
            return status;
        }
        if self.before.is_none() {
            self.before = Some(ctx.world.inventory.count(self.recipe.result));
        }
        if let Some(station) = self.station.as_mut() {
            match station.tick(ctx, "crafting_table", &["crafting"]) {
                Status::Done => {}
                other => return other,
            }
        } else if ctx.world.menu.is_some() {
            ctx.out.act(Action::CloseMenu);
            return Status::Running;
        }
        let world = ctx.world;
        let view = View {
            world,
            menu: if self.station.is_some() {
                world.menu.as_ref()
            } else {
                None
            },
        };
        if !self.clicker.ready(&view) {
            return Status::Running;
        }
        let grid_w = if self.station.is_some() { 3 } else { 2 };
        let RecipeKind::Crafting { cells, .. } = &self.recipe.kind else {
            return Status::Failed("not a crafting recipe".to_owned());
        };
        let cells = cells.clone();
        if self.took {
            self.closing = true;
            return Status::Running;
        }
        // Fill the grid cell by cell.
        for (i, cell) in cells.iter().enumerate() {
            let Some(ing) = cell else { continue };
            let Some(gs) = self.grid_slot(i, grid_w) else {
                continue;
            };
            let in_cell = view.get(gs);
            let enough = !in_cell.is_empty()
                && ing.matches(in_cell.item)
                && u32::try_from(in_cell.count).unwrap_or(0) >= self.times;
            if enough {
                continue;
            }
            let carried = &world.inventory.carried;
            if !carried.is_empty()
                && ing.matches(carried.item)
                && (in_cell.is_empty() || in_cell.item == carried.item)
            {
                self.clicker.click(ctx, &view, gs, 1, ClickMode::Pickup);
                return Status::Running;
            }
            if !carried.is_empty() {
                // Put the carried stack back first.
                let back = view.put_back(carried.item);
                let Some(back) = back else {
                    return Status::Failed("inventory full".to_owned());
                };
                self.clicker.click(ctx, &view, back, 0, ClickMode::Pickup);
                return Status::Running;
            }
            let Some(src) = view.find(|i| ing.matches(i)) else {
                return Status::Failed(format!(
                    "missing ingredient for {}",
                    soulbot_data::item_name(self.recipe.result)
                ));
            };
            self.clicker.click(ctx, &view, src, 0, ClickMode::Pickup);
            return Status::Running;
        }
        let carried = &world.inventory.carried;
        if !carried.is_empty() {
            let back = view.put_back(carried.item);
            let Some(back) = back else {
                return Status::Failed("inventory full".to_owned());
            };
            self.clicker.click(ctx, &view, back, 0, ClickMode::Pickup);
            return Status::Running;
        }
        if view.get(0).is_empty() {
            return Status::Failed(format!("no result for {}", self.recipe.id));
        }
        self.clicker.click(ctx, &view, 0, 0, ClickMode::QuickMove);
        self.took = true;
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        ctx.out.act(Action::CloseMenu);
    }
}

/// Smelts `count` items in a furnace (found nearby or placed from the inventory).
#[derive(Debug)]
pub struct Smelt {
    recipe: Recipe,
    count: u32,
    station: Station,
    clicker: Clicker,
    waited: u32,
    before: Option<u32>,
    room: super::room::RoomFirst,
}

impl Smelt {
    pub fn new(recipe: Recipe, count: u32) -> Self {
        Self {
            recipe,
            count: count.clamp(1, 64),
            station: Station::Find,
            clicker: Clicker::default(),
            waited: 0,
            before: None,
            room: super::room::RoomFirst::default(),
        }
    }

    fn station_block(&self) -> &'static str {
        match &self.recipe.kind {
            RecipeKind::Cooking { station, .. } => station,
            _ => "furnace",
        }
    }
}

impl Skill for Smelt {
    fn name(&self) -> String {
        format!(
            "smelt {} x{}",
            soulbot_data::item_name(self.recipe.result),
            self.count
        )
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let RecipeKind::Cooking {
            input, cook_ticks, ..
        } = self.recipe.kind.clone()
        else {
            return Status::Failed("not a cooking recipe".to_owned());
        };
        let recipe = &self.recipe;
        let data = ctx.data;
        let spare = || {
            let inv = &ctx.world.inventory;
            let mut items = ingredient_items(recipe);
            // The fuel stays too.
            items.extend(
                inv.storage_slots()
                    .map(|s| inv.get(s).item)
                    .filter(|&i| i != 0 && burn_ticks(data, i) > 0),
            );
            items
        };
        if !self.room.is_ready() {
            let spare = spare();
            if let Some(status) = self.room.tick(ctx, recipe.result, || spare) {
                return status;
            }
        }
        if self.before.is_none() {
            self.before = Some(ctx.world.inventory.count(self.recipe.result));
        }
        let block = self.station_block();
        match self
            .station
            .tick(ctx, block, &["furnace", "smoker", "blast_furnace"])
        {
            Status::Done => {}
            other => return other,
        }
        let world = ctx.world;
        let Some(menu) = world.menu.as_ref() else {
            self.station = Station::Find;
            return Status::Running;
        };
        let view = View {
            world,
            menu: Some(menu),
        };
        if !self.clicker.ready(&view) {
            return Status::Running;
        }
        let got = world.inventory.count(self.recipe.result);
        let target = self.before.unwrap_or(0) + self.count;
        let carried = &world.inventory.carried;
        if !carried.is_empty() {
            let back = view.put_back(carried.item);
            let Some(back) = back else {
                return Status::Failed("inventory full".to_owned());
            };
            self.clicker.click(ctx, &view, back, 0, ClickMode::Pickup);
            return Status::Running;
        }
        // Take what is done.
        if !view.get(2).is_empty() {
            self.clicker.click(ctx, &view, 2, 0, ClickMode::QuickMove);
            return Status::Running;
        }
        if got >= target {
            ctx.out.act(Action::CloseMenu);
            return Status::Done;
        }
        let in_input = u32::try_from(view.get(0).count).unwrap_or(0);
        let missing = target - got;
        if in_input < missing {
            let Some(src) = view.find(|i| input.matches(i)) else {
                if in_input == 0 {
                    ctx.out.act(Action::CloseMenu);
                    return Status::Failed("nothing left to smelt".to_owned());
                }
                return self.wait(ctx, cook_ticks);
            };
            let n = (missing - in_input).min(u32::try_from(view.get(src).count).unwrap_or(0));
            self.put(ctx, &view, src, 0, n);
            return Status::Running;
        }
        // Fuel: enough burn time for what is left.
        let lit = menu.data(0) > 0;
        if view.get(1).is_empty() && !lit {
            // Coal first, then the weakest fuel that is not needed as input.
            let fuel = view
                .player_slots()
                .into_iter()
                .filter(|&s| {
                    let i = view.get(s).item;
                    !view.get(s).is_empty()
                        && burn_ticks(ctx.data, i) > 0
                        && !input.matches(i)
                        && !is_tool(i)
                })
                .max_by_key(|&s| (burn_ticks(ctx.data, view.get(s).item), std::cmp::Reverse(s)));
            let Some(fuel) = fuel else {
                ctx.out.act(Action::CloseMenu);
                return Status::Failed("no fuel".to_owned());
            };
            let need = (missing * cook_ticks)
                .div_ceil(burn_ticks(ctx.data, view.get(fuel).item).max(1))
                .min(u32::try_from(view.get(fuel).count).unwrap_or(0));
            self.put(ctx, &view, fuel, 1, need);
            return Status::Running;
        }
        self.wait(ctx, cook_ticks)
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        ctx.out.act(Action::CloseMenu);
    }
}

impl Smelt {
    /// Picks up the stack at `src` and right-clicks `n` single items into `dst`; the rest goes
    /// back on the next tick.
    fn put(&mut self, ctx: &mut Ctx<'_>, view: &View<'_>, src: usize, dst: i16, n: u32) {
        self.clicker.click(ctx, view, src, 0, ClickMode::Pickup);
        for _ in 0..n.max(1) {
            ctx.out.act(Action::Click {
                slot: dst,
                button: 1,
                mode: ClickMode::Pickup,
            });
        }
    }

    fn wait(&mut self, _ctx: &mut Ctx<'_>, cook_ticks: u32) -> Status {
        self.waited += 1;
        if self.waited > self.count * cook_ticks + 600 {
            return Status::Failed("smelting takes too long".to_owned());
        }
        Status::Running
    }
}

/// Every item a recipe may consume.
fn ingredient_items(recipe: &Recipe) -> Vec<u16> {
    recipe
        .ingredient_counts()
        .into_iter()
        .flat_map(|(ing, _)| ing.0)
        .collect()
}

fn is_tool(item: u16) -> bool {
    soulbot_data::ItemId(item).tool().is_some()
}

/// Puts items into a chest or takes them out.
#[derive(Debug)]
pub struct ChestTransfer {
    opener: Opener,
    deposit: bool,
    item: Option<u16>,
    count: u32,
    moved: u32,
    clicker: Clicker,
    /// Stays in the inventory when depositing everything (the blocks the bot builds with).
    spare: Option<u16>,
}

impl ChestTransfer {
    /// `item: None` deposits everything the bot does not protect ([`crate::value::protected`]).
    pub fn deposit(pos: BlockPos, item: Option<u16>) -> Self {
        Self {
            opener: Opener::new(pos, &["generic_9x3", "generic_9x6", "shulker_box"]),
            deposit: true,
            item,
            count: u32::MAX,
            moved: 0,
            clicker: Clicker::default(),
            spare: None,
        }
    }

    /// Deposits everything the bot does not protect except `spare`.
    pub fn deposit_sparing(pos: BlockPos, spare: Option<u16>) -> Self {
        Self {
            spare,
            ..Self::deposit(pos, None)
        }
    }

    pub fn withdraw(pos: BlockPos, item: u16, count: u32) -> Self {
        Self {
            opener: Opener::new(pos, &["generic_9x3", "generic_9x6", "shulker_box"]),
            deposit: false,
            item: Some(item),
            count,
            moved: 0,
            clicker: Clicker::default(),
            spare: None,
        }
    }
}

impl Skill for ChestTransfer {
    fn name(&self) -> String {
        let what = self.item.map_or("items", soulbot_data::item_name);
        format!("{} {what}", if self.deposit { "store" } else { "take" })
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        match self.opener.tick(ctx) {
            Status::Done => {}
            other => return other,
        }
        let world = ctx.world;
        let Some(menu) = world.menu.as_ref() else {
            return Status::Running;
        };
        let view = View {
            world,
            menu: Some(menu),
        };
        if !self.clicker.ready(&view) {
            return Status::Running;
        }
        let (data, keep) = (ctx.data, ctx.keep);
        let wanted = |s: &ItemStack| {
            !s.is_empty()
                && match self.item {
                    Some(i) => s.item == i,
                    None => {
                        Some(s.item) != self.spare && !crate::value::protected(data, keep, s.item)
                    }
                }
        };
        let slots: Vec<usize> = if self.deposit {
            view.player_slots()
        } else {
            (0..menu.own_slots()).collect()
        };
        if self.moved < self.count
            && let Some(s) = slots.into_iter().find(|&s| wanted(view.get(s)))
        {
            self.moved += u32::try_from(view.get(s).count).unwrap_or(0);
            self.clicker.click(ctx, &view, s, 0, ClickMode::QuickMove);
            return Status::Running;
        }
        ctx.out.act(Action::CloseMenu);
        Status::Done
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        ctx.out.act(Action::CloseMenu);
    }
}

#[cfg(test)]
mod tests {
    use soulbot_net::{ItemStack, Session};
    use soulbot_world::{SectionPool, World, slot};

    use super::View;

    #[test]
    fn a_carried_stack_goes_back_where_there_is_room() {
        let data = soulbot_data::GameData::load().unwrap();
        let cobble = soulbot_data::item("cobblestone").unwrap();
        let mut world = World::new(data, SectionPool::new(), Session::default());
        world.inventory.set(slot::MAIN, ItemStack::new(cobble, 64));
        let view = View {
            world: &world,
            menu: None,
        };
        let back = view.put_back(cobble).unwrap();
        assert_ne!(back, slot::MAIN);
        assert!(view.get(back).is_empty());
        world
            .inventory
            .set(slot::MAIN + 1, ItemStack::new(cobble, 10));
        let view = View {
            world: &world,
            menu: None,
        };
        assert_eq!(view.put_back(cobble), Some(slot::MAIN + 1));
    }
}
