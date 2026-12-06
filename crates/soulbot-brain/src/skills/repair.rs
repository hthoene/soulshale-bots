//! Looking after worn gear ([`crate::wear::Upkeep`]): taking off armour before it breaks,
//! repairing at an anvil, combining two worn copies in the crafting grid, holding a mending
//! item in the offhand. Every step is a normal click; the server decides the results.

use soulbot_net::out::ClickMode;
use soulbot_world::{Durability, slot};

use super::craft::{Clicker, Station, View};
use crate::util::{self, Held};
use crate::{Action, Ctx, Skill, Status};

/// Most ticks one upkeep step may take (the anvil walk included).
const LIMIT: u32 = 1200;
/// Most anvil repair levels paid (Vanilla refuses 40 and more as too expensive).
const MAX_LEVELS: i16 = 39;
/// Anvil menu slots: the item, the material, the result.
const ANVIL_ITEM: usize = 0;
const ANVIL_MATERIAL: usize = 1;
const ANVIL_RESULT: usize = 2;

/// Moves a worn armour piece at its durability reserve into the inventory.
#[derive(Debug)]
pub struct TakeOff {
    slot: usize,
    clicker: Clicker,
    clicked: bool,
}

impl TakeOff {
    pub fn new(slot: usize) -> Self {
        Self {
            slot,
            clicker: Clicker::default(),
            clicked: false,
        }
    }
}

impl Skill for TakeOff {
    fn name(&self) -> String {
        "take off worn armour".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let view = View {
            world: ctx.world,
            menu: None,
        };
        if ctx.world.menu.is_some() {
            ctx.out.act(Action::CloseMenu);
            return Status::Running;
        }
        if !self.clicker.ready(&view) {
            return Status::Running;
        }
        if ctx.world.inventory.get(self.slot).is_empty() {
            return Status::Done;
        }
        if self.clicked {
            return Status::Failed("armour stayed on".to_owned());
        }
        self.clicker
            .click(ctx, &view, self.slot, 0, ClickMode::QuickMove);
        self.clicked = true;
        Status::Running
    }
}

/// Puts a mending item into the empty offhand, where experience repairs it.
#[derive(Debug)]
pub struct MendInOffhand {
    item: u16,
    slot: usize,
    ticks: u32,
}

impl MendInOffhand {
    pub fn new(item: u16, slot: usize) -> Self {
        Self {
            item,
            slot,
            ticks: 0,
        }
    }
}

impl Skill for MendInOffhand {
    fn name(&self) -> String {
        format!("mend {} in the offhand", soulbot_data::item_name(self.item))
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        let inv = &ctx.world.inventory;
        if inv.offhand().item == self.item {
            return Status::Done;
        }
        if !inv.offhand().is_empty() || self.ticks > 40 {
            return Status::Failed("offhand not free".to_owned());
        }
        if inv.get(self.slot).item != self.item {
            // It moved into the hotbar: hold it from there.
            match (slot::HOTBAR..slot::HOTBAR + 9).find(|&s| inv.get(s).item == self.item) {
                Some(s) => self.slot = s,
                None => return Status::Failed("item gone".to_owned()),
            }
        }
        if util::hold_slot(ctx, self.slot) == Held::Ready && self.ticks % 5 == 1 {
            ctx.out.act(Action::SwapOffhand);
        }
        Status::Running
    }
}

/// Combines two worn, unenchanted copies of an item in the inventory's crafting grid
/// (Vanilla's repair recipe: their uses together plus a bonus of 5 %).
#[derive(Debug)]
pub struct Combine {
    item: u16,
    clicker: Clicker,
    took: bool,
    ticks: u32,
}

impl Combine {
    pub fn new(item: u16) -> Self {
        Self {
            item,
            clicker: Clicker::default(),
            took: false,
            ticks: 0,
        }
    }

    /// The most worn unenchanted copy in storage.
    fn source(&self, view: &View<'_>) -> Option<usize> {
        (slot::MAIN..slot::OFFHAND)
            .filter(|&s| {
                let st = view.get(s);
                st.item == self.item && st.count == 1 && !crate::wear::enchanted(st)
            })
            .filter_map(|s| Durability::of(view.get(s)).map(|d| (d.remaining(), s)))
            .filter(|(r, _)| *r > 0)
            .min()
            .map(|(_, s)| s)
    }
}

impl Skill for Combine {
    fn name(&self) -> String {
        format!("combine worn {}", soulbot_data::item_name(self.item))
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        if self.ticks > 200 {
            ctx.out.act(Action::CloseMenu);
            return Status::Failed("combining took too long".to_owned());
        }
        if ctx.world.menu.is_some() {
            ctx.out.act(Action::CloseMenu);
            return Status::Running;
        }
        let view = View {
            world: ctx.world,
            menu: None,
        };
        if !self.clicker.ready(&view) {
            return Status::Running;
        }
        if self.took {
            // Closing the inventory returns whatever is left in the grid.
            ctx.out.act(Action::CloseMenu);
            return Status::Done;
        }
        let inv = &ctx.world.inventory;
        let grid = [slot::CRAFT_GRID, slot::CRAFT_GRID + 1];
        if !inv.carried.is_empty() {
            let target = grid
                .into_iter()
                .find(|&g| inv.get(g).is_empty())
                .or_else(|| view.empty());
            let Some(t) = target else {
                return Status::Failed("inventory full".to_owned());
            };
            self.clicker.click(ctx, &view, t, 0, ClickMode::Pickup);
            return Status::Running;
        }
        if grid.iter().any(|&g| inv.get(g).is_empty()) {
            let Some(src) = self.source(&view) else {
                ctx.out.act(Action::CloseMenu);
                return Status::Failed("no worn copy left".to_owned());
            };
            self.clicker.click(ctx, &view, src, 0, ClickMode::Pickup);
            return Status::Running;
        }
        if inv.get(slot::CRAFT_RESULT).item != self.item {
            ctx.out.act(Action::CloseMenu);
            return Status::Failed("no repair result".to_owned());
        }
        self.clicker
            .click(ctx, &view, slot::CRAFT_RESULT, 0, ClickMode::QuickMove);
        self.took = true;
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        ctx.out.act(Action::CloseMenu);
    }
}

/// Repairs a precious item at a nearby anvil with its repair material (each unit restores a
/// quarter), when the bot has the levels it costs.
#[derive(Debug)]
pub struct AnvilRepair {
    item: u16,
    /// The item's slot in the player's inventory when the repair was planned.
    slot: usize,
    anvil: &'static str,
    station: Station,
    clicker: Clicker,
    ticks: u32,
    took: bool,
    /// Ticks spent waiting for the anvil's result.
    waited: u32,
    /// A repair turned out impossible (cost, no result): items go back, then it fails.
    abort: Option<String>,
}

impl AnvilRepair {
    pub fn new(item: u16, slot: usize, anvil: &'static str) -> Self {
        Self {
            item,
            slot,
            anvil,
            station: Station::Find,
            clicker: Clicker::default(),
            ticks: 0,
            took: false,
            waited: 0,
            abort: None,
        }
    }

    /// The next click, or the end.
    fn step(&mut self, ctx: &mut Ctx<'_>) -> Result<Option<(usize, i8, ClickMode)>, Status> {
        let Some(menu) = ctx.world.menu.as_ref() else {
            return Err(Status::Failed("anvil closed".to_owned()));
        };
        let view = View {
            world: ctx.world,
            menu: Some(menu),
        };
        let carried = &ctx.world.inventory.carried;
        if !carried.is_empty() {
            let back = view
                .empty()
                .ok_or(Status::Failed("inventory full".to_owned()))?;
            return Ok(Some((back, 0, ClickMode::Pickup)));
        }
        let finishing = self.took || self.abort.is_some();
        for s in [ANVIL_ITEM, ANVIL_MATERIAL] {
            if finishing && !view.get(s).is_empty() {
                return Ok(Some((s, 0, ClickMode::QuickMove)));
            }
        }
        if finishing {
            return Err(match self.abort.take() {
                Some(why) => Status::Failed(why),
                None => Status::Done,
            });
        }
        if view.get(ANVIL_ITEM).is_empty() {
            let src = menu
                .menu_slot_of_player(self.slot)
                .filter(|&s| view.get(s).item == self.item)
                .ok_or(Status::Failed("item moved".to_owned()))?;
            return Ok(Some((src, 0, ClickMode::QuickMove)));
        }
        if view.get(ANVIL_MATERIAL).is_empty() {
            let materials = soulbot_data::repair_materials(ctx.data, self.item);
            let src = (menu.own_slots()..menu.slots.len())
                .find(|&s| !view.get(s).is_empty() && materials.contains(&view.get(s).item))
                .ok_or(Status::Failed("no repair material".to_owned()))?;
            // Picked up here, put down in `tick`: a quick move could land in the item slot.
            return Ok(Some((src, 0, ClickMode::Pickup)));
        }
        let cost = menu.data(0);
        if view.get(ANVIL_RESULT).is_empty() || cost <= 0 {
            self.waited += 1;
            if self.waited > 40 {
                self.abort = Some("the anvil shows no repair".to_owned());
            }
            return Ok(None);
        }
        if cost > MAX_LEVELS || i32::from(cost) > ctx.world.player.xp_level {
            self.abort = Some(format!("repair costs {cost} levels"));
            return Ok(None);
        }
        self.took = true;
        Ok(Some((ANVIL_RESULT, 0, ClickMode::QuickMove)))
    }
}

impl Skill for AnvilRepair {
    fn name(&self) -> String {
        format!("repair {} at an anvil", soulbot_data::item_name(self.item))
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        self.ticks += 1;
        if self.ticks > LIMIT {
            ctx.out.act(Action::CloseMenu);
            return Status::Failed("repair took too long".to_owned());
        }
        match self.station.tick(ctx, self.anvil, &["anvil"]) {
            Status::Done => {}
            other => return other,
        }
        let view = View {
            world: ctx.world,
            menu: ctx.world.menu.as_ref(),
        };
        if !self.clicker.ready(&view) {
            return Status::Running;
        }
        // The material goes down where it belongs once it is on the cursor.
        if !self.took
            && self.abort.is_none()
            && view.get(ANVIL_MATERIAL).is_empty()
            && !view.get(ANVIL_ITEM).is_empty()
            && soulbot_data::repair_materials(ctx.data, self.item)
                .contains(&ctx.world.inventory.carried.item)
            && !ctx.world.inventory.carried.is_empty()
        {
            self.clicker
                .click(ctx, &view, ANVIL_MATERIAL, 0, ClickMode::Pickup);
            return Status::Running;
        }
        match self.step(ctx) {
            Ok(Some((s, button, mode))) => {
                self.clicker.click(ctx, &view, s, button, mode);
                Status::Running
            }
            // Waiting for the server's result and cost.
            Ok(None) => Status::Running,
            Err(done) => {
                ctx.out.act(Action::CloseMenu);
                done
            }
        }
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        // Closing the anvil hands back what lies in it.
        ctx.out.act(Action::CloseMenu);
    }
}
