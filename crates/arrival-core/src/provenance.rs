//! Interned provenance sets (`ProvSetId`) with inline `u64` bitmasks for mint IDs `0..63`
//! and seamless promotion to sorted `Vec<u32>` for IDs `>= 64`.

use crate::arena::{FastIntBuildHasher, FastIntMap};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

/// Interned handle to a provenance set inside a [`ProvTable`].
#[must_use = "provenance set must be stamped onto a value or combined"]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct ProvSetId(pub u32);

/// Canonical empty provenance set (`ProvSetId(0)`).
pub const EMPTY_PROVENANCE: ProvSetId = ProvSetId(0);

#[derive(Debug, Clone, PartialEq, Eq)]
enum ProvSet {
    /// Bit `k` set means mint ID `k` (in `0..64`) is a member.
    Inline(u64),
    /// Sorted, deduplicated mint IDs; always contains at least one ID `>= 64`.
    Large(Arc<[u32]>),
}

/// Arena-local interned provenance set table.
///
/// Guarantees canonical IDs: two sets with the exact same members share the same
/// `ProvSetId`, making equality comparison `O(1)`.
#[derive(Debug, Clone)]
pub struct ProvTable {
    sets: Vec<ProvSet>,
    inline_intern: FastIntMap<u64, ProvSetId>,
    large_intern: HashMap<Arc<[u32]>, ProvSetId>,
    union_cache: FastIntMap<u64, ProvSetId>,
}

impl Default for ProvTable {
    fn default() -> Self {
        Self::new()
    }
}

impl ProvTable {
    pub fn new() -> Self {
        let mut inline_intern = HashMap::with_hasher(FastIntBuildHasher);
        inline_intern.insert(0u64, EMPTY_PROVENANCE);
        Self {
            sets: vec![ProvSet::Inline(0)],
            inline_intern,
            large_intern: HashMap::new(),
            union_cache: HashMap::with_hasher(FastIntBuildHasher),
        }
    }

    /// Clear all interned provenance sets except `EMPTY_PROVENANCE`, keeping capacity.
    pub fn clear(&mut self) {
        self.sets.clear();
        self.sets.push(ProvSet::Inline(0));
        self.inline_intern.clear();
        self.inline_intern.insert(0u64, EMPTY_PROVENANCE);
        self.large_intern.clear();
        self.union_cache.clear();
    }

    /// Intern a singleton provenance set containing only `point_id`.
    pub fn mint(&mut self, point_id: u32) -> ProvSetId {
        if point_id < 64 {
            let mask = 1u64 << point_id;
            self.intern_inline(mask)
        } else {
            self.intern_large(vec![point_id])
        }
    }

    /// Intern a set from an arbitrary iterator of mint IDs.
    pub fn from_members(&mut self, members: impl IntoIterator<Item = u32>) -> ProvSetId {
        let mut mask = 0u64;
        let mut high = Vec::new();
        for id in members {
            if id < 64 {
                mask |= 1u64 << id;
            } else {
                high.push(id);
            }
        }
        if high.is_empty() {
            return self.intern_inline(mask);
        }
        high.sort_unstable();
        high.dedup();
        let mut out = Vec::with_capacity(mask.count_ones() as usize + high.len());
        push_inline_bits(mask, &mut out);
        out.extend(high);
        self.intern_large(out)
    }

    /// Union of two provenance sets. `O(1)` for empty, identical, cached, or inline bitmask sets.
    pub fn union(&mut self, a: ProvSetId, b: ProvSetId) -> ProvSetId {
        if a == b || b == EMPTY_PROVENANCE {
            return a;
        }
        if a == EMPTY_PROVENANCE {
            return b;
        }
        let (lo, hi) = if a.0 <= b.0 { (a.0, b.0) } else { (b.0, a.0) };
        let cache_key = (u64::from(lo) << 32) | u64::from(hi);
        if let Some(&cached) = self.union_cache.get(&cache_key) {
            return cached;
        }
        let result = match (&self.sets[a.0 as usize], &self.sets[b.0 as usize]) {
            (ProvSet::Inline(ma), ProvSet::Inline(mb)) => {
                let merged = *ma | *mb;
                if merged == *ma {
                    a
                } else if merged == *mb {
                    b
                } else {
                    self.intern_inline(merged)
                }
            }
            (ProvSet::Inline(mask), ProvSet::Large(vec)) => {
                let merged = merge_inline_and_large(*mask, vec);
                self.intern_large(merged)
            }
            (ProvSet::Large(vec), ProvSet::Inline(mask)) => {
                let merged = merge_inline_and_large(*mask, vec);
                self.intern_large(merged)
            }
            (ProvSet::Large(va), ProvSet::Large(vb)) => {
                let merged = merge_sorted_slices(va, vb);
                self.intern_large(merged)
            }
        };
        self.union_cache.insert(cache_key, result);
        result
    }

    pub fn union_many(&mut self, ids: impl IntoIterator<Item = ProvSetId>) -> ProvSetId {
        let mut acc = EMPTY_PROVENANCE;
        for id in ids {
            acc = self.union(acc, id);
        }
        acc
    }

    pub fn is_empty(&self, id: ProvSetId) -> bool {
        id == EMPTY_PROVENANCE
    }

    pub fn len(&self, id: ProvSetId) -> usize {
        match &self.sets[id.0 as usize] {
            ProvSet::Inline(mask) => mask.count_ones() as usize,
            ProvSet::Large(vec) => vec.len(),
        }
    }

    pub fn contains(&self, id: ProvSetId, point_id: u32) -> bool {
        match &self.sets[id.0 as usize] {
            ProvSet::Inline(mask) => point_id < 64 && (*mask & (1u64 << point_id)) != 0,
            ProvSet::Large(vec) => vec.binary_search(&point_id).is_ok(),
        }
    }

    pub fn members(&self, id: ProvSetId) -> Vec<u32> {
        match &self.sets[id.0 as usize] {
            ProvSet::Inline(mask) => {
                let mut out = Vec::with_capacity(mask.count_ones() as usize);
                push_inline_bits(*mask, &mut out);
                out
            }
            ProvSet::Large(vec) => vec.to_vec(),
        }
    }

    pub fn set_count(&self) -> usize {
        self.sets.len()
    }

    fn intern_inline(&mut self, mask: u64) -> ProvSetId {
        if let Some(&id) = self.inline_intern.get(&mask) {
            return id;
        }
        let id = ProvSetId(u32::try_from(self.sets.len()).expect("ProvTable overflow"));
        self.sets.push(ProvSet::Inline(mask));
        self.inline_intern.insert(mask, id);
        id
    }

    fn intern_large(&mut self, vec: Vec<u32>) -> ProvSetId {
        if let Some(&id) = self.large_intern.get(vec.as_slice()) {
            return id;
        }
        let id = ProvSetId(u32::try_from(self.sets.len()).expect("ProvTable overflow"));
        let shared: Arc<[u32]> = Arc::from(vec);
        self.large_intern.insert(Arc::clone(&shared), id);
        self.sets.push(ProvSet::Large(shared));
        id
    }
}

fn push_inline_bits(mut mask: u64, out: &mut Vec<u32>) {
    while mask != 0 {
        let tz = mask.trailing_zeros();
        out.push(tz);
        mask &= mask - 1;
    }
}

fn merge_inline_and_large(mask: u64, large: &[u32]) -> Vec<u32> {
    if mask == 0 {
        return large.to_vec();
    }
    let mut inline_ids = Vec::with_capacity(mask.count_ones() as usize);
    push_inline_bits(mask, &mut inline_ids);
    merge_sorted_slices(&inline_ids, large)
}

fn merge_sorted_slices(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0usize, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => {
                out.push(a[i]);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(b[j]);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                out.push(a[i]);
                i += 1;
                j += 1;
            }
        }
    }
    out.extend_from_slice(&a[i..]);
    out.extend_from_slice(&b[j..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_mint_union_and_canonical_ids() {
        let mut table = ProvTable::new();
        assert!(table.is_empty(EMPTY_PROVENANCE));
        let p1 = table.mint(1);
        let p5 = table.mint(5);
        let p1_again = table.mint(1);
        assert_eq!(p1, p1_again);
        assert_ne!(p1, p5);

        let u15 = table.union(p1, p5);
        let u51 = table.union(p5, p1);
        assert_eq!(u15, u51);
        assert_eq!(table.len(u15), 2);
        assert!(table.contains(u15, 1));
        assert!(table.contains(u15, 5));
        assert!(!table.contains(u15, 2));
        assert_eq!(table.union(u15, EMPTY_PROVENANCE), u15);
        assert_eq!(table.union(u15, p1), u15);
    }

    #[test]
    fn promotes_seamlessly_above_bit_63() {
        let mut table = ProvTable::new();
        let p0 = table.mint(0);
        let p63 = table.mint(63);
        let low = table.union(p0, p63);
        let high = table.mint(64);
        let merged = table.union(low, high);
        assert_eq!(table.members(merged), vec![0, 63, 64]);

        let p100 = table.mint(100);
        let merged2 = table.union(high, p100);
        let all = table.union(merged, merged2);
        assert_eq!(table.members(all), vec![0, 63, 64, 100]);
        assert!(table.contains(all, 64));
        assert!(table.contains(all, 100));
        assert!(!table.contains(all, 65));

        let same = table.from_members([100, 0, 64, 63, 64]);
        assert_eq!(all, same);
    }
}
