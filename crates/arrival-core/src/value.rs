//! Compact arena-indexed Scheme value representations (`ValueId`, `OriginId`, `ValueSlot`).

use crate::extension::{BASE_EXT_TAG, ExtTag, HostHandle};
use crate::numbers::{AExact, AInexact};
use crate::provenance::{EMPTY_PROVENANCE, ProvSetId};
use arrival_syntax::Span;
use serde::{Deserialize, Serialize};

/// Compact handle to a [`ValueSlot`] inside a [`crate::arena::ValueArena`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ValueId(pub u32);

/// Stable identity of a value across `with_provenance` clones (Ruling 2b) and
/// lookup key for the sidecar `ExtensionTable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct OriginId(pub u32);

/// Interned identifier handle for symbols and keywords inside a [`crate::arena::ValueArena`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SymbolId(pub u32);

/// Bitflags carried on a [`ValueSlot`].
pub struct ValueFlags;

impl ValueFlags {
    pub const NONE: u16 = 0;
    /// Vector came from Clojure-style `[...]` syntax (elements evaluate at runtime).
    pub const EVAL_ELEMENTS: u16 = 1 << 0;
    /// Dict slot holds raw literal key/value syntax forms prior to evaluation.
    pub const DICT_LITERAL: u16 = 1 << 1;
    /// Value was marked as literal data (`quote` / datum boundary).
    pub const DATA_MARKED: u16 = 1 << 2;
    /// Node was freshly minted by macro expansion (`syntax-rules`).
    pub const MACRO_MINTED: u16 = 1 << 3;
    /// Symbol is a hygiene-renamed gensym introduced by macro expansion.
    pub const HYGIENE_GENSYM: u16 = 1 << 4;
    /// Vector came from a borrowed JS array crossing the Wasm/host JSON boundary.
    pub const BORROWED_JS_ARRAY: u16 = 1 << 5;
    /// Value's content is grounded in attested provenance (e.g. from Sigma).
    pub const CONTENT_GROUNDED: u16 = 1 << 6;
    // Note: bit 7 (`1 << 7`) is reserved by `arrival_eval::trampoline::HOST_PLAIN_DICT_FLAG`.
    /// Node was allocated while parsing/expanding user program AST (immune to slot-reuse range shifts).
    pub const USER_AST: u16 = 1 << 8;
}

/// Discriminant for every Arrival Scheme value representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ValueKind {
    Nil,
    Bool,
    Exact,
    Inexact,
    Char,
    Symbol,
    Keyword,
    KernelKeyword,
    String,
    Pair,
    Vector,
    Bytevector,
    Dict,
    Lambda,
    NativeProc,
    HostProc,
    HostObject,
    HostArray,
    OpaqueHandle,
    Void,
    Eof,
}

impl ValueKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nil => "nil",
            Self::Bool => "boolean",
            Self::Exact => "exact",
            Self::Inexact => "inexact",
            Self::Char => "char",
            Self::Symbol => "symbol",
            Self::Keyword => "keyword",
            Self::KernelKeyword => "kernel-keyword",
            Self::String => "string",
            Self::Pair => "pair",
            Self::Vector => "vector",
            Self::Bytevector => "bytevector",
            Self::Dict => "dict",
            Self::Lambda => "lambda",
            Self::NativeProc => "native-procedure",
            Self::HostProc => "host-procedure",
            Self::HostObject => "host-object",
            Self::HostArray => "host-array",
            Self::OpaqueHandle => "opaque-handle",
            Self::Void => "void",
            Self::Eof => "eof",
        }
    }
}

/// Metadata for a Scheme closure stored in the arena's lambda pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LambdaValue {
    pub name: Option<SymbolId>,
    pub params: Vec<SymbolId>,
    pub rest_param: Option<SymbolId>,
    pub body: Vec<ValueId>,
    pub env_id: u32,
}

/// Metadata for a built-in native procedure stored in the arena's native pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeProcValue {
    pub name: SymbolId,
    pub proc_id: u32,
    pub min_arity: u16,
    pub max_arity: Option<u16>,
}

/// Compact `Copy` payload inside a [`ValueSlot`].
///
/// Variable-length payloads (`String`, `Vector`, `Bytevector`, `Dict`, `Lambda`,
/// `NativeProc`) reference side pools owned by [`crate::arena::ValueArena`].
#[derive(Debug, Clone, Copy)]
pub enum ValuePayload {
    Nil,
    Bool(bool),
    Exact(AExact),
    Inexact(AInexact),
    Char(char),
    Symbol(SymbolId),
    Keyword(SymbolId),
    KernelKeyword(SymbolId),
    String(u32),
    Pair { car: ValueId, cdr: ValueId },
    Vector { start: u32, len: u32 },
    Bytevector { start: u32, len: u32 },
    Dict { start: u32, len: u32 },
    Lambda(u32),
    NativeProc(u32),
    HostProc(HostHandle),
    HostObject(HostHandle),
    HostArray(HostHandle),
    OpaqueHandle(HostHandle),
    Void,
    Eof,
}

impl ValuePayload {
    pub const fn kind(self) -> ValueKind {
        match self {
            Self::Nil => ValueKind::Nil,
            Self::Bool(_) => ValueKind::Bool,
            Self::Exact(_) => ValueKind::Exact,
            Self::Inexact(_) => ValueKind::Inexact,
            Self::Char(_) => ValueKind::Char,
            Self::Symbol(_) => ValueKind::Symbol,
            Self::Keyword(_) => ValueKind::Keyword,
            Self::KernelKeyword(_) => ValueKind::KernelKeyword,
            Self::String(_) => ValueKind::String,
            Self::Pair { .. } => ValueKind::Pair,
            Self::Vector { .. } => ValueKind::Vector,
            Self::Bytevector { .. } => ValueKind::Bytevector,
            Self::Dict { .. } => ValueKind::Dict,
            Self::Lambda(_) => ValueKind::Lambda,
            Self::NativeProc(_) => ValueKind::NativeProc,
            Self::HostProc(_) => ValueKind::HostProc,
            Self::HostObject(_) => ValueKind::HostObject,
            Self::HostArray(_) => ValueKind::HostArray,
            Self::OpaqueHandle(_) => ValueKind::OpaqueHandle,
            Self::Void => ValueKind::Void,
            Self::Eof => ValueKind::Eof,
        }
    }
}

/// Arena slot for a single boxed Scheme value.
#[derive(Debug, Clone, Copy)]
pub struct ValueSlot {
    pub origin: OriginId,
    pub flags: u16,
    pub ext_tag: ExtTag,
    pub prov: ProvSetId,
    pub span: Option<Span>,
    pub site_id: Option<u32>,
    pub payload: ValuePayload,
}

impl ValueSlot {
    pub const fn new(origin: OriginId, payload: ValuePayload) -> Self {
        Self {
            origin,
            flags: ValueFlags::NONE,
            ext_tag: BASE_EXT_TAG,
            prov: EMPTY_PROVENANCE,
            span: None,
            site_id: None,
            payload,
        }
    }

    pub const fn kind(&self) -> ValueKind {
        self.payload.kind()
    }
}
