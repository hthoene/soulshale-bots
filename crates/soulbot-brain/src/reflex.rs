//! Reflexes: urgent behaviour that pre-empts the goal, highest priority first.

use soulbot_path::Goal as PathGoal;
use soulbot_world::{BlockView, Entity};

use std::cell::Cell;
use std::collections::VecDeque;

use soulbot_net::BlockPos;

use crate::skills::assess::{approach_speed, assess, holds_ground};
use crate::skills::{
    CollectDrops, Disengage, Eat, Fight, GoTo, PlaceNearby, Respawn, Retreat, SealWater, Shelter,
    Sleep, WayOut, is_threat, leak, tactics,
};
use crate::{Ctx, Skill, Status};

/// The reflexes, in priority order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Respawn,
    EscapeLava,
    Clutch,
    Seal,
    Surface,
    AvoidCreeper,
    Shelter,
    Flee,
    Retreat,
    Fight,
    Eat,
    Sleep,
    Torch,
    Collect,
}

const KINDS: usize = 14;

impl Kind {
    /// All reflexes in priority order.
    pub const ALL: [Kind; KINDS] = [
        Kind::Respawn,
        Kind::EscapeLava,
        Kind::Clutch,
        Kind::Seal,
        Kind::Surface,
        Kind::AvoidCreeper,
        Kind::Shelter,
        Kind::Flee,
        Kind::Retreat,
        Kind::Fight,
        Kind::Eat,
        Kind::Sleep,
        Kind::Torch,
        Kind::Collect,
    ];

    /// The name used by the API and the command line.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Respawn => "respawn",
            Kind::EscapeLava => "lava",
            Kind::Clutch => "clutch",
            Kind::Seal => "seal",
            Kind::Surface => "air",
            Kind::AvoidCreeper => "creeper",
            Kind::Shelter => "shelter",
            Kind::Flee => "flee",
            Kind::Retreat => "retreat",
            Kind::Fight => "fight",
            Kind::Eat => "eat",
            Kind::Sleep => "sleep",
            Kind::Torch => "torch",
            Kind::Collect => "pickup",
        }
    }

    pub fn from_name(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == name)
    }

    fn bit(self) -> u16 {
        1 << (self as u16)
    }
}

/// Which reflexes are switched on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switches(u16);

impl Default for Switches {
    fn default() -> Self {
        Self::ALL
    }
}

impl Switches {
    pub const ALL: Switches = Switches((1 << KINDS) - 1);
    pub const NONE: Switches = Switches(0);

    pub fn is_on(self, k: Kind) -> bool {
        self.0 & k.bit() != 0
    }

    pub fn set(&mut self, k: Kind, on: bool) {
        if on {
            self.0 |= k.bit();
        } else {
            self.0 &= !k.bit();
        }
    }

    pub fn any(self) -> bool {
        self.0 != 0
    }

    /// Names of the reflexes that are on.
    pub fn names(self) -> Vec<&'static str> {
        Kind::ALL
            .into_iter()
            .filter(|k| self.is_on(*k))
            .map(Kind::name)
            .collect()
    }

    /// Applies a switch spec to `self`:
    /// - `true`/`false`, `"all"`/`"none"`: everything on or off;
    /// - a list of names (array or `"respawn,eat"`): exactly these on;
    /// - `"-fight,-flee"` or `"all,-fight"`: changes (a leading `-` switches off);
    /// - an object `{"fight": false, "eat": true}`: changes.
    pub fn apply(self, spec: &serde_json::Value) -> Result<Switches, String> {
        use serde_json::Value;
        match spec {
            Value::Bool(true) => Ok(Switches::ALL),
            Value::Bool(false) => Ok(Switches::NONE),
            Value::String(s) => self.apply_str(s),
            Value::Array(items) => {
                let mut out = Switches::NONE;
                for i in items {
                    let name = i.as_str().ok_or("reflex names are strings")?;
                    out.set(kind(name)?, true);
                }
                Ok(out)
            }
            Value::Object(map) => {
                let mut out = self;
                for (name, on) in map {
                    let on = on
                        .as_bool()
                        .ok_or_else(|| format!("{name}: expected true or false"))?;
                    if name == "all" {
                        out = if on { Switches::ALL } else { Switches::NONE };
                    } else {
                        out.set(kind(name)?, on);
                    }
                }
                Ok(out)
            }
            _ => Err("reflexes: expected a bool, names or {name: bool}".to_owned()),
        }
    }

    fn apply_str(self, spec: &str) -> Result<Switches, String> {
        let tokens: Vec<&str> = spec
            .split([',', ' '])
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect();
        // A bare name first means "exactly these"; changes only start from the current set.
        let mut out = match tokens.first() {
            Some(t) if !t.starts_with(['-', '+']) && !matches!(*t, "all" | "none") => {
                Switches::NONE
            }
            _ => self,
        };
        for t in tokens {
            match t {
                "all" => out = Switches::ALL,
                "none" => out = Switches::NONE,
                _ => match t.strip_prefix('-') {
                    Some(name) => out.set(kind(name)?, false),
                    None => out.set(kind(t.trim_start_matches('+'))?, true),
                },
            }
        }
        Ok(out)
    }
}

fn kind(name: &str) -> Result<Kind, String> {
    Kind::from_name(name).ok_or_else(|| {
        format!(
            "unknown reflex {name:?} (one of {})",
            Kind::ALL.map(Kind::name).join(", ")
        )
    })
}

/// A reflex that wants to run, with what it needs.
#[derive(Debug)]
pub enum Want {
    Respawn,
    EscapeLava,
    /// A long fall: a water bucket onto the ground below.
    Clutch,
    /// Water pours in here: a block stops it.
    Seal(BlockPos),
    Surface,
    AvoidCreeper(i32),
    Shelter,
    /// Shut in already: close the gaps and wait there.
    Hold,
    Flee(i32),
    /// Out of a harming cloud (dragon's breath) centred here, with its radius.
    LeaveCloud([f64; 3], f64),
    Retreat(i32),
    Fight(i32),
    Eat,
    Sleep,
    Torch(u16),
    Collect,
}

impl Want {
    pub fn kind(&self) -> Kind {
        match self {
            Want::Respawn => Kind::Respawn,
            Want::EscapeLava => Kind::EscapeLava,
            Want::Clutch => Kind::Clutch,
            Want::Seal(_) => Kind::Seal,
            Want::Surface => Kind::Surface,
            Want::AvoidCreeper(_) => Kind::AvoidCreeper,
            Want::Shelter | Want::Hold => Kind::Shelter,
            Want::Flee(_) | Want::LeaveCloud(..) => Kind::Flee,
            Want::Retreat(_) => Kind::Retreat,
            Want::Fight(_) => Kind::Fight,
            Want::Eat => Kind::Eat,
            Want::Sleep => Kind::Sleep,
            Want::Torch(_) => Kind::Torch,
            Want::Collect => Kind::Collect,
        }
    }

    /// Whether this reflex can wait until a started dig is done: everything but danger
    /// (a meal only while health is not low).
    pub fn can_wait(&self, health: f32) -> bool {
        match self {
            Want::Eat => health >= 8.0,
            Want::Sleep | Want::Torch(_) | Want::Collect => true,
            _ => false,
        }
    }

    /// Why the reflex wants to run, for the bot's log.
    pub fn reason(&self, ctx: &Ctx<'_>) -> String {
        let w = ctx.world;
        let mob = |id: &i32| {
            w.entities.get(id).map_or_else(
                || format!("entity {id}"),
                |e| {
                    format!(
                        "{} {:.1} blocks away",
                        e.name(),
                        e.dist_sq(ctx.body.pos).sqrt()
                    )
                },
            )
        };
        let health = w.player.health;
        let feet = w.feet();
        match self {
            Want::Respawn => "dead".to_owned(),
            Want::EscapeLava => format!("in lava at {feet}"),
            Want::Clutch => format!(
                "falling at {feet} (fallen {:.0} blocks), water bucket down",
                ctx.body.fall_distance
            ),
            Want::Seal(p) => format!("water pours in at {feet}, sealing it at {p}"),
            Want::Surface => format!("head under water at {feet}"),
            Want::AvoidCreeper(id) => format!("creeper: {}", mob(id)),
            Want::Shelter => format!("losing a fight (health {health:.0}), digging in"),
            Want::Hold => format!("shut in at {feet} (health {health:.0}): sealing it, waiting"),
            Want::Flee(id) => format!("health {health:.0}, fleeing {}", mob(id)),
            Want::LeaveCloud(c, r) => format!(
                "dragon's breath at {:.0} {:.0} {:.0} ({r:.1} blocks wide), getting out of it",
                c[0], c[1], c[2]
            ),
            Want::Retreat(id) => format!("health {health:.0}, odds bad against {}", mob(id)),
            Want::Fight(id) => format!("threat: {}", mob(id)),
            Want::Eat => format!("food {}, health {health:.0}", w.player.food),
            Want::Sleep => "night and a bed nearby".to_owned(),
            Want::Torch(_) => format!("dark around {feet}"),
            Want::Collect => "drops nearby".to_owned(),
        }
    }

    pub fn into_skill(self) -> Box<dyn Skill> {
        match self {
            Want::Respawn => Box::new(Respawn::default()),
            Want::EscapeLava => Box::new(Escape::default()),
            Want::Clutch => Box::new(crate::skills::Clutch::default()),
            Want::Seal(p) => Box::new(SealWater::new(p)),
            Want::Surface => Box::new(Surface::default()),
            Want::AvoidCreeper(id) => Box::new(Retreat::new(id, 8.0)),
            Want::Shelter => Box::new(Shelter::new()),
            Want::Hold => Box::new(Shelter::hold()),
            Want::Flee(id) => Box::new(Retreat::new(id, 16.0)),
            Want::LeaveCloud(c, r) => Box::new(
                crate::skills::GoTo::new(
                    PathGoal::Away(
                        BlockPos::containing(c[0], c[1], c[2]),
                        r + crate::dragon::BREATH_MARGIN + 3.0,
                    ),
                    "out of the dragon's breath",
                )
                .walk_only(),
            ),
            Want::Retreat(id) => Box::new(Disengage::new(id)),
            Want::Fight(id) => Box::new(Fight::defend(id)),
            Want::Eat => Box::new(Eat::default()),
            Want::Sleep => Box::new(Sleep::default()),
            Want::Torch(item) => Box::new(PlaceNearby::new(item)),
            Want::Collect => Box::new(CollectDrops::around_bot(6.0, 100)),
        }
    }
}

/// Which reflexes may run, and when they were last given up.
#[derive(Debug, Clone, Default)]
pub struct Reflexes {
    pub switches: Switches,
    cooldown_until: [u64; KINDS],
    /// Health every ten ticks over the last five seconds.
    health_log: VecDeque<(u64, f32)>,
    /// The last check whether the bot is shut in: tick, where it stood, the answer.
    shut_in: Cell<(u64, BlockPos, bool)>,
    /// The running step holds its breath under water with air to spare (a dive, a fight with
    /// a water mob): the reflex that swims up waits.
    pub holding_breath: bool,
}

fn index(k: Kind) -> usize {
    k as usize
}

impl Reflexes {
    /// Notes the bot's health (for how fast it drops).
    pub fn observe(&mut self, tick: u64, health: f32) {
        if !tick.is_multiple_of(10) {
            return;
        }
        self.health_log.push_back((tick, health));
        while self
            .health_log
            .front()
            .is_some_and(|&(t, _)| t + 100 < tick)
        {
            self.health_log.pop_front();
        }
    }

    /// Health lost over the last five seconds (healing in between not counted).
    fn health_lost(&self, now: f32) -> f32 {
        self.health_log.iter().map(|&(_, h)| h).fold(now, f32::max) - now
    }

    /// Pauses a reflex (after it failed, or after a one-off run).
    pub fn cool_down(&mut self, kind: Kind, until: u64) {
        if let Some(c) = self.cooldown_until.get_mut(index(kind)) {
            *c = until;
        }
    }

    fn ready(&self, kind: Kind, tick: u64) -> bool {
        self.switches.is_on(kind)
            && self
                .cooldown_until
                .get(index(kind))
                .is_none_or(|&c| tick >= c)
    }

    /// Whether the bot is shut in where it stands: walking alone gets it nowhere (a hole, a
    /// closed cave), so mobs cannot get in and running away is pointless. Checked again when
    /// it moves, and every second.
    fn shut_in(&self, ctx: &Ctx<'_>) -> bool {
        let at = crate::util::standing_block(ctx);
        let (tick, pos, answer) = self.shut_in.get();
        if tick != 0 && pos == at && ctx.tick < tick + 20 {
            return answer;
        }
        let answer = soulbot_path::enclosed(ctx.world, ctx.data, at);
        self.shut_in.set((ctx.tick.max(1), at, answer));
        answer
    }

    /// The most urgent reflex that wants to run (`current` keeps running when still wanted).
    pub fn wanted(&self, ctx: &Ctx<'_>, current: Option<Kind>) -> Option<Want> {
        let w = ctx.world;
        let t = ctx.tick;
        let ok = |k: Kind| self.ready(k, t);
        // A reflex switched off while it runs stops.
        let current = current.filter(|k| self.switches.is_on(*k));
        if w.player.dead {
            return ok(Kind::Respawn).then_some(Want::Respawn);
        }
        if ctx.body.in_lava && ok(Kind::EscapeLava) {
            return Some(Want::EscapeLava);
        }
        if current == Some(Kind::Clutch) {
            // The clutch ends itself (landed, the water scooped up again).
            return Some(Want::Clutch);
        }
        if ok(Kind::Clutch) && crate::skills::clutch_wanted(ctx) {
            return Some(Want::Clutch);
        }
        if current == Some(Kind::Seal) {
            // The seal ends itself (placed, or failed).
            return Some(Want::Seal(ctx.world.feet()));
        }
        if ok(Kind::Seal)
            && t.is_multiple_of(10)
            && let Some(p) = leak(ctx)
        {
            return Some(Want::Seal(p));
        }
        if ctx.body.eyes_in_water && ok(Kind::Surface) && !self.holding_breath {
            return Some(Want::Surface);
        }
        // Once leaving, on until well clear (not back and forth at the edge).
        let margin = crate::dragon::BREATH_MARGIN
            + if current == Some(Kind::Flee) {
                2.0
            } else {
                0.0
            };
        if ok(Kind::Flee)
            && let Some((c, r)) = crate::dragon::breath_within(ctx, margin)
        {
            return Some(Want::LeaveCloud(c, r));
        }
        if let Some(w) = self.combat(ctx, current) {
            return Some(w);
        }
        let eating = current == Some(Kind::Eat);
        // Hurt: eat to keep healing (natural regeneration needs a full food bar).
        let hungry = w.player.food <= 14 || hurt_and_peckish(&w.player) || topping_up(ctx);
        if (eating || hungry) && ok(Kind::Eat) && has_food(ctx) {
            return Some(Want::Eat);
        }
        if current == Some(Kind::Sleep) && w.is_night() {
            return Some(Want::Sleep);
        }
        if ok(Kind::Sleep) && w.is_night() && t.is_multiple_of(100) && bed_nearby(ctx) {
            return Some(Want::Sleep);
        }
        if current == Some(Kind::Torch) {
            return torch_item().map(Want::Torch);
        }
        if ok(Kind::Torch) && t.is_multiple_of(40) && needs_torch(ctx) {
            return torch_item().map(Want::Torch);
        }
        if current == Some(Kind::Collect) {
            return Some(Want::Collect);
        }
        if ok(Kind::Collect) && t.is_multiple_of(20) && w.menu.is_none() && drops_nearby(ctx) {
            return Some(Want::Collect);
        }
        None
    }
}

impl Reflexes {
    /// Creepers, fleeing and fighting. A creeper is fought (hit and back off) when the
    /// fight reflex is on and the bot is healthy, else avoided; a hissing one is always
    /// avoided. A fleeing bot keeps running until it has healed (health 14).
    fn combat(&self, ctx: &Ctx<'_>, current: Option<Kind>) -> Option<Want> {
        let w = ctx.world;
        let t = ctx.tick;
        let ok = |k: Kind| self.ready(k, t);
        let health = w.player.health;
        let can_fight = ok(Kind::Fight);
        let fight_creeper = |e: &Entity| can_fight && health > 10.0 && e.swell <= 0;
        let avoiding = current == Some(Kind::AvoidCreeper);
        let me = ctx.body.pos;
        // Avoided: a hissing creeper (while it is within 8 blocks once running), or any on
        // the same level when the bot will not fight it.
        let avoid = |e: &Entity| {
            let d2 = e.dist_sq(me);
            let level = (e.pos[1] - me[1]).abs() < 1.5;
            (e.swell > 0 && d2 <= if avoiding { 64.0 } else { 25.0 })
                || (!fight_creeper(e) && level && d2 <= 25.0)
        };
        if ok(Kind::AvoidCreeper)
            && let Some(c) = w
                .nearby_entities(8.0, |e| e.name() == "creeper" && avoid(e))
                .first()
        {
            return Some(Want::AvoidCreeper(c.id));
        }
        let fighting = current == Some(Kind::Fight);
        let fleeing = current == Some(Kind::Flee);
        let busy = fighting || fleeing;
        // A shelter or a retreat ends itself (when the danger is gone, or the fight can be
        // won again).
        if current == Some(Kind::Shelter) {
            return Some(Want::Shelter);
        }
        if current == Some(Kind::Retreat) {
            return Some(Want::Retreat(0));
        }
        // The odds are judged every few ticks (finding a way out looks at the ground around).
        let judged = ((ok(Kind::Retreat) || ok(Kind::Shelter) || ok(Kind::Flee))
            && t.is_multiple_of(5)
            && !w.nearby_entities(16.0, |e| is_threat(e, w, t)).is_empty())
        .then(|| {
            let way = if ok(Kind::Retreat) || ok(Kind::Flee) {
                Disengage::way_out(ctx)
            } else {
                None
            };
            (assess(ctx), way)
        });
        // Shut in already while weak or against a fight that is lost: close the gaps and wait
        // there (running in a closed space only fails, and fighting through a gap at low
        // health trades hits the bot cannot afford).
        if let Some((odds, _)) = &judged
            && ok(Kind::Shelter)
            && (health <= 8.0 || odds.ratio >= HOPELESS)
            && self.shut_in(ctx)
        {
            return Some(Want::Hold);
        }
        // Digging in against a fight that is clearly lost, also against mobs still on their
        // way, and only when the hole is closed before a melee mob gets to the bot. It beats
        // running (mobs that keep following catch up at the first wall or obstacle, and more
        // come at night); hiding in cover or a dead end comes first.
        if let Some((odds, way)) = &judged
            && ok(Kind::Shelter)
            && odds.ratio >= HOPELESS
            && *way != Some(WayOut::Hide)
            && Shelter::in_time(ctx)
            && Shelter::possible(ctx)
        {
            return Some(Want::Shelter);
        }
        // Melee mobs are met within 6 blocks, shooters and potion throwers within 16 (they
        // keep their distance). Against melee mobs it would lose to on the ground, with
        // blocks to pillar up, the fight starts at once: the pillar must stand before they
        // arrive.
        let early = judged.as_ref().is_some_and(|(o, _)| o.ratio >= 1.0)
            && crate::util::scaffold_count(w, ctx.keep) >= 2;
        let engage = |e: &Entity| {
            let d2 = e.dist_sq(me);
            let far = matches!(
                tactics::style(e.name()),
                tactics::Style::Ranged | tactics::Style::Rush
            );
            if d2 <= 9.0 {
                return true;
            }
            // A shooter is met from afar only when it can see the bot (one behind a wall
            // cannot shoot it, and turning to it would only break off the work).
            let shooter =
                far && d2 <= 256.0 && crate::skills::line_clear(w, ctx.body.eye(), e.center());
            // Shut in, only what is at the bot is fought: the rest cannot get in.
            !self.shut_in(ctx) && (busy || early || d2 <= 36.0 || shooter)
        };
        // An elder guardian (80 health, a beam through the water from 16 blocks, mining
        // fatigue) is no fight with a sword: out of its sight and range, the way a player
        // without potions leaves it alone and takes the small guardians.
        if ok(Kind::Flee)
            && let Some(elder) = w
                .nearby_entities(ELDER_RANGE, |e| {
                    e.name() == "elder_guardian"
                        && e.health.is_none_or(|h| h > 0.0)
                        && crate::skills::line_clear(w, ctx.body.eye(), e.center())
                })
                .first()
        {
            return Some(Want::Flee(elder.id));
        }
        let (id, outrun) = w
            .nearby_entities(16.0, |e| {
                (is_threat(e, w, t) || (e.name() == "creeper" && fight_creeper(e)))
                    && e.name() != "elder_guardian"
                    && engage(e)
            })
            .first()
            .map(|e| (e.id, tactics::can_outrun(e.name())))?;
        if let Some((odds, way)) = &judged {
            // Hysteresis: a running fight goes on a little longer than one starts.
            let limit = if fighting { 1.3 } else { 1.0 };
            let losing = self.health_lost(health) >= 6.0 && odds.ratio >= 0.5;
            // Getting away only where there is somewhere to go (cover, a real dead end, open
            // ground); turning the back on mobs in a closed place only gives them free hits.
            if (odds.ratio >= limit || losing) && way.is_some() && ok(Kind::Retreat) {
                return Some(Want::Retreat(id));
            }
        }
        // A lull in the fight (no melee mob close): eat, so natural regeneration goes on
        // during a long fight instead of only after it.
        if lull_meal(ctx, current == Some(Kind::Eat)) && ok(Kind::Eat) {
            return Some(Want::Eat);
        }
        // Running only from what the bot outruns (and never when armoured behind a shield):
        // a mob that does not fall behind (a spider) close by is fought, and a running bot
        // only turns to one at its heels (so it does not switch back and forth as the
        // nearest mob changes).
        let caught = |r: f64| {
            !w.nearby_entities(r, |e| is_threat(e, w, t) && !tactics::can_outrun(e.name()))
                .is_empty()
        };
        let outrun = if fleeing {
            !caught(3.0)
        } else {
            outrun && !caught(8.0)
        };
        // A flee starts only where there is somewhere to go (judged every few ticks): in a
        // closed place running only turns the back on the mobs.
        let room = fleeing || judged.as_ref().is_some_and(|(_, way)| way.is_some());
        if (health <= 8.0 || (fleeing && health < 14.0))
            && outrun
            && room
            && !holds_ground(w)
            && ok(Kind::Flee)
            && !self.shut_in(ctx)
        {
            return Some(Want::Flee(id));
        }
        can_fight.then_some(Want::Fight(id))
    }
}

/// Within this distance an elder guardian in sight is fled (to 16 blocks, its follow range:
/// beyond it the elder lets the player go).
const ELDER_RANGE: f64 = 15.5;

/// Seconds a meal takes (32 ticks) and some margin: eating starts only when no melee mob
/// can get to the bot before it is done, and goes on while none is about to hit.
const MEAL_START: f64 = 2.0;
const MEAL_KEEP: f64 = 0.5;

/// Whether the bot is hurt, could eat and no melee mob reaches it soon.
fn lull_meal(ctx: &Ctx<'_>, eating: bool) -> bool {
    let w = ctx.world;
    let p = &w.player;
    if !hurt_and_peckish(p) || !has_food(ctx) {
        return false;
    }
    let me = ctx.body.pos;
    let need = if eating { MEAL_KEEP } else { MEAL_START };
    w.nearby_entities(16.0, |e| {
        is_threat(e, w, ctx.tick)
            && matches!(
                tactics::style(e.name()),
                tactics::Style::Melee | tactics::Style::Enderman | tactics::Style::Creeper
            )
    })
    .iter()
    .all(|e| (e.dist_sq(me).sqrt() - 2.0).max(0.0) / approach_speed(e) >= need)
}

/// Hurt and a meal would bring the food bar back to where natural regeneration works (18):
/// below 7 hearts with room for food, or any hurt with the bar below 18.
fn hurt_and_peckish(p: &soulbot_world::Player) -> bool {
    (p.health < 14.0 && p.food < 20) || (p.health < 20.0 && p.food < 18)
}

/// The food bar fell below the level natural regeneration needs (18) and the food at hand
/// fits into it without waste: a player eats it now, so the bar never sits at 17 when a hit
/// comes.
fn topping_up(ctx: &Ctx<'_>) -> bool {
    let food = ctx.world.player.food;
    food < crate::hunger::HEALS
        && crate::util::food_to_eat(ctx.world)
            .is_some_and(|i| crate::util::safe_food_value(i) <= 20 - food)
}

/// The fight odds at which digging in beats fighting (expected damage half again the
/// health the bot can spend).
const HOPELESS: f64 = 1.5;

/// Monsters that attack on sight (endermen and piglins only when provoked).
fn aggressive(e: &Entity) -> bool {
    e.is_hostile()
        && !matches!(
            e.name(),
            "enderman"
                | "piglin"
                | "zombified_piglin"
                | "creeper"
                | "ghast"
                | "slime"
                | "magma_cube"
                | "ender_dragon"
        )
}

fn has_food(ctx: &Ctx<'_>) -> bool {
    crate::util::food_to_eat(ctx.world).is_some()
}

fn bed_nearby(ctx: &Ctx<'_>) -> bool {
    let beds = ctx.data.block_tags.get("minecraft:beds");
    let quiet = ctx.world.nearby_entities(12.0, aggressive).is_empty();
    quiet
        && !ctx
            .world
            .find_blocks(ctx.world.feet(), 24, 1, |s| {
                beds.binary_search(&s.block().0).is_ok()
            })
            .is_empty()
}

fn torch_item() -> Option<u16> {
    soulbot_data::item("torch")
}

/// Underground (a roof within 16 blocks), or at night with torches to spare, with no light
/// within 7 blocks.
fn needs_torch(ctx: &Ctx<'_>) -> bool {
    let Some(torch) = torch_item() else {
        return false;
    };
    let torches = ctx.world.inventory.count(torch);
    if torches == 0 || ctx.world.menu.is_some() {
        return false;
    }
    let feet = ctx.world.feet();
    let roofed = (2..16).any(|dy| {
        ctx.world
            .state(feet.offset(0, dy, 0))
            .is_some_and(|s| !s.is_air() && s.fluid_state().is_empty())
    });
    // Underground, or out in the night with torches to spare: light the work area so
    // nothing spawns next to the bot.
    let night = ctx.world.is_night() && torches >= 8 && ctx.body.on_ground && !roofed;
    if !night && (!roofed || feet.y > 50) {
        return false;
    }
    let lights = ["torch", "wall_torch", "lantern", "glowstone"]
        .iter()
        .filter_map(|n| soulbot_data::block(n))
        .collect::<Vec<_>>();
    ctx.world
        .find_blocks(feet, 7, 1, |s| lights.contains(&s.block().0))
        .is_empty()
}

fn drops_nearby(ctx: &Ctx<'_>) -> bool {
    // What the bot just threw (handed to a player) stays where it is.
    let tossed = ctx
        .world
        .player
        .tossed_at
        .is_some_and(|t| ctx.tick < t + 400);
    let free = ctx.world.inventory.free_slots() > 0;
    !tossed
        && !ctx
            .world
            .nearby_entities(4.0, |e| {
                e.name() == "item"
                    && !crate::skills::avoided(
                        ctx,
                        BlockPos::containing(e.pos[0], e.pos[1], e.pos[2]),
                    )
                    && match e.item.as_ref() {
                        Some(stack) => crate::skills::worth_collecting(ctx, stack),
                        None => free,
                    }
            })
            .is_empty()
}

/// Gets out of lava: jump and head for the nearest solid ground.
#[derive(Debug, Default)]
struct Escape {
    walk: Option<GoTo>,
}

impl Skill for Escape {
    fn name(&self) -> String {
        "escape lava".to_owned()
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if !ctx.body.in_lava {
            return Status::Done;
        }
        ctx.out.controls.jump = true;
        let feet = ctx.world.feet();
        let w = self
            .walk
            .get_or_insert_with(|| GoTo::new(PathGoal::Away(feet, 3.0), "out of lava").walk_only());
        if w.tick(ctx) != Status::Running {
            self.walk = None;
        }
        ctx.out.controls.jump = true;
        Status::Running
    }
}

/// Swims up until the head is above water. When a ceiling holds the bot under (ice, an
/// overhang, a flooded cave) or it stops rising, it swims to the nearest place with air
/// above the water instead of pushing against the roof until it drowns.
#[derive(Debug, Default)]
struct Surface {
    /// The eye height at the last tick and the ticks without rising.
    last_y: Option<f64>,
    stalled: u32,
    /// Where the nearest air is, once the way up is blocked.
    air: Option<BlockPos>,
    looked: u64,
}

/// Ticks without rising after which the bot looks for air elsewhere.
const NOT_RISING: u32 = 10;
/// Blocks the search for air reaches.
const AIR_SEARCH: i32 = 10;

/// The nearest block that has open air above the water (or is air itself), reachable by
/// swimming through passable blocks from `from`, at most [`AIR_SEARCH`] blocks away.
pub fn nearest_air(world: &soulbot_world::World, from: BlockPos) -> Option<BlockPos> {
    let passable = |p: BlockPos| {
        world
            .state(p)
            .is_some_and(|s| s.collision_shape().is_empty())
    };
    let breathable = |p: BlockPos| {
        world
            .state(p)
            .is_some_and(|s| s.collision_shape().is_empty() && s.fluid_state().is_empty())
    };
    let mut seen = std::collections::HashSet::from([from]);
    let mut queue = VecDeque::from([from]);
    while let Some(p) = queue.pop_front() {
        if breathable(p) && p != from {
            return Some(p);
        }
        for (dx, dy, dz) in [
            (0, 1, 0),
            (1, 0, 0),
            (-1, 0, 0),
            (0, 0, 1),
            (0, 0, -1),
            (0, -1, 0),
        ] {
            let q = p.offset(dx, dy, dz);
            let far = (q.x - from.x)
                .abs()
                .max((q.y - from.y).abs())
                .max((q.z - from.z).abs());
            if far <= AIR_SEARCH && passable(q) && seen.insert(q) {
                queue.push_back(q);
            }
        }
    }
    None
}

impl Skill for Surface {
    fn name(&self) -> String {
        match self.air {
            Some(p) => format!("surface: swim to air at {p}"),
            None => "surface".to_owned(),
        }
    }

    fn tick(&mut self, ctx: &mut Ctx<'_>) -> Status {
        if !ctx.body.eyes_in_water {
            return Status::Done;
        }
        let eye = ctx.body.eye();
        let rising = self.last_y.is_some_and(|y| eye[1] > y + 0.01);
        self.stalled = if rising { 0 } else { self.stalled + 1 };
        self.last_y = Some(eye[1]);
        let head = BlockPos::containing(eye[0], eye[1], eye[2]);
        let roof = ctx
            .world
            .state(head.up())
            .is_some_and(|s| !s.collision_shape().is_empty());
        if (roof || self.stalled > NOT_RISING) && ctx.tick >= self.looked + 20 {
            self.looked = ctx.tick;
            let air = nearest_air(ctx.world, head);
            if air != self.air
                && let Some(p) = air
            {
                ctx.out.note(format!(
                    "surface: no way straight up (air {}), swimming to air at {p}",
                    ctx.world.player.air
                ));
            }
            self.air = air;
        }
        ctx.out.controls.jump = true;
        if let Some(p) = self.air {
            let c = p.bottom_center();
            ctx.out.look_at(ctx.body, [c[0], c[1] + 0.5, c[2]]);
            ctx.out.controls.forward = 1.0;
            ctx.out.controls.sprint = true;
            return Status::Running;
        }
        ctx.out.controls.forward = if ctx.body.horizontal_collision {
            0.0
        } else {
            0.3
        };
        Status::Running
    }
}
