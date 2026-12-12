//! Fighting like a good player, with nothing a normal client could not do: hits at full
//! cooldown from the edge of reach, critical hits from a jump, sprint hits for knockback,
//! sword sweeps in a crowd, the shield while the weapon recharges or a skeleton aims, the
//! bow (leading the target) from afar, a pillar against a crowd, and per-mob tactics
//! (creepers: hit and back off, run while they hiss; endermen: never in the face; witches:
//! rush; drowned: not into the water).

pub mod assess;
mod disengage;
pub(crate) mod flank;
mod gear;
mod retreat;
pub mod tactics;

use soulbot_net::BlockPos;
use soulbot_net::out::Hand;
use soulbot_path::Goal as PathGoal;
use soulbot_world::{BlockView, Entity, World, sight};

pub use disengage::{Disengage, Shelter, WayOut};
pub use flank::stares_at_enderman;
pub use gear::{best_weapon, equip, wants_equip};
pub use retreat::Retreat;
use tactics::{REACH, Spacing, Style};

use super::movement::GoTo;
use crate::util::{self, Held};
use crate::{Action, Ctx, Skill, Status};

/// Humanlike reaction after a ready attack, in ticks (recordings of players: a sword
/// hit follows the previous one after 14 ticks in the median, cooldown 12.5).
const REACTION: [u64; 8] = [0, 1, 1, 1, 2, 2, 3, 5];
/// A humanlike bot hits when its head points this close (degrees) to the target.
const AIM_ATTACK_DEGREES: f32 = 20.0;

/// Neutral mobs that fight once angry (their aggressive flag is set).
const NEUTRAL: &[&str] = &[
    "enderman",
    "zombified_piglin",
    "piglin",
    "piglin_brute",
    "spider",
    "cave_spider",
    "wolf",
    "polar_bear",
    "iron_golem",
    "bee",
    "llama",
    "trader_llama",
    "panda",
    "goat",
];

/// Monsters that attack on sight (creepers are handled on their own).
fn hostile_on_sight(e: &Entity) -> bool {
    e.is_hostile()
        && !matches!(
            e.name(),
            "enderman"
                | "piglin"
                | "zombified_piglin"
                | "creeper"
                | "ghast"
                | "spider"
                | "cave_spider"
                | "ender_dragon"
        )
}

/// Whether the bot wears a golden armour piece (piglins leave such a player alone).
pub fn wears_gold(world: &World) -> bool {
    use soulbot_world::slot;
    (slot::ARMOR..slot::ARMOR + 4).any(|s| {
        let n = soulbot_data::item_name(world.inventory.get(s).item);
        n.starts_with("golden_") && !n.ends_with("apple") && !n.ends_with("carrot")
    })
}

/// A neutral mob that is calm towards the bot and must stay so: a piglin while the bot wears
/// gold (its aggressive flag may be set for a hoglin it hunts), unless it hurt the bot.
pub fn keep_calm(e: &Entity, world: &World, tick: u64) -> bool {
    let hurt_by = world
        .player
        .attacker
        .is_some_and(|(id, t)| id == e.id && tick <= t + 200);
    !hurt_by
        && ((e.name() == "piglin" && wears_gold(world))
            || (NEUTRAL.contains(&e.name()) && !e.aggressive && !hostile_on_sight(e)))
}

/// A monster, or a neutral mob that fights back once attacked.
pub fn fights_back(e: &Entity) -> bool {
    e.is_hostile() || NEUTRAL.contains(&e.name())
}

/// A mob the bot should defend itself against: a monster that attacks on sight, a neutral
/// mob that is angry, or whatever hurt the bot in the last ten seconds.
pub fn is_threat(e: &Entity, world: &World, tick: u64) -> bool {
    // The ender dragon is no fight for a sword swung at its middle (only its parts can be
    // hit): the dragon goal meets it, everything else keeps out of its way.
    if e.is_player()
        || !e.is_living()
        || e.health.is_some_and(|h| h <= 0.0)
        || e.name() == "ender_dragon"
    {
        return false;
    }
    let spider_night = matches!(e.name(), "spider" | "cave_spider") && world.is_night();
    // A piglin's aggressive flag is set for a hoglin it hunts as well: with gold on, only one
    // that hurt the bot is its enemy.
    let calm_piglin = e.name() == "piglin" && wears_gold(world);
    hostile_on_sight(e)
        || spider_night
        || (e.aggressive && NEUTRAL.contains(&e.name()) && !calm_piglin)
        || world
            .player
            .attacker
            .is_some_and(|(id, t)| id == e.id && tick <= t + 200)
}

/// What the bot is doing with the use key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Using {
    Nothing,
    Shield,
    /// Drawing the bow since the tick.
    Bow(u64),
}

/// The target as seen this tick.
#[derive(Debug, Clone, Copy)]
struct Seen {
    style: Style,
    /// Where to look (an enderman's legs, never its face).
    look: [f64; 3],
    /// Eyes to hitbox.
    reach: f64,
    /// Horizontal distance and unit direction to the target.
    dist: f64,
    dir: (f64, f64),
    /// Nothing solid between the eyes and the target.
    clear: bool,
    /// `look` hits the target within the entity interaction range before any block (a
    /// client's attack would reach it).
    hittable: bool,
    in_water: bool,
    /// The target draws a bow or charges a crossbow, for this many ticks.
    aiming: Option<u64>,
    swelling: bool,
    /// It holds an axe: its hits disable a raised shield.
    axe: bool,
    /// The bot can walk up to it (it does not fly out of reach).
    reachable: bool,
}

/// Fights one entity (a defensive fight also turns to other threats that come closer).
#[derive(Debug)]
pub struct Fight {
    target: i32,
    defend: bool,
    started: u64,
    last_attack: u64,
    held: u16,
    switched: u64,
    using: Using,
    released: u64,
    walk: Option<GoTo>,
    replan_at: u64,
    strafe: f32,
    strafe_until: u64,
    gear_until: u64,
    shield_until: u64,
    hits: u32,
    last_pos: Option<[f64; 3]>,
    velocity: [f64; 3],
    pillar: Option<GoTo>,
    perch: Option<BlockPos>,
    pillar_rest: u64,
    pillar_since: u64,
    pillar_health: f32,
    pillar_height: i32,
    /// The fight odds on the ground (judged every few ticks) and when.
    ground_odds: f64,
    odds_at: u64,
    calm: u32,
    evade: Option<Retreat>,
    leave_until: u64,
    /// Humanlike: the tick the click follows a ready attack (reaction time).
    react_at: Option<u64>,
    aim_wait: u32,
    /// Holds its spot (a dead end): hits what comes into reach, never steps out.
    hold: bool,
    /// A hunt: the closest the bot got to the target, and when it last got closer or could
    /// hit it.
    closest: f64,
    closer_at: u64,
    /// Fighting a water mob in the water: the breath is held, the body swims to its height.
    under_water: bool,
    /// Under water and short of air: up until the lungs are full again.
    refilling: bool,
}

impl Fight {
    /// Fights `target` until it is dead (hunting, the `kill` goal).
    pub fn new(target: i32) -> Self {
        Self {
            target,
            defend: false,
            started: 0,
            last_attack: 0,
            held: 0,
            switched: 0,
            using: Using::Nothing,
            released: 0,
            walk: None,
            replan_at: 0,
            strafe: 1.0,
            strafe_until: 0,
            gear_until: 0,
            shield_until: 0,
            hits: 0,
            last_pos: None,
            velocity: [0.0; 3],
            pillar: None,
            perch: None,
            pillar_rest: 0,
            pillar_since: 0,
            pillar_health: 0.0,
            pillar_height: 2,
            ground_odds: 0.0,
            odds_at: 0,
            calm: 0,
            evade: None,
            leave_until: 0,
            react_at: None,
            aim_wait: 0,
            hold: false,
            closest: f64::MAX,
            closer_at: 0,
            under_water: false,
            refilling: false,
        }
    }

    /// Stays where it stands and hits whatever comes into reach.
    #[must_use]
    pub fn hold(mut self) -> Self {
        self.hold = true;
        self
    }

    /// Fights back against `target` and the threats around it (the fight reflex).
    pub fn defend(target: i32) -> Self {
        Self {
            defend: true,
            ..Self::new(target)
        }
    }

    fn release(&mut self, ctx: &mut Ctx<'_>) {
        if self.using != Using::Nothing {
            ctx.out.act(Action::ReleaseUse);
            self.using = Using::Nothing;
            self.released = ctx.tick;
        }
    }

    fn see(&mut self, ctx: &Ctx<'_>, t: &Entity) -> Seen {
        let eye = ctx.body.eye();
        let (hw, h) = (t.width() / 2.0, t.height());
        let min = [t.pos[0] - hw, t.pos[1], t.pos[2] - hw];
        let max = [t.pos[0] + hw, t.pos[1] + h, t.pos[2] + hw];
        let center = t.center();
        let (dx, dz) = (t.pos[0] - ctx.body.pos[0], t.pos[2] - ctx.body.pos[2]);
        let dist = (dx * dx + dz * dz).sqrt();
        let dir = if dist > 1e-6 {
            (dx / dist, dz / dist)
        } else {
            (0.0, 1.0)
        };
        if let Some(l) = self.last_pos {
            for ((v, p), l) in self.velocity.iter_mut().zip(t.pos).zip(l) {
                *v = *v * 0.5 + (p - l) * 0.5;
            }
        }
        self.last_pos = Some(t.pos);
        let style = tactics::style(t.name());
        let look = if style == Style::Enderman {
            [t.pos[0], t.pos[1] + 0.3, t.pos[2]]
        } else {
            center
        };
        // Blocks hide the target from the pick: aim at a part of it in view.
        let hit = if style == Style::Enderman {
            let (yaw, pitch) = soulbot_physics::look_angles(eye, look);
            sight::picks_box(ctx.world, eye, yaw, pitch, min, max, sight::ENTITY_REACH)
                .then_some(look)
        } else {
            sight::aim_box(ctx.world, eye, min, max, sight::ENTITY_REACH)
        };
        let feet = BlockPos::containing(t.pos[0], t.pos[1] + 0.1, t.pos[2]);
        Seen {
            style,
            look: hit.unwrap_or(look),
            hittable: hit.is_some(),
            reach: tactics::box_distance(eye, min, max),
            dist,
            dir,
            clear: line_clear(ctx.world, eye, center),
            in_water: ctx
                .world
                .state(feet)
                .is_some_and(|s| !s.fluid_state().is_empty()),
            aiming: t.using_item.then(|| ctx.tick.saturating_sub(t.using_since)),
            swelling: style == Style::Creeper && t.swell > 0,
            axe: t.hands[0].is_some_and(|i| soulbot_data::ItemId(i).info().name.ends_with("_axe")),
            reachable: assess::reachable(ctx.world, ctx.body.pos, t),
        }
    }

    /// A defensive fight turns to the threat that matters most now: a creeper coming
    /// close, a shooter in reach, else the nearest (see [`flank::priority`]).
    fn retarget(&mut self, ctx: &Ctx<'_>, current: Option<&Entity>) {
        let first = self.started == ctx.tick;
        if !self.defend || !(first || current.is_none() || ctx.tick.is_multiple_of(5)) {
            return;
        }
        if let Some(id) = flank::best_target(ctx, self.target)
            && id != self.target
        {
            self.target = id;
            self.last_pos = None;
            self.velocity = [0.0; 3];
            self.walk = None;
        }
    }
}

/// Whether the bot stands on a pillar at least two blocks above the ground around it.
fn on_pillar(ctx: &Ctx<'_>) -> bool {
    let solid = |p: BlockPos| {
        ctx.world
            .state(p)
            .is_some_and(|s| !s.collision_shape().is_empty())
    };
    let below = ctx.world.feet().offset(0, -1, 0);
    ctx.body.on_ground
        && solid(below)
        && [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .all(|&(x, z)| !solid(below.offset(x, 0, z)) && !solid(below.offset(x, -1, z)))
}

/// How high a pillar lifts the bot out of reach of the melee threats around (a mob's attack
/// box grows only sideways, so it hits a player whose feet are below the top of its
/// hitbox): 2 blocks against zombies, 3 against wither skeletons. `None` when a pillar does
/// not help: a mob climbs (spiders), teleports or is too tall.
fn pillar_height(ctx: &Ctx<'_>) -> Option<i32> {
    let me = ctx.body.pos;
    let mut top = 0.0_f64;
    for e in ctx
        .world
        .nearby_entities(16.0, |e| is_threat(e, ctx.world, ctx.tick))
    {
        if matches!(e.name(), "spider" | "cave_spider")
            || tactics::style(e.name()) == Style::Enderman
        {
            return None;
        }
        if tactics::style(e.name()) == Style::Melee && (e.pos[1] - me[1]).abs() < 2.5 {
            top = top.max(e.height());
        }
    }
    #[allow(clippy::cast_possible_truncation, reason = "mob heights are small")]
    let h = top.floor() as i32 + 1;
    (top > 0.0 && h <= 3).then_some(h)
}

/// Whether nothing solid is between `from` and `to` (half-block steps).
pub fn line_clear(world: &World, from: [f64; 3], to: [f64; 3]) -> bool {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "short distances"
    )]
    let steps = (len * 2.0).ceil() as u32;
    (1..steps).all(|i| {
        let f = f64::from(i) / f64::from(steps);
        let p = BlockPos::containing(from[0] + d[0] * f, from[1] + d[1] * f, from[2] + d[2] * f);
        world
            .state(p)
            .is_none_or(|s| s.collision_shape().is_empty())
    })
}

/// Ticks a hunt may go on without getting closer to its target or in reach of it.
const HUNT_STALL_TICKS: u64 = 300;

impl Skill for Fight {
    fn name(&self) -> String {
        format!("fight {}", self.target)
    }

    fn target_mob(&self) -> Option<i32> {
        (!self.defend).then_some(self.target)
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if self.started == 0 {
            self.started = ctx.tick;
        }
        let current = ctx.world.entities.get(&self.target);
        self.retarget(ctx, current);
        let Some(target) = ctx.world.entities.get(&self.target) else {
            self.release(ctx);
            return Status::Done;
        };
        if target.health.is_some_and(|h| h <= 0.0) {
            self.release(ctx);
            return Status::Done;
        }
        if ctx.tick > self.started + 1200 {
            self.release(ctx);
            return Status::Failed("fight takes too long".to_owned());
        }
        let main = ctx.world.inventory.main_hand().item;
        if main != self.held {
            // A different item in hand starts the attack cooldown again.
            self.held = main;
            self.switched = ctx.tick;
        }
        let target = target.clone();
        let seen = self.see(ctx, &target);
        self.under_water = ctx.body.in_water && seen.in_water && tactics::aquatic(target.name());
        if !self.defend {
            // Up to a shulker on its wall the way is also upwards.
            let d = if target.name() == "shulker" {
                seen.reach
            } else {
                seen.dist
            };
            if seen.hittable || d + 0.5 < self.closest || self.closer_at == 0 {
                self.closest = self.closest.min(d);
                self.closer_at = ctx.tick;
            } else if ctx.tick > self.closer_at + HUNT_STALL_TICKS {
                // Behind a fence, across water, up a cliff: a player takes another one.
                self.release(ctx);
                return Status::Failed("cannot get to the target".to_owned());
            }
        }
        if seen.swelling && seen.dist < 7.5 && self.perch.is_none() {
            // A hissing creeper: get out of its reach (the creeper reflex does it too).
            self.release(ctx);
            let run = self
                .evade
                .get_or_insert_with(|| Retreat::new(target.id, 8.0));
            if run.tick(ctx) != Status::Running {
                self.evade = None;
            }
            return Status::Running;
        }
        if let Some(mut run) = self.evade.take() {
            run.cancel(ctx);
        }
        if self.deflect(ctx) || self.swat_bullet(ctx) {
            return Status::Running;
        }
        if seen.reach > 4.0 && ctx.tick >= self.gear_until && self.using == Using::Nothing {
            if gear::equip(ctx) {
                self.gear_until = ctx.tick + 2;
                return Status::Running;
            }
            self.gear_until = ctx.tick + 20;
        }
        if !self.hold
            && let Some(s) = self.crowd(ctx, &seen)
        {
            return s;
        }
        if self.bow(ctx, &target, &seen) || self.snowball(ctx, &target, &seen) {
            return Status::Running;
        }
        self.melee(ctx, &target, &seen)
    }

    fn cancel(&mut self, ctx: &mut Ctx<'_>) {
        self.release(ctx);
        if let Some(mut run) = self.evade.take() {
            run.cancel(ctx);
        }
    }

    /// Under water after a water mob: the breath is held (the brain still sends the bot up
    /// on its last breath).
    fn holds_breath(&self) -> bool {
        self.under_water
    }
}

impl Fight {
    /// Against three or more melee mobs, or melee mobs it cannot beat on the ground: pillar
    /// up out of their reach and hit down; step off once they are gone.
    fn crowd(&mut self, ctx: &mut Ctx<'_>, seen: &Seen) -> Option<Status> {
        let me = ctx.body.pos;
        let melee = ctx
            .world
            .nearby_entities(8.0, |e| {
                is_threat(e, ctx.world, ctx.tick)
                    && matches!(tactics::style(e.name()), Style::Melee | Style::Enderman)
                    && (e.pos[1] - me[1]).abs() < 2.5
            })
            .len();
        if ctx.tick < self.leave_until {
            // Stepping off the pillar.
            ctx.out.look_at(ctx.body, seen.look);
            ctx.out.controls.forward = 1.0;
            return Some(Status::Running);
        }
        if self.perch.is_none() && self.pillar.is_none() && on_pillar(ctx) {
            // On a pillar already (this fight was interrupted, or the bot stood there).
            self.perch = Some(ctx.world.feet());
            self.calm = 0;
        }
        if let Some(top) = self.perch {
            let feet = ctx.world.feet();
            if feet != top || !ctx.body.on_ground && ctx.body.velocity[1] < -0.3 {
                self.perch = None;
                self.pillar_rest = ctx.tick + 100;
                return None;
            }
            let below = ctx
                .world
                .nearby_entities(6.0, |e| is_threat(e, ctx.world, ctx.tick))
                .len();
            self.calm = if below == 0 { self.calm + 1 } else { 0 };
            if self.calm > 40 || (melee == 0 && seen.style == Style::Ranged) {
                // Step off towards the target.
                self.perch = None;
                self.pillar_rest = ctx.tick + 200;
                self.leave_until = ctx.tick + 10;
                return Some(Status::Running);
            }
            return None;
        }
        // Only while the crowd is still a step away: pillaring under their hits fails.
        let at_hand = !ctx
            .world
            .nearby_entities(2.5, |e| is_threat(e, ctx.world, ctx.tick))
            .is_empty();
        if self.pillar.is_none() {
            let height = pillar_height(ctx);
            if at_hand
                || ctx.tick < self.pillar_rest
                || !ctx.body.on_ground
                || ctx.body.in_water
                || height
                    .is_none_or(|h| util::scaffold_count(ctx.world, ctx.keep) < h.unsigned_abs())
            {
                return None;
            }
            // Against three or more (armoured behind a shield it holds its ground instead), or
            // against melee mobs it loses to on the ground (a piglin brute, a vindicator).
            let crowd = melee >= 3 && !assess::holds_ground(ctx.world);
            if !crowd && !self.losing_on_ground(ctx) {
                return None;
            }
            self.pillar_since = ctx.tick;
            self.pillar_health = ctx.world.player.health;
            self.pillar_height = height.unwrap_or(2);
        } else if ctx.tick > self.pillar_since + 20 * u64::from(self.pillar_height.unsigned_abs())
            || ctx.world.player.health < self.pillar_health
        {
            // A block takes half a second; knocked about longer, or hit: fight instead.
            self.pillar = None;
            self.pillar_rest = ctx.tick + 300;
            return None;
        }
        self.release(ctx);
        let top = util::standing_block(ctx).offset(0, self.pillar_height, 0);
        let p = self
            .pillar
            .get_or_insert_with(|| GoTo::new(PathGoal::Block(top), "pillar up").no_dig());
        match p.tick(ctx) {
            Status::Running => Some(Status::Running),
            Status::Done => {
                self.pillar = None;
                self.perch = Some(ctx.world.feet());
                self.calm = 0;
                Some(Status::Running)
            }
            Status::Failed(_) => {
                self.pillar = None;
                self.pillar_rest = ctx.tick + 200;
                None
            }
        }
    }

    /// Whether the fight on the ground is lost by the estimate, with no shooter or creeper
    /// about (a pillar is no place to dodge arrows or a blast).
    fn losing_on_ground(&mut self, ctx: &Ctx<'_>) -> bool {
        if ctx.tick >= self.odds_at {
            self.odds_at = ctx.tick + 5;
            let odds = assess::assess(ctx);
            let open = ctx
                .world
                .nearby_entities(16.0, |e| {
                    is_threat(e, ctx.world, ctx.tick) || e.name() == "creeper"
                })
                .iter()
                .any(|e| !matches!(tactics::style(e.name()), Style::Melee));
            self.ground_odds = if open { 0.0 } else { odds.ratio };
        }
        self.ground_odds >= 1.0
    }

    /// A ghast's fireball coming in: hit it back (a hit sends it where the bot looks, so
    /// the bot looks through it at the ghast when it can). True while it does.
    fn deflect(&mut self, ctx: &mut Ctx<'_>) -> bool {
        let eye = ctx.body.eye();
        let me = ctx.body.pos;
        let Some(ball) = ctx
            .world
            .nearby_entities(6.0, |e| {
                // Coming closer (a ball whose motion was never sent counts as coming).
                let (dx, dz) = (me[0] - e.pos[0], me[2] - e.pos[2]);
                e.name() == "fireball" && e.velocity[0] * dx + e.velocity[2] * dz >= 0.0
            })
            .first()
            .map(|e| (*e).clone())
        else {
            return false;
        };
        let (hw, h) = (ball.width() / 2.0, ball.height());
        let min = [ball.pos[0] - hw, ball.pos[1], ball.pos[2] - hw];
        let max = [ball.pos[0] + hw, ball.pos[1] + h, ball.pos[2] + hw];
        let reach = tactics::box_distance(eye, min, max);
        if reach > REACH + 1.5 {
            return false;
        }
        self.release(ctx);
        // Through the ball at the ghast when the ray still meets the ball, else at the ball.
        let ghast = ctx
            .world
            .nearby_entities(64.0, |e| e.name() == "ghast")
            .first()
            .map(|g| g.center());
        let look = ghast
            .filter(|g| tactics::ray_hits_box(eye, *g, min, max))
            .unwrap_or_else(|| ball.center());
        ctx.out.look_at(ctx.body, look);
        if reach <= REACH && ctx.tick > self.released && ctx.aimed(10.0) {
            ctx.out.act(Action::Attack(ball.id));
            self.last_attack = ctx.tick;
        }
        true
    }

    /// A shulker's bullet close by: one hit destroys it (no levitation then). True while the
    /// bot turns to it or hits it.
    fn swat_bullet(&mut self, ctx: &mut Ctx<'_>) -> bool {
        let eye = ctx.body.eye();
        let Some((id, aim)) = ctx
            .world
            .nearby_entities(REACH + 1.5, |e| e.name() == "shulker_bullet")
            .iter()
            .find_map(|e| {
                let (min, max) = util::entity_box(e);
                (tactics::box_distance(eye, min, max) <= REACH)
                    .then(|| Some((e.id, util::entity_aim(ctx, e)?)))
                    .flatten()
            })
        else {
            return false;
        };
        self.release(ctx);
        ctx.out.look_at(ctx.body, aim);
        // Any hit destroys it: no need to wait for the weapon's cooldown, only for the
        // hand (a click every few ticks, like a player).
        if ctx.tick >= self.last_attack + 4 && ctx.tick > self.released && ctx.aimed(10.0) {
            ctx.out.act(Action::Attack(id));
            self.last_attack = ctx.tick;
        }
        true
    }

    /// The bow from a distance; true while it is in use.
    fn bow(&mut self, ctx: &mut Ctx<'_>, target: &Entity, seen: &Seen) -> bool {
        let bow = soulbot_data::item("bow");
        let arrows = soulbot_data::item("arrow").map_or(0, |a| ctx.world.inventory.count(a));
        let min = match seen.style {
            // Out of reach on foot: the bow is the only way.
            _ if !seen.reachable => 3.0,
            Style::Ranged => 12.0,
            Style::Creeper => 5.0,
            Style::Enderman | Style::Rush => f64::MAX,
            // Far enough that it cannot arrive while the bow is drawn (a second).
            Style::Melee => (2.5 + assess::approach_speed(target) * 1.5).max(7.0),
        };
        let drawing = match self.using {
            Using::Bow(since) => Some(since),
            _ => None,
        };
        let usable = bow.is_some_and(|b| ctx.world.inventory.count(b) > 0)
            && arrows > 0
            && seen.clear
            && !seen.in_water
            && self.perch.is_none()
            && !self.hold
            && seen.dist < 40.0;
        let far_enough = seen.dist >= if drawing.is_some() { 3.5 } else { min };
        if !usable || !far_enough {
            if let Some(since) = drawing {
                // Too close now: shoot what is drawn if it is worth it, else put it away.
                if ctx.tick >= since + 8 {
                    ctx.out.look_at(ctx.body, self.aim(ctx, target));
                }
                self.release(ctx);
            }
            return false;
        }
        let Some(bow) = bow else { return false };
        if matches!(self.using, Using::Shield) {
            self.release(ctx);
        }
        if util::hold(ctx, |i| i == bow) != Held::Ready {
            return true;
        }
        let aim = self.aim(ctx, target);
        ctx.out.look_at(ctx.body, aim);
        ctx.out.controls.using_item = true;
        match drawing {
            None if ctx.tick > self.released => {
                ctx.out.act(Action::UseItem(Hand::Main));
                self.using = Using::Bow(ctx.tick);
            }
            Some(since) if ctx.tick >= since + 21 => self.release(ctx),
            _ => {}
        }
        // Side-step while drawing against shooters.
        if seen.style == Style::Ranged {
            self.zigzag(ctx);
            ctx.out.controls.strafe = self.strafe;
        }
        true
    }

    /// Snowballs at a blaze (they hurt only blazes) when there is no bow: a throw every
    /// few ticks, aimed ahead and above like the bow. True while throwing.
    fn snowball(&mut self, ctx: &mut Ctx<'_>, target: &Entity, seen: &Seen) -> bool {
        let Some(ball) = soulbot_data::item("snowball") else {
            return false;
        };
        if target.name() != "blaze"
            || ctx.world.inventory.count(ball) == 0
            || !seen.clear
            || self.hold
            || seen.dist > 20.0
            || (seen.reachable && seen.reach <= REACH + 1.0)
            || self.using != Using::Nothing
        {
            return false;
        }
        if util::hold(ctx, |i| i == ball) != Held::Ready {
            return true;
        }
        let aim = tactics::throw_aim(
            ctx.body.eye(),
            target.center(),
            self.velocity,
            tactics::SNOWBALL,
        );
        ctx.out.look_at(ctx.body, aim);
        if ctx.tick >= self.last_attack + 5 && util::aim_first(ctx, 5.0, &mut self.aim_wait) {
            ctx.out.act(Action::UseItem(Hand::Main));
            self.last_attack = ctx.tick;
        }
        self.zigzag(ctx);
        ctx.out.controls.strafe = self.strafe;
        true
    }

    fn aim(&self, ctx: &Ctx<'_>, target: &Entity) -> [f64; 3] {
        tactics::bow_aim(ctx.body.eye(), target.center(), self.velocity)
    }

    /// Changes the side-step direction now and then (seeded).
    fn zigzag(&mut self, ctx: &mut Ctx<'_>) {
        if ctx.tick >= self.strafe_until {
            self.strafe = if ctx.rng.chance(0.5) { 1.0 } else { -1.0 };
            self.strafe_until = ctx.tick + 8 + ctx.rng.below(10);
        }
    }
}

impl Fight {
    fn melee(&mut self, ctx: &mut Ctx<'_>, target: &Entity, seen: &Seen) -> Status {
        if matches!(self.using, Using::Bow(_)) {
            self.release(ctx);
        }
        // While a built way is in charge, its pickaxe and blocks keep the hand; the weapon
        // comes out once the target is in a straight line again.
        if self.walk.is_none()
            && let Some(w) = gear::best_weapon(ctx.world)
            && util::hold(ctx, |i| i == w) == Held::Pending
        {
            return Status::Running;
        }
        let held = ctx.world.inventory.main_hand().item;
        // Faster than the mob's hurt cooldown, a hit does nothing: the hand waits for it too.
        let ready_at = self.last_attack.max(self.switched)
            + util::attack_interval(held).max(tactics::HURT_COOLDOWN);
        let ready_in = ready_at.saturating_sub(ctx.tick);
        let perched = self.perch.is_some() || self.hold;
        // Who to hit: the target, or from a pillar whatever is in reach.
        let (victim, reach, aim) = if perched {
            Self::nearest_in_reach(ctx).unwrap_or((target.id, seen.reach, seen.look))
        } else {
            (target.id, seen.reach, seen.look)
        };
        let mut look = aim;
        if flank::stares_at_enderman(ctx, look, target.id) {
            // An enderman stands behind the target: aim low, never into its eyes.
            look[1] = target.pos[1] + 0.2;
        }
        ctx.out.look_at(ctx.body, look);
        let hittable = victim != target.id || seen.hittable;
        self.shield(ctx, seen, ready_in);
        if !self.path(ctx, seen, perched) {
            return Status::Running;
        }
        let body = ctx.body;
        let crowd = Self::crowded(ctx, target);
        // A ground hit's sweep would hit a calm neutral mob next to the target (a piglin
        // turns the whole group on the bot): only hits from a jump, which never sweep.
        let bystander = Self::bystander(ctx, target);
        // Crits pay off with slow weapons; the hand is better spammed.
        let can_crit = !perched
            && (bystander
                || (!crowd && seen.style != Style::Creeper && util::attack_interval(held) >= 10));
        // A closed shulker's shell takes nearly nothing: the hit waits until it opens.
        let shell_closed = victim == target.id && target.name() == "shulker" && target.peek == 0;
        if ready_in == 0
            && reach <= REACH
            && self.using == Using::Nothing
            && ctx.tick > self.released
            && hittable
            && !shell_closed
        {
            // Wait for the fall of a jump for a critical hit, unless the target gets away.
            let airborne = !body.on_ground && !body.in_water;
            let crit = tactics::is_crit(
                body.on_ground,
                body.velocity[1],
                body.fall_distance,
                body.sprinting,
            );
            let wait_crit = (can_crit && airborne && !crit && reach < REACH - 0.2)
                || (bystander && !airborne && Self::sweeps(ctx));
            // Players click a moment after the cooldown is over, once the crosshair is on.
            let reacting = ctx.head.is_some() && {
                let at = *self.react_at.get_or_insert_with(|| {
                    ctx.tick + REACTION[usize::try_from(ctx.rng.below(8)).unwrap_or(0)]
                });
                ctx.tick < at
            };
            if !wait_crit
                && !reacting
                && util::aim_first(ctx, AIM_ATTACK_DEGREES, &mut self.aim_wait)
            {
                self.react_at = None;
                ctx.out.act(Action::Attack(victim));
                self.last_attack = ctx.tick;
                self.hits += 1;
            }
        }
        self.footwork(ctx, seen, ready_in, perched, can_crit);
        Status::Running
    }

    /// The nearest threat in reach and in view, its distance and where to aim (from a
    /// pillar).
    fn nearest_in_reach(ctx: &Ctx<'_>) -> Option<(i32, f64, [f64; 3])> {
        let eye = ctx.body.eye();
        ctx.world
            .nearby_entities(6.0, |e| is_threat(e, ctx.world, ctx.tick))
            .iter()
            .filter_map(|e| {
                let (min, max) = util::entity_box(e);
                let d = tactics::box_distance(eye, min, max);
                if d > REACH {
                    return None;
                }
                Some((e.id, d, util::entity_aim(ctx, e)?))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)))
    }

    /// A calm neutral mob within a sweep's reach of the target (see [`keep_calm`]).
    fn bystander(ctx: &Ctx<'_>, target: &Entity) -> bool {
        ctx.world.entities.values().any(|e| {
            e.id != target.id
                && e.is_living()
                && !e.is_player()
                && e.dist_sq(target.pos) < 4.0
                && keep_calm(e, ctx.world, ctx.tick)
        })
    }

    /// Whether a hit with the held item from the ground would sweep (a sword).
    fn sweeps(ctx: &Ctx<'_>) -> bool {
        soulbot_data::ItemId(ctx.world.inventory.main_hand().item)
            .info()
            .name
            .ends_with("_sword")
    }

    /// Two or more other mobs near the target: ground hits, so the sword sweeps.
    fn crowded(ctx: &Ctx<'_>, target: &Entity) -> bool {
        let sword = soulbot_data::ItemId(ctx.world.inventory.main_hand().item)
            .info()
            .name
            .ends_with("_sword");
        sword
            && ctx
                .world
                .entities
                .values()
                .filter(|e| e.id != target.id && e.is_living() && !e.is_player())
                .filter(|e| e.dist_sq(target.pos) < 4.0)
                .count()
                >= 2
    }

    /// The shield: up while the weapon recharges and the mob is close, or while a shooter
    /// aims; down a tick before the next hit (a client cannot attack while using an item).
    fn shield(&mut self, ctx: &mut Ctx<'_>, seen: &Seen, ready_in: u64) {
        if !gear::has_shield(ctx.world) {
            return;
        }
        let shot_coming = seen.style == Style::Ranged
            && seen.reach > REACH
            && seen.aiming.is_some_and(|t| t >= 8);
        if shot_coming {
            self.shield_until = ctx.tick + 6;
        }
        // Another shooter aims while the target is not about to be hit: turn the shield to
        // it (a shield only blocks what comes from the front).
        if ready_in > 3
            && let Some(from) = flank::shot_coming(ctx, self.target)
        {
            let me = ctx.body.pos;
            let (fx, fz) = (from[0] - me[0], from[2] - me[2]);
            let in_front = fx * seen.dir.0 + fz * seen.dir.1 > 0.0;
            if in_front || seen.reach > REACH + 0.5 {
                if !in_front {
                    ctx.out.look_at(ctx.body, from);
                }
                self.shield_until = ctx.tick + 6;
            }
        }
        // Not against an axe: its hit disables the shield for seconds.
        let melee_danger =
            seen.reach < 3.6 && ready_in > 2 && seen.style != Style::Creeper && !seen.axe;
        let hit_window = ready_in <= 1 && seen.reach <= REACH + 0.3;
        let want = !hit_window && (shot_coming || ctx.tick < self.shield_until || melee_danger);
        match (self.using, want) {
            (Using::Nothing, true) if ctx.tick > self.released => {
                ctx.out.act(Action::UseItem(Hand::Off));
                self.using = Using::Shield;
            }
            (Using::Shield, false) => self.release(ctx),
            _ => {}
        }
        if self.using == Using::Shield {
            ctx.out.controls.using_item = true;
        }
    }

    /// Walks a path when the target cannot be reached in a straight line; false while the
    /// path is in charge of the feet.
    fn path(&mut self, ctx: &mut Ctx<'_>, seen: &Seen, perched: bool) -> bool {
        let dy = ctx
            .world
            .entities
            .get(&self.target)
            .map_or(0.0, |t| t.pos[1] - ctx.body.pos[1]);
        let direct = perched
            || seen.dist < 3.0
            || (self.under_water && seen.clear)
            || (seen.clear
                && dy.abs() < 1.5
                && retreat::safe_step(
                    ctx.world,
                    retreat::ground_pos(ctx.world, ctx.body.pos, ctx.body.on_ground),
                    seen.dir.0,
                    seen.dir.1,
                    !ctx.body.in_water,
                ));
        if direct {
            self.walk = None;
            return true;
        }
        let water_mob = ctx
            .world
            .entities
            .get(&self.target)
            .is_some_and(|t| tactics::aquatic(t.name()));
        if seen.in_water && !ctx.body.in_water && seen.style != Style::Ranged && !water_mob {
            // Do not follow into the water: wait at the shore.
            self.walk = None;
            return true;
        }
        let Some(t) = ctx.world.entities.get(&self.target) else {
            return true;
        };
        let pos = BlockPos::containing(t.pos[0], t.pos[1] + 0.1, t.pos[2]);
        if self.walk.is_none() || ctx.tick >= self.replan_at {
            // A shulker sits still on its wall: a way is built up to it (pillar, bridge).
            let walk = GoTo::new(PathGoal::Near(pos, 2.0), "target");
            self.walk = Some(if t.name() == "shulker" {
                walk
            } else {
                walk.walk_only()
            });
            self.replan_at = ctx.tick + if t.name() == "shulker" { 60 } else { 10 };
        }
        if let Some(w) = self.walk.as_mut()
            && w.tick(ctx) != Status::Running
        {
            self.walk = None;
        }
        false
    }

    /// Where the feet go: in and out of reach with the cooldown, around the target, and a
    /// jump for a critical hit.
    fn footwork(
        &mut self,
        ctx: &mut Ctx<'_>,
        seen: &Seen,
        ready_in: u64,
        perched: bool,
        can_crit: bool,
    ) {
        let c = &mut ctx.out.controls;
        if perched {
            c.sneak = true;
            return;
        }
        // A water mob is kept close: within three blocks a guardian's beam stops, and the
        // water is too slow to dodge it in.
        let spacing = if self.under_water {
            Spacing::Close
        } else {
            tactics::spacing(seen.style, seen.reach, ready_in)
        };
        let (mut dx, mut dz) = match spacing {
            Spacing::Close => seen.dir,
            Spacing::BackOff => (-seen.dir.0, -seen.dir.1),
            Spacing::Hold => (0.0, 0.0),
        };
        let blocking = self.using == Using::Shield;
        let approach_shooter =
            seen.style == Style::Ranged && seen.reach > REACH + 1.0 && !self.under_water;
        if approach_shooter || (spacing != Spacing::Close && seen.style != Style::Rush) {
            self.zigzag(ctx);
            // Circle the target (left-hand side is (dz, -dx) of the direction to it).
            let s = f64::from(self.strafe);
            let side = if approach_shooter { 0.8 } else { 0.6 };
            dx += -seen.dir.1 * s * side;
            dz += seen.dir.0 * s * side;
        }
        if let Some(f) = flank::flank(ctx, self.target, seen.dir, f64::from(self.strafe)) {
            // Other mobs close by: back away from the middle of them all, so they stay on
            // one side; one nearly in reach first of all.
            if f.pressed {
                (dx, dz) = f.away;
            } else {
                dx += f.away.0;
                dz += f.away.1;
            }
        }
        if let Some((cx, cz)) = flank::cover(ctx, self.target, seen.style, seen.dir, seen.reach) {
            // A shooter about: keep the melee target between it and the bot.
            dx += cx;
            dz += cz;
        }
        // Never into the reach of a mob other than the target.
        (dx, dz) = flank::steer_clear(ctx, self.target, dx, dz);
        let dry = !ctx.body.in_water;
        let me = retreat::ground_pos(ctx.world, ctx.body.pos, ctx.body.on_ground);
        let len = (dx * dx + dz * dz).sqrt();
        if len > 1e-6 && !retreat::safe_step(ctx.world, me, dx / len, dz / len, dry) {
            // Blocked or unsafe that way: straight towards or away from the target only.
            let s = (dx * seen.dir.0 + dz * seen.dir.1).signum();
            let (ax, az) = (seen.dir.0 * s, seen.dir.1 * s);
            (dx, dz) = if retreat::safe_step(ctx.world, me, ax, az, dry) {
                flank::steer_clear(ctx, self.target, ax, az)
            } else {
                (0.0, 0.0)
            };
        }
        if seen.in_water
            && !ctx.body.in_water
            && spacing == Spacing::Close
            && seen.style != Style::Ranged
            && seen.style != Style::Rush
        {
            // Never step into the water after it.
            let ahead = BlockPos::containing(me[0] + seen.dir.0, me[1] + 0.1, me[2] + seen.dir.1);
            if ctx
                .world
                .state(ahead)
                .is_some_and(|s| !s.fluid_state().is_empty())
            {
                (dx, dz) = (0.0, 0.0);
            }
        }
        let yaw = ctx.out.look.map_or(ctx.body.yaw, |l| l.0);
        let (fwd, strafe) = tactics::keys_towards(yaw, dx, dz);
        let first_hit = self.hits == 0;
        // A fast item (the hand) neither crits nor hurts much: every hit a sprint hit, whose
        // knockback keeps a melee mob out of its own reach.
        let knock = seen.style == Style::Melee
            && util::attack_interval(ctx.world.inventory.main_hand().item) < tactics::HURT_COOLDOWN;
        let depth = if self.under_water {
            water_above(ctx)
        } else {
            0
        };
        let c = &mut ctx.out.controls;
        c.forward = fwd;
        c.strafe = strafe;
        // Sprint in for knockback (the first hit, creepers, rushing, closing on shooters);
        // a critical hit needs the sprint off.
        let sprint_in = spacing == Spacing::Close
            && (first_hit
                || knock
                || matches!(seen.style, Style::Creeper | Style::Rush)
                || approach_shooter);
        c.sprint = sprint_in && !blocking && fwd > 0.0 && ctx.world.player.food > 6;
        let crit_jump = can_crit
            && !c.sprint
            && !blocking
            && tactics::jump_for_crit(seen.style, ready_in, seen.reach, ctx.body.on_ground);
        c.jump = crit_jump || (ctx.body.horizontal_collision && fwd > 0.0) || ctx.body.in_water;
        if self.under_water {
            // Swim to the mob's height: up with the jump key, down with sneak. Short of
            // air (what the way up takes, about half a second a block, and a reserve), the
            // head stays up until the lungs are full again (diving back at once only hands
            // the fight to the surfacing reflex, back and forth).
            let air = ctx.world.player.air;
            if air < crate::LOW_AIR + 10 * depth + 20 {
                self.refilling = true;
            } else if air >= soulbot_world::MAX_AIR - 10 {
                self.refilling = false;
            }
            let breathe = self.refilling;
            let dy = seen.look[1] - (ctx.body.pos[1] + 0.9);
            c.sprint = false;
            c.jump = breathe || dy > 0.3 || (ctx.body.horizontal_collision && fwd > 0.0);
            c.sneak = !breathe && dy < -0.8;
        }
    }
}

/// Water blocks above the bot's eyes up to the surface (at most 32).
fn water_above(ctx: &Ctx<'_>) -> i32 {
    let eye = ctx.body.eye();
    let head = BlockPos::containing(eye[0], eye[1], eye[2]);
    (0..32)
        .take_while(|&i| {
            ctx.world
                .state(BlockPos::new(head.x, head.y + i, head.z))
                .is_some_and(|s| !s.fluid_state().is_empty())
        })
        .count()
        .try_into()
        .unwrap_or(32)
}
