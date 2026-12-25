//! Arrival Scheme Wave R1 foundational runtime core (`wasm32-unknown-unknown`-compatible,
//! zero `unsafe`).

#![forbid(unsafe_code)]
#![deny(unused_must_use)]

pub mod arena;
pub mod error;
pub mod expander;
pub mod extension;
pub mod numbers;
pub mod provenance;
pub mod reader;
pub mod value;
pub mod wire_tape;

pub use arena::{
    EpochFrame, ExtensionTable, FastIntBuildHasher, FastIntHasher, FastIntMap, OriginReadCache,
    SessionSlab, SymbolInterner, ValueArena, WireScratchArena,
};
pub use error::ArrivalError;
pub use expander::{ExpandedProgram, MacroEnv, expand_program, expand_program_with_env};
pub use extension::{
    AlgebraicHooks, BASE_EXT_TAG, BaseType, BinaryPropagationHook, EncodedExtension, ExtEntry,
    ExtPayload, ExtTag, ExtensionRegistry, HostHandle, PropagationPolicy, SigmaCodec,
    SigmaDecodeHook, SigmaEncodeHook, UnaryPropagationHook, ValueExtension,
};
pub use numbers::{
    AExact, AInexact, MAX_SAFE_INT, MIN_SAFE_INT, SchemeNumber, looks_like_number,
    parse_scheme_number, parse_scheme_number_with_radix,
};
pub use provenance::{EMPTY_PROVENANCE, ProvSetId, ProvTable};
pub use reader::{
    ReadOptions, TopLevelSpliceKind, TopLevelUnwrap, read_datum, read_program,
    read_program_with_options, unwrap_top_level_forms,
};
pub use value::{
    LambdaValue, NativeProcValue, OriginId, SymbolId, ValueFlags, ValueId, ValueKind, ValuePayload,
    ValueSlot,
};
