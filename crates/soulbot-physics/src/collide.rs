//! Axis-by-axis collision of a box with block collision shapes (`Shapes.collide`), with the
//! step-up of `Entity.collide`.

use soulbot_net::BlockPos;
use soulbot_world::BlockView;

const EPSILON: f64 = 1.0e-7;

/// An axis-aligned box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl Aabb {
    /// The box of a standing player with its feet at `pos`.
    pub fn player(pos: [f64; 3]) -> Self {
        let w = crate::HALF_WIDTH;
        Self {
            min: [pos[0] - w, pos[1], pos[2] - w],
            max: [pos[0] + w, pos[1] + crate::HEIGHT, pos[2] + w],
        }
    }

    #[must_use]
    pub fn moved(&self, dx: f64, dy: f64, dz: f64) -> Self {
        Self {
            min: [self.min[0] + dx, self.min[1] + dy, self.min[2] + dz],
            max: [self.max[0] + dx, self.max[1] + dy, self.max[2] + dz],
        }
    }

    #[must_use]
    pub fn deflate(&self, d: f64) -> Self {
        Self {
            min: self.min.map(|v| v + d),
            max: self.max.map(|v| v - d),
        }
    }

    /// Grown towards a movement.
    #[must_use]
    pub fn expand_towards(&self, d: [f64; 3]) -> Self {
        let mut out = *self;
        for (a, &v) in d.iter().enumerate() {
            if v < 0.0 {
                out.min[a] += v;
            } else {
                out.max[a] += v;
            }
        }
        out
    }

    pub fn intersects(&self, o: &Aabb) -> bool {
        (0..3).all(|a| self.min[a] < o.max[a] && self.max[a] > o.min[a])
    }
}

/// Collision boxes of the blocks touching `area`. Unloaded chunks are full blocks.
pub fn block_boxes(world: &impl BlockView, area: &Aabb) -> Vec<Aabb> {
    let lo = BlockPos::containing(
        area.min[0] - EPSILON,
        area.min[1] - EPSILON,
        area.min[2] - EPSILON,
    );
    let hi = BlockPos::containing(
        area.max[0] + EPSILON,
        area.max[1] + EPSILON,
        area.max[2] + EPSILON,
    );
    let mut out = Vec::new();
    // Blocks taller than one block (fences, walls) reach up from below.
    for x in lo.x..=hi.x {
        for y in lo.y - 1..=hi.y {
            for z in lo.z..=hi.z {
                let p = BlockPos::new(x, y, z);
                let (fx, fy, fz) = (f64::from(x), f64::from(y), f64::from(z));
                match world.state(p) {
                    None => out.push(Aabb {
                        min: [fx, fy, fz],
                        max: [fx + 1.0, fy + 1.0, fz + 1.0],
                    }),
                    Some(s) => {
                        for b in s.collision_shape() {
                            let bb = Aabb {
                                min: [fx + b[0], fy + b[1], fz + b[2]],
                                max: [fx + b[3], fy + b[4], fz + b[5]],
                            };
                            if bb.intersects(area) || touches(&bb, area) {
                                out.push(bb);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn touches(a: &Aabb, b: &Aabb) -> bool {
    (0..3).all(|i| a.min[i] <= b.max[i] + EPSILON && a.max[i] >= b.min[i] - EPSILON)
}

/// Whether the box overlaps no collision box.
pub fn is_free(world: &impl BlockView, bb: &Aabb) -> bool {
    let shrunk = bb.deflate(EPSILON);
    !block_boxes(world, bb).iter().any(|b| b.intersects(&shrunk))
}

/// How far the box may move along `axis` before it hits one of `boxes`.
fn collide_axis(axis: usize, bb: &Aabb, boxes: &[Aabb], mut d: f64) -> f64 {
    let (o1, o2) = match axis {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };
    for b in boxes {
        if d.abs() < EPSILON {
            return 0.0;
        }
        let overlap = |a: usize| b.max[a] > bb.min[a] + EPSILON && b.min[a] < bb.max[a] - EPSILON;
        if !overlap(o1) || !overlap(o2) {
            continue;
        }
        if d > 0.0 && b.min[axis] >= bb.max[axis] - EPSILON {
            d = d.min(b.min[axis] - bb.max[axis]);
        } else if d < 0.0 && b.max[axis] <= bb.min[axis] + EPSILON {
            d = d.max(b.max[axis] - bb.min[axis]);
        }
    }
    if d.abs() < EPSILON { 0.0 } else { d }
}

/// `collideWithShapes`: Y first, then the larger horizontal axis last.
fn collide_shapes(movement: [f64; 3], bb: &Aabb, boxes: &[Aabb]) -> [f64; 3] {
    if boxes.is_empty() {
        return movement;
    }
    let order: [usize; 3] = if movement[0].abs() < movement[2].abs() {
        [1, 2, 0]
    } else {
        [1, 0, 2]
    };
    let mut out = [0.0; 3];
    for axis in order {
        if movement[axis] != 0.0 {
            let moved = bb.moved(out[0], out[1], out[2]);
            out[axis] = collide_axis(axis, &moved, boxes, movement[axis]);
        }
    }
    out
}

/// `Entity.collide`: the movement the box can make, stepping up to `step` high.
pub fn collide(
    world: &impl BlockView,
    bb: &Aabb,
    movement: [f64; 3],
    on_ground: bool,
    step: f64,
) -> [f64; 3] {
    let boxes = block_boxes(world, &bb.expand_towards(movement));
    let got = if movement == [0.0; 3] {
        movement
    } else {
        collide_shapes(movement, bb, &boxes)
    };
    let x_hit = movement[0] != got[0];
    let y_hit = movement[1] != got[1];
    let z_hit = movement[2] != got[2];
    let landed = y_hit && movement[1] < 0.0;
    if step <= 0.0 || !(landed || on_ground) || !(x_hit || z_hit) {
        return got;
    }
    let grounded = if landed {
        bb.moved(0.0, got[1], 0.0)
    } else {
        *bb
    };
    let mut area = grounded.expand_towards([movement[0], step, movement[2]]);
    if !landed {
        area = area.expand_towards([0.0, -1.0e-5, 0.0]);
    }
    let step_boxes = block_boxes(world, &area);
    // Candidate step heights: the tops of nearby boxes up to `step` (as f32 like Vanilla).
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Vanilla compares step heights as float"
    )]
    let skip = got[1] as f32;
    let mut candidates: Vec<f32> = Vec::new();
    for b in &step_boxes {
        for y in [b.min[1], b.max[1]] {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "Vanilla's float candidates"
            )]
            let rel = (y - grounded.min[1]) as f32;
            if rel >= 0.0 && rel != skip && f64::from(rel) <= step && !candidates.contains(&rel) {
                candidates.push(rel);
            }
        }
    }
    candidates.sort_by(f32::total_cmp);
    let horiz = |v: [f64; 3]| v[0] * v[0] + v[2] * v[2];
    for c in candidates {
        let s = collide_shapes(
            [movement[0], f64::from(c), movement[2]],
            &grounded,
            &step_boxes,
        );
        if horiz(s) > horiz(got) {
            let to_ground = bb.min[1] - grounded.min[1];
            return [s[0], s[1] - to_ground, s[2]];
        }
    }
    got
}
