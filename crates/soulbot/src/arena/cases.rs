//! The arena's mob scenarios: the fixed ones, any hostile mob on its own, mixed groups
//! (`zombie+skeleton`, `3zombie+creeper`) and a seeded random mix (`random`).

use soulbot_trace::Rng;

/// One mob to summon: entity, offset x and z from the arena centre, NBT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summon {
    pub kind: String,
    pub dx: i32,
    pub dz: i32,
    pub nbt: String,
}

const BOW: &str = "equipment:{mainhand:{id:\"minecraft:bow\",count:1}}";
const CROSSBOW: &str = "equipment:{mainhand:{id:\"minecraft:crossbow\",count:1}}";
const STONE_SWORD: &str = "equipment:{mainhand:{id:\"minecraft:stone_sword\",count:1}}";
const IRON_AXE: &str = "equipment:{mainhand:{id:\"minecraft:iron_axe\",count:1}}";
const GOLDEN_AXE: &str = "equipment:{mainhand:{id:\"minecraft:golden_axe\",count:1}},\
     IsImmuneToZombification:1b";
const IMMUNE: &str = "IsImmuneToZombification:1b";

/// The common hostile mobs of the Overworld and the Nether, with the NBT that gives them
/// the hand item Vanilla's spawn would (a summon with NBT skips the random equipment) and
/// keeps Nether mobs from turning into zombies in the Overworld.
pub const HOSTILES: &[(&str, &str)] = &[
    ("zombie", ""),
    ("husk", ""),
    ("drowned", ""),
    ("skeleton", BOW),
    ("stray", BOW),
    ("spider", ""),
    ("cave_spider", ""),
    ("creeper", ""),
    ("witch", ""),
    ("pillager", CROSSBOW),
    ("vindicator", IRON_AXE),
    ("slime", "Size:1"),
    ("enderman", ""),
    ("blaze", ""),
    ("magma_cube", "Size:1"),
    ("wither_skeleton", STONE_SWORD),
    ("piglin_brute", GOLDEN_AXE),
    ("hoglin", IMMUNE),
    ("ghast", ""),
];

/// Mobs that fly: alone they hover over the void beyond the platform's edge.
fn flies(kind: &str) -> bool {
    matches!(kind, "blaze" | "ghast")
}

/// The scenario `group`: three zombies, two skeletons, a spider and a creeper around the bot.
const GROUP: &[(&str, i32, i32)] = &[
    ("zombie", -6, 7),
    ("zombie", 6, 7),
    ("zombie", 0, -9),
    ("skeleton", 9, -6),
    ("skeleton", -9, -6),
    ("spider", -9, 0),
    ("creeper", 9, 2),
];

/// The mobs of a scenario for the run with `seed`; `None` for an unknown name.
pub fn summons(scenario: &str, seed: u64) -> Option<Vec<Summon>> {
    if scenario == "group" {
        return GROUP.iter().map(|&(k, dx, dz)| summon(k, dx, dz)).collect();
    }
    if scenario == "random" {
        // Two to four different hostile mobs, picked by the seed (no enderman: it only
        // fights when provoked, and the bot leaves it alone).
        let mut rng = Rng::new(seed ^ 0x5EED_A2E1);
        let n = 2 + usize::try_from(rng.below(3)).unwrap_or(0);
        let mut pool: Vec<&str> = HOSTILES
            .iter()
            .map(|h| h.0)
            .filter(|k| *k != "enderman")
            .collect();
        let mut kinds = Vec::with_capacity(n);
        for _ in 0..n {
            let i = usize::try_from(rng.below(pool.len() as u64)).unwrap_or(0);
            kinds.push(pool.swap_remove(i));
        }
        return ring(&kinds);
    }
    let kinds = parse(scenario)?;
    if let [one] = kinds.as_slice() {
        // Alone: eight blocks away; a flyer over the void, out of reach on foot.
        let dz = if flies(one) { 9 } else { 8 };
        return summon(one, 0, dz).map(|s| vec![s]);
    }
    ring(&kinds)
}

/// `zombie+skeleton`, `3zombie+creeper`: the kinds, each repeated by its count.
fn parse(scenario: &str) -> Option<Vec<&str>> {
    let mut kinds = Vec::new();
    for part in scenario.split('+') {
        let digits = part.chars().take_while(char::is_ascii_digit).count();
        let (count, kind) = part.split_at(digits);
        let count: usize = if count.is_empty() {
            1
        } else {
            count.parse().ok()?
        };
        if !(1..=8).contains(&count) || !HOSTILES.iter().any(|h| h.0 == kind) {
            return None;
        }
        kinds.extend(std::iter::repeat_n(kind, count));
    }
    (!kinds.is_empty()).then_some(kinds)
}

/// The mobs on a ring eight blocks around the bot, spread evenly from the front.
fn ring(kinds: &[&str]) -> Option<Vec<Summon>> {
    #[allow(clippy::cast_precision_loss, reason = "a handful of mobs")]
    let step = std::f64::consts::TAU / kinds.len() as f64;
    kinds
        .iter()
        .enumerate()
        .map(|(i, k)| {
            #[allow(clippy::cast_precision_loss, reason = "a handful of mobs")]
            let a = step * i as f64;
            #[allow(clippy::cast_possible_truncation, reason = "small offsets")]
            let (dx, dz) = (
                (a.sin() * 8.0).round() as i32,
                (a.cos() * 8.0).round() as i32,
            );
            summon(k, dx, dz)
        })
        .collect()
}

fn summon(kind: &str, dx: i32, dz: i32) -> Option<Summon> {
    let nbt = HOSTILES.iter().find(|h| h.0 == kind)?.1;
    Some(Summon {
        kind: kind.to_owned(),
        dx,
        dz,
        nbt: nbt.to_owned(),
    })
}

/// Whether the scenario needs the void beyond the platform's edge (a flyer alone).
pub fn needs_void(summons: &[Summon]) -> bool {
    matches!(summons, [one] if flies(&one.kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenarios_parse() {
        assert_eq!(summons("zombie", 1).map(|s| s.len()), Some(1));
        assert_eq!(summons("3zombie+creeper", 1).map(|s| s.len()), Some(4));
        assert_eq!(summons("group", 1).map(|s| s.len()), Some(7));
        assert!(summons("dragon", 1).is_none());
        assert!(summons("0zombie", 1).is_none());
        let r = summons("random", 7).unwrap_or_default();
        assert!((2..=4).contains(&r.len()));
        assert_eq!(summons("random", 7), summons("random", 7));
        assert!(needs_void(&summons("blaze", 1).unwrap_or_default()));
    }
}
