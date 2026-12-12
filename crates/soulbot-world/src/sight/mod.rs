//! What the player's view ray hits, like the Vanilla client's pick (`GameRenderer.pick`,
//! `BlockGetter.clip` with outline shapes, fluids ignored): a real client can only break,
//! use or place against the first block its crosshair hits, and hit an entity only when no
//! block is closer along the ray. Unloaded blocks are empty, as in the client's level.

use soulbot_net::{BlockPos, Face};

use crate::BlockView;

/// `Player.blockInteractionRange` (default attribute value).
pub const BLOCK_REACH: f64 = 4.5;
/// `Player.entityInteractionRange` (default attribute value).
pub const ENTITY_REACH: f64 = 3.0;

/// Where a ray meets a block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub pos: BlockPos,
    pub face: Face,
    /// The hit point in world coordinates.
    pub point: [f64; 3],
    /// Distance from the ray's start.
    pub dist: f64,
}

impl Hit {
    /// The hit point relative to the block (0..1 per axis), as `use_item_on` sends it.
    #[allow(clippy::cast_possible_truncation, reason = "offsets inside one block")]
    pub fn cursor(&self) -> [f32; 3] {
        let o = [self.pos.x, self.pos.y, self.pos.z];
        let mut c = [0.0f32; 3];
        for i in 0..3 {
            c[i] = (self.point[i] - f64::from(o[i])) as f32;
        }
        c
    }
}

/// Unit view vector of a rotation (`Entity.calculateViewVector`).
pub fn view_vector(yaw: f32, pitch: f32) -> [f64; 3] {
    let p = f64::from(pitch).to_radians();
    let y = -f64::from(yaw).to_radians();
    [y.sin() * p.cos(), -p.sin(), y.cos() * p.cos()]
}

/// The point `dist` along the view of a rotation from `eye`.
pub fn along(eye: [f64; 3], yaw: f32, pitch: f32, dist: f64) -> [f64; 3] {
    let v = view_vector(yaw, pitch);
    [
        eye[0] + v[0] * dist,
        eye[1] + v[1] * dist,
        eye[2] + v[2] * dist,
    ]
}

/// The block the crosshair of a rotation hits within `reach`.
pub fn crosshair(
    world: &impl BlockView,
    eye: [f64; 3],
    yaw: f32,
    pitch: f32,
    reach: f64,
) -> Option<Hit> {
    clip(world, eye, along(eye, yaw, pitch, reach))
}

fn face_of(axis: usize, positive: bool) -> Face {
    match (axis, positive) {
        (0, true) => Face::East,
        (0, false) => Face::West,
        (1, true) => Face::Up,
        (1, false) => Face::Down,
        (_, true) => Face::South,
        (_, false) => Face::North,
    }
}

fn axis_of(face: Face) -> (usize, bool) {
    match face {
        Face::East => (0, true),
        Face::West => (0, false),
        Face::Up => (1, true),
        Face::Down => (1, false),
        Face::South => (2, true),
        Face::North => (2, false),
    }
}

/// Where the segment `from + t * d` (t in 0..=1) enters the box: `t` and the face entered.
/// `None` when it misses or starts inside.
fn enter_box(from: [f64; 3], d: [f64; 3], min: [f64; 3], max: [f64; 3]) -> Option<(f64, Face)> {
    let mut t_in = f64::NEG_INFINITY;
    let mut t_out = f64::INFINITY;
    let mut face = Face::Up;
    for i in 0..3 {
        if d[i].abs() < 1e-12 {
            if from[i] < min[i] || from[i] > max[i] {
                return None;
            }
            continue;
        }
        let a = (min[i] - from[i]) / d[i];
        let b = (max[i] - from[i]) / d[i];
        let (near, far) = if a < b { (a, b) } else { (b, a) };
        if near > t_in {
            t_in = near;
            // Moving towards +axis enters through the negative face.
            face = face_of(i, d[i] < 0.0);
        }
        t_out = t_out.min(far);
    }
    (t_in <= t_out && (0.0..=1.0).contains(&t_in)).then_some((t_in, face))
}

/// The first hit of the segment with the outline of the block at `pos`
/// (`VoxelShape.clip`).
fn clip_block(world: &impl BlockView, pos: BlockPos, from: [f64; 3], d: [f64; 3]) -> Option<Hit> {
    let shape = world.state(pos)?.outline_shape();
    if shape.is_empty() {
        return None;
    }
    let o = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    // A start inside the shape hits at once (the eyes inside a block).
    let probe = [
        from[0] + d[0] * 0.001,
        from[1] + d[1] * 0.001,
        from[2] + d[2] * 0.001,
    ];
    let mut best: Option<(f64, Face)> = None;
    for b in shape {
        let min = [o[0] + b[0], o[1] + b[1], o[2] + b[2]];
        let max = [o[0] + b[3], o[1] + b[4], o[2] + b[5]];
        if (0..3).all(|i| probe[i] > min[i] && probe[i] < max[i]) {
            let (axis, _) = (0..3)
                .map(|i| (i, d[i].abs()))
                .fold((1, -1.0), |a, b| if b.1 > a.1 { b } else { a });
            let face = face_of(axis, d[axis] < 0.0);
            return Some(Hit {
                pos,
                face,
                point: probe,
                dist: len * 0.001,
            });
        }
        if let Some((t, f)) = enter_box(from, d, min, max)
            && best.is_none_or(|(bt, _)| t < bt)
        {
            best = Some((t, f));
        }
    }
    best.map(|(t, face)| Hit {
        pos,
        face,
        point: [from[0] + d[0] * t, from[1] + d[1] * t, from[2] + d[2] * t],
        dist: len * t,
    })
}

/// The first block outline the segment from `from` to `to` hits (`BlockGetter.clip` with
/// `ClipContext.Block.OUTLINE` and `ClipContext.Fluid.NONE`).
pub fn clip(world: &impl BlockView, from: [f64; 3], to: [f64; 3]) -> Option<Hit> {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < 1e-14 {
        return None;
    }
    let mut cell = [
        soulbot_net::floor_i32(from[0]),
        soulbot_net::floor_i32(from[1]),
        soulbot_net::floor_i32(from[2]),
    ];
    let mut step = [0i32; 3];
    let mut t_max = [f64::INFINITY; 3];
    let mut t_delta = [f64::INFINITY; 3];
    for i in 0..3 {
        if d[i] > 0.0 {
            step[i] = 1;
            t_max[i] = (f64::from(cell[i]) + 1.0 - from[i]) / d[i];
            t_delta[i] = 1.0 / d[i];
        } else if d[i] < 0.0 {
            step[i] = -1;
            t_max[i] = (f64::from(cell[i]) - from[i]) / d[i];
            t_delta[i] = -1.0 / d[i];
        }
    }
    // A reach of a few blocks crosses a few dozen cells; the cap only guards odd input.
    for _ in 0..256 {
        let pos = BlockPos::new(cell[0], cell[1], cell[2]);
        if let Some(h) = clip_block(world, pos, from, d) {
            return Some(h);
        }
        let axis = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
            0
        } else if t_max[1] <= t_max[2] {
            1
        } else {
            2
        };
        if t_max[axis] > 1.0 {
            return None;
        }
        cell[axis] += step[axis];
        t_max[axis] += t_delta[axis];
    }
    None
}

/// Fractions of a face's two edges that are tried as aim points, centre first.
const FACE_POINTS: [(f64, f64); 9] = [
    (0.5, 0.5),
    (0.5, 0.2),
    (0.5, 0.8),
    (0.2, 0.5),
    (0.8, 0.5),
    (0.2, 0.2),
    (0.8, 0.2),
    (0.2, 0.8),
    (0.8, 0.8),
];

/// Where to look to hit the block at `pos` first, like a player who looks for a visible
/// part of it: points on its outline's faces that look towards `eye` (the nearest face
/// first, its centre first), the first one the ray reaches within `reach` with no other
/// block before it. `face` limits the search to that face (placing against it). The hit
/// carries the real face and point the client's pick would report.
pub fn aim_block(
    world: &impl BlockView,
    eye: [f64; 3],
    pos: BlockPos,
    face: Option<Face>,
    reach: f64,
) -> Option<Hit> {
    if face.is_none()
        && let Some(h) = clip_block(world, pos, eye, [0.0, -reach, 0.0])
        && h.dist < 0.01
    {
        // The eyes are inside the block (bamboo grown into the head, sand fallen onto it):
        // every ray hits it at once, as `VoxelShape.clip` reports.
        return Some(h);
    }
    let shape = world.state(pos)?.outline_shape();
    let o = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
    let mut faces = Vec::with_capacity(shape.len() * 3);
    for b in shape {
        let min = [o[0] + b[0], o[1] + b[1], o[2] + b[2]];
        let max = [o[0] + b[3], o[1] + b[4], o[2] + b[5]];
        for f in Face::ALL {
            if face.is_some_and(|w| w != f) {
                continue;
            }
            let (axis, positive) = axis_of(f);
            let plane = if positive { max[axis] } else { min[axis] };
            let outside = if positive {
                eye[axis] > plane
            } else {
                eye[axis] < plane
            };
            if !outside {
                continue;
            }
            let mut c = [
                (min[0] + max[0]) / 2.0,
                (min[1] + max[1]) / 2.0,
                (min[2] + max[2]) / 2.0,
            ];
            c[axis] = plane;
            let dist = (0..3).map(|i| (c[i] - eye[i]).powi(2)).sum::<f64>();
            faces.push((dist, axis, plane, min, max));
        }
    }
    faces.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, axis, plane, min, max) in faces {
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        for (fu, fv) in FACE_POINTS {
            let mut p = [0.0; 3];
            p[axis] = plane;
            p[u] = min[u] + (max[u] - min[u]) * fu;
            p[v] = min[v] + (max[v] - min[v]) * fv;
            if let Some(h) = steady_hit(world, eye, p, (u, v), pos, face, reach) {
                return Some(h);
            }
        }
    }
    None
}

/// How far an aim point may be off (rounding of the rotation, a head that is not exactly
/// on it) and still hit the same block face: aims on the edge of a hiding block are not
/// taken.
const AIM_MARGIN: f64 = 0.02;

/// The hit of the ray from `eye` through `p` when it, and the rays through points
/// [`AIM_MARGIN`] beside it on the face plane (axes `u`, `v`), all hit `pos` (on `face`).
fn steady_hit(
    world: &impl BlockView,
    eye: [f64; 3],
    p: [f64; 3],
    (u, v): (usize, usize),
    pos: BlockPos,
    face: Option<Face>,
    reach: f64,
) -> Option<Hit> {
    let ray = |q: [f64; 3]| {
        let d = [q[0] - eye[0], q[1] - eye[1], q[2] - eye[2]];
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if len > reach || len < 1e-9 {
            return None;
        }
        let k = reach / len;
        let to = [eye[0] + d[0] * k, eye[1] + d[1] * k, eye[2] + d[2] * k];
        clip(world, eye, to).filter(|h| h.pos == pos && face.is_none_or(|w| w == h.face))
    };
    let hit = ray(p)?;
    let m = AIM_MARGIN;
    for (du, dv) in [(m, 0.0), (-m, 0.0), (0.0, m), (0.0, -m)] {
        let mut q = p;
        q[u] += du;
        q[v] += dv;
        ray(q)?;
    }
    Some(hit)
}

/// Whether a block can be placed against `support` (solid, no fluid in it).
fn holds(world: &impl BlockView, support: BlockPos) -> bool {
    world
        .state(support)
        .is_some_and(|s| !s.collision_shape().is_empty() && s.fluid_state().is_empty())
}

/// The neighbours of `pos` a block can be placed against, below first (the common case),
/// then the sides, then above, with the face of each that is clicked.
pub fn supports(
    world: &impl BlockView,
    pos: BlockPos,
) -> impl Iterator<Item = (BlockPos, Face)> + '_ {
    [
        Face::Down,
        Face::North,
        Face::South,
        Face::West,
        Face::East,
        Face::Up,
    ]
    .into_iter()
    .filter_map(move |f| {
        let (x, y, z) = f.normal();
        let n = pos.offset(x, y, z);
        holds(world, n).then_some((n, f.opposite()))
    })
}

/// Where to look to place a block at `pos`: a visible face of a neighbour that holds it
/// (see [`supports`]), hit first within `reach`. A replaceable block there with an outline
/// (grass, a flower) is clicked itself: the client hits it first, and the block replaces it.
pub fn aim_place(world: &impl BlockView, eye: [f64; 3], pos: BlockPos, reach: f64) -> Option<Hit> {
    let replaceable = world.state(pos).is_some_and(|s| {
        !s.outline_shape().is_empty() && s.has(soulbot_data::tables::block::flags::REPLACEABLE)
    });
    if replaceable && let Some(h) = aim_block(world, eye, pos, None, reach) {
        return Some(h);
    }
    supports(world, pos).find_map(|(n, f)| aim_block(world, eye, n, Some(f), reach))
}

/// Whether the ray from `eye` to `point` passes no block outline.
pub fn clear(world: &impl BlockView, eye: [f64; 3], point: [f64; 3]) -> bool {
    clip(world, eye, point).is_none()
}

/// Whether a click along the view of a rotation hits the entity box before any block
/// within `reach` (`GameRenderer.pick`: the entity counts when it is closer than the block
/// hit).
pub fn picks_box(
    world: &impl BlockView,
    eye: [f64; 3],
    yaw: f32,
    pitch: f32,
    min: [f64; 3],
    max: [f64; 3],
    reach: f64,
) -> bool {
    let to = along(eye, yaw, pitch, reach);
    let d = [to[0] - eye[0], to[1] - eye[1], to[2] - eye[2]];
    let inside = (0..3).all(|i| eye[i] >= min[i] && eye[i] <= max[i]);
    let t = if inside {
        0.0
    } else {
        match enter_box(eye, d, min, max) {
            Some((t, _)) => t,
            None => return false,
        }
    };
    let entry = [eye[0] + d[0] * t, eye[1] + d[1] * t, eye[2] + d[2] * t];
    t == 0.0 || clear(world, eye, entry)
}

/// Where to look to hit an entity box with nothing in between: its centre, then higher and
/// lower parts, then its sides; the first point whose ray enters the box within `reach`
/// before any block.
pub fn aim_box(
    world: &impl BlockView,
    eye: [f64; 3],
    min: [f64; 3],
    max: [f64; 3],
    reach: f64,
) -> Option<[f64; 3]> {
    let c = [(min[0] + max[0]) / 2.0, (min[2] + max[2]) / 2.0];
    let (hx, hz) = ((max[0] - min[0]) * 0.3, (max[2] - min[2]) * 0.3);
    let h = max[1] - min[1];
    for fy in [0.5, 0.85, 0.15] {
        for (dx, dz) in [(0.0, 0.0), (hx, 0.0), (-hx, 0.0), (0.0, hz), (0.0, -hz)] {
            let p = [c[0] + dx, min[1] + h * fy, c[1] + dz];
            let d = [p[0] - eye[0], p[1] - eye[1], p[2] - eye[2]];
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            if len < 1e-9 {
                return Some(p);
            }
            let inside = (0..3).all(|i| eye[i] >= min[i] && eye[i] <= max[i]);
            let t = if inside {
                0.0
            } else {
                match enter_box(eye, d, min, max) {
                    Some((t, _)) => t,
                    None => continue,
                }
            };
            let entry = [eye[0] + d[0] * t, eye[1] + d[1] * t, eye[2] + d[2] * t];
            if len * t <= reach && (t == 0.0 || clear(world, eye, entry)) {
                return Some(p);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests;
