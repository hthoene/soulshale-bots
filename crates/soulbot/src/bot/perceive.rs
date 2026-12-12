//! What a bot perceives, on request: entities nearby, a block, blocks of a kind around it and
//! whether it can see a point or an entity. Read-only; answers are sorted deterministically.

use serde_json::{Value, json};
use soulbot_brain::direct::{EntityRef, entity_type, format_uuid};
use soulbot_data::{BlockState, block_name, entity_name, item_name};
use soulbot_net::BlockPos;
use soulbot_world::{BlockView, Entity};

use super::Bot;

/// Largest radius of `nearby` and `line_of_sight`.
const MAX_RADIUS: f64 = 128.0;
/// Largest radius of `scan` (blocks).
const MAX_SCAN: i32 = 64;
/// Largest sideways radius of `stand` (blocks).
const MAX_STAND: i32 = 24;
/// Most results of one answer.
const MAX_RESULTS: usize = 256;
/// Step of the line of sight ray (blocks).
const RAY_STEP: f64 = 0.05;

/// Which entities `nearby` lists.
#[derive(Debug, Clone, PartialEq)]
pub enum Kinds {
    Any,
    Type(u16),
    Hostile,
    Living,
}

/// What a line of sight goes to.
#[derive(Debug, Clone, PartialEq)]
pub enum Sight {
    Point([f64; 3]),
    Entity(EntityRef),
}

/// A perception query.
#[derive(Debug, Clone, PartialEq)]
pub enum Perception {
    Nearby {
        kinds: Kinds,
        name: Option<String>,
        radius: f64,
        limit: usize,
    },
    BlockAt(BlockPos),
    Scan {
        block: String,
        radius: i32,
        limit: usize,
    },
    LineOfSight(Sight),
    /// The nearest dry place to stand around a point (solid floor that is no hazard, free
    /// feet and head), within `radius` blocks sideways and twice that up and down; with
    /// `water` also under water.
    Stand {
        at: BlockPos,
        radius: i32,
        water: bool,
    },
}

fn num(p: &Value, key: &str) -> Option<f64> {
    p.get(key).and_then(Value::as_f64).filter(|v| v.is_finite())
}

fn limit(p: &Value, default: usize) -> usize {
    num(p, "limit").map_or(default, |l| {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to 1..=MAX_RESULTS"
        )]
        let l = l.clamp(1.0, 256.0) as usize;
        l
    })
}

fn point(p: &Value) -> Result<[f64; 3], String> {
    let c = |k: &str| num(p, k).ok_or_else(|| format!("missing number \"{k}\""));
    Ok([c("x")?, c("y")?, c("z")?])
}

impl Perception {
    /// Parses a perception method; `Ok(None)` when `method` is not one.
    pub fn parse(method: &str, p: &Value) -> Result<Option<Perception>, String> {
        let q = match method {
            "nearby" => Perception::Nearby {
                kinds: match p.get("type").and_then(Value::as_str) {
                    None | Some("any" | "all") => Kinds::Any,
                    Some("hostile" | "monster") => Kinds::Hostile,
                    Some("living" | "mob") => Kinds::Living,
                    Some(t) => Kinds::Type(entity_type(t)?),
                },
                name: p.get("name").and_then(Value::as_str).map(str::to_owned),
                radius: num(p, "radius").unwrap_or(32.0).clamp(0.0, MAX_RADIUS),
                limit: limit(p, 32),
            },
            "block_at" => {
                let [x, y, z] = point(p)?;
                Perception::BlockAt(BlockPos::containing(x, y, z))
            }
            "scan" => Perception::Scan {
                block: p
                    .get("block")
                    .and_then(Value::as_str)
                    .ok_or("missing \"block\" (a name or #tag)")?
                    .to_owned(),
                #[allow(clippy::cast_possible_truncation, reason = "clamped to 1..=MAX_SCAN")]
                radius: num(p, "radius")
                    .unwrap_or(16.0)
                    .clamp(1.0, f64::from(MAX_SCAN)) as i32,
                limit: limit(p, 32),
            },
            "stand" => {
                let [x, y, z] = point(p)?;
                #[allow(clippy::cast_possible_truncation, reason = "clamped to 1..=MAX_STAND")]
                let radius = num(p, "radius")
                    .unwrap_or(8.0)
                    .clamp(1.0, f64::from(MAX_STAND)) as i32;
                Perception::Stand {
                    at: BlockPos::containing(x, y, z),
                    radius,
                    water: p.get("water").and_then(Value::as_bool).unwrap_or(false),
                }
            }
            "line_of_sight" => Perception::LineOfSight(
                if ["entity", "player", "type"]
                    .iter()
                    .any(|k| p.get(k).is_some())
                {
                    Sight::Entity(EntityRef::parse(p)?)
                } else {
                    Sight::Point(point(p)?)
                },
            ),
            _ => return Ok(None),
        };
        Ok(Some(q))
    }
}

fn round(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn block_json(pos: BlockPos, s: Option<BlockState>) -> Value {
    let Some(s) = s else {
        return json!({"pos": [pos.x, pos.y, pos.z], "loaded": false});
    };
    let props: serde_json::Map<String, Value> = s
        .properties()
        .map(|(k, v)| (k.to_owned(), json!(v)))
        .collect();
    json!({
        "pos": [pos.x, pos.y, pos.z],
        "loaded": true,
        "block": block_name(s.block().0),
        "state": s.0,
        "properties": props,
        "solid": !s.collision_shape().is_empty(),
        "fluid": !s.fluid_state().is_empty(),
    })
}

impl Bot {
    pub(super) fn perceive(&self, q: &Perception) -> Result<Value, String> {
        match q {
            Perception::Nearby {
                kinds,
                name,
                radius,
                limit,
            } => Ok(self.nearby(kinds, name.as_deref(), *radius, *limit)),
            Perception::BlockAt(pos) => Ok(block_json(*pos, self.world.state(*pos))),
            Perception::Scan {
                block,
                radius,
                limit,
            } => self.scan(block, *radius, *limit),
            Perception::LineOfSight(target) => self.line_of_sight(target),
            Perception::Stand { at, radius, water } => Ok(self.stand(*at, *radius, *water)),
        }
    }

    /// An entity as the API shows it.
    pub(super) fn entity_json(&self, e: &Entity) -> Value {
        let item = e
            .item
            .as_ref()
            .map(|s| json!({"item": item_name(s.item), "count": s.count}));
        json!({
            "id": e.id,
            "uuid": format_uuid(e.uuid),
            "type": entity_name(e.kind),
            "name": self.world.players.get(&e.uuid),
            "pos": e.pos.map(round),
            // Ticks since the server last sent the position (it may have moved since).
            "pos_age_ticks": self.world.tick.saturating_sub(e.pos_tick),
            "distance": round(e.dist_sq(self.body.pos).sqrt()),
            "health": e.health,
            "hostile": e.is_hostile(),
            "item": item,
            // From the entity's synched data: the item in its hand is in use (eating,
            // drinking, a raised shield, a drawn bow).
            "using_item": e.using_item,
            // What it holds, as the server sent it (null: not sent; "air": empty).
            "main_hand": e.hands[0].map(item_name),
            "offhand": e.hands[1].map(item_name),
        })
    }

    fn nearby(&self, kinds: &Kinds, name: Option<&str>, radius: f64, limit: usize) -> Value {
        let me = self.world.player.entity_id;
        let list: Vec<Value> = self
            .world
            .nearby_entities(radius, |e| {
                e.id != me
                    && match kinds {
                        Kinds::Any => true,
                        Kinds::Type(t) => e.kind == *t,
                        Kinds::Hostile => e.is_hostile(),
                        Kinds::Living => e.is_living(),
                    }
                    && name.is_none_or(|n| {
                        self.world
                            .players
                            .get(&e.uuid)
                            .is_some_and(|p| p.eq_ignore_ascii_case(n))
                    })
            })
            .into_iter()
            .take(limit.min(MAX_RESULTS))
            .map(|e| self.entity_json(e))
            .collect();
        json!({"count": list.len(), "entities": list})
    }

    /// The nearest place to stand around `at` (see [`Perception::Stand`]): `{"pos": [x, y,
    /// z]}`, or `{"pos": null, "loaded": n}` with the blocks of the area that were loaded.
    fn stand(&self, at: BlockPos, radius: i32, water: bool) -> Value {
        let data = &self.shared.data;
        let dry = |p: BlockPos| {
            self.world.state(p).is_some_and(|s| {
                (water || s.fluid_state().is_empty()) && !soulbot_path::is_hazard(data, s)
            })
        };
        let mut best: Option<(i64, BlockPos)> = None;
        let mut loaded = 0u32;
        for dy in -2 * radius..=2 * radius {
            for dx in -radius..=radius {
                for dz in -radius..=radius {
                    let p = at.offset(dx, dy, dz);
                    if self.world.state(p).is_none() {
                        continue;
                    }
                    loaded += 1;
                    let d = i64::from(dx * dx + dy * dy + dz * dz);
                    if best.is_some_and(|(b, _)| b <= d) {
                        continue;
                    }
                    if dry(p)
                        && dry(p.up())
                        && dry(p.down())
                        && soulbot_path::can_stand(&self.world, data, p)
                    {
                        best = Some((d, p));
                    }
                }
            }
        }
        match best {
            Some((_, p)) => json!({"pos": [p.x, p.y, p.z]}),
            None => json!({"pos": null, "loaded": loaded}),
        }
    }

    fn scan(&self, block: &str, radius: i32, limit: usize) -> Result<Value, String> {
        let ids: Vec<u16> = if let Some(tag) = block.strip_prefix('#') {
            let tag = if tag.contains(':') {
                tag.to_owned()
            } else {
                format!("minecraft:{tag}")
            };
            let ids = self.shared.data.block_tags.get(&tag);
            if ids.is_empty() {
                return Err(format!("unknown or empty block tag #{tag}"));
            }
            ids.to_vec()
        } else {
            vec![
                soulbot_data::block(block.trim_start_matches("minecraft:"))
                    .ok_or_else(|| format!("unknown block {block:?}"))?,
            ]
        };
        let feet = self.world.feet();
        let found = self
            .world
            .find_blocks(feet, radius, limit.min(MAX_RESULTS), |s| {
                ids.contains(&s.block().0)
            });
        let list: Vec<Value> = found
            .iter()
            .map(|p| {
                json!({
                    "pos": [p.x, p.y, p.z],
                    "block": self.world.state(*p).map(|s| block_name(s.block().0)),
                    "distance": round(
                        [p.x - feet.x, p.y - feet.y, p.z - feet.z]
                            .map(|d| f64::from(d).powi(2))
                            .iter()
                            .sum::<f64>()
                            .sqrt()
                    ),
                })
            })
            .collect();
        // Blocks in chunks the bot has not loaded are unknown: the list may miss some.
        let r = radius.max(0);
        let unloaded = ((feet.x - r) >> 4..=(feet.x + r) >> 4)
            .flat_map(|cx| ((feet.z - r) >> 4..=(feet.z + r) >> 4).map(move |cz| (cx, cz)))
            .filter(|&(cx, cz)| !self.world.is_loaded(cx << 4, cz << 4))
            .count();
        Ok(json!({
            "count": list.len(),
            "blocks": list,
            "complete": unloaded == 0 && list.len() < limit.min(MAX_RESULTS),
            "unloaded_chunks": unloaded,
        }))
    }

    /// Like `LivingEntity.hasLineOfSight`: a ray from the eyes to the target's eyes (or the
    /// point) that no block's collision shape crosses.
    fn line_of_sight(&self, target: &Sight) -> Result<Value, String> {
        let to = match target {
            Sight::Point(p) => *p,
            Sight::Entity(r) => {
                let e = r
                    .resolve(&self.world)
                    .ok_or_else(|| format!("{r} is not in view"))?;
                [e.pos[0], e.pos[1] + e.height() * 0.85, e.pos[2]]
            }
        };
        let from = self.body.eye();
        let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if len > MAX_RADIUS {
            return Err(format!("farther than {MAX_RADIUS} blocks"));
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "at most MAX_RADIUS / RAY_STEP steps"
        )]
        let steps = (len / RAY_STEP).ceil() as u32;
        for i in 1..steps {
            let t = f64::from(i) / f64::from(steps);
            let p = [from[0] + d[0] * t, from[1] + d[1] * t, from[2] + d[2] * t];
            let b = BlockPos::containing(p[0], p[1], p[2]);
            let Some(s) = self.world.state(b) else {
                // Not known: the chunk is not loaded (neither clear nor blocked).
                return Ok(json!({
                    "clear": null,
                    "known": false,
                    "distance": round(len),
                    "unknown_at": [b.x, b.y, b.z],
                }));
            };
            let local = [
                p[0] - f64::from(b.x),
                p[1] - f64::from(b.y),
                p[2] - f64::from(b.z),
            ];
            let hit = s
                .collision_shape()
                .iter()
                .any(|bx| (0..3).all(|k| local[k] >= bx[k] && local[k] <= bx[k + 3]));
            if hit {
                return Ok(json!({
                    "clear": false,
                    "distance": round(len),
                    "blocked_by": {"pos": [b.x, b.y, b.z], "block": block_name(s.block().0)},
                }));
            }
        }
        Ok(json!({"clear": true, "distance": round(len)}))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Kinds, Perception, Sight};
    use soulbot_brain::direct::EntityRef;
    use soulbot_net::BlockPos;

    #[test]
    fn parses_queries() {
        let p = |m: &str, v| Perception::parse(m, &v);
        assert_eq!(
            p("nearby", json!({"type": "hostile", "radius": 1000})).unwrap(),
            Some(Perception::Nearby {
                kinds: Kinds::Hostile,
                name: None,
                radius: 128.0,
                limit: 32
            })
        );
        assert_eq!(
            p("block_at", json!({"x": -0.5, "y": 64, "z": 2.9})).unwrap(),
            Some(Perception::BlockAt(BlockPos::new(-1, 64, 2)))
        );
        assert_eq!(
            p("line_of_sight", json!({"player": "Alex"})).unwrap(),
            Some(Perception::LineOfSight(Sight::Entity(EntityRef::Player(
                "Alex".into()
            ))))
        );
        assert_eq!(
            p("line_of_sight", json!({"x": 1, "y": 2, "z": 3})).unwrap(),
            Some(Perception::LineOfSight(Sight::Point([1.0, 2.0, 3.0])))
        );
        assert!(p("scan", json!({})).is_err());
        assert!(p("nearby", json!({"type": "dragonfly"})).is_err());
        assert_eq!(p("status", json!({})).unwrap(), None);
    }
}
