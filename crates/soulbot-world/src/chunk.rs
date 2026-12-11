//! Chunk sections as the server sends them: a palette and packed indices, decoded on access.
//! Identical sections (most of a flat or untouched world) are shared between all bots of a
//! process through a [`SectionPool`].

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, Weak};

use soulshale_protocol::codec::Reader;

/// Blocks per section.
const VOLUME: usize = 4096;

/// One 16³ section of block states.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Section {
    /// Every block has the same state.
    Single(u16),
    /// `bits` per index into `palette` (or directly the state id when `palette` is empty).
    Packed {
        bits: u8,
        palette: Box<[u16]>,
        data: Box<[u64]>,
    },
}

impl Section {
    pub const AIR: Section = Section::Single(0);

    /// The state at a local index `(y << 8) | (z << 4) | x`.
    #[inline]
    pub fn get(&self, index: usize) -> u16 {
        match self {
            Section::Single(s) => *s,
            Section::Packed {
                bits,
                palette,
                data,
            } => {
                let bits = usize::from(*bits);
                let per_long = 64 / bits;
                let Some(word) = data.get(index / per_long) else {
                    return 0;
                };
                let shift = (index % per_long) * bits;
                let raw = (word >> shift) & ((1u64 << bits) - 1);
                let raw = usize::try_from(raw).unwrap_or(0);
                if palette.is_empty() {
                    u16::try_from(raw).unwrap_or(0)
                } else {
                    palette.get(raw).copied().unwrap_or(0)
                }
            }
        }
    }

    /// All states, for rewriting.
    fn unpack(&self) -> Vec<u16> {
        (0..VOLUME).map(|i| self.get(i)).collect()
    }

    /// The smallest encoding of `states` (4 bits at least, like Vanilla's block palettes).
    fn pack(states: &[u16]) -> Section {
        let mut palette: Vec<u16> = Vec::new();
        for &s in states {
            if !palette.contains(&s) {
                palette.push(s);
                if palette.len() > 256 {
                    break;
                }
            }
        }
        if palette.len() == 1 {
            return Section::Single(palette.first().copied().unwrap_or(0));
        }
        let direct = palette.len() > 256;
        let bits: u8 = if direct {
            15
        } else {
            let need = (palette.len() - 1).bit_width();
            u8::try_from(need.max(4)).unwrap_or(8)
        };
        let per_long = 64 / usize::from(bits);
        let mut data = vec![0u64; VOLUME.div_ceil(per_long)];
        for (i, &s) in states.iter().enumerate() {
            let v = if direct {
                u64::from(s)
            } else {
                palette
                    .iter()
                    .position(|&p| p == s)
                    .map_or(0, |p| u64::try_from(p).unwrap_or(0))
            };
            if let Some(word) = data.get_mut(i / per_long) {
                *word |= v << ((i % per_long) * usize::from(bits));
            }
        }
        Section::Packed {
            bits,
            palette: if direct { Box::new([]) } else { palette.into() },
            data: data.into(),
        }
    }

    /// A copy with one state changed.
    #[must_use]
    pub fn with(&self, index: usize, state: u16) -> Section {
        if self.get(index) == state {
            return self.clone();
        }
        let mut states = self.unpack();
        if let Some(s) = states.get_mut(index) {
            *s = state;
        }
        Section::pack(&states)
    }

    /// A copy with several states changed.
    #[must_use]
    pub fn with_many(&self, changes: impl Iterator<Item = (usize, u16)>) -> Section {
        let mut states = self.unpack();
        for (i, s) in changes {
            if let Some(slot) = states.get_mut(i) {
                *slot = s;
            }
        }
        Section::pack(&states)
    }

    /// Heap bytes held by this section.
    pub fn heap_bytes(&self) -> usize {
        match self {
            Section::Single(_) => 0,
            Section::Packed { palette, data, .. } => palette.len() * 2 + data.len() * 8,
        }
    }
}

/// Bits of a global block state id in a direct palette: `ceil(log2(state count))`.
fn global_bits(count: usize) -> u8 {
    u8::try_from(count.saturating_sub(1).bit_width()).unwrap_or(15)
}

/// Reads one paletted container. `block`: block states (else biomes, which are skipped).
fn read_container(
    r: &mut Reader<'_>,
    block: bool,
    biome_count: usize,
) -> soulshale_protocol::Result<Option<Section>> {
    // Since 26.4 biomes are per block too (`Strategy.createForBiomes`: 16³ entries).
    let entries = VOLUME;
    let read_bits = r.u8()?;
    // Vanilla's `Strategy`: which configuration a bit count selects.
    let (bits, direct) = match (block, read_bits) {
        (_, 0) => (0, false),
        (true, 1..=4) => (4, false),
        (true, 5..=8) | (false, 1..=8) => (read_bits, false),
        (true, _) => (global_bits(soulbot_data::tables::block::STATE_COUNT), true),
        (false, _) => (global_bits(biome_count), true),
    };
    let mut palette = Vec::new();
    if bits == 0 {
        let v = r.varint()?;
        return Ok(block.then(|| Section::Single(u16::try_from(v).unwrap_or(0))));
    }
    if !direct {
        let n = r.len_prefix("palette", 256, 1)?;
        for _ in 0..n {
            palette.push(u16::try_from(r.varint()?).unwrap_or(0));
        }
    }
    let per_long = 64 / usize::from(bits);
    let longs = entries.div_ceil(per_long);
    let mut data = Vec::with_capacity(if block { longs } else { 0 });
    for _ in 0..longs {
        let w = r.i64()?;
        if block {
            data.push(u64::from_ne_bytes(w.to_ne_bytes()));
        }
    }
    if !block {
        return Ok(None);
    }
    let section = Section::Packed {
        bits,
        palette: palette.into(),
        data: data.into(),
    };
    // Packed sections with a single palette entry are stored as `Single`.
    Ok(Some(match &section {
        Section::Packed { palette, .. } if palette.len() == 1 => {
            Section::Single(palette.first().copied().unwrap_or(0))
        }
        _ => section,
    }))
}

/// Shares identical sections between the bots of a process. Entries are weak: a section lives
/// as long as some bot's chunk holds it.
#[derive(Debug, Default)]
pub struct SectionPool {
    shards: [Mutex<HashMap<u64, Vec<Weak<Section>>>>; 16],
}

impl SectionPool {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The pooled copy of `section`.
    pub fn intern(&self, section: Section) -> Arc<Section> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        section.hash(&mut h);
        let key = h.finish();
        let shard_index = usize::try_from(key % 16).unwrap_or(0);
        let Some(shard) = self.shards.get(shard_index) else {
            return Arc::new(section);
        };
        let Ok(mut map) = shard.lock() else {
            return Arc::new(section);
        };
        let list = map.entry(key).or_default();
        list.retain(|w| w.strong_count() > 0);
        if let Some(found) = list
            .iter()
            .filter_map(Weak::upgrade)
            .find(|s| **s == section)
        {
            return found;
        }
        let arc = Arc::new(section);
        list.push(Arc::downgrade(&arc));
        if map.len() > 4096 && key.is_multiple_of(64) {
            map.retain(|_, l| {
                l.retain(|w| w.strong_count() > 0);
                !l.is_empty()
            });
        }
        arc
    }

    /// Distinct live sections in the pool.
    pub fn live(&self) -> usize {
        self.shards
            .iter()
            .filter_map(|s| s.lock().ok())
            .map(|m| {
                m.values()
                    .flatten()
                    .filter(|w| w.strong_count() > 0)
                    .count()
            })
            .sum()
    }
}

/// A chunk column: its sections from the bottom of the dimension up.
#[derive(Debug, Clone)]
pub struct Chunk {
    pub sections: Vec<Arc<Section>>,
}

impl Chunk {
    /// Decodes the section data of `level_chunk_with_light`.
    pub fn decode(
        data: &[u8],
        section_count: usize,
        biome_count: usize,
        pool: &SectionPool,
    ) -> soulshale_protocol::Result<Chunk> {
        let mut r = Reader::new(data);
        let mut sections = Vec::with_capacity(section_count);
        for _ in 0..section_count {
            let _non_empty = r.i16()?;
            let _fluids = r.i16()?;
            let blocks = read_container(&mut r, true, biome_count)?.unwrap_or(Section::AIR);
            read_container(&mut r, false, biome_count)?;
            sections.push(pool.intern(blocks));
        }
        Ok(Chunk { sections })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_and_change_round_trip() {
        let mut states = vec![0u16; VOLUME];
        for (i, s) in states.iter_mut().enumerate() {
            *s = u16::try_from(i % 20).unwrap();
        }
        let s = Section::pack(&states);
        assert!(matches!(s, Section::Packed { bits: 5, .. }));
        for (i, &v) in states.iter().enumerate() {
            assert_eq!(s.get(i), v);
        }
        let t = s.with(100, 9999);
        assert_eq!(t.get(100), 9999);
        assert_eq!(t.get(101), states[101]);
        assert_eq!(Section::Single(1).with(5, 1), Section::Single(1));
    }

    #[test]
    fn decodes_per_block_biomes() {
        // Two sections: stone with two biomes (1-bit palette over 16³ entries), then dirt.
        let mut data = Vec::new();
        for state in [1u8, 10] {
            data.extend_from_slice(&4096i16.to_be_bytes());
            data.extend_from_slice(&0i16.to_be_bytes());
            data.extend_from_slice(&[0, state]);
            data.extend_from_slice(&[1, 2, 0, 1]);
            data.extend(std::iter::repeat_n(0xAAu8, 4096 / 64 * 8));
        }
        let chunk = Chunk::decode(&data, 2, 64, &SectionPool::new()).unwrap();
        assert_eq!(*chunk.sections[0], Section::Single(1));
        assert_eq!(*chunk.sections[1], Section::Single(10));
    }

    #[test]
    fn pool_shares_equal_sections() {
        let pool = SectionPool::new();
        let a = pool.intern(Section::Single(7));
        let b = pool.intern(Section::Single(7));
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(pool.live(), 1);
    }
}
