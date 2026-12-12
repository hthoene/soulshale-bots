//! Answers to queries: status, inventory, where, chat.

use serde_json::{Value, json};
use soulbot_brain::GoalState;
use soulbot_data::{block_name, entity_name, item_name};
use soulbot_net::{BlockPos, ItemStack};
use soulbot_world::{BlockView, Durability, World};

use super::{Bot, Query};

/// Most chat lines one query returns.
const MAX_CHAT: usize = 256;

/// A stack as the server sent it: item, count and, for damageable items, the durability and
/// enchantments from its components.
fn stack(world: &World, s: &ItemStack) -> Value {
    if s.is_empty() {
        return Value::Null;
    }
    let mut v = json!({"item": item_name(s.item), "count": s.count});
    if let Some(d) = Durability::of(s) {
        v["durability"] = json!({
            "remaining": d.remaining(),
            "max": d.max,
            "unbreakable": d.unbreakable,
        });
    }
    let ench = world.enchantments(s);
    if !ench.is_empty() {
        v["enchantments"] = ench
            .into_iter()
            .map(|(n, l)| (n, json!(l)))
            .collect::<serde_json::Map<_, _>>()
            .into();
    }
    v
}

/// [`stack`] with its slot.
fn slot_stack(world: &World, slot: usize, s: &ItemStack) -> Value {
    let mut v = stack(world, s);
    v["slot"] = json!(slot);
    v
}

fn round(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

impl Bot {
    pub(super) fn query(&self, q: &Query) -> Value {
        match q {
            Query::Status => self.status(),
            Query::Inventory => self.inventory(),
            Query::Where => self.where_am_i(),
            Query::Chat {
                since,
                limit,
                filter,
                kinds,
            } => self.chat(*since, *limit, filter.as_deref(), kinds),
        }
    }

    fn status(&self) -> Value {
        let p = &self.world.player;
        let goal_state = match &self.brain.state {
            GoalState::Active => json!("active"),
            GoalState::Done { tick } => json!({"done": tick}),
            GoalState::Failed { tick, reason } => json!({"failed": tick, "reason": reason}),
        };
        json!({
            "name": &*self.name,
            "phase": if self.spawned { "playing" } else { "joining" },
            "seed": self.cfg.seed,
            "tick": self.tick,
            "pos": self.body.pos.map(round),
            "in_water": self.body.in_water,
            "air": self.brain.air(&self.world),
            "health": p.health,
            "food": p.food,
            "saturation": p.saturation,
            "xp_level": p.xp_level,
            "dead": p.dead,
            "game_mode": p.game_mode,
            "dimension": self.world.dimension,
            "time_of_day": self.world.time_of_day(),
            "goal": self.brain.goal_name(),
            "goal_state": goal_state,
            "plan": self.brain.plan(),
            "activity": self.brain.activity(),
            "direct": self.brain.direct_action(),
            "reflex": self.brain.reflex_name(),
            "reflexes": self.brain.reflexes.switches.names(),
            "humanlike": self.human.is_some(),
            "sneak": self.brain.toggles.sneak,
            "sprint": self.brain.toggles.sprint,
            "chunks": self.world.loaded_chunks(),
            "entities": self.world.entities.len(),
            "bytes_in": self.conn.bytes_in,
            "bytes_out": self.conn.bytes_out,
            "hits": self.hits.json(),
        })
    }

    fn inventory(&self) -> Value {
        let inv = &self.world.inventory;
        let slots: Vec<Value> = (0..soulbot_world::slot::COUNT)
            .filter(|&s| !inv.get(s).is_empty())
            .map(|s| slot_stack(&self.world, s, inv.get(s)))
            .collect();
        let totals: serde_json::Map<String, Value> = inv
            .totals()
            .into_iter()
            .map(|(i, n)| (item_name(i).to_owned(), json!(n)))
            .collect();
        let menu = self.world.menu.as_ref().map(|m| {
            json!({
                "kind": m.kind,
                "title": m.title,
                "slots": m.slots.iter().take(m.own_slots()).enumerate()
                    .filter(|(_, s)| !s.is_empty())
                    .map(|(i, s)| slot_stack(&self.world, i, s))
                    .collect::<Vec<_>>(),
                "offers": m.offers.len(),
            })
        });
        json!({
            "selected": inv.selected,
            "main_hand": stack(&self.world, inv.main_hand()),
            "offhand": stack(&self.world, inv.offhand()),
            "carried": stack(&self.world, &inv.carried),
            "totals": totals,
            "slots": slots,
            "menu": menu,
        })
    }

    /// The first non-air block along the view ray within 5 blocks.
    fn looking_at(&self) -> Option<(BlockPos, &'static str)> {
        let eye = self.body.eye();
        let (yaw, pitch) = (
            f64::from(self.body.yaw).to_radians(),
            f64::from(self.body.pitch).to_radians(),
        );
        let dir = [
            -yaw.sin() * pitch.cos(),
            -pitch.sin(),
            yaw.cos() * pitch.cos(),
        ];
        (1..=100).find_map(|i| {
            let t = f64::from(i) * 0.05;
            let p = BlockPos::containing(
                eye[0] + dir[0] * t,
                eye[1] + dir[1] * t,
                eye[2] + dir[2] * t,
            );
            // An unloaded block ends the ray: what lies behind it is not known.
            let Some(s) = self.world.state(p) else {
                return Some((p, "unknown"));
            };
            (!s.is_air()).then(|| (p, block_name(s.block().0)))
        })
    }

    fn where_am_i(&self) -> Value {
        let feet = self.world.feet();
        let below = self
            .world
            .state(feet.down())
            .map_or("unknown", |s| block_name(s.block().0));
        let entities: Vec<Value> = self
            .world
            .nearby_entities(24.0, |_| true)
            .into_iter()
            .take(16)
            .map(|e| {
                let name = self.world.players.get(&e.uuid).cloned();
                json!({
                    "id": e.id,
                    "type": entity_name(e.kind),
                    "name": name,
                    "pos": e.pos.map(round),
                    "pos_age_ticks": self.world.tick.saturating_sub(e.pos_tick),
                    "distance": round(e.dist_sq(self.body.pos).sqrt()),
                })
            })
            .collect();
        json!({
            "pos": self.body.pos.map(round),
            "block": [feet.x, feet.y, feet.z],
            "yaw": self.body.yaw,
            "pitch": self.body.pitch,
            "dimension": self.world.dimension,
            "on_ground": self.body.on_ground,
            "standing_on": below,
            "in_water": self.body.in_water,
            "looking_at": self.looking_at().map(|(p, n)| json!({"pos": [p.x, p.y, p.z], "block": n})),
            "online_players": self.world.players.values().collect::<Vec<_>>(),
            "nearby": entities,
        })
    }

    fn chat(&self, since: u64, limit: usize, filter: Option<&str>, kinds: &[String]) -> Value {
        let filter = filter.map(str::to_lowercase);
        let mut lines: Vec<Value> = self
            .world
            .chat
            .iter()
            .rev()
            .filter(|l| l.seq > since)
            .filter(|l| kinds.is_empty() || kinds.iter().any(|k| k == l.kind.name()))
            .filter(|l| {
                filter.as_ref().is_none_or(|f| {
                    l.text.to_lowercase().contains(f)
                        || l.sender.as_ref().is_some_and(|s| s.to_lowercase().contains(f))
                })
            })
            .take(limit.clamp(1, MAX_CHAT))
            .map(|l| json!({"seq": l.seq, "tick": l.tick, "kind": l.kind.name(), "type": l.via, "sender": l.sender, "text": l.text}))
            .collect();
        lines.reverse();
        let last = self.world.chat.back().map_or(0, |l| l.seq);
        json!({"lines": lines, "last_seq": last})
    }
}
