//! Durability and enchantments of item stacks, read from the data components the server sent
//! (`minecraft:damage`, `minecraft:max_damage`, `minecraft:unbreakable`,
//! `minecraft:enchantments`) on top of the item's Vanilla defaults.

use soulbot_net::ItemStack;
use soulshale_protocol::Reader;
use soulshale_protocol::components::ids;

/// How worn a damageable stack is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Durability {
    /// Points used up (`minecraft:damage`).
    pub damage: u32,
    /// Points the item has new (`minecraft:max_damage`).
    pub max: u32,
    /// `minecraft:unbreakable`: it never wears.
    pub unbreakable: bool,
}

impl Durability {
    /// The durability of `stack`; `None` for empty stacks and items without durability.
    pub fn of(stack: &ItemStack) -> Option<Self> {
        if stack.is_empty() {
            return None;
        }
        let removed = |t: u16| stack.patch.as_deref().is_some_and(|p| p.is_removed(t));
        let max = match stack.component(ids::MAX_DAMAGE) {
            Some(v) => varint(v)?,
            None if removed(ids::MAX_DAMAGE) => return None,
            None => u32::from(soulbot_data::ItemId(stack.item).info().max_damage),
        };
        if max == 0 {
            return None;
        }
        let damage = stack
            .component(ids::DAMAGE)
            .and_then(varint)
            .unwrap_or(0)
            .min(max);
        Some(Self {
            damage,
            max,
            unbreakable: stack.component(ids::UNBREAKABLE).is_some(),
        })
    }

    /// Uses left before the item breaks (`max - damage`).
    pub fn remaining(&self) -> u32 {
        self.max.saturating_sub(self.damage)
    }

    /// Whether it has been used at all.
    pub fn damaged(&self) -> bool {
        self.damage > 0 && !self.unbreakable
    }
}

fn varint(v: &[u8]) -> Option<u32> {
    let n = Reader::new(v).varint().ok()?;
    u32::try_from(n).ok()
}

/// The `(enchantment network id, level)` pairs of a stack's `minecraft:enchantments` (the
/// defaults of all items have none). Names come from the session's `minecraft:enchantment`
/// registry ([`crate::World::enchantments`]).
pub fn enchantment_ids(stack: &ItemStack) -> Vec<(i32, i32)> {
    let Some(v) = stack.component(ids::ENCHANTMENTS) else {
        return Vec::new();
    };
    let mut r = Reader::new(v);
    let Ok(n) = r.varint() else {
        return Vec::new();
    };
    let n = usize::try_from(n).unwrap_or(0).min(64);
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        match (r.varint(), r.varint()) {
            (Ok(id), Ok(level)) => out.push((id, level)),
            _ => return Vec::new(),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick() -> ItemStack {
        ItemStack::new(soulbot_data::item("diamond_pickaxe").unwrap(), 1)
    }

    #[test]
    fn defaults_and_patch() {
        let mut s = pick();
        assert_eq!(
            Durability::of(&s),
            Some(Durability {
                damage: 0,
                max: 1561,
                unbreakable: false
            })
        );
        s.patch_mut()
            .set(ids::DAMAGE, vec![0xE8, 0x07].into_boxed_slice());
        let d = Durability::of(&s).unwrap();
        assert_eq!((d.damage, d.remaining()), (1000, 561));
        s.patch_mut()
            .set(ids::UNBREAKABLE, Vec::new().into_boxed_slice());
        assert!(Durability::of(&s).unwrap().unbreakable);
        let dirt = ItemStack::new(soulbot_data::item("dirt").unwrap(), 5);
        assert_eq!(Durability::of(&dirt), None);
    }

    #[test]
    fn enchantments() {
        let mut s = pick();
        assert_eq!(enchantment_ids(&s), Vec::<(i32, i32)>::new());
        s.patch_mut()
            .set(ids::ENCHANTMENTS, vec![2, 7, 1, 30, 3].into_boxed_slice());
        assert_eq!(enchantment_ids(&s), vec![(7, 1), (30, 3)]);
    }
}
