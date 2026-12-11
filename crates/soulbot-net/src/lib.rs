//! The client side of the Minecraft Java protocol for bots.
//!
//! - [`conn`]: TCP connection with framing and compression; handshake, offline login and the
//!   configuration phase ([`conn::connect`]), then raw play frames.
//! - [`event`]: clientbound play packets decoded into [`Event`]s (only what bots use).
//! - [`out`]: serverbound play packets as ready-to-send bodies.
//!
//! Decoding never panics on server input: malformed packets become errors or are skipped.

pub mod conn;
pub mod event;
pub mod out;

pub use conn::{ConnectOptions, Connection, Session};
pub use event::{ChatKind, Event, Locator, MerchantOffer};
pub use soulshale_protocol::item::ItemStack;
pub use soulshale_protocol::types::Uuid;

/// Errors are plain text: they end up in logs and the control API.
pub type NetResult<T> = Result<T, String>;

/// A block position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl BlockPos {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// Vanilla's packed long form (26 bits x, 26 bits z, 12 bits y).
    pub fn pack(self) -> i64 {
        ((i64::from(self.x) & 0x3FF_FFFF) << 38)
            | ((i64::from(self.z) & 0x3FF_FFFF) << 12)
            | (i64::from(self.y) & 0xFFF)
    }

    pub fn unpack(v: i64) -> Self {
        // Arithmetic shifts sign-extend each field.
        let x = v >> 38;
        let y = (v << 52) >> 52;
        let z = (v << 26) >> 38;
        Self {
            x: i32::try_from(x).unwrap_or(0),
            y: i32::try_from(y).unwrap_or(0),
            z: i32::try_from(z).unwrap_or(0),
        }
    }

    #[must_use]
    pub const fn offset(self, dx: i32, dy: i32, dz: i32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            z: self.z + dz,
        }
    }

    #[must_use]
    pub const fn up(self) -> Self {
        self.offset(0, 1, 0)
    }

    #[must_use]
    pub const fn down(self) -> Self {
        self.offset(0, -1, 0)
    }

    /// The block containing the point.
    pub fn containing(x: f64, y: f64, z: f64) -> Self {
        Self {
            x: floor_i32(x),
            y: floor_i32(y),
            z: floor_i32(z),
        }
    }

    /// Centre of the block's bottom face.
    pub fn bottom_center(self) -> [f64; 3] {
        [
            f64::from(self.x) + 0.5,
            f64::from(self.y),
            f64::from(self.z) + 0.5,
        ]
    }

    pub fn dist_sq(self, o: Self) -> i64 {
        let d = |a: i32, b: i32| i64::from(a) - i64::from(b);
        d(self.x, o.x).pow(2) + d(self.y, o.y).pow(2) + d(self.z, o.z).pow(2)
    }

    pub fn manhattan(self, o: Self) -> i32 {
        (self.x - o.x).abs() + (self.y - o.y).abs() + (self.z - o.z).abs()
    }
}

impl std::fmt::Display for BlockPos {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {} {}", self.x, self.y, self.z)
    }
}

/// `floor` into `i32`, saturating (coordinates are bounded by the world border anyway).
pub fn floor_i32(v: f64) -> i32 {
    let f = v.floor();
    if f >= f64::from(i32::MAX) {
        i32::MAX
    } else if f <= f64::from(i32::MIN) || f.is_nan() {
        i32::MIN
    } else {
        // In range and integral: the conversion is exact.
        #[allow(clippy::cast_possible_truncation, reason = "range checked above")]
        let i = f as i32;
        i
    }
}

/// Block faces in Vanilla's 3D data value order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face {
    Down = 0,
    Up = 1,
    North = 2,
    South = 3,
    West = 4,
    East = 5,
}

impl Face {
    pub const ALL: [Face; 6] = [
        Face::Down,
        Face::Up,
        Face::North,
        Face::South,
        Face::West,
        Face::East,
    ];

    pub const fn normal(self) -> (i32, i32, i32) {
        match self {
            Face::Down => (0, -1, 0),
            Face::Up => (0, 1, 0),
            Face::North => (0, 0, -1),
            Face::South => (0, 0, 1),
            Face::West => (-1, 0, 0),
            Face::East => (1, 0, 0),
        }
    }

    #[must_use]
    pub const fn opposite(self) -> Face {
        match self {
            Face::Down => Face::Up,
            Face::Up => Face::Down,
            Face::North => Face::South,
            Face::South => Face::North,
            Face::West => Face::East,
            Face::East => Face::West,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_pos_packs_like_vanilla() {
        for p in [
            BlockPos::new(0, 0, 0),
            BlockPos::new(-1, -64, -1),
            BlockPos::new(30_000_000, 319, -30_000_000),
            BlockPos::new(-123, 70, 456),
        ] {
            assert_eq!(BlockPos::unpack(p.pack()), p);
        }
        assert_eq!(floor_i32(-0.5), -1);
        assert_eq!(floor_i32(2.999), 2);
    }
}
