//! CQS resource-path algebra, deferred `EffectLog`, and `ReadTracker` read-your-write guard.

use crate::ids::{OrdinalPath, compare_ordinal_paths, coordinate_precedes};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

/// One segment in a hierarchical [`ResourcePath`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum PathSegment {
    Literal(String),
    Wildcard,
}

impl PathSegment {
    /// True when two segments match (wildcards match any single segment).
    pub fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Wildcard, _) | (_, Self::Wildcard) => true,
            (Self::Literal(a), Self::Literal(b)) => a == b,
        }
    }
}

impl fmt::Display for PathSegment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Literal(s) => f.write_str(s),
            Self::Wildcard => f.write_str("*"),
        }
    }
}

/// Ordered tuple of segments naming a domain resource (e.g. `["db", "projects", *]`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ResourcePath(pub Vec<PathSegment>);

impl ResourcePath {
    pub fn new(segments: Vec<PathSegment>) -> Self {
        Self(segments)
    }

    pub fn from_literals<I, S>(segments: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self(
            segments
                .into_iter()
                .map(|s| PathSegment::Literal(s.into()))
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        paths_overlap(self, other)
    }

    pub fn serialize_key(&self) -> String {
        serialize_resource_path(self)
    }
}

impl FromIterator<PathSegment> for ResourcePath {
    fn from_iter<T: IntoIterator<Item = PathSegment>>(iter: T) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl fmt::Display for ResourcePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&serialize_resource_path(self))
    }
}

/// Segment-wise prefix overlap in either direction with wildcard matching.
///
/// An empty path never overlaps anything.
pub fn paths_overlap(a: &ResourcePath, b: &ResourcePath) -> bool {
    if a.0.is_empty() || b.0.is_empty() {
        return false;
    }
    let n = a.0.len().min(b.0.len());
    for i in 0..n {
        if !a.0[i].matches(&b.0[i]) {
            return false;
        }
    }
    true
}

/// True if any pair across `prior_effects` and `this_queries` overlaps.
pub fn any_path_overlap(prior_effects: &[ResourcePath], this_queries: &[ResourcePath]) -> bool {
    find_overlapping_pair(prior_effects, this_queries).is_some()
}

/// Returns the first overlapping `(prior_effect, this_query)` pair, if any.
pub fn find_overlapping_pair<'a>(
    prior_effects: &'a [ResourcePath],
    this_queries: &'a [ResourcePath],
) -> Option<(&'a ResourcePath, &'a ResourcePath)> {
    for prior in prior_effects {
        for query in this_queries {
            if paths_overlap(prior, query) {
                return Some((prior, query));
            }
        }
    }
    None
}

/// Serialize a [`ResourcePath`] to a collision-free canonical footprint key.
///
/// Literal segments are JSON-quoted and wildcards emit `*`, joined with `/`.
/// Empty paths serialize as `"[]"`.
pub fn serialize_resource_path(path: &ResourcePath) -> String {
    if path.0.is_empty() {
        return "[]".to_string();
    }
    let mut parts = Vec::with_capacity(path.0.len());
    for seg in &path.0 {
        match seg {
            PathSegment::Literal(s) => {
                parts.push(serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\"")));
            }
            PathSegment::Wildcard => parts.push("*".to_string()),
        }
    }
    parts.join("/")
}

/// One effect entry gathered in program order inside an [`EffectLog`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectEntry {
    pub index: usize,
    pub verb_name: String,
    pub args: serde_json::Value,
    /// `true` when the effect already executed inline (manifest-only, skipped by drain/guard).
    pub fired: bool,
    /// 0-based count of reads completed before this effect was enqueued.
    pub enqueued_at_read_clock: usize,
    pub resource_paths: Vec<ResourcePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinate: Option<OrdinalPath>,
}

/// Error returned when a deterministic burst drain stops mid-log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BurstDrainError {
    pub entry_index: usize,
    pub verb_name: String,
    pub message: String,
    pub remaining_count: usize,
}

impl fmt::Display for BurstDrainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "burst: entry {} ({}) failed ({}) — {} remaining entries never fired",
            self.entry_index, self.verb_name, self.message, self.remaining_count
        )
    }
}

impl std::error::Error for BurstDrainError {}

/// Append-only deferred void `sink` buffer for deterministic burst draining.
///
/// Follows the poison rule: a failed drain leaves the log untouched so the caller
/// decides how to recover.
#[derive(Debug, Clone, Default)]
pub struct EffectLog {
    entries: Vec<EffectEntry>,
}

impl EffectLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a deferred or already-fired effect entry, returning its minted 0-based index.
    pub fn enqueue(
        &mut self,
        verb_name: impl Into<String>,
        args: serde_json::Value,
        fired: bool,
        enqueued_at_read_clock: usize,
        resource_paths: Vec<ResourcePath>,
        coordinate: Option<OrdinalPath>,
    ) -> usize {
        let index = self.entries.len();
        self.entries.push(EffectEntry {
            index,
            verb_name: verb_name.into(),
            args,
            fired,
            enqueued_at_read_clock,
            resource_paths,
            coordinate,
        });
        index
    }

    pub fn entries(&self) -> &[EffectEntry] {
        &self.entries
    }

    /// Return pending (`!fired`) entries ordered deterministically by structural
    /// coordinate first (coordinated strictly before uncoordinated), then enqueue index.
    pub fn pending_ordered(&self) -> Vec<&EffectEntry> {
        let mut pending: Vec<&EffectEntry> = self.entries.iter().filter(|e| !e.fired).collect();
        pending.sort_by(|a, b| match (&a.coordinate, &b.coordinate) {
            (Some(ca), Some(cb)) => match compare_ordinal_paths(ca, cb) {
                Ordering::Equal => a.index.cmp(&b.index),
                ord => ord,
            },
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => a.index.cmp(&b.index),
        });
        pending
    }

    /// Deterministically drain all pending entries through `executor`, stopping at the
    /// first error and returning [`BurstDrainError`] with the count of unstarted entries.
    pub fn drain<F>(&self, mut executor: F) -> Result<usize, BurstDrainError>
    where
        F: FnMut(&EffectEntry) -> Result<(), String>,
    {
        let pending = self.pending_ordered();
        let total = pending.len();
        for (pos, entry) in pending.iter().enumerate() {
            if let Err(message) = executor(entry) {
                return Err(BurstDrainError {
                    entry_index: entry.index,
                    verb_name: entry.verb_name.clone(),
                    message,
                    remaining_count: total - pos - 1,
                });
            }
        }
        Ok(total)
    }
}

/// One observed read with a 1-based monotonic `clock`.
///
/// Pairing 1-based `read.clock` against 0-based `EffectEntry.enqueued_at_read_clock`
/// makes `read.clock > enqueued_at_read_clock` a tie-free fencepost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadEvent {
    pub path: ResourcePath,
    pub clock: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinate: Option<OrdinalPath>,
}

/// Tracks observed reads within a single run using a 1-based monotonic read clock.
#[derive(Debug, Clone, Default)]
pub struct ReadTracker {
    log: Vec<ReadEvent>,
}

impl ReadTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a read against `path`, returning its assigned 1-based clock value.
    pub fn record(&mut self, path: ResourcePath, coordinate: Option<OrdinalPath>) -> usize {
        let clock = self.log.len() + 1;
        self.log.push(ReadEvent {
            path,
            clock,
            coordinate,
        });
        clock
    }

    /// Current 0-based read clock (number of reads completed so far).
    pub fn clock(&self) -> usize {
        self.log.len()
    }

    pub fn log(&self) -> &[ReadEvent] {
        &self.log
    }
}

/// Teaching-door error returned when a deferred write would be observed by a later
/// (or concurrent unordered) overlapping read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadYourDeferredWriteError {
    pub effect_index: usize,
    pub verb_name: String,
    pub effect_path: ResourcePath,
    pub read_path: ResourcePath,
    pub read_clock: usize,
    pub enqueued_at_read_clock: usize,
}

impl fmt::Display for ReadYourDeferredWriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "read-your-write on deferred effect {} ({}): enqueued at read-clock {} writing {}, then read {} at read-clock {}",
            self.effect_index,
            self.verb_name,
            self.enqueued_at_read_clock,
            self.effect_path,
            self.read_path,
            self.read_clock
        )
    }
}

impl std::error::Error for ReadYourDeferredWriteError {}

/// Verify that no deferred effect's write paths overlap a subsequent or concurrent read.
///
/// Already-fired entries and entries without declared `resource_paths` are skipped.
pub fn check_read_write_guard(
    entries: &[EffectEntry],
    reads: &[ReadEvent],
) -> Result<(), ReadYourDeferredWriteError> {
    for entry in entries {
        if entry.fired || entry.resource_paths.is_empty() {
            continue;
        }
        for read in reads {
            let Some(effect_path) = entry.resource_paths.iter().find(|wp| paths_overlap(wp, &read.path))
            else {
                continue;
            };
            let violates = match (&entry.coordinate, &read.coordinate) {
                // Reject both causal-after and concurrent unordered reads under P18.
                (Some(effect_coord), Some(read_coord)) => {
                    !coordinate_precedes(read_coord, effect_coord)
                }
                _ => read.clock > entry.enqueued_at_read_clock,
            };
            if violates {
                return Err(ReadYourDeferredWriteError {
                    effect_index: entry.index,
                    verb_name: entry.verb_name.clone(),
                    effect_path: effect_path.clone(),
                    read_path: read.path.clone(),
                    read_clock: read.clock,
                    enqueued_at_read_clock: entry.enqueued_at_read_clock,
                });
            }
        }
    }
    Ok(())
}
