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

/// Diagnostic summary returned by [`ValueArena::epoch1_gc_sweep`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ArenaGcStats {
    pub live_slots: usize,
    pub reclaimed_slots: usize,
    pub free_slots_total: usize,
    pub strings_before: usize,
    pub strings_after: usize,
    pub string_bytes_before: usize,
    pub string_bytes_after: usize,
    pub value_pool_before: usize,
    pub value_pool_after: usize,
    pub byte_pool_before: usize,
    pub byte_pool_after: usize,
    pub dict_entries_before: usize,
    pub dict_entries_after: usize,
    pub lambdas_before: usize,
    pub lambdas_after: usize,
    pub origin_cache_before: usize,
    pub origin_cache_after: usize,
}

/// Local Epoch 0 watermark inside `ValueArena`'s own vectors (used when `base` is `None`
/// or when a standalone arena explicitly pins its stdlib prelude as Epoch 0).
#[derive(Debug, Clone, Copy, Default)]
struct GcLocalFloor {
    slots: usize,
    strings: usize,
    value_pool: usize,
    byte_pool: usize,
    dict_entries: usize,
    lambdas: usize,
    native_procs: usize,
    origin: u32,
}

const SINGLETON_COUNT: usize = 5;
const SMALL_INT_BASE: u32 = SINGLETON_COUNT as u32;
const SMALL_INT_COUNT: usize =
    (ValueArena::SMALL_INT_MAX - ValueArena::SMALL_INT_MIN + 1) as usize;
const CANONICAL_POOL_COUNT: usize = SINGLETON_COUNT + SMALL_INT_COUNT;

/// Core arena storing all Scheme values, interned symbols, provenance sets, and sidecars.
///
/// Supports lightweight `O(1)` read-through delta overlays via [`ValueArena::fork_overlay`]
/// so per-session / per-wire arenas share an immutable Epoch 0 base without cloning it.
#[derive(Debug, Clone)]
pub struct ValueArena {
    base: Option<Arc<ValueArena>>,
    base_slots: u32,
    base_strings: u32,
    base_value_pool: u32,
    base_byte_pool: u32,
    base_dict_entries: u32,
    base_lambdas: u32,
    base_native_procs: u32,
    base_symbols: u32,
    base_origin: u32,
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
    /// Non-moving freelist of local indices into `self.slots` reclaimed by Epoch 1 GC.
    free_slots: Vec<u32>,
    gc_floor: GcLocalFloor,
    total_allocations: u64,
    default_alloc_flags: u16,
    alloc_log: Option<Vec<ValueId>>,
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
    /// Inclusive lower bound of the pre-allocated canonical small exact integer pool.
    pub const SMALL_INT_MIN: i64 = -1024;
    /// Inclusive upper bound of the pre-allocated canonical small exact integer pool.
    pub const SMALL_INT_MAX: i64 = 4096;
    /// Total number of Epoch 0 canonical slots (5 singletons + 5121 small exact integers).
    pub const CANONICAL_POOL_COUNT: usize = CANONICAL_POOL_COUNT;

    pub fn new() -> Self {
        let mut arena = Self {
            base: None,
            base_slots: 0,
            base_strings: 0,
            base_value_pool: 0,
            base_byte_pool: 0,
            base_dict_entries: 0,
            base_lambdas: 0,
            base_native_procs: 0,
            base_symbols: 0,
            base_origin: CANONICAL_POOL_COUNT as u32,
            slots: Vec::with_capacity(CANONICAL_POOL_COUNT + 64),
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
            free_slots: Vec::new(),
            gc_floor: GcLocalFloor {
                slots: CANONICAL_POOL_COUNT,
                origin: CANONICAL_POOL_COUNT as u32,
                ..GcLocalFloor::default()
            },
            total_allocations: 0,
            default_alloc_flags: ValueFlags::NONE,
            alloc_log: None,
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
        for n in Self::SMALL_INT_MIN..=Self::SMALL_INT_MAX {
            let exact = AExact::from_int(n).expect("small int pool within safe integer range");
            let id = arena.push_slot(
                ValuePayload::Exact(exact),
                EMPTY_PROVENANCE,
                None,
                ValueFlags::NONE,
            );
            debug_assert_eq!(Some(id), Self::small_int_id(n));
        }
        debug_assert_eq!(arena.slots.len(), CANONICAL_POOL_COUNT);
        arena
    }

    /// Create an `O(1)` read-through delta overlay backed by an immutable `base` arena.
    ///
    /// All existing `ValueId`s, `SymbolId`s, `OriginId`s, and extensions in `base` remain
    /// readable without copying; new allocations append only to the overlay's delta buffers.
    pub fn fork_overlay(base: Arc<ValueArena>) -> Self {
        let base_slots = u32::try_from(base.slot_count()).expect("ValueArena slot overflow");
        let base_strings = u32::try_from(base.string_count()).expect("string pool overflow");
        let base_value_pool = u32::try_from(base.value_pool_count()).expect("vector pool overflow");
        let base_byte_pool =
            u32::try_from(base.byte_pool_count()).expect("bytevector pool overflow");
        let base_dict_entries =
            u32::try_from(base.dict_entry_count()).expect("dict pool overflow");
        let base_lambdas = u32::try_from(base.lambda_count()).expect("lambda pool overflow");
        let base_native_procs =
            u32::try_from(base.native_proc_count()).expect("native proc pool overflow");
        let base_symbols = u32::try_from(base.symbol_count()).expect("SymbolInterner overflow");
        let base_origin = base.next_origin;
        let prov = base.prov.clone();
        Self {
            base: Some(base),
            base_slots,
            base_strings,
            base_value_pool,
            base_byte_pool,
            base_dict_entries,
            base_lambdas,
            base_native_procs,
            base_symbols,
            base_origin,
            slots: Vec::new(),
            strings: Vec::new(),
            value_pool: Vec::new(),
            byte_pool: Vec::new(),
            dict_entries: Vec::new(),
            lambdas: Vec::new(),
            native_procs: Vec::new(),
            symbols: SymbolInterner::new(),
            keyword_cache: HashMap::with_hasher(FastIntBuildHasher),
            prov,
            extensions: HashMap::with_hasher(FastIntBuildHasher),
            origin_read_cache: HashMap::with_hasher(FastIntBuildHasher),
            next_origin: base_origin,
            free_slots: Vec::new(),
            gc_floor: GcLocalFloor {
                origin: base_origin,
                ..GcLocalFloor::default()
            },
            total_allocations: 0,
            default_alloc_flags: ValueFlags::NONE,
            alloc_log: None,
        }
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

    /// Return the canonical [`ValueId`] for a small exact integer in `-1024..=4096`, or `None`.
    #[inline]
    pub const fn small_int_id(n: i64) -> Option<ValueId> {
        if n >= Self::SMALL_INT_MIN && n <= Self::SMALL_INT_MAX {
            Some(ValueId(SMALL_INT_BASE + (n - Self::SMALL_INT_MIN) as u32))
        } else {
            None
        }
    }

    #[inline]
    pub const fn is_canonical_small_int(id: ValueId) -> bool {
        id.0 >= SMALL_INT_BASE && (id.0 as usize) < CANONICAL_POOL_COUNT
    }

    /// Returns `true` for any immutable canonical Epoch 0 slot (`nil`, `#t`, `#f`, `void`, `eof`,
    /// or canonical small exact integers `-1024..=4096`).
    #[inline]
    pub const fn is_canonical_singleton(id: ValueId) -> bool {
        (id.0 as usize) < CANONICAL_POOL_COUNT
    }

    #[inline]
    pub fn slot_count(&self) -> usize {
        self.base_slots as usize + self.slots.len()
    }

    #[inline]
    pub fn delta_slot_count(&self) -> usize {
        self.slots.len()
    }

    #[inline]
    pub fn base_slot_count(&self) -> u32 {
        self.base_slots
    }

    #[inline]
    pub fn gc_floor_slots(&self) -> usize {
        self.gc_floor.slots
    }

    #[inline]
    pub fn epoch0_origin_floor(&self) -> u32 {
        self.gc_floor.origin
    }

    #[inline]
    pub fn free_slot_count(&self) -> usize {
        self.free_slots.len()
    }

    #[inline]
    pub fn live_delta_slot_count(&self) -> usize {
        self.slots
            .len()
            .saturating_sub(self.gc_floor.slots)
            .saturating_sub(self.free_slots.len())
    }

    #[inline]
    pub fn total_allocations(&self) -> u64 {
        self.total_allocations
    }

    #[inline]
    pub fn delta_string_count(&self) -> usize {
        self.strings.len()
    }

    #[inline]
    pub fn delta_string_bytes(&self) -> usize {
        self.strings.iter().map(String::len).sum()
    }

    #[inline]
    pub fn delta_value_pool_len(&self) -> usize {
        self.value_pool.len()
    }

    #[inline]
    pub fn delta_byte_pool_len(&self) -> usize {
        self.byte_pool.len()
    }

    #[inline]
    pub fn delta_dict_entries_len(&self) -> usize {
        self.dict_entries.len()
    }

    #[inline]
    pub fn delta_lambda_count(&self) -> usize {
        self.lambdas.len()
    }

    #[inline]
    pub fn delta_native_proc_count(&self) -> usize {
        self.native_procs.len()
    }

    #[inline]
    pub fn origin_read_cache_len(&self) -> usize {
        self.origin_read_cache.len()
    }

    #[inline]
    pub fn extension_count(&self) -> usize {
        self.extensions.len()
    }

    /// Freeze all currently allocated local slots and side-pool slices as immortal Epoch 0
    /// (used when a standalone arena without a `base` overlay finishes stdlib assembly).
    pub fn pin_epoch0_watermark(&mut self) {
        self.gc_floor = GcLocalFloor {
            slots: self.slots.len(),
            strings: self.strings.len(),
            value_pool: self.value_pool.len(),
            byte_pool: self.byte_pool.len(),
            dict_entries: self.dict_entries.len(),
            lambdas: self.lambdas.len(),
            native_procs: self.native_procs.len(),
            origin: self.next_origin,
        };
    }

    /// Temporarily OR `flags` into every newly allocated slot (e.g. `ValueFlags::USER_AST`
    /// while parsing/expanding user code).
    #[inline]
    pub fn set_default_alloc_flags(&mut self, flags: u16) {
        self.default_alloc_flags = flags;
    }

    /// Begin recording every newly allocated `ValueId` into an internal log.
    pub fn begin_alloc_log(&mut self) {
        self.alloc_log = Some(Vec::new());
    }

    /// Stop recording allocations and return all `ValueId`s allocated since [`Self::begin_alloc_log`].
    pub fn end_alloc_log(&mut self) -> Vec<ValueId> {
        self.alloc_log.take().unwrap_or_default()
    }

    #[inline]
    fn string_count(&self) -> usize {
        self.base_strings as usize + self.strings.len()
    }

    #[inline]
    fn value_pool_count(&self) -> usize {
        self.base_value_pool as usize + self.value_pool.len()
    }

    #[inline]
    fn byte_pool_count(&self) -> usize {
        self.base_byte_pool as usize + self.byte_pool.len()
    }

    #[inline]
    fn dict_entry_count(&self) -> usize {
        self.base_dict_entries as usize + self.dict_entries.len()
    }

    #[inline]
    fn lambda_count(&self) -> usize {
        self.base_lambdas as usize + self.lambdas.len()
    }

    #[inline]
    fn native_proc_count(&self) -> usize {
        self.base_native_procs as usize + self.native_procs.len()
    }

    #[inline]
    fn symbol_count(&self) -> usize {
        self.base_symbols as usize + self.symbols.len()
    }

    #[inline]
    fn is_mutable_slot(&self, id: ValueId) -> bool {
        !Self::is_canonical_singleton(id) && id.0 >= self.base_slots
    }

    #[inline]
    fn slot_mut_unchecked(&mut self, id: ValueId) -> &mut ValueSlot {
        let local = (id.0 - self.base_slots) as usize;
        &mut self.slots[local]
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
        let mut slot = ValueSlot::new(origin, payload);
        slot.prov = prov;
        slot.span = span;
        slot.flags = flags | self.default_alloc_flags;
        let id = if let Some(local) = self.free_slots.pop() {
            self.slots[local as usize] = slot;
            ValueId(self.base_slots + local)
        } else {
            let id = ValueId(u32::try_from(self.slot_count()).expect("ValueArena slot overflow"));
            self.slots.push(slot);
            id
        };
        self.total_allocations = self.total_allocations.wrapping_add(1);
        if let Some(log) = &mut self.alloc_log {
            log.push(id);
        }
        id
    }

    pub fn intern_symbol(&mut self, name: &str) -> SymbolId {
        if let Some(id) = self.lookup_symbol(name) {
            return id;
        }
        let local = self.symbols.intern(name);
        SymbolId(
            self.base_symbols
                .checked_add(local.0)
                .expect("SymbolInterner overflow"),
        )
    }

    pub fn lookup_symbol(&self, name: &str) -> Option<SymbolId> {
        if let Some(local) = self.symbols.lookup(name) {
            return Some(SymbolId(self.base_symbols + local.0));
        }
        self.base.as_deref().and_then(|b| b.lookup_symbol(name))
    }

    pub fn symbol_name(&self, id: SymbolId) -> &str {
        if id.0 < self.base_symbols {
            return self
                .base
                .as_deref()
                .expect("base_symbols > 0 implies base")
                .symbol_name(id);
        }
        self.symbols
            .get(SymbolId(id.0 - self.base_symbols))
            .expect("SymbolId belongs to this ValueArena")
    }

    /// Allocate an exact number, returning an `O(1)` canonical pool slot when `val` is a small
    /// integer in `-1024..=4096`.
    pub fn alloc_exact(&mut self, val: AExact) -> ValueId {
        if val.denom() == 1
            && let Some(id) = Self::small_int_id(val.num())
        {
            return id;
        }
        self.push_slot(ValuePayload::Exact(val), EMPTY_PROVENANCE, None, ValueFlags::NONE)
    }

    /// Allocate an exact integer, returning an `O(1)` canonical pool slot when `n` is in
    /// `-1024..=4096`.
    pub fn alloc_exact_int(&mut self, n: i64) -> Result<ValueId, ArrivalError> {
        if let Some(id) = Self::small_int_id(n) {
            return Ok(id);
        }
        Ok(self.push_slot(
            ValuePayload::Exact(AExact::from_int(n)?),
            EMPTY_PROVENANCE,
            None,
            ValueFlags::NONE,
        ))
    }

    /// Allocate an exact integer carrying `prov`, returning the canonical pool slot when `prov`
    /// is empty and `n` is in `-1024..=4096`, or minting a fresh stamped slot without mutating
    /// the canonical pool when `prov` is non-empty.
    pub fn alloc_exact_int_with_prov(
        &mut self,
        n: i64,
        prov: ProvSetId,
    ) -> Result<ValueId, ArrivalError> {
        if prov == EMPTY_PROVENANCE {
            return self.alloc_exact_int(n);
        }
        if let Some(canonical) = Self::small_int_id(n) {
            return Ok(self.with_provenance(canonical, prov));
        }
        Ok(self.push_slot(
            ValuePayload::Exact(AExact::from_int(n)?),
            prov,
            None,
            ValueFlags::NONE,
        ))
    }

    /// Allocate a fresh (non-pooled) exact number slot for callers that attach extensions,
    /// spans, or flags in-place.
    pub fn alloc_exact_fresh(&mut self, val: AExact) -> ValueId {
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

    fn lookup_cached_keyword(&self, sym: SymbolId) -> Option<ValueId> {
        if let Some(&id) = self.keyword_cache.get(&sym) {
            return Some(id);
        }
        self.base
            .as_deref()
            .and_then(|b| b.lookup_cached_keyword(sym))
    }

    pub fn alloc_keyword_id(&mut self, sym: SymbolId) -> ValueId {
        if let Some(id) = self.lookup_cached_keyword(sym) {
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
        let idx = u32::try_from(self.string_count()).expect("string pool overflow");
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
        let start = u32::try_from(self.value_pool_count()).expect("vector pool overflow");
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
        let start = u32::try_from(self.byte_pool_count()).expect("bytevector pool overflow");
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
        let start = u32::try_from(self.dict_entry_count()).expect("dict pool overflow");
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
        let idx = u32::try_from(self.lambda_count()).expect("lambda pool overflow");
        self.lambdas.push(lambda);
        self.push_slot(ValuePayload::Lambda(idx), EMPTY_PROVENANCE, None, ValueFlags::NONE)
    }

    pub fn alloc_native_proc(&mut self, proc_val: NativeProcValue) -> ValueId {
        let idx = u32::try_from(self.native_proc_count()).expect("native proc pool overflow");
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
        if placeholder == target || !self.is_mutable_slot(placeholder) {
            return;
        }
        let tgt = *self.slot(target);
        let origin = self.slot(placeholder).origin;
        {
            let slot = self.slot_mut_unchecked(placeholder);
            *slot = tgt;
            slot.origin = origin;
        }
        if let Some(ext) = self.extension_by_origin(tgt.origin).cloned() {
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
    /// - Canonical singletons and small-int pool slots are NEVER mutated in place.
    #[must_use = "with_provenance mints a new ValueId; ignoring the return value drops provenance"]
    pub fn with_provenance(&mut self, id: ValueId, new_prov: ProvSetId) -> ValueId {
        let mut slot = *self.slot(id);
        slot.prov = new_prov;
        let new_id = if let Some(local) = self.free_slots.pop() {
            self.slots[local as usize] = slot;
            ValueId(self.base_slots + local)
        } else {
            let new_id =
                ValueId(u32::try_from(self.slot_count()).expect("ValueArena slot overflow"));
            self.slots.push(slot);
            new_id
        };
        self.total_allocations = self.total_allocations.wrapping_add(1);
        if let Some(log) = &mut self.alloc_log {
            log.push(new_id);
        }
        new_id
    }

    /// Merge `added_prov` additively into `id`'s provenance set (P11) and return a new slot
    /// (or `id` unchanged when already subsumed).
    #[must_use = "merge_provenance may mint a new ValueId; ignoring the return value drops provenance"]
    pub fn merge_provenance(&mut self, id: ValueId, added_prov: ProvSetId) -> ValueId {
        let own = self.slot(id).prov;
        let merged = self.prov.union(own, added_prov);
        if merged == own {
            id
        } else {
            self.with_provenance(id, merged)
        }
    }

    /// Attach a source `Span` on a freshly parsed slot or mutate flags/site_id during build phases.
    /// Canonical singletons / small-int pool slots and immutable base overlay slots are never mutated.
    pub fn set_span(&mut self, id: ValueId, span: Span) {
        if !self.is_mutable_slot(id) {
            return;
        }
        self.slot_mut_unchecked(id).span = Some(span);
    }

    pub fn set_flags(&mut self, id: ValueId, flags: u16) {
        if !self.is_mutable_slot(id) {
            return;
        }
        self.slot_mut_unchecked(id).flags = flags;
    }

    pub fn add_flags(&mut self, id: ValueId, flags: u16) {
        if !self.is_mutable_slot(id) {
            return;
        }
        self.slot_mut_unchecked(id).flags |= flags;
    }

    pub fn set_site_id(&mut self, id: ValueId, site_id: u32) {
        if !self.is_mutable_slot(id) {
            return;
        }
        self.slot_mut_unchecked(id).site_id = Some(site_id);
    }

    /// Attach a `ValueExtension` entry to `id`'s `OriginId` and stamp its `ext_tag`.
    pub fn attach_extension(&mut self, id: ValueId, entry: ExtEntry) {
        if !self.is_mutable_slot(id) {
            return;
        }
        let origin = {
            let slot = self.slot_mut_unchecked(id);
            slot.ext_tag = entry.tag;
            slot.origin
        };
        self.extensions.insert(origin, entry);
    }

    fn extension_by_origin(&self, origin: OriginId) -> Option<&ExtEntry> {
        if let Some(ext) = self.extensions.get(&origin) {
            return Some(ext);
        }
        self.base
            .as_deref()
            .and_then(|b| b.extension_by_origin(origin))
    }

    /// Look up the extension entry attached to `id`'s `OriginId`.
    pub fn extension_of(&self, id: ValueId) -> Option<&ExtEntry> {
        let origin = self.slot(id).origin;
        self.extension_by_origin(origin)
    }

    pub fn cache_origin_field(&mut self, origin: OriginId, field: SymbolId, value: ValueId) {
        self.origin_read_cache.insert((origin, field), value);
    }

    pub fn get_cached_origin_field(&self, origin: OriginId, field: SymbolId) -> Option<ValueId> {
        if let Some(&val) = self.origin_read_cache.get(&(origin, field)) {
            return Some(val);
        }
        self.base
            .as_deref()
            .and_then(|b| b.get_cached_origin_field(origin, field))
    }

    /// Iterate over local `(OriginId, ValueId)` entries in `origin_read_cache` (used by GC
    /// ephemeral-cache fixpoint tracing).
    pub fn origin_read_cache_iter(&self) -> impl Iterator<Item = (OriginId, ValueId)> + '_ {
        self.origin_read_cache
            .iter()
            .map(|(&(origin, _), &val)| (origin, val))
    }

    /// Visit all direct child `ValueId`s and closure `env_id`s referenced by `id`.
    pub fn trace_value_children(
        &self,
        id: ValueId,
        mut on_value: impl FnMut(ValueId),
        mut on_lambda_env: impl FnMut(u32),
    ) {
        match self.slot(id).payload {
            ValuePayload::Pair { car, cdr } => {
                on_value(car);
                on_value(cdr);
            }
            ValuePayload::Vector { start, len } => {
                for &elem in self.value_slice(start, len) {
                    on_value(elem);
                }
            }
            ValuePayload::Dict { start, len } => {
                for &(k, v) in self.dict_slice(start, len) {
                    on_value(k);
                    on_value(v);
                }
            }
            ValuePayload::Lambda(idx) => {
                let lam = self.lambda_by_idx(idx);
                on_lambda_env(lam.env_id);
                for &expr in &lam.body {
                    on_value(expr);
                }
            }
            ValuePayload::Nil
            | ValuePayload::Bool(_)
            | ValuePayload::Exact(_)
            | ValuePayload::Inexact(_)
            | ValuePayload::Char(_)
            | ValuePayload::Symbol(_)
            | ValuePayload::Keyword(_)
            | ValuePayload::KernelKeyword(_)
            | ValuePayload::String(_)
            | ValuePayload::Bytevector { .. }
            | ValuePayload::NativeProc(_)
            | ValuePayload::HostProc(_)
            | ValuePayload::HostObject(_)
            | ValuePayload::HostArray(_)
            | ValuePayload::OpaqueHandle(_)
            | ValuePayload::Void
            | ValuePayload::Eof => {}
        }
    }

    /// Non-moving Epoch 1 sweep + full Epoch 1 side-pool compaction.
    ///
    /// - **NON-MOVING**: live `ValueId`s are NEVER relocated. Dead local slots in
    ///   `gc_floor.slots .. self.slots.len()` are cleared and returned to `self.free_slots`.
    /// - **SIDE-POOL COMPACTION**: compacts `strings`, `value_pool`, `byte_pool`,
    ///   `dict_entries`, `lambdas`, and `native_procs` above the Epoch 0 floor, rewriting
    ///   indices inside live Epoch 1 `ValueSlot`s (safely preserving shared indices created
    ///   by `with_provenance` / `tie_knot` and leaving Epoch 0 slices untouched).
    /// - **EPHEMERAL SWEEP**: drops dead entries from `keyword_cache`, `origin_read_cache`,
    ///   and `extensions`.
    pub fn epoch1_gc_sweep(
        &mut self,
        live_local_slots: &[bool],
        live_origins: &FastIntMap<OriginId, ()>,
    ) -> ArenaGcStats {
        debug_assert_eq!(live_local_slots.len(), self.slots.len());

        let strings_before = self.strings.len();
        let string_bytes_before = self.delta_string_bytes();
        let value_pool_before = self.value_pool.len();
        let byte_pool_before = self.byte_pool.len();
        let dict_entries_before = self.dict_entries.len();
        let lambdas_before = self.lambdas.len();
        let origin_cache_before = self.origin_read_cache.len();

        let slot_floor = self.gc_floor.slots.min(self.slots.len());
        let prev_free_count = self.free_slots.len();

        // 1. Non-moving slot sweep: rebuild `free_slots` from dead Epoch 1 slots.
        self.free_slots.clear();
        let mut live_slots = 0usize;
        for local in (slot_floor..self.slots.len()).rev() {
            if live_local_slots[local] {
                live_slots += 1;
            } else {
                self.slots[local] = ValueSlot::new(OriginId(0), ValuePayload::Void);
                self.free_slots.push(local as u32);
            }
        }
        let free_slots_total = self.free_slots.len();
        let reclaimed_slots = free_slots_total.saturating_sub(prev_free_count);

        // 2. Compact all Epoch 1 side pools while leaving Epoch 0 slices untouched.
        let string_floor_global = self.base_strings + self.gc_floor.strings as u32;
        let value_pool_floor_global = self.base_value_pool + self.gc_floor.value_pool as u32;
        let byte_pool_floor_global = self.base_byte_pool + self.gc_floor.byte_pool as u32;
        let dict_floor_global = self.base_dict_entries + self.gc_floor.dict_entries as u32;
        let lambda_floor_global = self.base_lambdas + self.gc_floor.lambdas as u32;
        let native_floor_global = self.base_native_procs + self.gc_floor.native_procs as u32;

        let mut old_strings = std::mem::take(&mut self.strings);
        let mut new_strings = Vec::with_capacity(self.gc_floor.strings);
        for s in old_strings.iter_mut().take(self.gc_floor.strings) {
            new_strings.push(std::mem::take(s));
        }
        let mut string_remap = vec![u32::MAX; old_strings.len()];

        let old_value_pool = std::mem::take(&mut self.value_pool);
        let mut new_value_pool = Vec::with_capacity(self.gc_floor.value_pool);
        new_value_pool.extend_from_slice(&old_value_pool[..self.gc_floor.value_pool]);
        let mut value_pool_remap: FastIntMap<(u32, u32), u32> =
            HashMap::with_hasher(FastIntBuildHasher);

        let old_byte_pool = std::mem::take(&mut self.byte_pool);
        let mut new_byte_pool = Vec::with_capacity(self.gc_floor.byte_pool);
        new_byte_pool.extend_from_slice(&old_byte_pool[..self.gc_floor.byte_pool]);
        let mut byte_pool_remap: FastIntMap<(u32, u32), u32> =
            HashMap::with_hasher(FastIntBuildHasher);

        let old_dict_entries = std::mem::take(&mut self.dict_entries);
        let mut new_dict_entries = Vec::with_capacity(self.gc_floor.dict_entries);
        new_dict_entries.extend_from_slice(&old_dict_entries[..self.gc_floor.dict_entries]);
        let mut dict_remap: FastIntMap<(u32, u32), u32> =
            HashMap::with_hasher(FastIntBuildHasher);

        let mut old_lambdas = std::mem::take(&mut self.lambdas);
        let mut new_lambdas = Vec::with_capacity(self.gc_floor.lambdas);
        for lam in old_lambdas.iter_mut().take(self.gc_floor.lambdas) {
            new_lambdas.push(std::mem::replace(
                lam,
                LambdaValue {
                    name: None,
                    params: Vec::new(),
                    rest_param: None,
                    body: Vec::new(),
                    env_id: 0,
                },
            ));
        }
        let mut lambda_remap = vec![u32::MAX; old_lambdas.len()];

        let old_natives = std::mem::take(&mut self.native_procs);
        let mut new_natives = Vec::with_capacity(self.gc_floor.native_procs);
        new_natives.extend_from_slice(&old_natives[..self.gc_floor.native_procs]);
        let mut native_remap = vec![u32::MAX; old_natives.len()];

        for local in slot_floor..self.slots.len() {
            if !live_local_slots[local] {
                continue;
            }
            match self.slots[local].payload {
                ValuePayload::String(idx) if idx >= string_floor_global => {
                    let li = (idx - self.base_strings) as usize;
                    let mapped = if string_remap[li] != u32::MAX {
                        string_remap[li]
                    } else {
                        let new_global = self.base_strings + new_strings.len() as u32;
                        new_strings.push(std::mem::take(&mut old_strings[li]));
                        string_remap[li] = new_global;
                        new_global
                    };
                    self.slots[local].payload = ValuePayload::String(mapped);
                }
                ValuePayload::Vector { start, len } if start >= value_pool_floor_global => {
                    let new_start = if len == 0 {
                        value_pool_floor_global
                    } else {
                        *value_pool_remap.entry((start, len)).or_insert_with(|| {
                            let ns = self.base_value_pool + new_value_pool.len() as u32;
                            let s = (start - self.base_value_pool) as usize;
                            new_value_pool.extend_from_slice(&old_value_pool[s..s + len as usize]);
                            ns
                        })
                    };
                    self.slots[local].payload = ValuePayload::Vector {
                        start: new_start,
                        len,
                    };
                }
                ValuePayload::Bytevector { start, len } if start >= byte_pool_floor_global => {
                    let new_start = if len == 0 {
                        byte_pool_floor_global
                    } else {
                        *byte_pool_remap.entry((start, len)).or_insert_with(|| {
                            let ns = self.base_byte_pool + new_byte_pool.len() as u32;
                            let s = (start - self.base_byte_pool) as usize;
                            new_byte_pool.extend_from_slice(&old_byte_pool[s..s + len as usize]);
                            ns
                        })
                    };
                    self.slots[local].payload = ValuePayload::Bytevector {
                        start: new_start,
                        len,
                    };
                }
                ValuePayload::Dict { start, len } if start >= dict_floor_global => {
                    let new_start = if len == 0 {
                        dict_floor_global
                    } else {
                        *dict_remap.entry((start, len)).or_insert_with(|| {
                            let ns = self.base_dict_entries + new_dict_entries.len() as u32;
                            let s = (start - self.base_dict_entries) as usize;
                            new_dict_entries
                                .extend_from_slice(&old_dict_entries[s..s + len as usize]);
                            ns
                        })
                    };
                    self.slots[local].payload = ValuePayload::Dict {
                        start: new_start,
                        len,
                    };
                }
                ValuePayload::Lambda(idx) if idx >= lambda_floor_global => {
                    let li = (idx - self.base_lambdas) as usize;
                    let mapped = if lambda_remap[li] != u32::MAX {
                        lambda_remap[li]
                    } else {
                        let new_global = self.base_lambdas + new_lambdas.len() as u32;
                        new_lambdas.push(std::mem::replace(
                            &mut old_lambdas[li],
                            LambdaValue {
                                name: None,
                                params: Vec::new(),
                                rest_param: None,
                                body: Vec::new(),
                                env_id: 0,
                            },
                        ));
                        lambda_remap[li] = new_global;
                        new_global
                    };
                    self.slots[local].payload = ValuePayload::Lambda(mapped);
                }
                ValuePayload::NativeProc(idx) if idx >= native_floor_global => {
                    let li = (idx - self.base_native_procs) as usize;
                    let mapped = if native_remap[li] != u32::MAX {
                        native_remap[li]
                    } else {
                        let new_global = self.base_native_procs + new_natives.len() as u32;
                        new_natives.push(old_natives[li].clone());
                        native_remap[li] = new_global;
                        new_global
                    };
                    self.slots[local].payload = ValuePayload::NativeProc(mapped);
                }
                _ => {}
            }
        }

        self.strings = new_strings;
        self.value_pool = new_value_pool;
        self.byte_pool = new_byte_pool;
        self.dict_entries = new_dict_entries;
        self.lambdas = new_lambdas;
        self.native_procs = new_natives;

        // 3. Sweep weak keyword_cache, ephemeral origin_read_cache, and dead extensions.
        let base_slots = self.base_slots;
        let is_id_live = |id: ValueId| -> bool {
            if id.0 < base_slots {
                return true;
            }
            let local = (id.0 - base_slots) as usize;
            local < slot_floor || live_local_slots.get(local).copied().unwrap_or(false)
        };
        let origin_floor = self.gc_floor.origin;

        self.keyword_cache.retain(|_, id| is_id_live(*id));
        self.origin_read_cache.retain(|(origin, _), val_id| {
            (origin.0 < origin_floor || live_origins.contains_key(origin)) && is_id_live(*val_id)
        });
        self.extensions
            .retain(|origin, _| origin.0 < origin_floor || live_origins.contains_key(origin));

        ArenaGcStats {
            live_slots,
            reclaimed_slots,
            free_slots_total,
            strings_before,
            strings_after: self.strings.len(),
            string_bytes_before,
            string_bytes_after: self.delta_string_bytes(),
            value_pool_before,
            value_pool_after: self.value_pool.len(),
            byte_pool_before,
            byte_pool_after: self.byte_pool.len(),
            dict_entries_before,
            dict_entries_after: self.dict_entries.len(),
            lambdas_before,
            lambdas_after: self.lambdas.len(),
            origin_cache_before,
            origin_cache_after: self.origin_read_cache.len(),
        }
    }

    #[inline]
    pub fn slot(&self, id: ValueId) -> &ValueSlot {
        if id.0 < self.base_slots {
            return self
                .base
                .as_deref()
                .expect("base_slots > 0 implies base")
                .slot(id);
        }
        &self.slots[(id.0 - self.base_slots) as usize]
    }

    #[inline]
    fn string_by_idx(&self, idx: u32) -> &str {
        if idx < self.base_strings {
            return self
                .base
                .as_deref()
                .expect("base_strings > 0 implies base")
                .string_by_idx(idx);
        }
        self.strings[(idx - self.base_strings) as usize].as_str()
    }

    #[inline]
    fn value_slice(&self, start: u32, len: u32) -> &[ValueId] {
        if start < self.base_value_pool {
            return self
                .base
                .as_deref()
                .expect("base_value_pool > 0 implies base")
                .value_slice(start, len);
        }
        let s = (start - self.base_value_pool) as usize;
        &self.value_pool[s..s + len as usize]
    }

    #[inline]
    fn byte_slice(&self, start: u32, len: u32) -> &[u8] {
        if start < self.base_byte_pool {
            return self
                .base
                .as_deref()
                .expect("base_byte_pool > 0 implies base")
                .byte_slice(start, len);
        }
        let s = (start - self.base_byte_pool) as usize;
        &self.byte_pool[s..s + len as usize]
    }

    #[inline]
    fn dict_slice(&self, start: u32, len: u32) -> &[(ValueId, ValueId)] {
        if start < self.base_dict_entries {
            return self
                .base
                .as_deref()
                .expect("base_dict_entries > 0 implies base")
                .dict_slice(start, len);
        }
        let s = (start - self.base_dict_entries) as usize;
        &self.dict_entries[s..s + len as usize]
    }

    #[inline]
    fn lambda_by_idx(&self, idx: u32) -> &LambdaValue {
        if idx < self.base_lambdas {
            return self
                .base
                .as_deref()
                .expect("base_lambdas > 0 implies base")
                .lambda_by_idx(idx);
        }
        &self.lambdas[(idx - self.base_lambdas) as usize]
    }

    #[inline]
    fn native_proc_by_idx(&self, idx: u32) -> &NativeProcValue {
        if idx < self.base_native_procs {
            return self
                .base
                .as_deref()
                .expect("base_native_procs > 0 implies base")
                .native_proc_by_idx(idx);
        }
        &self.native_procs[(idx - self.base_native_procs) as usize]
    }

    pub fn kind(&self, id: ValueId) -> ValueKind {
        self.slot(id).kind()
    }

    pub fn origin(&self, id: ValueId) -> OriginId {
        self.slot(id).origin
    }

    pub fn prov(&self, id: ValueId) -> ProvSetId {
        self.slot(id).prov
    }

    pub fn span(&self, id: ValueId) -> Option<Span> {
        self.slot(id).span
    }

    pub fn site_id(&self, id: ValueId) -> Option<u32> {
        self.slot(id).site_id
    }

    pub fn flags(&self, id: ValueId) -> u16 {
        self.slot(id).flags
    }

    pub fn ext_tag(&self, id: ValueId) -> ExtTag {
        self.slot(id).ext_tag
    }

    pub fn as_bool(&self, id: ValueId) -> Option<bool> {
        match self.slot(id).payload {
            ValuePayload::Bool(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_exact(&self, id: ValueId) -> Option<AExact> {
        match self.slot(id).payload {
            ValuePayload::Exact(e) => Some(e),
            _ => None,
        }
    }

    pub fn as_inexact(&self, id: ValueId) -> Option<AInexact> {
        match self.slot(id).payload {
            ValuePayload::Inexact(i) => Some(i),
            _ => None,
        }
    }

    pub fn as_char(&self, id: ValueId) -> Option<char> {
        match self.slot(id).payload {
            ValuePayload::Char(c) => Some(c),
            _ => None,
        }
    }

    pub fn as_symbol(&self, id: ValueId) -> Option<SymbolId> {
        match self.slot(id).payload {
            ValuePayload::Symbol(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_keyword(&self, id: ValueId) -> Option<SymbolId> {
        match self.slot(id).payload {
            ValuePayload::Keyword(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_kernel_keyword(&self, id: ValueId) -> Option<SymbolId> {
        match self.slot(id).payload {
            ValuePayload::KernelKeyword(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_string(&self, id: ValueId) -> Option<&str> {
        match self.slot(id).payload {
            ValuePayload::String(idx) => Some(self.string_by_idx(idx)),
            _ => None,
        }
    }

    pub fn as_pair(&self, id: ValueId) -> Option<(ValueId, ValueId)> {
        match self.slot(id).payload {
            ValuePayload::Pair { car, cdr } => Some((car, cdr)),
            _ => None,
        }
    }

    pub fn as_vector(&self, id: ValueId) -> Option<&[ValueId]> {
        match self.slot(id).payload {
            ValuePayload::Vector { start, len } => Some(self.value_slice(start, len)),
            _ => None,
        }
    }

    pub fn as_bytevector(&self, id: ValueId) -> Option<&[u8]> {
        match self.slot(id).payload {
            ValuePayload::Bytevector { start, len } => Some(self.byte_slice(start, len)),
            _ => None,
        }
    }

    pub fn as_dict(&self, id: ValueId) -> Option<&[(ValueId, ValueId)]> {
        match self.slot(id).payload {
            ValuePayload::Dict { start, len } => Some(self.dict_slice(start, len)),
            _ => None,
        }
    }

    pub fn as_lambda(&self, id: ValueId) -> Option<&LambdaValue> {
        match self.slot(id).payload {
            ValuePayload::Lambda(idx) => Some(self.lambda_by_idx(idx)),
            _ => None,
        }
    }

    pub fn as_native_proc(&self, id: ValueId) -> Option<&NativeProcValue> {
        match self.slot(id).payload {
            ValuePayload::NativeProc(idx) => Some(self.native_proc_by_idx(idx)),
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
                return self.string_by_idx(ix) == self.string_by_idx(iy);
            }
            (
                ValuePayload::Bytevector { start: sx0, len: lx },
                ValuePayload::Bytevector { start: sy0, len: ly },
            ) => {
                return lx == ly && self.byte_slice(sx0, lx) == self.byte_slice(sy0, ly);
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
                    if self.string_by_idx(ix) != self.string_by_idx(iy) {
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
                    if self.byte_slice(sx0, lx) != self.byte_slice(sy0, ly) {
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
                    let vx = self.value_slice(sx0, lx);
                    let vy = self.value_slice(sy0, ly);
                    for i in 0..lx as usize {
                        stack.push((vx[i], vy[i]));
                    }
                }
                (
                    ValuePayload::Dict { start: sx0, len: lx },
                    ValuePayload::Dict { start: sy0, len: ly },
                ) => {
                    if lx != ly {
                        return false;
                    }
                    let ex = self.dict_slice(sx0, lx);
                    let ey = self.dict_slice(sy0, ly);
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
                out.push_str(&arrival_syntax::encode_scheme_string(self.string_by_idx(idx)));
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
                let elems = self.value_slice(start, len);
                for (i, &el) in elems.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    self.fmt_into(el, out, active);
                }
                out.push(if eval_vec { ']' } else { ')' });
                active.remove(&slot.origin);
            }
            ValuePayload::Bytevector { start, len } => {
                out.push_str("#u8(");
                let bytes = self.byte_slice(start, len);
                for (i, &b) in bytes.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    out.push_str(&b.to_string());
                }
                out.push(')');
            }
            ValuePayload::Dict { start, len } => {
                if !active.insert(slot.origin) {
                    out.push_str("#<cycle>");
                    return;
                }
                out.push('{');
                let entries = self.dict_slice(start, len);
                for (i, &(k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    self.fmt_into(k, out, active);
                    out.push(' ');
                    self.fmt_into(v, out, active);
                }
                out.push('}');
                active.remove(&slot.origin);
            }
            ValuePayload::Lambda(_) => out.push_str("#<lambda>"),
            ValuePayload::NativeProc(idx) => {
                let name = self.symbol_name(self.native_proc_by_idx(idx).name);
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
        if let Some(base) = &self.base {
            self.slots.clear();
            self.prov = base.prov.clone();
            self.next_origin = self.base_origin;
        } else {
            self.slots.truncate(CANONICAL_POOL_COUNT);
            self.prov.clear();
            self.next_origin = CANONICAL_POOL_COUNT as u32;
        }
        self.strings.clear();
        self.value_pool.clear();
        self.byte_pool.clear();
        self.dict_entries.clear();
        self.lambdas.clear();
        self.native_procs.clear();
        self.symbols.clear();
        self.keyword_cache.clear();
        self.extensions.clear();
        self.origin_read_cache.clear();
        self.free_slots.clear();
        self.alloc_log = None;
        self.default_alloc_flags = ValueFlags::NONE;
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
            debug_assert!(
                target.is_mutable_slot(dst_id),
                "promote_inner must never mutate canonical or base slots in place"
            );
            let dst_origin = *origin_map
                .entry(src_slot.origin)
                .or_insert_with(|| target.slot(dst_id).origin);
            {
                let slot = target.slot_mut_unchecked(dst_id);
                *slot = ValueSlot {
                    origin: dst_origin,
                    prov: prov.into_prov(),
                    payload: slot.payload,
                    ..src_slot
                };
            }
            if src_slot.ext_tag != BASE_EXT_TAG
                && let Some(ext) = self.extension_by_origin(src_slot.origin).cloned()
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
                let dst = if e.denom() == 1
                    && let Some(canonical) = Self::small_int_id(e.num())
                    && dst_prov == EMPTY_PROVENANCE
                    && src_slot.span.is_none()
                    && src_slot.flags == ValueFlags::NONE
                    && src_slot.site_id.is_none()
                    && src_slot.ext_tag == BASE_EXT_TAG
                {
                    prov.assert_canonical_empty();
                    canonical
                } else {
                    let d = target.alloc_exact_fresh(e);
                    finish(target, d, origin_map, prov);
                    d
                };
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
                let dst = target.alloc_string(self.string_by_idx(idx).to_owned());
                finish(target, dst, origin_map, prov);
                id_map.insert(src_id, dst);
                Ok(dst)
            }
            ValuePayload::Bytevector { start, len } => {
                let bytes = self.byte_slice(start, len);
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
                let elems = self.value_slice(start, len);
                let mut dst_elems = Vec::with_capacity(elems.len());
                for &e in elems {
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
                let entries = self.dict_slice(start, len);
                let mut dst_entries = Vec::with_capacity(entries.len());
                for &(k, v) in entries {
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
                let np = self.native_proc_by_idx(idx);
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

    pub fn from_arena(arena: ValueArena) -> Self {
        Self {
            arena,
            epochs: Vec::new(),
        }
    }

    pub fn into_arena(self) -> ValueArena {
        self.arena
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
            slot_mark: self.arena.slot_count(),
            string_mark: self.arena.string_count(),
            value_pool_mark: self.arena.value_pool_count(),
            byte_pool_mark: self.arena.byte_pool_count(),
            dict_mark: self.arena.dict_entry_count(),
            lambda_mark: self.arena.lambda_count(),
            native_mark: self.arena.native_proc_count(),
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

    /// Create a lightweight `O(1)` read-through delta overlay over an immutable base
    /// [`ValueArena`] without cloning Epoch 0 or session slots.
    pub fn with_base(base: Arc<ValueArena>) -> Self {
        Self {
            arena: ValueArena::fork_overlay(base),
        }
    }

    /// Number of scratch-only delta slots allocated since construction or last [`Self::reset`].
    pub fn delta_slot_count(&self) -> usize {
        self.arena.delta_slot_count()
    }

    /// Reset all allocations back to the base/canonical watermark in `O(1)` amortized time,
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
        assert_eq!(scratch.slot_count(), CANONICAL_POOL_COUNT);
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

    #[test]
    fn small_int_pool_zero_alloc_and_provenance_immutability() {
        let mut scratch = WireScratchArena::new();
        let mut slab = SessionSlab::new();

        let base_slots = scratch.slot_count();
        assert_eq!(base_slots, CANONICAL_POOL_COUNT);

        // Every integer in -1024..=4096 resolves in O(1) with zero new slots.
        for n in [ValueArena::SMALL_INT_MIN, -1, 0, 1, 42, ValueArena::SMALL_INT_MAX] {
            let a = scratch.alloc_exact_int(n).unwrap();
            let b = scratch.alloc_exact(AExact::from_int(n).unwrap());
            assert_eq!(a, b);
            assert!(ValueArena::is_canonical_small_int(a));
            assert_eq!(scratch.as_exact(a), Some(AExact::from_int(n).unwrap()));
        }
        assert_eq!(scratch.slot_count(), base_slots);

        // Out-of-range integers and non-integer rationals still allocate fresh slots.
        let low = scratch.alloc_exact_int(ValueArena::SMALL_INT_MIN - 1).unwrap();
        let high = scratch.alloc_exact_int(ValueArena::SMALL_INT_MAX + 1).unwrap();
        let half = scratch.alloc_exact(AExact::new(1, 2).unwrap());
        assert!(!ValueArena::is_canonical_small_int(low));
        assert!(!ValueArena::is_canonical_small_int(high));
        assert!(!ValueArena::is_canonical_small_int(half));
        assert_eq!(scratch.slot_count(), base_slots + 3);

        // Attaching provenance never mutates the canonical small-int slot in place.
        let p = scratch.prov.mint(99);
        let canon_42 = scratch.alloc_exact_int(42).unwrap();
        let stamped_42 = scratch.alloc_exact_int_with_prov(42, p).unwrap();
        let stamped_42_via_with = scratch.with_provenance(canon_42, p);
        assert_ne!(canon_42, stamped_42);
        assert_ne!(canon_42, stamped_42_via_with);
        assert_eq!(scratch.prov(canon_42), EMPTY_PROVENANCE);
        assert_eq!(scratch.prov(stamped_42), p);
        assert!(scratch.eq(canon_42, stamped_42));
        assert!(scratch.eqv(canon_42, stamped_42));
        assert!(scratch.equal(canon_42, stamped_42));

        // Promoting stamped small int mints a fresh slot in slab; canonical slot stays clean.
        let slab_before = slab.slot_count();
        let promoted_clean = scratch.promote_to(canon_42, &mut slab).unwrap();
        assert_eq!(promoted_clean, canon_42);
        assert_eq!(slab.slot_count(), slab_before);

        let promoted_stamped = scratch.promote_to(stamped_42, &mut slab).unwrap();
        assert_ne!(promoted_stamped, canon_42);
        assert_eq!(slab.prov(canon_42), EMPTY_PROVENANCE);
        assert_eq!(slab.prov.members(slab.prov(promoted_stamped)), vec![99]);
        assert!(slab.eq(canon_42, promoted_stamped));
        assert!(slab.eqv(canon_42, promoted_stamped));
        assert!(slab.equal(canon_42, promoted_stamped));

        // Reset preserves Epoch 0 canonical small-int pool.
        scratch.reset();
        assert_eq!(scratch.slot_count(), CANONICAL_POOL_COUNT);
        assert_eq!(scratch.as_exact(canon_42), Some(AExact::from_int(42).unwrap()));
        assert_eq!(scratch.prov(canon_42), EMPTY_PROVENANCE);
    }

    #[test]
    fn wire_scratch_read_through_delta_overlay_and_reset() {
        let mut base = ValueArena::new();
        let base_str = base.alloc_string("epoch0-value");
        let base_sym = base.intern_symbol("shared-sym");
        let base_seven = base.alloc_exact_int(7).unwrap();
        let base_vec = base.alloc_vector(&[base_str, base_seven], 0);
        base.attach_extension(
            base_str,
            ExtEntry {
                tag: ExtTag(5),
                payload: ExtPayload::Json(json!({ "origin": "base" })),
            },
        );
        let base_total = base.slot_count();
        let base_arc = Arc::new(base);

        let mut scratch = WireScratchArena::with_base(Arc::clone(&base_arc));
        assert_eq!(scratch.delta_slot_count(), 0);
        assert_eq!(scratch.slot_count(), base_total);
        // Reads through to base without cloning.
        assert_eq!(scratch.as_string(base_str), Some("epoch0-value"));
        assert_eq!(scratch.symbol_name(base_sym), "shared-sym");
        assert_eq!(scratch.lookup_symbol("shared-sym"), Some(base_sym));
        assert_eq!(scratch.as_vector(base_vec).unwrap().len(), 2);
        assert_eq!(scratch.ext_tag(base_str), ExtTag(5));

        // Delta allocations append only to scratch.
        let delta_str = scratch.alloc_string("wire-local");
        let delta_pair = scratch.cons(base_str, delta_str);
        assert_eq!(scratch.delta_slot_count(), 2);

        let mut slab = SessionSlab::from_arena(ValueArena::fork_overlay(Arc::clone(&base_arc)));
        let promoted = scratch.promote_to(delta_pair, &mut slab).unwrap();
        let (p_car, p_cdr) = slab.as_pair(promoted).unwrap();
        assert_eq!(slab.as_string(p_car), Some("epoch0-value"));
        assert_eq!(slab.ext_tag(p_car), ExtTag(5));
        assert_eq!(slab.as_string(p_cdr), Some("wire-local"));

        // Escaping lambda is still rejected from overlay scratch.
        let x = scratch.intern_symbol("x");
        let body = scratch.alloc_symbol_id(x);
        let lam = scratch.alloc_lambda(LambdaValue {
            name: None,
            params: vec![x],
            rest_param: None,
            body: vec![body],
            env_id: 0,
        });
        assert_eq!(
            scratch.promote_to(lam, &mut slab).unwrap_err().code(),
            "E-HERMETIC-CLOSURE-ESCAPE"
        );

        // Reset clears only delta while keeping base intact.
        scratch.reset();
        assert_eq!(scratch.delta_slot_count(), 0);
        assert_eq!(scratch.slot_count(), base_total);
        assert_eq!(scratch.as_string(base_str), Some("epoch0-value"));
    }

    #[test]
    fn epoch1_gc_sweep_reclaims_slots_compacts_side_pools_and_preserves_sharing() {
        let mut base = ValueArena::new();
        let epoch0_str = base.alloc_string("immortal-epoch0");
        let epoch0_vec = base.alloc_vector(&[epoch0_str], 0);
        let base_arc = Arc::new(base);

        let mut arena = ValueArena::fork_overlay(Arc::clone(&base_arc));

        // Allocate live Epoch 1 values including a provenance-stamped alias sharing the same string index.
        let live_str = arena.alloc_string("survivor-string");
        let p = arena.prov.mint(42);
        let live_str_stamped = arena.with_provenance(live_str, p);
        let live_bv = arena.alloc_bytevector(&[1, 2, 3, 4]);
        let live_kw = arena.alloc_keyword("k");
        let live_dict = arena.alloc_dict(&[(live_kw, live_str)], 0);
        let live_vec = arena.alloc_vector(&[live_str_stamped, live_bv, live_dict], 0);

        let live_host = arena.alloc_host_object(HostHandle {
            realm_id: 1,
            handle_id: 1,
            origin_id: 1,
        });
        let field_sym = arena.intern_symbol("cached");
        let cached_live_val = arena.alloc_string("cached-for-live-host");
        arena.cache_origin_field(arena.origin(live_host), field_sym, cached_live_val);

        let dead_host = arena.alloc_host_object(HostHandle {
            realm_id: 1,
            handle_id: 2,
            origin_id: 2,
        });
        let cached_dead_val = arena.alloc_string("cached-for-dead-host");
        arena.cache_origin_field(arena.origin(dead_host), field_sym, cached_dead_val);

        // Allocate 10,000 dead strings, vectors, bytevectors, and dicts.
        for i in 0..2_500u32 {
            let s = arena.alloc_string(format!("temp-garbage-string-{i:06}"));
            let bv = arena.alloc_bytevector(&[0xaa; 16]);
            let v = arena.alloc_vector(&[s, bv], 0);
            let _d = arena.alloc_dict(&[(live_kw, v)], 0);
        }

        let delta_before = arena.delta_slot_count();
        assert!(delta_before > 10_000);
        assert!(arena.delta_string_count() > 2_500);
        assert!(arena.delta_value_pool_len() > 5_000);
        assert!(arena.delta_byte_pool_len() > 40_000);
        assert!(arena.delta_dict_entries_len() > 2_500);

        // Mark only live roots + reachable children + live host's cached field.
        let base_slots = arena.base_slot_count();
        let mut live_local = vec![false; arena.delta_slot_count()];
        let mut live_origins: FastIntMap<OriginId, ()> = HashMap::with_hasher(FastIntBuildHasher);
        let mut work = vec![live_vec, live_host, cached_live_val, live_str];
        while let Some(id) = work.pop() {
            if id.0 < base_slots {
                continue;
            }
            let local = (id.0 - base_slots) as usize;
            if !live_local[local] {
                live_local[local] = true;
                live_origins.insert(arena.origin(id), ());
                arena.trace_value_children(id, |c| work.push(c), |_| {});
            }
        }

        let stats = arena.epoch1_gc_sweep(&live_local, &live_origins);
        assert!(stats.reclaimed_slots > 9_900, "stats={stats:?}");
        assert_eq!(stats.strings_after, 2); // live_str + cached_live_val (live_str_stamped shares live_str)
        assert_eq!(stats.value_pool_after, 3);
        assert_eq!(stats.byte_pool_after, 4);
        assert_eq!(stats.dict_entries_after, 1);
        assert_eq!(stats.origin_cache_before, 2);
        assert_eq!(stats.origin_cache_after, 1);

        // Non-moving invariant: every live ValueId is still valid at its original index.
        assert_eq!(arena.as_string(epoch0_str), Some("immortal-epoch0"));
        assert_eq!(arena.as_vector(epoch0_vec), Some(&[epoch0_str][..]));
        assert_eq!(arena.as_string(live_str), Some("survivor-string"));
        assert_eq!(arena.as_string(live_str_stamped), Some("survivor-string"));
        assert_eq!(arena.prov(live_str_stamped), p);
        assert_eq!(arena.as_bytevector(live_bv), Some(&[1u8, 2, 3, 4][..]));
        assert_eq!(arena.as_dict(live_dict), Some(&[(live_kw, live_str)][..]));
        assert_eq!(
            arena.as_vector(live_vec),
            Some(&[live_str_stamped, live_bv, live_dict][..])
        );
        assert_eq!(
            arena.get_cached_origin_field(arena.origin(live_host), field_sym),
            Some(cached_live_val)
        );
        assert_eq!(arena.as_string(cached_live_val), Some("cached-for-live-host"));

        // Subsequent allocations reuse free_slots without growing slots.len().
        let slots_after_gc = arena.delta_slot_count();
        for _ in 0..100 {
            let _ = arena.alloc_string("reused");
        }
        assert_eq!(arena.delta_slot_count(), slots_after_gc);
    }
}
