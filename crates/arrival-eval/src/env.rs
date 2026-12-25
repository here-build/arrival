//! Lexical environment frames, Ruling 1a single-assignment discipline,
//! multi-turn `LexicalScope` sessions, and sealed `CompiledResolutionChain` snapshots.

use crate::capability::{HostFnSpec, NativeDef};
use arrival_core::{ArrivalError, FastIntBuildHasher, SymbolId, ValueId};
use arrival_semantic_model::{CapabilityManifest, DoorMeta};
use std::collections::HashMap;
use std::sync::Arc;

/// Maximum bindings stored linearly before promoting to an `O(1)` `HashMap` index.
const SMALL_FRAME_THRESHOLD: usize = 16;

/// Minimum bindings in a sealed frame to promote linear overflow to an `O(1)` `HashMap` index.
const SEALED_MAP_THRESHOLD: usize = 8;

/// Fixed inline binding slots stored inside an [`EnvFrame`] without any heap allocation.
const INLINE_BINDINGS: usize = 4;

/// Sentinel stored in [`PackedCell`] representing an uninitialized `letrec` slot.
const UNINIT_VALUE_ID: u32 = u32::MAX;

/// Compact index identifying an [`EnvFrame`] inside an [`EnvStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FrameId(pub u32);

/// Fast-path identifier for core pure primitives dispatched directly inside the trampoline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FastOp {
    None,
    Add,
    Sub,
    Mul,
    Modulo,
    NumEq,
    NumLt,
    NumLe,
    NumGt,
    NumGe,
    ZeroP,
    EvenP,
    OddP,
    NullP,
    PairP,
    Car,
    Cdr,
    Cons,
    Not,
    EqP,
}

/// Slot state inside an [`EnvFrame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingCell {
    /// Reserved for `letrec` / `letrec*` prior to evaluating the initializer expression.
    Uninitialized,
    /// Immutable single-assignment binding value.
    Bound(ValueId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PackedCell(u32);

impl PackedCell {
    const UNINIT: Self = Self(UNINIT_VALUE_ID);

    #[inline]
    fn bound(v: ValueId) -> Self {
        debug_assert_ne!(v.0, UNINIT_VALUE_ID);
        Self(v.0)
    }

    #[inline]
    fn unpack(self) -> BindingCell {
        if self.0 == UNINIT_VALUE_ID {
            BindingCell::Uninitialized
        } else {
            BindingCell::Bound(ValueId(self.0))
        }
    }

    #[inline]
    fn as_lookup(self) -> LookupResult {
        if self.0 == UNINIT_VALUE_ID {
            LookupResult::Uninitialized
        } else {
            LookupResult::Bound(ValueId(self.0))
        }
    }
}

/// Error returned by allocation-free [`EnvFrame::bind_once_raw`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindError {
    Sealed,
    Duplicate,
}

/// Result of inspecting a single symbol along a frame chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookupResult {
    Bound(ValueId),
    Uninitialized,
    Missing,
}

#[derive(Debug, Clone)]
enum OverflowStorage {
    /// Linear overflow for 5..15 bindings (entries beyond the 4 inline slots, or any
    /// `ValueId(u32::MAX)` sentinel edge case).
    Vec(Vec<(SymbolId, BindingCell)>),
    /// `O(1)` hash index for `>= 16` bindings or sealed medium/large frames.
    /// Invariant: when `Map` is active, `EnvFrame::inline_len == 0` so all entries live
    /// in the map and `get_cell` performs a single `O(1)` lookup with no inline scan.
    Map(HashMap<SymbolId, BindingCell, FastIntBuildHasher>),
}

impl OverflowStorage {
    #[inline]
    fn get_cell(&self, name: SymbolId) -> LookupResult {
        match self {
            OverflowStorage::Vec(vec) => {
                for &(k, v) in vec.iter() {
                    if k == name {
                        return match v {
                            BindingCell::Bound(id) => LookupResult::Bound(id),
                            BindingCell::Uninitialized => LookupResult::Uninitialized,
                        };
                    }
                }
                LookupResult::Missing
            }
            OverflowStorage::Map(map) => match map.get(&name) {
                Some(BindingCell::Bound(v)) => LookupResult::Bound(*v),
                Some(BindingCell::Uninitialized) => LookupResult::Uninitialized,
                None => LookupResult::Missing,
            },
        }
    }
}

const ZERO_INLINE: (SymbolId, PackedCell) = (SymbolId(0), PackedCell::UNINIT);

/// Single lexical environment frame obeying Ruling 1a (single-assignment, sealable).
///
/// Sized to fit within a single 64-byte cache line: up to 4 bindings live inline with
/// zero heap allocation, and `reset_frame_in_place` / `recycle_unescaped_chain` reset
/// `inline_len = 0` without re-zeroing the inline array.
#[derive(Debug, Clone)]
pub struct EnvFrame {
    overflow: Option<Box<OverflowStorage>>,
    inline: [(SymbolId, PackedCell); INLINE_BINDINGS],
    parent: Option<FrameId>,
    lookup_parent: Option<FrameId>,
    inline_len: u8,
    sealed: bool,
    escaped: bool,
}

const _: () = assert!(std::mem::size_of::<EnvFrame>() <= 64);

impl EnvFrame {
    #[inline]
    pub fn new(parent: Option<FrameId>) -> Self {
        Self {
            overflow: None,
            inline: [ZERO_INLINE; INLINE_BINDINGS],
            parent,
            lookup_parent: parent,
            inline_len: 0,
            sealed: false,
            escaped: false,
        }
    }

    #[inline]
    fn with_lookup_parent(parent: Option<FrameId>, lookup_parent: Option<FrameId>) -> Self {
        Self {
            overflow: None,
            inline: [ZERO_INLINE; INLINE_BINDINGS],
            parent,
            lookup_parent,
            inline_len: 0,
            sealed: false,
            escaped: false,
        }
    }

    #[inline]
    pub fn parent(&self) -> Option<FrameId> {
        self.parent
    }

    #[inline]
    pub fn is_sealed(&self) -> bool {
        self.sealed
    }

    #[inline]
    pub fn is_escaped(&self) -> bool {
        self.escaped
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.inline_len == 0
            && match self.overflow.as_deref() {
                None => true,
                Some(OverflowStorage::Vec(v)) => v.is_empty(),
                Some(OverflowStorage::Map(m)) => m.is_empty(),
            }
    }

    #[inline]
    fn promote_to_map(&mut self) {
        let inline_n = self.inline_len as usize;
        let overflow_len = match self.overflow.as_deref() {
            Some(OverflowStorage::Vec(v)) => v.len(),
            Some(OverflowStorage::Map(_)) => return,
            None => 0,
        };
        let total = inline_n + overflow_len;
        let mut map = HashMap::with_capacity_and_hasher(
            total.saturating_mul(2).max(16),
            FastIntBuildHasher,
        );
        for &(k, v) in &self.inline[..inline_n] {
            map.insert(k, v.unpack());
        }
        if let Some(ov) = self.overflow.as_deref_mut()
            && let OverflowStorage::Vec(vec) = ov
        {
            for (k, v) in vec.drain(..) {
                map.insert(k, v);
            }
        }
        self.inline_len = 0;
        self.overflow = Some(Box::new(OverflowStorage::Map(map)));
    }

    #[inline]
    pub fn seal(&mut self) {
        self.sealed = true;
        if let Some(OverflowStorage::Vec(vec)) = self.overflow.as_deref()
            && (self.inline_len as usize) + vec.len() >= SEALED_MAP_THRESHOLD
        {
            self.promote_to_map();
        }
    }

    #[inline]
    fn insert_unchecked_cell(&mut self, name: SymbolId, cell: BindingCell) {
        if let Some(ov) = self.overflow.as_deref_mut() {
            match ov {
                OverflowStorage::Map(map) => {
                    map.insert(name, cell);
                    return;
                }
                OverflowStorage::Vec(vec) => {
                    vec.push((name, cell));
                    if (self.inline_len as usize) + vec.len() >= SMALL_FRAME_THRESHOLD {
                        self.promote_to_map();
                    }
                    return;
                }
            }
        }
        let n = self.inline_len as usize;
        let packed = match cell {
            BindingCell::Bound(v) if v.0 != UNINIT_VALUE_ID => Some(PackedCell::bound(v)),
            BindingCell::Uninitialized => Some(PackedCell::UNINIT),
            _ => None,
        };
        if let Some(p) = packed
            && n < INLINE_BINDINGS
        {
            self.inline[n] = (name, p);
            self.inline_len = (n + 1) as u8;
            return;
        }
        let mut vec = Vec::with_capacity(4);
        vec.push((name, cell));
        self.overflow = Some(Box::new(OverflowStorage::Vec(vec)));
    }

    /// Allocation-free Ruling 1a single-assignment binding.
    #[inline]
    pub fn bind_once_raw(&mut self, name: SymbolId, value: ValueId) -> Result<(), BindError> {
        if self.sealed {
            return Err(BindError::Sealed);
        }
        if self.contains_key(name) {
            return Err(BindError::Duplicate);
        }
        self.insert_unchecked_cell(name, BindingCell::Bound(value));
        Ok(())
    }

    /// Ruling 1a single-assignment binding.
    ///
    /// # Errors
    /// Returns [`ArrivalError::RedefinitionError`] if this frame is sealed or already
    /// contains a binding for `name`.
    pub fn bind_once(
        &mut self,
        name: SymbolId,
        value: ValueId,
        name_str: &str,
    ) -> Result<(), ArrivalError> {
        match self.bind_once_raw(name, value) {
            Ok(()) => Ok(()),
            Err(BindError::Sealed) => Err(ArrivalError::redefinition(name_str)
                .with_hint("this scope frame is sealed; start a new turn or use a nested let to shadow")),
            Err(BindError::Duplicate) => Err(ArrivalError::redefinition(name_str)
                .with_hint("define is single-assignment in the same scope; pick a fresh name or shadow in a nested let / new turn")),
        }
    }

    /// Allocation-free reservation of an uninitialized slot for `letrec` / `letrec*`.
    #[inline]
    pub fn reserve_slot_raw(&mut self, name: SymbolId) -> Result<(), BindError> {
        if self.sealed {
            return Err(BindError::Sealed);
        }
        if self.contains_key(name) {
            return Err(BindError::Duplicate);
        }
        self.insert_unchecked_cell(name, BindingCell::Uninitialized);
        Ok(())
    }

    /// Reserve an uninitialized slot for `letrec` / `letrec*` mutual recursion.
    ///
    /// # Errors
    /// Returns [`ArrivalError::RedefinitionError`] if the frame is sealed or already defines `name`.
    pub fn reserve_slot(&mut self, name: SymbolId, name_str: &str) -> Result<(), ArrivalError> {
        match self.reserve_slot_raw(name) {
            Ok(()) => Ok(()),
            Err(BindError::Sealed) => Err(ArrivalError::redefinition(name_str)
                .with_hint("cannot reserve a binding inside a sealed frame")),
            Err(BindError::Duplicate) => Err(ArrivalError::redefinition(name_str)
                .with_hint("duplicate binding name in letrec/letrec*")),
        }
    }

    /// Allocation-free fill of a previously reserved `Uninitialized` slot.
    #[inline]
    pub fn init_reserved_raw(&mut self, name: SymbolId, value: ValueId) -> Result<(), BindError> {
        if self.sealed {
            return Err(BindError::Sealed);
        }
        let n = self.inline_len as usize;
        for i in 0..n {
            if self.inline[i].0 == name {
                if self.inline[i].1 != PackedCell::UNINIT {
                    return Err(BindError::Duplicate);
                }
                if value.0 != UNINIT_VALUE_ID {
                    self.inline[i].1 = PackedCell::bound(value);
                    return Ok(());
                }
                // Edge case: ValueId(u32::MAX) cannot be packed inline; move slot to overflow.
                self.inline[i] = self.inline[n - 1];
                self.inline_len = (n - 1) as u8;
                match self.overflow.as_deref_mut() {
                    Some(OverflowStorage::Vec(vec)) => {
                        vec.push((name, BindingCell::Bound(value)));
                    }
                    Some(OverflowStorage::Map(map)) => {
                        map.insert(name, BindingCell::Bound(value));
                    }
                    None => {
                        self.overflow = Some(Box::new(OverflowStorage::Vec(vec![(
                            name,
                            BindingCell::Bound(value),
                        )])));
                    }
                }
                return Ok(());
            }
        }
        match self.overflow.as_deref_mut() {
            None => Err(BindError::Duplicate),
            Some(OverflowStorage::Vec(vec)) => {
                for (k, cell) in vec.iter_mut() {
                    if *k == name && matches!(cell, BindingCell::Uninitialized) {
                        *cell = BindingCell::Bound(value);
                        return Ok(());
                    }
                }
                Err(BindError::Duplicate)
            }
            Some(OverflowStorage::Map(map)) => match map.get_mut(&name) {
                Some(cell @ BindingCell::Uninitialized) => {
                    *cell = BindingCell::Bound(value);
                    Ok(())
                }
                _ => Err(BindError::Duplicate),
            },
        }
    }

    /// Fill a previously reserved `Uninitialized` slot exactly once.
    ///
    /// # Errors
    /// Returns [`ArrivalError::RedefinitionError`] if the frame is sealed or the slot is not `Uninitialized`.
    pub fn init_reserved(
        &mut self,
        name: SymbolId,
        value: ValueId,
        name_str: &str,
    ) -> Result<(), ArrivalError> {
        self.init_reserved_raw(name, value)
            .map_err(|_| ArrivalError::redefinition(name_str))
    }

    #[inline]
    pub fn get(&self, name: SymbolId) -> Option<ValueId> {
        match self.get_cell(name) {
            LookupResult::Bound(v) => Some(v),
            LookupResult::Uninitialized | LookupResult::Missing => None,
        }
    }

    #[inline]
    pub fn get_cell(&self, name: SymbolId) -> LookupResult {
        let n = self.inline_len as usize;
        let mut i = 0;
        while i < n {
            let (k, v) = self.inline[i];
            if k == name {
                return v.as_lookup();
            }
            i += 1;
        }
        if let Some(ov) = self.overflow.as_deref() {
            return ov.get_cell(name);
        }
        LookupResult::Missing
    }

    #[inline]
    pub fn contains_key(&self, name: SymbolId) -> bool {
        !matches!(self.get_cell(name), LookupResult::Missing)
    }

    /// Iterate over all `(SymbolId, BindingCell)` entries in this frame.
    pub fn bindings_iter(&self) -> impl Iterator<Item = (SymbolId, BindingCell)> + '_ {
        enum OverflowIter<'a> {
            None,
            Vec(std::slice::Iter<'a, (SymbolId, BindingCell)>),
            Map(std::collections::hash_map::Iter<'a, SymbolId, BindingCell>),
        }
        struct Iter<'a> {
            inline: std::slice::Iter<'a, (SymbolId, PackedCell)>,
            overflow: OverflowIter<'a>,
        }
        impl Iterator for Iter<'_> {
            type Item = (SymbolId, BindingCell);
            #[inline]
            fn next(&mut self) -> Option<Self::Item> {
                if let Some(&(k, v)) = self.inline.next() {
                    return Some((k, v.unpack()));
                }
                match &mut self.overflow {
                    OverflowIter::None => None,
                    OverflowIter::Vec(it) => it.next().copied(),
                    OverflowIter::Map(it) => it.next().map(|(&k, &v)| (k, v)),
                }
            }
        }
        let overflow = match self.overflow.as_deref() {
            None => OverflowIter::None,
            Some(OverflowStorage::Vec(v)) => OverflowIter::Vec(v.iter()),
            Some(OverflowStorage::Map(m)) => OverflowIter::Map(m.iter()),
        };
        Iter {
            inline: self.inline[..self.inline_len as usize].iter(),
            overflow,
        }
    }
}

/// Arena-like flat store of [`EnvFrame`]s supporting iterative lookup, ancestor-shadowing
/// splits, monotonic escape propagation, and `O(1)` tail-call frame recycling.
#[derive(Debug, Default, Clone)]
pub struct EnvStore {
    frames: Vec<EnvFrame>,
    free_frames: Vec<FrameId>,
    /// Epoch 0 immortal frame floor; frames `< gc_floor` are never swept by [`Self::gc_sweep`].
    gc_floor: usize,
}

impl EnvStore {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    fn collapse_lookup_parent(&self, parent: Option<FrameId>) -> Option<FrameId> {
        let mut cursor = parent;
        while let Some(fid) = cursor {
            let f = &self.frames[fid.0 as usize];
            if f.sealed && f.is_empty() {
                cursor = f.lookup_parent;
            } else {
                return Some(fid);
            }
        }
        None
    }

    /// Monotonically mark `frame` and every lexical ancestor along `parent` as escaped,
    /// stopping at the first frame already marked `escaped` (amortized `O(1)` per frame).
    #[inline]
    pub fn mark_escaped_chain(&mut self, mut frame: FrameId) {
        loop {
            let Some(f) = self.frames.get_mut(frame.0 as usize) else {
                break;
            };
            if f.escaped {
                break;
            }
            f.escaped = true;
            match f.parent {
                Some(p) => frame = p,
                None => break,
            }
        }
    }

    #[inline]
    pub fn is_escaped(&self, id: FrameId) -> bool {
        self.frames[id.0 as usize].escaped
    }

    /// Recycle `frame` and any contiguous unescaped ancestors along `parent` into the
    /// local freelist, stopping at the first escaped frame.
    #[inline]
    pub fn recycle_unescaped_chain(&mut self, mut frame: FrameId) {
        loop {
            let f = &mut self.frames[frame.0 as usize];
            if f.escaped || f.sealed {
                break;
            }
            let parent = f.parent;
            f.parent = None;
            f.lookup_parent = None;
            f.inline_len = 0;
            if f.overflow.is_some() {
                f.overflow = None;
            }
            f.sealed = false;
            // Mark `escaped = true` while parked on the freelist so any redundant recycle
            // call is an idempotent no-op.
            f.escaped = true;
            self.free_frames.push(frame);
            match parent {
                Some(p) => frame = p,
                None => break,
            }
        }
    }

    /// Reset an unescaped frame's bindings in place (used by `do` loop iterations when no
    /// closure captured the frame).
    #[inline]
    pub fn reset_frame_in_place(&mut self, id: FrameId, parent: Option<FrameId>) {
        debug_assert!(!self.frames[id.0 as usize].escaped);
        let lookup_parent = self.collapse_lookup_parent(parent);
        let f = &mut self.frames[id.0 as usize];
        f.parent = parent;
        f.lookup_parent = lookup_parent;
        f.inline_len = 0;
        if f.overflow.is_some() {
            f.overflow = None;
        }
        f.sealed = false;
        f.escaped = false;
    }

    #[inline]
    pub fn alloc_frame(&mut self, parent: Option<FrameId>) -> FrameId {
        let lookup_parent = self.collapse_lookup_parent(parent);
        if let Some(id) = self.free_frames.pop() {
            let f = &mut self.frames[id.0 as usize];
            f.parent = parent;
            f.lookup_parent = lookup_parent;
            f.inline_len = 0;
            if f.overflow.is_some() {
                f.overflow = None;
            }
            f.sealed = false;
            f.escaped = false;
            return id;
        }
        let id = FrameId(u32::try_from(self.frames.len()).expect("EnvStore frame overflow"));
        self.frames
            .push(EnvFrame::with_lookup_parent(parent, lookup_parent));
        id
    }

    /// Allocate a frame pre-populated with `(params[i], args[i])` without any `String`
    /// allocation on the happy path, using inline storage for `<= 4` bindings.
    #[inline]
    pub fn alloc_frame_with_bindings(
        &mut self,
        parent: Option<FrameId>,
        params: &[SymbolId],
        args: &[ValueId],
    ) -> Result<FrameId, (SymbolId, BindError)> {
        debug_assert_eq!(params.len(), args.len());
        let lookup_parent = self.collapse_lookup_parent(parent);
        let n = params.len();

        // Fast path: <= 4 bindings written directly into inline slots (zero heap allocation).
        if n <= INLINE_BINDINGS {
            for i in 1..n {
                let sym = params[i];
                for &prev in &params[..i] {
                    if prev == sym {
                        return Err((sym, BindError::Duplicate));
                    }
                }
            }
            let all_packable = args.iter().all(|v| v.0 != UNINIT_VALUE_ID);
            if all_packable {
                if let Some(id) = self.free_frames.pop() {
                    let f = &mut self.frames[id.0 as usize];
                    f.parent = parent;
                    f.lookup_parent = lookup_parent;
                    for i in 0..n {
                        f.inline[i] = (params[i], PackedCell::bound(args[i]));
                    }
                    f.inline_len = n as u8;
                    if f.overflow.is_some() {
                        f.overflow = None;
                    }
                    f.sealed = false;
                    f.escaped = false;
                    return Ok(id);
                }
                let mut inline = [ZERO_INLINE; INLINE_BINDINGS];
                for i in 0..n {
                    inline[i] = (params[i], PackedCell::bound(args[i]));
                }
                let id = FrameId(u32::try_from(self.frames.len()).expect("EnvStore frame overflow"));
                self.frames.push(EnvFrame {
                    overflow: None,
                    inline,
                    parent,
                    lookup_parent,
                    inline_len: n as u8,
                    sealed: false,
                    escaped: false,
                });
                return Ok(id);
            }
        }

        let (inline_len, inline, overflow) = if n < SMALL_FRAME_THRESHOLD {
            let mut inline = [ZERO_INLINE; INLINE_BINDINGS];
            let mut inline_n = 0usize;
            let mut vec = Vec::with_capacity(n.saturating_sub(INLINE_BINDINGS).max(1));
            for i in 0..n {
                let sym = params[i];
                for &prev in &params[..i] {
                    if prev == sym {
                        return Err((sym, BindError::Duplicate));
                    }
                }
                let val = args[i];
                if inline_n < INLINE_BINDINGS && val.0 != UNINIT_VALUE_ID {
                    inline[inline_n] = (sym, PackedCell::bound(val));
                    inline_n += 1;
                } else {
                    vec.push((sym, BindingCell::Bound(val)));
                }
            }
            (inline_n as u8, inline, Some(Box::new(OverflowStorage::Vec(vec))))
        } else {
            let mut map = HashMap::with_capacity_and_hasher(n * 2, FastIntBuildHasher);
            for i in 0..n {
                let sym = params[i];
                if map.insert(sym, BindingCell::Bound(args[i])).is_some() {
                    return Err((sym, BindError::Duplicate));
                }
            }
            (0u8, [ZERO_INLINE; INLINE_BINDINGS], Some(Box::new(OverflowStorage::Map(map))))
        };

        if let Some(id) = self.free_frames.pop() {
            let f = &mut self.frames[id.0 as usize];
            f.parent = parent;
            f.lookup_parent = lookup_parent;
            f.inline = inline;
            f.inline_len = inline_len;
            f.overflow = overflow;
            f.sealed = false;
            f.escaped = false;
            return Ok(id);
        }
        let id = FrameId(u32::try_from(self.frames.len()).expect("EnvStore frame overflow"));
        self.frames.push(EnvFrame {
            overflow,
            inline,
            parent,
            lookup_parent,
            inline_len,
            sealed: false,
            escaped: false,
        });
        Ok(id)
    }

    /// Seed a new sealed root frame from a [`CompiledResolutionChain`].
    pub fn alloc_root_from_chain(&mut self, chain: &CompiledResolutionChain) -> FrameId {
        let bindings = chain.bindings();
        let mut map = HashMap::with_capacity_and_hasher(
            bindings.len().saturating_mul(2).max(16),
            FastIntBuildHasher,
        );
        for (&sym, &val) in bindings {
            map.insert(sym, BindingCell::Bound(val));
        }
        let id = FrameId(u32::try_from(self.frames.len()).expect("EnvStore frame overflow"));
        self.frames.push(EnvFrame {
            overflow: Some(Box::new(OverflowStorage::Map(map))),
            inline: [ZERO_INLINE; INLINE_BINDINGS],
            parent: None,
            lookup_parent: None,
            inline_len: 0,
            sealed: true,
            escaped: true,
        });
        id
    }

    #[inline]
    pub fn frame(&self, id: FrameId) -> &EnvFrame {
        &self.frames[id.0 as usize]
    }

    #[inline]
    pub fn frame_mut(&mut self, id: FrameId) -> &mut EnvFrame {
        &mut self.frames[id.0 as usize]
    }

    #[inline]
    pub fn seal(&mut self, id: FrameId) {
        self.frame_mut(id).seal();
        self.mark_escaped_chain(id);
    }

    #[inline]
    pub fn bind_once_raw(
        &mut self,
        frame_id: FrameId,
        name: SymbolId,
        value: ValueId,
    ) -> Result<(), BindError> {
        self.frame_mut(frame_id).bind_once_raw(name, value)
    }

    pub fn bind_once(
        &mut self,
        frame_id: FrameId,
        name: SymbolId,
        value: ValueId,
        name_str: &str,
    ) -> Result<(), ArrivalError> {
        self.frame_mut(frame_id).bind_once(name, value, name_str)
    }

    #[inline]
    pub fn reserve_slot_raw(&mut self, frame_id: FrameId, name: SymbolId) -> Result<(), BindError> {
        self.frame_mut(frame_id).reserve_slot_raw(name)
    }

    pub fn reserve_slot(
        &mut self,
        frame_id: FrameId,
        name: SymbolId,
        name_str: &str,
    ) -> Result<(), ArrivalError> {
        self.frame_mut(frame_id).reserve_slot(name, name_str)
    }

    #[inline]
    pub fn init_reserved_raw(
        &mut self,
        frame_id: FrameId,
        name: SymbolId,
        value: ValueId,
    ) -> Result<(), BindError> {
        self.frame_mut(frame_id).init_reserved_raw(name, value)
    }

    pub fn init_reserved(
        &mut self,
        frame_id: FrameId,
        name: SymbolId,
        value: ValueId,
        name_str: &str,
    ) -> Result<(), ArrivalError> {
        self.frame_mut(frame_id)
            .init_reserved(name, value, name_str)
    }

    /// Ruling 1a ancestor-shadowing split: seal `current` and allocate a fresh child frame
    /// inheriting `current` as its parent, so earlier closures bound to `current` never
    /// observe subsequent definitions.
    pub fn split_for_shadow(&mut self, current: FrameId) -> FrameId {
        self.seal(current);
        self.alloc_frame(Some(current))
    }

    #[inline]
    pub fn has_in_frame(&self, frame_id: FrameId, name: SymbolId) -> bool {
        self.frame(frame_id).contains_key(name)
    }

    /// True if any strict ancestor of `frame_id` contains `name`.
    #[inline]
    pub fn has_in_ancestor(&self, frame_id: FrameId, name: SymbolId) -> bool {
        let mut cursor = self.frame(frame_id).lookup_parent;
        while let Some(fid) = cursor {
            let frame = self.frame(fid);
            if frame.contains_key(name) {
                return true;
            }
            cursor = frame.lookup_parent;
        }
        false
    }

    /// Iterative lexical lookup walking the collapsed parent pointer chain.
    #[inline]
    pub fn lookup_cell(&self, start: FrameId, name: SymbolId) -> LookupResult {
        let mut cursor = Some(start);
        while let Some(fid) = cursor {
            let frame = self.frame(fid);
            match frame.get_cell(name) {
                LookupResult::Missing => cursor = frame.lookup_parent,
                other => return other,
            }
        }
        LookupResult::Missing
    }

    #[inline]
    pub fn lookup(&self, start: FrameId, name: SymbolId) -> Option<ValueId> {
        match self.lookup_cell(start, name) {
            LookupResult::Bound(v) => Some(v),
            LookupResult::Uninitialized | LookupResult::Missing => None,
        }
    }

    /// Iterative lexical lookup returning `(value, is_sealed_frame)` for the closest binding
    /// of `name` along the collapsed parent chain. Returns `None` if unbound or uninitialized.
    #[inline]
    pub fn lookup_with_sealed(&self, start: FrameId, name: SymbolId) -> Option<(ValueId, bool)> {
        let mut cursor = Some(start);
        while let Some(fid) = cursor {
            let frame = self.frame(fid);
            match frame.get_cell(name) {
                LookupResult::Bound(v) => return Some((v, frame.is_sealed())),
                LookupResult::Uninitialized => return None,
                LookupResult::Missing => cursor = frame.lookup_parent,
            }
        }
        None
    }

    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    pub fn free_frame_count(&self) -> usize {
        self.free_frames.len()
    }

    pub fn live_frame_count(&self) -> usize {
        self.frames.len().saturating_sub(self.free_frames.len())
    }

    /// Freeze all existing frames as immortal Epoch 0 so [`Self::gc_sweep`] never reclaims them.
    pub fn pin_epoch0_floor(&mut self) {
        self.gc_floor = self.frames.len();
    }

    #[inline]
    pub fn gc_floor(&self) -> usize {
        self.gc_floor
    }

    /// Visit the lexical parent chain pointers and bound `ValueId`s stored in `id`.
    pub fn trace_frame(
        &self,
        id: FrameId,
        mut on_parent: impl FnMut(FrameId),
        mut on_value: impl FnMut(ValueId),
    ) {
        let Some(frame) = self.frames.get(id.0 as usize) else {
            return;
        };
        if let Some(p) = frame.parent {
            on_parent(p);
        }
        if let Some(lp) = frame.lookup_parent
            && frame.lookup_parent != frame.parent
        {
            on_parent(lp);
        }
        for (_, cell) in frame.bindings_iter() {
            if let BindingCell::Bound(val) = cell {
                on_value(val);
            }
        }
    }

    /// Non-moving Epoch 1 sweep: return every unmarked, non-sealed frame at or above
    /// `self.gc_floor` (that is not already parked on `self.free_frames`) to `self.free_frames`.
    ///
    /// Returns the number of newly reclaimed frames.
    pub fn gc_sweep(&mut self, live_frames: &[bool]) -> usize {
        debug_assert_eq!(live_frames.len(), self.frames.len());
        let floor = self.gc_floor.min(self.frames.len());
        let mut already_free = vec![false; self.frames.len()];
        for &fid in &self.free_frames {
            if let Some(slot) = already_free.get_mut(fid.0 as usize) {
                *slot = true;
            }
        }
        let mut reclaimed = 0usize;
        for idx in floor..self.frames.len() {
            if live_frames[idx] || already_free[idx] || self.frames[idx].sealed {
                continue;
            }
            let f = &mut self.frames[idx];
            f.parent = None;
            f.lookup_parent = None;
            f.inline_len = 0;
            if f.overflow.is_some() {
                f.overflow = None;
            }
            f.sealed = false;
            f.escaped = true;
            self.free_frames.push(FrameId(idx as u32));
            reclaimed += 1;
        }
        reclaimed
    }

    /// Collect all bound `SymbolId`s visible from `start` along the lexical parent chain.
    pub fn collect_bound_symbols(&self, start: FrameId, out: &mut Vec<SymbolId>) {
        let mut cursor = Some(start);
        while let Some(fid) = cursor {
            let frame = self.frame(fid);
            for (sym, cell) in frame.bindings_iter() {
                if matches!(cell, BindingCell::Bound(_)) {
                    out.push(sym);
                }
            }
            cursor = frame.lookup_parent;
        }
    }
}

#[inline]
fn symbol_bloom_bit(sym: SymbolId) -> u64 {
    1u64 << (sym.0 & 63)
}

/// Sealed, flat vocabulary snapshot produced by C3 capability linearization.
#[derive(Clone)]
pub struct CompiledResolutionChain {
    bindings: HashMap<SymbolId, ValueId>,
    order: Vec<String>,
    content_hash: u64,
    manifest: CapabilityManifest,
    doors: HashMap<SymbolId, DoorMeta>,
    door_bloom: u64,
    natives: Vec<NativeDef>,
    fast_ops: Vec<FastOp>,
    host_fns: HashMap<u32, HostFnSpec>,
    prelude_envs: Option<EnvStore>,
    prelude_top_frame: Option<FrameId>,
    prelude_macros: arrival_core::MacroEnv,
}

impl std::fmt::Debug for CompiledResolutionChain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledResolutionChain")
            .field("order", &self.order)
            .field("content_hash", &format_args!("{:#018x}", self.content_hash))
            .field("binding_count", &self.bindings.len())
            .field("door_count", &self.doors.len())
            .field("native_count", &self.natives.len())
            .field("host_fn_count", &self.host_fns.len())
            .finish()
    }
}

impl CompiledResolutionChain {
    pub(crate) fn new(
        bindings: HashMap<SymbolId, ValueId>,
        order: Vec<String>,
        content_hash: u64,
        manifest: CapabilityManifest,
        doors: HashMap<SymbolId, DoorMeta>,
        natives: Vec<NativeDef>,
        host_fns: HashMap<u32, HostFnSpec>,
    ) -> Self {
        let mut door_bloom = 0u64;
        for &sym in doors.keys() {
            door_bloom |= symbol_bloom_bit(sym);
        }
        Self {
            bindings,
            order,
            content_hash,
            manifest,
            doors,
            door_bloom,
            natives,
            fast_ops: Vec::new(),
            host_fns,
            prelude_envs: None,
            prelude_top_frame: None,
            prelude_macros: arrival_core::MacroEnv::new(),
        }
    }

    pub(crate) fn with_fast_ops(mut self, fast_ops: Vec<FastOp>) -> Self {
        self.fast_ops = fast_ops;
        self
    }

    pub(crate) fn with_prelude_envs(mut self, envs: EnvStore, top_frame: FrameId) -> Self {
        self.prelude_envs = Some(envs);
        self.prelude_top_frame = Some(top_frame);
        self
    }

    pub(crate) fn with_prelude_macros(mut self, macros: arrival_core::MacroEnv) -> Self {
        self.prelude_macros = macros;
        self
    }

    pub fn prelude_envs(&self) -> Option<&EnvStore> {
        self.prelude_envs.as_ref()
    }

    pub fn prelude_top_frame(&self) -> Option<FrameId> {
        self.prelude_top_frame
    }

    pub fn prelude_macros(&self) -> &arrival_core::MacroEnv {
        &self.prelude_macros
    }

    #[inline]
    pub fn fast_op(&self, proc_id: u32) -> FastOp {
        self.fast_ops
            .get(proc_id as usize)
            .copied()
            .unwrap_or(FastOp::None)
    }

    pub(crate) fn fast_ops(&self) -> &[FastOp] {
        &self.fast_ops
    }

    pub(crate) fn natives(&self) -> &[NativeDef] {
        &self.natives
    }

    pub(crate) fn host_fns(&self) -> &HashMap<u32, HostFnSpec> {
        &self.host_fns
    }

    pub fn lookup(&self, sym: SymbolId) -> Option<ValueId> {
        self.bindings.get(&sym).copied()
    }

    pub fn bindings(&self) -> &HashMap<SymbolId, ValueId> {
        &self.bindings
    }

    pub fn order(&self) -> &[String] {
        &self.order
    }

    pub fn content_hash(&self) -> u64 {
        self.content_hash
    }

    pub fn manifest(&self) -> &CapabilityManifest {
        &self.manifest
    }

    #[inline]
    pub fn door_for(&self, sym: SymbolId) -> Option<&DoorMeta> {
        if (self.door_bloom & symbol_bloom_bit(sym)) == 0 {
            return None;
        }
        self.doors.get(&sym)
    }

    pub fn doors(&self) -> &HashMap<SymbolId, DoorMeta> {
        &self.doors
    }

    #[inline]
    pub fn native(&self, proc_id: u32) -> Option<&NativeDef> {
        self.natives.get(proc_id as usize)
    }

    #[inline]
    pub fn host_fn(&self, host_fn_id: u32) -> Option<&HostFnSpec> {
        self.host_fns.get(&host_fn_id)
    }
}

/// Multi-turn session handle advancing a sealed frame pointer after each turn with `define`s
/// (Ruling 1a).
#[derive(Debug, Clone)]
pub struct LexicalScope {
    base_chain: Arc<CompiledResolutionChain>,
    current_frame: FrameId,
    turn_count: u64,
}

/// Alias matching Ruling 1a terminology for multi-turn evaluation sessions.
pub type SessionScope = LexicalScope;

impl LexicalScope {
    pub fn new(base_chain: Arc<CompiledResolutionChain>, envs: &mut EnvStore) -> Self {
        if envs.frame_count() == 0
            && let (Some(p_envs), Some(top_frame)) =
                (base_chain.prelude_envs(), base_chain.prelude_top_frame())
        {
            *envs = p_envs.clone();
            return Self {
                base_chain,
                current_frame: top_frame,
                turn_count: 0,
            };
        }
        let root_frame = envs.alloc_root_from_chain(&base_chain);
        Self {
            base_chain,
            current_frame: root_frame,
            turn_count: 0,
        }
    }

    pub fn from_frame(base_chain: Arc<CompiledResolutionChain>, current_frame: FrameId) -> Self {
        Self {
            base_chain,
            current_frame,
            turn_count: 0,
        }
    }

    pub fn base_chain(&self) -> &Arc<CompiledResolutionChain> {
        &self.base_chain
    }

    pub fn current_frame(&self) -> FrameId {
        self.current_frame
    }

    pub fn turn_count(&self) -> u64 {
        self.turn_count
    }

    /// Allocate a fresh child frame for the upcoming turn.
    pub fn begin_turn(&self, envs: &mut EnvStore) -> FrameId {
        envs.alloc_frame(Some(self.current_frame))
    }

    /// Finalize a turn: if any `define` executed, seal `turn_frame` and advance the session
    /// pointer to it (earlier turns' closures remain pinned to their own sealed frames).
    pub fn commit_turn(&mut self, envs: &mut EnvStore, turn_frame: FrameId, had_defines: bool) {
        envs.seal(turn_frame);
        if had_defines {
            self.current_frame = turn_frame;
        }
        self.turn_count = self.turn_count.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrival_core::SymbolId;

    #[test]
    fn env_store_gc_sweep_reclaims_unmarked_non_sealed_frames_without_duplicates() {
        let mut envs = EnvStore::new();
        let epoch0 = envs.alloc_frame(None);
        envs.seal(epoch0);
        envs.pin_epoch0_floor();

        let live_frame = envs.alloc_frame(Some(epoch0));
        envs.bind_once_raw(live_frame, SymbolId(1), ValueId(10)).unwrap();

        let sealed_frame = envs.alloc_frame(Some(epoch0));
        envs.seal(sealed_frame);

        let recycled_frame = envs.alloc_frame(Some(epoch0));
        envs.recycle_unescaped_chain(recycled_frame);

        let mut dead_escaped = Vec::new();
        for i in 0..50u32 {
            let f = envs.alloc_frame(Some(epoch0));
            envs.bind_once_raw(f, SymbolId(2), ValueId(100 + i)).unwrap();
            envs.mark_escaped_chain(f);
            dead_escaped.push(f);
        }

        let mut live_mask = vec![false; envs.frame_count()];
        live_mask[epoch0.0 as usize] = true;
        live_mask[live_frame.0 as usize] = true;

        let reclaimed = envs.gc_sweep(&live_mask);
        assert_eq!(reclaimed, 50);
        assert_eq!(envs.free_frame_count(), 50); // recycled_frame was popped by first dead_escaped alloc
        assert_eq!(envs.lookup(live_frame, SymbolId(1)), Some(ValueId(10)));
        assert!(envs.frame(sealed_frame).is_sealed());

        // Second sweep is an idempotent no-op (zero duplicates).
        assert_eq!(envs.gc_sweep(&live_mask), 0);
        assert_eq!(envs.free_frame_count(), 50);

        // Re-allocating 50 frames pops from free_frames without growing frames.len().
        let count_before = envs.frame_count();
        for _ in 0..50 {
            let _ = envs.alloc_frame(Some(epoch0));
        }
        assert_eq!(envs.frame_count(), count_before);
        assert_eq!(envs.free_frame_count(), 0);
    }

    #[test]
    fn env_frame_inline_spill_map_promotion_and_seal() {
        assert!(std::mem::size_of::<EnvFrame>() <= 64);

        let mut envs = EnvStore::new();
        let f = envs.alloc_frame(None);
        assert!(envs.frame(f).is_empty());
        assert!(envs.frame(f).overflow.is_none());

        // 1..=4 bindings stay inline with zero overflow allocation.
        for i in 1..=4u32 {
            envs.bind_once_raw(f, SymbolId(i), ValueId(i * 10)).unwrap();
            assert_eq!(envs.frame(f).inline_len, i as u8);
            assert!(envs.frame(f).overflow.is_none());
            assert_eq!(envs.lookup(f, SymbolId(i)), Some(ValueId(i * 10)));
        }
        // Duplicate in inline rejected.
        assert_eq!(
            envs.bind_once_raw(f, SymbolId(2), ValueId(999)),
            Err(BindError::Duplicate)
        );

        // 5..=15 bindings spill to OverflowStorage::Vec while keeping first 4 inline.
        for i in 5..=15u32 {
            envs.bind_once_raw(f, SymbolId(i), ValueId(i * 10)).unwrap();
            assert_eq!(envs.frame(f).inline_len, 4);
            assert!(matches!(
                envs.frame(f).overflow.as_deref(),
                Some(OverflowStorage::Vec(_))
            ));
        }
        assert_eq!(
            envs.bind_once_raw(f, SymbolId(12), ValueId(999)),
            Err(BindError::Duplicate)
        );
        for i in 1..=15u32 {
            assert_eq!(envs.lookup(f, SymbolId(i)), Some(ValueId(i * 10)));
        }

        // 16th binding promotes to OverflowStorage::Map and clears inline_len to 0.
        envs.bind_once_raw(f, SymbolId(16), ValueId(160)).unwrap();
        assert_eq!(envs.frame(f).inline_len, 0);
        assert!(matches!(
            envs.frame(f).overflow.as_deref(),
            Some(OverflowStorage::Map(_))
        ));
        for i in 1..=16u32 {
            assert_eq!(envs.lookup(f, SymbolId(i)), Some(ValueId(i * 10)));
        }
        assert_eq!(envs.lookup(f, SymbolId(999)), None);
        assert_eq!(envs.frame(f).bindings_iter().count(), 16);

        // Medium frame (>= 8 bindings) promotes to Map on seal().
        let medium = envs.alloc_frame(Some(f));
        for i in 100..110u32 {
            envs.bind_once_raw(medium, SymbolId(i), ValueId(i)).unwrap();
        }
        assert!(matches!(
            envs.frame(medium).overflow.as_deref(),
            Some(OverflowStorage::Vec(_))
        ));
        envs.seal(medium);
        assert_eq!(envs.frame(medium).inline_len, 0);
        assert!(matches!(
            envs.frame(medium).overflow.as_deref(),
            Some(OverflowStorage::Map(_))
        ));
        assert_eq!(
            envs.bind_once_raw(medium, SymbolId(200), ValueId(200)),
            Err(BindError::Sealed)
        );
        for i in 100..110u32 {
            assert_eq!(envs.lookup(medium, SymbolId(i)), Some(ValueId(i)));
        }
        // Ancestor lookup still reaches f.
        assert_eq!(envs.lookup(medium, SymbolId(1)), Some(ValueId(10)));
    }

    #[test]
    fn env_frame_shadowing_reserved_init_and_reset_in_place() {
        let mut envs = EnvStore::new();
        let root = envs.alloc_frame(None);
        envs.bind_once_raw(root, SymbolId(1), ValueId(10)).unwrap();
        envs.bind_once_raw(root, SymbolId(2), ValueId(20)).unwrap();

        // Shadowing via split_for_shadow preserves old frame bindings for earlier closures.
        let child = envs.split_for_shadow(root);
        assert!(envs.frame(root).is_sealed());
        assert!(envs.has_in_ancestor(child, SymbolId(1)));
        envs.bind_once_raw(child, SymbolId(1), ValueId(111)).unwrap();
        assert_eq!(envs.lookup(root, SymbolId(1)), Some(ValueId(10)));
        assert_eq!(envs.lookup(child, SymbolId(1)), Some(ValueId(111)));
        assert_eq!(envs.lookup(child, SymbolId(2)), Some(ValueId(20)));

        // Reserve & initialize across inline, Vec, and Map tiers.
        let rec = envs.alloc_frame(Some(child));
        envs.reserve_slot_raw(rec, SymbolId(10)).unwrap();
        assert_eq!(envs.lookup_cell(rec, SymbolId(10)), LookupResult::Uninitialized);
        assert_eq!(envs.lookup(rec, SymbolId(10)), None);
        envs.init_reserved_raw(rec, SymbolId(10), ValueId(500)).unwrap();
        assert_eq!(envs.lookup(rec, SymbolId(10)), Some(ValueId(500)));
        assert_eq!(
            envs.init_reserved_raw(rec, SymbolId(10), ValueId(501)),
            Err(BindError::Duplicate)
        );

        // Reserve in overflow Vec and promote to Map before initializing.
        for i in 11..=14u32 {
            envs.bind_once_raw(rec, SymbolId(i), ValueId(i)).unwrap();
        }
        envs.reserve_slot_raw(rec, SymbolId(15)).unwrap();
        envs.init_reserved_raw(rec, SymbolId(15), ValueId(515)).unwrap();
        assert_eq!(envs.lookup(rec, SymbolId(15)), Some(ValueId(515)));
        envs.reserve_slot_raw(rec, SymbolId(16)).unwrap();
        for i in 17..=26u32 {
            envs.bind_once_raw(rec, SymbolId(i), ValueId(i)).unwrap();
        }
        assert!(matches!(
            envs.frame(rec).overflow.as_deref(),
            Some(OverflowStorage::Map(_))
        ));
        assert_eq!(envs.lookup_cell(rec, SymbolId(16)), LookupResult::Uninitialized);
        envs.init_reserved_raw(rec, SymbolId(16), ValueId(516)).unwrap();
        assert_eq!(envs.lookup(rec, SymbolId(16)), Some(ValueId(516)));

        // reset_frame_in_place clears overflow and inline slots cleanly for reuse.
        envs.reset_frame_in_place(rec, Some(root));
        assert!(envs.frame(rec).is_empty());
        assert!(envs.frame(rec).overflow.is_none());
        assert_eq!(envs.lookup(rec, SymbolId(16)), None);
        assert_eq!(envs.lookup(rec, SymbolId(1)), Some(ValueId(10)));
        envs.bind_once_raw(rec, SymbolId(1), ValueId(777)).unwrap();
        assert_eq!(envs.lookup(rec, SymbolId(1)), Some(ValueId(777)));
        assert!(envs.frame(rec).overflow.is_none());

        // alloc_frame_with_bindings across inline, Vec, and Map + freelist reuse.
        let params_small = [SymbolId(30), SymbolId(31), SymbolId(32)];
        let args_small = [ValueId(300), ValueId(301), ValueId(302)];
        let f_small = envs
            .alloc_frame_with_bindings(Some(root), &params_small, &args_small)
            .unwrap();
        assert!(envs.frame(f_small).overflow.is_none());
        assert_eq!(envs.lookup(f_small, SymbolId(31)), Some(ValueId(301)));
        envs.recycle_unescaped_chain(f_small);
        assert_eq!(envs.free_frame_count(), 1);

        let f_reused = envs
            .alloc_frame_with_bindings(Some(root), &[SymbolId(40)], &[ValueId(400)])
            .unwrap();
        assert_eq!(f_reused, f_small);
        assert_eq!(envs.lookup(f_reused, SymbolId(40)), Some(ValueId(400)));
        assert_eq!(envs.lookup(f_reused, SymbolId(31)), None);

        let params_large: Vec<SymbolId> = (100..120).map(SymbolId).collect();
        let args_large: Vec<ValueId> = (1000..1020).map(ValueId).collect();
        let f_large = envs
            .alloc_frame_with_bindings(Some(root), &params_large, &args_large)
            .unwrap();
        assert_eq!(envs.frame(f_large).inline_len, 0);
        assert!(matches!(
            envs.frame(f_large).overflow.as_deref(),
            Some(OverflowStorage::Map(_))
        ));
        assert_eq!(envs.lookup(f_large, SymbolId(119)), Some(ValueId(1019)));
    }
}
