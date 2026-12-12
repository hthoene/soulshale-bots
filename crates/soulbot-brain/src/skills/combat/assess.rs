//! Judging a fight before and during it, like a good player: who attacks (count, kind,
//! melee or ranged, creepers in a group), what the bot has (health, armour, weapon, shield,
//! bow, food) and whether it can win without dying. The result is an estimate for the
//! bot's own decisions, never reported as a fact.

use soulbot_net::BlockPos;
use soulbot_world::{BlockView, Entity, World};

use super::tactics::{self, Style};
use super::{gear, is_threat};
use crate::Ctx;
use crate::util;

/// Health the bot keeps in reserve (two hearts).
const RESERVE: f64 = 4.0;
/// Seconds a mob attacks per hit in melee (Vanilla's melee goal: every 20 ticks).
const MELEE_INTERVAL: f64 = 1.0;

/// How a fight looks.
#[derive(Debug, Clone, Default)]
pub struct Odds {
    /// Threats within 16 blocks.
    pub threats: usize,
    pub melee: usize,
    pub shooters: usize,
    /// Shooters the bot can neither reach nor shoot at.
    pub unreachable: usize,
    /// Expected damage the bot takes until all are dead, over its health budget
    /// (infinite when it cannot win at all).
    pub ratio: f64,
    /// Every threat is slower than a sprinting player and does not teleport or climb.
    pub outrun: bool,
    /// The nearest threat.
    pub nearest: Option<i32>,
}

impl Odds {
    /// Nothing to fight.
    pub fn calm(&self) -> bool {
        self.threats == 0
    }
}

/// Damage per second a mob deals to an unarmoured player when it attacks without pause
/// (melee from its `attack_damage` attribute; shooters and potions from their attack
/// cycles on normal difficulty, with a share of misses).
#[allow(
    clippy::match_same_arms,
    reason = "one arm per mob, each value measured on its own; equal values are a coincidence"
)]
fn mob_dps(e: &Entity) -> f64 {
    match e.name() {
        "skeleton" | "stray" | "bogged" => 1.1,
        "pillager" => 1.2,
        "blaze" => 1.8,
        "ghast" => 1.5,
        "breeze" => 0.6,
        "witch" => 1.5,
        "evoker" => 2.0,
        // Vanilla sets a slime's attack damage to its size; the smallest slime does no
        // damage, a magma cube hits 2 harder.
        "slime" if size(e) <= 1 => 0.0,
        "slime" => f64::from(size(e)) / MELEE_INTERVAL,
        "magma_cube" => f64::from(size(e) + 2) / MELEE_INTERVAL,
        _ => attribute(e, "minecraft:attack_damage").unwrap_or(2.0) / MELEE_INTERVAL,
    }
}

/// How much a mob hurts for the work of killing it: its damage per second over its health.
/// Killing the mobs with the most of it first keeps the damage taken in a fight lowest.
pub fn danger(e: &Entity) -> f64 {
    mob_dps(e) / mob_health(e).max(1.0)
}

/// A slime's size (the server leaves out the default, 1).
fn size(e: &Entity) -> i32 {
    e.size.max(1)
}

/// How fast a mob closes in on foot, in blocks per second. A mob's move control uses its
/// `movement_speed` both as input and as speed (a player walks 4.3 blocks per second with
/// input 0.98 at speed 0.1), so a zombie (0.23) walks about 2.3 and a spider (0.3) 4.
pub fn approach_speed(e: &Entity) -> f64 {
    let s = attribute(e, "minecraft:movement_speed").unwrap_or(0.25);
    (44.0 * s * s).max(1.0)
}

/// How far a mob keeps following its target (`follow_range`, 16 for most).
pub fn follow_range(e: &Entity) -> f64 {
    attribute(e, "minecraft:follow_range").unwrap_or(16.0)
}

fn attribute(e: &Entity, name: &str) -> Option<f64> {
    let id = soulbot_data::tables::registry::ATTRIBUTE.id(name)?;
    e.info()?
        .attributes
        .iter()
        .find(|(a, _)| *a == id)
        .map(|(_, v)| *v)
}

/// A mob's full health (its `max_health` attribute; a slime's size squared).
pub fn max_health(e: &Entity) -> Option<f64> {
    if e.is_slime() {
        return Some(f64::from(size(e) * size(e)));
    }
    attribute(e, "minecraft:max_health")
}

fn mob_health(e: &Entity) -> f64 {
    e.health.map_or_else(
        || {
            if e.is_slime() {
                // Vanilla's slime health: size squared.
                f64::from(size(e) * size(e))
            } else {
                attribute(e, "minecraft:max_health").unwrap_or(20.0)
            }
        },
        f64::from,
    )
}

/// Worn armour points.
pub fn worn_armor(world: &World) -> f64 {
    armor(world).0
}

/// Worn armour points and toughness.
fn armor(world: &World) -> (f64, f64) {
    use soulbot_data::tables::registry::ATTRIBUTE;
    let (a, t) = (
        ATTRIBUTE.id("minecraft:armor"),
        ATTRIBUTE.id("minecraft:armor_toughness"),
    );
    let mut out = (0.0, 0.0);
    for s in soulbot_world::slot::ARMOR..soulbot_world::slot::ARMOR + 4 {
        let item = world.inventory.get(s).item;
        if item == 0 {
            continue;
        }
        for m in soulbot_data::ItemId(item).info().modifiers {
            if m.operation != 0 {
                continue;
            }
            if Some(m.attribute) == a {
                out.0 += m.amount;
            } else if Some(m.attribute) == t {
                out.1 += m.amount;
            }
        }
    }
    out
}

/// Armoured (half the armour points of full iron or more) with a shield: such a bot holds
/// its ground. Running from melee mobs only gives them free hits from behind until it is
/// cornered, while behind the shield it takes little and keeps hitting back.
pub fn holds_ground(world: &World) -> bool {
    gear::has_shield(world) && armor(world).0 >= 8.0
}

/// The share of a hit of `damage` that gets through armour (Vanilla's armour formula).
pub fn armor_factor(armor: f64, toughness: f64, damage: f64) -> f64 {
    let eff = (armor - damage / (2.0 + toughness / 4.0))
        .max(armor / 5.0)
        .min(20.0);
    1.0 - eff / 25.0
}

/// Whether the bot can get to the mob on foot: it stands or hovers just above ground and
/// is not far above or below the bot.
pub fn reachable(world: &World, me: [f64; 3], e: &Entity) -> bool {
    // A water mob is swum to: reachable while nothing stands between.
    if tactics::aquatic(e.name()) {
        return crate::skills::line_clear(world, [me[0], me[1] + 1.62, me[2]], e.center());
    }
    let feet = BlockPos::containing(e.pos[0], e.pos[1] + 0.1, e.pos[2]);
    let ground = (1..=3).any(|d| {
        world
            .state(feet.offset(0, -d, 0))
            .is_some_and(|s| !s.collision_shape().is_empty())
    });
    ground && (e.pos[1] - me[1]).abs() < 3.5
}

/// A mob that fights only up close, far above or below the bot (a cave under it, a ledge
/// over it): it is no part of a fight now. It has to find a way first, and is judged again
/// when it comes closer; neither can the bot get to it.
pub fn out_of_reach(e: &Entity, me: [f64; 3]) -> bool {
    matches!(tactics::style(e.name()), Style::Melee | Style::Creeper)
        && (e.pos[1] - me[1]).abs() >= 3.5
}

/// What the bot can shoot with: a bow with arrows hits anything, snowballs only blazes.
fn can_shoot(world: &World, e: &Entity) -> bool {
    let has = |n: &str| soulbot_data::item(n).is_some_and(|i| world.inventory.count(i) > 0);
    (has("bow") && has("arrow")) || (e.name() == "blaze" && has("snowball"))
}

/// One threat as the estimate sees it.
struct Foe {
    dist: f64,
    dps: f64,
    /// Seconds the bot needs to kill it once it turns to it (infinite: cannot).
    kill: f64,
    melee: bool,
    /// Seconds until it can hit (melee mobs walk up first).
    arrives: f64,
}

/// Judges the fight around the bot.
pub fn assess(ctx: &Ctx<'_>) -> Odds {
    estimate(ctx, false, false, None)
}

/// Judges the fight the bot would start by attacking `target` (a calm neutral mob turns on
/// it; the threats around join in).
pub fn against(ctx: &Ctx<'_>, target: i32) -> Odds {
    estimate(ctx, false, false, Some(target))
}

/// Judges the fight as if the melee mobs were at the bot already (for going back into a
/// fight it got away from: the distance won by running does not make it winnable).
pub fn at_hand(ctx: &Ctx<'_>) -> Odds {
    estimate(ctx, false, true, None)
}

/// Judges the fight as if the melee mobs came one at a time and no shooter saw the bot (a
/// dead end out of sight): only the damage of the one in front while the bot kills it.
pub fn one_at_a_time(ctx: &Ctx<'_>) -> Odds {
    estimate(ctx, true, false, None)
}

fn estimate(ctx: &Ctx<'_>, single_file: bool, here: bool, extra: Option<i32>) -> Odds {
    let w = ctx.world;
    let me = ctx.body.pos;
    let eye = ctx.body.eye();
    let mobs = w.nearby_entities(16.0, |e| {
        // A shooter behind a wall cannot hit the bot (it comes out first, and is judged
        // then): waiting for it in cover would never end.
        let hidden = matches!(tactics::style(e.name()), Style::Ranged)
            && e.dist_sq(me) > 6.25
            && !super::line_clear(w, eye, e.center());
        (is_threat(e, w, ctx.tick) && !hidden)
            || (e.name() == "creeper" && e.dist_sq(me) < 100.0)
            || Some(e.id) == extra
    });
    let mut odds = Odds {
        threats: mobs.len(),
        outrun: true,
        nearest: mobs.first().map(|e| e.id),
        ..Odds::default()
    };
    if mobs.is_empty() {
        return odds;
    }
    let weapon = gear::best_weapon(w).unwrap_or(0);
    // Hits at full cooldown, some of them critical.
    let mut my_dps = tactics::dps(util::attack_damage(weapon), util::attack_interval(weapon));
    if util::attack_interval(weapon) >= tactics::HURT_COOLDOWN {
        // Some hits critical (the hand does not jump for them).
        my_dps *= 1.2;
    }
    let (arm, tough) = armor(w);
    let shield = gear::has_shield(w);
    let scaffold = util::scaffold_count(w, ctx.keep);
    let melee_near = mobs
        .iter()
        .filter(|e| {
            matches!(tactics::style(e.name()), Style::Melee | Style::Enderman)
                && e.dist_sq(me) < 100.0
        })
        .count();
    let sword = weapon != 0 && soulbot_data::ItemId(weapon).info().name.ends_with("_sword");
    if sword && melee_near >= 2 {
        // Sweeps hurt (and knock back) the mobs next to the target too.
        my_dps *= 1.5;
    }
    let climbers = mobs
        .iter()
        .any(|e| matches!(e.name(), "spider" | "cave_spider"));
    let mut foes: Vec<Foe> = Vec::with_capacity(mobs.len());
    for e in mobs.iter().filter(|e| !out_of_reach(e, me)) {
        let style = tactics::style(e.name());
        let dist = e.dist_sq(me).sqrt();
        let melee = matches!(style, Style::Melee | Style::Enderman | Style::Creeper);
        let shooter = matches!(style, Style::Ranged | Style::Rush) && !melee;
        // A shulker sits still: a way is built up to it. A water mob is swum to.
        let walk = reachable(w, me, e)
            || (e.name() == "shulker" && scaffold >= 4)
            || (tactics::aquatic(e.name()) && ctx.body.in_water);
        let shoot = can_shoot(w, e);
        let mut dps = mob_dps(e);
        if style == Style::Creeper {
            // Alone it is hit and backed off from; in a crowd its blast is hard to avoid.
            dps = if melee_near > 1 { 4.0 } else { 1.0 };
        }
        dps *= armor_factor(arm, tough, dps.max(2.0));
        if shield {
            // Raised while a shooter aims and while the weapon recharges.
            dps *= 0.4;
        }
        let health = mob_health(e);
        let kill = if walk {
            health / my_dps + 1.0 + if shooter { dist / 5.0 } else { 0.0 }
        } else if shoot {
            health / 4.0 + 1.0
        } else {
            f64::INFINITY
        };
        odds.melee += usize::from(melee);
        odds.shooters += usize::from(shooter);
        odds.unreachable += usize::from(shooter && !walk && !shoot);
        odds.outrun &= tactics::can_outrun(e.name());
        foes.push(Foe {
            dist,
            dps,
            kill,
            melee,
            arrives: if melee && !here {
                (dist - 2.0).max(0.0) / approach_speed(e)
            } else {
                0.0
            },
        });
    }
    // A pillar keeps walking melee mobs (no spiders) away while it hits down.
    let pillar =
        melee_near >= 3 && scaffold >= 2 && !climbers && odds.shooters == 0 && !holds_ground(w);
    // The nearest first. Melee mobs hit less often than they could: the bot keeps them at
    // the edge of reach between its hits, knockback pushes them back, and they get in each
    // other's way.
    foes.sort_by(|a, b| a.dist.total_cmp(&b.dist));
    let mut elapsed = 0.0;
    let mut damage = 0.0;
    for f in &foes {
        elapsed += f.kill;
        let mut dps = f.dps;
        if f.melee {
            dps *= if pillar { 0.15 } else { 0.4 };
        }
        let exposed = if single_file {
            if f.melee { f.kill } else { 0.0 }
        } else {
            (elapsed - f.arrives).max(0.0)
        };
        damage += if exposed.is_finite() {
            dps * exposed
        } else {
            f64::INFINITY
        };
    }
    let p = &w.player;
    let regen = if p.food >= 18 {
        elapsed.min(120.0) / 4.0
    } else {
        0.0
    };
    let budget = (f64::from(p.health) - RESERVE + regen).max(0.5);
    odds.ratio = if damage.is_finite() {
        damage / budget
    } else {
        f64::INFINITY
    };
    odds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn armour_takes_its_share() {
        assert!((armor_factor(0.0, 0.0, 3.0) - 1.0).abs() < 1e-9);
        // Full iron (15 points) against a zombie hit of 3: 15 - 1.5 = 13.5 → 46 % through.
        assert!((armor_factor(15.0, 0.0, 3.0) - 0.46).abs() < 1e-9);
        assert!(armor_factor(20.0, 8.0, 30.0) > armor_factor(20.0, 8.0, 3.0));
    }
}
