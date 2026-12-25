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

/// Durable append-only provenance store keyed by [`RegionId`].
#[derive(Debug, Clone, Default)]
pub struct SigmaStore {
    regions: BTreeMap<RegionId, Vec<ProvenanceRecord>>,
    /// Maps `record.id.canonical_key()` -> `(region_id, index)` for idempotent upsert.
    record_positions: BTreeMap<String, (RegionId, usize)>,
    /// Policy 1 index: `(region_id, op, coordinate)` -> latest mint index in `regions[region_id]`.
    coord_index: BTreeMap<(RegionId, String, OrdinalPath), usize>,
    /// Policy 2 index: `args_hash` -> latest mint location and timestamp.
    args_index: BTreeMap<String, ArgsIndexRef>,
}

impl SigmaStore {
    pub fn new() -> Self {
        Self::default()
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
        let stream = self.regions.entry(region_id.clone()).or_default();

        let record_idx = if let Some((existing_region, existing_idx)) = self.record_positions.get(&key)
            && existing_region == region_id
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
        self.regions
            .get(region_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Iterate over all `(RegionId, &[ProvenanceRecord])` pairs in deterministic order.
    pub fn regions(&self) -> impl Iterator<Item = (&RegionId, &[ProvenanceRecord])> {
        self.regions.iter().map(|(k, v)| (k, v.as_slice()))
    }

    /// Iterate over every `MintRecord` recorded across all regions.
    pub fn all_mints(&self) -> impl Iterator<Item = &MintRecord> {
        self.regions.values().flat_map(|stream| {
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
        let snapshot = SigmaSnapshot {
            version: 1,
            regions: self.regions.clone(),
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
