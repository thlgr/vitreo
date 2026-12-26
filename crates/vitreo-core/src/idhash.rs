//! Hashing for keys that are already unique numbers (node addresses, ids). The standard
//! SipHash guards against chosen keys, which these never are, and costs more than the lookup.
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Default, Clone, Copy)]
pub struct IdHasher(u64);

const K: u64 = 0x9E37_79B9_7F4A_7C15;

#[inline]
fn feed_bytes(bytes: &[u8], mix_empty: bool, mut feed: impl FnMut(u64)) {
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        feed(u64::from_le_bytes(chunk.try_into().unwrap()));
    }
    let rest = chunks.remainder();
    if mix_empty || !rest.is_empty() {
        let mut last = [0u8; 8];
        last[..rest.len()].copy_from_slice(rest);
        feed(u64::from_le_bytes(last) ^ ((rest.len() as u64) << 56));
    }
}

macro_rules! impl_u64_hasher {
    ($ty:ty, $mix_empty:expr, $finish:expr, $step:expr) => {
        impl Hasher for $ty {
            #[inline] fn finish(&self) -> u64 { ($finish)(self.0) }
            #[inline] fn write(&mut self, bytes: &[u8]) { feed_bytes(bytes, $mix_empty, |n| self.write_u64(n)); }
            #[inline] fn write_u8(&mut self, n: u8) { self.write_u64(n as u64) }
            #[inline] fn write_u16(&mut self, n: u16) { self.write_u64(n as u64) }
            #[inline] fn write_u32(&mut self, n: u32) { self.write_u64(n as u64) }
            #[inline] fn write_u64(&mut self, n: u64) { self.0 = ($step)(self.0, n); }
            #[inline] fn write_u128(&mut self, n: u128) { self.write_u64(n as u64); self.write_u64((n >> 64) as u64); }
            #[inline] fn write_usize(&mut self, n: usize) { self.write_u64(n as u64) }
            #[inline] fn write_i32(&mut self, n: i32) { self.write_u64(n as u32 as u64) }
            #[inline] fn write_i64(&mut self, n: i64) { self.write_u64(n as u64) }
            #[inline] fn write_isize(&mut self, n: isize) { self.write_u64(n as u64) }
        }
    };
}

// The table indexes with the low bits and tags with the high ones; a multiply only mixes
// upwards, so bring the well-mixed top down (aligned addresses have empty low bits).
impl_u64_hasher!(IdHasher, false, |s: u64| s.rotate_left(26), |s: u64, n: u64| (s.rotate_left(5) ^ n).wrapping_mul(K));

/// For fingerprints of what a subtree paints: many small writes, compared only with the same
/// subtree's fingerprint of an earlier frame. A folded 128-bit multiply spreads each write over
/// all the bits, at a fraction of what SipHash costs per write.
#[derive(Clone, Copy)]
pub struct ContentHasher(u64);

impl Default for ContentHasher {
    #[inline]
    fn default() -> Self { Self(0x243F_6A88_85A3_08D3) }
}

#[inline]
fn fold(a: u64, b: u64) -> u64 {
    let product = a as u128 * b as u128;
    product as u64 ^ (product >> 64) as u64
}

// The added constant keeps a run of zeros from leaving the state where it was.
impl_u64_hasher!(ContentHasher, true, |s: u64| fold(s, K), |s: u64, n: u64| fold(s ^ n, K).wrapping_add(0x1319_8A2E_0370_7344));

pub type IdBuild = BuildHasherDefault<IdHasher>;
pub type IdMap<K, V> = HashMap<K, V, IdBuild>;
pub type IdSet<K> = HashSet<K, IdBuild>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::{BuildHasher, Hash};

    #[test]
    fn aligned_addresses_spread_over_low_and_high_bits() {
        let hash = |n: usize| IdBuild::default().hash_one(n);
        let (mut low, mut high) = (IdSet::default(), IdSet::default());
        for i in 0..4096usize {
            let h = hash(0x1_0000_0000 + i * 16);
            low.insert(h & 0xFFF);
            high.insert(h >> 57);
        }
        assert!(low.len() > 2400, "low bits pick the bucket: {}", low.len());
        assert_eq!(high.len(), 128, "high bits tag the slot");
    }

    #[test]
    fn content_fingerprints_tell_apart_small_changes() {
        let hash = |f: &dyn Fn(&mut ContentHasher)| { let mut h = ContentHasher::default(); f(&mut h); h.finish() };
        let mut seen = std::collections::HashSet::new();
        for a in 0..64u64 {
            for b in 0..64u64 {
                assert!(seen.insert(hash(&|h| { h.write_u64(a); h.write_u64(b); })));
            }
        }
        assert_ne!(hash(&|h| h.write_u64(0)), hash(&|h| { h.write_u64(0); h.write_u64(0); }));
        assert_ne!(hash(&|h| "abcdefgh1".hash(h)), hash(&|h| "abcdefgh2".hash(h)));
        assert_ne!(hash(&|h| "".hash(h)), hash(&|h| "\0".hash(h)));
    }

    #[test]
    fn strings_that_differ_only_in_the_tail_hash_apart() {
        let hash = |s: &str| { let mut h = IdHasher::default(); s.hash(&mut h); h.finish() };
        assert_ne!(hash("abcdefgh1"), hash("abcdefgh2"));
        assert_ne!(hash("a"), hash("a\0"));
        assert_ne!(hash(""), hash("\0"));
    }
}
