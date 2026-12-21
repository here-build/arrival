use crate::coreform::{CoreForm, content_hash_form, hash_value};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::Hash;

/// Monotonically advancing input revision number for Salsa-style red-green tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Revision(pub u64);

/// Cache observability matching `arrival-mercury`'s `sm.viewStats()` contract.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewStats {
    pub hits: u64,
    pub misses: u64,
    pub early_cutoffs: u64,
    pub revision: u64,
}

/// Stable cache key for a top-level form: prefers defined name so inserting or
/// reordering other forms does not invalidate unchanged named definitions.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FormKey {
    Named(String),
    Unnamed(usize),
}

/// Per-form metadata tracked across revisions for red-green invalidation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormRecord {
    pub index: usize,
    pub key: FormKey,
    pub content_hash: u64,
    pub changed_at: Revision,
}

struct MemoEntry<V> {
    value: V,
    input_hash: u64,
    output_hash: u64,
    verified_at: Revision,
    changed_at: Revision,
}

/// Single typed memo table implementing red-green verification with early cutoff.
///
/// Uses `RefCell` only around the private cache map so query methods may borrow `&self`;
/// borrows are never held while executing `compute`.
pub struct MemoTable<K, V> {
    entries: RefCell<BTreeMap<K, MemoEntry<V>>>,
}

impl<K, V> Default for MemoTable<K, V> {
    fn default() -> Self {
        Self {
            entries: RefCell::new(BTreeMap::new()),
        }
    }
}

impl<K, V> MemoTable<K, V>
where
    K: Ord + Clone,
    V: Clone + Hash,
{
    pub fn fetch(
        &self,
        key: &K,
        input_hash: u64,
        revision: Revision,
        stats: &QueryStats,
        compute: impl FnOnce() -> V,
    ) -> V {
        // Fast path: green hit at the same input hash.
        let cached = {
            let map = self.entries.borrow();
            map.get(key)
                .filter(|entry| entry.input_hash == input_hash)
                .map(|entry| (entry.value.clone(), entry.verified_at < revision))
        };
        if let Some((value, needs_upgrade)) = cached {
            if needs_upgrade {
                if let Some(mut_entry) = self.entries.borrow_mut().get_mut(key) {
                    mut_entry.verified_at = revision;
                }
            }
            stats.record_hit();
            return value;
        }

        // Miss: recompute outside any RefCell borrow.
        let value = compute();
        let output_hash = hash_value(&value);
        stats.record_miss();

        let mut map = self.entries.borrow_mut();
        let changed_at = match map.get(key) {
            Some(prev) if prev.output_hash == output_hash => {
                stats.record_early_cutoff();
                prev.changed_at
            }
            _ => revision,
        };
        map.insert(
            key.clone(),
            MemoEntry {
                value: value.clone(),
                input_hash,
                output_hash,
                verified_at: revision,
                changed_at,
            },
        );
        value
    }

    pub fn changed_at(&self, key: &K) -> Option<Revision> {
        self.entries.borrow().get(key).map(|e| e.changed_at)
    }

    pub fn retain_keys(&self, live: &BTreeSet<K>) {
        self.entries.borrow_mut().retain(|k, _| live.contains(k));
    }

    pub fn clear(&self) {
        self.entries.borrow_mut().clear();
    }
}

/// Interior-mutable counters for `ViewStats` behind `&self` queries.
pub struct QueryStats {
    hits: Cell<u64>,
    misses: Cell<u64>,
    early_cutoffs: Cell<u64>,
}

impl Default for QueryStats {
    fn default() -> Self {
        Self {
            hits: Cell::new(0),
            misses: Cell::new(0),
            early_cutoffs: Cell::new(0),
        }
    }
}

impl QueryStats {
    pub fn record_hit(&self) {
        self.hits.set(self.hits.get() + 1);
    }

    pub fn record_miss(&self) {
        self.misses.set(self.misses.get() + 1);
    }

    pub fn record_early_cutoff(&self) {
        self.early_cutoffs.set(self.early_cutoffs.get() + 1);
    }

    pub fn snapshot(&self, revision: Revision) -> ViewStats {
        ViewStats {
            hits: self.hits.get(),
            misses: self.misses.get(),
            early_cutoffs: self.early_cutoffs.get(),
            revision: revision.0,
        }
    }

    pub fn reset(&self) {
        self.hits.set(0);
        self.misses.set(0);
        self.early_cutoffs.set(0);
    }
}

/// Lightweight per-form summary cached inside `QueryDb`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormWireframeSummary {
    pub has_source: bool,
    pub has_sink: bool,
    pub has_fan: bool,
    pub has_opaque: bool,
    pub pure_mux_candidates: usize,
    pub port_coupled: bool,
}

/// Zero-macro Salsa-style red-green query database backing `SchemeSemanticModel`.
pub struct QueryDb {
    revision: Revision,
    manifest_hash: u64,
    manifest_changed_at: Revision,
    forms: Vec<FormRecord>,
    changed_indices: Vec<usize>,
    stats: QueryStats,
    pub(crate) form_refs_cache: MemoTable<FormKey, BTreeSet<String>>,
    pub(crate) form_effect_cache: MemoTable<FormKey, bool>,
    pub(crate) form_wireframe_cache: MemoTable<FormKey, FormWireframeSummary>,
}

impl QueryDb {
    pub fn new(forms: &[CoreForm], manifest_hash: u64) -> Self {
        let rev = Revision(1);
        let records = build_form_records(forms, &BTreeMap::new(), rev);
        let changed_indices: Vec<usize> = (0..records.len()).collect();
        Self {
            revision: rev,
            manifest_hash,
            manifest_changed_at: rev,
            forms: records,
            changed_indices,
            stats: QueryStats::default(),
            form_refs_cache: MemoTable::default(),
            form_effect_cache: MemoTable::default(),
            form_wireframe_cache: MemoTable::default(),
        }
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    pub fn manifest_hash(&self) -> u64 {
        self.manifest_hash
    }

    pub fn manifest_changed_at(&self) -> Revision {
        self.manifest_changed_at
    }

    pub fn form_records(&self) -> &[FormRecord] {
        &self.forms
    }

    pub fn form_record(&self, index: usize) -> Option<&FormRecord> {
        self.forms.get(index)
    }

    pub fn changed_indices(&self) -> &[usize] {
        &self.changed_indices
    }

    pub fn view_stats(&self) -> ViewStats {
        self.stats.snapshot(self.revision)
    }

    pub fn reset_view_stats(&self) {
        self.stats.reset();
    }

    pub fn stats(&self) -> &QueryStats {
        &self.stats
    }

    /// Updates top-level form fingerprints, advancing `revision` and marking only
    /// modified/new forms red while keeping unchanged forms green.
    pub fn update_forms(&mut self, forms: &[CoreForm]) {
        let next_rev = Revision(self.revision.0 + 1);
        let mut prev_map: BTreeMap<FormKey, (u64, Revision)> = BTreeMap::new();
        for rec in &self.forms {
            prev_map.insert(rec.key.clone(), (rec.content_hash, rec.changed_at));
        }

        let new_records = build_form_records(forms, &prev_map, next_rev);
        let mut changed = Vec::new();
        let mut live_keys = BTreeSet::new();

        for rec in &new_records {
            live_keys.insert(rec.key.clone());
            if rec.changed_at == next_rev {
                changed.push(rec.index);
            }
        }

        self.revision = next_rev;
        self.forms = new_records;
        self.changed_indices = changed;

        // Drop cache entries for removed forms so memory never leaks across edits.
        self.form_refs_cache.retain_keys(&live_keys);
        self.form_effect_cache.retain_keys(&live_keys);
        self.form_wireframe_cache.retain_keys(&live_keys);
    }

    /// Updates the capability manifest hash; clears manifest-dependent caches only if changed.
    pub fn update_manifest_hash(&mut self, new_hash: u64) {
        if new_hash == self.manifest_hash {
            return;
        }
        let next_rev = Revision(self.revision.0 + 1);
        self.revision = next_rev;
        self.manifest_hash = new_hash;
        self.manifest_changed_at = next_rev;
    }

    /// Input hash combining a form's structural hash with the active manifest hash.
    pub fn form_with_manifest_hash(&self, index: usize) -> Option<(FormKey, u64)> {
        let rec = self.forms.get(index)?;
        let combined = hash_value(&(rec.content_hash, self.manifest_hash));
        Some((rec.key.clone(), combined))
    }

    /// Combined fingerprint of all top-level forms and manifest.
    pub fn whole_program_hash(&self) -> u64 {
        let pairs: Vec<(usize, u64)> = self
            .forms
            .iter()
            .map(|r| (r.index, r.content_hash))
            .collect();
        hash_value(&(pairs, self.manifest_hash))
    }
}

fn build_form_records(
    forms: &[CoreForm],
    prev: &BTreeMap<FormKey, (u64, Revision)>,
    current_rev: Revision,
) -> Vec<FormRecord> {
    let mut seen_names: BTreeMap<String, usize> = BTreeMap::new();
    let mut records = Vec::with_capacity(forms.len());

    for (index, form) in forms.iter().enumerate() {
        let key = match form.define_name() {
            Some(name) => {
                let count = seen_names.entry(name.to_string()).or_insert(0);
                let k = if *count == 0 {
                    FormKey::Named(name.to_string())
                } else {
                    FormKey::Named(format!("{name}#{count}"))
                };
                *count += 1;
                k
            }
            None => FormKey::Unnamed(index),
        };
        let content_hash = content_hash_form(form);
        let changed_at = match prev.get(&key) {
            Some(&(old_hash, old_rev)) if old_hash == content_hash => old_rev,
            _ => current_rev,
        };
        records.push(FormRecord {
            index,
            key,
            content_hash,
            changed_at,
        });
    }

    records
}
