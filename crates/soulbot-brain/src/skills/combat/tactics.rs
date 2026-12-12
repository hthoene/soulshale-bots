//! Fight decisions that only need numbers: how to fight a mob, which weapon, where to aim
//! the bow, which keys move the bot where.

/// Reach the bot attacks from (Vanilla's entity interaction range is 3.0, eyes to hitbox).
pub const REACH: f64 = 2.9;
/// A projectile's flight: speed at launch (blocks per tick), gravity per tick.
#[derive(Debug, Clone, Copy)]
pub struct Flight {
    pub speed: f64,
    pub gravity: f64,
}

/// An arrow from a fully drawn bow.
pub const ARROW: Flight = Flight {
    speed: 3.0,
    gravity: 0.05,
};
/// A thrown snowball.
pub const SNOWBALL: Flight = Flight {
    speed: 1.5,
    gravity: 0.03,
};
/// Drag of arrows and thrown items per tick.
const DRAG: f64 = 0.99;

/// How to fight a kind of mob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Hits in melee: keep at the edge of reach, hit at full cooldown, back off in between.
    Melee,
    /// Shoots: close in zig-zagging (shield up while it aims) or shoot back from afar.
    Ranged,
    /// Explodes: hit with knockback from the edge of reach, back off, run while it hisses.
    Creeper,
    /// Neutral and teleports: never look at its face, never shoot it, fight in melee.
    Enderman,
    /// Harmless up close (potions from afar): run straight at it and keep hitting.
    Rush,
}

pub fn style(mob: &str) -> Style {
    match mob {
        "skeleton" | "stray" | "bogged" | "pillager" | "blaze" | "ghast" | "breeze" => {
            Style::Ranged
        }
        "creeper" => Style::Creeper,
        "enderman" => Style::Enderman,
        // Guardians beam only from beyond 3 blocks, shulkers are hit at their shell: both
        // are fought up close.
        "witch" | "evoker" | "illusioner" | "guardian" | "elder_guardian" | "shulker" => {
            Style::Rush
        }
        _ => Style::Melee,
    }
}

/// Mobs that live in the water: fought in it (holding the breath), never waited for at the
/// shore.
pub fn aquatic(mob: &str) -> bool {
    matches!(mob, "guardian" | "elder_guardian")
}

/// Whether running away from the mob works (it is clearly slower than a sprinting player,
/// 5.6 blocks per second, by its `movement_speed` attribute, and does not teleport, climb
/// or fly); from the others the bot keeps fighting even when hurt.
pub fn can_outrun(mob: &str) -> bool {
    // A guardian holds still while it charges its beam and lets go beyond its range.
    if mob == "guardian" {
        return true;
    }
    !matches!(
        mob,
        "enderman" | "spider" | "cave_spider" | "wolf" | "bee" | "vex" | "phantom" | "ravager"
    ) && soulbot_data::entity_type(mob).is_none_or(|t| walk_speed(t) < 5.0)
}

/// How fast a mob of the type walks after a player, in blocks per second (see
/// [`super::assess::approach_speed`]).
fn walk_speed(kind: u16) -> f64 {
    let id = soulbot_data::tables::registry::ATTRIBUTE.id("minecraft:movement_speed");
    let s = soulbot_data::tables::entity::ENTITY_TYPES
        .get(usize::from(kind))
        .and_then(|i| i.attributes.iter().find(|(a, _)| Some(*a) == id))
        .map_or(0.25, |(_, v)| *v);
    44.0 * s * s
}

/// Ticks a mob takes only the part of a new hit above the last one (Vanilla's
/// invulnerable time after a hurt): hitting the same mob faster deals nothing more.
pub const HURT_COOLDOWN: u64 = 10;

/// Damage per second of a weapon at full cooldown: (1 + attack damage) × attack speed, at
/// most one hit per [`HURT_COOLDOWN`] (the bare hand deals 2 per second, not 4).
pub fn dps(damage_bonus: f64, ticks_between: u64) -> f64 {
    #[allow(clippy::cast_precision_loss, reason = "attack intervals are small")]
    let speed = 20.0 / ticks_between.max(HURT_COOLDOWN) as f64;
    (1.0 + damage_bonus) * speed
}

/// The best weapon of `(item, damage bonus, ticks between attacks)`, ties to the lower id;
/// `None` when the bare hand (2 per second) is as good.
pub fn best_weapon(items: &[(u16, f64, u64)]) -> Option<u16> {
    let mut best: Option<(f64, u16)> = None;
    for &(item, dmg, ticks) in items {
        let d = dps(dmg, ticks);
        if best.is_none_or(|(bd, bi)| d > bd + 1e-9 || ((d - bd).abs() <= 1e-9 && item < bi)) {
            best = Some((d, item));
        }
    }
    best.filter(|(d, _)| *d > dps(0.0, 5) + 1e-9)
        .map(|(_, i)| i)
}

/// Where to aim a fully drawn bow from `eye` to hit `target` (centre) moving with
/// `velocity` blocks per tick: ahead by the arrow's flight time, above by its drop.
pub fn bow_aim(eye: [f64; 3], target: [f64; 3], velocity: [f64; 3]) -> [f64; 3] {
    throw_aim(eye, target, velocity, ARROW)
}

/// Where to aim a projectile of `flight` (see [`bow_aim`]).
pub fn throw_aim(eye: [f64; 3], target: [f64; 3], velocity: [f64; 3], flight: Flight) -> [f64; 3] {
    let mut aim = target;
    // Two rounds: the lead changes the distance, which changes the flight time.
    for _ in 0..2 {
        let h = ((aim[0] - eye[0]).powi(2) + (aim[2] - eye[2]).powi(2)).sqrt();
        let t = flight_ticks(h, flight.speed);
        aim = [
            target[0] + velocity[0] * t,
            target[1],
            target[2] + velocity[2] * t,
        ];
    }
    let h = ((aim[0] - eye[0]).powi(2) + (aim[2] - eye[2]).powi(2)).sqrt();
    let t = flight_ticks(h, flight.speed);
    [aim[0], aim[1] + 0.5 * flight.gravity * t * t, aim[2]]
}

/// Ticks a projectile launched at `speed` needs for `h` blocks horizontally (with drag).
fn flight_ticks(h: f64, speed: f64) -> f64 {
    let (mut x, mut v, mut t) = (0.0, speed, 0.0);
    while x < h && t < 100.0 {
        x += v;
        v *= DRAG;
        t += 1.0;
    }
    if t > 0.0 && x > h {
        // Part of the last tick.
        t -= (x - h) / (v / DRAG);
    }
    t
}

/// Movement keys (forward, strafe; each -1, 0 or 1) that move a body looking along `yaw`
/// (degrees) in the world direction `(dx, dz)`, like a player pressing WASD.
pub fn keys_towards(yaw: f32, dx: f64, dz: f64) -> (f32, f32) {
    let len = (dx * dx + dz * dz).sqrt();
    if len < 1e-6 {
        return (0.0, 0.0);
    }
    let (s, c) = f64::from(yaw).to_radians().sin_cos();
    let fwd = (-dx * s + dz * c) / len;
    let left = (dx * c + dz * s) / len;
    let key = |v: f64| {
        if v > 0.38 {
            1.0
        } else if v < -0.38 {
            -1.0
        } else {
            0.0
        }
    };
    (key(fwd), key(left))
}

/// Distance from `eye` to the nearest point of the box `min..max`.
pub fn box_distance(eye: [f64; 3], min: [f64; 3], max: [f64; 3]) -> f64 {
    (0..3)
        .map(|i| {
            let d = if eye[i] < min[i] {
                min[i] - eye[i]
            } else if eye[i] > max[i] {
                eye[i] - max[i]
            } else {
                0.0
            };
            d * d
        })
        .sum::<f64>()
        .sqrt()
}

/// Whether the ray from `eye` towards `to` passes through the box `min..max` (slab test).
pub fn ray_hits_box(eye: [f64; 3], to: [f64; 3], min: [f64; 3], max: [f64; 3]) -> bool {
    let (mut lo, mut hi) = (0.0_f64, f64::MAX);
    for i in 0..3 {
        let d = to[i] - eye[i];
        if d.abs() < 1e-9 {
            if eye[i] < min[i] || eye[i] > max[i] {
                return false;
            }
            continue;
        }
        let (a, b) = ((min[i] - eye[i]) / d, (max[i] - eye[i]) / d);
        lo = lo.max(a.min(b));
        hi = hi.min(a.max(b));
    }
    lo <= hi
}

/// What the bot should do with its feet in melee.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spacing {
    Close,
    Hold,
    BackOff,
}

/// Melee footwork: close in when the hit is ready (or nearly), otherwise stay just outside
/// the mob's reach. `reach` is the distance from the eyes to its hitbox.
pub fn spacing(style: Style, reach: f64, ready_in: u64) -> Spacing {
    match style {
        Style::Rush => Spacing::Close,
        Style::Creeper => {
            // Its fuse starts within 3 blocks (centre to centre): hit from the very edge of
            // reach, never wait inside it.
            if reach < REACH - 0.15 {
                Spacing::BackOff
            } else if ready_in <= 1 {
                Spacing::Close
            } else if reach < REACH + 0.6 {
                Spacing::BackOff
            } else {
                Spacing::Hold
            }
        }
        _ => {
            if ready_in <= 4 {
                if reach > REACH - 0.4 {
                    Spacing::Close
                } else {
                    Spacing::Hold
                }
            } else if reach < 2.4 {
                Spacing::BackOff
            } else if reach > 3.4 {
                Spacing::Close
            } else {
                Spacing::Hold
            }
        }
    }
}

/// Whether to jump now for a critical hit: the hit becomes ready around the top of the
/// jump and the target stays in reach. Not against endermen (too fast to jump in front of).
pub fn jump_for_crit(style: Style, ready_in: u64, reach: f64, on_ground: bool) -> bool {
    matches!(style, Style::Melee | Style::Rush)
        && on_ground
        && (3..=6).contains(&ready_in)
        && reach < REACH - 0.3
}

/// Whether a hit now is a critical hit (falling, not on the ground, not sprinting).
pub fn is_crit(on_ground: bool, vy: f64, fall: f64, sprinting: bool) -> bool {
    !on_ground && vy < 0.0 && fall > 0.0 && !sprinting
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sword_beats_axe_and_hand() {
        // Iron sword: +5 every 13 ticks; iron axe: +8 every 23 ticks.
        assert_eq!(best_weapon(&[(2, 8.0, 23), (1, 5.0, 13)]), Some(1));
        assert_eq!(best_weapon(&[]), None);
        // A stick-like item (no bonus, hand speed) is not better than the hand.
        assert_eq!(best_weapon(&[(3, 0.0, 5)]), None);
    }

    #[test]
    fn bow_leads_and_lifts() {
        let eye = [0.0, 1.62, 0.0];
        let still = bow_aim(eye, [0.0, 1.0, 20.0], [0.0; 3]);
        assert!(still[1] > 1.0 && still[1] < 2.5, "{still:?}");
        assert!(still[0].abs() < 1e-9);
        let moving = bow_aim(eye, [0.0, 1.0, 20.0], [0.2, 0.0, 0.0]);
        assert!(moving[0] > 1.0 && moving[0] < 2.0, "{moving:?}");
    }

    #[test]
    fn keys_follow_the_look() {
        // Yaw 0 looks south (+z).
        assert_eq!(keys_towards(0.0, 0.0, 1.0), (1.0, 0.0));
        assert_eq!(keys_towards(0.0, 0.0, -1.0), (-1.0, 0.0));
        // Left of a south-looking player is east (+x).
        assert_eq!(keys_towards(0.0, 1.0, 0.0), (0.0, 1.0));
        assert_eq!(keys_towards(90.0, -1.0, 0.0), (1.0, 0.0));
        assert_eq!(keys_towards(0.0, 1.0, 1.0), (1.0, 1.0));
    }

    #[test]
    fn creeper_footwork_never_waits_in_reach() {
        assert_eq!(spacing(Style::Creeper, 2.0, 10), Spacing::BackOff);
        assert_eq!(spacing(Style::Creeper, 3.0, 0), Spacing::Close);
        assert_eq!(spacing(Style::Creeper, 4.0, 10), Spacing::Hold);
        assert_eq!(spacing(Style::Melee, 2.0, 10), Spacing::BackOff);
        assert_eq!(spacing(Style::Melee, 4.0, 2), Spacing::Close);
        assert_eq!(spacing(Style::Rush, 1.0, 10), Spacing::Close);
    }

    #[test]
    fn crit_needs_a_fall() {
        assert!(is_crit(false, -0.1, 0.2, false));
        assert!(!is_crit(false, -0.1, 0.2, true));
        assert!(!is_crit(true, 0.0, 0.0, false));
        assert!(jump_for_crit(Style::Melee, 5, 2.0, true));
        assert!(!jump_for_crit(Style::Creeper, 5, 2.0, true));
        assert!(!jump_for_crit(Style::Enderman, 5, 2.0, true));
        assert!(!jump_for_crit(Style::Melee, 5, 2.8, true));
    }

    #[test]
    fn box_distance_is_zero_inside() {
        let d = box_distance([0.0, 1.0, 0.0], [-0.3, 0.0, -0.3], [0.3, 2.0, 0.3]);
        assert!(d.abs() < 1e-9);
        let d = box_distance([0.0, 1.0, 3.3], [-0.3, 0.0, -0.3], [0.3, 2.0, 0.3]);
        assert!((d - 3.0).abs() < 1e-9);
    }
}
