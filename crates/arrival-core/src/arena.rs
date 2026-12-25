//! Arena storage for Arrival Scheme values:
//! - [`ValueArena`]: shared storage with symbol interner, provenance table,
//!   `ExtensionTable<OriginId, ExtEntry>`, `OriginReadCache<(OriginId, SymbolId), ValueId>`,
//!   and datum-label `tie_knot` support.
//! - [`WireScratchArena`]: per-message scratch arena with `O(1)` `reset()` and
//!   `promote_to(&mut SessionSlab)`.
//! - [`SessionSlab`]: durable epoch-framed slab for a session / run.

use crate::error::ArrivalError;
use crate::extension::{BASE_EXT_TAG, ExtEntry, ExtTag, HostHandle};
use crate::numbers::{AExact, AInexact};
use crate::provenance::{EMPTY_PROVENANCE, ProvSetId, ProvTable};
use crate::value::{
    LambdaValue, NativeProcValue, OriginId, SymbolId, ValueFlags, ValueId, ValueKind, ValuePayload,
    ValueSlot,
};
use arrival_syntax::Span;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

/// Fast non-cryptographic hasher tuned for compact integer keys (`u32`, `u64`, `(u32, u32)`).
#[derive(Default)]
pub struct FastIntHasher(u64);

impl Hasher for FastIntHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for &b in bytes {
            h = (h ^ u64::from(b)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
        self.0 = h;
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0 ^ u64::from(i)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

/// [`BuildHasher`] for [`FastIntHasher`].
#[derive(Debug, Default, Clone, Copy)]
pub struct FastIntBuildHasher;

impl BuildHasher for FastIntBuildHasher {
    type Hasher = FastIntHasher;

    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        FastIntHasher(0)
    }
}

/// `HashMap` specialized with [`FastIntBuildHasher`] for internal integer-ID tables.
pub type FastIntMap<K, V> = HashMap<K, V, FastIntBuildHasher>;

/// Bidirectional intern table mapping symbol/keyword text to compact [`SymbolId`]s.
#[derive(Debug, Default, Clone)]
pub struct SymbolInterner {
    strings: Vec<Arc<str>>,
    by_name: HashMap<Arc<str>, SymbolId>,
}

impl SymbolInterner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn intern(&mut self, name: &str) -> SymbolId {
        if let Some(&id) = self.by_name.get(name) {
            return id;
        }
        let id = SymbolId(u32::try_from(self.strings.len()).expect("SymbolInterner overflow"));
        let shared: Arc<str> = Arc::from(name);
        self.strings.push(Arc::clone(&shared));
        self.by_name.insert(shared, id);
        id
    }

    pub fn get(&self, id: SymbolId) -> Option<&str> {
        self.strings.get(id.0 as usize).map(AsRef::as_ref)
    }

    pub fn lookup(&self, name: &str) -> Option<SymbolId> {
        self.by_name.get(name).copied()
    }

    pub fn len(&self) -> usize {
        self.strings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }

    pub fn clear(&mut self) {
        self.strings.clear();
        self.by_name.clear();
    }
}

/// Sidecar memoization cache for lazy `AJSObject` / `HostObject` field reads keyed by
/// `(OriginId, SymbolId)`.
pub type OriginReadCache = FastIntMap<(OriginId, SymbolId), ValueId>;

/// Sidecar extension metadata table keyed by `OriginId`.
///
/// Keying by `OriginId` means `with_provenance` clones automatically inherit both
/// `ExtTag` and `ExtPayload` with zero copying or monkey-patching.
pub type ExtensionTable = FastIntMap<OriginId, ExtEntry>;

/// Snapshot marker recorded when sealing an epoch inside [`SessionSlab`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EpochFrame {
    pub epoch_id: u32,
    pub slot_mark: usize,
    pub string_mark: usize,
    pub value_pool_mark: usize,
    pub byte_pool_mark: usize,
    pub dict_mark: usize,
    pub lambda_mark: usize,
    pub native_mark: usize,
    pub origin_mark: u32,
}

const SINGLETON_COUNT: usize = 5;

/// Core arena storing all Scheme values, interned symbols, provenance sets, and sidecars.
#[derive(Debug, Clone)]
pub struct ValueArena {
    slots: Vec<ValueSlot>,
    strings: Vec<String>,
    value_pool: Vec<ValueId>,
    byte_pool: Vec<u8>,
    dict_entries: Vec<(ValueId, ValueId)>,
    lambdas: Vec<LambdaValue>,
    native_procs: Vec<NativeProcValue>,
    symbols: SymbolInterner,
    keyword_cache: FastIntMap<SymbolId, ValueId>,
    pub prov: ProvTable,
    extensions: ExtensionTable,
    origin_read_cache: OriginReadCache,
    next_origin: u32,
}

impl Default for ValueArena {
    fn default() -> Self {
        Self::new()
    }
}

impl ValueArena {
    pub const NIL_ID: ValueId = ValueId(0);
    pub const TRUE_ID: ValueId = ValueId(1);
    pub const FALSE_ID: ValueId = ValueId(2);
    pub const VOID_ID: ValueId = ValueId(3);
    pub const EOF_ID: ValueId = ValueId(4);

    pub fn new() -> Self {
        let mut arena = Self {
            slots: Vec::with_capacity(64),
            strings: Vec::new(),
            value_pool: Vec::new(),
            byte_pool: Vec::new(),
            dict_entries: Vec::new(),
            lambdas: Vec::new(),
            native_procs: Vec::new(),
            symbols: SymbolInterner::new(),
            keyword_cache: HashMap::with_hasher(FastIntBuildHasher),
            prov: ProvTable::new(),
            extensions: HashMap::with_hasher(FastIntBuildHasher),
            origin_read_cache: HashMap::with_hasher(FastIntBuildHasher),
            next_origin: 0,
        };
        let nil_id = arena.push_slot(ValuePayload::Nil, EMPTY_PROVENANCE, None, ValueFlags::NONE);
        let true_id =
            arena.push_slot(ValuePayload::Bool(true), EMPTY_PROVENANCE, None, ValueFlags::NONE);
        let false_id =
            arena.push_slot(ValuePayload::Bool(false), EMPTY_PROVENANCE, None, ValueFlags::NONE);
        let void_id = arena.push_slot(ValuePayload::Void, EMPTY_PROVENANCE, None, ValueFlags::NONE);
        let eof_id = arena.push_slot(ValuePayload::Eof, EMPTY_PROVENANCE, None, ValueFlags::NONE);
        debug_assert_eq!(nil_id, Self::NIL_ID);
        debug_assert_eq!(true_id, Self::TRUE_ID);
        debug_assert_eq!(false_id, Self::FALSE_ID);
        debug_assert_eq!(void_id, Self::VOID_ID);
        debug_assert_eq!(eof_id, Self::EOF_ID);
        debug_assert_eq!(arena.slots.len(), SINGLETON_COUNT);
        arena
    }

    pub const fn nil(&self) -> ValueId {
        Self::NIL_ID
    }

    pub const fn bool_val(&self, v: bool) -> ValueId {
        if v { Self::TRUE_ID } else { Self::FALSE_ID }
    }

    pub const fn void(&self) -> ValueId {
        Self::VOID_ID
    }

    pub const fn eof(&self) -> ValueId {
        Self::EOF_ID
    }

    #[inline]
    pub const fn is_canonical_singleton(id: ValueId) -> bool {
        matches!(
            id,
            Self::NIL_ID | Self::TRUE_ID | Self::FALSE_ID | Self::VOID_ID | Self::EOF_ID
        )
    }

    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    fn alloc_origin(&mut self) -> OriginId {
        let id = OriginId(self.next_origin);
        self.next_origin = self.next_origin.checked_add(1).expect("OriginId overflow");
        id
    }

    fn push_slot(
        &mut self,
        payload: ValuePayload,
        prov: ProvSetId,
        span: Option<Span>,
        flags: u16,
    ) -> ValueId {
        let origin = self.alloc_origin();
        let id = ValueId(u32::try_from(self.slots.len()).expect("ValueArena slot overflow"));
        let mut slot = ValueSlot::new(origin, payload);
        slot.prov = prov;
        slot.span = span;
        slot.flags = flags;
        self.slots.push(slot);
        id
    }

    pub fn intern_symbol(&mut self, name: &str) -> SymbolId {
        self.symbols.intern(name)
    }

    pub fn lookup_symbol(&self, name: &str) -> Option<SymbolId> {
        self.symbols.lookup(name)
    }

    pub fn symbol_name(&self, id: SymbolId) -> &str {
        self.symbols
            .get(id)
            .expect("SymbolId belongs to this ValueArena")
    }

    pub fn alloc_exact(&mut self, val: AExact) -> ValueId {
        self.push_slot(ValuePayload::Exact(val), EMPTY_PROVENANCE, None, ValueFlags::NONE)
    }

    pub fn alloc_inexact(&mut self, val: AInexact) -> ValueId {
        self.push_slot(ValuePayload::Inexact(val), EMPTY_PROVENANCE, None, ValueFlags::NONE)
    }

    pub fn alloc_char(&mut self, ch: char) -> ValueId {
        self.push_slot(ValuePayload::Char(ch), EMPTY_PROVENANCE, None, ValueFlags::NONE)
    }

    pub fn alloc_bool_fresh(&mut self, v: bool) -> ValueId {
        self.push_slot(ValuePayload::Bool(v), EMPTY_PROVENANCE, None, ValueFlags::NONE)
    }

    pub fn alloc_symbol(&mut self, name: &str) -> ValueId {
        let sym = self.intern_symbol(name);
        self.push_slot(ValuePayload::Symbol(sym), EMPTY_PROVENANCE, None, ValueFlags::NONE)
    }

    pub fn alloc_symbol_id(&mut self, sym: SymbolId) -> ValueId {
        self.push_slot(ValuePayload::Symbol(sym), EMPTY_PROVENANCE, None, ValueFlags::NONE)
    }

    pub fn alloc_keyword(&mut self, name: &str) -> ValueId {
        let sym = self.intern_symbol(name);
        self.alloc_keyword_id(sym)
    }

    pub fn alloc_keyword_id(&mut self, sym: SymbolId) -> ValueId {
        if let Some(&id) = self.keyword_cache.get(&sym) {
            return id;
        }
        let id = self.push_slot(ValuePayload::Keyword(sym), EMPTY_PROVENANCE, None, ValueFlags::NONE);
        self.keyword_cache.insert(sym, id);
        id
    }

    /// Allocate a fresh (non-cached) keyword slot for callers that subsequently attach
    /// source spans, flags, or extensions in-place.
    pub fn alloc_keyword_fresh(&mut self, name: &str) -> ValueId {
        let sym = self.intern_symbol(name);
        self.push_slot(ValuePayload::Keyword(sym), EMPTY_PROVENANCE, None, ValueFlags::NONE)
    }

    pub fn alloc_kernel_keyword(&mut self, name: &str) -> ValueId {
        let sym = self.intern_symbol(name);
        self.push_slot(
            ValuePayload::KernelKeyword(sym),
            EMPTY_PROVENANCE,
            None,
            ValueFlags::NONE,
        )
    }

    pub fn alloc_kernel_keyword_id(&mut self, sym: SymbolId) -> ValueId {
        self.push_slot(
            ValuePayload::KernelKeyword(sym),
            EMPTY_PROVENANCE,
            None,
            ValueFlags::NONE,
        )
    }

    pub fn alloc_string(&mut self, s: impl Into<String>) -> ValueId {
        let idx = u32::try_from(self.strings.len()).expect("string pool overflow");
        self.strings.push(s.into());
        self.push_slot(ValuePayload::String(idx), EMPTY_PROVENANCE, None, ValueFlags::NONE)
    }

    pub fn cons(&mut self, car: ValueId, cdr: ValueId) -> ValueId {
        self.push_slot(
            ValuePayload::Pair { car, cdr },
            EMPTY_PROVENANCE,
            None,
            ValueFlags::NONE,
        )
    }

    pub fn alloc_list(&mut self, items: &[ValueId]) -> ValueId {
        self.alloc_improper_list(items, Self::NIL_ID)
    }

    pub fn alloc_improper_list(&mut self, items: &[ValueId], tail: ValueId) -> ValueId {
        let mut acc = tail;
        for &item in items.iter().rev() {
            acc = self.cons(item, acc);
        }
        acc
    }

    pub fn alloc_vector(&mut self, elems: &[ValueId], flags: u16) -> ValueId {
        let start = u32::try_from(self.value_pool.len()).expect("vector pool overflow");
        let len = u32::try_from(elems.len()).expect("vector len overflow");
        self.value_pool.extend_from_slice(elems);
        self.push_slot(
            ValuePayload::Vector { start, len },
            EMPTY_PROVENANCE,
            None,
            flags,
        )
    }

    pub fn alloc_bytevector(&mut self, bytes: &[u8]) -> ValueId {
        let start = u32::try_from(self.byte_pool.len()).expect("bytevector pool overflow");
        let len = u32::try_from(bytes.len()).expect("bytevector len overflow");
        self.byte_pool.extend_from_slice(bytes);
        self.push_slot(
            ValuePayload::Bytevector { start, len },
            EMPTY_PROVENANCE,
            None,
            ValueFlags::NONE,
        )
    }

    pub fn alloc_dict(&mut self, entries: &[(ValueId, ValueId)], flags: u16) -> ValueId {
        let start = u32::try_from(self.dict_entries.len()).expect("dict pool overflow");
        let len = u32::try_from(entries.len()).expect("dict len overflow");
        self.dict_entries.extend_from_slice(entries);
        self.push_slot(
            ValuePayload::Dict { start, len },
            EMPTY_PROVENANCE,
            None,
            flags,
        )
    }

    pub fn alloc_lambda(&mut self, lambda: LambdaValue) -> ValueId {
        let idx = u32::try_from(self.lambdas.len()).expect("lambda pool overflow");
        self.lambdas.push(lambda);
        self.push_slot(ValuePayload::Lambda(idx), EMPTY_PROVENANCE, None, ValueFlags::NONE)
    }

    pub fn alloc_native_proc(&mut self, proc_val: NativeProcValue) -> ValueId {
        let idx = u32::try_from(self.native_procs.len()).expect("native proc pool overflow");
        self.native_procs.push(proc_val);
        self.push_slot(
            ValuePayload::NativeProc(idx),
            EMPTY_PROVENANCE,
            None,
            ValueFlags::NONE,
        )
    }

    pub fn alloc_host_proc(&mut self, handle: HostHandle) -> ValueId {
        self.push_slot(
            ValuePayload::HostProc(handle),
            EMPTY_PROVENANCE,
            None,
            ValueFlags::NONE,
        )
    }

    pub fn alloc_host_object(&mut self, handle: HostHandle) -> ValueId {
        self.push_slot(
            ValuePayload::HostObject(handle),
            EMPTY_PROVENANCE,
            None,
            ValueFlags::NONE,
        )
    }

    pub fn alloc_host_array(&mut self, handle: HostHandle) -> ValueId {
        self.push_slot(
            ValuePayload::HostArray(handle),
            EMPTY_PROVENANCE,
            None,
            ValueFlags::NONE,
        )
    }

    pub fn alloc_opaque_handle(&mut self, handle: HostHandle) -> ValueId {
        self.push_slot(
            ValuePayload::OpaqueHandle(handle),
            EMPTY_PROVENANCE,
            None,
            ValueFlags::NONE,
        )
    }

    /// Allocate a placeholder slot for datum-label `#0=` forward references.
    /// Pair with [`Self::tie_knot`] once the labeled datum is constructed.
    pub fn alloc_placeholder(&mut self) -> ValueId {
        self.push_slot(ValuePayload::Nil, EMPTY_PROVENANCE, None, ValueFlags::NONE)
    }

    /// P2's named mutation door: tie a `#0=` cycle knot in-place on `placeholder`.
    ///
    /// Keeps `placeholder`'s `ValueId` and `OriginId` intact so every `#0#` reference
    /// immediately sees the completed target structure.
    pub fn tie_knot(&mut self, placeholder: ValueId, target: ValueId) {
        if placeholder == target {
            return;
        }
        let tgt = self.slots[target.0 as usize];
        let origin = self.slots[placeholder.0 as usize].origin;
        self.slots[placeholder.0 as usize] = tgt;
        self.slots[placeholder.0 as usize].origin = origin;
        if let Some(ext) = self.extensions.get(&tgt.origin).cloned() {
            self.extensions.insert(origin, ext);
        }
    }

    /// Immutable provenance re-stamp (P2 & Ruling 2b).
    ///
    /// Mints a new `ValueId` slot carrying `new_prov` while preserving `origin`,
    /// `ext_tag`, `flags`, `span`, `site_id`, and `payload`. Because `origin` is
    /// unchanged:
    /// - `ExtensionTable` lookup preserves `ExtTag` + `ExtPayload` automatically.
    /// - `eq?` returns `true` between the original and its `with_provenance` clone.
    #[must_use = "with_provenance mints a new ValueId; ignoring the return value drops provenance"]
    pub fn with_provenance(&mut self, id: ValueId, new_prov: ProvSetId) -> ValueId {
        let mut slot = self.slots[id.0 as usize];
        slot.prov = new_prov;
        let new_id = ValueId(u32::try_from(self.slots.len()).expect("ValueArena slot overflow"));
        self.slots.push(slot);
        new_id
    }

    /// Merge `added_prov` additively into `id`'s provenance set (P11) and return a new slot
    /// (or `id` unchanged when already subsumed).
    #[must_use = "merge_provenance may mint a new ValueId; ignoring the return value drops provenance"]
    pub fn merge_provenance(&mut self, id: ValueId, added_prov: ProvSetId) -> ValueId {
        let own = self.slots[id.0 as usize].prov;
        let merged = self.prov.union(own, added_prov);
        if merged == own {
            id
        } else {
            self.with_provenance(id, merged)
        }
    }

    /// Attach a source `Span` on a freshly parsed slot or mutate flags/site_id during build phases.
    pub fn set_span(&mut self, id: ValueId, span: Span) {
        self.slots[id.0 as usize].span = Some(span);
    }

    pub fn set_flags(&mut self, id: ValueId, flags: u16) {
        self.slots[id.0 as usize].flags = flags;
    }

    pub fn add_flags(&mut self, id: ValueId, flags: u16) {
        self.slots[id.0 as usize].flags |= flags;
    }

    pub fn set_site_id(&mut self, id: ValueId, site_id: u32) {
        self.slots[id.0 as usize].site_id = Some(site_id);
    }

    /// Attach a `ValueExtension` entry to `id`'s `OriginId` and stamp its `ext_tag`.
    pub fn attach_extension(&mut self, id: ValueId, entry: ExtEntry) {
        let slot = &mut self.slots[id.0 as usize];
        slot.ext_tag = entry.tag;
        let origin = slot.origin;
        self.extensions.insert(origin, entry);
    }

    /// Look up the extension entry attached to `id`'s `OriginId`.
    pub fn extension_of(&self, id: ValueId) -> Option<&ExtEntry> {
        let origin = self.slots[id.0 as usize].origin;
        self.extensions.get(&origin)
    }

    pub fn cache_origin_field(&mut self, origin: OriginId, field: SymbolId, value: ValueId) {
        self.origin_read_cache.insert((origin, field), value);
    }

    pub fn get_cached_origin_field(&self, origin: OriginId, field: SymbolId) -> Option<ValueId> {
        self.origin_read_cache.get(&(origin, field)).copied()
    }

    pub fn slot(&self, id: ValueId) -> &ValueSlot {
        &self.slots[id.0 as usize]
    }

    pub fn kind(&self, id: ValueId) -> ValueKind {
        self.slots[id.0 as usize].kind()
    }

    pub fn origin(&self, id: ValueId) -> OriginId {
        self.slots[id.0 as usize].origin
    }

    pub fn prov(&self, id: ValueId) -> ProvSetId {
        self.slots[id.0 as usize].prov
    }

    pub fn span(&self, id: ValueId) -> Option<Span> {
        self.slots[id.0 as usize].span
    }

    pub fn site_id(&self, id: ValueId) -> Option<u32> {
        self.slots[id.0 as usize].site_id
    }

    pub fn flags(&self, id: ValueId) -> u16 {
        self.slots[id.0 as usize].flags
    }

    pub fn ext_tag(&self, id: ValueId) -> ExtTag {
        self.slots[id.0 as usize].ext_tag
    }

    pub fn as_bool(&self, id: ValueId) -> Option<bool> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::Bool(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_exact(&self, id: ValueId) -> Option<AExact> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::Exact(e) => Some(e),
            _ => None,
        }
    }

    pub fn as_inexact(&self, id: ValueId) -> Option<AInexact> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::Inexact(i) => Some(i),
            _ => None,
        }
    }

    pub fn as_char(&self, id: ValueId) -> Option<char> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::Char(c) => Some(c),
            _ => None,
        }
    }

    pub fn as_symbol(&self, id: ValueId) -> Option<SymbolId> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::Symbol(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_keyword(&self, id: ValueId) -> Option<SymbolId> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::Keyword(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_kernel_keyword(&self, id: ValueId) -> Option<SymbolId> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::KernelKeyword(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_string(&self, id: ValueId) -> Option<&str> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::String(idx) => Some(self.strings[idx as usize].as_str()),
            _ => None,
        }
    }

    pub fn as_pair(&self, id: ValueId) -> Option<(ValueId, ValueId)> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::Pair { car, cdr } => Some((car, cdr)),
            _ => None,
        }
    }

    pub fn as_vector(&self, id: ValueId) -> Option<&[ValueId]> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::Vector { start, len } => {
                let s = start as usize;
                let e = s + len as usize;
                Some(&self.value_pool[s..e])
            }
            _ => None,
        }
    }

    pub fn as_bytevector(&self, id: ValueId) -> Option<&[u8]> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::Bytevector { start, len } => {
                let s = start as usize;
                let e = s + len as usize;
                Some(&self.byte_pool[s..e])
            }
            _ => None,
        }
    }

    pub fn as_dict(&self, id: ValueId) -> Option<&[(ValueId, ValueId)]> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::Dict { start, len } => {
                let s = start as usize;
                let e = s + len as usize;
                Some(&self.dict_entries[s..e])
            }
            _ => None,
        }
    }

    pub fn as_lambda(&self, id: ValueId) -> Option<&LambdaValue> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::Lambda(idx) => Some(&self.lambdas[idx as usize]),
            _ => None,
        }
    }

    pub fn as_native_proc(&self, id: ValueId) -> Option<&NativeProcValue> {
        match self.slots[id.0 as usize].payload {
            ValuePayload::NativeProc(idx) => Some(&self.native_procs[idx as usize]),
            _ => None,
        }
    }

    /// Return `true` if `head` is a finite proper list (ends in `Nil` with no cycles).
    /// Uses Floyd's tortoise-and-hare algorithm with zero heap allocation.
    pub fn is_proper_list(&self, head: ValueId) -> bool {
        let mut hare = head;
        let mut tortoise = head;
        let mut step_tortoise = false;
        while let Some((_, cdr)) = self.as_pair(hare) {
            hare = cdr;
            if step_tortoise {
                if let Some((_, t_cdr)) = self.as_pair(tortoise) {
                    tortoise = t_cdr;
                }
                if self.origin(hare) == self.origin(tortoise) {
                    return false;
                }
            }
            step_tortoise = !step_tortoise;
        }
        matches!(self.slot(hare).payload, ValuePayload::Nil)
    }

    /// Collect a proper or improper list into `(items, tail)` using Floyd's tortoise-and-hare
    /// cycle detection (zero `HashSet` allocation).
    pub fn split_list(&self, head: ValueId) -> (Vec<ValueId>, ValueId) {
        let mut items = Vec::new();
        let mut hare = head;
        let mut tortoise = head;
        let mut step_tortoise = false;
        while let Some((car, cdr)) = self.as_pair(hare) {
            items.push(car);
            hare = cdr;
            if step_tortoise {
                if let Some((_, t_cdr)) = self.as_pair(tortoise) {
                    tortoise = t_cdr;
                }
                if self.origin(hare) == self.origin(tortoise) {
                    // Phase 2: locate exact cycle entry `mu` and period `lambda`.
                    let mut entry = head;
                    let mut mu = 0usize;
                    while self.origin(entry) != self.origin(hare) {
                        entry = self.as_pair(entry).unwrap().1;
                        hare = self.as_pair(hare).unwrap().1;
                        mu += 1;
                    }
                    let mut cur = self.as_pair(entry).unwrap().1;
                    let mut lambda = 1usize;
                    while self.origin(cur) != self.origin(entry) {
                        cur = self.as_pair(cur).unwrap().1;
                        lambda += 1;
                    }
                    items.truncate(mu + lambda);
                    return (items, entry);
                }
            }
            step_tortoise = !step_tortoise;
        }
        (items, hare)
    }

    /// R7RS `eq?` obeying Ruling 2b: `.origin` identity is preserved across `with_provenance`
    /// clones so provenance stamping never breaks pointer identity.
    pub fn eq(&self, a: ValueId, b: ValueId) -> bool {
        if a == b {
            return true;
        }
        let sa = self.slot(a);
        let sb = self.slot(b);
        if sa.origin == sb.origin {
            return true;
        }
        match (sa.payload, sb.payload) {
            (ValuePayload::Nil, ValuePayload::Nil)
            | (ValuePayload::Void, ValuePayload::Void)
            | (ValuePayload::Eof, ValuePayload::Eof) => true,
            (ValuePayload::Bool(x), ValuePayload::Bool(y)) => x == y,
            (ValuePayload::Char(x), ValuePayload::Char(y)) => x == y,
            (ValuePayload::Exact(x), ValuePayload::Exact(y)) => x == y,
            (ValuePayload::Symbol(x), ValuePayload::Symbol(y)) => x == y,
            (ValuePayload::Keyword(x), ValuePayload::Keyword(y)) => x == y,
            (ValuePayload::KernelKeyword(x), ValuePayload::KernelKeyword(y)) => x == y,
            (ValuePayload::HostProc(x), ValuePayload::HostProc(y))
            | (ValuePayload::HostObject(x), ValuePayload::HostObject(y))
            | (ValuePayload::HostArray(x), ValuePayload::HostArray(y))
            | (ValuePayload::OpaqueHandle(x), ValuePayload::OpaqueHandle(y)) => {
                x.realm_id == y.realm_id && x.handle_id == y.handle_id
            }
            _ => false,
        }
    }

    /// R7RS `eqv?` obeying Ruling 2b and `numbers.md` (exact != inexact, `NaN == NaN`, `+0.0 != -0.0`).
    pub fn eqv(&self, a: ValueId, b: ValueId) -> bool {
        if self.eq(a, b) {
            return true;
        }
        match (self.slot(a).payload, self.slot(b).payload) {
            (ValuePayload::Exact(x), ValuePayload::Exact(y)) => x == y,
            (ValuePayload::Inexact(x), ValuePayload::Inexact(y)) => x.eqv(y),
            (ValuePayload::Char(x), ValuePayload::Char(y)) => x == y,
            _ => false,
        }
    }

    /// Co-inductive R7RS `equal?` that terminates on cyclic `#0=` graphs and preserves
    /// exact vs inexact separation (`(equal? 1 1.0)` is `false`).
    pub fn equal(&self, a: ValueId, b: ValueId) -> bool {
        if self.eqv(a, b) {
            return true;
        }
        match (self.slot(a).payload, self.slot(b).payload) {
            (ValuePayload::String(ix), ValuePayload::String(iy)) => {
                return self.strings[ix as usize] == self.strings[iy as usize];
            }
            (
                ValuePayload::Bytevector { start: sx0, len: lx },
                ValuePayload::Bytevector { start: sy0, len: ly },
            ) => {
                return lx == ly
                    && self.byte_pool[sx0 as usize..(sx0 + lx) as usize]
                        == self.byte_pool[sy0 as usize..(sy0 + ly) as usize];
            }
            (ValuePayload::Pair { .. }, ValuePayload::Pair { .. })
            | (ValuePayload::Vector { .. }, ValuePayload::Vector { .. })
            | (ValuePayload::Dict { .. }, ValuePayload::Dict { .. }) => {}
            _ => return false,
        }

        let mut seen: HashSet<(OriginId, OriginId)> = HashSet::new();
        let mut stack = vec![(a, b)];

        while let Some((x, y)) = stack.pop() {
            if self.eqv(x, y) {
                continue;
            }
            let sx = self.slot(x);
            let sy = self.slot(y);
            let key = if sx.origin <= sy.origin {
                (sx.origin, sy.origin)
            } else {
                (sy.origin, sx.origin)
            };
            if !seen.insert(key) {
                continue;
            }
            match (sx.payload, sy.payload) {
                (ValuePayload::String(ix), ValuePayload::String(iy)) => {
                    if self.strings[ix as usize] != self.strings[iy as usize] {
                        return false;
                    }
                }
                (
                    ValuePayload::Bytevector { start: sx0, len: lx },
                    ValuePayload::Bytevector { start: sy0, len: ly },
                ) => {
                    if lx != ly {
                        return false;
                    }
                    let bx = &self.byte_pool[sx0 as usize..(sx0 + lx) as usize];
                    let by = &self.byte_pool[sy0 as usize..(sy0 + ly) as usize];
                    if bx != by {
                        return false;
                    }
                }
                (
                    ValuePayload::Pair { car: cx, cdr: dx },
                    ValuePayload::Pair { car: cy, cdr: dy },
                ) => {
                    stack.push((dx, dy));
                    stack.push((cx, cy));
                }
                (
                    ValuePayload::Vector { start: sx0, len: lx },
                    ValuePayload::Vector { start: sy0, len: ly },
                ) => {
                    if lx != ly {
                        return false;
                    }
                    for i in 0..lx as usize {
                        stack.push((
                            self.value_pool[sx0 as usize + i],
                            self.value_pool[sy0 as usize + i],
                        ));
                    }
                }
                (
                    ValuePayload::Dict { start: sx0, len: lx },
                    ValuePayload::Dict { start: sy0, len: ly },
                ) => {
                    if lx != ly {
                        return false;
                    }
                    let ex = &self.dict_entries[sx0 as usize..(sx0 + lx) as usize];
                    let ey = &self.dict_entries[sy0 as usize..(sy0 + ly) as usize];
                    let mut used = vec![false; ey.len()];
                    for (kx, vx) in ex {
                        let matched = ey
                            .iter()
                            .enumerate()
                            .find(|(idx, (ky, _))| !used[*idx] && self.equal(*kx, *ky));
                        let Some((idx, (_, vy))) = matched else {
                            return false;
                        };
                        used[idx] = true;
                        stack.push((*vx, *vy));
                    }
                }
                _ => return false,
            }
        }
        true
    }

    /// Cycle-safe human-readable Scheme formatter (useful for errors, traces, and tests).
    pub fn format_datum(&self, id: ValueId) -> String {
        let mut out = String::new();
        let mut active = HashSet::new();
        self.fmt_into(id, &mut out, &mut active);
        out
    }

    fn fmt_into(&self, id: ValueId, out: &mut String, active: &mut HashSet<OriginId>) {
        let slot = self.slot(id);
        match slot.payload {
            ValuePayload::Nil => out.push_str("()"),
            ValuePayload::Bool(true) => out.push_str("#t"),
            ValuePayload::Bool(false) => out.push_str("#f"),
            ValuePayload::Exact(e) => out.push_str(&e.to_string()),
            ValuePayload::Inexact(i) => out.push_str(&i.to_string()),
            ValuePayload::Char(c) => {
                let mut buf = [0u8; 4];
                let s = c.encode_utf8(&mut buf);
                out.push_str(&arrival_syntax::format_char_literal(s));
            }
            ValuePayload::Symbol(s) => out.push_str(&arrival_syntax::format_bar_symbol(self.symbol_name(s))),
            ValuePayload::Keyword(s) => {
                out.push(':');
                out.push_str(self.symbol_name(s));
            }
            ValuePayload::KernelKeyword(s) => {
                out.push_str("#<keyword ");
                out.push_str(self.symbol_name(s));
                out.push('>');
            }
            ValuePayload::String(idx) => {
                out.push_str(&arrival_syntax::encode_scheme_string(&self.strings[idx as usize]));
            }
            ValuePayload::Pair { car, cdr } => {
                if !active.insert(slot.origin) {
                    out.push_str("#<cycle>");
                    return;
                }
                out.push('(');
                self.fmt_into(car, out, active);
                let mut cur = cdr;
                let mut visited_spine = vec![slot.origin];
                while let Some((c, d)) = self.as_pair(cur) {
                    let cur_origin = self.origin(cur);
                    if !active.insert(cur_origin) {
                        out.push_str(" . #<cycle>");
                        for o in visited_spine {
                            active.remove(&o);
                        }
                        out.push(')');
                        return;
                    }
                    visited_spine.push(cur_origin);
                    out.push(' ');
                    self.fmt_into(c, out, active);
                    cur = d;
                }
                if !matches!(self.slot(cur).payload, ValuePayload::Nil) {
                    out.push_str(" . ");
                    self.fmt_into(cur, out, active);
                }
                out.push(')');
                for o in visited_spine {
                    active.remove(&o);
                }
            }
            ValuePayload::Vector { start, len } => {
                if !active.insert(slot.origin) {
                    out.push_str("#<cycle>");
                    return;
                }
                let eval_vec = (slot.flags & ValueFlags::EVAL_ELEMENTS) != 0;
                out.push_str(if eval_vec { "[" } else { "#(" });
                for i in 0..len as usize {
                    if i > 0 {
                        out.push(' ');
                    }
                    self.fmt_into(self.value_pool[start as usize + i], out, active);
                }
                out.push(if eval_vec { ']' } else { ')' });
                active.remove(&slot.origin);
            }
            ValuePayload::Bytevector { start, len } => {
                out.push_str("#u8(");
                for i in 0..len as usize {
                    if i > 0 {
                        out.push(' ');
                    }
                    out.push_str(&self.byte_pool[start as usize + i].to_string());
                }
                out.push(')');
            }
            ValuePayload::Dict { start, len } => {
                if !active.insert(slot.origin) {
                    out.push_str("#<cycle>");
                    return;
                }
                out.push('{');
                for i in 0..len as usize {
                    if i > 0 {
                        out.push(' ');
                    }
                    let (k, v) = self.dict_entries[start as usize + i];
                    self.fmt_into(k, out, active);
                    out.push(' ');
                    self.fmt_into(v, out, active);
                }
                out.push('}');
                active.remove(&slot.origin);
            }
            ValuePayload::Lambda(_) => out.push_str("#<lambda>"),
            ValuePayload::NativeProc(idx) => {
                let name = self.symbol_name(self.native_procs[idx as usize].name);
                out.push_str(&format!("#<procedure {name}>"));
            }
            ValuePayload::HostProc(h) => out.push_str(&format!("#<host-proc {}:{}>", h.realm_id, h.handle_id)),
            ValuePayload::HostObject(h) => out.push_str(&format!("#<host-obj {}:{}>", h.realm_id, h.handle_id)),
            ValuePayload::HostArray(h) => out.push_str(&format!("#<host-array {}:{}>", h.realm_id, h.handle_id)),
            ValuePayload::OpaqueHandle(h) => out.push_str(&format!("#<opaque {}:{}>", h.realm_id, h.handle_id)),
            ValuePayload::Void => out.push_str("#<void>"),
            ValuePayload::Eof => out.push_str("#<eof>"),
        }
    }

    fn reset_to_singletons(&mut self) {
        self.slots.truncate(SINGLETON_COUNT);
        self.strings.clear();
        self.value_pool.clear();
        self.byte_pool.clear();
        self.dict_entries.clear();
        self.lambdas.clear();
        self.native_procs.clear();
        self.symbols.clear();
        self.keyword_cache.clear();
        self.prov.clear();
        self.extensions.clear();
        self.origin_read_cache.clear();
        self.next_origin = SINGLETON_COUNT as u32;
    }

    fn promote_value(&self, root: ValueId, target: &mut ValueArena) -> Result<ValueId, ArrivalError> {
        let mut id_map: FastIntMap<ValueId, ValueId> = HashMap::with_hasher(FastIntBuildHasher);
        let mut origin_map: FastIntMap<OriginId, OriginId> =
            HashMap::with_hasher(FastIntBuildHasher);
        self.promote_inner(root, target, &mut id_map, &mut origin_map)
    }

    fn promote_inner(
        &self,
        src_id: ValueId,
        target: &mut ValueArena,
        id_map: &mut FastIntMap<ValueId, ValueId>,
        origin_map: &mut FastIntMap<OriginId, OriginId>,
    ) -> Result<ValueId, ArrivalError> {
        if let Some(&mapped) = id_map.get(&src_id) {
            return Ok(mapped);
        }
        let src_slot = *self.slot(src_id);
        let dst_prov = if src_slot.prov == EMPTY_PROVENANCE {
            EMPTY_PROVENANCE
        } else {
            let members = self.prov.members(src_slot.prov);
            target.prov.from_members(members)
        };

        /// Non-`Copy` obligation token: every arm of `promote_inner` must consume `prov`
        /// via `finish` or `assert_canonical_empty`, or `#[deny(unused_must_use)]` fails the build.
        #[must_use = "provenance obligation must be transferred to target or asserted empty on a canonical singleton"]
        struct ProvObligation(ProvSetId);

        impl ProvObligation {
            fn into_prov(self) -> ProvSetId {
                self.0
            }

            fn assert_canonical_empty(self) {
                debug_assert_eq!(self.0, EMPTY_PROVENANCE);
            }
        }

        let prov = ProvObligation(dst_prov);

        let finish = |target: &mut ValueArena,
                      dst_id: ValueId,
                      origin_map: &mut FastIntMap<OriginId, OriginId>,
                      prov: ProvObligation| {
            let dst_origin = *origin_map
                .entry(src_slot.origin)
                .or_insert_with(|| target.slots[dst_id.0 as usize].origin);
            let slot = &mut target.slots[dst_id.0 as usize];
            *slot = ValueSlot {
                origin: dst_origin,
                prov: prov.into_prov(),
                payload: slot.payload,
                ..src_slot
            };
            if src_slot.ext_tag != BASE_EXT_TAG
                && let Some(ext) = self.extensions.get(&src_slot.origin).cloned()
            {
                target.extensions.insert(dst_origin, ext);
            }
        };

        match src_slot.payload {
            ValuePayload::Nil | ValuePayload::Bool(_) | ValuePayload::Void | ValuePayload::Eof => {
                let canonical = match src_slot.payload {
                    ValuePayload::Nil => Self::NIL_ID,
                    ValuePayload::Bool(b) => target.bool_val(b),
                    ValuePayload::Void => Self::VOID_ID,
                    ValuePayload::Eof => Self::EOF_ID,
                    _ => unreachable!(),
                };
                let dst = if src_id == canonical {
                    prov.assert_canonical_empty();
                    canonical
                } else {
                    let d = target.push_slot(
                        src_slot.payload,
                        EMPTY_PROVENANCE,
                        None,
                        ValueFlags::NONE,
                    );
                    finish(target, d, origin_map, prov);
                    d
                };
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::Exact(e) => {
                let dst = target.alloc_exact(e);
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::Inexact(i) => {
                let dst = target.alloc_inexact(i);
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::Char(c) => {
                let dst = target.alloc_char(c);
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::Symbol(s) => {
                let name = self.symbol_name(s);
                let dst = target.alloc_symbol(name);
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::Keyword(s) => {
                let name = self.symbol_name(s);
                let dst = if dst_prov == EMPTY_PROVENANCE
                    && src_slot.span.is_none()
                    && src_slot.flags == ValueFlags::NONE
                    && src_slot.site_id.is_none()
                    && src_slot.ext_tag == BASE_EXT_TAG
                {
                    prov.assert_canonical_empty();
                    target.alloc_keyword(name)
                } else {
                    let d = target.alloc_keyword_fresh(name);
                    finish(target, d, origin_map, prov);
                    d
                };
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::KernelKeyword(s) => {
                let name = self.symbol_name(s);
                let dst = target.alloc_kernel_keyword(name);
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::String(idx) => {
                let dst = target.alloc_string(self.strings[idx as usize].clone());
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::Bytevector { start, len } => {
                let bytes = &self.byte_pool[start as usize..(start + len) as usize];
                let dst = target.alloc_bytevector(bytes);
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::Pair { car, cdr } => {
                let placeholder = target.alloc_placeholder();
                id_map.insert(src_id, placeholder);
                let dst_car = self.promote_inner(car, target, id_map, origin_map)?;
                let dst_cdr = self.promote_inner(cdr, target, id_map, origin_map)?;
                let tmp = target.cons(dst_car, dst_cdr);
                finish(target, tmp, origin_map, prov);
                target.tie_knot(placeholder, tmp);
                Ok(placeholder)
            }
            ValuePayload::Vector { start, len } => {
                let placeholder = target.alloc_placeholder();
                id_map.insert(src_id, placeholder);
                let mut dst_elems = Vec::with_capacity(len as usize);
                for i in 0..len as usize {
                    let e = self.value_pool[start as usize + i];
                    dst_elems.push(self.promote_inner(e, target, id_map, origin_map)?);
                }
                let tmp = target.alloc_vector(&dst_elems, src_slot.flags);
                finish(target, tmp, origin_map, prov);
                target.tie_knot(placeholder, tmp);
                Ok(placeholder)
            }
            ValuePayload::Dict { start, len } => {
                let placeholder = target.alloc_placeholder();
                id_map.insert(src_id, placeholder);
                let mut dst_entries = Vec::with_capacity(len as usize);
                for i in 0..len as usize {
                    let (k, v) = self.dict_entries[start as usize + i];
                    let dk = self.promote_inner(k, target, id_map, origin_map)?;
                    let dv = self.promote_inner(v, target, id_map, origin_map)?;
                    dst_entries.push((dk, dv));
                }
                let tmp = target.alloc_dict(&dst_entries, src_slot.flags);
                finish(target, tmp, origin_map, prov);
                target.tie_knot(placeholder, tmp);
                Ok(placeholder)
            }
            ValuePayload::Lambda(_) => {
                let _ = prov.into_prov();
                Err(ArrivalError::door_with_code(
                    "E-HERMETIC-CLOSURE-ESCAPE",
                    "cannot promote a Scheme closure out of a disposable scratch arena across EnvStore boundaries",
                ))
            }
            ValuePayload::NativeProc(idx) => {
                let np = &self.native_procs[idx as usize];
                let name = target.intern_symbol(self.symbol_name(np.name));
                let dst = target.alloc_native_proc(NativeProcValue {
                    name,
                    proc_id: np.proc_id,
                    min_arity: np.min_arity,
                    max_arity: np.max_arity,
                });
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::HostProc(h) => {
                let dst = target.alloc_host_proc(h);
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::HostObject(h) => {
                let dst = target.alloc_host_object(h);
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::HostArray(h) => {
                let dst = target.alloc_host_array(h);
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::OpaqueHandle(h) => {
                let dst = target.alloc_opaque_handle(h);
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
        }
    }
}

/// Durable epoch-framed slab holding live session values, extension metadata, and
/// lazy `OriginReadCache` entries.
#[derive(Debug, Clone, Default)]
pub struct SessionSlab {
    arena: ValueArena,
    epochs: Vec<EpochFrame>,
}

impl SessionSlab {
    pub fn new() -> Self {
        Self {
            arena: ValueArena::new(),
            epochs: Vec::new(),
        }
    }

    pub fn arena(&self) -> &ValueArena {
        &self.arena
    }

    pub fn arena_mut(&mut self) -> &mut ValueArena {
        &mut self.arena
    }

    /// Seal the current allocation watermark as an immutable epoch frame.
    pub fn seal_epoch(&mut self) -> EpochFrame {
        let epoch_id = u32::try_from(self.epochs.len()).expect("epoch overflow");
        let frame = EpochFrame {
            epoch_id,
            slot_mark: self.arena.slots.len(),
            string_mark: self.arena.strings.len(),
            value_pool_mark: self.arena.value_pool.len(),
            byte_pool_mark: self.arena.byte_pool.len(),
            dict_mark: self.arena.dict_entries.len(),
            lambda_mark: self.arena.lambdas.len(),
            native_mark: self.arena.native_procs.len(),
            origin_mark: self.arena.next_origin,
        };
        self.epochs.push(frame);
        frame
    }

    pub fn epochs(&self) -> &[EpochFrame] {
        &self.epochs
    }
}

impl Deref for SessionSlab {
    type Target = ValueArena;
    fn deref(&self) -> &Self::Target {
        &self.arena
    }
}

impl DerefMut for SessionSlab {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.arena
    }
}

/// Per-message/per-wire scratch arena with `O(1)` reset and promotion into [`SessionSlab`].
#[derive(Debug, Clone, Default)]
pub struct WireScratchArena {
    arena: ValueArena,
}

impl WireScratchArena {
    pub fn new() -> Self {
        Self {
            arena: ValueArena::new(),
        }
    }

    /// Reset all allocations back to the singleton watermark in `O(1)` amortized time,
    /// retaining allocated buffer capacity for the next wire request.
    pub fn reset(&mut self) {
        self.arena.reset_to_singletons();
    }

    /// Promote a reachable subgraph rooted at `root` into `target`, preserving cycles,
    /// provenance sets, `OriginId` sharing (Ruling 2b), and `ValueExtension` entries.
    /// Rejects `ValuePayload::Lambda` with `E-HERMETIC-CLOSURE-ESCAPE` so dangling `env_id`s
    /// never leak across `EnvStore` boundaries.
    pub fn promote_to(
        &self,
        root: ValueId,
        target: &mut SessionSlab,
    ) -> Result<ValueId, ArrivalError> {
        self.arena.promote_value(root, &mut target.arena)
    }
}

impl Deref for WireScratchArena {
    type Target = ValueArena;
    fn deref(&self) -> &Self::Target {
        &self.arena
    }
}

impl DerefMut for WireScratchArena {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.arena
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extension::{ExtPayload, ExtTag};
    use serde_json::json;

    #[test]
    fn ruling_2b_with_provenance_preserves_eq_and_extension() {
        let mut arena = ValueArena::new();
        let orig = arena.alloc_string("/workspace/README.md");
        let ext_tag = ExtTag(7);
        let entry = ExtEntry {
            tag: ext_tag,
            payload: ExtPayload::Json(json!({ "root": "/workspace" })),
        };
        arena.attach_extension(orig, entry.clone());

        let p1 = arena.prov.mint(3);
        let stamped = arena.with_provenance(orig, p1);
        assert_ne!(orig, stamped);
        assert!(arena.eq(orig, stamped));
        assert!(arena.eqv(orig, stamped));
        assert!(arena.equal(orig, stamped));
        assert_eq!(arena.prov(stamped), p1);
        assert_eq!(arena.ext_tag(stamped), ext_tag);
        assert_eq!(arena.extension_of(stamped), Some(&entry));
        assert_eq!(arena.prov(orig), EMPTY_PROVENANCE);
    }

    #[test]
    fn equal_distinguishes_exact_and_inexact_and_terminates_on_cycles() {
        let mut arena = ValueArena::new();
        let e1 = arena.alloc_exact(AExact::ONE);
        let i1 = arena.alloc_inexact(AInexact(1.0));
        assert!(!arena.eqv(e1, i1));
        assert!(!arena.equal(e1, i1));

        let nan_a = arena.alloc_inexact(AInexact::NAN);
        let nan_b = arena.alloc_inexact(AInexact::NAN);
        assert!(arena.eqv(nan_a, nan_b));
        assert!(arena.equal(nan_a, nan_b));

        // Build two distinct cyclic lists `#0=(1 . #0#)` and `#1=(1 . #1#)`.
        let ph1 = arena.alloc_placeholder();
        let p1 = arena.cons(e1, ph1);
        arena.tie_knot(ph1, p1);

        let ph2 = arena.alloc_placeholder();
        let e1_b = arena.alloc_exact(AExact::ONE);
        let p2 = arena.cons(e1_b, ph2);
        arena.tie_knot(ph2, p2);

        assert!(!arena.eq(ph1, ph2));
        assert!(arena.equal(ph1, ph2));
    }

    #[test]
    fn wire_scratch_reset_and_promote_to_session_slab() {
        let mut scratch = WireScratchArena::new();
        let mut slab = SessionSlab::new();

        let p = scratch.prov.mint(70);
        let ph = scratch.alloc_placeholder();
        let val = scratch.alloc_string("hello");
        scratch.attach_extension(
            val,
            ExtEntry {
                tag: ExtTag(2),
                payload: ExtPayload::Json(json!({ "k": "v" })),
            },
        );
        let stamped_val = scratch.with_provenance(val, p);
        let pair = scratch.cons(stamped_val, ph);
        scratch.tie_knot(ph, pair);

        let promoted = scratch.promote_to(ph, &mut slab).unwrap();
        let (p_car, p_cdr) = slab.as_pair(promoted).unwrap();
        assert_eq!(slab.as_string(p_car), Some("hello"));
        assert_eq!(slab.prov.members(slab.prov(p_car)), vec![70]);
        assert_eq!(slab.ext_tag(p_car), ExtTag(2));
        assert!(slab.eq(promoted, p_cdr));

        let epoch = slab.seal_epoch();
        assert_eq!(epoch.epoch_id, 0);

        scratch.reset();
        assert_eq!(scratch.slot_count(), SINGLETON_COUNT);
        assert!(scratch.prov.is_empty(EMPTY_PROVENANCE));
        // Promoted data in slab stays completely intact.
        assert_eq!(slab.as_string(p_car), Some("hello"));
    }

    #[test]
    fn origin_read_cache_stores_and_retrieves() {
        let mut arena = ValueArena::new();
        let obj = arena.alloc_host_object(HostHandle {
            realm_id: 1,
            handle_id: 99,
            origin_id: 5,
        });
        let origin = arena.origin(obj);
        let key = arena.intern_symbol("foo");
        let val = arena.alloc_exact(AExact::from_int(42).unwrap());
        assert_eq!(arena.get_cached_origin_field(origin, key), None);
        arena.cache_origin_field(origin, key, val);
        assert_eq!(arena.get_cached_origin_field(origin, key), Some(val));
    }

    #[test]
    fn kernel_keyword_eq_format_and_promote() {
        let mut scratch = WireScratchArena::new();
        let mut slab = SessionSlab::new();

        let kw_lam_1 = scratch.alloc_kernel_keyword("lambda");
        let kw_lam_2 = scratch.alloc_kernel_keyword("lambda");
        let kw_let = scratch.alloc_kernel_keyword("let");
        let data_kw = scratch.alloc_keyword("lambda");
        let sym = scratch.alloc_symbol("lambda");

        assert_eq!(scratch.kind(kw_lam_1), ValueKind::KernelKeyword);
        assert_eq!(scratch.kind(kw_lam_1).as_str(), "kernel-keyword");
        assert_eq!(scratch.format_datum(kw_lam_1), "#<keyword lambda>");
        assert_eq!(
            scratch.symbol_name(scratch.as_kernel_keyword(kw_lam_1).unwrap()),
            "lambda"
        );
        assert_eq!(scratch.as_keyword(kw_lam_1), None);
        assert_eq!(scratch.as_symbol(kw_lam_1), None);

        assert!(scratch.eq(kw_lam_1, kw_lam_2));
        assert!(scratch.eqv(kw_lam_1, kw_lam_2));
        assert!(scratch.equal(kw_lam_1, kw_lam_2));

        assert!(!scratch.eq(kw_lam_1, kw_let));
        assert!(!scratch.eqv(kw_lam_1, kw_let));
        assert!(!scratch.equal(kw_lam_1, kw_let));

        assert!(!scratch.eq(kw_lam_1, data_kw));
        assert!(!scratch.eq(kw_lam_1, sym));

        let promoted = scratch.promote_to(kw_lam_1, &mut slab).unwrap();
        assert_eq!(slab.kind(promoted), ValueKind::KernelKeyword);
        assert_eq!(slab.format_datum(promoted), "#<keyword lambda>");
    }

    #[test]
    fn promote_preserves_provenance_on_stamped_singletons() {
        let mut scratch = WireScratchArena::new();
        let mut slab = SessionSlab::new();
        let p = scratch.prov.mint(7);

        let stamped_nil = scratch.with_provenance(ValueArena::NIL_ID, p);
        let stamped_true = scratch.with_provenance(ValueArena::TRUE_ID, p);
        let stamped_void = scratch.with_provenance(ValueArena::VOID_ID, p);
        let stamped_eof = scratch.with_provenance(ValueArena::EOF_ID, p);

        for (src, expected_kind) in [
            (stamped_nil, ValueKind::Nil),
            (stamped_true, ValueKind::Bool),
            (stamped_void, ValueKind::Void),
            (stamped_eof, ValueKind::Eof),
        ] {
            let promoted = scratch.promote_to(src, &mut slab).unwrap();
            assert_eq!(slab.kind(promoted), expected_kind);
            assert_eq!(slab.prov.members(slab.prov(promoted)), vec![7]);
        }

        // Unstamped canonical singletons still map to canonical IDs without extra slots.
        assert_eq!(scratch.promote_to(scratch.nil(), &mut slab).unwrap(), ValueArena::NIL_ID);
        assert_eq!(scratch.promote_to(scratch.void(), &mut slab).unwrap(), ValueArena::VOID_ID);
        assert_eq!(scratch.promote_to(scratch.eof(), &mut slab).unwrap(), ValueArena::EOF_ID);
    }

    #[test]
    fn promote_rejects_escaping_lambda() {
        let mut scratch = WireScratchArena::new();
        let mut slab = SessionSlab::new();
        let x = scratch.intern_symbol("x");
        let body = scratch.alloc_symbol_id(x);
        let lam = scratch.alloc_lambda(LambdaValue {
            name: None,
            params: vec![x],
            rest_param: None,
            body: vec![body],
            env_id: 42,
        });
        let err = scratch.promote_to(lam, &mut slab).unwrap_err();
        assert_eq!(err.code(), "E-HERMETIC-CLOSURE-ESCAPE");
    }
}
