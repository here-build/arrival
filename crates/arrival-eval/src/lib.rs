//! Flat stackless trampoline evaluator, Ruling 1a lexical scope frames,
//! Ruling 3 fiber-local exception handlers, C3 capability DAG & `Vocabulary`
//! runtime, and `RegionScope` membrane discipline (`wasm32-unknown-unknown`-compatible,
//! zero `unsafe`).

#![forbid(unsafe_code)]
#![deny(unused_must_use)]

pub mod bytecode;
pub mod capability;
pub mod env;
pub mod region;
pub mod stdlib;
pub mod trampoline;

pub use capability::{
    CapabilityNode, EvalContext, HostCapabilityBuilder, HostCapabilitySpec, HostFnSpec,
    HostScheduleBuf, HostScheduleTriple, LinearizedDag, NativeDef, NativeFn, NativeOutcome,
    RustCapability, RustCapabilityBuilder, StampedValue, Vocabulary, c3_linearize,
    c3_linearize_capabilities,
};
pub use env::{
    BindError, BindingCell, CompiledResolutionChain, EnvFrame, EnvStore, FastOp, FrameId,
    LexicalScope, LookupResult, SessionScope,
};
pub use region::{RegionId, RegionScope, RegionTable};
pub use stdlib::core_capability;
pub use trampoline::{Evaluator, ParallelMapSplit, StepOutcome};
