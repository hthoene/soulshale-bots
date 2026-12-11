//! Determinism: the bot's seeded random generator, the per-tick record of what a bot saw and
//! did, and the comparison of two records (the same bot and seed against two servers).

use std::io::{BufRead, Write};

use serde::{Deserialize, Serialize};

/// xoshiro256** seeded through SplitMix64: fast, small, and identical on every platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rng {
    s: [u64; 4],
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut sm = seed;
        let mut next = || {
            sm = sm.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = sm;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        Self {
            s: [next(), next(), next(), next()],
        }
    }

    /// An independent generator for a sub-system (`label` keeps streams apart).
    #[must_use]
    pub fn fork(&mut self, label: u64) -> Rng {
        Rng::new(self.next_u64() ^ label.wrapping_mul(0xA24B_AED4_963E_E407))
    }

    pub fn next_u64(&mut self) -> u64 {
        let result = self.s[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.s[1] << 17;
        self.s[2] ^= self.s[0];
        self.s[3] ^= self.s[1];
        self.s[1] ^= self.s[2];
        self.s[0] ^= self.s[3];
        self.s[2] ^= t;
        self.s[3] = self.s[3].rotate_left(45);
        result
    }

    /// Uniform in `[0, 1)`.
    pub fn next_f64(&mut self) -> f64 {
        // 53 random bits as an exact double.
        let bits = self.next_u64() >> 11;
        #[allow(clippy::cast_precision_loss, reason = "53 bits are exact in f64")]
        let v = bits as f64;
        v / 9_007_199_254_740_992.0
    }

    /// Uniform integer in `[0, n)` (0 for `n == 0`).
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            return 0;
        }
        // Lemire's multiply-shift; the tiny bias is irrelevant for decisions.
        let wide = u128::from(self.next_u64()) * u128::from(n);
        u64::try_from(wide >> 64).unwrap_or(0)
    }

    pub fn range_f64(&mut self, lo: f64, hi: f64) -> f64 {
        lo + self.next_f64() * (hi - lo)
    }

    pub fn chance(&mut self, p: f64) -> bool {
        self.next_f64() < p
    }
}

/// What the bot observed at the end of a tick (rounded so float noise does not count).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Observation {
    /// Feet position in thousandths of a block.
    pub pos: [i64; 3],
    pub ground: bool,
    pub health: f32,
    pub food: i32,
    /// Hash of the inventory totals.
    pub inv: u64,
    /// Name of the running skill.
    pub skill: String,
    /// Loaded chunks and visible entities (coarse world facts).
    pub chunks: usize,
    pub entities: usize,
}

/// One tick of a record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TickRecord {
    /// Ticks since the bot spawned.
    pub t: u64,
    pub obs: Observation,
    /// Actions the bot took this tick (`dig 1 2 3`, `click 36 0 pickup`, …).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub act: Vec<String>,
}

/// Writes a record as JSON lines.
#[derive(Debug)]
pub struct Recorder<W: Write> {
    out: W,
}

impl<W: Write> Recorder<W> {
    pub fn new(out: W) -> Self {
        Self { out }
    }

    pub fn record(&mut self, r: &TickRecord) -> std::io::Result<()> {
        let line = serde_json::to_string(r).map_err(std::io::Error::other)?;
        self.out.write_all(line.as_bytes())?;
        self.out.write_all(b"\n")
    }

    pub fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// Reads a JSON-lines record.
pub fn read_record(input: impl BufRead) -> std::io::Result<Vec<TickRecord>> {
    let mut out = Vec::new();
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        out.push(serde_json::from_str(&line).map_err(std::io::Error::other)?);
    }
    Ok(out)
}

/// The first tick where two records differ.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Divergence {
    pub tick: u64,
    /// The fields that differ (`pos`, `health`, `inv`, `skill`, `act`, …).
    pub fields: Vec<String>,
    pub a: TickRecord,
    pub b: TickRecord,
}

/// Result of a comparison.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    pub ticks_compared: u64,
    pub divergence: Option<Divergence>,
}

/// Compares two records tick by tick. Positions may differ by `pos_tolerance` thousandths.
pub fn compare(a: &[TickRecord], b: &[TickRecord], pos_tolerance: i64) -> Comparison {
    let mut compared = 0;
    for (ra, rb) in a.iter().zip(b) {
        compared += 1;
        let mut fields = Vec::new();
        if ra
            .obs
            .pos
            .iter()
            .zip(&rb.obs.pos)
            .any(|(x, y)| (x - y).abs() > pos_tolerance)
        {
            fields.push("pos".to_owned());
        }
        if ra.obs.ground != rb.obs.ground {
            fields.push("ground".to_owned());
        }
        if ra.obs.health != rb.obs.health {
            fields.push("health".to_owned());
        }
        if ra.obs.food != rb.obs.food {
            fields.push("food".to_owned());
        }
        if ra.obs.inv != rb.obs.inv {
            fields.push("inv".to_owned());
        }
        if ra.obs.skill != rb.obs.skill {
            fields.push("skill".to_owned());
        }
        if ra.act != rb.act {
            fields.push("act".to_owned());
        }
        if !fields.is_empty() {
            return Comparison {
                ticks_compared: compared,
                divergence: Some(Divergence {
                    tick: ra.t,
                    fields,
                    a: ra.clone(),
                    b: rb.clone(),
                }),
            };
        }
    }
    Comparison {
        ticks_compared: compared,
        divergence: None,
    }
}

/// FNV-1a over item totals: a stable inventory fingerprint.
pub fn inventory_hash(totals: &[(u16, u32)]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (item, count) in totals {
        for b in item.to_le_bytes().iter().chain(count.to_le_bytes().iter()) {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_reproducible_and_spread() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        let xs: Vec<u64> = (0..100).map(|_| a.next_u64()).collect();
        let ys: Vec<u64> = (0..100).map(|_| b.next_u64()).collect();
        assert_eq!(xs, ys);
        assert_ne!(Rng::new(43).next_u64(), Rng::new(42).next_u64());
        let mut r = Rng::new(7);
        assert!((0..1000).all(|_| r.below(6) < 6));
        let f = r.next_f64();
        assert!((0.0..1.0).contains(&f));
    }

    #[test]
    fn compare_finds_first_difference() {
        let rec = |t, x| TickRecord {
            t,
            obs: Observation {
                pos: [x, 0, 0],
                ..Observation::default()
            },
            act: Vec::new(),
        };
        let a = vec![rec(0, 0), rec(1, 100), rec(2, 200)];
        let b = vec![rec(0, 0), rec(1, 101), rec(2, 260)];
        let c = compare(&a, &b, 5);
        let d = c.divergence.unwrap();
        assert_eq!(d.tick, 2);
        assert_eq!(d.fields, vec!["pos"]);
        let mut buf = Vec::new();
        let mut w = Recorder::new(&mut buf);
        for r in &a {
            w.record(r).unwrap();
        }
        assert_eq!(read_record(&buf[..]).unwrap(), a);
    }
}
