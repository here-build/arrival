//! Arrival's full `BASE_ROSTER` / `BASE_PACKS` standard library implemented as
//! native `arrival_eval::RustCapability` packs (`wasm32-unknown-unknown`-compatible,
//! zero `unsafe`).

#![forbid(unsafe_code)]
#![deny(unused_must_use)]

pub mod clock;
mod helpers;
pub mod metadata;
pub mod polyglot;
pub mod r7rs_data;
pub mod r7rs_lists;
pub mod r7rs_numeric;
pub mod srfis;

pub use clock::clock_capability;
pub use metadata::{
    get_capability_metadata, list_all_capability_names, list_base_capability_names,
};
pub use polyglot::{
    CLOJURE_MACRO_PRELUDE, OVERRIDABLE_MACRO_PRELUDE, RACKET_MACRO_PRELUDE,
    overridable_capability, overridable_capability_with_params, polyglot_clojure_capability,
    polyglot_core_capability, polyglot_lisp_capability, polyglot_racket_capability,
    polyglot_stubs_capability, schema_capability, sugarcoat_capability,
};
pub use r7rs_data::{
    binding_capability, booleans_capability, bytevectors_capability, characters_capability,
    equality_capability, exceptions_capability, host_capability, strings_capability,
    vectors_capability,
};
pub use r7rs_lists::lists_capability;
pub use r7rs_numeric::numeric_capability;
pub use srfis::{
    SRFI_2_MACRO_PRELUDE, SRFI_26_MACRO_PRELUDE, srfi_1_capability, srfi_2_capability,
    srfi_13_capability, srfi_26_capability, srfi_28_capability, srfi_43_capability,
    srfi_95_capability, srfi_128_capability, srfi_151_capability, srfi_189_capability,
    srfi_235_capability, srfi_stubs_capability,
};

use arrival_core::{ArrivalError, ExtensionRegistry, ValueArena};
use arrival_eval::{
    CapabilityNode, CompiledResolutionChain, EnvStore, FrameId, HostCapabilitySpec, RustCapability,
    Vocabulary, core_capability,
};
use arrival_semantic_model::{CapabilityManifest, SymbolContractManifest};
use std::sync::Arc;

/// All base `syntax-rules` macro definitions (`and-let*`, `cut`, `cute`, `->`, `->>`,
/// `some->`, `some->>`, `~>`, `~>>`).
///
/// Prepend to user source before `expand_program` so hygienic macro expansion sees the
/// full `BASE_ROSTER` macro surface.
pub fn base_macro_prelude() -> String {
    [
        SRFI_2_MACRO_PRELUDE,
        SRFI_26_MACRO_PRELUDE,
        CLOJURE_MACRO_PRELUDE,
        RACKET_MACRO_PRELUDE,
    ]
    .join("\n")
}

/// Build the full `BASE_ROSTER` capability packs with shared `Arc` identities for C3
/// diamond deduplication and precedence ordering matching `base-packs.ts` / `base-roster.ts`.
pub fn base_roster() -> Vec<Arc<RustCapability>> {
    let core = Arc::new(core_capability());
    let lists = Arc::new(lists_capability());
    let exceptions = Arc::new(exceptions_capability());
    let numeric = Arc::new(numeric_capability());
    let equality = Arc::new(equality_capability());
    let strings = Arc::new(strings_capability());
    let vectors = Arc::new(vectors_capability());
    let bytevectors = Arc::new(bytevectors_capability());
    let characters = Arc::new(characters_capability());
    let booleans = Arc::new(booleans_capability());
    let binding = Arc::new(binding_capability());
    let host = Arc::new(host_capability());
    let polyglot_stubs = Arc::new(polyglot_stubs_capability());

    let n = |c: &Arc<RustCapability>| CapabilityNode::Rust(Arc::clone(c));

    // Dependents ordered before dependencies to match `base-packs.ts` C3 tail rules.
    let srfi_1 = Arc::new(srfi_1_capability(vec![
        n(&equality),
        n(&numeric),
        n(&exceptions),
        n(&lists),
    ]));
    let srfi_2 = Arc::new(srfi_2_capability(vec![n(&equality), n(&exceptions)]));
    let srfi_26 = Arc::new(srfi_26_capability(vec![
        n(&equality),
        n(&exceptions),
        n(&lists),
    ]));
    let srfi_13 = Arc::new(srfi_13_capability(vec![
        n(&characters),
        n(&exceptions),
        n(&strings),
        n(&lists),
    ]));
    let srfi_28 = Arc::new(srfi_28_capability());
    let srfi_43 = Arc::new(srfi_43_capability(vec![
        n(&equality),
        n(&numeric),
        n(&exceptions),
        n(&vectors),
    ]));
    let srfi_95 = Arc::new(srfi_95_capability(vec![
        n(&equality),
        n(&numeric),
        n(&vectors),
        n(&lists),
    ]));
    let srfi_128 = Arc::new(srfi_128_capability(vec![
        n(&characters),
        n(&equality),
        n(&numeric),
        n(&exceptions),
        n(&strings),
        n(&vectors),
        n(&lists),
    ]));
    let srfi_151 = Arc::new(srfi_151_capability());
    let srfi_stubs = Arc::new(srfi_stubs_capability());
    let srfi_189 = Arc::new(srfi_189_capability(vec![
        n(&equality),
        n(&exceptions),
        n(&lists),
    ]));

    let sugarcoat = Arc::new(sugarcoat_capability(vec![
        n(&equality),
        n(&numeric),
        n(&lists),
    ]));
    let polyglot = Arc::new(polyglot_core_capability(vec![n(&equality), n(&lists)]));
    let srfi_235 = Arc::new(srfi_235_capability(vec![
        n(&polyglot),
        n(&equality),
        n(&numeric),
        n(&lists),
    ]));
    let polyglot_lisp = Arc::new(polyglot_lisp_capability(vec![
        n(&srfi_1),
        n(&equality),
        n(&lists),
    ]));
    let polyglot_clojure = Arc::new(polyglot_clojure_capability(vec![
        n(&host),
        n(&polyglot),
        n(&srfi_1),
        n(&equality),
        n(&numeric),
        n(&strings),
        n(&vectors),
        n(&lists),
    ]));
    let polyglot_racket = Arc::new(polyglot_racket_capability(vec![
        n(&polyglot_clojure),
        n(&polyglot),
        n(&equality),
        n(&numeric),
        n(&exceptions),
        n(&vectors),
        n(&lists),
    ]));

    // Root order = C3 precedence (highest first; `scheme/core` is the precedence floor).
    vec![
        srfi_stubs,
        srfi_128,
        srfi_43,
        srfi_13,
        srfi_28,
        srfi_151,
        srfi_95,
        srfi_2,
        srfi_26,
        srfi_189,
        srfi_235,
        bytevectors,
        characters,
        booleans,
        host,
        polyglot_stubs,
        polyglot_racket,
        polyglot_clojure,
        polyglot_lisp,
        polyglot,
        sugarcoat,
        srfi_1,
        binding,
        equality,
        numeric,
        exceptions,
        strings,
        vectors,
        lists,
        core,
    ]
}

/// Convert [`base_roster`] into [`CapabilityNode`] roots for [`Vocabulary::assemble`].
pub fn base_roster_nodes() -> Vec<CapabilityNode> {
    base_roster().into_iter().map(CapabilityNode::Rust).collect()
}

/// Merged static [`CapabilityManifest`] covering every native, door, keyword, prelude
/// procedure, and macro in `BASE_ROSTER` (consumed by `arrival-lsp` & `arrival-mercury`).
pub fn base_roster_manifest() -> CapabilityManifest {
    let mut manifest = CapabilityManifest::new("arrival-stdlib-base");
    let roster = base_roster();
    for cap in roster.iter().rev() {
        manifest.merge(&cap.to_manifest());
    }
    for &sym in srfis::SRFI_PRELUDE_SYMBOLS {
        manifest.insert(SymbolContractManifest::pure_fn(sym, true));
    }
    for &kw in srfis::SRFI_PRELUDE_KEYWORDS {
        manifest.insert_keyword(kw);
    }
    for &sym in polyglot::POLYGLOT_PRELUDE_SYMBOLS {
        manifest.insert(SymbolContractManifest::pure_fn(sym, true));
    }
    for &kw in polyglot::POLYGLOT_PRELUDE_KEYWORDS {
        manifest.insert_keyword(kw);
    }
    manifest
}

/// Seed a sealed root frame plus placeholder ancestor frames covering every `env_id`
/// captured by prelude `LambdaValue`s in `chain`.
///
/// NOTE: `arrival_eval::Vocabulary::assemble` currently drops its temporary prelude
/// `EnvStore`, so prelude-defined lambdas carry `env_id`s higher than `0` while only
/// referencing top-level bindings that already live in `chain.bindings()`. Chaining sealed
/// frames `1..=max_env_id` back to the seeded root frame keeps every stdlib lambda live.
pub fn seed_env_frames(
    envs: &mut EnvStore,
    chain: &CompiledResolutionChain,
    arena: &ValueArena,
) -> FrameId {
    let root = envs.alloc_root_from_chain(chain);
    let max_env_id = chain
        .bindings()
        .values()
        .filter_map(|&v| arena.as_lambda(v).map(|l| l.env_id))
        .max()
        .unwrap_or(0);
    let mut parent = root;
    while (envs.frame_count() as u32) <= max_env_id {
        let next = envs.alloc_frame(Some(parent));
        envs.seal(next);
        parent = next;
    }
    parent
}

/// Assemble the full `BASE_ROSTER` vocabulary merged with caller-supplied host capabilities.
///
/// `extra_host_caps` are placed ahead of `BASE_ROSTER` in the C3 root list so host packs
/// take higher precedence while base primitives form the floor. Seeds a sealed root frame
/// (and prelude closure frames) in `envs` and returns the compiled resolution chain.
pub fn assemble_base_vocabulary(
    extra_host_caps: &[HostCapabilitySpec],
    arena: &mut ValueArena,
    envs: &mut EnvStore,
    exts: &ExtensionRegistry,
) -> Result<CompiledResolutionChain, ArrivalError> {
    let mut roots: Vec<CapabilityNode> = extra_host_caps
        .iter()
        .cloned()
        .map(CapabilityNode::host)
        .collect();
    roots.extend(base_roster_nodes());

    let vocab = Vocabulary::assemble(&roots, arena, Arc::new(exts.clone()))?;
    let chain = vocab.chain().as_ref().clone();
    seed_env_frames(envs, &chain, arena);
    Ok(chain)
}
