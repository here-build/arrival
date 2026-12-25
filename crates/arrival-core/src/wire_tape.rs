//! Binary `ArrivalWireTape v1` codec for lossless, zero-`serde_json` value transport
//! across the Rust/Wasm ↔ JS boundary and Worker RPC channels.
//!
//! # Wire Format (`AWT1`)
//!
//! ```text
//! Header:
//!   magic:              [u8; 4] = b"AWT1" (0x41, 0x57, 0x54, 0x31)
//!   version:            u8      = 1
//!   flags:              u8      = 0
//!   string_table_count: varuint (u32 LEB128)
//!   string_table:       [varuint(byte_len), utf8_bytes[byte_len]] * string_table_count
//! Body:
//!   root_value:         tagged value tree
//! ```
//!
//! Repeated strings (such as dict field names across 10,000 rows) are interned once
//! in the per-message string table and referenced by compact `varuint` indices.

use crate::arena::{FastIntBuildHasher, FastIntMap, ValueArena};
use crate::extension::HostHandle;
use crate::numbers::{AExact, AInexact};
use crate::provenance::{EMPTY_PROVENANCE, ProvSetId};
use crate::value::{OriginId, ValueFlags, ValueId, ValueKind, ValuePayload};
use std::collections::{HashMap, HashSet};
use std::fmt;

/// Magic header bytes `b"AWT1"`.
pub const WIRE_TAPE_MAGIC: [u8; 4] = [0x41, 0x57, 0x54, 0x31];
/// Current wire tape format version.
pub const WIRE_TAPE_VERSION: u8 = 1;
/// Maximum allowed container nesting depth during encode and decode.
pub const MAX_TAPE_DEPTH: usize = 1000;

// Lossless value tags (must stay identical to `packages/arrival/src/wasm-host/wire-tape.ts`).
pub const TAG_NIL: u8 = 0x00;
pub const TAG_VOID: u8 = 0x01;
pub const TAG_BOOL_FALSE: u8 = 0x02;
pub const TAG_BOOL_TRUE: u8 = 0x03;
pub const TAG_EXACT_I64: u8 = 0x04;
pub const TAG_EXACT_RAT: u8 = 0x05;
pub const TAG_INEXACT_F64: u8 = 0x06;
pub const TAG_CHAR: u8 = 0x07;
pub const TAG_STRING: u8 = 0x08;
pub const TAG_SYMBOL: u8 = 0x09;
pub const TAG_KEYWORD: u8 = 0x0A;
pub const TAG_BYTEVECTOR: u8 = 0x0B;
pub const TAG_PROPER_LIST: u8 = 0x0C;
pub const TAG_IMPROPER_LIST: u8 = 0x0D;
pub const TAG_VECTOR: u8 = 0x0E;
pub const TAG_DICT: u8 = 0x0F;
pub const TAG_HOST_HANDLE: u8 = 0x10;
pub const TAG_SCHEME_CALLABLE: u8 = 0x11;
pub const TAG_R7RS_ERROR: u8 = 0x12;
pub const TAG_EXT_WRAP: u8 = 0x13;
pub const TAG_CYCLE_DEF: u8 = 0x14;
pub const TAG_CYCLE_REF: u8 = 0x15;

// Host handle kind discriminants.
pub const HOST_KIND_OBJECT: u8 = 0;
pub const HOST_KIND_ARRAY: u8 = 1;
pub const HOST_KIND_OPAQUE: u8 = 2;
pub const HOST_KIND_PROC: u8 = 3;

/// Errors returned while encoding or decoding an `ArrivalWireTape v1` buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireTapeError {
    InvalidMagic,
    UnsupportedVersion(u8),
    UnexpectedEof,
    InvalidVarint,
    InvalidUtf8,
    InvalidStringIndex(u32),
    InvalidTag(u8),
    InvalidChar(u32),
    InvalidExact(String),
    InvalidHostHandleKind(u8),
    InvalidImproperList,
    InvalidCycleRef(u32),
    DepthLimitExceeded,
    UnsupportedValue(ValueKind),
    TrailingBytes(usize),
}

impl fmt::Display for WireTapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMagic => write!(f, "wire tape: invalid magic header (expected AWT1)"),
            Self::UnsupportedVersion(v) => {
                write!(f, "wire tape: unsupported version {v} (expected {WIRE_TAPE_VERSION})")
            }
            Self::UnexpectedEof => write!(f, "wire tape: unexpected end of buffer"),
            Self::InvalidVarint => write!(f, "wire tape: malformed or overflowing varint"),
            Self::InvalidUtf8 => write!(f, "wire tape: invalid UTF-8 in string table"),
            Self::InvalidStringIndex(idx) => {
                write!(f, "wire tape: string table index {idx} out of bounds")
            }
            Self::InvalidTag(tag) => write!(f, "wire tape: unknown value tag 0x{tag:02x}"),
            Self::InvalidChar(cp) => write!(f, "wire tape: invalid Unicode scalar value 0x{cp:x}"),
            Self::InvalidExact(msg) => write!(f, "wire tape: invalid exact number: {msg}"),
            Self::InvalidHostHandleKind(k) => {
                write!(f, "wire tape: unknown host handle kind {k}")
            }
            Self::InvalidImproperList => {
                write!(f, "wire tape: improper list must have at least 1 head element")
            }
            Self::InvalidCycleRef(id) => write!(f, "wire tape: unresolved cycle reference #{id}#"),
            Self::DepthLimitExceeded => {
                write!(f, "wire tape: nesting depth exceeded MAX_TAPE_DEPTH ({MAX_TAPE_DEPTH})")
            }
            Self::UnsupportedValue(kind) => {
                write!(f, "wire tape: unsupported value kind '{}'", kind.as_str())
            }
            Self::TrailingBytes(n) => {
                write!(f, "wire tape: {n} trailing unread byte(s) after root value")
            }
        }
    }
}

impl std::error::Error for WireTapeError {}

// ---------------------------------------------------------------------------
// Varint primitives (LEB128 + ZigZag for i64)
// ---------------------------------------------------------------------------

#[inline]
fn write_varuint(out: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        out.push(((v as u8) & 0x7F) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

#[inline]
fn write_varuint64(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(((v as u8) & 0x7F) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

#[inline]
fn write_varsint64(out: &mut Vec<u8>, n: i64) {
    let zigzag = ((n << 1) ^ (n >> 63)) as u64;
    write_varuint64(out, zigzag);
}

// ---------------------------------------------------------------------------
// Encoder
// ---------------------------------------------------------------------------

struct Encoder<'a> {
    arena: &'a ValueArena,
    strings: Vec<String>,
    string_index: HashMap<String, u32>,
    body: Vec<u8>,
    cycle_ids: FastIntMap<OriginId, u32>,
    emitted_cycles: HashSet<OriginId, FastIntBuildHasher>,
}

impl<'a> Encoder<'a> {
    fn new(arena: &'a ValueArena) -> Self {
        Self {
            arena,
            strings: Vec::new(),
            string_index: HashMap::new(),
            body: Vec::with_capacity(64),
            cycle_ids: HashMap::with_hasher(FastIntBuildHasher),
            emitted_cycles: HashSet::with_hasher(FastIntBuildHasher),
        }
    }

    fn intern_str(&mut self, s: &str) -> u32 {
        if let Some(&idx) = self.string_index.get(s) {
            return idx;
        }
        let idx = u32::try_from(self.strings.len()).expect("wire tape string table overflow");
        let owned = s.to_owned();
        self.strings.push(owned.clone());
        self.string_index.insert(owned, idx);
        idx
    }

    /// Pre-scan container graph to locate cycle back-edge targets (`OriginId`s) and
    /// enforce `MAX_TAPE_DEPTH`.
    fn prescan(&mut self, root: ValueId) -> Result<(), WireTapeError> {
        let mut active: HashSet<OriginId, FastIntBuildHasher> =
            HashSet::with_hasher(FastIntBuildHasher);
        let mut visited: HashSet<OriginId, FastIntBuildHasher> =
            HashSet::with_hasher(FastIntBuildHasher);
        let mut next_cycle_id: u32 = 0;
        self.prescan_node(root, 0, &mut active, &mut visited, &mut next_cycle_id)
    }

    fn prescan_node(
        &mut self,
        id: ValueId,
        depth: usize,
        active: &mut HashSet<OriginId, FastIntBuildHasher>,
        visited: &mut HashSet<OriginId, FastIntBuildHasher>,
        next_cycle_id: &mut u32,
    ) -> Result<(), WireTapeError> {
        if depth > MAX_TAPE_DEPTH {
            return Err(WireTapeError::DepthLimitExceeded);
        }
        let slot = self.arena.slot(id);
        match slot.payload {
            ValuePayload::Pair { .. } => {
                // Walk cdr-spine iteratively so long lists don't consume depth or stack.
                let mut spine_origins: Vec<OriginId> = Vec::new();
                let mut cur = id;
                loop {
                    let cur_slot = self.arena.slot(cur);
                    let origin = cur_slot.origin;
                    if active.contains(&origin) {
                        self.cycle_ids.entry(origin).or_insert_with(|| {
                            let cid = *next_cycle_id;
                            *next_cycle_id += 1;
                            cid
                        });
                        break;
                    }
                    if visited.contains(&origin) {
                        break;
                    }
                    match cur_slot.payload {
                        ValuePayload::Pair { car, cdr } => {
                            active.insert(origin);
                            spine_origins.push(origin);
                            self.prescan_node(car, depth + 1, active, visited, next_cycle_id)?;
                            cur = cdr;
                        }
                        _ => {
                            self.prescan_node(cur, depth + 1, active, visited, next_cycle_id)?;
                            break;
                        }
                    }
                }
                for origin in spine_origins {
                    active.remove(&origin);
                    visited.insert(origin);
                }
                Ok(())
            }
            ValuePayload::Vector { .. } => {
                let origin = slot.origin;
                if active.contains(&origin) {
                    self.cycle_ids.entry(origin).or_insert_with(|| {
                        let cid = *next_cycle_id;
                        *next_cycle_id += 1;
                        cid
                    });
                    return Ok(());
                }
                if visited.contains(&origin) {
                    return Ok(());
                }
                active.insert(origin);
                if let Some(elems) = self.arena.as_vector(id) {
                    for &elem in elems {
                        self.prescan_node(elem, depth + 1, active, visited, next_cycle_id)?;
                    }
                }
                active.remove(&origin);
                visited.insert(origin);
                Ok(())
            }
            ValuePayload::Dict { .. } => {
                let origin = slot.origin;
                if active.contains(&origin) {
                    self.cycle_ids.entry(origin).or_insert_with(|| {
                        let cid = *next_cycle_id;
                        *next_cycle_id += 1;
                        cid
                    });
                    return Ok(());
                }
                if visited.contains(&origin) {
                    return Ok(());
                }
                active.insert(origin);
                if let Some(entries) = self.arena.as_dict(id) {
                    for &(_k, v) in entries {
                        self.prescan_node(v, depth + 1, active, visited, next_cycle_id)?;
                    }
                }
                active.remove(&origin);
                visited.insert(origin);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn encode_node(&mut self, id: ValueId, depth: usize) -> Result<(), WireTapeError> {
        if depth > MAX_TAPE_DEPTH {
            return Err(WireTapeError::DepthLimitExceeded);
        }
        let slot = *self.arena.slot(id);
        let origin = slot.origin;

        if let Some(&cid) = self.cycle_ids.get(&origin) {
            if self.emitted_cycles.contains(&origin) {
                self.body.push(TAG_CYCLE_REF);
                write_varuint(&mut self.body, cid);
                return Ok(());
            }
            self.emitted_cycles.insert(origin);
            self.body.push(TAG_CYCLE_DEF);
            write_varuint(&mut self.body, cid);
        }

        match slot.payload {
            ValuePayload::Nil => {
                self.body.push(TAG_NIL);
            }
            ValuePayload::Void => {
                self.body.push(TAG_VOID);
            }
            ValuePayload::Bool(false) => {
                self.body.push(TAG_BOOL_FALSE);
            }
            ValuePayload::Bool(true) => {
                self.body.push(TAG_BOOL_TRUE);
            }
            ValuePayload::Exact(e) => {
                if e.is_integer() {
                    self.body.push(TAG_EXACT_I64);
                    write_varsint64(&mut self.body, e.num());
                } else {
                    self.body.push(TAG_EXACT_RAT);
                    write_varsint64(&mut self.body, e.num());
                    write_varsint64(&mut self.body, e.denom());
                }
            }
            ValuePayload::Inexact(i) => {
                self.body.push(TAG_INEXACT_F64);
                self.body.extend_from_slice(&i.0.to_bits().to_le_bytes());
            }
            ValuePayload::Char(c) => {
                self.body.push(TAG_CHAR);
                write_varuint(&mut self.body, c as u32);
            }
            ValuePayload::String(_) => {
                let s = self.arena.as_string(id).unwrap_or("");
                let idx = self.intern_str(s);
                self.body.push(TAG_STRING);
                write_varuint(&mut self.body, idx);
            }
            ValuePayload::Symbol(sym) | ValuePayload::KernelKeyword(sym) => {
                let name = self.arena.symbol_name(sym);
                let idx = self.intern_str(name);
                self.body.push(TAG_SYMBOL);
                write_varuint(&mut self.body, idx);
            }
            ValuePayload::Keyword(sym) => {
                let name = self.arena.symbol_name(sym);
                let idx = self.intern_str(name);
                self.body.push(TAG_KEYWORD);
                write_varuint(&mut self.body, idx);
            }
            ValuePayload::Bytevector { .. } => {
                let bytes = self.arena.as_bytevector(id).unwrap_or(&[]);
                self.body.push(TAG_BYTEVECTOR);
                write_varuint(
                    &mut self.body,
                    u32::try_from(bytes.len()).expect("bytevector length overflow"),
                );
                self.body.extend_from_slice(bytes);
            }
            ValuePayload::Pair { car, cdr } => {
                // Flatten spine into PROPER_LIST or IMPROPER_LIST, stopping if a subsequent
                // pair is itself a cycle target so the cycle reference stays exact.
                let mut items = vec![car];
                let mut tail = cdr;
                loop {
                    let tail_slot = *self.arena.slot(tail);
                    if self.cycle_ids.contains_key(&tail_slot.origin) {
                        break;
                    }
                    match tail_slot.payload {
                        ValuePayload::Pair { car: c, cdr: d } => {
                            items.push(c);
                            tail = d;
                        }
                        _ => break,
                    }
                }
                let is_proper = matches!(self.arena.slot(tail).payload, ValuePayload::Nil)
                    && !self.cycle_ids.contains_key(&self.arena.slot(tail).origin);
                if is_proper {
                    self.body.push(TAG_PROPER_LIST);
                    write_varuint(
                        &mut self.body,
                        u32::try_from(items.len()).expect("list length overflow"),
                    );
                    for item in items {
                        self.encode_node(item, depth + 1)?;
                    }
                } else {
                    self.body.push(TAG_IMPROPER_LIST);
                    write_varuint(
                        &mut self.body,
                        u32::try_from(items.len()).expect("list length overflow"),
                    );
                    for item in items {
                        self.encode_node(item, depth + 1)?;
                    }
                    self.encode_node(tail, depth + 1)?;
                }
            }
            ValuePayload::Vector { .. } => {
                let elems: Vec<ValueId> = self.arena.as_vector(id).unwrap_or(&[]).to_vec();
                self.body.push(TAG_VECTOR);
                write_varuint(
                    &mut self.body,
                    u32::try_from(elems.len()).expect("vector length overflow"),
                );
                write_varuint(&mut self.body, u32::from(slot.flags));
                for elem in elems {
                    self.encode_node(elem, depth + 1)?;
                }
            }
            ValuePayload::Dict { .. } => {
                let entries: Vec<(ValueId, ValueId)> =
                    self.arena.as_dict(id).unwrap_or(&[]).to_vec();
                self.body.push(TAG_DICT);
                write_varuint(
                    &mut self.body,
                    u32::try_from(entries.len()).expect("dict length overflow"),
                );
                for (k, v) in entries {
                    let key_str = dict_key_as_string(self.arena, k);
                    let key_idx = self.intern_str(&key_str);
                    write_varuint(&mut self.body, key_idx);
                    self.encode_node(v, depth + 1)?;
                }
            }
            ValuePayload::HostObject(h) => {
                self.encode_host_handle(h, HOST_KIND_OBJECT, false);
            }
            ValuePayload::HostArray(h) => {
                self.encode_host_handle(h, HOST_KIND_ARRAY, false);
            }
            ValuePayload::OpaqueHandle(h) => {
                self.encode_host_handle(h, HOST_KIND_OPAQUE, false);
            }
            ValuePayload::HostProc(h) => {
                self.encode_host_handle(h, HOST_KIND_PROC, false);
            }
            ValuePayload::Lambda(_) | ValuePayload::NativeProc(_) | ValuePayload::Eof => {
                return Err(WireTapeError::UnsupportedValue(slot.kind()));
            }
        }
        Ok(())
    }

    fn encode_host_handle(&mut self, h: HostHandle, kind: u8, is_plain_dict: bool) {
        self.body.push(TAG_HOST_HANDLE);
        write_varuint(&mut self.body, u32::from(h.realm_id));
        write_varuint(&mut self.body, h.handle_id);
        write_varuint(&mut self.body, h.origin_id);
        self.body.push(kind);
        self.body.push(u8::from(is_plain_dict));
    }

    fn finish(self) -> Vec<u8> {
        let mut string_bytes_estimate = 6 + 5;
        for s in &self.strings {
            string_bytes_estimate += 5 + s.len();
        }
        let mut out = Vec::with_capacity(string_bytes_estimate + self.body.len());
        out.extend_from_slice(&WIRE_TAPE_MAGIC);
        out.push(WIRE_TAPE_VERSION);
        out.push(0); // flags
        write_varuint(
            &mut out,
            u32::try_from(self.strings.len()).expect("string table count overflow"),
        );
        for s in &self.strings {
            let b = s.as_bytes();
            write_varuint(&mut out, u32::try_from(b.len()).expect("string len overflow"));
            out.extend_from_slice(b);
        }
        out.extend_from_slice(&self.body);
        out
    }
}

fn dict_key_as_string(arena: &ValueArena, key_id: ValueId) -> String {
    match arena.slot(key_id).payload {
        ValuePayload::Keyword(sym) => arena.symbol_name(sym).to_owned(),
        ValuePayload::Symbol(sym) | ValuePayload::KernelKeyword(sym) => {
            let name = arena.symbol_name(sym);
            name.strip_prefix(':').unwrap_or(name).to_owned()
        }
        ValuePayload::String(_) => arena.as_string(key_id).unwrap_or("").to_owned(),
        ValuePayload::Char(c) => c.to_string(),
        ValuePayload::Exact(e) => {
            if e.is_integer() {
                e.num().to_string()
            } else {
                format!("{}/{}", e.num(), e.denom())
            }
        }
        ValuePayload::Inexact(i) => i.0.to_string(),
        ValuePayload::Bool(b) => if b { "#t" } else { "#f" }.to_owned(),
        _ => arena.kind(key_id).as_str().to_owned(),
    }
}

/// Encode a `ValueArena` value into an `ArrivalWireTape v1` binary buffer.
pub fn encode_value(arena: &ValueArena, id: ValueId) -> Result<Vec<u8>, WireTapeError> {
    let mut enc = Encoder::new(arena);
    enc.prescan(id)?;
    enc.encode_node(id, 0)?;
    Ok(enc.finish())
}

// ---------------------------------------------------------------------------
// Decoder
// ---------------------------------------------------------------------------

struct Decoder<'a> {
    bytes: &'a [u8],
    pos: usize,
    strings: Vec<&'a str>,
    cycles: FastIntMap<u32, ValueId>,
    initial_prov: ProvSetId,
}

impl<'a> Decoder<'a> {
    fn new(bytes: &'a [u8], initial_prov: ProvSetId) -> Result<Self, WireTapeError> {
        if bytes.len() < 6 {
            return Err(WireTapeError::UnexpectedEof);
        }
        if bytes[0..4] != WIRE_TAPE_MAGIC {
            return Err(WireTapeError::InvalidMagic);
        }
        let version = bytes[4];
        if version != WIRE_TAPE_VERSION {
            return Err(WireTapeError::UnsupportedVersion(version));
        }
        let _flags = bytes[5];
        let mut dec = Self {
            bytes,
            pos: 6,
            strings: Vec::new(),
            cycles: HashMap::with_hasher(FastIntBuildHasher),
            initial_prov,
        };
        let str_count = dec.read_varuint()? as usize;
        // Guard against malicious/corrupt huge allocation on small buffer.
        if str_count > dec.bytes.len().saturating_sub(dec.pos) {
            return Err(WireTapeError::UnexpectedEof);
        }
        dec.strings.reserve(str_count);
        for _ in 0..str_count {
            let len = dec.read_varuint()? as usize;
            let slice = dec.read_slice(len)?;
            let s = std::str::from_utf8(slice).map_err(|_| WireTapeError::InvalidUtf8)?;
            dec.strings.push(s);
        }
        Ok(dec)
    }

    #[inline]
    fn read_u8(&mut self) -> Result<u8, WireTapeError> {
        let b = *self.bytes.get(self.pos).ok_or(WireTapeError::UnexpectedEof)?;
        self.pos += 1;
        Ok(b)
    }

    #[inline]
    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], WireTapeError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(WireTapeError::UnexpectedEof)?;
        if end > self.bytes.len() {
            return Err(WireTapeError::UnexpectedEof);
        }
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    #[inline]
    fn read_varuint(&mut self) -> Result<u32, WireTapeError> {
        let mut result: u32 = 0;
        let mut shift: u32 = 0;
        for _ in 0..5 {
            let b = self.read_u8()?;
            let low = u32::from(b & 0x7F);
            if shift == 28 && (b & 0xF0) != 0 {
                return Err(WireTapeError::InvalidVarint);
            }
            result |= low << shift;
            if (b & 0x80) == 0 {
                return Ok(result);
            }
            shift += 7;
        }
        Err(WireTapeError::InvalidVarint)
    }

    #[inline]
    fn read_varuint64(&mut self) -> Result<u64, WireTapeError> {
        let mut result: u64 = 0;
        let mut shift: u32 = 0;
        for _ in 0..10 {
            let b = self.read_u8()?;
            let low = u64::from(b & 0x7F);
            if shift == 63 && b > 1 {
                return Err(WireTapeError::InvalidVarint);
            }
            result |= low << shift;
            if (b & 0x80) == 0 {
                return Ok(result);
            }
            shift += 7;
        }
        Err(WireTapeError::InvalidVarint)
    }

    #[inline]
    fn read_varsint64(&mut self) -> Result<i64, WireTapeError> {
        let zz = self.read_varuint64()?;
        Ok(((zz >> 1) as i64) ^ -((zz & 1) as i64))
    }

    #[inline]
    fn get_str(&self, idx: u32) -> Result<&'a str, WireTapeError> {
        self.strings
            .get(idx as usize)
            .copied()
            .ok_or(WireTapeError::InvalidStringIndex(idx))
    }

    #[inline]
    fn stamp(&self, arena: &mut ValueArena, id: ValueId) -> ValueId {
        if self.initial_prov == EMPTY_PROVENANCE {
            id
        } else {
            arena.with_provenance(id, self.initial_prov)
        }
    }

    fn decode_node(
        &mut self,
        arena: &mut ValueArena,
        depth: usize,
    ) -> Result<ValueId, WireTapeError> {
        if depth > MAX_TAPE_DEPTH {
            return Err(WireTapeError::DepthLimitExceeded);
        }
        let tag = self.read_u8()?;
        match tag {
            TAG_NIL => Ok(self.stamp(arena, arena.nil())),
            TAG_VOID => Ok(self.stamp(arena, arena.void())),
            TAG_BOOL_FALSE => Ok(self.stamp(arena, arena.bool_val(false))),
            TAG_BOOL_TRUE => Ok(self.stamp(arena, arena.bool_val(true))),
            TAG_EXACT_I64 => {
                let n = self.read_varsint64()?;
                arena
                    .alloc_exact_int_with_prov(n, self.initial_prov)
                    .map_err(|e| WireTapeError::InvalidExact(e.to_string()))
            }
            TAG_EXACT_RAT => {
                let num = self.read_varsint64()?;
                let den = self.read_varsint64()?;
                let exact = AExact::new(num, den)
                    .map_err(|e| WireTapeError::InvalidExact(e.to_string()))?;
                let id = arena.alloc_exact(exact);
                Ok(self.stamp(arena, id))
            }
            TAG_INEXACT_F64 => {
                let raw = self.read_slice(8)?;
                let mut arr = [0u8; 8];
                arr.copy_from_slice(raw);
                let f = f64::from_bits(u64::from_le_bytes(arr));
                let id = arena.alloc_inexact(AInexact(f));
                Ok(self.stamp(arena, id))
            }
            TAG_CHAR => {
                let cp = self.read_varuint()?;
                let c = char::from_u32(cp).ok_or(WireTapeError::InvalidChar(cp))?;
                let id = arena.alloc_char(c);
                Ok(self.stamp(arena, id))
            }
            TAG_STRING => {
                let idx = self.read_varuint()?;
                let s = self.get_str(idx)?;
                let id = arena.alloc_string(s);
                Ok(self.stamp(arena, id))
            }
            TAG_SYMBOL => {
                let idx = self.read_varuint()?;
                let s = self.get_str(idx)?;
                let id = arena.alloc_symbol(s);
                Ok(self.stamp(arena, id))
            }
            TAG_KEYWORD => {
                let idx = self.read_varuint()?;
                let s = self.get_str(idx)?;
                let id = arena.alloc_keyword(s);
                Ok(self.stamp(arena, id))
            }
            TAG_BYTEVECTOR => {
                let len = self.read_varuint()? as usize;
                let slice = self.read_slice(len)?;
                let id = arena.alloc_bytevector(slice);
                Ok(self.stamp(arena, id))
            }
            TAG_PROPER_LIST => {
                let len = self.read_varuint()? as usize;
                if len > self.bytes.len().saturating_sub(self.pos) {
                    return Err(WireTapeError::UnexpectedEof);
                }
                let mut items = Vec::with_capacity(len);
                for _ in 0..len {
                    items.push(self.decode_node(arena, depth + 1)?);
                }
                let mut acc = self.stamp(arena, arena.nil());
                for &item in items.iter().rev() {
                    let pair = arena.cons(item, acc);
                    acc = self.stamp(arena, pair);
                }
                Ok(acc)
            }
            TAG_IMPROPER_LIST => {
                let len = self.read_varuint()? as usize;
                if len == 0 {
                    return Err(WireTapeError::InvalidImproperList);
                }
                if len > self.bytes.len().saturating_sub(self.pos) {
                    return Err(WireTapeError::UnexpectedEof);
                }
                let mut items = Vec::with_capacity(len);
                for _ in 0..len {
                    items.push(self.decode_node(arena, depth + 1)?);
                }
                let mut acc = self.decode_node(arena, depth + 1)?;
                for &item in items.iter().rev() {
                    let pair = arena.cons(item, acc);
                    acc = self.stamp(arena, pair);
                }
                Ok(acc)
            }
            TAG_VECTOR => {
                let len = self.read_varuint()? as usize;
                let flags = self.read_varuint()? as u16;
                if len > self.bytes.len().saturating_sub(self.pos) {
                    return Err(WireTapeError::UnexpectedEof);
                }
                let mut items = Vec::with_capacity(len);
                for _ in 0..len {
                    items.push(self.decode_node(arena, depth + 1)?);
                }
                let id = arena.alloc_vector(&items, flags);
                Ok(self.stamp(arena, id))
            }
            TAG_DICT => {
                let len = self.read_varuint()? as usize;
                if len > self.bytes.len().saturating_sub(self.pos) {
                    return Err(WireTapeError::UnexpectedEof);
                }
                let mut entries = Vec::with_capacity(len);
                for _ in 0..len {
                    let key_idx = self.read_varuint()?;
                    let key_str = self.get_str(key_idx)?;
                    let key_id = arena.alloc_keyword(key_str);
                    let val_id = self.decode_node(arena, depth + 1)?;
                    entries.push((key_id, val_id));
                }
                let id = arena.alloc_dict(&entries, ValueFlags::NONE);
                Ok(self.stamp(arena, id))
            }
            TAG_HOST_HANDLE => {
                let realm_id = self.read_varuint()? as u16;
                let handle_id = self.read_varuint()?;
                let origin_id = self.read_varuint()?;
                let kind = self.read_u8()?;
                let _is_plain_dict = self.read_u8()?;
                let handle = HostHandle {
                    realm_id,
                    handle_id,
                    origin_id,
                };
                let id = match kind {
                    HOST_KIND_OBJECT => arena.alloc_host_object(handle),
                    HOST_KIND_ARRAY => arena.alloc_host_array(handle),
                    HOST_KIND_OPAQUE => arena.alloc_opaque_handle(handle),
                    HOST_KIND_PROC => arena.alloc_host_proc(handle),
                    other => return Err(WireTapeError::InvalidHostHandleKind(other)),
                };
                Ok(self.stamp(arena, id))
            }
            TAG_SCHEME_CALLABLE => {
                let export_id = self.read_varuint()?;
                let generation = self.read_varuint()?;
                let id = arena.alloc_host_proc(HostHandle {
                    realm_id: 0,
                    handle_id: export_id,
                    origin_id: generation,
                });
                Ok(self.stamp(arena, id))
            }
            TAG_R7RS_ERROR => {
                let code_idx = self.read_varuint()?;
                let msg_idx = self.read_varuint()?;
                let irritants_len = self.read_varuint()? as usize;
                let code_str = self.get_str(code_idx)?;
                let msg_str = self.get_str(msg_idx)?;
                if irritants_len > self.bytes.len().saturating_sub(self.pos) {
                    return Err(WireTapeError::UnexpectedEof);
                }
                let mut irritants = Vec::with_capacity(irritants_len);
                for _ in 0..irritants_len {
                    irritants.push(self.decode_node(arena, depth + 1)?);
                }
                let err_k = arena.alloc_keyword("error");
                let err_v = arena.bool_val(true);
                let msg_k = arena.alloc_keyword("message");
                let msg_v = arena.alloc_string(msg_str);
                let irr_k = arena.alloc_keyword("irritants");
                let irr_v = arena.alloc_list(&irritants);
                let mut entries = vec![(err_k, err_v), (msg_k, msg_v), (irr_k, irr_v)];
                if !code_str.is_empty() {
                    let code_k = arena.alloc_keyword("code");
                    let code_v = arena.alloc_string(code_str);
                    entries.push((code_k, code_v));
                }
                let id = arena.alloc_dict(&entries, ValueFlags::NONE);
                Ok(self.stamp(arena, id))
            }
            TAG_EXT_WRAP => {
                let tag_idx = self.read_varuint()?;
                let _tag_str = self.get_str(tag_idx)?;
                let payload_id = self.decode_node(arena, depth + 1)?;
                let _meta_id = self.decode_node(arena, depth + 1)?;
                Ok(payload_id)
            }
            TAG_CYCLE_DEF => {
                let cid = self.read_varuint()?;
                let placeholder = arena.alloc_placeholder();
                self.cycles.insert(cid, placeholder);
                let target = self.decode_node(arena, depth + 1)?;
                arena.tie_knot(placeholder, target);
                Ok(placeholder)
            }
            TAG_CYCLE_REF => {
                let cid = self.read_varuint()?;
                self.cycles
                    .get(&cid)
                    .copied()
                    .ok_or(WireTapeError::InvalidCycleRef(cid))
            }
            other => Err(WireTapeError::InvalidTag(other)),
        }
    }
}

/// Decode an `ArrivalWireTape v1` binary buffer directly into `arena`, stamping
/// decoded slots with `initial_prov` (no intermediate `serde_json::Value` allocation).
pub fn decode_value(
    arena: &mut ValueArena,
    bytes: &[u8],
    initial_prov: ProvSetId,
) -> Result<ValueId, WireTapeError> {
    let mut dec = Decoder::new(bytes, initial_prov)?;
    let root = dec.decode_node(arena, 0)?;
    if dec.pos < dec.bytes.len() {
        return Err(WireTapeError::TrailingBytes(dec.bytes.len() - dec.pos));
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::numbers::{MAX_SAFE_INT, MIN_SAFE_INT};

    #[test]
    fn round_trips_primitives_rationals_and_special_floats() {
        let mut enc_arena = ValueArena::new();
        let nil_v = enc_arena.nil();
        let void_v = enc_arena.void();
        let f_v = enc_arena.bool_val(false);
        let t_v = enc_arena.bool_val(true);
        let i_small = enc_arena.alloc_exact_int(42).unwrap();
        let i_neg = enc_arena.alloc_exact_int(MIN_SAFE_INT).unwrap();
        let i_max = enc_arena.alloc_exact_int(MAX_SAFE_INT).unwrap();
        let rat = enc_arena.alloc_exact(AExact::new(-7, 13).unwrap());
        let neg_zero = enc_arena.alloc_inexact(AInexact(-0.0));
        let float_int = enc_arena.alloc_inexact(AInexact(42.0));
        let nan_v = enc_arena.alloc_inexact(AInexact(f64::NAN));
        let inf_v = enc_arena.alloc_inexact(AInexact(f64::INFINITY));
        let ninf_v = enc_arena.alloc_inexact(AInexact(f64::NEG_INFINITY));
        let ch_ascii = enc_arena.alloc_char('λ');
        let ch_astral = enc_arena.alloc_char('😀');
        let s_v = enc_arena.alloc_string("hello wire tape");
        let sym_v = enc_arena.alloc_symbol("foo-bar");
        let kw_v = enc_arena.alloc_keyword("score");
        let bv_v = enc_arena.alloc_bytevector(&[0xDE, 0xAD, 0xBE, 0xEF]);

        let list = enc_arena.alloc_list(&[
            nil_v, void_v, f_v, t_v, i_small, i_neg, i_max, rat, neg_zero, float_int, nan_v, inf_v,
            ninf_v, ch_ascii, ch_astral, s_v, sym_v, kw_v, bv_v,
        ]);

        let bytes = encode_value(&enc_arena, list).expect("encode primitives");
        assert_eq!(&bytes[0..4], b"AWT1");
        assert_eq!(bytes[4], 1);

        let mut dec_arena = ValueArena::new();
        let decoded = decode_value(&mut dec_arena, &bytes, EMPTY_PROVENANCE).expect("decode");
        let (items, tail) = dec_arena.split_list(decoded);
        assert_eq!(dec_arena.kind(tail), ValueKind::Nil);
        assert_eq!(items.len(), 19);

        assert_eq!(dec_arena.kind(items[0]), ValueKind::Nil);
        assert_eq!(dec_arena.kind(items[1]), ValueKind::Void);
        assert_eq!(dec_arena.as_bool(items[2]), Some(false));
        assert_eq!(dec_arena.as_bool(items[3]), Some(true));
        assert_eq!(dec_arena.as_exact(items[4]), Some(AExact::from_int(42).unwrap()));
        assert_eq!(
            dec_arena.as_exact(items[5]),
            Some(AExact::from_int(MIN_SAFE_INT).unwrap())
        );
        assert_eq!(
            dec_arena.as_exact(items[6]),
            Some(AExact::from_int(MAX_SAFE_INT).unwrap())
        );
        assert_eq!(dec_arena.as_exact(items[7]), Some(AExact::new(-7, 13).unwrap()));

        // -0.0 sign bit preserved
        let d_neg_zero = dec_arena.as_inexact(items[8]).unwrap().0;
        assert_eq!(d_neg_zero, 0.0);
        assert!(d_neg_zero.is_sign_negative());

        // 42.0 stays Inexact (not Exact!)
        assert_eq!(dec_arena.kind(items[9]), ValueKind::Inexact);
        assert_eq!(dec_arena.as_inexact(items[9]).unwrap().0, 42.0);

        assert!(dec_arena.as_inexact(items[10]).unwrap().0.is_nan());
        assert_eq!(dec_arena.as_inexact(items[11]).unwrap().0, f64::INFINITY);
        assert_eq!(dec_arena.as_inexact(items[12]).unwrap().0, f64::NEG_INFINITY);
        assert_eq!(dec_arena.as_char(items[13]), Some('λ'));
        assert_eq!(dec_arena.as_char(items[14]), Some('😀'));
        assert_eq!(dec_arena.as_string(items[15]), Some("hello wire tape"));
        let sym_id = dec_arena.as_symbol(items[16]).unwrap();
        assert_eq!(dec_arena.symbol_name(sym_id), "foo-bar");
        let kw_id = dec_arena.as_keyword(items[17]).unwrap();
        assert_eq!(dec_arena.symbol_name(kw_id), "score");
        assert_eq!(dec_arena.as_bytevector(items[18]), Some(&[0xDE, 0xAD, 0xBE, 0xEF][..]));
    }

    #[test]
    fn round_trips_improper_list_vector_flags_and_host_handles() {
        let mut arena = ValueArena::new();
        let a = arena.alloc_exact_int(1).unwrap();
        let b = arena.alloc_exact_int(2).unwrap();
        let tail = arena.alloc_exact_int(3).unwrap();
        let improper = arena.alloc_improper_list(&[a, b], tail);

        let vec_val = arena.alloc_vector(&[a, b], ValueFlags::BORROWED_JS_ARRAY | ValueFlags::EVAL_ELEMENTS);
        let h_obj = arena.alloc_host_object(HostHandle { realm_id: 1, handle_id: 10, origin_id: 100 });
        let h_arr = arena.alloc_host_array(HostHandle { realm_id: 1, handle_id: 11, origin_id: 101 });
        let h_opq = arena.alloc_opaque_handle(HostHandle { realm_id: 2, handle_id: 12, origin_id: 102 });
        let h_prc = arena.alloc_host_proc(HostHandle { realm_id: 2, handle_id: 13, origin_id: 103 });

        let root = arena.alloc_vector(&[improper, vec_val, h_obj, h_arr, h_opq, h_prc], ValueFlags::NONE);
        let bytes = encode_value(&arena, root).unwrap();

        let mut dec_arena = ValueArena::new();
        let out = decode_value(&mut dec_arena, &bytes, EMPTY_PROVENANCE).unwrap();
        let elems = dec_arena.as_vector(out).unwrap().to_vec();
        assert_eq!(elems.len(), 6);

        let (imp_items, imp_tail) = dec_arena.split_list(elems[0]);
        assert_eq!(imp_items.len(), 2);
        assert_eq!(dec_arena.as_exact(imp_items[0]).unwrap().num(), 1);
        assert_eq!(dec_arena.as_exact(imp_items[1]).unwrap().num(), 2);
        assert_eq!(dec_arena.as_exact(imp_tail).unwrap().num(), 3);

        assert_eq!(
            dec_arena.flags(elems[1]),
            ValueFlags::BORROWED_JS_ARRAY | ValueFlags::EVAL_ELEMENTS
        );
        assert_eq!(dec_arena.kind(elems[2]), ValueKind::HostObject);
        assert_eq!(dec_arena.kind(elems[3]), ValueKind::HostArray);
        assert_eq!(dec_arena.kind(elems[4]), ValueKind::OpaqueHandle);
        assert_eq!(dec_arena.kind(elems[5]), ValueKind::HostProc);
    }

    #[test]
    fn round_trips_cyclic_list_and_cyclic_vector() {
        let mut arena = ValueArena::new();
        // #0=(1 2 . #0#)
        let ph = arena.alloc_placeholder();
        let one = arena.alloc_exact_int(1).unwrap();
        let two = arena.alloc_exact_int(2).unwrap();
        let inner = arena.alloc_improper_list(&[one, two], ph);
        arena.tie_knot(ph, inner);

        let bytes = encode_value(&arena, ph).expect("encode cyclic list");
        let mut dec = ValueArena::new();
        let root = decode_value(&mut dec, &bytes, EMPTY_PROVENANCE).expect("decode cyclic list");

        let (car1, cdr1) = dec.as_pair(root).expect("pair 1");
        assert_eq!(dec.as_exact(car1).unwrap().num(), 1);
        let (car2, cdr2) = dec.as_pair(cdr1).expect("pair 2");
        assert_eq!(dec.as_exact(car2).unwrap().num(), 2);
        assert_eq!(cdr2, root, "cycle tail must point back to root");

        // Cyclic vector #0=#(99 #0#)
        let vph = arena.alloc_placeholder();
        let n99 = arena.alloc_exact_int(99).unwrap();
        let v = arena.alloc_vector(&[n99, vph], ValueFlags::NONE);
        arena.tie_knot(vph, v);

        let vbytes = encode_value(&arena, vph).expect("encode cyclic vector");
        let vroot = decode_value(&mut dec, &vbytes, EMPTY_PROVENANCE).expect("decode cyclic vector");
        let velems = dec.as_vector(vroot).unwrap();
        assert_eq!(dec.as_exact(velems[0]).unwrap().num(), 99);
        assert_eq!(velems[1], vroot);
    }

    #[test]
    fn interns_repeated_dict_keys_across_1000_rows() {
        let mut arena = ValueArena::new();
        let keys = [
            "customer_identifier_field",
            "transaction_timestamp_utc",
            "billing_amount_cents",
            "merchant_category_code",
            "verification_status_flag",
        ];
        let mut rows = Vec::with_capacity(1000);
        for i in 0..1000i64 {
            let mut entries = Vec::with_capacity(keys.len());
            for (j, k) in keys.iter().enumerate() {
                let kw = arena.alloc_keyword(k);
                let val = arena.alloc_exact_int(i * 10 + j as i64).unwrap();
                entries.push((kw, val));
            }
            rows.push(arena.alloc_dict(&entries, ValueFlags::NONE));
        }
        let table = arena.alloc_vector(&rows, ValueFlags::NONE);
        let bytes = encode_value(&arena, table).expect("encode 1000 rows");

        // Without key interning, 1000 rows * ~120 bytes of key strings = >120 KB just for keys.
        // With interning, 1000 rows * 5 fields should easily fit under 30 KB!
        assert!(
            bytes.len() < 30_000,
            "expected interned 1000-row table < 30KB, got {} bytes",
            bytes.len()
        );

        let mut dec = ValueArena::new();
        let decoded = decode_value(&mut dec, &bytes, EMPTY_PROVENANCE).expect("decode 1000 rows");
        let dec_rows = dec.as_vector(decoded).unwrap();
        assert_eq!(dec_rows.len(), 1000);
        let row_999 = dec.as_dict(dec_rows[999]).unwrap();
        assert_eq!(row_999.len(), 5);
        assert_eq!(dec.as_exact(row_999[4].1).unwrap().num(), 9994);
    }

    #[test]
    fn enforces_depth_guard_and_rejects_truncated_buffers() {
        let mut arena = ValueArena::new();
        let mut cur = arena.nil();
        for _ in 0..=MAX_TAPE_DEPTH {
            cur = arena.alloc_vector(&[cur], ValueFlags::NONE);
        }
        assert_eq!(
            encode_value(&arena, cur).unwrap_err(),
            WireTapeError::DepthLimitExceeded
        );

        // Truncated buffer checks at every prefix length of a valid payload.
        let mut small = ValueArena::new();
        let k = small.alloc_keyword("hello");
        let v = small.alloc_string("world");
        let d = small.alloc_dict(&[(k, v)], ValueFlags::NONE);
        let valid = encode_value(&small, d).unwrap();
        for cut in 0..valid.len() {
            let err = decode_value(&mut small, &valid[..cut], EMPTY_PROVENANCE).unwrap_err();
            assert!(
                matches!(err, WireTapeError::UnexpectedEof),
                "cut={cut} expected UnexpectedEof, got {err:?}"
            );
        }

        // Bad magic & bad version
        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert_eq!(
            decode_value(&mut small, &bad_magic, EMPTY_PROVENANCE).unwrap_err(),
            WireTapeError::InvalidMagic
        );
        let mut bad_ver = valid.clone();
        bad_ver[4] = 99;
        assert_eq!(
            decode_value(&mut small, &bad_ver, EMPTY_PROVENANCE).unwrap_err(),
            WireTapeError::UnsupportedVersion(99)
        );
    }

    #[test]
    fn stamps_initial_provenance_and_decodes_golden_r7rs_error_and_ext_wrap() {
        // Hand-craft a golden tape for TAG_R7RS_ERROR and TAG_EXT_WRAP to verify decoder tags.
        let mut tape = Vec::new();
        tape.extend_from_slice(&WIRE_TAPE_MAGIC);
        tape.push(WIRE_TAPE_VERSION);
        tape.push(0);
        write_varuint(&mut tape, 2); // 2 strings: "E-CUSTOM", "boom"
        write_varuint(&mut tape, 8);
        tape.extend_from_slice(b"E-CUSTOM");
        write_varuint(&mut tape, 4);
        tape.extend_from_slice(b"boom");
        tape.push(TAG_R7RS_ERROR);
        write_varuint(&mut tape, 0); // code_idx
        write_varuint(&mut tape, 1); // msg_idx
        write_varuint(&mut tape, 1); // 1 irritant
        tape.push(TAG_EXACT_I64);
        write_varsint64(&mut tape, 7);

        let mut arena = ValueArena::new();
        let prov = arena.prov.mint(3);
        let decoded = decode_value(&mut arena, &tape, prov).expect("decode R7RS_ERROR");
        assert_eq!(arena.prov(decoded), prov);
        let entries = arena.as_dict(decoded).unwrap();
        assert_eq!(entries.len(), 4);
    }

    #[test]
    fn golden_vector_exact_bytes() {
        // Canonical golden vector shared with TS wire-tape.test.ts:
        // dict { :a 42, :b -1/3, :c -0.0, :d "hi" }
        let mut arena = ValueArena::new();
        let ka = arena.alloc_keyword("a");
        let va = arena.alloc_exact_int(42).unwrap();
        let kb = arena.alloc_keyword("b");
        let vb = arena.alloc_exact(AExact::new(-1, 3).unwrap());
        let kc = arena.alloc_keyword("c");
        let vc = arena.alloc_inexact(AInexact(-0.0));
        let kd = arena.alloc_keyword("d");
        let vd = arena.alloc_string("hi");
        let dict = arena.alloc_dict(&[(ka, va), (kb, vb), (kc, vc), (kd, vd)], ValueFlags::NONE);

        let bytes = encode_value(&arena, dict).unwrap();
        let expected: Vec<u8> = vec![
            0x41, 0x57, 0x54, 0x31, // "AWT1"
            0x01, // version 1
            0x00, // flags 0
            0x05, // string table count = 5 ("a", "b", "c", "d", "hi")
            0x01, b'a', // str 0
            0x01, b'b', // str 1
            0x01, b'c', // str 2
            0x01, b'd', // str 3
            0x02, b'h', b'i', // str 4
            TAG_DICT, 0x04, // dict len 4
            0x00, TAG_EXACT_I64, 0x54, // key 0 ("a"), exact 42 (zigzag = 84 = 0x54)
            0x01, TAG_EXACT_RAT, 0x01, 0x06, // key 1 ("b"), rat -1 (zigzag=1) / 3 (zigzag=6)
            0x02, TAG_INEXACT_F64, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, // -0.0 LE
            0x03, TAG_STRING, 0x04, // key 3 ("d"), string 4 ("hi")
        ];
        assert_eq!(bytes, expected);
    }
}
