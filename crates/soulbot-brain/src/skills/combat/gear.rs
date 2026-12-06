//! Getting ready to fight: armour on, shield in the offhand, the best weapon in hand.

use soulbot_world::{World, slot};

use super::tactics;
use crate::util::{self, Held};
use crate::{Action, Ctx};

/// Armour points of an item (its default `armor` modifiers; toughness counts half).
fn armor_value(item: u16) -> f64 {
    use soulbot_data::tables::registry::ATTRIBUTE;
    if item == 0 {
        return 0.0;
    }
    let armor = ATTRIBUTE.id("minecraft:armor");
    let tough = ATTRIBUTE.id("minecraft:armor_toughness");
    soulbot_data::ItemId(item)
        .info()
        .modifiers
        .iter()
        .filter(|m| m.operation == 0)
        .map(|m| {
            if Some(m.attribute) == armor {
                m.amount
            } else if Some(m.attribute) == tough {
                m.amount / 2.0
            } else {
                0.0
            }
        })
        .sum()
}

/// The inventory slot worn armour of `equip_slot` (feet 2 … head 5) sits in.
fn armor_slot(equip_slot: u8) -> Option<usize> {
    (2..=5)
        .contains(&equip_slot)
        .then(|| slot::ARMOR + usize::from(5 - equip_slot))
}

/// The best armour piece in storage that beats what is worn in its slot.
fn better_armor(world: &World) -> Option<u16> {
    let inv = &world.inventory;
    inv.storage_slots()
        .map(|s| inv.get(s).item)
        .filter(|&i| i != 0)
        .filter_map(|i| {
            let worn = armor_slot(soulbot_data::ItemId(i).info().equip_slot)?;
            let gain = armor_value(i) - armor_value(inv.get(worn).item);
            (gain > 0.0).then_some((gain, i))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)))
        .map(|(_, i)| i)
}

pub fn shield() -> Option<u16> {
    soulbot_data::item("shield")
}

pub fn has_shield(world: &World) -> bool {
    shield().is_some_and(|s| world.inventory.offhand().item == s)
}

/// One step towards wearing the best armour and holding a shield in the offhand, like a
/// player does it (select the piece, right-click it; the shield with the swap-hands key).
/// True when it acted this tick.
pub fn equip(ctx: &mut Ctx<'_>) -> bool {
    if ctx.world.menu.is_some() {
        return false;
    }
    if let Some(piece) = better_armor(ctx.world) {
        match util::hold(ctx, |i| i == piece) {
            Held::Ready => ctx.out.act(Action::UseItem(soulbot_net::out::Hand::Main)),
            Held::Pending => {}
            Held::Missing => return false,
        }
        return true;
    }
    let Some(sh) = shield() else { return false };
    if has_shield(ctx.world) || ctx.world.inventory.find(|i| i == sh).is_none() {
        return false;
    }
    if util::hold(ctx, |i| i == sh) == Held::Ready {
        ctx.out.act(Action::SwapOffhand);
    }
    true
}

/// The melee weapon with the most damage per second the bot carries (`None`: the hand).
pub fn best_weapon(world: &World) -> Option<u16> {
    let inv = &world.inventory;
    let mut items: Vec<(u16, f64, u64)> = inv
        .storage_slots()
        .map(|s| inv.get(s).item)
        .filter(|&i| i != 0 && util::attack_damage(i) > 0.0)
        .map(|i| (i, util::attack_damage(i), util::attack_interval(i)))
        .collect();
    items.sort_unstable_by_key(|t| t.0);
    items.dedup_by_key(|t| t.0);
    tactics::best_weapon(&items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn armor_slots_and_values() {
        let item = |n| soulbot_data::item(n).unwrap();
        let chest = item("iron_chestplate");
        assert_eq!(
            armor_slot(soulbot_data::ItemId(chest).info().equip_slot),
            Some(slot::ARMOR + 1)
        );
        let helmet = item("iron_helmet");
        assert_eq!(
            armor_slot(soulbot_data::ItemId(helmet).info().equip_slot),
            Some(slot::ARMOR)
        );
        assert!(armor_value(chest) > armor_value(item("leather_chestplate")));
        assert!(armor_value(item("diamond_chestplate")) > armor_value(chest));
        assert!(armor_slot(soulbot_data::ItemId(item("shield")).info().equip_slot).is_none());
    }
}
