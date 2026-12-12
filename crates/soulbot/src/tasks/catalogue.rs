//! The tasks of the rotation: realistic survival work, each with a time budget a slow but
//! competent bot keeps (measured from the bots' own runs, with a wide margin).

use serde_json::{Map, Value, json};
use soulbot_trace::Rng;

/// Game ticks per minute.
const MINUTE: u64 = 1200;

/// One kind of task.
#[derive(Debug, Clone, Copy)]
pub struct Task {
    pub id: &'static str,
    /// What the bot is told: a goal spec (`{"more": n}` on an `obtain` asks for `n` more
    /// than the bot carries when the task starts).
    pub goal: fn() -> Value,
    /// Ticks the task may take.
    pub budget: u64,
    /// How often it is picked, relative to the others.
    pub weight: u32,
    /// What a verified success is worth: the task's difficulty (a stick is 1, blaze rods 10).
    pub points: u32,
    /// Dangerous without gear and food (fights, deep mines, the Nether): not given to a bot
    /// that carries no weapon or no food, and ended by a death (a player who died there does
    /// not walk back in empty-handed).
    pub risky: bool,
    pub when: When,
}

/// When a task can be given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Always,
    Night,
    /// At night, carrying a bed.
    NightWithBed,
    /// A villager within sight.
    Villager,
    /// Not all four armour pieces worn yet.
    ArmourMissing,
    /// Two animals of a kind that breeds within sight.
    Herd,
    /// Carrying an iron pickaxe (or the ingots for one), no diamond one.
    IronPick,
    /// Ready for the Nether: a lit portal nearby, or a diamond pickaxe or ten obsidian to
    /// make one, and iron armour on.
    NetherReady,
    /// Night, iron armour on, blaze rods or powder carried and few ender pearls: endermen
    /// for pearls.
    NightPearls,
    /// Eyes of ender carried or makeable (blaze rods or powder and ender pearls) for at least
    /// two throws.
    EyesReady,
    /// Away from the Overworld (only the way home is given then).
    Away,
}

/// What the runner knows when it picks a task.
#[derive(Debug, Default, Clone)]
pub struct Situation {
    pub night: bool,
    pub bed: bool,
    pub villager: bool,
    pub armour_worn: u32,
    /// The most animals of one breeding kind within sight.
    pub herd: u32,
    pub iron_pick: bool,
    pub diamond_pick: bool,
    pub obsidian: u32,
    /// A lit nether portal within sight.
    pub portal: bool,
    /// Not in the Overworld.
    pub away: bool,
    pub blaze_rods: u32,
    pub blaze_powder: u32,
    pub ender_pearls: u32,
    pub eyes: u32,
    /// Hurt or hungry with nothing safe to eat: food comes before any other task, as for a
    /// player (natural regeneration needs a full food bar).
    pub needs_food: bool,
    /// No weapon or no food carried (after a death, say): nothing risky.
    pub bare: bool,
}

impl Situation {
    /// Eyes of ender carried plus those the carried rods, powder and pearls make.
    pub fn eyes_makeable(&self) -> u32 {
        let powder = self.blaze_powder + 2 * self.blaze_rods;
        self.eyes + self.ender_pearls.min(powder)
    }
}

impl When {
    fn holds(self, s: &Situation) -> bool {
        if s.away != (self == Self::Away) {
            return false;
        }
        match self {
            Self::Night => s.night,
            Self::NightWithBed => s.night && s.bed,
            Self::Villager => s.villager,
            Self::ArmourMissing => s.armour_worn < 4,
            Self::Herd => s.herd >= 2,
            Self::IronPick => s.iron_pick && !s.diamond_pick,
            Self::NetherReady => {
                s.armour_worn >= 4 && (s.portal || s.diamond_pick || s.obsidian >= 10)
            }
            Self::NightPearls => {
                s.night
                    && s.armour_worn >= 4
                    && s.blaze_rods + s.blaze_powder > 0
                    && s.ender_pearls + s.eyes < 4
            }
            Self::EyesReady => s.eyes_makeable() >= 2,
            Self::Always | Self::Away => true,
        }
    }
}

pub const TASKS: &[Task] = &[
    Task {
        id: "wood",
        goal: || json!({"type": "obtain", "item": "stick", "more": 32}),
        budget: 8 * MINUTE,
        weight: 3,
        points: 1,
        risky: false,
        when: When::Always,
    },
    Task {
        id: "tools",
        goal: || json!({"type": "obtain", "item": "stone_pickaxe", "more": 1}),
        budget: 12 * MINUTE,
        weight: 2,
        points: 1,
        risky: false,
        when: When::Always,
    },
    Task {
        id: "stone",
        goal: || json!({"type": "obtain", "item": "cobblestone", "more": 32}),
        budget: 12 * MINUTE,
        weight: 2,
        points: 1,
        risky: false,
        when: When::Always,
    },
    Task {
        id: "coal",
        goal: || json!({"type": "obtain", "item": "coal", "more": 8}),
        budget: 20 * MINUTE,
        weight: 2,
        points: 2,
        risky: false,
        when: When::Always,
    },
    Task {
        id: "iron",
        goal: || json!({"type": "obtain", "item": "iron_ingot", "more": 3}),
        budget: 45 * MINUTE,
        weight: 3,
        points: 4,
        risky: false,
        when: When::Always,
    },
    Task {
        id: "smelt",
        goal: || json!({"type": "obtain", "item": "charcoal", "more": 4}),
        budget: 20 * MINUTE,
        weight: 1,
        points: 2,
        risky: false,
        when: When::Always,
    },
    Task {
        id: "food",
        goal: || json!({"type": "food", "points": 20}),
        budget: 15 * MINUTE,
        weight: 3,
        points: 2,
        risky: false,
        when: When::Always,
    },
    Task {
        id: "shelter",
        goal: || json!({"type": "build", "shape": "hut", "block": "cobblestone", "size": 3}),
        budget: 15 * MINUTE,
        weight: 1,
        points: 1,
        risky: false,
        when: When::Always,
    },
    Task {
        id: "armour",
        goal: || json!({"type": "armour", "pieces": 1}),
        budget: 40 * MINUTE,
        weight: 2,
        points: 4,
        risky: false,
        when: When::ArmourMissing,
    },
    Task {
        id: "travel",
        goal: || json!({"type": "travel", "distance": 300}),
        budget: 15 * MINUTE,
        weight: 1,
        points: 2,
        risky: false,
        when: When::Always,
    },
    Task {
        id: "night-fight",
        goal: || json!({"type": "kill", "entity": "zombie", "count": 1}),
        budget: 6 * MINUTE,
        weight: 4,
        points: 3,
        risky: true,
        when: When::Night,
    },
    Task {
        id: "sleep",
        goal: || json!({"type": "sleep"}),
        budget: 4 * MINUTE,
        weight: 4,
        points: 1,
        risky: false,
        when: When::NightWithBed,
    },
    Task {
        id: "trade",
        goal: || json!({"type": "trade", "item": "emerald", "count": 1}),
        budget: 10 * MINUTE,
        weight: 2,
        points: 2,
        risky: false,
        when: When::Villager,
    },
    Task {
        id: "breed",
        goal: || json!({"type": "breed"}),
        budget: 10 * MINUTE,
        weight: 2,
        points: 2,
        risky: false,
        when: When::Herd,
    },
    Task {
        id: "diamonds",
        goal: || json!({"type": "obtain", "item": "diamond_pickaxe", "more": 1}),
        budget: 60 * MINUTE,
        weight: 2,
        points: 8,
        risky: true,
        when: When::IronPick,
    },
    Task {
        id: "nether-visit",
        goal: || json!({"type": "nether"}),
        budget: 60 * MINUTE,
        weight: 2,
        points: 5,
        risky: true,
        when: When::NetherReady,
    },
    Task {
        id: "nether-netherrack",
        goal: || json!({"type": "nether", "task": {"type": "obtain", "item": "netherrack", "more": 16}}),
        budget: 60 * MINUTE,
        weight: 2,
        points: 5,
        risky: true,
        when: When::NetherReady,
    },
    Task {
        id: "nether-quartz",
        goal: || json!({"type": "nether", "task": {"type": "obtain", "item": "quartz", "more": 6}}),
        budget: 60 * MINUTE,
        weight: 2,
        points: 6,
        risky: true,
        when: When::NetherReady,
    },
    Task {
        id: "nether-fortress",
        goal: || json!({"type": "nether", "bring": {"bow": 1, "arrow": 24}, "task": {"type": "fortress", "item": "blaze_rod", "more": 2}}),
        budget: 90 * MINUTE,
        weight: 2,
        points: 10,
        risky: true,
        when: When::NetherReady,
    },
    Task {
        id: "nether-wart",
        goal: || json!({"type": "nether", "task": {"type": "fortress", "item": "nether_wart", "more": 3}}),
        budget: 90 * MINUTE,
        weight: 1,
        points: 8,
        risky: true,
        when: When::NetherReady,
    },
    Task {
        id: "nether-barter",
        goal: || json!({"type": "nether", "task": {"type": "barter", "count": 2}}),
        budget: 60 * MINUTE,
        weight: 2,
        points: 8,
        risky: true,
        when: When::NetherReady,
    },
    Task {
        id: "pearls",
        goal: || json!({"type": "obtain", "item": "ender_pearl", "more": 1}),
        budget: 8 * MINUTE,
        weight: 3,
        points: 5,
        risky: true,
        when: When::NightPearls,
    },
    Task {
        id: "stronghold",
        goal: || json!({"type": "stronghold", "eyes": 3}),
        budget: 120 * MINUTE,
        weight: 3,
        points: 15,
        risky: true,
        when: When::EyesReady,
    },
    Task {
        id: "home",
        goal: || json!({"type": "nether"}),
        budget: 15 * MINUTE,
        weight: 1,
        points: 4,
        risky: false,
        when: When::Away,
    },
];

pub fn by_id(id: &str) -> Option<&'static Task> {
    TASKS.iter().find(|t| t.id == id)
}

/// Picks the next task: food first when the bot needs it (not twice in a row: a food task
/// that failed is not repeated at once), else seeded by the rotation's seed and index,
/// weighted, among those whose condition holds, never the same as the last one when there is
/// another; `only` limits the choice to these ids.
pub fn pick(
    seed: u64,
    index: u64,
    last: Option<&str>,
    s: &Situation,
    only: &[String],
) -> Option<&'static Task> {
    let allowed = |t: &&Task| only.is_empty() || only.iter().any(|o| o == t.id);
    if s.needs_food
        && !s.away
        && last != Some("food")
        && let Some(food) = TASKS.iter().filter(allowed).find(|t| t.id == "food")
    {
        return Some(food);
    }
    let mut open: Vec<&Task> = TASKS
        .iter()
        .filter(allowed)
        .filter(|t| t.when.holds(s))
        .filter(|t| !(t.risky && s.bare))
        .collect();
    if open.len() > 1 {
        open.retain(|t| Some(t.id) != last);
    }
    let total: u64 = open.iter().map(|t| u64::from(t.weight)).sum();
    if total == 0 {
        return None;
    }
    let mut rng = Rng::new(seed ^ index.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut roll = rng.below(total);
    for t in open {
        let w = u64::from(t.weight);
        if roll < w {
            return Some(t);
        }
        roll -= w;
    }
    None
}

/// The goal of a task for a bot carrying `totals` (item name → count): `more` becomes an
/// absolute `count`.
pub fn goal_for(task: &Task, totals: &Map<String, Value>) -> Value {
    let mut g = (task.goal)();
    if let Some(more) = g.get("more").and_then(Value::as_u64) {
        let have = g
            .get("item")
            .and_then(Value::as_str)
            .and_then(|i| totals.get(i))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if let Value::Object(m) = &mut g {
            m.remove("more");
            m.insert("count".to_owned(), json!(have + more));
        }
    }
    g
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_are_seeded_and_respect_conditions() {
        let day = Situation::default();
        let a: Vec<_> = (0..20)
            .filter_map(|i| pick(7, i, None, &day, &[]))
            .map(|t| t.id)
            .collect();
        let b: Vec<_> = (0..20)
            .filter_map(|i| pick(7, i, None, &day, &[]))
            .map(|t| t.id)
            .collect();
        assert_eq!(a, b);
        assert!(
            !a.iter()
                .any(|id| matches!(*id, "night-fight" | "sleep" | "trade"))
        );
        let t = pick(7, 3, Some("wood"), &day, &["wood".to_owned()]).map(|t| t.id);
        assert_eq!(t, Some("wood"));
        // Away from the Overworld only the way home is given.
        let away = Situation {
            away: true,
            ..Situation::default()
        };
        assert!((0..20).all(|i| pick(7, i, None, &away, &[]).map(|t| t.id) == Some("home")));
        assert!(!a.iter().any(|id| id.starts_with("nether") || *id == "home"));
        // Empty-handed at night: no night fight.
        let bare_night = Situation {
            night: true,
            bare: true,
            ..Situation::default()
        };
        assert!((0..40).all(|i| pick(7, i, None, &bare_night, &[]).is_some_and(|t| !t.risky)));
    }

    #[test]
    fn more_becomes_a_count() {
        let mut totals = Map::new();
        totals.insert("stick".to_owned(), json!(5));
        let g = goal_for(by_id("wood").unwrap(), &totals);
        assert_eq!(g, json!({"type": "obtain", "item": "stick", "count": 37}));
    }
}
