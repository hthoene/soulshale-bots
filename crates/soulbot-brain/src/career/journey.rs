//! Travelling far: legs along one heading into new chunks and biomes, instead of wandering
//! around the same spot. An obstacle the path cannot pass turns the heading aside.

use serde_json::{Value, json};
use soulbot_net::BlockPos;
use soulbot_path::Goal as PathGoal;

use crate::skills::GoTo;
use crate::{Ctx, Goal, Plan, Status};

/// Blocks per leg (within the chunks a bot has loaded).
const LEG: f64 = 48.0;
/// Turns in a row (blocked legs) before a finite journey gives up.
const MAX_TURNS: u32 = 12;

/// Travels `distance` blocks from where it started (0: on and on) along a heading that
/// drifts a little each leg.
#[derive(Debug)]
pub struct Journey {
    distance: u32,
    /// Degrees; 0 is +x, 90 is +z.
    heading: Option<f64>,
    start: Option<(i32, i32)>,
    travelled: u32,
    turns: u32,
    blocked: bool,
}

impl Journey {
    pub fn new(distance: u32, heading: Option<f64>) -> Self {
        Self {
            distance,
            heading: heading.filter(|h| h.is_finite()),
            start: None,
            travelled: 0,
            turns: 0,
            blocked: false,
        }
    }

    pub fn from_spec(v: &Value, default_distance: u32) -> Self {
        let distance = v
            .get("distance")
            .and_then(Value::as_u64)
            .and_then(|d| u32::try_from(d).ok())
            .unwrap_or(default_distance);
        Self::new(distance, v.get("heading").and_then(Value::as_f64))
    }
}

/// Horizontal distance in whole blocks.
fn horizontal(a: (i32, i32), b: BlockPos) -> u32 {
    let dx = f64::from(b.x - a.0);
    let dz = f64::from(b.z - a.1);
    // Rounded down; far below u32::MAX in any world.
    u32::try_from(soulbot_net::floor_i32(dx.hypot(dz))).unwrap_or(0)
}

impl Goal for Journey {
    fn expects_progress(&self) -> bool {
        true
    }

    fn name(&self) -> String {
        let h = self.heading.map_or_else(
            || "a seeded heading".to_owned(),
            |h| format!("heading {:.0}°", h.rem_euclid(360.0)),
        );
        if self.distance == 0 {
            format!("explore far ({h}, {} blocks so far)", self.travelled)
        } else {
            format!("travel {}/{} blocks ({h})", self.travelled, self.distance)
        }
    }

    fn next(&mut self, ctx: &mut Ctx<'_>) -> Plan {
        let feet = ctx.world.feet();
        let start = *self.start.get_or_insert((feet.x, feet.z));
        self.travelled = horizontal(start, feet);
        if self.distance > 0 && self.travelled >= self.distance {
            return Plan::Done;
        }
        let mut heading = match self.heading {
            Some(h) => h,
            None => ctx.rng.range_f64(0.0, 360.0),
        };
        if std::mem::take(&mut self.blocked) {
            self.turns += 1;
            if self.distance > 0 && self.turns > MAX_TURNS {
                return Plan::Failed(format!("blocked {MAX_TURNS} times in a row"));
            }
            // Around the obstacle: a seeded side, more than a right angle after repeated blocks.
            let side = if ctx.rng.chance(0.5) { 1.0 } else { -1.0 };
            let angle = if self.turns > 3 { 120.0 } else { 60.0 };
            heading += side * ctx.rng.range_f64(angle * 0.75, angle);
        } else if self.distance == 0 {
            // Endless exploring drifts slowly, it never circles back on purpose.
            heading += ctx.rng.range_f64(-15.0, 15.0);
        }
        heading = heading.rem_euclid(360.0);
        self.heading = Some(heading);
        let a = (heading + ctx.rng.range_f64(-8.0, 8.0)).to_radians();
        let x = feet.x + soulbot_net::floor_i32(a.cos() * LEG);
        let z = feet.z + soulbot_net::floor_i32(a.sin() * LEG);
        Plan::Skill(Box::new(GoTo::new(
            PathGoal::Near(BlockPos::new(x, feet.y, z), 8.0),
            "travel",
        )))
    }

    fn finished(&mut self, skill: &str, status: &Status) {
        if skill != "goto travel" {
            return;
        }
        match status {
            Status::Failed(_) => self.blocked = true,
            Status::Done => self.turns = 0,
            Status::Running => {}
        }
    }

    fn progress(&self) -> Option<Value> {
        let (x, z) = self.start?;
        Some(json!({"start": [x, z], "heading": self.heading}))
    }

    fn resume(&mut self, progress: &Value) {
        let c: Vec<i32> = progress
            .get("start")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_i64().and_then(|n| i32::try_from(n).ok()))
            .collect();
        if let [x, z] = c[..] {
            self.start = Some((x, z));
        }
        if let Some(h) = progress.get("heading").and_then(Value::as_f64) {
            self.heading = Some(h);
        }
    }
}
