//! The player's inventory and the menu (container screen) that is open.

use soulbot_net::{ItemStack, MerchantOffer};

/// Slots of the player's inventory menu (container 0).
pub mod slot {
    pub const CRAFT_RESULT: usize = 0;
    pub const CRAFT_GRID: usize = 1;
    pub const ARMOR: usize = 5;
    pub const MAIN: usize = 9;
    pub const HOTBAR: usize = 36;
    pub const OFFHAND: usize = 45;
    pub const COUNT: usize = 46;
}

/// The player's own inventory menu.
#[derive(Debug, Clone)]
pub struct Inventory {
    pub slots: Vec<ItemStack>,
    pub state_id: i32,
    /// The stack on the cursor.
    pub carried: ItemStack,
    /// Selected hotbar slot (0..=8).
    pub selected: u8,
}

impl Default for Inventory {
    fn default() -> Self {
        Self {
            slots: vec![ItemStack::EMPTY; slot::COUNT],
            state_id: 0,
            carried: ItemStack::EMPTY,
            selected: 0,
        }
    }
}

impl Inventory {
    pub fn get(&self, slot: usize) -> &ItemStack {
        self.slots.get(slot).unwrap_or(&ItemStack::EMPTY)
    }

    pub fn set(&mut self, slot: usize, stack: ItemStack) {
        if let Some(s) = self.slots.get_mut(slot) {
            *s = stack;
        }
    }

    /// The stack in the main hand.
    pub fn main_hand(&self) -> &ItemStack {
        self.get(slot::HOTBAR + usize::from(self.selected))
    }

    /// Takes one item (or the whole stack) out of the main hand, as the client does when it
    /// sends a drop: the server counts on that and sends the slot back only when it differs.
    pub fn drop_from_hand(&mut self, all: bool) {
        let slot = slot::HOTBAR + usize::from(self.selected);
        let mut stack = self.get(slot).clone();
        if all || stack.count <= 1 {
            stack = ItemStack::EMPTY;
        } else {
            stack.count -= 1;
        }
        self.set(slot, stack);
    }

    pub fn offhand(&self) -> &ItemStack {
        self.get(slot::OFFHAND)
    }

    /// How many of `item` the inventory holds (main, hotbar, offhand; not armor or grid).
    pub fn count(&self, item: u16) -> u32 {
        self.storage_slots()
            .map(|s| self.get(s))
            .filter(|s| s.item == item && !s.is_empty())
            .map(|s| u32::try_from(s.count).unwrap_or(0))
            .sum()
    }

    /// How many items match `pred`.
    pub fn count_where(&self, pred: impl Fn(u16) -> bool) -> u32 {
        self.storage_slots()
            .map(|s| self.get(s))
            .filter(|s| !s.is_empty() && pred(s.item))
            .map(|s| u32::try_from(s.count).unwrap_or(0))
            .sum()
    }

    /// Slots that store items: hotbar first (cheapest to use), then main, then offhand.
    pub fn storage_slots(&self) -> impl Iterator<Item = usize> {
        (slot::HOTBAR..slot::HOTBAR + 9)
            .chain(slot::MAIN..slot::HOTBAR)
            .chain(std::iter::once(slot::OFFHAND))
    }

    /// The first storage slot holding an item matching `pred`.
    pub fn find(&self, pred: impl Fn(u16) -> bool) -> Option<usize> {
        self.storage_slots()
            .find(|&s| !self.get(s).is_empty() && pred(self.get(s).item))
    }

    /// The first empty storage slot (hotbar first).
    pub fn empty_slot(&self) -> Option<usize> {
        self.storage_slots()
            .filter(|&s| s != slot::OFFHAND)
            .find(|&s| self.get(s).is_empty())
    }

    /// Number of empty storage slots.
    pub fn free_slots(&self) -> usize {
        self.storage_slots()
            .filter(|&s| s != slot::OFFHAND && self.get(s).is_empty())
            .count()
    }

    /// Item totals by id, sorted by id (for observations and status).
    pub fn totals(&self) -> Vec<(u16, u32)> {
        let mut out: Vec<(u16, u32)> = Vec::new();
        for s in self.storage_slots().chain(slot::ARMOR..slot::ARMOR + 4) {
            let st = self.get(s);
            if st.is_empty() {
                continue;
            }
            let n = u32::try_from(st.count).unwrap_or(0);
            match out.iter_mut().find(|(i, _)| *i == st.item) {
                Some((_, c)) => *c += n,
                None => out.push((st.item, n)),
            }
        }
        out.sort_unstable();
        out
    }

    /// Maps a `set_player_inventory` index (Inventory order) to a menu slot.
    pub fn menu_slot_of_inventory_index(index: i32) -> Option<usize> {
        let i = usize::try_from(index).ok()?;
        Some(match i {
            0..=8 => slot::HOTBAR + i,
            9..=35 => i,
            36..=39 => slot::ARMOR + (39 - i),
            40 => slot::OFFHAND,
            _ => return None,
        })
    }
}

/// A menu other than the player's inventory.
#[derive(Debug, Clone, Default)]
pub struct Menu {
    pub id: i32,
    /// Registry name of the menu type (`minecraft:furnace`).
    pub kind: String,
    pub title: String,
    pub slots: Vec<ItemStack>,
    pub state_id: i32,
    /// Container data (furnace fuel and progress, enchantment costs, …).
    pub data: Vec<(i16, i16)>,
    pub offers: Vec<MerchantOffer>,
    /// The server sent the contents at least once.
    pub ready: bool,
}

impl Menu {
    pub fn get(&self, slot: usize) -> &ItemStack {
        self.slots.get(slot).unwrap_or(&ItemStack::EMPTY)
    }

    /// Container slots that are not the player's inventory (the last 36 slots).
    pub fn own_slots(&self) -> usize {
        self.slots.len().saturating_sub(36)
    }

    /// The player-inventory slot that menu slot `slot` shows, if it is one.
    pub fn player_slot(&self, slot: usize) -> Option<usize> {
        let own = self.own_slots();
        (slot >= own && slot < self.slots.len()).then(|| self::slot::MAIN + (slot - own))
    }

    /// The menu slot that shows player-inventory slot `player` (9..=44).
    pub fn menu_slot_of_player(&self, player: usize) -> Option<usize> {
        (slot::MAIN..slot::MAIN + 36)
            .contains(&player)
            .then(|| self.own_slots() + (player - slot::MAIN))
    }

    pub fn data(&self, property: i16) -> i16 {
        self.data
            .iter()
            .find(|(p, _)| *p == property)
            .map_or(0, |(_, v)| *v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_empties_the_hand_like_the_client() {
        let stone = soulbot_data::item("stone").unwrap();
        let mut inv = Inventory {
            selected: 2,
            ..Inventory::default()
        };
        inv.set(slot::HOTBAR + 2, ItemStack::new(stone, 10));
        inv.drop_from_hand(false);
        assert_eq!(inv.main_hand().count, 9);
        inv.drop_from_hand(true);
        assert!(inv.main_hand().is_empty());
        // Nothing in the hand: nothing changes.
        inv.drop_from_hand(false);
        assert!(inv.main_hand().is_empty());
    }
}
