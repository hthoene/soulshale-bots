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

/// The best armour piece in storage that beats what is worn in its slot (a worn precious
/// piece at its durability reserve counts as nothing: it is swapped before it breaks).
fn better_armor(world: &World) -> Option<u16> {
    let inv = &world.inventory;
    let value = |s: &soulbot_net::ItemStack| {
        if crate::wear::usable(s) {
            armor_value(s.item)
        } else {
            0.0
        }
    };
    // In the Nether one golden piece stays on (piglins leave a player in gold alone): the
    // one that gives up the least protection.
    let nether = world.dimension.ends_with("the_nether");
    let golden = |i: u16| {
        soulbot_data::item_name(i).starts_with("golden_")
            && armor_slot(soulbot_data::ItemId(i).info().equip_slot).is_some()
    };
    let gold_worn = (slot::ARMOR..slot::ARMOR + 4).any(|s| golden(inv.get(s).item));
    if nether && !gold_worn {
        let loss = |i: u16| {
            armor_slot(soulbot_data::ItemId(i).info().equip_slot)
                .map_or(f64::MAX, |w| value(inv.get(w)) - armor_value(i))
        };
        let piece = inv
            .storage_slots()
            .map(|s| inv.get(s).item)
            .filter(|&i| i != 0 && golden(i))
            .min_by(|&a, &b| loss(a).total_cmp(&loss(b)).then(a.cmp(&b)));
        if piece.is_some() {
            return piece;
        }
    }
    inv.storage_slots()
        .map(|s| inv.get(s))
        .filter(|s| !s.is_empty() && crate::wear::usable(s))
        .filter_map(|s| {
            let worn = armor_slot(soulbot_data::ItemId(s.item).info().equip_slot)?;
            if nether && golden(inv.get(worn).item) {
                return None;
            }
            let gain = armor_value(s.item) - value(inv.get(worn));
            (gain > 0.0).then_some((gain, s.item))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)))
        .map(|(_, i)| i)
}

pub fn shield() -> Option<u16> {
    soulbot_data::item("shield")
}

/// A usable shield in the offhand (not one kept back for repair).
pub fn has_shield(world: &World) -> bool {
    let off = world.inventory.offhand();
    shield().is_some_and(|s| off.item == s && !off.is_empty() && crate::wear::usable(off))
}

/// Whether there is better armour to put on or a carried shield to hold in the offhand.
pub fn wants_equip(world: &World) -> bool {
    if world.menu.is_some() {
        return false;
    }
    if better_armor(world).is_some() {
        return true;
    }
    let Some(sh) = shield() else { return false };
    let inv = &world.inventory;
    !has_shield(world)
        && inv
            .storage_slots()
            .filter(|&s| s != slot::OFFHAND)
            .any(|s| {
                let st = inv.get(s);
                st.item == sh && !st.is_empty() && crate::wear::usable(st)
            })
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
    let inv = &ctx.world.inventory;
    let spare = inv
        .storage_slots()
        .filter(|&s| s != slot::OFFHAND)
        .any(|s| {
            let st = inv.get(s);
            st.item == sh && !st.is_empty() && crate::wear::usable(st)
        });
    if has_shield(ctx.world) || !spare {
        return false;
    }
    if util::hold(ctx, |i| i == sh) == Held::Ready {
        ctx.out.act(Action::SwapOffhand);
    }
    true
}

/// The melee weapon with the most damage per second the bot carries (`None`: the hand);
/// precious weapons at their durability reserve are kept for repair.
pub fn best_weapon(world: &World) -> Option<u16> {
    let inv = &world.inventory;
    let mut items: Vec<(u16, f64, u64)> = inv
        .storage_slots()
        .map(|s| inv.get(s))
        .filter(|s| !s.is_empty() && crate::wear::usable(s))
        .map(|s| s.item)
        .filter(|&i| util::attack_damage(i) > 0.0)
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
