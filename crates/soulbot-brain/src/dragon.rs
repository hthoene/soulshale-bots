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
/// A breath cloud closer than this is left (a dragon fireball's cloud grows to 7 blocks).
pub const BREATH_ROOM: f64 = 7.5;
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
    let height_at = |pitch: f64| {
        let (s, c) = pitch.to_radians().sin_cos();
        let (mut x, mut y, mut vx, mut vy) = (0.0, 0.0, 3.0 * c, 3.0 * s);
        for _ in 0..200 {
            if x + vx >= h {
                let f = (h - x) / vx;
                return Some(y + vy * f);
            }
            x += vx;
            y += vy;
            vx *= 0.99;
            vy = vy * 0.99 - 0.05;
        }
        None
    };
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

/// Where to look to hit `target` from `eye` with a full draw (none: out of range).
fn static_aim(eye: [f64; 3], target: [f64; 3]) -> Option<[f64; 3]> {
    let (dx, dz) = (target[0] - eye[0], target[2] - eye[2]);
    let h = dx.hypot(dz);
    let pitch = arrow_pitch(h, target[1] - eye[1])?;
    let up = pitch.to_radians().tan() * h;
    Some([target[0], eye[1] + up, target[2]])
}

/// The highest feet level shots are taken from: the island's ground (a little above the
/// exit portal), never the top of a pillar, where the dragon's strikes throw a player down.
fn ground_top(world: &World) -> i32 {
    portal_top(world).map_or(GROUND_TOP, |p| p.y + 10)
}

/// Whether an arrow from `eye` reaches the crystal: in the bow's range and nothing in its way.
fn clear_shot(world: &World, eye: [f64; 3], crystal: &Entity) -> bool {
    let aim = crystal_aim(crystal);
    (aim[0] - eye[0]).hypot(aim[2] - eye[2]) <= SHOT_FROM_HERE
        && static_aim(eye, aim).is_some()
        && !line_blocks(eye, aim)
            .iter()
            .any(|&p| stops_arrow(world, p, false))
}

/// A place to shoot a crystal from: the feet block, and the bars in the way (when they are
/// to be broken first).
#[derive(Debug, Clone)]
struct Spot {
    feet: BlockPos,
    bars: Vec<BlockPos>,
}

/// The nearest place on the ground (to the bot) from which an arrow flies to the crystal
/// unhindered, the bars of a cage aside when `through_bars`.
fn find_spot(ctx: &Ctx<'_>, crystal: &Entity, through_bars: bool) -> Option<Spot> {
    let w = ctx.world;
    let aim = crystal_aim(crystal);
    let me = ctx.body.pos;
    // Not into the dragon's breath.
    let clouds: Vec<[f64; 3]> = w
        .nearby_entities(200.0, |e| e.name() == "area_effect_cloud")
        .iter()
        .map(|e| e.pos)
        .collect();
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
            let breath = clouds.iter().any(|c| {
                (c[0] - f64::from(x) - 0.5).hypot(c[2] - f64::from(z) - 0.5) < BREATH_ROOM + 3.0
            });
            if breath {
                continue;
            }
            let eye = [
                f64::from(feet.x) + 0.5,
                f64::from(feet.y) + 1.62,
                f64::from(feet.z) + 0.5,
            ];
            if static_aim(eye, aim).is_none() {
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
                best = Some((d, Spot { feet, bars }));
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

/// Whether the dragon sits on the exit portal (perched: close above its centre, hardly
/// moving).
fn perched(world: &World, dragon: &Entity) -> bool {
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

/// A breath cloud (an area effect cloud) or a dragon fireball the bot is in or next to.
pub fn breath_near(ctx: &Ctx<'_>) -> Option<[f64; 3]> {
    breath_within(ctx, BREATH_ROOM)
}

/// A breath cloud or dragon fireball within `room` blocks sideways.
pub fn breath_within(ctx: &Ctx<'_>, room: f64) -> Option<[f64; 3]> {
    ctx.world
        .nearby_entities(room + 3.0, |e| {
            matches!(e.name(), "area_effect_cloud" | "dragon_fireball")
        })
        .iter()
        .find(|e| {
            let (dx, dz) = (e.pos[0] - ctx.body.pos[0], e.pos[2] - ctx.body.pos[2]);
            dx.hypot(dz) < room && (e.pos[1] - ctx.body.pos[1]).abs() < 3.0
        })
        .map(|e| e.pos)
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
            && clear_shot(ctx.world, ctx.body.eye(), &crystal)
        {
            return Some(Plan::Skill(Box::new(Shoot::crystal(crystal.id))));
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
            return Plan::Skill(Box::new(Shoot::crystal(crystal.id)));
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
        // A kill counts only when the bot saw the dragon at no health (its death).
        for e in ctx.world.entities.values() {
            if e.name() == "ender_dragon"
                && e.health.is_some_and(|h| h <= 0.0)
                && !self.dead.contains(&e.id)
            {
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
            .nearby_entities(300.0, |e| {
                e.name() == "ender_dragon" && e.health.is_none_or(|h| h > 0.0)
            })
            .first()
            .map(|e| (*e).clone());
        match dragon {
            Some(d) => {
                self.seen_at = ctx.tick;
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
    drawn_at: Option<u64>,
    released_at: Option<u64>,
    last_pos: Option<[f64; 3]>,
    velocity: [f64; 3],
    started: u64,
}

impl Shoot {
    fn crystal(target: i32) -> Self {
        Self {
            target,
            crystal: true,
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
            ..Self::crystal(target)
        }
    }
}

/// Ticks of drawing for a full shot.
const FULL_DRAW: u64 = 21;
/// Ticks an arrow may fly to a crystal.
const ARROW_FLIGHT: u64 = 40;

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
            static_aim(eye, crystal_aim(&t))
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

/// The sword at the perched dragon's head (the part the view ray meets is hit): up to it,
/// a hit at full cooldown, away once it takes off or breathes at the bot.
#[derive(Debug)]
pub struct HitDragon {
    dragon: i32,
    walk: Option<GoTo>,
    replan_at: u64,
    last_attack: u64,
    hits: u32,
}

impl HitDragon {
    fn new(dragon: i32) -> Self {
        Self {
            dragon,
            walk: None,
            replan_at: 0,
            last_attack: 0,
            hits: 0,
        }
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
        if d.health.is_some_and(|h| h <= 0.0) || !perched(ctx.world, &d) {
            return Status::Done;
        }
        if breath_near(ctx).is_some() {
            return Status::Failed("dragon breath".to_owned());
        }
        let eye = ctx.body.eye();
        let parts = part_boxes(&d);
        let (_, hmin, hmax) = parts[0];
        let head = [
            (hmin[0] + hmax[0]) / 2.0,
            (hmin[1] + hmax[1]) / 2.0,
            (hmin[2] + hmax[2]) / 2.0,
        ];
        let reach = tactics::box_distance(eye, hmin, hmax);
        if reach > tactics::REACH - 0.2 {
            if self.walk.is_none() || ctx.tick >= self.replan_at {
                let at = BlockPos::containing(head[0], hmin[1], head[2]);
                self.walk =
                    Some(GoTo::new(PathGoal::Near(at, 2.0), "to the dragon's head").walk_only());
                self.replan_at = ctx.tick + 10;
            }
            if let Some(w) = self.walk.as_mut()
                && let Status::Failed(e) = w.tick(ctx)
            {
                return Status::Failed(e);
            }
            return Status::Running;
        }
        self.walk = None;
        if let Some(w) = crate::skills::best_weapon(ctx.world)
            && util::hold(ctx, |i| i == w) == Held::Pending
        {
            return Status::Running;
        }
        ctx.out.look_at(ctx.body, head);
        let held = ctx.world.inventory.main_hand().item;
        let ready = ctx.tick >= self.last_attack + util::attack_interval(held);
        if !ready || !ctx.aimed(10.0) {
            return Status::Running;
        }
        // The part the view ray meets first, within reach and before any block.
        let to = head;
        let hit = parts
            .iter()
            .filter(|(_, min, max)| tactics::ray_hits_box(eye, to, *min, *max))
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
