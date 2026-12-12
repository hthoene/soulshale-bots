//! Fighting the ender dragon like a player. The End crystals on the obsidian pillars heal
//! it, so they go first: each is shot with the bow from a place on the ground the arrow's
//! line reaches it from; a crystal in an iron cage is opened first (a pillar of blocks up
//! beside the cage, the bars in the way broken, back down) and then shot through the gap.
//! Then the dragon: arrows while it flies (arrows glance off it while it perches), and the
//! sword at its head while it perches on the exit portal, never in its breath.
//!
//! The dragon's parts are hit like a client hits them: the part the view ray meets (the head
//! takes full damage, the other parts a quarter), with the part boxes placed the way
//! `EnderDragon.aiStep` places them from the dragon's position and yaw.

use soulbot_net::BlockPos;
use soulbot_net::out::Hand;
use soulbot_path::Goal as PathGoal;
use soulbot_world::{BlockView, Entity, World, sight};

use crate::skills::{GoTo, MineBlock, tactics};
use crate::util::{self, Held};
use crate::{Action, Ctx, Goal, Plan, Skill, Status};

/// The island's ground level when the exit portal is not loaded yet.
const GROUND_TOP: i32 = 74;
/// Crystals below this height stand on the exit portal (a respawn), not on a pillar.
const PILLAR_MIN_Y: f64 = 70.0;
/// How far from a crystal the bot looks for a place to shoot it from.
const SPOT_RANGE: [i32; 6] = [18, 26, 34, 44, 56, 68];
/// Directions tried around a crystal.
const SPOT_DIRECTIONS: i32 = 16;
/// Farthest (sideways) a crystal is shot at from wherever the bot stands; farther, it walks
/// to a place nearer first (long shots mostly miss).
const SHOT_FROM_HERE: f64 = 40.0;
/// Shots at one crystal before it is left for later.
const CRYSTAL_SHOTS: u32 = 5;
/// Room kept to the edge of a breath cloud (its radius as the server sends it).
pub const BREATH_MARGIN: f64 = 1.5;
/// The radius of a dragon fireball's cloud when it lands (it grows to 7 blocks).
const FIREBALL_CLOUD: f64 = 3.0;
/// The radius assumed for a cloud whose radius the server has not sent: the largest a
/// fireball's cloud grows to.
const UNKNOWN_CLOUD: f64 = 7.0;
/// `EnderDragonPhase` ids of the sitting phases (flaming, scanning, attacking).
const SITTING: [i32; 3] = [5, 6, 7];
/// `EnderDragonPhase.DYING`: a dragon killed in flight keeps 1 health while it dies.
const DYING: i32 = 9;

/// Whether the bot saw the dragon die: no health left, or in its dying phase.
fn dying(dragon: &Entity) -> bool {
    dragon.health.is_some_and(|h| h <= 0.0) || dragon.phase == Some(DYING)
}
/// The dragon perches within this horizontal distance of the portal's centre.
const PERCH_RADIUS: f64 = 6.0;
/// Ticks a goal waits for the dragon to show up before it gives up.
const NO_DRAGON: u64 = 2400;

fn item(name: &str) -> u16 {
    soulbot_data::item(name).unwrap_or(0)
}

fn has_bow(world: &World) -> bool {
    world.inventory.count(item("bow")) > 0 && world.inventory.count(item("arrow")) > 0
}

/// Whether a block stops an arrow (`ignore_bars`: iron bars that are to be broken first).
fn stops_arrow(world: &World, p: BlockPos, ignore_bars: bool) -> bool {
    world.state(p).is_some_and(|s| {
        !s.collision_shape().is_empty()
            && (!ignore_bars || soulbot_data::block_name(s.block().0) != "iron_bars")
    })
}

/// The blocks a straight line from `from` to `to` passes, in order (quarter-block steps).
fn line_blocks(from: [f64; 3], to: [f64; 3]) -> Vec<BlockPos> {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "short distances"
    )]
    let steps = (len * 4.0).ceil() as u32;
    let mut out: Vec<BlockPos> = Vec::new();
    for i in 1..steps {
        let f = f64::from(i) / f64::from(steps);
        let p = BlockPos::containing(from[0] + d[0] * f, from[1] + d[1] * f, from[2] + d[2] * f);
        if out.last() != Some(&p) {
            out.push(p);
        }
    }
    out
}

/// The highest place to stand in a column (feet block), from `top` down.
fn stand_in_column(world: &World, x: i32, z: i32, top: i32) -> Option<BlockPos> {
    let free = |p: BlockPos| {
        world
            .state(p)
            .is_some_and(|s| s.collision_shape().is_empty() && s.fluid_state().is_empty())
    };
    (world.min_y..top)
        .rev()
        .map(|y| BlockPos::new(x, y, z))
        .find(|&p| {
            world
                .state(p.down())
                .is_some_and(|s| !s.collision_shape().is_empty())
                && free(p)
                && free(p.up())
        })
}

/// The point of a crystal an arrow is aimed at (the middle of its box).
fn crystal_aim(c: &Entity) -> [f64; 3] {
    c.center()
}

/// The pitch (degrees, up positive) a fully drawn arrow needs to rise `dy` over `h` blocks
/// horizontally (Vanilla's arrow: speed 3, drag 0.99, gravity 0.05 a tick), on the flat
/// branch; `None` out of range.
pub fn arrow_pitch(h: f64, dy: f64) -> Option<f64> {
    let height_at = |pitch: f64| arrow_height(h, pitch);
    let (mut lo, mut hi) = (-60.0_f64, 60.0_f64);
    if height_at(hi).is_none_or(|y| y < dy) {
        return None;
    }
    for _ in 0..40 {
        let mid = (lo + hi) / 2.0;
        if height_at(mid).is_some_and(|y| y >= dy) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Some(hi)
}

/// The arc of a fully drawn arrow shot at `pitch`: its points (horizontal distance,
/// height), one a tick, up to `h` blocks away (the last one there); `None` when it falls
/// short (Vanilla's arrow: speed 3, drag 0.99, gravity 0.05 a tick).
fn arrow_arc(h: f64, pitch: f64) -> Option<Vec<(f64, f64)>> {
    let (s, c) = pitch.to_radians().sin_cos();
    let (mut x, mut y, mut vx, mut vy) = (0.0, 0.0, 3.0 * c, 3.0 * s);
    let mut out = Vec::new();
    for _ in 0..200 {
        if vx <= 1e-6 {
            return None;
        }
        if x + vx >= h {
            let f = (h - x) / vx;
            out.push((h, y + vy * f));
            return Some(out);
        }
        x += vx;
        y += vy;
        out.push((x, y));
        vx *= 0.99;
        vy = vy * 0.99 - 0.05;
    }
    None
}

/// The height an arrow shot at `pitch` has `h` blocks away.
fn arrow_height(h: f64, pitch: f64) -> Option<f64> {
    arrow_arc(h, pitch).and_then(|a| a.last().map(|p| p.1))
}

/// The pitch of the high branch: steeper than the one that reaches highest at `h`, the
/// arrow coming down onto `dy` from above (a lob over an edge in the way).
pub fn lob_pitch(h: f64, dy: f64) -> Option<f64> {
    let (top, top_y) = (0..86)
        .filter_map(|p| arrow_height(h, f64::from(p)).map(|y| (f64::from(p), y)))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    if top_y < dy {
        return None;
    }
    let (mut lo, mut hi) = (top, 85.0_f64);
    if arrow_height(h, hi).is_some_and(|y| y >= dy) {
        return None;
    }
    for _ in 0..40 {
        let mid = (lo + hi) / 2.0;
        if arrow_height(h, mid).is_some_and(|y| y >= dy) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(lo)
}

/// The pitch for a shot from `eye` at `target`: flat, or lobbed.
fn shot_pitch(eye: [f64; 3], target: [f64; 3], lob: bool) -> Option<f64> {
    let h = (target[0] - eye[0]).hypot(target[2] - eye[2]);
    let dy = target[1] - eye[1];
    if lob {
        lob_pitch(h, dy)
    } else {
        arrow_pitch(h, dy)
    }
}

/// Where to look to hit `target` from `eye` with a full draw, flat or lobbed (none: out of
/// range).
fn static_aim(eye: [f64; 3], target: [f64; 3], lob: bool) -> Option<[f64; 3]> {
    let h = (target[0] - eye[0]).hypot(target[2] - eye[2]);
    let pitch = shot_pitch(eye, target, lob)?;
    let up = pitch.to_radians().tan() * h;
    Some([target[0], eye[1] + up, target[2]])
}

/// Whether the arc of a shot from `eye` at `target` passes no block that stops an arrow.
fn arc_clear(world: &World, eye: [f64; 3], target: [f64; 3], lob: bool) -> bool {
    let (dx, dz) = (target[0] - eye[0], target[2] - eye[2]);
    let h = dx.hypot(dz);
    if h < 1e-6 {
        return false;
    }
    let (ux, uz) = (dx / h, dz / h);
    let Some(arc) = shot_pitch(eye, target, lob).and_then(|p| arrow_arc(h, p)) else {
        return false;
    };
    let mut from = eye;
    for (x, y) in arc {
        let to = [eye[0] + ux * x, eye[1] + y, eye[2] + uz * x];
        let mut blocks = line_blocks(from, to);
        if x < h {
            blocks.push(BlockPos::containing(to[0], to[1], to[2]));
        }
        if blocks.iter().any(|&p| stops_arrow(world, p, false)) {
            return false;
        }
        from = to;
    }
    true
}

/// The shot that reaches `target` from `eye` past every block: flat first, else lobbed.
fn free_shot(world: &World, eye: [f64; 3], target: [f64; 3]) -> Option<bool> {
    [false, true]
        .into_iter()
        .find(|&lob| arc_clear(world, eye, target, lob))
}

/// The highest feet level shots are taken from: the island's ground (a little above the
/// exit portal), never the top of a pillar, where the dragon's strikes throw a player down.
fn ground_top(world: &World) -> i32 {
    portal_top(world).map_or(GROUND_TOP, |p| p.y + 10)
}

/// Whether an arrow from `eye` reaches the crystal in the bow's range with nothing in its
/// way, and whether it is lobbed.
fn clear_shot(world: &World, eye: [f64; 3], crystal: &Entity) -> Option<bool> {
    let aim = crystal_aim(crystal);
    if (aim[0] - eye[0]).hypot(aim[2] - eye[2]) > SHOT_FROM_HERE {
        return None;
    }
    free_shot(world, eye, aim)
}

/// A place to shoot a crystal from: the feet block, the bars in the way (when they are to
/// be broken first), and whether the arrow is lobbed.
#[derive(Debug, Clone)]
struct Spot {
    feet: BlockPos,
    bars: Vec<BlockPos>,
    lob: bool,
}

/// The nearest place on the ground (to the bot) from which an arrow flies to the crystal
/// unhindered, the bars of a cage aside when `through_bars`.
fn find_spot(ctx: &Ctx<'_>, crystal: &Entity, through_bars: bool) -> Option<Spot> {
    let w = ctx.world;
    let aim = crystal_aim(crystal);
    let me = ctx.body.pos;
    // Not into the dragon's breath.
    let clouds = clouds(w, 200.0);
    let mut best: Option<(f64, Spot)> = None;
    for r in SPOT_RANGE {
        for k in 0..SPOT_DIRECTIONS {
            let a = f64::from(k) * std::f64::consts::TAU / f64::from(SPOT_DIRECTIONS);
            let x = soulbot_net::floor_i32(aim[0] + f64::from(r) * a.cos());
            let z = soulbot_net::floor_i32(aim[2] + f64::from(r) * a.sin());
            let top = soulbot_net::floor_i32(aim[1]).min(ground_top(w));
            let Some(feet) = stand_in_column(w, x, z, top) else {
                continue;
            };
            let breath = clouds.iter().any(|(c, r)| {
                (c[0] - f64::from(x) - 0.5).hypot(c[2] - f64::from(z) - 0.5) < r + 3.0
            });
            if breath {
                continue;
            }
            let eye = [
                f64::from(feet.x) + 0.5,
                f64::from(feet.y) + 1.62,
                f64::from(feet.z) + 0.5,
            ];
            if !through_bars {
                // An arc past every block (lobbed over the pillar's edge when it must).
                if let Some(lob) = free_shot(w, eye, aim) {
                    let d = (eye[0] - me[0]).hypot(eye[2] - me[2]);
                    if best.as_ref().is_none_or(|(b, _)| d < *b) {
                        let bars = Vec::new();
                        best = Some((d, Spot { feet, bars, lob }));
                    }
                }
                continue;
            }
            if static_aim(eye, aim, false).is_none() {
                continue;
            }
            let line = line_blocks(eye, aim);
            if line.iter().any(|&p| stops_arrow(w, p, through_bars)) {
                continue;
            }
            let bars: Vec<BlockPos> = line
                .into_iter()
                .filter(|&p| {
                    w.state(p)
                        .is_some_and(|s| soulbot_data::block_name(s.block().0) == "iron_bars")
                })
                .collect();
            let d = (eye[0] - me[0]).hypot(eye[2] - me[2]);
            if best.as_ref().is_none_or(|(b, _)| d < *b) {
                best = Some((
                    d,
                    Spot {
                        feet,
                        bars,
                        lob: false,
                    },
                ));
            }
        }
        if best.is_some() {
            break;
        }
    }
    best.map(|(_, s)| s)
}

/// The centre of the exit portal (the top of its bedrock column at 0, 0), once loaded.
fn portal_top(world: &World) -> Option<BlockPos> {
    (world.min_y..world.min_y + 384)
        .rev()
        .map(|y| BlockPos::new(0, y, 0))
        .find(|&p| {
            world
                .state(p)
                .is_some_and(|s| soulbot_data::block_name(s.block().0) == "bedrock")
        })
}

/// Whether the dragon sits on the exit portal: in a sitting phase (when the server sent
/// its phase) close above the portal's centre.
fn perched(world: &World, dragon: &Entity) -> bool {
    if dragon.phase.is_some_and(|p| !SITTING.contains(&p)) {
        return false;
    }
    let Some(top) = portal_top(world) else {
        return false;
    };
    let h = dragon.pos[0].hypot(dragon.pos[2]);
    h < PERCH_RADIUS && dragon.pos[1] < f64::from(top.y) + 6.0
}

/// The boxes of the dragon's parts a hit can meet: (part index, min, max). Head, neck and
/// body, placed like `EnderDragon.aiStep` places them while it perches.
pub fn part_boxes(dragon: &Entity) -> [(i32, [f64; 3], [f64; 3]); 3] {
    let yaw = f64::from(dragon.yaw).to_radians();
    let (s, c) = yaw.sin_cos();
    let p = dragon.pos;
    // (index, offset x, y, z, width, height): perched the head sits a block lower.
    let parts = [
        (0, s * 6.5, -1.0, -c * 6.5, 1.0, 1.0),
        (1, s * 5.5, -1.0, -c * 5.5, 3.0, 3.0),
        (2, s * 0.5, 0.0, -c * 0.5, 5.0, 3.0),
    ];
    parts.map(|(i, x, y, z, w, h)| {
        let at = [p[0] + x, p[1] + y, p[2] + z];
        (
            i,
            [at[0] - w / 2.0, at[1], at[2] - w / 2.0],
            [at[0] + w / 2.0, at[1] + h, at[2] + w / 2.0],
        )
    })
}

/// How far sideways a breath cloud or a dragon fireball harms: a cloud's radius as the
/// server sent it, a fireball's cloud as it lands.
fn harm_radius(e: &Entity) -> f64 {
    match e.name() {
        "area_effect_cloud" if e.radius > 0.0 => f64::from(e.radius),
        "area_effect_cloud" => UNKNOWN_CLOUD,
        _ => FIREBALL_CLOUD,
    }
}

/// The breath clouds and dragon fireballs within `range`: where they are, how wide they harm.
fn clouds(world: &World, range: f64) -> Vec<([f64; 3], f64)> {
    world
        .nearby_entities(range, |e| {
            matches!(e.name(), "area_effect_cloud" | "dragon_fireball")
        })
        .iter()
        .map(|e| (e.pos, harm_radius(e)))
        .collect()
}

/// The cloud a body with its feet at `feet` stands in or within `margin` blocks of (a cloud
/// harms what its flat box, half a block high, touches).
fn cloud_at(clouds: &[([f64; 3], f64)], feet: [f64; 3], margin: f64) -> Option<([f64; 3], f64)> {
    clouds
        .iter()
        .find(|(c, r)| {
            let dy = feet[1] - c[1];
            (c[0] - feet[0]).hypot(c[2] - feet[2]) < r + margin && dy > -2.8 && dy < 1.5
        })
        .copied()
}

/// A breath cloud or dragon fireball the bot is in or within `margin` blocks of: where it
/// is and how wide it harms.
pub fn breath_within(ctx: &Ctx<'_>, margin: f64) -> Option<([f64; 3], f64)> {
    cloud_at(
        &clouds(ctx.world, UNKNOWN_CLOUD + margin + 3.0),
        ctx.body.pos,
        margin,
    )
}

/// The goal: kill the ender dragon (`count` times, for a goal that counts kills).
#[derive(Debug)]
pub struct DragonGoal {
    count: u32,
    killed: u32,
    /// Dragons seen dead (each counts once).
    dead: Vec<i32>,
    /// Crystals left for later (no place to shoot from, too many misses), with their shots.
    shots: Vec<(i32, u32)>,
    given_up: Vec<i32>,
    /// The cage being opened: the crystal and the bars still to break.
    cage: Option<(i32, Vec<BlockPos>)>,
    /// The crystal the bot is after: kept until it is gone or left for later, so the way to
    /// one crystal does not turn into a way to another that came nearer on the way.
    crystal: Option<i32>,
    started: u64,
    seen_at: u64,
    /// The dragon's health last written to the log (it is noted as it drops).
    noted_health: f32,
}

impl DragonGoal {
    pub fn new(count: u32) -> Self {
        Self {
            count: count.max(1),
            killed: 0,
            dead: Vec::new(),
            shots: Vec::new(),
            given_up: Vec::new(),
            cage: None,
            crystal: None,
            started: 0,
            seen_at: 0,
            noted_health: f32::MAX,
        }
    }

    fn shots_at(&self, id: i32) -> u32 {
        self.shots.iter().find(|s| s.0 == id).map_or(0, |s| s.1)
    }

    /// The next step against the nearest crystal still standing, if any.
    fn crystals(&mut self, ctx: &mut Ctx<'_>) -> Option<Plan> {
        if !has_bow(ctx.world) {
            return None;
        }
        let given_up = &self.given_up;
        let standing = |e: &Entity| {
            e.name() == "end_crystal" && e.pos[1] > PILLAR_MIN_Y && !given_up.contains(&e.id)
        };
        let kept = self
            .crystal
            .and_then(|id| ctx.world.entities.get(&id))
            .filter(|e| standing(e))
            .cloned();
        let crystal = if let Some(c) = kept {
            c
        } else {
            let c = ctx
                .world
                .nearby_entities(200.0, standing)
                .first()
                .map(|e| (*e).clone())?;
            self.crystal = Some(c.id);
            c
        };
        if let Some((id, bars)) = self.cage.as_mut()
            && *id == crystal.id
        {
            bars.retain(|&b| {
                ctx.world
                    .state(b)
                    .is_some_and(|s| soulbot_data::block_name(s.block().0) == "iron_bars")
            });
            if let Some(&bar) = bars.first() {
                return Some(Self::open_cage(ctx, &crystal, bar));
            }
        }
        if self.shots_at(crystal.id) >= CRYSTAL_SHOTS {
            ctx.out.decide(format!(
                "dragon: {CRYSTAL_SHOTS} arrows missed the crystal at {:.0} {:.0} {:.0}, later",
                crystal.pos[0], crystal.pos[1], crystal.pos[2]
            ));
            self.given_up.push(crystal.id);
            return Some(Plan::Wait);
        }
        // From where it stands, when the arrow's way is free (a player shoots before walking).
        if ctx.body.on_ground
            && ctx.world.feet().y <= ground_top(ctx.world)
            && let Some(lob) = clear_shot(ctx.world, ctx.body.eye(), &crystal)
        {
            return Some(Plan::Skill(Box::new(Shoot::crystal(crystal.id, lob))));
        }
        if let Some(spot) = find_spot(ctx, &crystal, false) {
            return Some(Self::shoot_from(ctx, &crystal, &spot));
        }
        match find_spot(ctx, &crystal, true) {
            Some(spot) if !spot.bars.is_empty() => {
                ctx.out.decide(format!(
                    "dragon: the crystal at {:.0} {:.0} {:.0} is caged, opening {} bars first",
                    crystal.pos[0],
                    crystal.pos[1],
                    crystal.pos[2],
                    spot.bars.len()
                ));
                let bar = spot.bars[0];
                self.cage = Some((crystal.id, spot.bars));
                Some(Self::open_cage(ctx, &crystal, bar))
            }
            _ => {
                ctx.out.decide(format!(
                    "dragon: no place to shoot the crystal at {:.0} {:.0} {:.0} from",
                    crystal.pos[0], crystal.pos[1], crystal.pos[2]
                ));
                self.given_up.push(crystal.id);
                Some(Plan::Wait)
            }
        }
    }

    fn shoot_from(ctx: &mut Ctx<'_>, crystal: &Entity, spot: &Spot) -> Plan {
        let feet = ctx.world.feet();
        let (dx, dz) = (feet.x - spot.feet.x, feet.z - spot.feet.z);
        if dx.abs() <= 1 && dz.abs() <= 1 && (feet.y - spot.feet.y).abs() <= 1 {
            return Plan::Skill(Box::new(Shoot::crystal(crystal.id, spot.lob)));
        }
        Plan::Skill(Box::new(GoTo::new(
            PathGoal::Near(spot.feet, 1.0),
            "to a place to shoot the crystal from",
        )))
    }

    /// Up beside the cage on a pillar of blocks to break `bar`.
    fn open_cage(ctx: &mut Ctx<'_>, crystal: &Entity, bar: BlockPos) -> Plan {
        let eye = ctx.body.eye();
        if util::in_reach(eye, bar, sight::BLOCK_REACH - 0.3) {
            return Plan::Skill(Box::new(MineBlock::new(bar)));
        }
        // The path's reach counts from the block's middle: a margin for where the eyes are.
        Plan::Skill(Box::new(GoTo::new(
            PathGoal::Reach(bar, sight::BLOCK_REACH - 1.0),
            format!("up to the cage of crystal {} at {bar}", crystal.id),
        )))
    }

    /// The dragon itself.
    fn dragon(ctx: &mut Ctx<'_>, dragon: &Entity) -> Plan {
        if perched(ctx.world, dragon) {
            return Plan::Skill(Box::new(HitDragon::new(dragon.id)));
        }
        if has_bow(ctx.world)
            && dragon.dist_sq(ctx.body.pos) < 48.0 * 48.0
            && sight::clear(ctx.world, ctx.body.eye(), dragon.center())
        {
            return Plan::Skill(Box::new(Shoot::dragon(dragon.id)));
        }
        // Wait for it near the portal (it comes down there), out of its way.
        let Some(top) = portal_top(ctx.world) else {
            return Plan::Wait;
        };
        let me = ctx.body.pos;
        let h = me[0].hypot(me[2]);
        if (10.0..24.0).contains(&h) {
            return Plan::Wait;
        }
        let dir = if h > 0.5 {
            (me[0] / h, me[2] / h)
        } else {
            (1.0, 0.0)
        };
        let at = BlockPos::new(
            soulbot_net::floor_i32(dir.0 * 14.0),
            top.y,
            soulbot_net::floor_i32(dir.1 * 14.0),
        );
        Plan::Skill(Box::new(
            GoTo::new(PathGoal::Column(at.x, at.z, 3.0), "near the exit portal").walk_only(),
        ))
    }
}

/// Registers the goal type `dragon`.
pub fn register(r: &mut crate::GoalRegistry) {
    r.register(
        "dragon",
        "In the End: kill the ender dragon like a player: the End crystals on the pillars first (bow from the ground, caged ones opened from a pillar of blocks), arrows while it flies, the sword at its head while it perches on the portal, out of its breath.",
        |_| Ok(Box::new(DragonGoal::new(1))),
    );
}

impl Goal for DragonGoal {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        format!("kill {}/{} ender_dragon", self.killed, self.count)
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        if !ctx.world.dimension.ends_with("the_end") {
            return Plan::Failed("not in the End".to_owned());
        }
        if self.started == 0 {
            self.started = ctx.tick;
        }
        // A kill counts only when the bot saw the dragon die (no health, or its dying phase).
        for e in ctx.world.entities.values() {
            if e.name() == "ender_dragon" && dying(e) && !self.dead.contains(&e.id) {
                self.dead.push(e.id);
                self.killed += 1;
                ctx.out.decide("dragon: it died".to_owned());
            }
        }
        if self.killed >= self.count {
            return Plan::Done;
        }
        if let Some(plan) = self.crystals(ctx) {
            return plan;
        }
        let dragon = ctx
            .world
            .nearby_entities(300.0, |e| e.name() == "ender_dragon" && !dying(e))
            .first()
            .map(|e| (*e).clone());
        match dragon {
            Some(d) => {
                self.seen_at = ctx.tick;
                if let Some(h) = d.health
                    && (h <= self.noted_health - 10.0 || h >= self.noted_health + 10.0)
                {
                    self.noted_health = h;
                    let phase = d
                        .phase
                        .map_or_else(|| "unknown".to_owned(), |p| p.to_string());
                    ctx.out
                        .note(format!("dragon: health {h:.0} (seen now), phase {phase}"));
                }
                Self::dragon(ctx, &d)
            }
            None if ctx.tick > self.started.max(self.seen_at) + NO_DRAGON => {
                Plan::Failed("no ender dragon in sight".to_owned())
            }
            None => Plan::Wait,
        }
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if let Some(id) = skill
            .strip_prefix("shoot crystal ")
            .and_then(|n| n.parse::<i32>().ok())
            && let Status::Failed(_) = status
        {
            match self.shots.iter_mut().find(|s| s.0 == id) {
                Some(s) => s.1 += 1,
                None => self.shots.push((id, 1)),
            }
        }
        if skill.starts_with("up to the cage") && matches!(status, Status::Failed(_)) {
            // No way up there: the crystal waits.
            if let Some((id, _)) = self.cage.take() {
                self.given_up.push(id);
            }
        }
    }

    fn keeps(&self, _data: &soulbot_data::GameData) -> Vec<u16> {
        vec![item("bow"), item("arrow"), item("water_bucket")]
    }
}

/// One arrow at a crystal or the dragon: the bow drawn fully, aimed (ahead of a flying
/// dragon, above a far crystal by the arrow's drop), released. Done when it hit (the crystal
/// gone) or, at the dragon, once shot; fails when the arrow missed the crystal.
#[derive(Debug)]
pub struct Shoot {
    target: i32,
    crystal: bool,
    /// A crystal shot lobbed (the arrow coming down onto it from above).
    lob: bool,
    drawn_at: Option<u64>,
    released_at: Option<u64>,
    last_pos: Option<[f64; 3]>,
    velocity: [f64; 3],
    started: u64,
}

impl Shoot {
    fn crystal(target: i32, lob: bool) -> Self {
        Self {
            target,
            crystal: true,
            lob,
            drawn_at: None,
            released_at: None,
            last_pos: None,
            velocity: [0.0; 3],
            started: 0,
        }
    }

    fn dragon(target: i32) -> Self {
        Self {
            crystal: false,
            ..Self::crystal(target, false)
        }
    }
}

/// Ticks of drawing for a full shot.
const FULL_DRAW: u64 = 21;
/// Ticks an arrow may fly to a crystal (a lob is long in the air).
const ARROW_FLIGHT: u64 = 120;

impl Skill for Shoot {
    fn name(&self) -> String {
        if self.crystal {
            format!("shoot crystal {}", self.target)
        } else {
            format!("shoot dragon {}", self.target)
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if self.started == 0 {
            self.started = ctx.tick;
        }
        let Some(t) = ctx.world.entities.get(&self.target).cloned() else {
            ctx.out.act(Action::ReleaseUse);
            return Status::Done;
        };
        if let Some(at) = self.released_at {
            if !self.crystal {
                return Status::Done;
            }
            if ctx.tick > at + ARROW_FLIGHT {
                return Status::Failed("the arrow missed the crystal".to_owned());
            }
            return Status::Running;
        }
        if ctx.tick > self.started + 200 {
            ctx.out.act(Action::ReleaseUse);
            return Status::Failed("no shot came off".to_owned());
        }
        if !has_bow(ctx.world) {
            return Status::Failed("no bow and arrows".to_owned());
        }
        if let Some(l) = self.last_pos {
            for ((v, p), l) in self.velocity.iter_mut().zip(t.pos).zip(l) {
                *v = *v * 0.5 + (p - l) * 0.5;
            }
        }
        self.last_pos = Some(t.pos);
        let bow = item("bow");
        if self.drawn_at.is_none() && util::hold(ctx, |i| i == bow) != Held::Ready {
            return Status::Running;
        }
        let eye = ctx.body.eye();
        let aim = if self.crystal {
            static_aim(eye, crystal_aim(&t), self.lob)
        } else {
            Some(tactics::bow_aim(eye, t.center(), self.velocity))
        };
        let Some(aim) = aim else {
            return Status::Failed("out of the bow's range".to_owned());
        };
        ctx.out.look_at(ctx.body, aim);
        ctx.out.controls.using_item = true;
        match self.drawn_at {
            None => {
                ctx.out.act(Action::UseItem(Hand::Main));
                self.drawn_at = Some(ctx.tick);
            }
            Some(since) if ctx.tick >= since + FULL_DRAW && ctx.aimed(1.5) => {
                ctx.out.act(Action::ReleaseUse);
                ctx.out.controls.using_item = false;
                self.released_at = Some(ctx.tick);
            }
            _ => {}
        }
        Status::Running
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        if self.drawn_at.is_some() && self.released_at.is_none() {
            ctx.out.act(Action::ReleaseUse);
        }
    }
}

/// Where the perched dragon's head points (a unit vector on the ground).
fn facing(dragon: &Entity) -> (f64, f64) {
    let (s, c) = f64::from(dragon.yaw).to_radians().sin_cos();
    (s, -c)
}

/// Whether a body with its feet at `p` stands where the dragon's wings throw a player
/// (`EnderDragon.knockBack`, also while it sits: the wing boxes grown by 4 sideways and 2
/// up and down, moved 2 down; a push up every tick it stays there). That is up to 6 blocks
/// before and behind its middle and 10.5 to each side; a margin for the player's width.
fn in_wings(dragon: &Entity, p: [f64; 3]) -> bool {
    let (fx, fz) = facing(dragon);
    let (dx, dz) = (p[0] - dragon.pos[0], p[2] - dragon.pos[2]);
    let along = dx * fx + dz * fz;
    let side = dz * fx - dx * fz;
    let dy = p[1] - dragon.pos[1];
    along.abs() < 7.0 && side.abs() < 11.5 && dy > -4.5 && dy < 4.5
}

/// The sword at the perched dragon's head, which takes full damage: from in front of it,
/// out of the reach of its wings (they throw a player up into the air) and out of its
/// breath. While no such place is free (its breath lies before its head) the bot waits out
/// of harm's way. Done once it takes off.
#[derive(Debug)]
pub struct HitDragon {
    dragon: i32,
    walk: Option<GoTo>,
    replan_at: u64,
    last_attack: u64,
    hits: u32,
    /// Where the bot stands to hit (or waits), and whether it hits from there.
    stand: Option<([f64; 3], bool)>,
    noted: bool,
}

/// Farther than this from its place the bot walks a path; nearer it steers itself around
/// the breath and the wings.
const STEER_RANGE: f64 = 14.0;

impl HitDragon {
    fn new(dragon: i32) -> Self {
        Self {
            dragon,
            walk: None,
            replan_at: 0,
            last_attack: 0,
            hits: 0,
            stand: None,
            noted: false,
        }
    }

    fn safe(d: &Entity, clouds: &[([f64; 3], f64)], p: [f64; 3], margin: f64) -> bool {
        !in_wings(d, p) && cloud_at(clouds, p, margin).is_none()
    }

    /// The place nearest to the bot in front of the head to hit it from (`true`), or, with
    /// none free, a safe place to wait at (`false`).
    fn place(ctx: &Ctx<'_>, d: &Entity, head: ([f64; 3], [f64; 3])) -> Option<([f64; 3], bool)> {
        let clouds = clouds(ctx.world, 40.0);
        let me = ctx.body.pos;
        let (min, max) = head;
        let (fx, fz) = facing(d);
        let c = [(min[0] + max[0]) / 2.0, (min[2] + max[2]) / 2.0];
        let top = soulbot_net::floor_i32(max[1]) + 1;
        let near = |a: &[f64; 3]| (a[0] - me[0]).hypot(a[2] - me[2]) + (a[1] - me[1]).abs();
        let mut best: Option<(f64, [f64; 3])> = None;
        for ahead in [0.9, 1.6, 2.3] {
            for side in [-1.4, -0.7, 0.0, 0.7, 1.4] {
                let x = c[0] + fx * ahead - fz * side;
                let z = c[1] + fz * ahead + fx * side;
                let Some(feet) = stand_in_column(
                    ctx.world,
                    soulbot_net::floor_i32(x),
                    soulbot_net::floor_i32(z),
                    top,
                ) else {
                    continue;
                };
                let at = [x, f64::from(feet.y), z];
                let eye = [at[0], at[1] + 1.62, at[2]];
                if tactics::box_distance(eye, min, max) > tactics::REACH - 0.4
                    || !Self::safe(d, &clouds, at, BREATH_MARGIN + 0.5)
                {
                    continue;
                }
                if best.is_none_or(|(b, _)| near(&at) < b) {
                    best = Some((near(&at), at));
                }
            }
        }
        if let Some((_, at)) = best {
            return Some((at, true));
        }
        if Self::safe(d, &clouds, me, BREATH_MARGIN + 1.0) {
            return Some((me, false));
        }
        // Out of the way: a place on a ring around the dragon.
        for k in 0..24 {
            let a = f64::from(k) * std::f64::consts::TAU / 24.0;
            let (x, z) = (d.pos[0] + 14.0 * a.cos(), d.pos[2] + 14.0 * a.sin());
            let Some(feet) = stand_in_column(
                ctx.world,
                soulbot_net::floor_i32(x),
                soulbot_net::floor_i32(z),
                ground_top(ctx.world),
            ) else {
                continue;
            };
            let at = [x, f64::from(feet.y), z];
            if Self::safe(d, &clouds, at, BREATH_MARGIN + 1.0)
                && best.is_none_or(|(b, _)| near(&at) < b)
            {
                best = Some((near(&at), at));
            }
        }
        best.map(|(_, at)| (at, false))
    }

    /// Straight towards `to`, turned aside from breath and wings ahead.
    fn steer(ctx: &mut Ctx<'_>, d: &Entity, to: [f64; 3]) {
        let clouds = clouds(ctx.world, 40.0);
        let me = ctx.body.pos;
        let (dx, dz) = (to[0] - me[0], to[2] - me[2]);
        let len = dx.hypot(dz);
        if len < 0.3 {
            return;
        }
        let base = dz.atan2(dx);
        let ahead = |a: f64| {
            (1..=3).all(|k| {
                let r = f64::from(k).min(len);
                let p = [me[0] + r * a.cos(), me[1], me[2] + r * a.sin()];
                Self::safe(d, &clouds, p, BREATH_MARGIN) || !Self::safe(d, &clouds, me, 0.0)
            })
        };
        let turn = [0.0_f64, 30.0, -30.0, 60.0, -60.0, 90.0, -90.0]
            .into_iter()
            .map(|t| base + t.to_radians())
            .find(|&a| ahead(a))
            .unwrap_or(base);
        let yaw = ctx.out.look.map_or(ctx.body.yaw, |l| l.0);
        let (fwd, strafe) = tactics::keys_towards(yaw, turn.cos(), turn.sin());
        let c = &mut ctx.out.controls;
        c.forward = fwd;
        c.strafe = strafe;
        c.jump = ctx.body.horizontal_collision;
    }
}

impl Skill for HitDragon {
    fn name(&self) -> String {
        format!("hit the perched dragon ({} hits)", self.hits)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        let Some(d) = ctx.world.entities.get(&self.dragon).cloned() else {
            return Status::Done;
        };
        if dying(&d) || !perched(ctx.world, &d) {
            return Status::Done;
        }
        if breath_within(ctx, 0.3).is_some() {
            return Status::Failed("in the dragon's breath".to_owned());
        }
        let parts = part_boxes(&d);
        let (_, min, max) = parts[0];
        // Where to stand: looked at again as the dragon turns and its breath comes and goes.
        if self.stand.is_none() || ctx.tick >= self.replan_at {
            let stand = Self::place(ctx, &d, (min, max));
            if stand.is_none() && !self.noted {
                self.noted = true;
                ctx.out.note(format!(
                    "dragon: no place to hit its head ({:.1} {:.1} {:.1}) from",
                    min[0], min[1], min[2]
                ));
            }
            self.stand = stand;
            self.replan_at = ctx.tick + 10;
        }
        let head = [
            (min[0] + max[0]) / 2.0,
            (min[1] + max[1]) / 2.0,
            (min[2] + max[2]) / 2.0,
        ];
        ctx.out.look_at(ctx.body, head);
        let eye = ctx.body.eye();
        let in_reach = tactics::box_distance(eye, min, max) <= tactics::REACH - 0.2;
        let clouds_now = clouds(ctx.world, 40.0);
        let here_safe = Self::safe(&d, &clouds_now, ctx.body.pos, BREATH_MARGIN);
        let Some((stand, hit)) = self.stand else {
            return Status::Running;
        };
        let me = ctx.body.pos;
        let far = (stand[0] - me[0]).hypot(stand[2] - me[2]);
        if !(hit && in_reach && here_safe) {
            if far > STEER_RANGE {
                let at = BlockPos::containing(stand[0], stand[1], stand[2]);
                if self.walk.is_none() {
                    self.walk = Some(
                        GoTo::new(PathGoal::Near(at, 2.0), "to the perched dragon").walk_only(),
                    );
                }
                if let Some(w) = self.walk.as_mut() {
                    match w.tick(ctx) {
                        Status::Failed(e) => {
                            self.walk = None;
                            return Status::Failed(e);
                        }
                        Status::Done => self.walk = None,
                        Status::Running => {}
                    }
                }
            } else {
                self.walk = None;
                if far > 0.4 || !here_safe {
                    Self::steer(ctx, &d, stand);
                }
            }
            return Status::Running;
        }
        self.walk = None;
        if let Some(w) = crate::skills::best_weapon(ctx.world)
            && util::hold(ctx, |i| i == w) == Held::Pending
        {
            return Status::Running;
        }
        let held = ctx.world.inventory.main_hand().item;
        let ready = ctx.tick >= self.last_attack + util::attack_interval(held);
        if !ready || !ctx.aimed(10.0) {
            return Status::Running;
        }
        // The part the view ray meets first, within reach and before any block.
        let hit = parts
            .iter()
            .filter(|(_, min, max)| tactics::ray_hits_box(eye, head, *min, *max))
            .filter(|(_, min, max)| tactics::box_distance(eye, *min, *max) <= tactics::REACH)
            .min_by(|a, b| {
                tactics::box_distance(eye, a.1, a.2)
                    .total_cmp(&tactics::box_distance(eye, b.1, b.2))
            });
        if let Some((part, min, max)) = hit
            && sight::clear(
                ctx.world,
                eye,
                [
                    (min[0] + max[0]) / 2.0,
                    min[1].max(eye[1].min(max[1])),
                    (min[2] + max[2]) / 2.0,
                ],
            )
        {
            ctx.out.act(Action::Attack(d.id + part + 1));
            self.last_attack = ctx.tick;
            self.hits += 1;
        }
        Status::Running
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lobbed_arrows_come_down_onto_a_high_target() {
        // 30 blocks away, 40 up (a crystal on a tall pillar seen from the ground).
        let flat = arrow_pitch(30.0, 40.0).expect("flat shot");
        let lob = lob_pitch(30.0, 40.0).expect("lobbed shot");
        assert!(lob > flat + 5.0, "{flat} {lob}");
        for p in [flat, lob] {
            let y = arrow_height(30.0, p).expect("reaches");
            assert!((y - 40.0).abs() < 0.05, "{p}: {y}");
        }
        // The lob falls onto the target: its last step goes down.
        let arc = arrow_arc(30.0, lob).expect("arc");
        let n = arc.len();
        assert!(arc[n - 1].1 < arc[n - 2].1);
    }
}
