//! How the server judged the bot's hits, next to what Vanilla's `Player.attack` makes of them.
//!
//! For each attack the bot sends, the expectation follows Vanilla's rules from the state the
//! server has of the bot at that moment (what the bot sent before: attack strength, fall,
//! ground, sprint, water). The answer is the attack sound the server plays where the bot
//! stands (crit, strong or sweep, weak, knockback, no damage). Both are facts: what the bot
//! sent and what the server sent back. A server that judges hits like Vanilla matches every
//! expectation; a mismatch is listed with the bot's state.

use std::collections::VecDeque;

use serde_json::{Value, json};
use soulbot_physics::Body;
use soulbot_world::AttackSound;

/// Ticks after which an attack without an answer counts as unanswered (target gone, the hit
/// deflected, …).
const ANSWER_TICKS: u64 = 40;
/// Mismatches kept for the status.
const KEEP_MISMATCHES: usize = 16;
/// How far from the bot an attack sound may be to be its own (the sound position is sent in
/// eighths of a block, the bot moved in between).
const OWN_SOUND_DISTANCE: f64 = 1.5;

/// What a hit is by Vanilla's rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// A critical hit (full strength, falling, not on the ground, not sprinting, not in water).
    Crit,
    /// Full strength (attack strength scale above 0.9) without a crit: strong or sweep.
    Full,
    /// Not full strength.
    Weak,
}

impl Class {
    fn name(self) -> &'static str {
        match self {
            Self::Crit => "crit",
            Self::Full => "full",
            Self::Weak => "weak",
        }
    }
}

/// The bot's state the server judges an attack by.
#[derive(Debug, Clone, Copy)]
struct Snapshot {
    tick: u64,
    ticker: u32,
    delay: f64,
    fall: f64,
    on_ground: bool,
    sprinting: bool,
    in_water: bool,
    vy: f64,
}

impl Snapshot {
    fn json(&self) -> Value {
        json!({
            "tick": self.tick,
            "strength_ticks": self.ticker,
            "delay": (self.delay * 100.0).round() / 100.0,
            "fall": (self.fall * 1000.0).round() / 1000.0,
            "on_ground": self.on_ground,
            "sprinting": self.sprinting,
            "in_water": self.in_water,
            "vy": (self.vy * 1000.0).round() / 1000.0,
        })
    }
}

/// The audit of one bot's hits.
#[derive(Debug, Default)]
pub(super) struct HitAudit {
    /// `attackStrengthTicker` as the server counts it when it handles the next packets.
    ticker: u32,
    last_item: u16,
    pending: VecDeque<(Class, Snapshot)>,
    sent: u32,
    /// Expected crit, full, weak; and knockback hits (sprinting at full strength).
    expected: [u32; 3],
    expected_knockback: u32,
    /// Heard crit, strong, weak, sweep, knockback, no damage.
    heard: [u32; 6],
    matched: u32,
    mismatched: u32,
    unanswered: u32,
    unexpected: u32,
    mismatches: VecDeque<Value>,
}

impl HitAudit {
    /// The bot sends an attack now with `item` in hand (`body`: the state it sent last).
    pub(super) fn attack(&mut self, tick: u64, body: &Body, item: u16) {
        let delay = soulbot_brain::util::attack_delay(item);
        let snap = Snapshot {
            tick,
            ticker: self.ticker,
            delay,
            fall: body.fall_distance,
            on_ground: body.on_ground,
            sprinting: body.sprinting,
            in_water: body.in_water,
            vy: body.velocity[1],
        };
        // `getAttackStrengthScale(0.5F) > 0.9F` and `canCriticalAttack`.
        let scale = ((f64::from(self.ticker) + 0.5) / delay).clamp(0.0, 1.0);
        let full = scale > 0.9;
        let crit = full && snap.fall > 0.0 && !snap.on_ground && !snap.in_water && !snap.sprinting;
        let class = if crit {
            Class::Crit
        } else if full {
            Class::Full
        } else {
            Class::Weak
        };
        self.expected[class as usize] += 1;
        if full && snap.sprinting {
            self.expected_knockback += 1;
        }
        self.sent += 1;
        self.pending.push_back((class, snap));
        // `onAttack`: `resetOnlyAttackStrengthTicker`.
        self.ticker = 0;
    }

    /// The end of a client tick, as `Player.tick` follows the packets on the server: the
    /// ticker counts up and starts again when another item came into the main hand. Takes the
    /// attack sounds heard where the bot stands.
    pub(super) fn tick(
        &mut self,
        tick: u64,
        main_hand: u16,
        pos: [f64; 3],
        heard: &mut Vec<(u64, [f64; 3], AttackSound)>,
    ) {
        self.ticker = self.ticker.saturating_add(1);
        if main_hand != self.last_item {
            self.ticker = 0;
            self.last_item = main_hand;
        }
        for (_, at, kind) in heard.drain(..) {
            let d = (0..3).map(|i| (at[i] - pos[i]).powi(2)).sum::<f64>();
            if d <= OWN_SOUND_DISTANCE * OWN_SOUND_DISTANCE {
                self.answer(kind);
            }
        }
        while self
            .pending
            .front()
            .is_some_and(|(_, s)| tick > s.tick + ANSWER_TICKS)
        {
            self.pending.pop_front();
            self.unanswered += 1;
        }
    }

    fn answer(&mut self, kind: AttackSound) {
        let (index, class) = match kind {
            AttackSound::Crit => (0, Some(Class::Crit)),
            AttackSound::Strong => (1, Some(Class::Full)),
            AttackSound::Weak => (2, Some(Class::Weak)),
            AttackSound::Sweep => (3, Some(Class::Full)),
            AttackSound::Knockback => (4, None),
            AttackSound::NoDamage => (5, None),
        };
        self.heard[index] += 1;
        if kind == AttackSound::Knockback {
            return;
        }
        let Some((expected, snap)) = self.pending.pop_front() else {
            self.unexpected += 1;
            return;
        };
        // No damage: the target was not hurt (still invulnerable); nothing to compare.
        let Some(class) = class else { return };
        if class == expected {
            self.matched += 1;
        } else {
            self.mismatched += 1;
            if self.mismatches.len() == KEEP_MISMATCHES {
                self.mismatches.pop_front();
            }
            self.mismatches.push_back(json!({
                "expected": expected.name(),
                "server": class.name(),
                "state": snap.json(),
            }));
        }
    }

    /// The audit as the status shows it.
    pub(super) fn json(&self) -> Value {
        let [crit, strong, weak, sweep, knockback, no_damage] = self.heard;
        json!({
            "sent": self.sent,
            "expected": {
                "crit": self.expected[0],
                "full": self.expected[1],
                "weak": self.expected[2],
                "knockback": self.expected_knockback,
            },
            "server": {
                "crit": crit,
                "strong": strong,
                "weak": weak,
                "sweep": sweep,
                "knockback": knockback,
                "no_damage": no_damage,
            },
            "matched": self.matched,
            "mismatched": self.mismatched,
            "unanswered": self.unanswered,
            "unexpected": self.unexpected,
            "mismatches": self.mismatches,
        })
    }
}
