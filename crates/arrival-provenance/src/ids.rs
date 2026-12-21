//! Identity primitives for the retrospective `Σ` provenance store.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

/// Sentinel ordinal separating a fork point from a parallel branch index
/// (`[..., fork_ord, PARALLEL_BRANCH_MARKER, branch_idx, ...]`).
pub const PARALLEL_BRANCH_MARKER: i32 = -1;

/// Partition key identifying a region's durable provenance stream.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RegionId(pub String);

impl RegionId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RegionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for RegionId {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

impl From<String> for RegionId {
    fn from(s: String) -> Self {
        Self(s)
    }
}

/// Content-addressed static wireframe template hash (spans stripped).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TemplateHash(pub String);

impl TemplateHash {
    pub fn new(hash: impl Into<String>) -> Self {
        Self(hash.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TemplateHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for TemplateHash {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

impl From<String> for TemplateHash {
    fn from(s: String) -> Self {
        Self(s)
    }
}

/// Opaque incarnation token disambiguating a region's lifetime across reopens.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RegionEpoch(pub String);

impl RegionEpoch {
    pub fn new(epoch: impl Into<String>) -> Self {
        Self(epoch.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RegionEpoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for RegionEpoch {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

impl From<String> for RegionEpoch {
    fn from(s: String) -> Self {
        Self(s)
    }
}

/// Hierarchical z-axis instance coordinate (`[root_ord, iter_0, iter_1, ...]`).
///
/// May contain `[fork_ord, PARALLEL_BRANCH_MARKER, branch_idx]` segments for
/// concurrent parallel branches under P18 partial-order tracking.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OrdinalPath(pub Vec<i32>);

impl OrdinalPath {
    pub fn root() -> Self {
        Self(Vec::new())
    }

    pub fn from_slice(segments: &[i32]) -> Self {
        Self(segments.to_vec())
    }

    pub fn as_slice(&self) -> &[i32] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn append(&self, ordinal: i32) -> Self {
        let mut next = Vec::with_capacity(self.0.len() + 1);
        next.extend_from_slice(&self.0);
        next.push(ordinal);
        Self(next)
    }

    pub fn parent(&self) -> Self {
        if self.0.is_empty() {
            Self::root()
        } else {
            Self(self.0[..self.0.len() - 1].to_vec())
        }
    }

    pub fn trailing(&self) -> Option<i32> {
        self.0.last().copied()
    }

    /// Strip `[fork_ord, PARALLEL_BRANCH_MARKER, branch_idx]` segments to project
    /// onto enclosing sequential/closure tracks only.
    pub fn strip_branch_track_segments(&self) -> Self {
        strip_branch_track_segments(self)
    }

    /// Collision-free canonical JSON string key for maps and durable indices.
    pub fn canonical_key(&self) -> String {
        serde_json::to_string(&self.0).unwrap_or_else(|_| "[]".to_string())
    }
}

impl Ord for OrdinalPath {
    fn cmp(&self, other: &Self) -> Ordering {
        compare_ordinal_paths(self, other)
    }
}

impl PartialOrd for OrdinalPath {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for OrdinalPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical_key())
    }
}

impl From<Vec<i32>> for OrdinalPath {
    fn from(segments: Vec<i32>) -> Self {
        Self(segments)
    }
}

impl<const N: usize> From<[i32; N]> for OrdinalPath {
    fn from(segments: [i32; N]) -> Self {
        Self(segments.to_vec())
    }
}

/// Deterministic lexicographic ordering over [`OrdinalPath`]s (shorter prefix sorts first).
pub fn compare_ordinal_paths(a: &OrdinalPath, b: &OrdinalPath) -> Ordering {
    let min_len = a.0.len().min(b.0.len());
    for i in 0..min_len {
        match a.0[i].cmp(&b.0[i]) {
            Ordering::Equal => {}
            ord => return ord,
        }
    }
    a.0.len().cmp(&b.0.len())
}

/// Strip `[fork_ord, PARALLEL_BRANCH_MARKER, branch_idx]` segments to project
/// to enclosing closure tracks only.
pub fn strip_branch_track_segments(path: &OrdinalPath) -> OrdinalPath {
    if !path.0.contains(&PARALLEL_BRANCH_MARKER) {
        return path.clone();
    }
    let mut out = Vec::with_capacity(path.0.len());
    let mut i = 0;
    while i < path.0.len() {
        if i + 2 < path.0.len() && path.0[i + 1] == PARALLEL_BRANCH_MARKER {
            i += 3;
        } else {
            out.push(path.0[i]);
            i += 1;
        }
    }
    OrdinalPath(out)
}

/// True iff `a` and `b` diverge across sibling arms of a shared
/// [`PARALLEL_BRANCH_MARKER`] fork.
pub fn coordinates_are_concurrent(a: &OrdinalPath, b: &OrdinalPath) -> bool {
    let min_len = a.0.len().min(b.0.len());
    for i in 0..min_len {
        if a.0[i] != b.0[i] {
            return i >= 1 && a.0[i - 1] == PARALLEL_BRANCH_MARKER;
        }
    }
    false
}

/// Strict causal precedence under the P18 partial order (`a ≺ b` iff comparable
/// and ordered earlier).
pub fn coordinate_precedes(a: &OrdinalPath, b: &OrdinalPath) -> bool {
    !coordinates_are_concurrent(a, b) && compare_ordinal_paths(a, b) == Ordering::Less
}

/// Deterministic compound record identity for idempotent upsert.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordId {
    pub template_hash: TemplateHash,
    pub ordinal_path: OrdinalPath,
    pub region_epoch: RegionEpoch,
}

impl RecordId {
    pub fn new(
        template_hash: impl Into<TemplateHash>,
        ordinal_path: impl Into<OrdinalPath>,
        region_epoch: impl Into<RegionEpoch>,
    ) -> Self {
        Self {
            template_hash: template_hash.into(),
            ordinal_path: ordinal_path.into(),
            region_epoch: region_epoch.into(),
        }
    }

    /// Collision-free canonical JSON key matching TS `recordIdKey`.
    pub fn canonical_key(&self) -> String {
        serde_json::to_string(&(&self.template_hash.0, &self.region_epoch.0, &self.ordinal_path.0))
            .unwrap_or_default()
    }
}

/// Storage/replay fidelity tier carried on every mint record.
///
/// Ordered from highest fidelity (`Full`) to lowest (`Stub`) via derived `Ord`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EvidenceTier {
    #[default]
    Full,
    Summary,
    Stub,
}

impl fmt::Display for EvidenceTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full => f.write_str("full"),
            Self::Summary => f.write_str("summary"),
            Self::Stub => f.write_str("stub"),
        }
    }
}
