//! Append-only durable `Σ` provenance store backing both replay policies:
//!
//! 1. **Coordinate lookup** (`lookup_by_coordinate`): deterministic history keyed by
//!    `(region_id, op, coordinate)` for `γ` replay and Durable Object resume, with
//!    `args_hash` divergence detection.
//! 2. **Content/`argsHash` lookup** (`lookup_by_args_hash`): time-bounded `view` cache
//!    respecting optional TTL bounds.

use crate::ids::{EvidenceTier, OrdinalPath, RecordId, RegionId, TemplateHash};
use arrival_core::EncodedExtension;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// A recorded membrane-crossing mint. Never aggregated; every payload is distinct information.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MintRecord {
    pub id: RecordId,
    pub coordinate: OrdinalPath,
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_id: Option<u32>,
    pub args_hash: String,
    pub payload: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext: Option<EncodedExtension>,
    #[serde(default)]
    pub raised: bool,
    #[serde(default)]
    pub tier: EvidenceTier,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stamp_ids: Vec<u32>,
}

/// One record in a region's retrospective provenance stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ProvenanceRecord {
    Mint(MintRecord),
    TrackOpen {
        id: RecordId,
        coordinate: OrdinalPath,
        template_hash: TemplateHash,
    },
    TrackClose {
        id: RecordId,
        coordinate: OrdinalPath,
    },
    Decision {
        id: RecordId,
        coordinate: OrdinalPath,
        arm: u32,
    },
    HostSchedule {
        id: RecordId,
        coordinate: OrdinalPath,
        order: Vec<u32>,
    },
}

impl ProvenanceRecord {
    pub fn record_id(&self) -> &RecordId {
        match self {
            Self::Mint(m) => &m.id,
            Self::TrackOpen { id, .. }
            | Self::TrackClose { id, .. }
            | Self::Decision { id, .. }
            | Self::HostSchedule { id, .. } => id,
        }
    }

    pub fn coordinate(&self) -> &OrdinalPath {
        match self {
            Self::Mint(m) => &m.coordinate,
            Self::TrackOpen { coordinate, .. }
            | Self::TrackClose { coordinate, .. }
            | Self::Decision { coordinate, .. }
            | Self::HostSchedule { coordinate, .. } => coordinate,
        }
    }
}

/// Raised when coordinate-keyed replay observes different `args_hash` than recorded in `Σ`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplayDivergenceError {
    pub region_id: RegionId,
    pub op: String,
    pub coordinate: OrdinalPath,
    pub expected_args_hash: String,
    pub actual_args_hash: String,
}

impl fmt::Display for ReplayDivergenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "replay divergence in region '{}' for op '{}' at {}: expected args_hash '{}', recorded '{}'",
            self.region_id, self.op, self.coordinate, self.expected_args_hash, self.actual_args_hash
        )
    }
}

impl std::error::Error for ReplayDivergenceError {}

/// Errors produced at the `SigmaStore` serialization/query boundary.
#[derive(Debug)]
pub enum SigmaError {
    ReplayDivergence(ReplayDivergenceError),
    Serialization(serde_json::Error),
}

impl fmt::Display for SigmaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReplayDivergence(err) => err.fmt(f),
            Self::Serialization(err) => write!(f, "sigma serialization error: {err}"),
        }
    }
}

impl std::error::Error for SigmaError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ReplayDivergence(err) => Some(err),
            Self::Serialization(err) => Some(err),
        }
    }
}

impl From<ReplayDivergenceError> for SigmaError {
    fn from(err: ReplayDivergenceError) -> Self {
        Self::ReplayDivergence(err)
    }
}

impl From<serde_json::Error> for SigmaError {
    fn from(err: serde_json::Error) -> Self {
        Self::Serialization(err)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ArgsIndexRef {
    region_id: RegionId,
    record_idx: usize,
    recorded_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SigmaSnapshot {
    version: u32,
    regions: BTreeMap<RegionId, Vec<ProvenanceRecord>>,
    #[serde(default)]
    args_timestamps: BTreeMap<String, u64>,
}

/// Default maximum retained provenance records per region before evicting the oldest entries.
pub const DEFAULT_MAX_RECORDS_PER_REGION: usize = 65_536;

/// Durable append-only provenance store keyed by [`RegionId`], with a bounded per-region
/// ring cap so unbounded Durable Object runs cannot OOM.
#[derive(Debug, Clone)]
pub struct SigmaStore {
    regions: BTreeMap<RegionId, Vec<ProvenanceRecord>>,
    /// Per-region live head offset into `regions[region_id]` for amortized `O(1)` ring eviction.
    region_heads: BTreeMap<RegionId, usize>,
    /// Maps `record.id.canonical_key()` -> `(region_id, index)` for idempotent upsert.
    record_positions: BTreeMap<String, (RegionId, usize)>,
    /// Policy 1 index: `(region_id, op, coordinate)` -> latest mint index in `regions[region_id]`.
    coord_index: BTreeMap<(RegionId, String, OrdinalPath), usize>,
    /// Policy 2 index: `args_hash` -> latest mint location and timestamp.
    args_index: BTreeMap<String, ArgsIndexRef>,
    /// Maximum records retained per region (`usize::MAX` for unbounded).
    max_records_per_region: usize,
    /// Total records evicted across all regions due to the per-region cap.
    evicted_count: u64,
}

impl Default for SigmaStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SigmaStore {
    pub fn new() -> Self {
        Self::with_max_records_per_region(DEFAULT_MAX_RECORDS_PER_REGION)
    }

    pub fn with_max_records_per_region(max_records_per_region: usize) -> Self {
        Self {
            regions: BTreeMap::new(),
            region_heads: BTreeMap::new(),
            record_positions: BTreeMap::new(),
            coord_index: BTreeMap::new(),
            args_index: BTreeMap::new(),
            max_records_per_region: max_records_per_region.max(1),
            evicted_count: 0,
        }
    }

    #[inline]
    pub fn max_records_per_region(&self) -> usize {
        self.max_records_per_region
    }

    #[inline]
    pub fn evicted_count(&self) -> u64 {
        self.evicted_count
    }

    /// Update the per-region cap and immediately evict oldest records from any region
    /// currently exceeding the new cap.
    pub fn set_max_records_per_region(&mut self, max_records_per_region: usize) {
        self.max_records_per_region = max_records_per_region.max(1);
        let region_ids: Vec<RegionId> = self.regions.keys().cloned().collect();
        for rid in region_ids {
            self.enforce_region_cap(&rid);
        }
    }

    fn evict_oldest_in_region(&mut self, region_id: &RegionId) -> bool {
        let head = self.region_heads.get(region_id).copied().unwrap_or(0);
        let Some(stream) = self.regions.get_mut(region_id) else {
            return false;
        };
        if head >= stream.len() {
            return false;
        }
        // Replace evicted record with a lightweight tombstone to free any MintRecord JSON
        // payload memory immediately without shifting the Vec on every append.
        let evicted = std::mem::replace(
            &mut stream[head],
            ProvenanceRecord::TrackClose {
                id: RecordId::new(
                    TemplateHash::new(String::new()),
                    OrdinalPath::root(),
                    crate::ids::RegionEpoch::new(String::new()),
                ),
                coordinate: OrdinalPath::root(),
            },
        );
        let key = evicted.record_id().canonical_key();
        if let Some((reg, idx)) = self.record_positions.get(&key)
            && reg == region_id
            && *idx == head
        {
            self.record_positions.remove(&key);
        }
        if let ProvenanceRecord::Mint(mint) = evicted {
            let coord_key = (region_id.clone(), mint.op, mint.coordinate);
            if self.coord_index.get(&coord_key) == Some(&head) {
                self.coord_index.remove(&coord_key);
            }
            if let Some(entry) = self.args_index.get(&mint.args_hash)
                && &entry.region_id == region_id
                && entry.record_idx == head
            {
                self.args_index.remove(&mint.args_hash);
            }
        }
        let new_head = head + 1;
        self.region_heads.insert(region_id.clone(), new_head);
        self.evicted_count = self.evicted_count.saturating_add(1);

        // Compact once dead prefix reaches `max_records_per_region` for amortized O(1) eviction.
        if new_head >= self.max_records_per_region {
            self.compact_region_prefix(region_id);
        }
        true
    }

    fn compact_region_prefix(&mut self, region_id: &RegionId) {
        let head = self.region_heads.get(region_id).copied().unwrap_or(0);
        if head == 0 {
            return;
        }
        if let Some(stream) = self.regions.get_mut(region_id) {
            stream.drain(..head);
        }
        self.region_heads.insert(region_id.clone(), 0);
        for (reg, idx) in self.record_positions.values_mut() {
            if reg == region_id {
                *idx -= head;
            }
        }
        for ((reg, _, _), idx) in self.coord_index.iter_mut() {
            if reg == region_id {
                *idx -= head;
            }
        }
        for entry in self.args_index.values_mut() {
            if &entry.region_id == region_id {
                entry.record_idx -= head;
            }
        }
    }

    fn enforce_region_cap(&mut self, region_id: &RegionId) {
        loop {
            let head = self.region_heads.get(region_id).copied().unwrap_or(0);
            let live_len = self
                .regions
                .get(region_id)
                .map_or(0, |s| s.len().saturating_sub(head));
            if live_len <= self.max_records_per_region {
                break;
            }
            if !self.evict_oldest_in_region(region_id) {
                break;
            }
        }
    }

    /// Append a record to `region_id`'s durable stream (idempotent upsert by `RecordId`).
    pub fn append(&mut self, region_id: &RegionId, record: ProvenanceRecord) {
        self.append_at(region_id, record, 0);
    }

    /// Append a record with an explicit millisecond timestamp for TTL-bounded `args_hash` lookups.
    pub fn append_at(
        &mut self,
        region_id: &RegionId,
        record: ProvenanceRecord,
        recorded_at_ms: u64,
    ) {
        let key = record.record_id().canonical_key();
        let head = self.region_heads.get(region_id).copied().unwrap_or(0);

        let is_upsert = self
            .record_positions
            .get(&key)
            .is_some_and(|(existing_region, existing_idx)| {
                existing_region == region_id
                    && *existing_idx >= head
                    && self
                        .regions
                        .get(region_id)
                        .is_some_and(|s| *existing_idx < s.len())
            });

        if !is_upsert {
            let live_len = self
                .regions
                .get(region_id)
                .map_or(0, |s| s.len().saturating_sub(head));
            if live_len >= self.max_records_per_region {
                self.evict_oldest_in_region(region_id);
            }
        }

        let head = self.region_heads.get(region_id).copied().unwrap_or(0);
        let stream = self.regions.entry(region_id.clone()).or_default();

        let record_idx = if let Some((existing_region, existing_idx)) = self.record_positions.get(&key)
            && existing_region == region_id
            && *existing_idx >= head
            && *existing_idx < stream.len()
        {
            stream[*existing_idx] = record;
            *existing_idx
        } else {
            let idx = stream.len();
            stream.push(record);
            self.record_positions.insert(key, (region_id.clone(), idx));
            idx
        };

        if let ProvenanceRecord::Mint(mint) = &stream[record_idx] {
            self.coord_index.insert(
                (region_id.clone(), mint.op.clone(), mint.coordinate.clone()),
                record_idx,
            );
            self.args_index.insert(
                mint.args_hash.clone(),
                ArgsIndexRef {
                    region_id: region_id.clone(),
                    record_idx,
                    recorded_at_ms,
                },
            );
        }
    }

    /// Read a region's ordered record stream.
    pub fn read_stream(&self, region_id: &RegionId) -> &[ProvenanceRecord] {
        let head = self.region_heads.get(region_id).copied().unwrap_or(0);
        self.regions
            .get(region_id)
            .map(|v| &v[head.min(v.len())..])
            .unwrap_or(&[])
    }

    /// Iterate over all `(RegionId, &[ProvenanceRecord])` pairs in deterministic order.
    pub fn regions(&self) -> impl Iterator<Item = (&RegionId, &[ProvenanceRecord])> {
        self.regions.iter().map(|(k, v)| {
            let head = self.region_heads.get(k).copied().unwrap_or(0);
            (k, &v[head.min(v.len())..])
        })
    }

    /// Iterate over every `MintRecord` recorded across all regions.
    pub fn all_mints(&self) -> impl Iterator<Item = &MintRecord> {
        self.regions().flat_map(|(_, stream)| {
            stream.iter().filter_map(|r| match r {
                ProvenanceRecord::Mint(m) => Some(m),
                _ => None,
            })
        })
    }

    /// Iterate over every `MintRecord` recorded in `region_id`.
    pub fn region_mints(&self, region_id: &RegionId) -> impl Iterator<Item = &MintRecord> {
        self.read_stream(region_id).iter().filter_map(|r| match r {
            ProvenanceRecord::Mint(m) => Some(m),
            _ => None,
        })
    }

    /// Policy 1 — deterministic coordinate lookup for `γ` replay and DO resume.
    ///
    /// Never expires on TTL. When `expected_args_hash` is provided and differs from the
    /// recorded mint's `args_hash`, returns [`ReplayDivergenceError`].
    pub fn lookup_by_coordinate(
        &self,
        region_id: &RegionId,
        op: &str,
        coordinate: &OrdinalPath,
        expected_args_hash: Option<&str>,
    ) -> Result<Option<&MintRecord>, ReplayDivergenceError> {
        let Some(&idx) =
            self.coord_index
                .get(&(region_id.clone(), op.to_owned(), coordinate.clone()))
        else {
            return Ok(None);
        };
        let Some(ProvenanceRecord::Mint(mint)) = self.regions.get(region_id).and_then(|s| s.get(idx))
        else {
            return Ok(None);
        };
        if let Some(expected) = expected_args_hash
            && mint.args_hash != expected
        {
            return Err(ReplayDivergenceError {
                region_id: region_id.clone(),
                op: op.to_string(),
                coordinate: coordinate.clone(),
                expected_args_hash: expected.to_string(),
                actual_args_hash: mint.args_hash.clone(),
            });
        }
        Ok(Some(mint))
    }

    /// Policy 2 — content-keyed `argsHash` lookup for the time-bounded `view` cache.
    ///
    /// When both `now_ms` and `ttl_ms` are supplied, entries older than `ttl_ms`
    /// (`now_ms.saturating_sub(recorded_at_ms) > ttl_ms`) return `None`.
    pub fn lookup_by_args_hash(
        &self,
        args_hash: &str,
        now_ms: Option<u64>,
        ttl_ms: Option<u64>,
    ) -> Option<&MintRecord> {
        let entry = self.args_index.get(args_hash)?;
        if let (Some(now), Some(ttl)) = (now_ms, ttl_ms)
            && now.saturating_sub(entry.recorded_at_ms) > ttl
        {
            return None;
        }
        let rec = self.regions.get(&entry.region_id)?.get(entry.record_idx)?;
        match rec {
            ProvenanceRecord::Mint(m) => Some(m),
            _ => None,
        }
    }

    /// Serialize the store to JSON (preserving `MintRecord.ext: Option<EncodedExtension>`
    /// across Durable Object hibernation).
    pub fn to_json(&self) -> Result<String, SigmaError> {
        let args_timestamps = self
            .args_index
            .iter()
            .map(|(hash, entry)| (hash.clone(), entry.recorded_at_ms))
            .collect();
        let regions = self
            .regions()
            .map(|(rid, slice)| (rid.clone(), slice.to_vec()))
            .collect();
        let snapshot = SigmaSnapshot {
            version: 1,
            regions,
            args_timestamps,
        };
        Ok(serde_json::to_string(&snapshot)?)
    }

    /// Restore a `SigmaStore` from JSON produced by [`SigmaStore::to_json`],
    /// rebuilding coordinate and `args_hash` indices.
    pub fn from_json(json: &str) -> Result<Self, SigmaError> {
        let snapshot: SigmaSnapshot = serde_json::from_str(json)?;
        let mut store = Self::new();
        for (region_id, records) in snapshot.regions {
            for record in records {
                let ts = match &record {
                    ProvenanceRecord::Mint(m) => {
                        snapshot.args_timestamps.get(&m.args_hash).copied().unwrap_or(0)
                    }
                    _ => 0,
                };
                store.append_at(&region_id, record, ts);
            }
        }
        Ok(store)
    }
}

/// Reconstructed track node produced by [`fold_region_stream`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackTreeNode {
    pub id: RecordId,
    pub coordinate: OrdinalPath,
    pub template_hash: TemplateHash,
    pub completed: bool,
    pub mint_count: usize,
    pub decisions: Vec<u32>,
    pub children: Vec<TrackTreeNode>,
}

/// Host-determined execution order record retained during stream fold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostScheduleEntry {
    pub id: RecordId,
    pub coordinate: OrdinalPath,
    pub order: Vec<u32>,
}

/// Stream-derived region lifecycle state (C1 fold-as-recovery).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionFoldState {
    pub started: usize,
    pub completed: usize,
    pub pending: usize,
    pub mint_count: usize,
    pub active_tracks: Vec<TrackTreeNode>,
    pub completed_tracks: Vec<TrackTreeNode>,
    pub host_schedules: Vec<HostScheduleEntry>,
}

/// Reconstruct active and completed track trees from a linear region record stream.
///
/// Pure over the durable record slice: Durable Object wake recovery is simply
/// re-calling this fold over `store.read_stream(region_id)`.
pub fn fold_region_stream(records: &[ProvenanceRecord]) -> RegionFoldState {
    let mut state = RegionFoldState::default();
    let mut open_stack: Vec<TrackTreeNode> = Vec::new();

    for record in records {
        match record {
            ProvenanceRecord::TrackOpen {
                id,
                coordinate,
                template_hash,
            } => {
                state.started += 1;
                open_stack.push(TrackTreeNode {
                    id: id.clone(),
                    coordinate: coordinate.clone(),
                    template_hash: template_hash.clone(),
                    completed: false,
                    mint_count: 0,
                    decisions: Vec::new(),
                    children: Vec::new(),
                });
            }
            ProvenanceRecord::TrackClose { coordinate, .. } => {
                if let Some(pos) = open_stack.iter().rposition(|t| &t.coordinate == coordinate) {
                    let mut finished = open_stack.remove(pos);
                    finished.completed = true;
                    state.completed += 1;
                    if let Some(parent) = open_stack.last_mut() {
                        parent.children.push(finished);
                    } else {
                        state.completed_tracks.push(finished);
                    }
                }
            }
            ProvenanceRecord::Mint(_) => {
                state.mint_count += 1;
                if let Some(top) = open_stack.last_mut() {
                    top.mint_count += 1;
                }
            }
            ProvenanceRecord::Decision { arm, .. } => {
                if let Some(top) = open_stack.last_mut() {
                    top.decisions.push(*arm);
                }
            }
            ProvenanceRecord::HostSchedule {
                id,
                coordinate,
                order,
            } => {
                state.host_schedules.push(HostScheduleEntry {
                    id: id.clone(),
                    coordinate: coordinate.clone(),
                    order: order.clone(),
                });
            }
        }
    }

    state.pending = state.started.saturating_sub(state.completed);
    state.active_tracks = open_stack;
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::RegionEpoch;
    use serde_json::json;

    fn make_mint(idx: i32) -> ProvenanceRecord {
        let coord = OrdinalPath::root().append(idx);
        ProvenanceRecord::Mint(MintRecord {
            id: RecordId::new(
                TemplateHash::new("tpl"),
                coord.clone(),
                RegionEpoch::new("ep-1"),
            ),
            coordinate: coord,
            op: "fetch".to_string(),
            site_id: None,
            args_hash: format!("hash-{idx}"),
            payload: json!({ "idx": idx }),
            ext: None,
            raised: false,
            tier: EvidenceTier::Full,
            stamp_ids: Vec::new(),
        })
    }

    #[test]
    fn sigma_store_ring_cap_evicts_oldest_and_maintains_indices() {
        let mut store = SigmaStore::with_max_records_per_region(10);
        let r1 = RegionId::new("r1");
        let r2 = RegionId::new("r2");

        for i in 0..35 {
            store.append_at(&r1, make_mint(i), (i as u64) * 10);
        }
        for i in 0..5 {
            store.append_at(&r2, make_mint(100 + i), 1000);
        }

        assert_eq!(store.read_stream(&r1).len(), 10);
        assert_eq!(store.read_stream(&r2).len(), 5);
        assert_eq!(store.evicted_count(), 25);

        // Oldest 25 entries in r1 were evicted from both coordinate and args_hash indices.
        for i in 0..25 {
            let coord = OrdinalPath::root().append(i);
            assert_eq!(
                store.lookup_by_coordinate(&r1, "fetch", &coord, None).unwrap(),
                None
            );
            assert_eq!(store.lookup_by_args_hash(&format!("hash-{i}"), None, None), None);
        }

        // Newest 10 entries (25..35) remain intact and queryable.
        for i in 25..35 {
            let coord = OrdinalPath::root().append(i);
            let m = store
                .lookup_by_coordinate(&r1, "fetch", &coord, Some(&format!("hash-{i}")))
                .unwrap()
                .expect("retained mint");
            assert_eq!(m.payload, json!({ "idx": i }));
            let by_hash = store
                .lookup_by_args_hash(&format!("hash-{i}"), None, None)
                .expect("retained by args_hash");
            assert_eq!(by_hash.payload, json!({ "idx": i }));
        }

        // JSON snapshot round-trip serializes only the live window.
        let json_str = store.to_json().unwrap();
        let restored = SigmaStore::from_json(&json_str).unwrap();
        assert_eq!(restored.read_stream(&r1).len(), 10);
        assert_eq!(restored.read_stream(&r2).len(), 5);

        // Tightening the cap evicts excess immediately across all regions.
        store.set_max_records_per_region(4);
        assert_eq!(store.read_stream(&r1).len(), 4);
        assert_eq!(store.read_stream(&r2).len(), 4);
        assert_eq!(store.evicted_count(), 32);
        let coord34 = OrdinalPath::root().append(34);
        assert!(
            store
                .lookup_by_coordinate(&r1, "fetch", &coord34, None)
                .unwrap()
                .is_some()
        );
    }
}
