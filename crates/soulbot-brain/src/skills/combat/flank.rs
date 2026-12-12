//! Fighting several mobs at once like a good player: the most dangerous one first, every
//! mob kept on one side and out of reach, no step into another mob, the shield towards a
//! shooter that aims, and no look into an enderman's eyes.

use soulbot_world::Entity;

use super::is_threat;
use super::tactics::{self, Style};
use crate::Ctx;

/// How far a mob's hand reaches beyond its hitbox (Vanilla's melee attack box grows by
/// `sqrt(2.04) - 0.6` each side), plus the player's half width.
const MOB_REACH: f64 = 0.828 + 0.3;
/// Room the bot keeps beyond the reach of a mob it is not hitting (it walks up fast).
const MARGIN: f64 = 1.0;

/// A mob that hurts up close.
fn melee_like(e: &Entity) -> bool {
    matches!(
        tactics::style(e.name()),
        Style::Melee | Style::Enderman | Style::Creeper
    )
}

/// The threats around the bot (creepers that do not hiss yet count too).
fn threats<'a>(ctx: &'a Ctx<'_>, radius: f64) -> Vec<&'a Entity> {
    ctx.world.nearby_entities(radius, |e| {
        is_threat(e, ctx.world, ctx.tick)
            || (e.name() == "creeper" && e.health.is_none_or(|h| h > 0.0))
    })
}

/// Centre distance (horizontal) at which a mob can hit the bot.
fn reach_of(e: &Entity) -> f64 {
    e.width() / 2.0 + MOB_REACH
}

fn horizontal(me: [f64; 3], p: [f64; 3]) -> (f64, f64, f64) {
    let (dx, dz) = (p[0] - me[0], p[2] - me[2]);
    let d = (dx * dx + dz * dz).sqrt();
    if d < 1e-6 {
        (0.0, 1.0, d)
    } else {
        (dx / d, dz / d, d)
    }
}

/// Which threat to fight now: lower first. A creeper that comes close before anything
/// else (it blows up the whole fight), then shooters in reach on foot, then the nearest;
/// the most dangerous (most damage for its health) and a hurt mob a little earlier; the
/// current target keeps a small lead so the bot does not turn back and forth.
pub fn priority(ctx: &Ctx<'_>, e: &Entity, current: i32) -> f64 {
    let me = ctx.body.pos;
    let d = e.dist_sq(me).sqrt();
    let reachable = super::assess::reachable(ctx.world, me, e);
    let mut score = d;
    match tactics::style(e.name()) {
        Style::Creeper if d < 8.0 => score -= 4.0,
        Style::Ranged | Style::Rush if reachable && d < 10.0 => score -= 2.0,
        _ => {}
    }
    if !reachable {
        score += 8.0;
    }
    score -= (10.0 * super::assess::danger(e)).clamp(0.0, 4.0);
    if let (Some(h), Some(max)) = (e.health, super::assess::max_health(e))
        && max > 0.0
    {
        score -= 1.5 * (1.0 - f64::from(h) / max).clamp(0.0, 1.0);
    }
    if e.id == current {
        score -= 1.5;
    }
    // A guardian charging its beam at the bot holds still: it goes first (within three
    // blocks its beam stops).
    if e.beam_target != 0 && e.beam_target == ctx.world.player.entity_id {
        score -= 6.0;
    }
    score
}

/// The best target among the threats within 16 blocks (a hissing creeper is run from, not
/// fought).
pub fn best_target(ctx: &Ctx<'_>, current: i32) -> Option<i32> {
    threats(ctx, 16.0)
        .into_iter()
        .filter(|e| e.swell <= 0 || e.id == current)
        .filter(|e| e.name() != "creeper" || e.dist_sq(ctx.body.pos) < 64.0)
        .map(|e| (priority(ctx, e, current), e.id))
        .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
        .map(|(_, id)| id)
}

/// Where the feet should go because of the mobs other than the target.
#[derive(Debug, Clone, Copy)]
pub struct Flank {
    /// Away from the crowd (length up to about 1.5): moving this way brings every mob to
    /// one side of the bot.
    pub away: (f64, f64),
    /// Another mob is (nearly) in reach: getting out of its way comes before the target.
    pub pressed: bool,
}

/// The pull away from the other melee mobs near the bot; `None` when there are none.
/// `side` (±1) picks the way round when the bot stands between two mobs.
pub fn flank(ctx: &Ctx<'_>, target: i32, dir: (f64, f64), side: f64) -> Option<Flank> {
    let me = ctx.body.pos;
    let near: Vec<&Entity> = threats(ctx, 7.0)
        .into_iter()
        .filter(|e| e.id != target && melee_like(e) && (e.pos[1] - me[1]).abs() < 2.5)
        .collect();
    if near.is_empty() {
        return None;
    }
    // The target pulls too: the bot backs away from the middle of all of them.
    let (mut sx, mut sz, mut total) = (dir.0, dir.1, 1.0);
    let mut pressed = false;
    for e in &near {
        let (ux, uz, d) = horizontal(me, e.pos);
        let keep = reach_of(e) + MARGIN;
        let w = ((keep + 2.0 - d) / 2.0).clamp(0.15, 1.5);
        pressed |= d < keep;
        sx += ux * w;
        sz += uz * w;
        total += w;
    }
    let len = (sx * sx + sz * sz).sqrt();
    let away = if len < 0.4 * total {
        // Between them: step round to the side, so they end up on one side.
        let s = if side >= 0.0 { 1.0 } else { -1.0 };
        (-dir.1 * s, dir.0 * s)
    } else {
        (-sx / len, -sz / len)
    };
    let strength = (total - 1.0).min(1.5);
    Some(Flank {
        away: (away.0 * strength, away.1 * strength),
        pressed,
    })
}

/// The move `(dx, dz)` without the part that walks into the reach of a mob other than the
/// target.
pub fn steer_clear(ctx: &Ctx<'_>, target: i32, dx: f64, dz: f64) -> (f64, f64) {
    let me = ctx.body.pos;
    let (mut x, mut z) = (dx, dz);
    for e in threats(ctx, 6.0) {
        if e.id == target || !melee_like(e) || (e.pos[1] - me[1]).abs() >= 2.5 {
            continue;
        }
        let (ux, uz, d) = horizontal(me, e.pos);
        if d > reach_of(e) + MARGIN + 1.0 {
            continue;
        }
        let toward = x * ux + z * uz;
        if toward > 0.0 {
            x -= toward * ux;
            z -= toward * uz;
        }
    }
    (x, z)
}

/// A sideways move that puts the melee target between the bot and the nearest shooter
/// (arrows hit the mob in the way); `None` without a shooter or when it is lined up.
pub fn cover(
    ctx: &Ctx<'_>,
    target: i32,
    style: Style,
    dir: (f64, f64),
    reach: f64,
) -> Option<(f64, f64)> {
    if !matches!(style, Style::Melee | Style::Enderman) || reach > 4.0 {
        return None;
    }
    let me = ctx.body.pos;
    let eye = ctx.body.eye();
    let shooter = threats(ctx, 16.0).into_iter().find(|e| {
        e.id != target
            && tactics::style(e.name()) == Style::Ranged
            && super::line_clear(ctx.world, eye, e.center())
    })?;
    let (ux, uz, _) = horizontal(me, shooter.pos);
    let along = ux * dir.0 + uz * dir.1;
    // The shooter's side of the line to the target (left positive).
    let cross = dir.0 * uz - dir.1 * ux;
    if along > 0.97 {
        return None;
    }
    // Step away from the shooter's side: it swings in behind the target.
    let s = if cross > 0.0 { 1.0 } else { -1.0 };
    Some((dir.1 * s * 0.6, -dir.0 * s * 0.6))
}

/// A shooter other than the target that is about to shoot at the bot: its position.
/// Skeletons draw for about a second, pillagers charge and then hold the bolt a moment.
pub fn shot_coming(ctx: &Ctx<'_>, target: i32) -> Option<[f64; 3]> {
    let eye = ctx.body.eye();
    threats(ctx, 20.0)
        .into_iter()
        .filter(|e| e.id != target && tactics::style(e.name()) == Style::Ranged)
        .find(|e| {
            e.using_item
                && ctx.tick.saturating_sub(e.using_since) >= 8
                && super::line_clear(ctx.world, eye, e.center())
        })
        .map(Entity::center)
}

/// Whether looking at `look` from the eyes would meet the eyes of a calm enderman (it
/// turns on whoever stares at it: the view within `0.025 / distance` of its eyes).
pub fn stares_at_enderman(ctx: &Ctx<'_>, look: [f64; 3], target: i32) -> bool {
    let eye = ctx.body.eye();
    let v = [look[0] - eye[0], look[1] - eye[1], look[2] - eye[2]];
    let vl = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if vl < 1e-6 {
        return false;
    }
    ctx.world
        .nearby_entities(64.0, |e| {
            e.name() == "enderman" && e.id != target && !e.aggressive
        })
        .iter()
        .any(|e| {
            let head = [e.pos[0], e.pos[1] + 2.55, e.pos[2]];
            let w = [head[0] - eye[0], head[1] - eye[1], head[2] - eye[2]];
            let d = (w[0] * w[0] + w[1] * w[1] + w[2] * w[2]).sqrt();
            let dot = (v[0] * w[0] + v[1] * w[1] + v[2] * w[2]) / (vl * d.max(1e-6));
            // Twice Vanilla's cone, for the turn of the head between two ticks.
            dot > 1.0 - 0.05 / d.max(1.0)
        })
}
