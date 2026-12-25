//! Complete runtime WebAssembly ABI for Arrival Scheme (`wasm32-unknown-unknown`,
//! zero `unsafe`), exposing:
//! - [`WasmEngineSession`]: stateful multi-turn interpreter over `base_roster`,
//!   optional `arrival/overridable` + `arrival/schema`, custom TS `HostCapabilitySpec`
//!   packs, `ValueExtension` subtypes (`drop-on-derive` & built-in `probabilistic-bool`),
//!   stackless trampoline suspension/resumption (`yieldHostCall` / `yieldHostProcCall` / `yieldReadField`),
//!   `SigmaStore` hibernation JSON round-trips, and strict `γ` replay.
//! - [`WasmSemanticModel`]: incremental red-green `SchemeSemanticModel` wrapper with
//!   static validation, S/Σ oracle prefix scan, wireframe construction, Mercury TS
//!   compilation (`run` / `read`), and virtual TypeScript emission.
//! - Standalone static exports: `baseRosterManifest`, `listBaseCapabilityNames`,
//!   `getCapabilityMetadata`, `encodeSchemeIdent`, `decodeSchemeIdent`.

#![forbid(unsafe_code)]
#![deny(unused_must_use)]

use arrival_core::{
    AExact, AInexact, AlgebraicHooks, ArrivalError, BaseType, EncodedExtension, ExtEntry,
    ExtPayload, ExtTag, ExtensionRegistry, FastIntBuildHasher, FastIntMap, HostHandle,
    MAX_SAFE_INT, MIN_SAFE_INT, MacroEnv, OriginId, ProvTable, ReadOptions, SessionSlab,
    SigmaCodec, ValueArena, ValueExtension, ValueFlags, ValueId, ValuePayload, WireScratchArena,
    expand_program, expand_program_with_env, read_program, read_program_with_options,
};
use arrival_eval::{
    CapabilityNode, CompiledResolutionChain, EnvStore, Evaluator, HostCapabilitySpec, HostFnSpec,
    HostScheduleTriple, RustCapability, SessionScope, StepOutcome, Vocabulary,
};
use arrival_mercury::{
    CompileRegister, compile_model, compile_model_with_facts, decode_scheme_ident, emit_virtual_ts,
    encode_scheme_ident,
};
use arrival_provenance::{
    CandidateBox, EvidenceTier, MintRecord, OrdinalPath, PendingLiveCall, PlaybackSession,
    ProvenanceRecord, RecordId, RegionEpoch, RegionId, ResumeOutcome, SigmaStore, TemplateHash,
    build_slice, collapse_mdl, grounding_verdict_from_sigma, hash_host_args,
    hermetic_apply_wire_json_with_prov, replay_with_playback, resume_exec,
    strip_branch_track_segments, wireframe_to_flow_graph,
};
use arrival_semantic_model::{
    AnalyzeCapabilityDefinesInput, CapabilityManifest, DoorCategory, DoorMeta, EmittedWire,
    NodeId, SchemeSemanticModel, SymbolContractManifest, TypeFacts, analyze_capability_defines,
    scan_oracle_prefix,
};
use arrival_stdlib::{
    OVERRIDABLE_MACRO_PRELUDE, assemble_base_vocabulary, base_macro_prelude, base_roster_manifest,
    base_roster_nodes, get_capability_metadata, list_base_capability_names,
    overridable_capability_with_params, seed_env_frames,
};
use arrival_syntax::LineIndex;
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use wasm_bindgen::prelude::*;

fn to_js<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let serializer = serde_wasm_bindgen::Serializer::new()
        .serialize_maps_as_objects(true)
        .serialize_missing_as_null(true);
    value
        .serialize(&serializer)
        .map_err(|e| JsValue::from_str(&e.to_string()))
}

fn from_js_opt<T: for<'de> Deserialize<'de>>(value: JsValue) -> Result<Option<T>, JsValue> {
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    serde_wasm_bindgen::from_value(value)
        .map(Some)
        .map_err(|e| JsValue::from_str(&format!("invalid argument JSON: {e}")))
}

fn err_js(code: &str, message: impl AsRef<str>) -> JsValue {
    JsValue::from_str(&format!("[{code}] {}", message.as_ref()))
}

fn arrival_err_to_js(err: &ArrivalError) -> JsValue {
    err_js(err.code(), err.message())
}

// ---------------------------------------------------------------------------
// JSON wire descriptors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostCapabilitySpecJson {
    name: String,
    #[serde(default)]
    preludes: Vec<String>,
    #[serde(default)]
    macro_preludes: Vec<String>,
    #[serde(default)]
    host_fns: Vec<HostFnSpecJson>,
    #[serde(default)]
    doors: Vec<DoorSpecJson>,
    #[serde(default)]
    keywords: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HostFnSpecJson {
    host_fn_id: u32,
    name: String,
    #[serde(default)]
    min_arity: u16,
    #[serde(default)]
    max_arity: Option<u16>,
    #[serde(default)]
    is_rosetta: bool,
    #[serde(default)]
    out_of_time: bool,
    #[serde(default)]
    prelude_only: bool,
    #[serde(default)]
    manifest: Option<SymbolContractManifest>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DoorSpecJson {
    name: String,
    category: DoorCategory,
    reason: String,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    needs_config: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ValueExtensionSpecJson {
    name: String,
    base_type: BaseType,
    #[serde(default)]
    propagation: ExtensionPropagationJson,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ExtensionPropagationJson {
    #[default]
    DropOnDerive,
    ProbabilisticBool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExecOptionsJson {
    #[serde(default, alias = "step_budget")]
    step_budget: Option<u64>,
    #[serde(default, alias = "host_call_budget")]
    host_call_budget: Option<u64>,
    #[serde(default)]
    max_steps: Option<u64>,
    #[serde(default)]
    slice_steps: Option<u64>,
    #[serde(default)]
    prov_armed: bool,
    #[serde(default)]
    emit_meta: bool,
    #[serde(default)]
    strict: bool,
    #[serde(default)]
    per_form_results: bool,
    #[serde(default)]
    region_id: Option<String>,
    #[serde(default)]
    record_sigma: Option<bool>,
    #[serde(default)]
    template_hash: Option<String>,
    #[serde(default)]
    region_epoch: Option<String>,
    #[serde(default)]
    boxed_results: bool,
    #[serde(default)]
    include_prov: bool,
    #[serde(default)]
    ephemeral_scope: bool,
    #[serde(default)]
    site_prefix: Option<String>,
    #[serde(default)]
    arg_stamps: Option<Vec<Vec<u32>>>,
    #[serde(default)]
    branch_track: Option<Vec<i32>>,
    #[serde(default)]
    started_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReplayOptionsJson {
    #[serde(default)]
    boxed_results: bool,
    #[serde(default)]
    include_prov: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HermeticApplyOptionsJson {
    #[serde(default)]
    boxed_results: bool,
    #[serde(default)]
    include_prov: bool,
    #[serde(default)]
    prelude: String,
    #[serde(default)]
    ingress_stamps: Option<BTreeMap<String, Vec<u32>>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WasmErrorJson {
    code: String,
    message: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    span: Option<[u32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    symbol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    got: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    op: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    offending_value: Option<JsonValue>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    stack: Vec<String>,
}

impl WasmErrorJson {
    fn from_arrival(err: &ArrivalError) -> Self {
        Self::from_arrival_with_stack(err, Vec::new())
    }

    fn from_arrival_with_stack(err: &ArrivalError, stack: Vec<String>) -> Self {
        let kind = match err {
            ArrivalError::Syntax { .. } => "syntax",
            ArrivalError::NumericOverflow { .. } => "numericOverflow",
            ArrivalError::TypeError { .. } => "typeError",
            ArrivalError::UnboundVariable { .. } => "unboundVariable",
            ArrivalError::RedefinitionError { .. } => "redefinitionError",
            ArrivalError::ContractPurityError { .. } => "contractPurityError",
            ArrivalError::RegionEscapeError { .. } => "regionEscapeError",
            ArrivalError::RegionIncompleteError { .. } => "regionIncompleteError",
            ArrivalError::RunDisposedError { .. } => "runDisposedError",
            ArrivalError::ProhibitedDynamics { .. } => "prohibitedDynamics",
            ArrivalError::BudgetExceeded { .. } => "budgetExceeded",
            ArrivalError::Aborted { .. } => "aborted",
            ArrivalError::SchemeRaise { .. } => "schemeRaise",
            ArrivalError::Door { .. } => "door",
        };
        let (expected, got) = match err {
            ArrivalError::TypeError { expected, got, .. } => {
                (Some(expected.clone()), Some(got.clone()))
            }
            _ => (None, None),
        };
        let op = match err {
            ArrivalError::NumericOverflow { op, .. } => Some(op.clone()),
            _ => None,
        };
        Self {
            code: err.code().to_string(),
            message: err.message().to_string(),
            kind: kind.to_string(),
            span: err.span(),
            hint: err.hint().map(str::to_string),
            symbol: err.symbol().map(str::to_string),
            expected,
            got,
            op,
            offending_value: None,
            stack,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReadFieldHandleJson {
    realm_id: u16,
    handle_id: u32,
    origin_id: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    is_plain_dict: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HostScheduleTripleJson {
    left: Vec<i32>,
    right: Vec<i32>,
    verdict: i32,
}

fn convert_host_schedules(
    schedules: Vec<Vec<HostScheduleTriple>>,
) -> Vec<Vec<HostScheduleTripleJson>> {
    schedules
        .into_iter()
        .map(|batch| {
            batch
                .into_iter()
                .map(|t| HostScheduleTripleJson {
                    left: t.left,
                    right: t.right,
                    verdict: t.verdict,
                })
                .collect()
        })
        .collect()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ParallelMapBranchJson {
    run_id: u32,
    outcome: StepOutcomeJson,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum StepOutcomeJson {
    #[serde(rename_all = "camelCase")]
    Done {
        values: Vec<JsonValue>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        host_schedules: Vec<Vec<HostScheduleTripleJson>>,
    },
    #[serde(rename_all = "camelCase")]
    YieldHostCall {
        run_id: u32,
        host_fn_id: u32,
        args: Vec<JsonValue>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        arg_attested: Vec<bool>,
        region_id: u32,
        is_rosetta: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        site: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        root_site: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        branch_track: Vec<i32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        host_schedules: Vec<Vec<HostScheduleTripleJson>>,
    },
    #[serde(rename_all = "camelCase")]
    YieldHostProcCall {
        run_id: u32,
        realm_id: u16,
        handle_id: u32,
        args: Vec<JsonValue>,
    },
    #[serde(rename_all = "camelCase")]
    YieldReadField {
        run_id: u32,
        handle: ReadFieldHandleJson,
        key: String,
    },
    #[serde(rename_all = "camelCase")]
    YieldReadFieldsBatch {
        run_id: u32,
        handle: ReadFieldHandleJson,
        keys: Option<Vec<String>>,
    },
    #[serde(rename_all = "camelCase")]
    YieldReadMultiFieldsBatch {
        run_id: u32,
        handles: Vec<ReadFieldHandleJson>,
        keys: Option<Vec<String>>,
    },
    #[serde(rename_all = "camelCase")]
    YieldParallelMap {
        run_id: u32,
        branches: Vec<ParallelMapBranchJson>,
    },
    #[serde(rename_all = "camelCase")]
    YieldTimeSlice {
        run_id: u32,
    },
    Error {
        error: WasmErrorJson,
    },
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReplayOutcomeJson {
    values: Vec<JsonValue>,
    ext_degraded: bool,
    degraded_extensions: Vec<arrival_provenance::DegradedExtension>,
    replayed_count: usize,
    live_count: usize,
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum ResumeOutcomeJson {
    #[serde(rename_all = "camelCase")]
    Done {
        values: Vec<JsonValue>,
        replayed_count: usize,
        live_count: usize,
        ext_degraded: bool,
        degraded_extensions: Vec<arrival_provenance::DegradedExtension>,
    },
    #[serde(rename_all = "camelCase")]
    YieldLiveHostCall {
        host_fn_id: u32,
        op: String,
        args: Vec<JsonValue>,
    },
    Error {
        error: WasmErrorJson,
    },
}

#[derive(Debug, Clone)]
struct PendingRecordingCall {
    op: String,
    coordinate: OrdinalPath,
    args_hash: String,
}

#[derive(Debug, Clone)]
struct RecordingCursor {
    region_id: RegionId,
    next_ordinal: i32,
    template_hash: TemplateHash,
    region_epoch: RegionEpoch,
    pending: Option<PendingRecordingCall>,
}

impl RecordingCursor {
    fn new(region_id: String, template_hash: Option<String>, region_epoch: Option<String>) -> Self {
        Self {
            region_id: RegionId::new(region_id),
            next_ordinal: 0,
            template_hash: TemplateHash::new(template_hash.unwrap_or_else(|| "live".to_string())),
            region_epoch: RegionEpoch::new(region_epoch.unwrap_or_else(|| "ep-1".to_string())),
            pending: None,
        }
    }

    fn next_coordinate(&mut self) -> Result<OrdinalPath, ArrivalError> {
        let ord = self.next_ordinal;
        self.next_ordinal = ord
            .checked_add(1)
            .ok_or_else(|| ArrivalError::budget_exceeded("recording ordinal counter overflow"))?;
        Ok(OrdinalPath::root().append(ord))
    }
}

// ---------------------------------------------------------------------------
// Generational table for exported `__schemeCallable` handles (GC roots)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct CallableExportSlot {
    generation: u32,
    value: Option<ValueId>,
}

/// Generational `(export_id, gen)` root table pinning exported `__schemeCallable`
/// handles across GC cycles until JS explicitly calls `release_callable_export`.
#[derive(Debug, Default, Clone)]
struct CallableExportTable {
    slots: Vec<CallableExportSlot>,
    free_ids: Vec<u32>,
    live_count: usize,
}

impl CallableExportTable {
    fn export(&mut self, value: ValueId) -> (u32, u32) {
        if let Some(id) = self.free_ids.pop() {
            let slot = &mut self.slots[id as usize];
            slot.value = Some(value);
            self.live_count += 1;
            return (id, slot.generation);
        }
        let id = u32::try_from(self.slots.len()).expect("CallableExportTable overflow");
        self.slots.push(CallableExportSlot {
            generation: 1,
            value: Some(value),
        });
        self.live_count += 1;
        (id, 1)
    }

    fn release(&mut self, export_id: u32, generation: u32) -> bool {
        let Some(slot) = self.slots.get_mut(export_id as usize) else {
            return false;
        };
        if slot.generation != generation || slot.value.is_none() {
            return false;
        }
        slot.value = None;
        slot.generation = slot.generation.wrapping_add(1).max(1);
        self.free_ids.push(export_id);
        self.live_count = self.live_count.saturating_sub(1);
        true
    }

    #[cfg(test)]
    fn get(&self, export_id: u32, generation: u32) -> Option<ValueId> {
        let slot = self.slots.get(export_id as usize)?;
        if slot.generation == generation {
            slot.value
        } else {
            None
        }
    }

    fn live_values(&self) -> impl Iterator<Item = ValueId> + '_ {
        self.slots.iter().filter_map(|s| s.value)
    }

    fn live_count(&self) -> usize {
        self.live_count
    }

    fn clear(&mut self) {
        self.slots.clear();
        self.free_ids.clear();
        self.live_count = 0;
    }
}

/// Default Epoch 1 allocation count between automatic quantum-boundary GC sweeps.
const DEFAULT_GC_ALLOC_THRESHOLD: u64 = 32_768;

/// Diagnostic snapshot returned by `gcCollect()` and `gcStats()`.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct GcStatsJson {
    cycles: u64,
    total_allocations: u64,
    slot_count: usize,
    delta_slot_count: usize,
    live_delta_slots: usize,
    free_slots: usize,
    reclaimed_slots_last: usize,
    reclaimed_frames_last: usize,
    frame_count: usize,
    free_frames: usize,
    delta_strings: usize,
    delta_string_bytes: usize,
    delta_value_pool: usize,
    delta_byte_pool: usize,
    delta_dict_entries: usize,
    delta_lambdas: usize,
    origin_read_cache: usize,
    callable_exports: usize,
    sigma_evicted_count: u64,
}

// ---------------------------------------------------------------------------
// Value <-> JSON conversion (preserving HostHandles, exact ints, extensions)
// ---------------------------------------------------------------------------

fn host_handle_to_json(handle: HostHandle, kind: &str) -> JsonValue {
    serde_json::json!({
        "__hostHandle": {
            "realmId": handle.realm_id,
            "handleId": handle.handle_id,
            "originId": handle.origin_id,
            "kind": kind,
        }
    })
}

fn value_to_wire_json(arena: &ValueArena, exts: &ExtensionRegistry, id: ValueId) -> JsonValue {
    value_to_wire_json_opts(arena, exts, id, false, None)
}

fn value_to_wire_json_opts(
    arena: &ValueArena,
    exts: &ExtensionRegistry,
    id: ValueId,
    void_sentinel: bool,
    callable_exports: Option<&mut CallableExportTable>,
) -> JsonValue {
    let mut active = HashSet::new();
    let mut exports = callable_exports;
    value_to_wire_json_with_ext(
        arena,
        exts,
        id,
        &mut active,
        void_sentinel,
        false,
        &mut exports,
    )
}

fn value_to_wire_json_keywords(
    arena: &ValueArena,
    exts: &ExtensionRegistry,
    id: ValueId,
    callable_exports: Option<&mut CallableExportTable>,
) -> JsonValue {
    let mut active = HashSet::new();
    let mut exports = callable_exports;
    value_to_wire_json_with_ext(arena, exts, id, &mut active, false, true, &mut exports)
}

fn value_to_wire_json_with_ext(
    arena: &ValueArena,
    exts: &ExtensionRegistry,
    id: ValueId,
    active: &mut HashSet<OriginId>,
    void_sentinel: bool,
    preserve_keywords: bool,
    callable_exports: &mut Option<&mut CallableExportTable>,
) -> JsonValue {
    let base = value_to_wire_json_inner(
        arena,
        exts,
        id,
        active,
        void_sentinel,
        preserve_keywords,
        callable_exports,
    );
    if let Some(entry) = arena.extension_of(id) {
        let type_name = exts
            .get(entry.tag)
            .map(|e| e.name.clone())
            .unwrap_or_default();
        let payload = match &entry.payload {
            ExtPayload::Json(v) => v.clone(),
            ExtPayload::HostHandle(h) => host_handle_to_json(*h, "opaque"),
        };
        serde_json::json!({
            "value": base,
            "ext": {
                "tag": entry.tag.0,
                "typeName": type_name,
                "payload": payload,
            }
        })
    } else {
        base
    }
}

fn value_to_wire_json_inner(
    arena: &ValueArena,
    exts: &ExtensionRegistry,
    id: ValueId,
    active: &mut HashSet<OriginId>,
    void_sentinel: bool,
    preserve_keywords: bool,
    callable_exports: &mut Option<&mut CallableExportTable>,
) -> JsonValue {
    let slot = arena.slot(id);
    match slot.payload {
        ValuePayload::Nil => JsonValue::Array(Vec::new()),
        ValuePayload::Void => {
            if void_sentinel {
                serde_json::json!({ "__void": true })
            } else {
                JsonValue::Null
            }
        }
        ValuePayload::Eof => JsonValue::Null,
        ValuePayload::Bool(b) => JsonValue::Bool(b),
        ValuePayload::Exact(e) => {
            if e.denom() == 1 {
                JsonValue::Number(e.num().into())
            } else {
                let f = (e.num() as f64) / (e.denom() as f64);
                serde_json::Number::from_f64(f)
                    .map(JsonValue::Number)
                    .unwrap_or(JsonValue::Null)
            }
        }
        ValuePayload::Inexact(i) => {
            if i.0.is_nan() {
                serde_json::json!({ "__float": "NaN" })
            } else if i.0.is_infinite() {
                serde_json::json!({ "__float": if i.0.is_sign_negative() { "-Infinity" } else { "Infinity" } })
            } else {
                serde_json::Number::from_f64(i.0)
                    .map(JsonValue::Number)
                    .unwrap_or(JsonValue::Null)
            }
        }
        ValuePayload::Char(c) => JsonValue::String(c.to_string()),
        ValuePayload::Symbol(s) => JsonValue::String(arena.symbol_name(s).to_owned()),
        ValuePayload::Keyword(s) => {
            let name = arena.symbol_name(s);
            if preserve_keywords {
                serde_json::json!({ "__kw": name })
            } else {
                JsonValue::String(format!(":{name}"))
            }
        }
        ValuePayload::String(_) => JsonValue::String(arena.as_string(id).unwrap_or_default().to_owned()),
        ValuePayload::Bytevector { .. } => {
            let bytes = arena.as_bytevector(id).unwrap_or(&[]);
            serde_json::json!({
                "__bv": bytes.iter().map(|&b| JsonValue::from(u64::from(b))).collect::<Vec<_>>()
            })
        }
        ValuePayload::Pair { .. } => {
            if !active.insert(slot.origin) {
                return serde_json::json!({ "__cycle": true });
            }
            let (items, tail) = arena.split_list(id);
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(value_to_wire_json_with_ext(
                    arena,
                    exts,
                    item,
                    active,
                    void_sentinel,
                    preserve_keywords,
                    callable_exports,
                ));
            }
            if !matches!(arena.slot(tail).payload, ValuePayload::Nil) {
                let tail_json = value_to_wire_json_with_ext(
                    arena,
                    exts,
                    tail,
                    active,
                    void_sentinel,
                    preserve_keywords,
                    callable_exports,
                );
                active.remove(&slot.origin);
                if preserve_keywords {
                    return serde_json::json!({ "__improperPair": { "items": out, "tail": tail_json } });
                }
                out.push(tail_json);
                return JsonValue::Array(out);
            }
            active.remove(&slot.origin);
            JsonValue::Array(out)
        }
        ValuePayload::Vector { .. } => {
            if !active.insert(slot.origin) {
                return serde_json::json!({ "__cycle": true });
            }
            let elems = arena.as_vector(id).unwrap_or(&[]);
            let mut out = Vec::with_capacity(elems.len());
            for &el in elems {
                out.push(value_to_wire_json_with_ext(
                    arena,
                    exts,
                    el,
                    active,
                    void_sentinel,
                    preserve_keywords,
                    callable_exports,
                ));
            }
            active.remove(&slot.origin);
            JsonValue::Array(out)
        }
        ValuePayload::Dict { .. } => {
            if !active.insert(slot.origin) {
                return serde_json::json!({ "__cycle": true });
            }
            let entries = arena.as_dict(id).unwrap_or(&[]);
            let mut has_proto_key = false;
            let mut pairs: Vec<(String, JsonValue)> = Vec::with_capacity(entries.len());
            for &(k, v) in entries {
                let key = match arena.slot(k).payload {
                    ValuePayload::Keyword(s) | ValuePayload::Symbol(s) => {
                        arena.symbol_name(s).to_owned()
                    }
                    ValuePayload::String(_) => arena.as_string(k).unwrap_or_default().to_owned(),
                    _ => arena.format_datum(k),
                };
                if key == "__proto__" {
                    has_proto_key = true;
                }
                pairs.push((
                    key,
                    value_to_wire_json_with_ext(
                        arena,
                        exts,
                        v,
                        active,
                        void_sentinel,
                        preserve_keywords,
                        callable_exports,
                    ),
                ));
            }
            active.remove(&slot.origin);
            // `serde_wasm_bindgen` routes object key `"__proto__"` through the JS prototype
            // setter and silently drops it; encode dicts containing `"__proto__"` as entry
            // pairs so `session.ts` restores it via `Object.defineProperty`.
            if has_proto_key {
                let encoded: Vec<JsonValue> = pairs
                    .into_iter()
                    .map(|(k, v)| JsonValue::Array(vec![JsonValue::String(k), v]))
                    .collect();
                serde_json::json!({ "__protoEntries": encoded })
            } else {
                let mut map = JsonMap::with_capacity(pairs.len());
                for (k, v) in pairs {
                    map.insert(k, v);
                }
                JsonValue::Object(map)
            }
        }
        ValuePayload::HostObject(h) => host_handle_to_json(h, "object"),
        ValuePayload::HostArray(h) => host_handle_to_json(h, "array"),
        ValuePayload::OpaqueHandle(h) => host_handle_to_json(h, "opaque"),
        ValuePayload::HostProc(h) => host_handle_to_json(h, "proc"),
        ValuePayload::Lambda(_) => {
            let (name, min_arity, max_arity) = arena
                .as_lambda(id)
                .map(|l| {
                    let n = l.name.map(|s| arena.symbol_name(s).to_owned());
                    let min = l.params.len();
                    let max = if l.rest_param.is_some() { None } else { Some(min) };
                    (n, min, max)
                })
                .unwrap_or((None, 0, None));
            let mut inner = serde_json::json!({
                "handleId": id.0,
                "kind": "lambda",
                "minArity": min_arity,
            });
            if let Some(m) = max_arity {
                inner["maxArity"] = JsonValue::from(m);
            }
            if let Some(n) = name {
                inner["name"] = JsonValue::String(n);
            }
            if let Some(table) = callable_exports.as_deref_mut() {
                let (export_id, export_gen) = table.export(id);
                inner["exportId"] = JsonValue::from(export_id);
                inner["exportGen"] = JsonValue::from(export_gen);
            }
            serde_json::json!({ "__schemeCallable": inner })
        }
        ValuePayload::NativeProc(_) => {
            let (name, min_arity, max_arity) = arena
                .as_native_proc(id)
                .map(|p| {
                    (
                        Some(arena.symbol_name(p.name).to_owned()),
                        usize::from(p.min_arity),
                        p.max_arity.map(usize::from),
                    )
                })
                .unwrap_or((None, 0, None));
            let mut inner = serde_json::json!({
                "handleId": id.0,
                "kind": "native",
                "minArity": min_arity,
            });
            if let Some(m) = max_arity {
                inner["maxArity"] = JsonValue::from(m);
            }
            if let Some(n) = name {
                inner["name"] = JsonValue::String(n);
            }
            if let Some(table) = callable_exports.as_deref_mut() {
                let (export_id, export_gen) = table.export(id);
                inner["exportId"] = JsonValue::from(export_id);
                inner["exportGen"] = JsonValue::from(export_gen);
            }
            serde_json::json!({ "__schemeCallable": inner })
        }
        ValuePayload::KernelKeyword(_) => {
            serde_json::json!({
                "__opaque": slot.kind().as_str(),
                "repr": arena.format_datum(id),
            })
        }
    }
}

fn wrap_boxed_ext(
    base: JsonValue,
    ext: Option<ExtEntry>,
    exts: &ExtensionRegistry,
) -> JsonValue {
    let Some(entry) = ext else {
        return base;
    };
    let type_name = exts
        .get(entry.tag)
        .map(|e| e.name.clone())
        .unwrap_or_default();
    let meta = match &entry.payload {
        ExtPayload::Json(v) => v.clone(),
        ExtPayload::HostHandle(h) => host_handle_to_json(*h, "opaque"),
    };
    serde_json::json!({
        "__ext": {
            "typeName": type_name,
            "meta": meta,
            "base": base,
        }
    })
}

fn r7rs_error_dict_parts(
    arena: &ValueArena,
    entries: &[(ValueId, ValueId)],
) -> Option<(String, ValueId)> {
    if entries.len() != 3 {
        return None;
    }
    let mut is_error = false;
    let mut message: Option<String> = None;
    let mut irritants: Option<ValueId> = None;
    for &(k, v) in entries {
        let ValuePayload::Keyword(sym) = arena.slot(k).payload else {
            return None;
        };
        match arena.symbol_name(sym) {
            "error" => {
                if matches!(arena.slot(v).payload, ValuePayload::Bool(true)) {
                    is_error = true;
                } else {
                    return None;
                }
            }
            "message" => {
                if matches!(arena.slot(v).payload, ValuePayload::String(_)) {
                    message = Some(arena.as_string(v).unwrap_or_default().to_owned());
                } else {
                    return None;
                }
            }
            "irritants" => {
                if matches!(
                    arena.slot(v).payload,
                    ValuePayload::Nil | ValuePayload::Pair { .. } | ValuePayload::Vector { .. }
                ) {
                    irritants = Some(v);
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if is_error {
        Some((message?, irritants?))
    } else {
        None
    }
}

/// Non-`Copy` obligation token ensuring every branch of `value_to_boxed_wire_json_opts`
/// either attaches provenance to the emitted JSON node or hands it to a `Finish*` frame.
#[must_use = "boxed provenance must be attached to the emitted JSON node or forwarded to a Finish frame"]
struct BoxedProv(Option<Vec<u32>>);

impl BoxedProv {
    fn into_inner(self) -> Option<Vec<u32>> {
        self.0
    }
}

enum BoxedFrame {
    Enter(ValueId),
    FinishPair {
        origin: OriginId,
        cycle_id: u32,
        ext: Option<ExtEntry>,
        span: Option<[u32; 2]>,
        prov: BoxedProv,
        attested: bool,
        site_id: Option<String>,
    },
    FinishVector {
        origin: OriginId,
        cycle_id: u32,
        len: usize,
        borrowed: bool,
        eval_elements: bool,
        ext: Option<ExtEntry>,
        span: Option<[u32; 2]>,
        prov: BoxedProv,
        attested: bool,
        site_id: Option<String>,
    },
    FinishDict {
        origin: OriginId,
        cycle_id: u32,
        len: usize,
        dict_literal: bool,
        ext: Option<ExtEntry>,
        span: Option<[u32; 2]>,
        prov: BoxedProv,
        attested: bool,
        site_id: Option<String>,
    },
    FinishError {
        origin: OriginId,
        cycle_id: u32,
        message: String,
        ext: Option<ExtEntry>,
        span: Option<[u32; 2]>,
        prov: BoxedProv,
        attested: bool,
    },
}

fn is_attestation_refused(arena: &ValueArena, id: ValueId) -> bool {
    let slot = arena.slot(id);
    if matches!(
        slot.payload,
        ValuePayload::Nil
            | ValuePayload::Void
            | ValuePayload::Eof
            | ValuePayload::Symbol(_)
            | ValuePayload::Keyword(_)
            | ValuePayload::KernelKeyword(_)
    ) {
        return true;
    }
    slot.origin == arena.slot(ValueArena::TRUE_ID).origin
        || slot.origin == arena.slot(ValueArena::FALSE_ID).origin
}

fn mark_attested_deep(arena: &ValueArena, root: ValueId, attested: &mut HashSet<OriginId>) {
    let mut seen: HashSet<OriginId> = HashSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let slot = arena.slot(id);
        if !seen.insert(slot.origin) {
            continue;
        }
        if !is_attestation_refused(arena, id) {
            attested.insert(slot.origin);
        }
        match slot.payload {
            ValuePayload::Pair { car, cdr } => {
                stack.push(cdr);
                stack.push(car);
            }
            ValuePayload::Vector { .. } => {
                if let Some(elems) = arena.as_vector(id) {
                    for &el in elems {
                        stack.push(el);
                    }
                }
            }
            ValuePayload::Dict { .. } => {
                if let Some(entries) = arena.as_dict(id) {
                    for &(_, val) in entries {
                        stack.push(val);
                    }
                }
            }
            _ => {}
        }
    }
}

fn is_value_attested(
    arena: &ValueArena,
    id: ValueId,
    attested_origins: Option<&HashSet<OriginId>>,
) -> bool {
    let Some(set) = attested_origins else {
        return false;
    };
    if set.is_empty() || is_attestation_refused(arena, id) {
        return false;
    }
    set.contains(&arena.slot(id).origin)
}

fn extract_site_id(
    arena: &ValueArena,
    id: ValueId,
    site_prefix_ranges: &[(u32, u32, String)],
) -> Option<String> {
    if site_prefix_ranges.is_empty() {
        return None;
    }
    let sid = arena.site_id(id)?;
    let raw = id.0;
    site_prefix_ranges
        .iter()
        .rev()
        .find(|(start, end, _)| raw >= *start && raw < *end)
        .map(|(_, _, prefix)| format!("{prefix}{sid}"))
}

fn extract_boxed_prov(arena: &ValueArena, id: ValueId, include_prov: bool) -> BoxedProv {
    if !include_prov {
        return BoxedProv(None);
    }
    let prov_id = arena.prov(id);
    if arena.prov.is_empty(prov_id) {
        BoxedProv(None)
    } else {
        BoxedProv(Some(arena.prov.members(prov_id)))
    }
}

fn attach_boxed_meta(
    mut val: JsonValue,
    span: Option<[u32; 2]>,
    prov: BoxedProv,
    attested: bool,
    site_id: Option<String>,
) -> JsonValue {
    if let Some(map) = val.as_object_mut() {
        if let Some(sp) = span {
            map.insert("span".to_string(), serde_json::json!([sp[0], sp[1]]));
        }
        if let Some(p) = prov.into_inner() {
            map.insert("prov".to_string(), serde_json::json!(p));
        }
        if attested {
            map.insert("attested".to_string(), JsonValue::Bool(true));
        }
        if let Some(sid) = site_id {
            map.insert("siteId".to_string(), JsonValue::String(sid));
        }
    }
    val
}

#[cfg(test)]
fn value_to_boxed_wire_json(
    arena: &ValueArena,
    exts: &ExtensionRegistry,
    root: ValueId,
) -> JsonValue {
    value_to_boxed_wire_json_opts(arena, exts, root, false, false, &[], None, None)
}

#[allow(clippy::too_many_arguments)]
fn value_to_boxed_wire_json_opts(
    arena: &ValueArena,
    exts: &ExtensionRegistry,
    root: ValueId,
    include_spans: bool,
    include_prov: bool,
    site_prefix_ranges: &[(u32, u32, String)],
    attested_origins: Option<&HashSet<OriginId>>,
    mut callable_exports: Option<&mut CallableExportTable>,
) -> JsonValue {
    let mut active: FastIntMap<OriginId, u32> = HashMap::with_hasher(FastIntBuildHasher);
    let mut used_refs: HashSet<u32> = HashSet::new();
    let mut next_cycle_id: u32 = 1;
    let mut stack: Vec<BoxedFrame> = vec![BoxedFrame::Enter(root)];
    let mut out: Vec<JsonValue> = Vec::new();

    while let Some(frame) = stack.pop() {
        match frame {
            BoxedFrame::Enter(id) => {
                let slot = arena.slot(id);
                let ext = arena.extension_of(id);
                let span = if include_spans { arena.span(id) } else { None };
                let prov = extract_boxed_prov(arena, id, include_prov);
                let attested = is_value_attested(arena, id, attested_origins);
                let leaf: Option<(JsonValue, Option<[u32; 2]>, BoxedProv, bool)> = match slot.payload {
                    ValuePayload::Nil => {
                        Some((serde_json::json!({ "__sv": "nil" }), None, prov, false))
                    }
                    ValuePayload::Void => {
                        Some((serde_json::json!({ "__sv": "void" }), None, prov, false))
                    }
                    ValuePayload::Eof => {
                        Some((serde_json::json!({ "__sv": "eof" }), None, prov, false))
                    }
                    ValuePayload::Bool(b) => {
                        Some((serde_json::json!({ "__sv": "bool", "v": b }), None, prov, attested))
                    }
                    ValuePayload::Exact(e) => Some((
                        serde_json::json!({ "__sv": "exact", "n": e.num(), "d": e.denom() }),
                        span,
                        prov,
                        attested,
                    )),
                    ValuePayload::Inexact(i) => {
                        let v = if i.0.is_nan() {
                            JsonValue::String("NaN".to_string())
                        } else if i.0.is_infinite() {
                            JsonValue::String(
                                if i.0.is_sign_negative() {
                                    "-Infinity"
                                } else {
                                    "Infinity"
                                }
                                .to_string(),
                            )
                        } else if i.0 == 0.0 && i.0.is_sign_negative() {
                            JsonValue::String("-0".to_string())
                        } else {
                            serde_json::Number::from_f64(i.0)
                                .map(JsonValue::Number)
                                .unwrap_or(JsonValue::Null)
                        };
                        Some((
                            serde_json::json!({ "__sv": "inexact", "v": v }),
                            span,
                            prov,
                            attested,
                        ))
                    }
                    ValuePayload::Char(c) => Some((
                        serde_json::json!({ "__sv": "char", "v": u32::from(c) }),
                        span,
                        prov,
                        attested,
                    )),
                    ValuePayload::String(_) => {
                        let s = arena.as_string(id).unwrap_or_default();
                        Some((
                            serde_json::json!({ "__sv": "string", "v": s }),
                            span,
                            prov,
                            attested,
                        ))
                    }
                    ValuePayload::Symbol(s) => {
                        let name = arena.symbol_name(s);
                        Some((
                            serde_json::json!({ "__sv": "symbol", "v": name }),
                            span,
                            prov,
                            false,
                        ))
                    }
                    ValuePayload::Keyword(s) => {
                        let name = arena.symbol_name(s);
                        Some((
                            serde_json::json!({ "__sv": "keyword", "v": name }),
                            span,
                            prov,
                            false,
                        ))
                    }
                    ValuePayload::Bytevector { .. } => {
                        let bytes = arena.as_bytevector(id).unwrap_or(&[]);
                        let vals: Vec<JsonValue> =
                            bytes.iter().map(|&b| JsonValue::from(u64::from(b))).collect();
                        Some((
                            serde_json::json!({ "__sv": "bytevector", "v": vals }),
                            span,
                            prov,
                            attested,
                        ))
                    }
                    ValuePayload::Pair { car, cdr } => {
                        if let Some(&ref_id) = active.get(&slot.origin) {
                            used_refs.insert(ref_id);
                            Some((
                                serde_json::json!({ "__sv": "cycleRef", "id": ref_id }),
                                None,
                                prov,
                                false,
                            ))
                        } else {
                            let cycle_id = next_cycle_id;
                            next_cycle_id += 1;
                            active.insert(slot.origin, cycle_id);
                            stack.push(BoxedFrame::FinishPair {
                                origin: slot.origin,
                                cycle_id,
                                ext: ext.cloned(),
                                span,
                                prov,
                                attested,
                                site_id: extract_site_id(arena, id, site_prefix_ranges),
                            });
                            stack.push(BoxedFrame::Enter(cdr));
                            stack.push(BoxedFrame::Enter(car));
                            None
                        }
                    }
                    ValuePayload::Vector { .. } => {
                        if let Some(&ref_id) = active.get(&slot.origin) {
                            used_refs.insert(ref_id);
                            Some((
                                serde_json::json!({ "__sv": "cycleRef", "id": ref_id }),
                                None,
                                prov,
                                false,
                            ))
                        } else {
                            let elems = arena.as_vector(id).unwrap_or(&[]);
                            let cycle_id = next_cycle_id;
                            next_cycle_id += 1;
                            active.insert(slot.origin, cycle_id);
                            let borrowed = (slot.flags & ValueFlags::BORROWED_JS_ARRAY) != 0;
                            let eval_elements = (slot.flags & ValueFlags::EVAL_ELEMENTS) != 0;
                            stack.push(BoxedFrame::FinishVector {
                                origin: slot.origin,
                                cycle_id,
                                len: elems.len(),
                                borrowed,
                                eval_elements,
                                ext: ext.cloned(),
                                span,
                                prov,
                                attested,
                                site_id: extract_site_id(arena, id, site_prefix_ranges),
                            });
                            for &el in elems.iter().rev() {
                                stack.push(BoxedFrame::Enter(el));
                            }
                            None
                        }
                    }
                    ValuePayload::Dict { .. } => {
                        if let Some(&ref_id) = active.get(&slot.origin) {
                            used_refs.insert(ref_id);
                            Some((
                                serde_json::json!({ "__sv": "cycleRef", "id": ref_id }),
                                None,
                                prov,
                                false,
                            ))
                        } else {
                            let entries = arena.as_dict(id).unwrap_or(&[]);
                            let cycle_id = next_cycle_id;
                            next_cycle_id += 1;
                            active.insert(slot.origin, cycle_id);
                            if let Some((message, irritants)) = r7rs_error_dict_parts(arena, entries)
                            {
                                stack.push(BoxedFrame::FinishError {
                                    origin: slot.origin,
                                    cycle_id,
                                    message,
                                    ext: ext.cloned(),
                                    span,
                                    prov,
                                    attested,
                                });
                                stack.push(BoxedFrame::Enter(irritants));
                            } else {
                                let dict_literal = (slot.flags & ValueFlags::DICT_LITERAL) != 0;
                                stack.push(BoxedFrame::FinishDict {
                                    origin: slot.origin,
                                    cycle_id,
                                    len: entries.len(),
                                    dict_literal,
                                    ext: ext.cloned(),
                                    span,
                                    prov,
                                    attested,
                                    site_id: extract_site_id(arena, id, site_prefix_ranges),
                                });
                                for &(k, v) in entries.iter().rev() {
                                    stack.push(BoxedFrame::Enter(v));
                                    stack.push(BoxedFrame::Enter(k));
                                }
                            }
                            None
                        }
                    }
                    ValuePayload::HostObject(h) => {
                        Some((host_handle_to_json(h, "object"), None, prov, attested))
                    }
                    ValuePayload::HostArray(h) => {
                        Some((host_handle_to_json(h, "array"), None, prov, attested))
                    }
                    ValuePayload::OpaqueHandle(h) => {
                        Some((host_handle_to_json(h, "opaque"), None, prov, attested))
                    }
                    ValuePayload::HostProc(h) => {
                        Some((host_handle_to_json(h, "proc"), None, prov, attested))
                    }
                    ValuePayload::Lambda(_) => {
                        let (name, min_arity, max_arity) = arena
                            .as_lambda(id)
                            .map(|l| {
                                let n = l.name.map(|s| arena.symbol_name(s));
                                let min = l.params.len();
                                let max = if l.rest_param.is_some() { None } else { Some(min) };
                                (n, min, max)
                            })
                            .unwrap_or((None, 0, None));
                        let mut inner = serde_json::json!({
                            "handleId": id.0,
                            "kind": "lambda",
                            "minArity": min_arity,
                        });
                        if let Some(m) = max_arity {
                            inner["maxArity"] = JsonValue::from(m);
                        }
                        if let Some(n) = name {
                            inner["name"] = JsonValue::String(n.to_owned());
                        }
                        if let Some(table) = callable_exports.as_deref_mut() {
                            let (export_id, export_gen) = table.export(id);
                            inner["exportId"] = JsonValue::from(export_id);
                            inner["exportGen"] = JsonValue::from(export_gen);
                        }
                        Some((
                            serde_json::json!({ "__schemeCallable": inner }),
                            None,
                            prov,
                            attested,
                        ))
                    }
                    ValuePayload::NativeProc(_) => {
                        let (name, min_arity, max_arity) = arena
                            .as_native_proc(id)
                            .map(|p| {
                                (
                                    Some(arena.symbol_name(p.name)),
                                    usize::from(p.min_arity),
                                    p.max_arity.map(usize::from),
                                )
                            })
                            .unwrap_or((None, 0, None));
                        let mut inner = serde_json::json!({
                            "handleId": id.0,
                            "kind": "native",
                            "minArity": min_arity,
                        });
                        if let Some(m) = max_arity {
                            inner["maxArity"] = JsonValue::from(m);
                        }
                        if let Some(n) = name {
                            inner["name"] = JsonValue::String(n.to_owned());
                        }
                        if let Some(table) = callable_exports.as_deref_mut() {
                            let (export_id, export_gen) = table.export(id);
                            inner["exportId"] = JsonValue::from(export_id);
                            inner["exportGen"] = JsonValue::from(export_gen);
                        }
                        Some((
                            serde_json::json!({ "__schemeCallable": inner }),
                            None,
                            prov,
                            attested,
                        ))
                    }
                    ValuePayload::KernelKeyword(s) => {
                        let label = arena.symbol_name(s);
                        Some((
                            serde_json::json!({
                                "__sv": "opaque",
                                "kind": slot.kind().as_str(),
                                "label": label,
                            }),
                            None,
                            prov,
                            false,
                        ))
                    }
                };
                if let Some((json, leaf_span, leaf_prov, leaf_attested)) = leaf {
                    out.push(wrap_boxed_ext(
                        attach_boxed_meta(json, leaf_span, leaf_prov, leaf_attested, None),
                        ext.cloned(),
                        exts,
                    ));
                }
            }
            BoxedFrame::FinishPair {
                origin,
                cycle_id,
                ext,
                span,
                prov,
                attested,
                site_id,
            } => {
                active.remove(&origin);
                let cdr = out.pop().unwrap_or(JsonValue::Null);
                let car = out.pop().unwrap_or(JsonValue::Null);
                let mut map = JsonMap::with_capacity(7);
                map.insert("__sv".to_string(), JsonValue::String("pair".to_string()));
                map.insert("car".to_string(), car);
                map.insert("cdr".to_string(), cdr);
                if used_refs.remove(&cycle_id) {
                    map.insert("refId".to_string(), JsonValue::from(u64::from(cycle_id)));
                }
                out.push(wrap_boxed_ext(
                    attach_boxed_meta(JsonValue::Object(map), span, prov, attested, site_id),
                    ext,
                    exts,
                ));
            }
            BoxedFrame::FinishVector {
                origin,
                cycle_id,
                len,
                borrowed,
                eval_elements,
                ext,
                span,
                prov,
                attested,
                site_id,
            } => {
                active.remove(&origin);
                let start = out.len().saturating_sub(len);
                let elems: Vec<JsonValue> = out.drain(start..).collect();
                let mut map = JsonMap::with_capacity(8);
                map.insert("__sv".to_string(), JsonValue::String("vector".to_string()));
                map.insert("v".to_string(), JsonValue::Array(elems));
                if borrowed {
                    map.insert("borrowed".to_string(), JsonValue::Bool(true));
                }
                if eval_elements {
                    map.insert("evalElements".to_string(), JsonValue::Bool(true));
                }
                if used_refs.remove(&cycle_id) {
                    map.insert("refId".to_string(), JsonValue::from(u64::from(cycle_id)));
                }
                out.push(wrap_boxed_ext(
                    attach_boxed_meta(JsonValue::Object(map), span, prov, attested, site_id),
                    ext,
                    exts,
                ));
            }
            BoxedFrame::FinishDict {
                origin,
                cycle_id,
                len,
                dict_literal,
                ext,
                span,
                prov,
                attested,
                site_id,
            } => {
                active.remove(&origin);
                let start = out.len().saturating_sub(len * 2);
                let flat: Vec<JsonValue> = out.drain(start..).collect();
                let mut entries = Vec::with_capacity(len);
                let mut iter = flat.into_iter();
                while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
                    entries.push(JsonValue::Array(vec![k, v]));
                }
                let mut map = JsonMap::with_capacity(7);
                map.insert("__sv".to_string(), JsonValue::String("dict".to_string()));
                map.insert("entries".to_string(), JsonValue::Array(entries));
                if dict_literal {
                    map.insert("dictLiteral".to_string(), JsonValue::Bool(true));
                }
                if used_refs.remove(&cycle_id) {
                    map.insert("refId".to_string(), JsonValue::from(u64::from(cycle_id)));
                }
                out.push(wrap_boxed_ext(
                    attach_boxed_meta(JsonValue::Object(map), span, prov, attested, site_id),
                    ext,
                    exts,
                ));
            }
            BoxedFrame::FinishError {
                origin,
                cycle_id,
                message,
                ext,
                span,
                prov,
                attested,
            } => {
                active.remove(&origin);
                let irritants = out
                    .pop()
                    .unwrap_or_else(|| serde_json::json!({ "__sv": "nil" }));
                let mut map = JsonMap::with_capacity(7);
                map.insert("__sv".to_string(), JsonValue::String("error".to_string()));
                map.insert("message".to_string(), JsonValue::String(message));
                map.insert("irritants".to_string(), irritants);
                if used_refs.remove(&cycle_id) {
                    map.insert("refId".to_string(), JsonValue::from(u64::from(cycle_id)));
                }
                out.push(wrap_boxed_ext(
                    attach_boxed_meta(JsonValue::Object(map), span, prov, attested, None),
                    ext,
                    exts,
                ));
            }
        }
    }

    out.pop().unwrap_or(JsonValue::Null)
}

fn try_parse_host_handle(value: &JsonValue) -> Option<(HostHandle, &str, bool)> {
    let obj = value.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    let inner = obj.get("__hostHandle")?.as_object()?;
    let realm_id = u16::try_from(inner.get("realmId")?.as_u64()?).ok()?;
    let handle_id = u32::try_from(inner.get("handleId")?.as_u64()?).ok()?;
    let origin_id = u32::try_from(inner.get("originId")?.as_u64()?).ok()?;
    let kind = inner
        .get("kind")
        .and_then(JsonValue::as_str)
        .unwrap_or("object");
    let is_plain_dict = inner
        .get("isPlainDict")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    Some((
        HostHandle {
            realm_id,
            handle_id,
            origin_id,
        },
        kind,
        is_plain_dict,
    ))
}

fn parse_ext_entry(exts: &ExtensionRegistry, ext_json: &JsonValue) -> Result<ExtEntry, ArrivalError> {
    let obj = ext_json.as_object().ok_or_else(|| {
        ArrivalError::door_with_code("E-INVALID-EXT", "extension descriptor must be an object")
    })?;

    let tag = if let Some(name) = obj
        .get("typeName")
        .or_else(|| obj.get("name"))
        .and_then(JsonValue::as_str)
    {
        let (t, _) = exts.get_by_name(name).ok_or_else(|| {
            ArrivalError::door_with_code(
                "E-UNKNOWN-EXTENSION",
                format!("unknown extension type '{name}'"),
            )
        })?;
        t
    } else if let Some(raw_tag) = obj.get("tag").and_then(JsonValue::as_u64) {
        let tag_u16 = u16::try_from(raw_tag).map_err(|_| {
            ArrivalError::door_with_code(
                "E-UNKNOWN-EXTENSION",
                format!("invalid extension tag {raw_tag}"),
            )
        })?;
        let t = ExtTag(tag_u16);
        if exts.get(t).is_none() {
            return Err(ArrivalError::door_with_code(
                "E-UNKNOWN-EXTENSION",
                format!("unknown extension tag {tag_u16}"),
            ));
        }
        t
    } else {
        return Err(ArrivalError::door_with_code(
            "E-INVALID-EXT",
            "extension descriptor must specify 'tag' or 'typeName'",
        ));
    };

    let raw_payload = obj.get("payload").cloned().unwrap_or(JsonValue::Null);
    let payload = if let Some((handle, _, _)) = try_parse_host_handle(&raw_payload) {
        ExtPayload::HostHandle(handle)
    } else {
        ExtPayload::Json(raw_payload)
    };

    Ok(ExtEntry { tag, payload })
}

fn try_parse_void_wire(value: &JsonValue) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    obj.len() == 1 && obj.get("__void").and_then(JsonValue::as_bool) == Some(true)
}

fn try_parse_list_wire(value: &JsonValue) -> Option<&[JsonValue]> {
    let obj = value.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    obj.get("__list")?.as_array().map(Vec::as_slice)
}

fn try_parse_bytevector_wire(value: &JsonValue) -> Option<Vec<u8>> {
    let obj = value.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    let arr = obj.get("__bv")?.as_array()?;
    let mut bytes = Vec::with_capacity(arr.len());
    for item in arr {
        let n = item.as_number()?;
        let byte = if let Some(u) = n.as_u64() {
            u8::try_from(u).ok()?
        } else if let Some(f) = n.as_f64() {
            if f.is_finite() && f.fract() == 0.0 && (0.0..=255.0).contains(&f) {
                f as u8
            } else {
                return None;
            }
        } else {
            return None;
        };
        bytes.push(byte);
    }
    Some(bytes)
}

fn try_parse_scheme_callable_ref(value: &JsonValue) -> Option<u32> {
    let obj = value.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    u32::try_from(obj.get("__schemeCallableRef")?.as_u64()?).ok()
}

fn validate_callable_id(arena: &ValueArena, handle_id: u32) -> Result<ValueId, ArrivalError> {
    if (handle_id as usize) >= arena.slot_count() {
        return Err(ArrivalError::door_with_code(
            "E-INVALID-CALLABLE",
            format!("scheme callable ref {handle_id} is out of bounds"),
        ));
    }
    let id = ValueId(handle_id);
    match arena.slot(id).payload {
        ValuePayload::Lambda(_) | ValuePayload::NativeProc(_) | ValuePayload::HostProc(_) => Ok(id),
        _ => Err(ArrivalError::type_error(
            "procedure",
            arena.kind(id).as_str(),
            format!(
                "scheme callable ref {handle_id} is not callable (got {})",
                arena.kind(id).as_str()
            ),
        )),
    }
}

fn try_parse_float_wire(value: &JsonValue) -> Option<f64> {
    let obj = value.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    match obj.get("__float")?.as_str()? {
        "NaN" => Some(f64::NAN),
        "Infinity" => Some(f64::INFINITY),
        "-Infinity" => Some(f64::NEG_INFINITY),
        "-0" => Some(-0.0),
        _ => None,
    }
}

#[cfg(test)]
fn js_json_to_value(
    arena: &mut ValueArena,
    value: &JsonValue,
    fresh_bool: bool,
) -> Result<ValueId, ArrivalError> {
    js_json_to_value_with_prov(arena, value, fresh_bool, arrival_core::EMPTY_PROVENANCE)
}

#[inline]
fn stamp_birth_prov(
    arena: &mut ValueArena,
    id: ValueId,
    initial_prov: arrival_core::ProvSetId,
) -> ValueId {
    if initial_prov == arrival_core::EMPTY_PROVENANCE {
        id
    } else {
        arena.merge_provenance(id, initial_prov)
    }
}

fn js_json_to_value_with_prov(
    arena: &mut ValueArena,
    value: &JsonValue,
    fresh_bool: bool,
    initial_prov: arrival_core::ProvSetId,
) -> Result<ValueId, ArrivalError> {
    if try_parse_void_wire(value) {
        return Ok(stamp_birth_prov(arena, arena.void(), initial_prov));
    }
    if let Some(f) = try_parse_float_wire(value) {
        let id = arena.alloc_inexact(AInexact(f));
        return Ok(stamp_birth_prov(arena, id, initial_prov));
    }
    if let Some(items) = try_parse_list_wire(value) {
        let mut elems = Vec::with_capacity(items.len());
        for item in items {
            elems.push(js_json_to_value_with_prov(arena, item, fresh_bool, initial_prov)?);
        }
        let mut cur = stamp_birth_prov(arena, ValueArena::NIL_ID, initial_prov);
        for &item in elems.iter().rev() {
            let pair = arena.cons(item, cur);
            cur = stamp_birth_prov(arena, pair, initial_prov);
        }
        return Ok(cur);
    }
    if let Some(bytes) = try_parse_bytevector_wire(value) {
        let id = arena.alloc_bytevector(&bytes);
        return Ok(stamp_birth_prov(arena, id, initial_prov));
    }
    if let Some(handle_id) = try_parse_scheme_callable_ref(value) {
        let id = validate_callable_id(arena, handle_id)?;
        return Ok(stamp_birth_prov(arena, id, initial_prov));
    }
    if let Some((handle, kind, is_plain_dict)) = try_parse_host_handle(value) {
        let id = match kind {
            "array" => arena.alloc_host_array(handle),
            "opaque" => arena.alloc_opaque_handle(handle),
            "proc" => arena.alloc_host_proc(handle),
            _ => {
                let obj_id = arena.alloc_host_object(handle);
                if is_plain_dict {
                    arena.add_flags(obj_id, arrival_eval::trampoline::HOST_PLAIN_DICT_FLAG);
                }
                obj_id
            }
        };
        return Ok(stamp_birth_prov(arena, id, initial_prov));
    }
    match value {
        JsonValue::Null => Ok(stamp_birth_prov(arena, arena.nil(), initial_prov)),
        JsonValue::Bool(b) => {
            let id = if fresh_bool {
                arena.alloc_bool_fresh(*b)
            } else {
                arena.bool_val(*b)
            };
            Ok(stamp_birth_prov(arena, id, initial_prov))
        }
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64()
                && (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&i)
            {
                if !fresh_bool {
                    return arena.alloc_exact_int_with_prov(i, initial_prov);
                }
                let exact = AExact::from_int(i)?;
                let id = arena.alloc_exact_fresh(exact);
                return Ok(stamp_birth_prov(arena, id, initial_prov));
            }
            if let Some(u) = n.as_u64()
                && let Ok(i) = i64::try_from(u)
                && i <= MAX_SAFE_INT
            {
                if !fresh_bool {
                    return arena.alloc_exact_int_with_prov(i, initial_prov);
                }
                let exact = AExact::from_int(i)?;
                let id = arena.alloc_exact_fresh(exact);
                return Ok(stamp_birth_prov(arena, id, initial_prov));
            }
            if let Some(f) = n.as_f64() {
                // `serde_wasm_bindgen` routes JS numbers through `visit_f64`; recover exact
                // integers while preserving `-0.0` and fractional floats as inexact.
                if f.is_finite()
                    && f.fract() == 0.0
                    && f >= (MIN_SAFE_INT as f64)
                    && f <= (MAX_SAFE_INT as f64)
                    && f.to_bits() != (-0.0_f64).to_bits()
                {
                    let i = f as i64;
                    if !fresh_bool {
                        return arena.alloc_exact_int_with_prov(i, initial_prov);
                    }
                    let exact = AExact::from_int(i)?;
                    let id = arena.alloc_exact_fresh(exact);
                    return Ok(stamp_birth_prov(arena, id, initial_prov));
                }
                let id = arena.alloc_inexact(AInexact(f));
                return Ok(stamp_birth_prov(arena, id, initial_prov));
            }
            let id = arena.alloc_inexact(AInexact(f64::NAN));
            Ok(stamp_birth_prov(arena, id, initial_prov))
        }
        JsonValue::String(s) => {
            let id = arena.alloc_string(s.as_str());
            Ok(stamp_birth_prov(arena, id, initial_prov))
        }
        JsonValue::Array(items) => {
            let mut elems = Vec::with_capacity(items.len());
            for item in items {
                elems.push(js_json_to_value_with_prov(
                    arena,
                    item,
                    fresh_bool,
                    initial_prov,
                )?);
            }
            let id = arena.alloc_vector(&elems, ValueFlags::BORROWED_JS_ARRAY);
            Ok(stamp_birth_prov(arena, id, initial_prov))
        }
        JsonValue::Object(map) => {
            let mut entries = Vec::with_capacity(map.len());
            for (k, v) in map {
                let key = arena.alloc_keyword(k);
                let val = js_json_to_value_with_prov(arena, v, fresh_bool, initial_prov)?;
                entries.push((key, val));
            }
            let id = arena.alloc_dict(&entries, ValueFlags::NONE);
            Ok(stamp_birth_prov(arena, id, initial_prov))
        }
    }
}

fn decode_resumed_value_with_prov(
    arena: &mut ValueArena,
    exts: &ExtensionRegistry,
    value_json: &JsonValue,
    explicit_ext: Option<&JsonValue>,
    force_fresh_bool: bool,
    initial_prov: arrival_core::ProvSetId,
) -> Result<(ValueId, Option<ExtEntry>), ArrivalError> {
    // Check `{ value, ext }` wrapper shape when no separate `ext_json` overrides it.
    let (inner_value, wrapped_ext) = if let Some(obj) = value_json.as_object()
        && obj.len() == 2
        && let (Some(inner), Some(ext_obj)) = (obj.get("value"), obj.get("ext"))
        && ext_obj.is_object()
    {
        (inner, Some(ext_obj))
    } else {
        (value_json, None)
    };

    let ext_spec = explicit_ext.or(wrapped_ext);
    let parsed_ext = match ext_spec {
        Some(spec) => Some(parse_ext_entry(exts, spec)?),
        None => None,
    };

    let needs_fresh = parsed_ext.is_some() || force_fresh_bool;
    let val_id = js_json_to_value_with_prov(arena, inner_value, needs_fresh, initial_prov)?;

    if let Some(entry) = &parsed_ext {
        if ValueArena::is_canonical_singleton(val_id) {
            return Err(ArrivalError::door_with_code(
                "E-EXT-SINGLETON",
                format!(
                    "cannot attach extension tag {} onto singleton value kind '{}'",
                    entry.tag.0,
                    arena.kind(val_id).as_str()
                ),
            ));
        }
        arena.attach_extension(val_id, entry.clone());
    }

    Ok((val_id, parsed_ext))
}

fn decode_resumed_value_owned_with_prov(
    arena: &mut ValueArena,
    exts: &ExtensionRegistry,
    mut value_json: JsonValue,
    explicit_ext: Option<&JsonValue>,
    force_fresh_bool: bool,
    initial_prov: arrival_core::ProvSetId,
) -> Result<(ValueId, JsonValue, Option<ExtEntry>), ArrivalError> {
    let is_wrapper = value_json.as_object().is_some_and(|obj| {
        obj.len() == 2
            && obj.contains_key("value")
            && obj.get("ext").is_some_and(JsonValue::is_object)
    });
    let (inner_value, wrapped_ext) = if is_wrapper {
        let map = value_json.as_object_mut().expect("checked object");
        let inner = map.remove("value").expect("checked value");
        let ext_obj = map.remove("ext").expect("checked ext");
        (inner, Some(ext_obj))
    } else {
        (value_json, None)
    };

    let ext_spec = explicit_ext.or(wrapped_ext.as_ref());
    let parsed_ext = match ext_spec {
        Some(spec) => Some(parse_ext_entry(exts, spec)?),
        None => None,
    };

    let needs_fresh = parsed_ext.is_some() || force_fresh_bool;
    let val_id = js_json_to_value_with_prov(arena, &inner_value, needs_fresh, initial_prov)?;

    if let Some(entry) = &parsed_ext {
        if ValueArena::is_canonical_singleton(val_id) {
            return Err(ArrivalError::door_with_code(
                "E-EXT-SINGLETON",
                format!(
                    "cannot attach extension tag {} onto singleton value kind '{}'",
                    entry.tag.0,
                    arena.kind(val_id).as_str()
                ),
            ));
        }
        arena.attach_extension(val_id, entry.clone());
    }

    Ok((val_id, inner_value, parsed_ext))
}

// ---------------------------------------------------------------------------
// Capability & extension builders
// ---------------------------------------------------------------------------

fn build_host_capabilities(specs: Vec<HostCapabilitySpecJson>) -> Vec<HostCapabilitySpec> {
    specs
        .into_iter()
        .map(|spec| {
            let mut builder = HostCapabilitySpec::define(spec.name);
            for kw in spec.keywords {
                builder = builder.keyword(kw);
            }
            for prelude in spec.preludes {
                builder = builder.prelude(prelude);
            }
            for hf in spec.host_fns {
                let manifest = hf
                    .manifest
                    .unwrap_or_else(|| SymbolContractManifest::source_fn(&hf.name, true));
                let fn_spec = HostFnSpec::new(
                    hf.host_fn_id,
                    hf.name,
                    hf.min_arity,
                    hf.max_arity,
                    hf.is_rosetta,
                    manifest,
                )
                .with_out_of_time(hf.out_of_time)
                .with_prelude_only(hf.prelude_only);
                builder = builder.host_fn(fn_spec);
            }
            for door in spec.doors {
                builder = builder.door(
                    door.name,
                    DoorMeta {
                        category: door.category,
                        reason: door.reason,
                        owner: door.owner,
                        needs_config: door.needs_config,
                    },
                );
            }
            builder.build()
        })
        .collect()
}

fn build_extension_registry(
    specs: Vec<ValueExtensionSpecJson>,
) -> Result<ExtensionRegistry, ArrivalError> {
    let mut reg = ExtensionRegistry::new();
    for spec in specs {
        let ext = match spec.propagation {
            ExtensionPropagationJson::DropOnDerive => {
                ValueExtension::drop_on_derive(spec.name, spec.base_type)
            }
            ExtensionPropagationJson::ProbabilisticBool => ValueExtension::algebraic(
                spec.name,
                spec.base_type,
                AlgebraicHooks {
                    unary: Some(Arc::new(|op, payload| {
                        if op != "not" {
                            return None;
                        }
                        let ExtPayload::Json(obj) = payload else {
                            return None;
                        };
                        let mut next = obj.as_object()?.clone();
                        if let Some(p) = next.get("p").and_then(JsonValue::as_f64) {
                            next.insert("p".to_string(), serde_json::json!(1.0 - p));
                        }
                        let prev_neg = next
                            .get("negated")
                            .and_then(JsonValue::as_bool)
                            .unwrap_or(false);
                        next.insert("negated".to_string(), serde_json::json!(!prev_neg));
                        Some(ExtPayload::Json(JsonValue::Object(next)))
                    })),
                    binary: Some(Arc::new(|op, lhs, rhs| {
                        let (ExtPayload::Json(lo), ExtPayload::Json(ro)) = (lhs, rhs) else {
                            return None;
                        };
                        let p1 = lo.get("p").and_then(JsonValue::as_f64)?;
                        let p2 = ro.get("p").and_then(JsonValue::as_f64)?;
                        let combined_p = match op {
                            "and" => p1 * p2,
                            "or" => p1 + p2 - p1 * p2,
                            _ => return None,
                        };
                        let mut next = lo.as_object()?.clone();
                        next.insert("p".to_string(), serde_json::json!(combined_p));
                        Some(ExtPayload::Json(JsonValue::Object(next)))
                    })),
                },
                SigmaCodec::json_passthrough(),
            ),
        };
        reg.register(ext)?;
    }
    Ok(reg)
}

fn ensure_macros_seeded(
    macros: &mut MacroEnv,
    macros_seeded: &mut bool,
    macro_roots: &mut Vec<ValueId>,
    has_overridable: bool,
    macro_preludes: &[String],
    arena: &mut ValueArena,
) -> Result<(), ArrivalError> {
    if *macros_seeded {
        return Ok(());
    }
    let mut prelude = base_macro_prelude();
    if has_overridable {
        prelude.push('\n');
        prelude.push_str(OVERRIDABLE_MACRO_PRELUDE);
    }
    arena.begin_alloc_log();
    let res = (|| -> Result<(), ArrivalError> {
        let prelude_forms = read_program(&prelude, arena)?;
        expand_program_with_env(&prelude_forms, arena, macros)?;
        for cap_macro in macro_preludes {
            let forms = read_program(cap_macro, arena)?;
            expand_program_with_env(&forms, arena, macros)?;
        }
        Ok(())
    })();
    let logged = arena.end_alloc_log();
    res?;
    macro_roots.extend(logged);
    *macros_seeded = true;
    Ok(())
}

/// Pre-initialized `BASE_ROSTER` snapshot cached per thread so fresh sessions fork an
/// `O(1)` read-through delta overlay instead of cloning the full Epoch 0 arena or
/// re-evaluating 24 stdlib preludes.
struct BaseTemplate {
    base_arena: Arc<ValueArena>,
    envs: EnvStore,
    chain: Arc<CompiledResolutionChain>,
    scope: SessionScope,
}

impl BaseTemplate {
    fn build() -> Result<Self, ArrivalError> {
        let mut slab = SessionSlab::new();
        let mut envs = EnvStore::new();
        let extensions = Arc::new(ExtensionRegistry::new());
        let compiled = assemble_base_vocabulary(&[], slab.arena_mut(), &mut envs, &extensions)?;
        envs.pin_epoch0_floor();
        let chain = Arc::new(compiled);
        let top_frame = arrival_eval::FrameId(envs.frame_count().saturating_sub(1) as u32);
        let scope = SessionScope::from_frame(Arc::clone(&chain), top_frame);
        Ok(Self {
            base_arena: Arc::new(slab.into_arena()),
            envs,
            chain,
            scope,
        })
    }

    fn clone_state(&self) -> (SessionSlab, EnvStore, Arc<CompiledResolutionChain>, SessionScope) {
        (
            SessionSlab::from_arena(ValueArena::fork_overlay(Arc::clone(&self.base_arena))),
            self.envs.clone(),
            Arc::clone(&self.chain),
            self.scope.clone(),
        )
    }
}

thread_local! {
    static BASE_TEMPLATE: RefCell<Option<BaseTemplate>> = const { RefCell::new(None) };
}

fn clone_base_template()
-> Result<(SessionSlab, EnvStore, Arc<CompiledResolutionChain>, SessionScope), ArrivalError> {
    BASE_TEMPLATE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if let Some(tpl) = slot.as_ref() {
            return Ok(tpl.clone_state());
        }
        let tpl = BaseTemplate::build()?;
        let cloned = tpl.clone_state();
        *slot = Some(tpl);
        Ok(cloned)
    })
}

fn assemble_session_state(
    host_caps: Vec<HostCapabilitySpec>,
    extensions: Arc<ExtensionRegistry>,
    overridable_params: Option<HashMap<String, JsonValue>>,
) -> Result<(SessionSlab, EnvStore, Arc<CompiledResolutionChain>, SessionScope), ArrivalError> {
    let (mut slab, mut envs, base_chain, base_scope) = clone_base_template()?;

    if host_caps.is_empty() && overridable_params.is_none() {
        return Ok((slab, envs, base_chain, base_scope));
    }

    let mut extra_roots: Vec<CapabilityNode> = host_caps
        .iter()
        .cloned()
        .map(CapabilityNode::host)
        .collect();
    if let Some(params) = &overridable_params {
        let overridable: Arc<RustCapability> =
            Arc::new(overridable_capability_with_params(params.clone()));
        extra_roots.push(CapabilityNode::Rust(overridable));
    }

    match Vocabulary::extend_from_base(
        &extra_roots,
        slab.arena_mut(),
        &mut envs,
        &base_chain,
        base_scope.current_frame(),
        Arc::clone(&extensions),
    )? {
        Some((compiled, top_frame)) => {
            envs.pin_epoch0_floor();
            let chain = Arc::new(compiled);
            let scope = SessionScope::from_frame(Arc::clone(&chain), top_frame);
            Ok((slab, envs, chain, scope))
        }
        None => {
            // Rare case: an extra capability overrides a symbol bound in BASE_ROSTER.
            // Fall back to full C3 assembly so base preludes see the exact override.
            let mut full_slab = SessionSlab::new();
            let mut full_envs = EnvStore::new();
            let chain = if let Some(params) = overridable_params {
                let mut roots: Vec<CapabilityNode> =
                    host_caps.into_iter().map(CapabilityNode::host).collect();
                let overridable: Arc<RustCapability> =
                    Arc::new(overridable_capability_with_params(params));
                roots.push(CapabilityNode::Rust(overridable));
                roots.extend(base_roster_nodes());
                let vocab =
                    Vocabulary::assemble(&roots, full_slab.arena_mut(), Arc::clone(&extensions))?;
                let compiled = vocab.chain().as_ref().clone();
                seed_env_frames(&mut full_envs, &compiled, full_slab.arena());
                Arc::new(compiled)
            } else {
                let compiled = assemble_base_vocabulary(
                    &host_caps,
                    full_slab.arena_mut(),
                    &mut full_envs,
                    &extensions,
                )?;
                Arc::new(compiled)
            };
            full_slab.arena_mut().pin_epoch0_watermark();
            full_envs.pin_epoch0_floor();
            let top_frame = arrival_eval::FrameId(full_envs.frame_count().saturating_sub(1) as u32);
            let scope = SessionScope::from_frame(Arc::clone(&chain), top_frame);
            Ok((full_slab, full_envs, chain, scope))
        }
    }
}

// ---------------------------------------------------------------------------
// Core session implementation (testable on both native and wasm32)
// ---------------------------------------------------------------------------

fn extract_wire_params(wire_expr: &str, ingress: &BTreeMap<String, JsonValue>) -> Vec<String> {
    let mut temp = ValueArena::new();
    if let Ok(forms) = read_program(wire_expr, &mut temp)
        && forms.len() == 1
        && let ValuePayload::Pair { car, cdr } = temp.slot(forms[0]).payload
        && let ValuePayload::Symbol(head) = temp.slot(car).payload
        && temp.symbol_name(head) == "lambda"
        && let ValuePayload::Pair { car: params_id, .. } = temp.slot(cdr).payload
    {
        let (items, tail) = temp.split_list(params_id);
        if matches!(temp.slot(tail).payload, ValuePayload::Nil) {
            let mut names = Vec::with_capacity(items.len());
            let mut all_syms = true;
            for item in items {
                if let ValuePayload::Symbol(sym) = temp.slot(item).payload {
                    names.push(temp.symbol_name(sym).to_owned());
                } else {
                    all_syms = false;
                    break;
                }
            }
            if all_syms {
                return names;
            }
        }
    }
    ingress.keys().cloned().collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EvalMode {
    Call,
    Turn { ephemeral: bool },
    SpillIntoParent,
    Prelude { commit_defines: bool },
    ParallelMapBranch,
}

struct ActiveEval {
    evaluator: Evaluator,
    max_steps: Option<u64>,
    slice_steps: Option<u64>,
    slice_steps_used: u64,
    per_form: bool,
    boxed_results: bool,
    include_prov: bool,
    recording: Option<RecordingCursor>,
    line_index: Option<LineIndex>,
    mode: EvalMode,
}

struct ActiveResume {
    eval: Evaluator,
    playback: PlaybackSession,
    pending_call: Option<PendingLiveCall>,
    boxed_results: bool,
    include_prov: bool,
}

struct EngineSessionCore {
    slab: SessionSlab,
    envs: EnvStore,
    extensions: Arc<ExtensionRegistry>,
    chain: Arc<CompiledResolutionChain>,
    scope: SessionScope,
    base_frame: arrival_eval::FrameId,
    macros: MacroEnv,
    macros_seeded: bool,
    macro_roots: Vec<ValueId>,
    macro_preludes: Vec<String>,
    prelude_seed_frame: Option<arrival_eval::FrameId>,
    prelude_eval_frame: Option<arrival_eval::FrameId>,
    prelude_committed_defines: Vec<(arrival_core::SymbolId, ValueId)>,
    site_prefix_ranges: Vec<(u32, u32, String)>,
    attested_origins: HashSet<OriginId>,
    callable_exports: CallableExportTable,
    eval_runs: HashMap<u32, ActiveEval>,
    eval_order: Vec<u32>,
    next_run_id: u32,
    last_run_id: Option<u32>,
    parallel_branch_results: HashMap<u32, ValueId>,
    active_resume: Option<ActiveResume>,
    wire_scratch: Option<WireScratchArena>,
    sigma: SigmaStore,
    gc_cycles: u64,
    last_gc_allocs: u64,
    gc_alloc_threshold: u64,
    last_reclaimed_slots: usize,
    last_reclaimed_frames: usize,
    has_overridable: bool,
    disposed: bool,
}

impl EngineSessionCore {
    fn new(
        host_caps_specs: Vec<HostCapabilitySpecJson>,
        ext_specs: Vec<ValueExtensionSpecJson>,
        overridable_params: Option<HashMap<String, JsonValue>>,
    ) -> Result<Self, ArrivalError> {
        let has_overridable = overridable_params.is_some();
        let macro_preludes: Vec<String> = host_caps_specs
            .iter()
            .flat_map(|spec| spec.macro_preludes.iter().cloned())
            .collect();
        let host_caps = build_host_capabilities(host_caps_specs);
        let extensions = Arc::new(build_extension_registry(ext_specs)?);
        let (slab, envs, chain, scope) =
            assemble_session_state(host_caps, Arc::clone(&extensions), overridable_params)?;
        let base_frame = scope.current_frame();
        Ok(Self {
            slab,
            envs,
            extensions,
            chain,
            scope,
            base_frame,
            macros: MacroEnv::new(),
            macros_seeded: false,
            macro_roots: Vec::new(),
            macro_preludes,
            prelude_seed_frame: None,
            prelude_eval_frame: None,
            prelude_committed_defines: Vec::new(),
            site_prefix_ranges: Vec::new(),
            attested_origins: HashSet::new(),
            callable_exports: CallableExportTable::default(),
            eval_runs: HashMap::new(),
            eval_order: Vec::new(),
            next_run_id: 1,
            last_run_id: None,
            parallel_branch_results: HashMap::new(),
            active_resume: None,
            wire_scratch: None,
            sigma: SigmaStore::new(),
            gc_cycles: 0,
            last_gc_allocs: 0,
            gc_alloc_threshold: DEFAULT_GC_ALLOC_THRESHOLD,
            last_reclaimed_slots: 0,
            last_reclaimed_frames: 0,
            has_overridable,
            disposed: false,
        })
    }

    fn ensure_alive(&self) -> Result<(), ArrivalError> {
        if self.disposed {
            return Err(ArrivalError::RunDisposedError {
                message: "WasmEngineSession has been disposed".to_string(),
                span: None,
                hint: Some("create a new WasmEngineSession to execute further turns".to_string()),
            });
        }
        Ok(())
    }

    fn alloc_run_id(&mut self) -> u32 {
        loop {
            let id = self.next_run_id;
            self.next_run_id = self.next_run_id.wrapping_add(1).max(1);
            if !self.eval_runs.contains_key(&id)
                && !self.parallel_branch_results.contains_key(&id)
            {
                return id;
            }
        }
    }

    fn take_live_state(&mut self) -> (ValueArena, EnvStore) {
        (
            std::mem::take(self.slab.arena_mut()),
            std::mem::take(&mut self.envs),
        )
    }

    fn restore_live_state(&mut self, arena: ValueArena, envs: EnvStore) {
        *self.slab.arena_mut() = arena;
        self.envs = envs;
    }

    fn resolve_run_id(&self, run_id: Option<u32>, caller: &str) -> Result<u32, ArrivalError> {
        run_id.or(self.last_run_id).ok_or_else(|| {
            ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                format!("{caller} called when evaluator is not suspended"),
            )
        })
    }

    fn take_run(&mut self, run_id: u32, caller: &str) -> Result<ActiveEval, ArrivalError> {
        let Some(mut active) = self.eval_runs.remove(&run_id) else {
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                format!("{caller} called with unknown or inactive run_id {run_id}"),
            ));
        };
        let (arena, envs) = self.take_live_state();
        active.evaluator.restore_arena_and_envs(arena, envs);
        Ok(active)
    }

    fn park_run(&mut self, run_id: u32, mut active: ActiveEval) {
        let (arena, envs) = active.evaluator.take_arena_and_envs();
        self.restore_live_state(arena, envs);
        self.eval_runs.insert(run_id, active);
        self.last_run_id = Some(run_id);
    }

    fn park_run_without_state(&mut self, run_id: u32, active: ActiveEval) {
        self.eval_runs.insert(run_id, active);
        self.last_run_id = Some(run_id);
    }

    fn remove_run_order(&mut self, run_id: u32) {
        if let Some(pos) = self.eval_order.iter().rposition(|&id| id == run_id) {
            self.eval_order.remove(pos);
        }
        if self.last_run_id == Some(run_id) {
            self.last_run_id = self.eval_order.last().copied();
        }
    }

    fn finish_run(&mut self, run_id: u32, active: ActiveEval) {
        let (arena, envs) = active.evaluator.into_arena_and_envs();
        self.restore_live_state(arena, envs);
        self.remove_run_order(run_id);
        self.maybe_auto_gc();
    }

    fn maybe_auto_gc(&mut self) {
        if self.gc_alloc_threshold == 0 {
            return;
        }
        let allocs = self.slab.arena().total_allocations();
        if allocs.saturating_sub(self.last_gc_allocs) >= self.gc_alloc_threshold {
            let _ = self.gc_collect();
        }
    }

    fn release_callable_export(&mut self, export_id: u32, generation: u32) -> bool {
        self.callable_exports.release(export_id, generation)
    }

    fn gc_stats(&self) -> GcStatsJson {
        let arena = self.slab.arena();
        GcStatsJson {
            cycles: self.gc_cycles,
            total_allocations: arena.total_allocations(),
            slot_count: arena.slot_count(),
            delta_slot_count: arena.delta_slot_count(),
            live_delta_slots: arena.live_delta_slot_count(),
            free_slots: arena.free_slot_count(),
            reclaimed_slots_last: self.last_reclaimed_slots,
            reclaimed_frames_last: self.last_reclaimed_frames,
            frame_count: self.envs.frame_count(),
            free_frames: self.envs.free_frame_count(),
            delta_strings: arena.delta_string_count(),
            delta_string_bytes: arena.delta_string_bytes(),
            delta_value_pool: arena.delta_value_pool_len(),
            delta_byte_pool: arena.delta_byte_pool_len(),
            delta_dict_entries: arena.delta_dict_entries_len(),
            delta_lambdas: arena.delta_lambda_count(),
            origin_read_cache: arena.origin_read_cache_len(),
            callable_exports: self.callable_exports.live_count(),
            sigma_evicted_count: self.sigma.evicted_count(),
        }
    }

    /// Run a non-moving mark-sweep GC cycle over Epoch 1 `ValueArena` slots, side pools,
    /// `EnvStore` frames, `origin_read_cache`, and `attested_origins`.
    ///
    /// Preserves 100% of Epoch 0 data and NEVER relocates live `ValueId`s or `FrameId`s.
    fn gc_collect(&mut self) -> Result<GcStatsJson, ArrivalError> {
        self.ensure_alive()?;

        let arena = self.slab.arena();
        let envs = &self.envs;
        let base_slots = arena.base_slot_count();
        let slot_floor = arena.gc_floor_slots();
        let delta_len = arena.delta_slot_count();
        let frame_floor = envs.gc_floor();
        let frame_len = envs.frame_count();

        let mut live_local_slots = vec![false; delta_len];
        for slot in live_local_slots.iter_mut().take(slot_floor.min(delta_len)) {
            *slot = true;
        }
        let mut live_frames = vec![false; frame_len];
        for frame in live_frames.iter_mut().take(frame_floor.min(frame_len)) {
            *frame = true;
        }
        let mut live_origins: FastIntMap<OriginId, ()> = HashMap::with_hasher(FastIntBuildHasher);
        let mut val_worklist: Vec<ValueId> = Vec::new();
        let mut frame_worklist: Vec<arrival_eval::FrameId> = Vec::new();

        macro_rules! mark_val {
            ($id:expr) => {{
                let vid: ValueId = $id;
                if vid.0 >= base_slots {
                    let local = (vid.0 - base_slots) as usize;
                    if local < delta_len && !live_local_slots[local] {
                        live_local_slots[local] = true;
                        live_origins.insert(arena.origin(vid), ());
                        val_worklist.push(vid);
                    }
                }
            }};
        }

        macro_rules! mark_frame {
            ($fid:expr) => {{
                let fid: arrival_eval::FrameId = $fid;
                let idx = fid.0 as usize;
                if idx < frame_len && !live_frames[idx] {
                    live_frames[idx] = true;
                    frame_worklist.push(fid);
                }
            }};
        }

        // Root 1: All active/parked evaluators in `self.eval_runs`.
        for active in self.eval_runs.values() {
            active.evaluator.visit_gc_roots(
                |v| mark_val!(v),
                |f| mark_frame!(f),
            );
        }

        // Root 2: Session scope, base frame, prelude frames, and committed defines.
        mark_frame!(self.scope.current_frame());
        mark_frame!(self.base_frame);
        if let Some(f) = self.prelude_seed_frame {
            mark_frame!(f);
        }
        if let Some(f) = self.prelude_eval_frame {
            mark_frame!(f);
        }
        for &(_, v) in &self.prelude_committed_defines {
            mark_val!(v);
        }
        for &v in self.chain.bindings().values() {
            mark_val!(v);
        }

        // Root 3: MacroEnv transformer ASTs & minted env nodes.
        for &v in &self.macro_roots {
            mark_val!(v);
        }

        // Root 4: Parked parallel map branch results.
        for &v in self.parallel_branch_results.values() {
            mark_val!(v);
        }

        // Root 5: Exported `__schemeCallable` handles.
        for v in self.callable_exports.live_values() {
            mark_val!(v);
        }

        // Transitive mark closure + ephemeral `origin_read_cache` fixpoint.
        let origin_floor = arena.epoch0_origin_floor();
        loop {
            while let Some(vid) = val_worklist.pop() {
                arena.trace_value_children(
                    vid,
                    |child| mark_val!(child),
                    |env_id| mark_frame!(arrival_eval::FrameId(env_id)),
                );
            }
            while let Some(fid) = frame_worklist.pop() {
                envs.trace_frame(
                    fid,
                    |parent| mark_frame!(parent),
                    |val| mark_val!(val),
                );
            }
            if !val_worklist.is_empty() {
                continue;
            }
            let mut promoted = false;
            for (origin, cached_val) in arena.origin_read_cache_iter() {
                if origin.0 < origin_floor || live_origins.contains_key(&origin) {
                    let before = val_worklist.len();
                    mark_val!(cached_val);
                    if val_worklist.len() > before {
                        promoted = true;
                    }
                }
            }
            if !promoted {
                break;
            }
        }

        // Sweep arena (non-moving slot freelist + full Epoch 1 side-pool compaction)
        // and EnvStore frames, plus ephemeral `attested_origins`.
        let arena_stats = self
            .slab
            .arena_mut()
            .epoch1_gc_sweep(&live_local_slots, &live_origins);
        let reclaimed_frames = self.envs.gc_sweep(&live_frames);
        let origin_floor = self.slab.arena().epoch0_origin_floor();
        self.attested_origins
            .retain(|origin| origin.0 < origin_floor || live_origins.contains_key(origin));
        for active in self.eval_runs.values_mut() {
            active.evaluator.clear_bytecode_cache();
        }

        self.gc_cycles = self.gc_cycles.saturating_add(1);
        self.last_gc_allocs = self.slab.arena().total_allocations();
        self.last_reclaimed_slots = arena_stats.reclaimed_slots;
        self.last_reclaimed_frames = reclaimed_frames;

        Ok(self.gc_stats())
    }

    fn start_exec(
        &mut self,
        source: &str,
        opts: ExecOptionsJson,
    ) -> Result<StepOutcomeJson, ArrivalError> {
        self.start_exec_impl(source, opts, false)
    }

    fn start_exec_in_frame(
        &mut self,
        source: &str,
        opts: ExecOptionsJson,
    ) -> Result<StepOutcomeJson, ArrivalError> {
        self.start_exec_impl(source, opts, true)
    }

    fn start_exec_prelude(
        &mut self,
        source: &str,
        prelude_bindings: HashMap<String, u32>,
        commit_defines: bool,
        opts: ExecOptionsJson,
    ) -> Result<StepOutcomeJson, ArrivalError> {
        self.ensure_alive()?;
        let (arena, envs) = self.take_live_state();
        let mut eval = Evaluator::with_state(
            arena,
            envs,
            Arc::clone(&self.chain),
            Arc::clone(&self.extensions),
            opts.prov_armed,
        )
        .with_emit_meta(opts.emit_meta || opts.prov_armed)
        .with_strict(opts.strict)
        .with_per_form_results(opts.per_form_results);
        if let Some(budget) = opts.step_budget {
            eval.set_step_budget(Some(budget));
        }
        if let Some(host_budget) = opts.host_call_budget {
            eval.set_host_call_budget(Some(host_budget));
        }

        if let Err(err) = ensure_macros_seeded(
            &mut self.macros,
            &mut self.macros_seeded,
            &mut self.macro_roots,
            self.has_overridable,
            &self.macro_preludes,
            eval.arena_mut(),
        ) {
            let (a, e) = eval.into_arena_and_envs();
            self.restore_live_state(a, e);
            return Err(err);
        }

        let seed_frame = if let Some(existing) = self.prelude_seed_frame {
            existing
        } else {
            let sf = eval.envs_mut().alloc_frame(Some(self.scope.current_frame()));
            for (name, host_fn_id) in prelude_bindings {
                if self.chain.host_fn(host_fn_id).is_none() {
                    let (a, e) = eval.into_arena_and_envs();
                    self.restore_live_state(a, e);
                    return Err(ArrivalError::door_with_code(
                        "E-UNKNOWN-HOST-FN",
                        format!("unknown preludeOnly hostFnId {host_fn_id} for '{name}'"),
                    ));
                }
                let sym = eval.arena_mut().intern_symbol(&name);
                let proc_val = eval.arena_mut().alloc_host_proc(HostHandle {
                    realm_id: 0,
                    handle_id: host_fn_id,
                    origin_id: host_fn_id,
                });
                let _ = eval.envs_mut().bind_once_raw(sf, sym, proc_val);
            }
            eval.envs_mut().seal(sf);
            self.prelude_seed_frame = Some(sf);
            sf
        };

        let read_opts = ReadOptions {
            strict: opts.strict,
            ..Default::default()
        };
        let user_ast_start = eval.arena().slot_count() as u32;
        eval.arena_mut().set_default_alloc_flags(ValueFlags::USER_AST);
        eval.arena_mut().begin_alloc_log();
        let raw_forms = match read_program_with_options(source, eval.arena_mut(), &read_opts) {
            Ok(f) => f,
            Err(err) => {
                eval.arena_mut().set_default_alloc_flags(ValueFlags::NONE);
                let _ = eval.arena_mut().end_alloc_log();
                let (a, e) = eval.into_arena_and_envs();
                self.restore_live_state(a, e);
                return Ok(StepOutcomeJson::Error {
                    error: WasmErrorJson::from_arrival(&err),
                });
            }
        };
        let mut turn_macros = self.macros.clone();
        let expanded = match expand_program_with_env(&raw_forms, eval.arena_mut(), &mut turn_macros)
        {
            Ok(ex) => ex,
            Err(err) => {
                eval.arena_mut().set_default_alloc_flags(ValueFlags::NONE);
                let _ = eval.arena_mut().end_alloc_log();
                let (a, e) = eval.into_arena_and_envs();
                self.restore_live_state(a, e);
                return Ok(StepOutcomeJson::Error {
                    error: WasmErrorJson::from_arrival(&err),
                });
            }
        };
        eval.arena_mut().set_default_alloc_flags(ValueFlags::NONE);
        let logged_ast = eval.arena_mut().end_alloc_log();
        if expanded.macro_count > 0 {
            self.macro_roots.extend(logged_ast);
        }
        let user_ast_end = eval.arena().slot_count() as u32;
        eval.set_user_ast_range(Some((user_ast_start, user_ast_end)));
        if let Some(prefix) = opts.site_prefix {
            self.site_prefix_ranges
                .push((user_ast_start, user_ast_end, prefix));
        }
        self.macros = turn_macros;

        let parent_frame = self.prelude_eval_frame.unwrap_or(seed_frame);
        let turn_frame = eval.envs_mut().alloc_frame(Some(parent_frame));
        eval.eval_forms_in_frame(&expanded.forms, turn_frame);
        let run_id = self.alloc_run_id();
        self.eval_order.push(run_id);
        let active = ActiveEval {
            evaluator: eval,
            max_steps: opts.max_steps,
            slice_steps: opts.slice_steps.filter(|&s| s > 0),
            slice_steps_used: 0,
            per_form: opts.per_form_results,
            boxed_results: opts.boxed_results,
            include_prov: opts.include_prov,
            recording: None,
            line_index: (opts.prov_armed || opts.emit_meta).then(|| LineIndex::new(source)),
            mode: EvalMode::Prelude { commit_defines },
        };
        self.drive_active_eval(run_id, active)
    }

    fn commit_preludes(&mut self) -> Result<(), ArrivalError> {
        self.ensure_alive()?;
        if !self.prelude_committed_defines.is_empty() {
            let mut deduped: Vec<(arrival_core::SymbolId, ValueId)> = Vec::new();
            let mut seen_idx: HashMap<arrival_core::SymbolId, usize> = HashMap::new();
            for (sym, val) in self.prelude_committed_defines.drain(..) {
                if let Some(&idx) = seen_idx.get(&sym) {
                    deduped[idx].1 = val;
                } else {
                    seen_idx.insert(sym, deduped.len());
                    deduped.push((sym, val));
                }
            }
            let defines_frame = self.envs.alloc_frame(Some(self.scope.current_frame()));
            for (sym, val) in deduped {
                let _ = self.envs.bind_once_raw(defines_frame, sym, val);
            }
            self.envs.seal(defines_frame);
            self.scope = SessionScope::from_frame(Arc::clone(&self.chain), defines_frame);
            self.base_frame = defines_frame;
        }
        self.prelude_seed_frame = None;
        self.prelude_eval_frame = None;
        Ok(())
    }

    fn start_exec_impl(
        &mut self,
        source: &str,
        opts: ExecOptionsJson,
        in_frame: bool,
    ) -> Result<StepOutcomeJson, ArrivalError> {
        self.ensure_alive()?;

        let parent_turn_id = if in_frame {
            self.eval_order.iter().rev().copied().find(|id| {
                self.eval_runs.get(id).is_some_and(|a| {
                    matches!(
                        a.mode,
                        EvalMode::Turn { .. }
                            | EvalMode::SpillIntoParent
                            | EvalMode::Prelude { .. }
                    )
                })
            })
        } else {
            None
        };
        let parent_turn_frame = parent_turn_id
            .and_then(|id| self.eval_runs.get(&id))
            .map(|a| a.evaluator.current_turn_frame());

        let (arena, envs) = self.take_live_state();
        let mut eval = Evaluator::with_state(
            arena,
            envs,
            Arc::clone(&self.chain),
            Arc::clone(&self.extensions),
            opts.prov_armed,
        )
        .with_emit_meta(opts.emit_meta || opts.prov_armed)
        .with_strict(opts.strict)
        .with_per_form_results(opts.per_form_results);
        if let Some(budget) = opts.step_budget {
            eval.set_step_budget(Some(budget));
        }
        if let Some(host_budget) = opts.host_call_budget {
            eval.set_host_call_budget(Some(host_budget));
        }

        if let Err(err) = ensure_macros_seeded(
            &mut self.macros,
            &mut self.macros_seeded,
            &mut self.macro_roots,
            self.has_overridable,
            &self.macro_preludes,
            eval.arena_mut(),
        ) {
            let (a, e) = eval.into_arena_and_envs();
            self.restore_live_state(a, e);
            return Err(err);
        }

        let read_opts = ReadOptions {
            strict: opts.strict,
            ..Default::default()
        };
        let user_ast_start = eval.arena().slot_count() as u32;
        eval.arena_mut().set_default_alloc_flags(ValueFlags::USER_AST);
        if in_frame {
            eval.arena_mut().begin_alloc_log();
        }
        let raw_forms = match read_program_with_options(source, eval.arena_mut(), &read_opts) {
            Ok(f) => f,
            Err(err) => {
                eval.arena_mut().set_default_alloc_flags(ValueFlags::NONE);
                if in_frame {
                    let _ = eval.arena_mut().end_alloc_log();
                }
                let (a, e) = eval.into_arena_and_envs();
                self.restore_live_state(a, e);
                return Ok(StepOutcomeJson::Error {
                    error: WasmErrorJson::from_arrival(&err),
                });
            }
        };
        let mut turn_macros = self.macros.clone();
        let expanded = match expand_program_with_env(&raw_forms, eval.arena_mut(), &mut turn_macros)
        {
            Ok(ex) => ex,
            Err(err) => {
                eval.arena_mut().set_default_alloc_flags(ValueFlags::NONE);
                if in_frame {
                    let _ = eval.arena_mut().end_alloc_log();
                }
                let (a, e) = eval.into_arena_and_envs();
                self.restore_live_state(a, e);
                return Ok(StepOutcomeJson::Error {
                    error: WasmErrorJson::from_arrival(&err),
                });
            }
        };
        eval.arena_mut().set_default_alloc_flags(ValueFlags::NONE);
        if in_frame {
            let logged_ast = eval.arena_mut().end_alloc_log();
            if expanded.macro_count > 0 {
                self.macro_roots.extend(logged_ast);
            }
        }
        let user_ast_end = eval.arena().slot_count() as u32;
        eval.set_user_ast_range(Some((user_ast_start, user_ast_end)));
        if let Some(prefix) = opts.site_prefix {
            self.site_prefix_ranges
                .push((user_ast_start, user_ast_end, prefix));
        }

        if in_frame {
            self.macros = turn_macros;
        }

        let should_record = opts.record_sigma.unwrap_or(opts.region_id.is_some());
        let mut recording = if should_record {
            opts.region_id
                .map(|rid| RecordingCursor::new(rid, opts.template_hash, opts.region_epoch))
        } else {
            None
        };
        if let (Some(rec), Some(started_ms)) = (recording.as_mut(), opts.started_at_ms) {
            if let Ok(coord) = rec.next_coordinate() {
                let record = MintRecord {
                    id: RecordId::new(
                        rec.template_hash.clone(),
                        coord.clone(),
                        rec.region_epoch.clone(),
                    ),
                    coordinate: coord,
                    op: "clock/started-at-ms".to_string(),
                    site_id: None,
                    args_hash: "0".to_string(),
                    payload: serde_json::json!(started_ms),
                    ext: None,
                    raised: false,
                    tier: EvidenceTier::Full,
                    stamp_ids: Vec::new(),
                };
                self.sigma
                    .append(&rec.region_id, ProvenanceRecord::Mint(record));
            }
        }

        let mode = if let Some(target_frame) = parent_turn_frame {
            eval.eval_forms_in_frame(&expanded.forms, target_frame);
            EvalMode::SpillIntoParent
        } else if opts.ephemeral_scope {
            let ephemeral_scope = SessionScope::from_frame(Arc::clone(&self.chain), self.base_frame);
            eval.start_turn(&ephemeral_scope, &expanded.forms);
            EvalMode::Turn { ephemeral: true }
        } else {
            eval.start_turn(&self.scope, &expanded.forms);
            EvalMode::Turn { ephemeral: false }
        };
        let run_id = self.alloc_run_id();
        self.eval_order.push(run_id);
        let active = ActiveEval {
            evaluator: eval,
            max_steps: opts.max_steps,
            slice_steps: opts.slice_steps.filter(|&s| s > 0),
            slice_steps_used: 0,
            per_form: opts.per_form_results,
            boxed_results: opts.boxed_results,
            include_prov: opts.include_prov,
            recording,
            line_index: (opts.prov_armed || opts.emit_meta).then(|| LineIndex::new(source)),
            mode,
        };
        self.drive_active_eval(run_id, active)
    }

    fn start_call_callable(
        &mut self,
        handle_id: u32,
        args_json: &JsonValue,
        opts: ExecOptionsJson,
    ) -> Result<StepOutcomeJson, ArrivalError> {
        self.ensure_alive()?;

        let raw_args = match args_json {
            JsonValue::Array(items) => items.as_slice(),
            JsonValue::Null => &[],
            _ => {
                return Err(ArrivalError::type_error(
                    "array",
                    "non-array",
                    "startCallCallable args must be a JSON array",
                ));
            }
        };

        let inherited_branch_track = opts.branch_track.clone().or_else(|| {
            self.last_run_id
                .and_then(|id| self.eval_runs.get(&id))
                .map(|a| a.evaluator.current_branch_track())
                .filter(|t| !t.is_empty())
        });

        let (mut arena, envs) = self.take_live_state();
        let proc_id = match validate_callable_id(&arena, handle_id) {
            Ok(id) => id,
            Err(err) => {
                self.restore_live_state(arena, envs);
                return Err(err);
            }
        };

        let mut any_arg_stamps = false;
        let mut arg_ids = Vec::with_capacity(raw_args.len());
        for (idx, raw_arg) in raw_args.iter().enumerate() {
            let initial_prov = if let Some(stamps_list) = &opts.arg_stamps
                && let Some(pts) = stamps_list.get(idx)
                && !pts.is_empty()
            {
                any_arg_stamps = true;
                arena.prov.from_members(pts.iter().copied())
            } else {
                arrival_core::EMPTY_PROVENANCE
            };
            match decode_resumed_value_with_prov(
                &mut arena,
                &self.extensions,
                raw_arg,
                None,
                false,
                initial_prov,
            ) {
                Ok((id, _)) => arg_ids.push(id),
                Err(err) => {
                    self.restore_live_state(arena, envs);
                    return Err(err);
                }
            }
        }

        let prov_armed = opts.prov_armed || opts.include_prov || any_arg_stamps;
        let mut eval = Evaluator::with_state(
            arena,
            envs,
            Arc::clone(&self.chain),
            Arc::clone(&self.extensions),
            prov_armed,
        )
        .with_emit_meta(opts.emit_meta || prov_armed || inherited_branch_track.is_some())
        .with_strict(opts.strict)
        .with_per_form_results(false);
        if let Some(bt) = inherited_branch_track {
            eval.set_base_branch_track(bt);
        }
        if let Some(budget) = opts.step_budget {
            eval.set_step_budget(Some(budget));
        }
        if let Some(host_budget) = opts.host_call_budget {
            eval.set_host_call_budget(Some(host_budget));
        }

        eval.start_apply(proc_id, arg_ids);
        let run_id = self.alloc_run_id();
        self.eval_order.push(run_id);
        let active = ActiveEval {
            evaluator: eval,
            max_steps: opts.max_steps,
            slice_steps: opts.slice_steps.filter(|&s| s > 0),
            slice_steps_used: 0,
            per_form: false,
            boxed_results: opts.boxed_results,
            include_prov: opts.include_prov || any_arg_stamps,
            recording: None,
            line_index: None,
            mode: EvalMode::Call,
        };
        self.drive_active_eval(run_id, active)
    }

    #[cfg(test)]
    fn resume_with_value(
        &mut self,
        value_json: &JsonValue,
        ext_json: Option<&JsonValue>,
        provenance_point: Option<u32>,
        run_id: Option<u32>,
    ) -> Result<StepOutcomeJson, ArrivalError> {
        self.resume_with_value_attested(
            value_json.clone(),
            ext_json,
            provenance_point,
            run_id,
            false,
        )
    }

    fn resume_with_value_attested(
        &mut self,
        value_json: JsonValue,
        ext_json: Option<&JsonValue>,
        provenance_point: Option<u32>,
        run_id: Option<u32>,
        attested: bool,
    ) -> Result<StepOutcomeJson, ArrivalError> {
        self.ensure_alive()?;
        let run_id = self.resolve_run_id(run_id, "resume_with_value")?;
        let mut active = self.take_run(run_id, "resume_with_value")?;

        let inherited_attested = active
            .evaluator
            .pending_read_field_origin()
            .is_some_and(|origin| self.attested_origins.contains(&origin));
        let should_attest = attested || provenance_point.is_some() || inherited_attested;
        let initial_prov = match provenance_point {
            Some(pt) => active.evaluator.arena_mut().prov.mint(pt),
            None => arrival_core::EMPTY_PROVENANCE,
        };

        // O1: multi-handle batch field read resume (`{ "__batchMultiFields": [ [[k, encodedVal], ...] | { [k]: encodedVal }, ... ] }`).
        if active.evaluator.is_awaiting_multi_batch_fields()
            && let Some(multi_arr) = value_json
                .as_object()
                .filter(|obj| obj.len() == 1)
                .and_then(|obj| obj.get("__batchMultiFields"))
                .and_then(|v| v.as_array())
        {
            let origins: Vec<OriginId> = active
                .evaluator
                .pending_read_multi_field_origins()
                .unwrap_or(&[])
                .to_vec();
            if multi_arr.len() == origins.len() {
                let mut parsed_all: Option<Vec<Vec<(&str, &JsonValue)>>> =
                    Some(Vec::with_capacity(multi_arr.len()));
                for item in multi_arr {
                    let pairs: Option<Vec<(&str, &JsonValue)>> =
                        if let Some(arr) = item.as_array() {
                            let mut out = Vec::with_capacity(arr.len());
                            let mut ok = true;
                            for entry in arr {
                                if let Some(pair) = entry.as_array()
                                    && pair.len() == 2
                                    && let Some(k) = pair[0].as_str()
                                {
                                    out.push((k, &pair[1]));
                                } else {
                                    ok = false;
                                    break;
                                }
                            }
                            if ok { Some(out) } else { None }
                        } else if let Some(obj) = item.as_object() {
                            Some(obj.iter().map(|(k, v)| (k.as_str(), v)).collect())
                        } else {
                            None
                        };
                    if let (Some(all), Some(p)) = (parsed_all.as_mut(), pairs) {
                        all.push(p);
                    } else {
                        parsed_all = None;
                        break;
                    }
                }
                if let Some(all_pairs) = parsed_all {
                    let mut batches = Vec::with_capacity(all_pairs.len());
                    for (idx, pairs) in all_pairs.into_iter().enumerate() {
                        let handle_attested = attested
                            || provenance_point.is_some()
                            || origins
                                .get(idx)
                                .is_some_and(|origin| self.attested_origins.contains(origin));
                        let mut entries = Vec::with_capacity(pairs.len());
                        for (k, v_json) in pairs {
                            let (v_id, _) = match decode_resumed_value_with_prov(
                                active.evaluator.arena_mut(),
                                &self.extensions,
                                v_json,
                                None,
                                handle_attested,
                                initial_prov,
                            ) {
                                Ok(res) => res,
                                Err(err) => {
                                    self.park_run(run_id, active);
                                    return Err(err);
                                }
                            };
                            if handle_attested {
                                mark_attested_deep(
                                    active.evaluator.arena(),
                                    v_id,
                                    &mut self.attested_origins,
                                );
                            }
                            let sym = active.evaluator.arena_mut().intern_symbol(k);
                            entries.push((sym, v_id));
                        }
                        batches.push(entries);
                    }
                    if let Err(err) = active.evaluator.resume_with_multi_batch_fields(batches) {
                        self.park_run(run_id, active);
                        return Err(err);
                    }
                    return self.drive_active_eval(run_id, active);
                }
            }
        }

        // D1: batch field read resume (`{ "__batchFields": [[k, encodedVal], ...] }` or `{ "__batchFields": { [k]: encodedVal } }`).
        if active.evaluator.is_awaiting_batch_fields()
            && let Some(batch_val) = value_json
                .as_object()
                .filter(|obj| obj.len() == 1)
                .and_then(|obj| obj.get("__batchFields"))
        {
            let pairs: Option<Vec<(&str, &JsonValue)>> = if let Some(arr) = batch_val.as_array() {
                let mut out = Vec::with_capacity(arr.len());
                let mut ok = true;
                for item in arr {
                    if let Some(pair) = item.as_array()
                        && pair.len() == 2
                        && let Some(k) = pair[0].as_str()
                    {
                        out.push((k, &pair[1]));
                    } else {
                        ok = false;
                        break;
                    }
                }
                if ok { Some(out) } else { None }
            } else if let Some(obj) = batch_val.as_object() {
                Some(obj.iter().map(|(k, v)| (k.as_str(), v)).collect())
            } else {
                None
            };
            if let Some(pairs) = pairs {
                let mut entries = Vec::with_capacity(pairs.len());
                for (k, v_json) in pairs {
                    let (v_id, _) = match decode_resumed_value_with_prov(
                        active.evaluator.arena_mut(),
                        &self.extensions,
                        v_json,
                        None,
                        should_attest,
                        initial_prov,
                    ) {
                        Ok(res) => res,
                        Err(err) => {
                            self.park_run(run_id, active);
                            return Err(err);
                        }
                    };
                    if should_attest {
                        mark_attested_deep(
                            active.evaluator.arena(),
                            v_id,
                            &mut self.attested_origins,
                        );
                    }
                    let sym = active.evaluator.arena_mut().intern_symbol(k);
                    entries.push((sym, v_id));
                }
                if let Err(err) = active.evaluator.resume_with_batch_fields(entries) {
                    self.park_run(run_id, active);
                    return Err(err);
                }
                return self.drive_active_eval(run_id, active);
            }
        }

        let decoded = decode_resumed_value_owned_with_prov(
            active.evaluator.arena_mut(),
            &self.extensions,
            value_json,
            ext_json,
            should_attest,
            initial_prov,
        );
        let (val_id, inner_json, parsed_ext) = match decoded {
            Ok(res) => res,
            Err(err) => {
                self.park_run(run_id, active);
                return Err(err);
            }
        };

        if should_attest {
            mark_attested_deep(active.evaluator.arena(), val_id, &mut self.attested_origins);
        }

        if let Some(rec) = active.recording.as_mut()
            && let Some(pending) = rec.pending.take()
        {
            let encoded_ext: Option<EncodedExtension> = match &parsed_ext {
                Some(entry) => match self.extensions.encode_sigma(entry) {
                    Ok(enc) => Some(enc),
                    Err(err) => {
                        self.park_run(run_id, active);
                        return Err(err);
                    }
                },
                None => None,
            };
            let stamp_ids = {
                let prov_id = active.evaluator.arena().prov(val_id);
                if active.evaluator.arena().prov.is_empty(prov_id) {
                    Vec::new()
                } else {
                    active.evaluator.arena().prov.members(prov_id)
                }
            };
            let record = MintRecord {
                id: RecordId::new(
                    rec.template_hash.clone(),
                    pending.coordinate.clone(),
                    rec.region_epoch.clone(),
                ),
                coordinate: pending.coordinate,
                op: pending.op,
                site_id: None,
                args_hash: pending.args_hash,
                payload: inner_json,
                ext: encoded_ext,
                raised: false,
                tier: EvidenceTier::Full,
                stamp_ids,
            };
            self.sigma
                .append(&rec.region_id, ProvenanceRecord::Mint(record));
        }

        if let Err(err) = active.evaluator.resume_with_value(val_id) {
            self.park_run(run_id, active);
            return Err(err);
        }

        self.drive_active_eval(run_id, active)
    }

    fn resume_with_error(
        &mut self,
        code: &str,
        message: &str,
        run_id: Option<u32>,
    ) -> Result<StepOutcomeJson, ArrivalError> {
        self.ensure_alive()?;
        let run_id = self.resolve_run_id(run_id, "resume_with_error")?;
        let mut active = self.take_run(run_id, "resume_with_error")?;

        if let Some(rec) = active.recording.as_mut()
            && let Some(pending) = rec.pending.take()
        {
            let record = MintRecord {
                id: RecordId::new(
                    rec.template_hash.clone(),
                    pending.coordinate.clone(),
                    rec.region_epoch.clone(),
                ),
                coordinate: pending.coordinate,
                op: pending.op,
                site_id: None,
                args_hash: pending.args_hash,
                payload: serde_json::json!({
                    "code": code,
                    "message": message,
                }),
                ext: None,
                raised: true,
                tier: EvidenceTier::Full,
                stamp_ids: Vec::new(),
            };
            self.sigma
                .append(&rec.region_id, ProvenanceRecord::Mint(record));
        }

        if let Err(err) = active
            .evaluator
            .resume_with_error(ArrivalError::door_with_code(code, message))
        {
            self.park_run(run_id, active);
            return Err(err);
        }

        self.drive_active_eval(run_id, active)
    }

    fn resume_parallel_map(
        &mut self,
        parent_run_id: u32,
        branch_run_ids: &[u32],
    ) -> Result<StepOutcomeJson, ArrivalError> {
        self.ensure_alive()?;
        let mut branch_vals = Vec::with_capacity(branch_run_ids.len());
        for &bid in branch_run_ids {
            let Some(val) = self.parallel_branch_results.remove(&bid) else {
                return Err(ArrivalError::door_with_code(
                    "E-INVALID-RESUME",
                    format!("resume_parallel_map missing result for branch run_id {bid}"),
                ));
            };
            branch_vals.push(val);
        }
        let mut parent = self.take_run(parent_run_id, "resume_parallel_map")?;
        if let Err(err) = parent.evaluator.resume_parallel_map(branch_vals) {
            self.park_run(parent_run_id, parent);
            return Err(err);
        }
        self.drive_active_eval(parent_run_id, parent)
    }

    fn abort_parallel_map(
        &mut self,
        parent_run_id: u32,
        branch_run_ids: &[u32],
        code: &str,
        message: &str,
    ) -> Result<StepOutcomeJson, ArrivalError> {
        self.ensure_alive()?;
        for &bid in branch_run_ids {
            self.parallel_branch_results.remove(&bid);
            if let Some(mut branch) = self.eval_runs.remove(&bid) {
                branch.evaluator.regions_mut().dispose_all();
            }
            self.remove_run_order(bid);
        }
        let uncatchable_err = match code {
            "E-BUDGET-EXCEEDED" => Some(ArrivalError::budget_exceeded(message)),
            "E-ABORTED" => Some(ArrivalError::Aborted {
                message: message.to_string(),
                span: None,
                hint: None,
            }),
            "E-HOST-CALL-BUDGET" | "E-REPLAY-DIVERGENCE" | "E-UNRECORDED-CROSSING" => {
                Some(ArrivalError::door_with_code(code, message))
            }
            _ => None,
        };
        if let Some(err) = uncatchable_err {
            let mut parent = self.take_run(parent_run_id, "abort_parallel_map")?;
            if let Some(rec) = parent.recording.as_mut() {
                rec.pending = None;
            }
            parent.evaluator.raise_uncatchable(err);
            return self.drive_active_eval(parent_run_id, parent);
        }
        self.resume_with_error(code, message, Some(parent_run_id))
    }

    fn continue_slice(&mut self, run_id: Option<u32>) -> Result<StepOutcomeJson, ArrivalError> {
        self.ensure_alive()?;
        let run_id = self.resolve_run_id(run_id, "continue_slice")?;
        let active = self.take_run(run_id, "continue_slice")?;
        self.drive_active_eval(run_id, active)
    }

    fn abort_active(
        &mut self,
        code: &str,
        message: &str,
        run_finally: bool,
        run_id: Option<u32>,
    ) -> Result<StepOutcomeJson, ArrivalError> {
        self.ensure_alive()?;
        let Some(run_id) = run_id.or(self.last_run_id) else {
            return Ok(StepOutcomeJson::Done {
                values: Vec::new(),
                host_schedules: Vec::new(),
            });
        };
        let Some(mut active) = self.eval_runs.remove(&run_id) else {
            return Ok(StepOutcomeJson::Done {
                values: Vec::new(),
                host_schedules: Vec::new(),
            });
        };
        let (arena, envs) = self.take_live_state();
        active.evaluator.restore_arena_and_envs(arena, envs);
        if let Some(rec) = active.recording.as_mut() {
            rec.pending = None;
        }
        let err = if code == "E-BUDGET-EXCEEDED" {
            ArrivalError::budget_exceeded(message)
        } else {
            ArrivalError::Aborted {
                message: message.to_string(),
                span: None,
                hint: None,
            }
        };
        if !run_finally {
            self.finish_run(run_id, active);
            return Ok(StepOutcomeJson::Error {
                error: WasmErrorJson::from_arrival(&err),
            });
        }
        active.evaluator.raise_uncatchable(err);
        self.drive_active_eval(run_id, active)
    }

    fn format_yield_outcome(
        &mut self,
        run_id: u32,
        active: &mut ActiveEval,
        arena: &ValueArena,
        outcome: StepOutcome,
    ) -> Result<StepOutcomeJson, ArrivalError> {
        match outcome {
            StepOutcome::YieldHostCall {
                host_fn_id,
                args,
                region_id,
                is_rosetta,
                call_site,
                root_site,
                branch_track,
            } => {
                let host_schedules = convert_host_schedules(active.evaluator.take_host_schedules());
                let site = if let Some((head_sym, span)) = call_site
                    && let Some(li) = active.line_index.as_ref()
                {
                    let lc = li.offset_to_line1_col0(i64::from(span[0]));
                    let head = head_sym
                        .map(|sym| arena.symbol_name(sym))
                        .unwrap_or("?");
                    Some(format!("{head}@{}:{}", lc.line, lc.col))
                } else {
                    None
                };
                let root_site = if let Some((sym, span)) = root_site
                    && let Some(li) = active.line_index.as_ref()
                {
                    let lc = li.offset_to_line1_col0(i64::from(span[0]));
                    let head = arena.symbol_name(sym);
                    Some(format!("{head}@{}:{}", lc.line, lc.col))
                } else {
                    None
                };
                let js_args: Vec<JsonValue> = args
                    .iter()
                    .map(|&v| {
                        if is_rosetta {
                            value_to_wire_json_keywords(
                                arena,
                                &self.extensions,
                                v,
                                Some(&mut self.callable_exports),
                            )
                        } else {
                            value_to_boxed_wire_json_opts(
                                arena,
                                &self.extensions,
                                v,
                                false,
                                active.include_prov,
                                &[],
                                Some(&self.attested_origins),
                                Some(&mut self.callable_exports),
                            )
                        }
                    })
                    .collect();

                if let Some(rec) = active.recording.as_mut()
                    && let Some(op) = self.chain.host_fn(host_fn_id).map(|s| s.name.clone())
                {
                    let coord = rec.next_coordinate()?;
                    let hash_args: Vec<JsonValue> = args
                        .iter()
                        .map(|&v| {
                            arrival_provenance::canonical_sigma_json(arena, v)
                                .unwrap_or_else(|_| value_to_wire_json(arena, &self.extensions, v))
                        })
                        .collect();
                    let args_hash = hash_host_args(&op, &hash_args);
                    rec.pending = Some(PendingRecordingCall {
                        op,
                        coordinate: coord,
                        args_hash,
                    });
                }

                let mut arg_attested: Vec<bool> = args
                    .iter()
                    .map(|&v| is_value_attested(arena, v, Some(&self.attested_origins)))
                    .collect();
                if !arg_attested.iter().any(|&b| b) {
                    arg_attested.clear();
                }
                Ok(StepOutcomeJson::YieldHostCall {
                    run_id,
                    host_fn_id,
                    args: js_args,
                    arg_attested,
                    region_id: region_id.0,
                    is_rosetta,
                    site,
                    root_site,
                    branch_track,
                    host_schedules,
                })
            }
            StepOutcome::YieldHostProcCall {
                realm_id,
                handle_id,
                args,
            } => {
                let js_args: Vec<JsonValue> = args
                    .iter()
                    .map(|&v| {
                        value_to_wire_json_opts(
                            arena,
                            &self.extensions,
                            v,
                            false,
                            Some(&mut self.callable_exports),
                        )
                    })
                    .collect();
                Ok(StepOutcomeJson::YieldHostProcCall {
                    run_id,
                    realm_id,
                    handle_id,
                    args: js_args,
                })
            }
            StepOutcome::YieldReadField { handle, key } => Ok(StepOutcomeJson::YieldReadField {
                run_id,
                handle: ReadFieldHandleJson {
                    realm_id: handle.realm_id,
                    handle_id: handle.handle_id,
                    origin_id: handle.origin_id,
                    is_plain_dict: false,
                },
                key,
            }),
            StepOutcome::YieldReadFieldsBatch { handle, keys } => {
                Ok(StepOutcomeJson::YieldReadFieldsBatch {
                    run_id,
                    handle: ReadFieldHandleJson {
                        realm_id: handle.realm_id,
                        handle_id: handle.handle_id,
                        origin_id: handle.origin_id,
                        is_plain_dict: true,
                    },
                    keys,
                })
            }
            StepOutcome::YieldReadMultiFieldsBatch { handles, keys } => {
                Ok(StepOutcomeJson::YieldReadMultiFieldsBatch {
                    run_id,
                    handles: handles
                        .into_iter()
                        .map(|handle| ReadFieldHandleJson {
                            realm_id: handle.realm_id,
                            handle_id: handle.handle_id,
                            origin_id: handle.origin_id,
                            is_plain_dict: true,
                        })
                        .collect(),
                    keys,
                })
            }
            StepOutcome::Done(_) | StepOutcome::Err(_) => {
                unreachable!("format_yield_outcome only handles Yield* outcomes")
            }
        }
    }

    fn drive_active_eval(
        &mut self,
        run_id: u32,
        mut active: ActiveEval,
    ) -> Result<StepOutcomeJson, ArrivalError> {
        let outcome = if let Some(slice) = active.slice_steps {
            let remaining_max = active
                .max_steps
                .map(|m| m.saturating_sub(active.slice_steps_used));
            match active.evaluator.step_slice(slice, remaining_max) {
                Some(out) => out,
                None => {
                    active.slice_steps_used = active.slice_steps_used.saturating_add(slice);
                    self.park_run(run_id, active);
                    self.maybe_auto_gc();
                    return Ok(StepOutcomeJson::YieldTimeSlice { run_id });
                }
            }
        } else {
            active.evaluator.step_until_yield(active.max_steps)
        };

        // PROV-06: flush any recorded `(gensym ...)` mints into `Σ`.
        if let Some(rec) = active.recording.as_mut() {
            for (prefix, sym_name) in active.evaluator.drain_recorded_gensyms() {
                if let Ok(coord) = rec.next_coordinate() {
                    let args_hash = prefix.unwrap_or_default();
                    let record = MintRecord {
                        id: RecordId::new(
                            rec.template_hash.clone(),
                            coord.clone(),
                            rec.region_epoch.clone(),
                        ),
                        coordinate: coord,
                        op: "gensym".to_string(),
                        site_id: None,
                        args_hash,
                        payload: serde_json::json!(sym_name),
                        ext: None,
                        raised: false,
                        tier: EvidenceTier::Full,
                        stamp_ids: Vec::new(),
                    };
                    self.sigma
                        .append(&rec.region_id, ProvenanceRecord::Mint(record));
                }
            }
        }

        match outcome {
            StepOutcome::Done(values) => {
                let host_schedules = convert_host_schedules(active.evaluator.take_host_schedules());
                let js_values: Vec<JsonValue> = if matches!(active.mode, EvalMode::ParallelMapBranch)
                {
                    let raw_val = values.first().copied().unwrap_or(ValueArena::VOID_ID);
                    self.parallel_branch_results.insert(run_id, raw_val);
                    Vec::new()
                } else {
                    values
                        .iter()
                        .map(|&v| {
                            if active.boxed_results {
                                value_to_boxed_wire_json_opts(
                                    active.evaluator.arena(),
                                    &self.extensions,
                                    v,
                                    false,
                                    active.include_prov,
                                    &self.site_prefix_ranges,
                                    Some(&self.attested_origins),
                                    Some(&mut self.callable_exports),
                                )
                            } else {
                                value_to_wire_json_opts(
                                    active.evaluator.arena(),
                                    &self.extensions,
                                    v,
                                    active.per_form,
                                    Some(&mut self.callable_exports),
                                )
                            }
                        })
                        .collect()
                };
                match active.mode {
                    EvalMode::SpillIntoParent => {
                        let spilled_frame = active.evaluator.current_turn_frame();
                        let spilled_defines = active.evaluator.take_turn_defines();
                        let parent_id = self.eval_order.iter().rev().copied().find(|&id| {
                            id != run_id
                                && self.eval_runs.get(&id).is_some_and(|a| {
                                    matches!(
                                        a.mode,
                                        EvalMode::Turn { .. }
                                            | EvalMode::SpillIntoParent
                                            | EvalMode::Prelude { .. }
                                    )
                                })
                        });
                        if let Some(pid) = parent_id
                            && let Some(parent_turn) = self.eval_runs.get_mut(&pid)
                        {
                            parent_turn
                                .evaluator
                                .adopt_spilled_turn_frame(spilled_frame, spilled_defines);
                        }
                    }
                    EvalMode::Turn { ephemeral } => {
                        if ephemeral {
                            let frame = active.evaluator.current_turn_frame();
                            active.evaluator.envs_mut().seal(frame);
                        } else {
                            active.evaluator.finish_turn(&mut self.scope);
                        }
                    }
                    EvalMode::Prelude { commit_defines } => {
                        let frame = active.evaluator.current_turn_frame();
                        active.evaluator.envs_mut().seal(frame);
                        self.prelude_eval_frame = Some(frame);
                        if commit_defines {
                            for (sym, cell) in active.evaluator.envs().frame(frame).bindings_iter()
                            {
                                if let arrival_eval::BindingCell::Bound(val) = cell {
                                    self.prelude_committed_defines.push((sym, val));
                                }
                            }
                        }
                    }
                    EvalMode::Call | EvalMode::ParallelMapBranch => {}
                }
                self.finish_run(run_id, active);
                Ok(StepOutcomeJson::Done {
                    values: js_values,
                    host_schedules,
                })
            }
            StepOutcome::Err(err) => {
                let stack = active.evaluator.last_error_stack().to_vec();
                let mut err_json = WasmErrorJson::from_arrival_with_stack(&err, stack);
                if let Some(offending_id) = active.evaluator.last_offending_value() {
                    err_json.offending_value = Some(value_to_boxed_wire_json_opts(
                        active.evaluator.arena(),
                        &self.extensions,
                        offending_id,
                        false,
                        true,
                        &[],
                        Some(&self.attested_origins),
                        None,
                    ));
                }
                self.finish_run(run_id, active);
                Ok(StepOutcomeJson::Error { error: err_json })
            }
            yield_outcome => {
                if active.recording.is_none() && active.evaluator.has_parallel_map_frame()
                    && let Some(split) = active.evaluator.try_split_map_fanout()
                {
                    let branch_prov_armed = active.evaluator.prov_armed();
                    let branch_emit_meta = active.evaluator.emit_meta();
                    let branch_strict = active.evaluator.strict;
                    let branch_step_budget = active.evaluator.step_budget();
                    let branch_max_steps = active.max_steps;
                    let branch_slice_steps = active.slice_steps;
                    let branch_boxed_results = active.boxed_results;
                    let branch_include_prov = active.include_prov;
                    let branch_line_index = active.line_index.clone();

                    // Park parent waiting on `Frame::AwaitParallelMap`, restoring canonical `(arena, envs)` to `self`.
                    self.park_run(run_id, active);

                    let mut branches = Vec::with_capacity(1 + split.remaining.len());

                    // Branch for the element that already yielded.
                    let first_run_id = self.alloc_run_id();
                    self.eval_order.push(first_run_id);
                    let mut first_active = ActiveEval {
                        evaluator: split.first_eval,
                        max_steps: branch_max_steps,
                        slice_steps: branch_slice_steps,
                        slice_steps_used: 0,
                        per_form: false,
                        boxed_results: branch_boxed_results,
                        include_prov: branch_include_prov,
                        recording: None,
                        line_index: branch_line_index.clone(),
                        mode: EvalMode::ParallelMapBranch,
                    };
                    let (arena_ref, envs_tmp) = self.take_live_state();
                    let first_json = self.format_yield_outcome(
                        first_run_id,
                        &mut first_active,
                        &arena_ref,
                        yield_outcome,
                    );
                    self.restore_live_state(arena_ref, envs_tmp);
                    let first_json = first_json?;
                    self.park_run_without_state(first_run_id, first_active);
                    branches.push(ParallelMapBranchJson {
                        run_id: first_run_id,
                        outcome: first_json,
                    });

                    // Spawn sibling branches for the remaining elements `idx + 1 .. len`.
                    for (_elem_idx, item_val, branch_track) in split.remaining {
                        if let Some(limit) = split.host_call_budget
                            && split
                                .host_calls
                                .load(std::sync::atomic::Ordering::Relaxed)
                                >= limit
                        {
                            let err = ArrivalError::host_call_budget_exceeded(limit);
                            let sibling_run_id = self.alloc_run_id();
                            branches.push(ParallelMapBranchJson {
                                run_id: sibling_run_id,
                                outcome: StepOutcomeJson::Error {
                                    error: WasmErrorJson::from_arrival(&err),
                                },
                            });
                            break;
                        }
                        let (arena, envs) = self.take_live_state();
                        let mut eval = Evaluator::with_state(
                            arena,
                            envs,
                            Arc::clone(&self.chain),
                            Arc::clone(&self.extensions),
                            branch_prov_armed,
                        )
                        .with_emit_meta(branch_emit_meta)
                        .with_strict(branch_strict)
                        .with_per_form_results(false);
                        eval.set_base_branch_track(branch_track);
                        eval.start_apply(split.proc, vec![item_val]);
                        eval.set_parallel_branch_context(
                            split.last_call_site,
                            split.current_root_site,
                            split.user_ast_range,
                            Arc::clone(&split.handlers),
                            split.turn_frame,
                            Arc::clone(&split.total_steps),
                            Arc::clone(&split.host_calls),
                            branch_step_budget,
                            split.host_call_budget,
                        );
                        let sibling_run_id = self.alloc_run_id();
                        self.eval_order.push(sibling_run_id);
                        let sibling_active = ActiveEval {
                            evaluator: eval,
                            max_steps: branch_max_steps,
                            slice_steps: branch_slice_steps,
                            slice_steps_used: 0,
                            per_form: false,
                            boxed_results: branch_boxed_results,
                            include_prov: branch_include_prov,
                            recording: None,
                            line_index: branch_line_index.clone(),
                            mode: EvalMode::ParallelMapBranch,
                        };
                        let sibling_json = self.drive_active_eval(sibling_run_id, sibling_active)?;
                        branches.push(ParallelMapBranchJson {
                            run_id: sibling_run_id,
                            outcome: sibling_json,
                        });
                    }

                    return Ok(StepOutcomeJson::YieldParallelMap { run_id, branches });
                }

                let (arena, envs) = active.evaluator.take_arena_and_envs();
                let res = self.format_yield_outcome(run_id, &mut active, &arena, yield_outcome);
                self.restore_live_state(arena, envs);
                self.park_run_without_state(run_id, active);
                res
            }
        }
    }

    fn lookup_binding_boxed(&self, name: &str) -> Result<Option<JsonValue>, ArrivalError> {
        self.ensure_alive()?;
        let arena = self.slab.arena();
        let Some(sym) = arena.lookup_symbol(name) else {
            return Ok(None);
        };
        let val = self
            .envs
            .lookup(self.scope.current_frame(), sym)
            .or_else(|| self.chain.lookup(sym));
        Ok(val.map(|v| {
            value_to_boxed_wire_json_opts(
                arena,
                &self.extensions,
                v,
                false,
                true,
                &[],
                Some(&self.attested_origins),
                None,
            )
        }))
    }

    fn export_sigma_json(&self) -> Result<String, ArrivalError> {
        self.ensure_alive()?;
        self.sigma
            .to_json()
            .map_err(|e| ArrivalError::door_with_code("E-SIGMA-SERIALIZE", e.to_string()))
    }

    fn import_sigma_json(&mut self, json: &str) -> Result<(), ArrivalError> {
        self.ensure_alive()?;
        let store = SigmaStore::from_json(json)
            .map_err(|e| ArrivalError::door_with_code("E-SIGMA-DESERIALIZE", e.to_string()))?;
        self.sigma = store;
        Ok(())
    }

    fn hermetic_apply_wire(
        &mut self,
        wire_expr: &str,
        ingress: &BTreeMap<String, JsonValue>,
        opts: HermeticApplyOptionsJson,
    ) -> Result<JsonValue, ArrivalError> {
        self.ensure_alive()?;
        let params = extract_wire_params(wire_expr, ingress);
        let wire = EmittedWire {
            source: wire_expr.to_string(),
            params,
            param_refs: Vec::new(),
            span: [0, wire_expr.encode_utf16().count() as u32],
            fact: None,
        };
        let scratch = self.wire_scratch.get_or_insert_with(WireScratchArena::new);
        let has_ingress_stamps = opts
            .ingress_stamps
            .as_ref()
            .is_some_and(|m| m.values().any(|pts| !pts.is_empty()));
        let val_id = if has_ingress_stamps {
            let stamps_map = opts.ingress_stamps.as_ref().expect("checked");
            let mut val_ingress = BTreeMap::new();
            for (k, v_json) in ingress {
                let initial_prov = stamps_map
                    .get(k)
                    .filter(|pts| !pts.is_empty())
                    .map(|pts| self.slab.arena_mut().prov.from_members(pts.iter().copied()))
                    .unwrap_or(arrival_core::EMPTY_PROVENANCE);
                let id = js_json_to_value_with_prov(
                    self.slab.arena_mut(),
                    v_json,
                    false,
                    initial_prov,
                )?;
                val_ingress.insert(k.clone(), id);
            }
            arrival_provenance::hermetic_apply_wire(
                &wire,
                &val_ingress,
                &opts.prelude,
                &self.chain,
                &self.extensions,
                &mut self.slab,
                scratch,
            )?
        } else {
            hermetic_apply_wire_json_with_prov(
                &wire,
                ingress,
                &opts.prelude,
                &self.chain,
                &self.extensions,
                &mut self.slab,
                scratch,
                opts.include_prov,
            )?
        };
        Ok(if opts.boxed_results {
            value_to_boxed_wire_json_opts(
                self.slab.arena(),
                &self.extensions,
                val_id,
                false,
                opts.include_prov || has_ingress_stamps,
                &self.site_prefix_ranges,
                None,
                Some(&mut self.callable_exports),
            )
        } else {
            value_to_wire_json_opts(
                self.slab.arena(),
                &self.extensions,
                val_id,
                false,
                Some(&mut self.callable_exports),
            )
        })
    }

    fn start_resume_exec(
        &mut self,
        source: &str,
        region_id: &str,
        opts: ExecOptionsJson,
    ) -> Result<ResumeOutcomeJson, ArrivalError> {
        self.ensure_alive()?;
        let base_arena = self.slab.arena().clone();
        let mut resume_envs = self.envs.clone();
        let mut top_frame = self.base_frame;
        if !self.prelude_committed_defines.is_empty() {
            let committed = resume_envs.alloc_frame(Some(top_frame));
            for &(sym, val) in &self.prelude_committed_defines {
                let _ = resume_envs.bind_once_raw(committed, sym, val);
            }
            resume_envs.seal(committed);
            top_frame = committed;
        }
        let resume_scope = SessionScope::from_frame(Arc::clone(&self.chain), top_frame);

        let mut eval = Evaluator::with_state(
            base_arena,
            resume_envs,
            Arc::clone(&self.chain),
            Arc::clone(&self.extensions),
            opts.prov_armed || opts.include_prov,
        )
        .with_strict(opts.strict)
        .with_per_form_results(opts.per_form_results);
        if let Some(budget) = opts.step_budget {
            eval.set_step_budget(Some(budget));
        }
        if let Some(host_budget) = opts.host_call_budget {
            eval.set_host_call_budget(Some(host_budget));
        }

        let mut prelude = base_macro_prelude();
        if self.has_overridable {
            prelude.push('\n');
            prelude.push_str(OVERRIDABLE_MACRO_PRELUDE);
        }
        for cap_macro in &self.macro_preludes {
            prelude.push('\n');
            prelude.push_str(cap_macro);
        }
        prelude.push('\n');
        prelude.push_str(source);

        let read_opts = ReadOptions {
            strict: opts.strict,
            ..Default::default()
        };
        let raw_forms = match read_program_with_options(&prelude, eval.arena_mut(), &read_opts) {
            Ok(f) => f,
            Err(err) => {
                return Ok(ResumeOutcomeJson::Error {
                    error: WasmErrorJson::from_arrival(&err),
                });
            }
        };
        let expanded = match expand_program(&raw_forms, eval.arena_mut()) {
            Ok(ex) => ex,
            Err(err) => {
                return Ok(ResumeOutcomeJson::Error {
                    error: WasmErrorJson::from_arrival(&err),
                });
            }
        };
        eval.start_turn(&resume_scope, &expanded.forms);

        let mut playback = PlaybackSession::new(RegionId::new(region_id));
        if let Some(th) = opts.template_hash {
            playback = playback.with_template_hash(TemplateHash::new(th));
        }
        if let Some(ep) = opts.region_epoch {
            playback = playback.with_region_epoch(RegionEpoch::new(ep));
        }

        self.active_resume = Some(ActiveResume {
            eval,
            playback,
            pending_call: None,
            boxed_results: opts.boxed_results,
            include_prov: opts.include_prov,
        });
        self.drive_active_resume()
    }

    fn drive_active_resume(&mut self) -> Result<ResumeOutcomeJson, ArrivalError> {
        let Some(mut active) = self.active_resume.take() else {
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                "no active resume session to drive",
            ));
        };

        match resume_exec(
            &mut active.eval,
            &self.chain,
            &self.sigma,
            &self.extensions,
            &mut active.playback,
        ) {
            Ok(ResumeOutcome::Done(result)) => {
                let values: Vec<JsonValue> = result
                    .values
                    .iter()
                    .map(|&v| {
                        if active.boxed_results {
                            value_to_boxed_wire_json_opts(
                                active.eval.arena(),
                                &self.extensions,
                                v,
                                false,
                                active.include_prov,
                                &self.site_prefix_ranges,
                                None,
                                None,
                            )
                        } else {
                            value_to_wire_json(active.eval.arena(), &self.extensions, v)
                        }
                    })
                    .collect();
                Ok(ResumeOutcomeJson::Done {
                    values,
                    replayed_count: result.replayed_count,
                    live_count: result.live_count,
                    ext_degraded: result.ext_degraded,
                    degraded_extensions: result.degraded_extensions,
                })
            }
            Ok(ResumeOutcome::LiveHostCall(call)) => {
                let args: Vec<JsonValue> = call
                    .args
                    .iter()
                    .map(|&v| value_to_wire_json(active.eval.arena(), &self.extensions, v))
                    .collect();
                let host_fn_id = call.host_fn_id;
                let op = call.op.clone();
                active.pending_call = Some(call);
                self.active_resume = Some(active);
                Ok(ResumeOutcomeJson::YieldLiveHostCall {
                    host_fn_id,
                    op,
                    args,
                })
            }
            Ok(ResumeOutcome::YieldReadField { key, .. }) => Ok(ResumeOutcomeJson::Error {
                error: WasmErrorJson::from_arrival(&ArrivalError::door_with_code(
                    "E-UNSUPPORTED-READ-FIELD",
                    format!("resumeExec encountered unsupported YieldReadField('{key}')"),
                )),
            }),
            Err(err) => {
                let mapped = match err {
                    arrival_provenance::GammaError::ReplayDivergence(d) => {
                        ArrivalError::door_with_code("E-REPLAY-DIVERGENCE", d.to_string())
                    }
                    arrival_provenance::GammaError::UnrecordedCrossing(u) => {
                        ArrivalError::door_with_code("E-UNRECORDED-CROSSING", u.to_string())
                    }
                    arrival_provenance::GammaError::Arrival(a) => a,
                };
                Ok(ResumeOutcomeJson::Error {
                    error: WasmErrorJson::from_arrival(&mapped),
                })
            }
        }
    }

    fn commit_resume_live_call(
        &mut self,
        value_json: &JsonValue,
        stamp_ids: Option<Vec<u32>>,
    ) -> Result<ResumeOutcomeJson, ArrivalError> {
        self.ensure_alive()?;
        let Some(mut active) = self.active_resume.take() else {
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                "commit_resume_live_call called with no active resume session",
            ));
        };
        let Some(call) = active.pending_call.take() else {
            self.active_resume = Some(active);
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                "commit_resume_live_call called when resume session is not suspended on a host call",
            ));
        };

        let initial_prov = if let Some(stamps) = stamp_ids
            && !stamps.is_empty()
        {
            active.eval.set_prov_armed(true);
            active.eval.arena_mut().prov.from_members(stamps)
        } else {
            arrival_core::EMPTY_PROVENANCE
        };

        let (val_id, parsed_ext) = match decode_resumed_value_with_prov(
            active.eval.arena_mut(),
            &self.extensions,
            value_json,
            None,
            false,
            initial_prov,
        ) {
            Ok(res) => res,
            Err(err) => {
                active.pending_call = Some(call);
                self.active_resume = Some(active);
                return Err(err);
            }
        };

        if let Some(entry) = &parsed_ext
            && let Err(err) = self.extensions.encode_sigma(entry)
        {
            active.pending_call = Some(call);
            self.active_resume = Some(active);
            return Err(err);
        }

        if let Err(err) = active.playback.commit_live_call(
            &mut active.eval,
            &mut self.sigma,
            &self.extensions,
            call,
            val_id,
            EvidenceTier::Full,
        ) {
            return Err(err);
        }

        self.active_resume = Some(active);
        self.drive_active_resume()
    }

    fn commit_resume_live_error(
        &mut self,
        code: &str,
        message: &str,
    ) -> Result<ResumeOutcomeJson, ArrivalError> {
        self.ensure_alive()?;
        let Some(mut active) = self.active_resume.take() else {
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                "commit_resume_live_error called with no active resume session",
            ));
        };
        let Some(call) = active.pending_call.take() else {
            self.active_resume = Some(active);
            return Err(ArrivalError::door_with_code(
                "E-INVALID-RESUME",
                "commit_resume_live_error called when resume session is not suspended on a host call",
            ));
        };

        active.playback.commit_live_error(
            &mut active.eval,
            &mut self.sigma,
            call,
            ArrivalError::door_with_code(code, message),
        )?;

        self.active_resume = Some(active);
        self.drive_active_resume()
    }

    fn replay_from_sigma(
        &self,
        source: &str,
        region_id: &str,
        opts: ReplayOptionsJson,
    ) -> Result<ReplayOutcomeJson, ArrivalError> {
        self.ensure_alive()?;
        let base_arena = self.slab.arena().clone();
        let mut replay_envs = self.envs.clone();
        let mut top_frame = self.base_frame;
        if !self.prelude_committed_defines.is_empty() {
            let committed = replay_envs.alloc_frame(Some(top_frame));
            for &(sym, val) in &self.prelude_committed_defines {
                let _ = replay_envs.bind_once_raw(committed, sym, val);
            }
            replay_envs.seal(committed);
            top_frame = committed;
        }
        let replay_scope = SessionScope::from_frame(Arc::clone(&self.chain), top_frame);

        let mut eval = Evaluator::with_state(
            base_arena,
            replay_envs,
            Arc::clone(&self.chain),
            Arc::clone(&self.extensions),
            opts.include_prov,
        );

        let mut prelude = base_macro_prelude();
        if self.has_overridable {
            prelude.push('\n');
            prelude.push_str(OVERRIDABLE_MACRO_PRELUDE);
        }
        for cap_macro in &self.macro_preludes {
            prelude.push('\n');
            prelude.push_str(cap_macro);
        }
        prelude.push('\n');
        prelude.push_str(source);
        let raw_forms = read_program(&prelude, eval.arena_mut())?;
        let expanded = expand_program(&raw_forms, eval.arena_mut())?;
        eval.start_turn(&replay_scope, &expanded.forms);

        let mut playback = PlaybackSession::new(RegionId::new(region_id));
        let replay_res = replay_with_playback(
            &mut eval,
            &self.chain,
            &self.sigma,
            &self.extensions,
            &mut playback,
        )
        .map_err(|err| match err {
            arrival_provenance::GammaError::ReplayDivergence(d) => {
                ArrivalError::door_with_code("E-REPLAY-DIVERGENCE", d.to_string())
            }
            arrival_provenance::GammaError::UnrecordedCrossing(u) => {
                ArrivalError::door_with_code("E-UNRECORDED-CROSSING", u.to_string())
            }
            arrival_provenance::GammaError::Arrival(a) => a,
        })?;

        let values = replay_res
            .values
            .iter()
            .map(|&v| {
                if opts.boxed_results {
                    value_to_boxed_wire_json_opts(
                        eval.arena(),
                        &self.extensions,
                        v,
                        false,
                        opts.include_prov,
                        &self.site_prefix_ranges,
                        None,
                        None,
                    )
                } else {
                    value_to_wire_json(eval.arena(), &self.extensions, v)
                }
            })
            .collect();

        Ok(ReplayOutcomeJson {
            values,
            ext_degraded: replay_res.ext_degraded,
            degraded_extensions: replay_res.degraded_extensions,
            replayed_count: replay_res.replayed_count,
            live_count: replay_res.live_count,
        })
    }

    fn dispose(&mut self) {
        for (_, mut active) in self.eval_runs.drain() {
            active.evaluator.regions_mut().dispose_all();
        }
        self.eval_order.clear();
        self.last_run_id = None;
        self.parallel_branch_results.clear();
        self.callable_exports.clear();
        self.macro_roots.clear();
        self.attested_origins.clear();
        self.active_resume = None;
        self.slab = SessionSlab::new();
        self.envs = EnvStore::new();
        self.sigma = SigmaStore::new();
        self.disposed = true;
    }
}

// ---------------------------------------------------------------------------
// Public wasm-bindgen exports
// ---------------------------------------------------------------------------

/// Stateful Arrival Scheme runtime session exposed to JS/TS (In-Process or Worker).
#[wasm_bindgen]
pub struct WasmEngineSession {
    inner: EngineSessionCore,
}

#[wasm_bindgen]
impl WasmEngineSession {
    /// Construct a new session over `base_roster` + optional `overridable`/`schema`
    /// + custom TS `HostCapabilitySpec[]` + `ValueExtension[]`.
    #[wasm_bindgen(constructor)]
    pub fn new(
        host_caps_json: JsValue,
        extensions_json: JsValue,
        overridable_params_json: JsValue,
    ) -> Result<WasmEngineSession, JsValue> {
        let host_caps: Vec<HostCapabilitySpecJson> = from_js_opt(host_caps_json)?.unwrap_or_default();
        let extensions: Vec<ValueExtensionSpecJson> =
            from_js_opt(extensions_json)?.unwrap_or_default();
        let overridable_params: Option<HashMap<String, JsonValue>> =
            from_js_opt(overridable_params_json)?;

        let inner = EngineSessionCore::new(host_caps, extensions, overridable_params)
            .map_err(|e| arrival_err_to_js(&e))?;
        Ok(Self { inner })
    }

    /// Parse, expand with `base_macro_prelude()`, start the stackless trampoline, and
    /// step until the first `StepOutcome` (`done` | `yieldHostCall` | `yieldHostProcCall` | `yieldReadField` | `error`).
    pub fn start_exec(&mut self, source: &str, opts_json: JsValue) -> Result<JsValue, JsValue> {
        let opts: ExecOptionsJson = from_js_opt(opts_json)?.unwrap_or_default();
        let outcome = self
            .inner
            .start_exec(source, opts)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Execute a capability prelude against an isolated `preludeOnly` seed frame layered
    /// above the current session scope. Macros defined in the prelude persist into `self.macros`,
    /// and when `commit_defines` is true, bindings created by the prelude are queued for
    /// promotion onto the user-facing session scope via `commitPreludes()`.
    #[wasm_bindgen(js_name = "startExecPrelude")]
    pub fn start_exec_prelude(
        &mut self,
        source: &str,
        prelude_bindings_json: JsValue,
        commit_defines: bool,
        opts_json: JsValue,
    ) -> Result<JsValue, JsValue> {
        let prelude_bindings: HashMap<String, u32> =
            from_js_opt(prelude_bindings_json)?.unwrap_or_default();
        let opts: ExecOptionsJson = from_js_opt(opts_json)?.unwrap_or_default();
        let outcome = self
            .inner
            .start_exec_prelude(source, prelude_bindings, commit_defines, opts)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Commit bindings collected from `startExecPrelude(..., commitDefines: true)` into a
    /// new sealed frame above the base capability scope, leaving `preludeOnly` seeds invisible.
    #[wasm_bindgen(js_name = "commitPreludes")]
    pub fn commit_preludes(&mut self) -> Result<(), JsValue> {
        self.inner
            .commit_preludes()
            .map_err(|e| arrival_err_to_js(&e))
    }

    /// Parse and expand `source` using the session's active `macros` / `arena`, then evaluate
    /// directly inside the session's active turn frame (standalone or re-entrant inside a
    /// suspended `yieldHostCall`) so top-level `define`s and macros spill into the caller.
    #[wasm_bindgen(js_name = "startExecInFrame")]
    pub fn start_exec_in_frame(
        &mut self,
        source: &str,
        opts_json: JsValue,
    ) -> Result<JsValue, JsValue> {
        let opts: ExecOptionsJson = from_js_opt(opts_json)?.unwrap_or_default();
        let outcome = self
            .inner
            .start_exec_in_frame(source, opts)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Invoke an exported Scheme callable (`__schemeCallable.handleId`) directly with a JSON
    /// argument array (supporting re-entrant calls while an outer `HostCall` is suspended).
    #[wasm_bindgen(js_name = "startCallCallable")]
    pub fn start_call_callable(
        &mut self,
        handle_id: u32,
        args_json: JsValue,
        opts_json: JsValue,
    ) -> Result<JsValue, JsValue> {
        let args: JsonValue = from_js_opt(args_json)?.unwrap_or(JsonValue::Array(Vec::new()));
        let opts: ExecOptionsJson = from_js_opt(opts_json)?.unwrap_or_default();
        let outcome = self
            .inner
            .start_call_callable(handle_id, &args, opts)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Resume a suspended trampoline with a JSON value, a `HostHandle`
    /// (`{ __hostHandle: { realmId, handleId, originId, kind } }`), or an extended value
    /// (`{ value, ext: { tag, payload } }`), returning the next `StepOutcome`.
    pub fn resume_with_value(
        &mut self,
        value_json: JsValue,
        ext_json: JsValue,
        provenance_point: Option<u32>,
        run_id: Option<u32>,
        attested: Option<bool>,
    ) -> Result<JsValue, JsValue> {
        let value: JsonValue = from_js_opt(value_json)?.unwrap_or(JsonValue::Null);
        let ext: Option<JsonValue> = from_js_opt(ext_json)?;
        let outcome = self
            .inner
            .resume_with_value_attested(
                value,
                ext.as_ref(),
                provenance_point,
                run_id,
                attested.unwrap_or(false),
            )
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Resume a suspended trampoline with a host error (catchable by Scheme `guard`/`try`).
    pub fn resume_with_error(
        &mut self,
        code: &str,
        message: &str,
        run_id: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let outcome = self
            .inner
            .resume_with_error(code, message, run_id)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Resume a parent evaluator suspended on `yieldParallelMap` once every branch finished.
    #[wasm_bindgen(js_name = "resumeParallelMap")]
    pub fn resume_parallel_map(
        &mut self,
        parent_run_id: u32,
        branch_run_ids_json: JsValue,
    ) -> Result<JsValue, JsValue> {
        let branch_run_ids: Vec<u32> = from_js_opt(branch_run_ids_json)?.unwrap_or_default();
        let outcome = self
            .inner
            .resume_parallel_map(parent_run_id, &branch_run_ids)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Abort a `yieldParallelMap` parent evaluator and clean up all sibling branch runs.
    #[wasm_bindgen(js_name = "abortParallelMap")]
    pub fn abort_parallel_map(
        &mut self,
        parent_run_id: u32,
        branch_run_ids_json: JsValue,
        code: &str,
        message: &str,
    ) -> Result<JsValue, JsValue> {
        let branch_run_ids: Vec<u32> = from_js_opt(branch_run_ids_json)?.unwrap_or_default();
        let outcome = self
            .inner
            .abort_parallel_map(parent_run_id, &branch_run_ids, code, message)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Return symbol names currently bound in this session's committed scope chain.
    #[wasm_bindgen(js_name = "boundNames")]
    pub fn bound_names(&self) -> Result<JsValue, JsValue> {
        let mut syms = Vec::new();
        self.inner
            .envs
            .collect_bound_symbols(self.inner.scope.current_frame(), &mut syms);
        let arena = self.inner.slab.arena();
        let names: Vec<String> = syms
            .into_iter()
            .map(|s| arena.symbol_name(s).to_owned())
            .collect();
        to_js(&names)
    }

    /// Continue stepping an active trampoline after a `yieldTimeSlice` outcome.
    #[wasm_bindgen(js_name = "continueSlice")]
    pub fn continue_slice(&mut self, run_id: Option<u32>) -> Result<JsValue, JsValue> {
        let outcome = self
            .inner
            .continue_slice(run_id)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Abort the active trampoline with an uncatchable `E-BUDGET-EXCEEDED` / `E-ABORTED` error.
    /// When `run_finally` is true, `finally` blocks still unwind (bypassing `catch`/`guard`);
    /// when false, the active frame is discarded immediately and live state is restored.
    #[wasm_bindgen(js_name = "abortActive")]
    pub fn abort_active(
        &mut self,
        code: &str,
        message: &str,
        run_finally: bool,
        run_id: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let outcome = self
            .inner
            .abort_active(code, message, run_finally, run_id)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Release `SessionSlab`, mark active regions disposed, and close the session.
    pub fn dispose(&mut self) {
        self.inner.dispose();
    }

    /// Release an exported `__schemeCallable` handle `(export_id, generation)` so its
    /// closure and captured lexical environment can be collected on the next GC cycle.
    #[wasm_bindgen(js_name = "releaseCallableExport")]
    pub fn release_callable_export(&mut self, export_id: u32, generation: u32) -> bool {
        self.inner.release_callable_export(export_id, generation)
    }

    /// Run a non-moving mark-sweep GC cycle over Epoch 1 slots, side pools, and frames,
    /// returning updated diagnostic statistics.
    #[wasm_bindgen(js_name = "gcCollect")]
    pub fn gc_collect(&mut self) -> Result<JsValue, JsValue> {
        let stats = self
            .inner
            .gc_collect()
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&stats)
    }

    /// Return current GC and arena/frame/side-pool memory telemetry.
    #[wasm_bindgen(js_name = "gcStats")]
    pub fn gc_stats(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.gc_stats())
    }

    /// Look up a top-level lexical binding by name in the session's live scope and return
    /// its boxed Scheme wire representation (or `null` if unbound).
    #[wasm_bindgen(js_name = lookupBindingBoxed)]
    pub fn lookup_binding_boxed(&self, name: &str) -> Result<JsValue, JsValue> {
        let found = self
            .inner
            .lookup_binding_boxed(name)
            .map_err(|e| arrival_err_to_js(&e))?;
        match found {
            Some(v) => to_js(&v),
            None => Ok(JsValue::NULL),
        }
    }

    /// Export the durable `SigmaStore` snapshot as JSON for Durable Object hibernation.
    pub fn export_sigma_json(&self) -> Result<String, JsValue> {
        self.inner
            .export_sigma_json()
            .map_err(|e| arrival_err_to_js(&e))
    }

    /// Restore the durable `SigmaStore` snapshot from JSON.
    pub fn import_sigma_json(&mut self, json: &str) -> Result<(), JsValue> {
        self.inner
            .import_sigma_json(json)
            .map_err(|e| arrival_err_to_js(&e))
    }

    /// Evaluate a closed pure wire lambda hermetically in a disposable `WireScratchArena`
    /// with zero `SigmaStore` emission, promoting only the egress value into `SessionSlab`.
    #[wasm_bindgen(js_name = "hermeticApplyWire")]
    pub fn hermetic_apply_wire(
        &mut self,
        wire_expr: &str,
        ingress_json: JsValue,
        opts_json: JsValue,
    ) -> Result<JsValue, JsValue> {
        let ingress: BTreeMap<String, JsonValue> = from_js_opt(ingress_json)?.unwrap_or_default();
        let opts: HermeticApplyOptionsJson = from_js_opt(opts_json)?.unwrap_or_default();
        let val = self
            .inner
            .hermetic_apply_wire(wire_expr, &ingress, opts)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&val)
    }

    /// Start a `playback -> live` resume execution against `SigmaStore` for `region_id`.
    #[wasm_bindgen(js_name = "startResumeExec")]
    pub fn start_resume_exec(
        &mut self,
        source: &str,
        region_id: &str,
        opts_json: JsValue,
    ) -> Result<JsValue, JsValue> {
        let opts: ExecOptionsJson = from_js_opt(opts_json)?.unwrap_or_default();
        let outcome = self
            .inner
            .start_resume_exec(source, region_id, opts)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Commit a live host call result (with optional provenance `stamp_ids`) to `SigmaStore`
    /// and continue the active `resumeExec` session.
    #[wasm_bindgen(js_name = "commitResumeLiveCall")]
    pub fn commit_resume_live_call(
        &mut self,
        value_json: JsValue,
        stamp_ids: Option<Vec<u32>>,
    ) -> Result<JsValue, JsValue> {
        let value: JsonValue = from_js_opt(value_json)?.unwrap_or(JsonValue::Null);
        let outcome = self
            .inner
            .commit_resume_live_call(&value, stamp_ids)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Commit a live host call failure (`raised = true`) to `SigmaStore` and continue
    /// the active `resumeExec` session.
    #[wasm_bindgen(js_name = "commitResumeLiveError")]
    pub fn commit_resume_live_error(
        &mut self,
        code: &str,
        message: &str,
    ) -> Result<JsValue, JsValue> {
        let outcome = self
            .inner
            .commit_resume_live_error(code, message)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&outcome)
    }

    /// Replay `source` strictly against the recorded `SigmaStore` stream for `region_id`,
    /// returning `{ values, extDegraded, degradedExtensions, replayedCount, liveCount }`.
    pub fn replay_from_sigma(
        &self,
        source: &str,
        region_id: &str,
        opts_json: JsValue,
    ) -> Result<JsValue, JsValue> {
        let opts: ReplayOptionsJson = from_js_opt(opts_json)?.unwrap_or_default();
        let res = self
            .inner
            .replay_from_sigma(source, region_id, opts)
            .map_err(|e| arrival_err_to_js(&e))?;
        to_js(&res)
    }
}

/// Incremental red-green semantic model wrapping `SchemeSemanticModel` and Mercury.
#[wasm_bindgen]
pub struct WasmSemanticModel {
    inner: SchemeSemanticModel,
}

#[wasm_bindgen]
impl WasmSemanticModel {
    /// Construct a new semantic model. When `manifest_json` is null/undefined, defaults
    /// to `base_roster_manifest()`.
    #[wasm_bindgen(constructor)]
    pub fn new(source: &str, manifest_json: JsValue) -> Result<WasmSemanticModel, JsValue> {
        let manifest: CapabilityManifest = match from_js_opt(manifest_json)? {
            Some(m) => m,
            None => base_roster_manifest(),
        };
        Ok(Self {
            inner: SchemeSemanticModel::new(source, manifest),
        })
    }

    /// Incrementally update the program source using red-green per-form content hashes.
    pub fn set_source(&mut self, source: &str) {
        self.inner.set_source(source);
    }

    /// Return `{ hits, misses, earlyCutoffs, ... }` cache telemetry.
    pub fn view_stats(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.view_stats())
    }

    /// Run eslint-style static validation over the current program.
    pub fn validate_program(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.validate_program())
    }

    /// Run the Layer S/Σ oracle prefix scan against the model's active manifest.
    pub fn scan_oracle_prefix(&self, prefix: &str) -> Result<JsValue, JsValue> {
        to_js(&self.inner.scan_oracle_prefix(prefix))
    }

    /// Build the prospective whole-program wireframe graph.
    pub fn wireframe_program(&self) -> Result<JsValue, JsValue> {
        to_js(&self.inner.wireframe_program())
    }

    /// Compile the semantic model to TypeScript/JS using Mercury (`register`: `"run"` | `"read"`),
    /// with optional external `TypeFacts` map keyed by numeric `NodeId` (string or number keys).
    pub fn compile_ts(
        &self,
        register: &str,
        type_facts_json: JsValue,
    ) -> Result<JsValue, JsValue> {
        let reg = parse_compile_register(register)?;
        let facts_opt: Option<BTreeMap<String, TypeFacts>> = from_js_opt(type_facts_json)?;
        let output = match facts_opt {
            None => compile_model(&self.inner, reg),
            Some(raw_map) => {
                let mut facts = BTreeMap::new();
                for (k, v) in raw_map {
                    let node_id = k.parse::<u32>().map_err(|_| {
                        err_js(
                            "E-INVALID-NODE-ID",
                            format!("type_facts key '{k}' must be an unsigned integer NodeId"),
                        )
                    })?;
                    facts.insert(NodeId(node_id), v);
                }
                compile_model_with_facts(&self.inner, reg, &facts)
            }
        };
        to_js(&output)
    }

    /// Emit virtual TypeScript for LSP/tsc type checking (Law V, no async/await).
    pub fn emit_virtual_ts(&self) -> Result<JsValue, JsValue> {
        to_js(&emit_virtual_ts(&self.inner))
    }
}

fn parse_compile_register(register: &str) -> Result<CompileRegister, JsValue> {
    match register {
        "run" => Ok(CompileRegister::Run),
        "read" => Ok(CompileRegister::Read),
        other => Err(err_js(
            "E-INVALID-REGISTER",
            format!("invalid compile register '{other}'; expected 'run' or 'read'"),
        )),
    }
}

/// Parse Scheme source into lossless `__sv`-tagged boxed wire datums carrying exact UTF-16 spans.
fn parse_program_boxed_json(source: &str, strict: bool) -> Result<Vec<JsonValue>, WasmErrorJson> {
    let mut arena = ValueArena::new();
    let exts = ExtensionRegistry::new();
    let opts = ReadOptions {
        strict,
        ..ReadOptions::default()
    };
    let forms = read_program_with_options(source, &mut arena, &opts)
        .map_err(|e| WasmErrorJson::from_arrival(&e))?;
    Ok(forms
        .into_iter()
        .map(|id| value_to_boxed_wire_json_opts(&arena, &exts, id, true, false, &[], None, None))
        .collect())
}

/// Parse Scheme source into lossless boxed wire datums with exact UTF-16 `[start, end]` spans.
#[wasm_bindgen(js_name = "parseProgramBoxed")]
pub fn wasm_parse_program_boxed(source: &str, strict: bool) -> Result<JsValue, JsValue> {
    match parse_program_boxed_json(source, strict) {
        Ok(values) => to_js(&values),
        Err(err_json) => Err(to_js(&err_json)?),
    }
}

/// Return the merged static `CapabilityManifest` covering all of `BASE_ROSTER`.
#[wasm_bindgen(js_name = "baseRosterManifest")]
pub fn wasm_base_roster_manifest() -> Result<JsValue, JsValue> {
    to_js(&base_roster_manifest())
}

/// Return the names of all 34 `BASE_ROSTER` capabilities in C3 linearization order.
#[wasm_bindgen(js_name = "listBaseCapabilityNames")]
pub fn wasm_list_base_capability_names() -> Result<JsValue, JsValue> {
    to_js(&list_base_capability_names())
}

/// Return the JSON Schema metadata for a named core capability, or `undefined` if unknown.
#[wasm_bindgen(js_name = "getCapabilityMetadata")]
pub fn wasm_get_capability_metadata(name: &str) -> Result<JsValue, JsValue> {
    match get_capability_metadata(name) {
        Some(value) => to_js(value),
        None => Ok(JsValue::UNDEFINED),
    }
}

/// Run the standalone Layer S/Σ oracle prefix scan with zero `WasmSemanticModel` allocation.
#[wasm_bindgen(js_name = "scanOraclePrefix")]
pub fn wasm_scan_oracle_prefix(prefix: &str, manifest_json: JsValue) -> Result<JsValue, JsValue> {
    let manifest: Option<CapabilityManifest> = from_js_opt(manifest_json)?;
    to_js(&scan_oracle_prefix(prefix, manifest.as_ref()))
}

/// Losslessly encode any Scheme identifier into a valid JS/TS identifier.
#[wasm_bindgen(js_name = "encodeSchemeIdent")]
pub fn wasm_encode_scheme_ident(name: &str) -> String {
    encode_scheme_ident(name)
}

/// Losslessly decode an encoded JS/TS identifier back into its Scheme identifier.
#[wasm_bindgen(js_name = "decodeSchemeIdent")]
pub fn wasm_decode_scheme_ident(ident: &str) -> Result<String, JsValue> {
    decode_scheme_ident(ident).map_err(|e| err_js("E-IDENT-DECODE", e.to_string()))
}

/// Build a minimal closed runnable Scheme slice for `output_expr` (or the last non-define form).
#[wasm_bindgen(js_name = "buildSlice")]
pub fn wasm_build_slice(source: &str, output_expr: Option<String>) -> Result<JsValue, JsValue> {
    let slice =
        build_slice(source, output_expr.as_deref()).map_err(|e| err_js(&e.code, e.message))?;
    to_js(&slice)
}

/// Fuse a static prospective `WireframeProgram` with a retrospective `SigmaStore` snapshot.
#[wasm_bindgen(js_name = "wireframeToFlowGraph")]
pub fn wasm_wireframe_to_flow_graph(
    source: &str,
    manifest_json: JsValue,
    sigma_json: &str,
) -> Result<JsValue, JsValue> {
    let manifest: CapabilityManifest = match from_js_opt(manifest_json)? {
        Some(m) => m,
        None => base_roster_manifest(),
    };
    let sm = SchemeSemanticModel::new(source, manifest);
    let wf = sm.wireframe_program();
    let sigma = SigmaStore::from_json(sigma_json)
        .map_err(|e| err_js("E-SIGMA-DESERIALIZE", e.to_string()))?;
    to_js(&wireframe_to_flow_graph(&wf, &sigma))
}

/// Compute optimal top-down SLP/MDL collapse decisions over a laminar candidate box forest.
#[wasm_bindgen(js_name = "collapseMdl")]
pub fn wasm_collapse_mdl(forest_json: JsValue, lambda: f64) -> Result<JsValue, JsValue> {
    let forest: Vec<CandidateBox> = from_js_opt(forest_json)?.unwrap_or_default();
    to_js(&collapse_mdl(&forest, lambda))
}

/// Strip `[fork_ord, PARALLEL_BRANCH_MARKER, branch_idx]` segments from a canonical JSON ordinal path.
#[wasm_bindgen(js_name = "stripBranchTrackSegments")]
pub fn wasm_strip_branch_track_segments(path: &str) -> String {
    let Ok(segments) = serde_json::from_str::<Vec<i32>>(path) else {
        return path.to_string();
    };
    strip_branch_track_segments(&OrdinalPath(segments)).canonical_key()
}

/// Check every leaf of `value_json` against recorded mints in `sigma_json` for `region_id`.
#[wasm_bindgen(js_name = "groundingVerdictFromSigma")]
pub fn wasm_grounding_verdict_from_sigma(
    sigma_json: &str,
    region_id: &str,
    value_json: JsValue,
    prov_ids: Vec<u32>,
) -> Result<JsValue, JsValue> {
    let sigma = SigmaStore::from_json(sigma_json)
        .map_err(|e| err_js("E-SIGMA-DESERIALIZE", e.to_string()))?;
    let value: JsonValue = from_js_opt(value_json)?.unwrap_or(JsonValue::Null);
    let mut table = ProvTable::new();
    let prov_id = table.from_members(prov_ids);
    let verdict = grounding_verdict_from_sigma(
        &value,
        prov_id,
        &table,
        &sigma,
        &RegionId::new(region_id),
    );
    to_js(&verdict)
}

/// Statically analyze a capability's `symbol.define` / `symbol.defineSyntax` declarations
/// (parse, FV locality, eager forward-ref, wireframe membership, transitive effectfulness,
/// contract purity, and callback purity).
#[wasm_bindgen(js_name = "analyzeCapabilityDefines")]
pub fn wasm_analyze_capability_defines(input: JsValue) -> Result<JsValue, JsValue> {
    let parsed: AnalyzeCapabilityDefinesInput = serde_wasm_bindgen::from_value(input)
        .map_err(|e| JsValue::from_str(&format!("invalid analyzeCapabilityDefines input: {e}")))?;
    let output = analyze_capability_defines(&parsed);
    to_js(&output)
}

// ---------------------------------------------------------------------------
// Native unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn session_runs_stdlib_macros_and_multiturn_defines() {
        let mut session = EngineSessionCore::new(vec![], vec![], None).expect("init session");

        let out1 = session
            .start_exec(
                "(define base 10) (-> base (+ 5) (* 2))",
                ExecOptionsJson::default(),
            )
            .expect("exec turn 1");
        match out1 {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values, vec![json!(30)]);
            }
            other => panic!("expected Done, got {other:?}"),
        }

        let out2 = session
            .start_exec("(+ base 12)", ExecOptionsJson::default())
            .expect("exec turn 2");
        match out2 {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values, vec![json!(22)]);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn session_supports_overridable_and_schema() {
        let mut params = HashMap::new();
        params.insert("threshold".to_string(), json!(42));
        let mut session = EngineSessionCore::new(vec![], vec![], Some(params)).expect("init");

        let out = session
            .start_exec(
                "(define/overridable threshold (s/number) 7) (define/overridable label (s/string) \"def\") (list threshold label)",
                ExecOptionsJson::default(),
            )
            .expect("exec overridable");
        match out {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values, vec![json!([42, "def"])]);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn session_host_yield_resume_error_guard_and_read_field_cache() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/host".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![
                HostFnSpecJson {
                    host_fn_id: 1,
                    name: "fetch-item".to_string(),
                    min_arity: 1,
                    max_arity: Some(1),
                    is_rosetta: true,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
                HostFnSpecJson {
                    host_fn_id: 2,
                    name: "fail-op".to_string(),
                    min_arity: 0,
                    max_arity: Some(0),
                    is_rosetta: false,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
            ],
            doors: vec![],
            keywords: vec![],
        }];

        let mut session = EngineSessionCore::new(caps, vec![], None).expect("init");

        // YieldHostCall -> resume with HostHandle -> YieldReadField -> cached second read.
        let step1 = session
            .start_exec(
                "(let ((obj (fetch-item \"abc\"))) (list (:score obj) (:score obj)))",
                ExecOptionsJson::default(),
            )
            .expect("start");
        match step1 {
            StepOutcomeJson::YieldHostCall {
                host_fn_id,
                args,
                is_rosetta,
                ..
            } => {
                assert_eq!(host_fn_id, 1);
                assert_eq!(args, vec![json!("abc")]);
                assert!(is_rosetta);
            }
            other => panic!("expected YieldHostCall, got {other:?}"),
        }

        let handle_json = json!({
            "__hostHandle": {
                "realmId": 1,
                "handleId": 99,
                "originId": 500,
                "kind": "object"
            }
        });
        let step2 = session
            .resume_with_value(&handle_json, None, Some(7), None)
            .expect("resume handle");
        match step2 {
            StepOutcomeJson::YieldReadField { handle, key, .. } => {
                assert_eq!(handle.realm_id, 1);
                assert_eq!(handle.handle_id, 99);
                assert_eq!(handle.origin_id, 500);
                assert_eq!(key, "score");
            }
            other => panic!("expected YieldReadField, got {other:?}"),
        }

        let step3 = session
            .resume_with_value(&json!(88), None, None, None)
            .expect("resume field");
        match step3 {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values, vec![json!([88, 88])]);
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // resume_with_error caught by Scheme guard.
        let err_step1 = session
            .start_exec(
                "(guard (e (#t (:code e))) (fail-op))",
                ExecOptionsJson::default(),
            )
            .expect("start guard");
        assert!(matches!(
            err_step1,
            StepOutcomeJson::YieldHostCall { host_fn_id: 2, .. }
        ));
        let err_step2 = session
            .resume_with_error("E-BOOM", "host exploded", None)
            .expect("resume error");
        match err_step2 {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values, vec![json!("E-BOOM")]);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn value_extensions_propagate_and_round_trip_through_sigma_replay() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/ext".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![
                HostFnSpecJson {
                    host_fn_id: 1,
                    name: "judge".to_string(),
                    min_arity: 0,
                    max_arity: Some(0),
                    is_rosetta: false,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
                HostFnSpecJson {
                    host_fn_id: 2,
                    name: "path".to_string(),
                    min_arity: 0,
                    max_arity: Some(0),
                    is_rosetta: false,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
            ],
            doors: vec![],
            keywords: vec![],
        }];
        let exts = vec![
            ValueExtensionSpecJson {
                name: "JevBool".to_string(),
                base_type: BaseType::Bool,
                propagation: ExtensionPropagationJson::ProbabilisticBool,
            },
            ValueExtensionSpecJson {
                name: "FilePath".to_string(),
                base_type: BaseType::String,
                propagation: ExtensionPropagationJson::DropOnDerive,
            },
        ];

        let program = "(list (not (judge)) (string-append (path) \"/a\"))";
        let mut live = EngineSessionCore::new(caps.clone(), exts.clone(), None).expect("live");
        let exec_opts = ExecOptionsJson {
            region_id: Some("reg-1".to_string()),
            ..Default::default()
        };

        let s1 = live.start_exec(program, exec_opts).expect("start");
        assert!(matches!(s1, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));
        let s2 = live
            .resume_with_value(
                &json!({
                    "value": true,
                    "ext": {
                        "typeName": "JevBool",
                        "payload": { "confidence": 0.9, "p": 0.9 }
                    }
                }),
                None,
                None,
                None,
            )
            .expect("resume judge");
        assert!(matches!(s2, StepOutcomeJson::YieldHostCall { host_fn_id: 2, .. }));
        let s3 = live
            .resume_with_value(
                &json!("/root"),
                Some(&json!({ "typeName": "FilePath", "payload": { "verified": true } })),
                None,
                None,
            )
            .expect("resume path");
        match s3 {
            StepOutcomeJson::Done { values, .. } => {
                let arr = values[0].as_array().expect("list array");
                assert_eq!(arr[0]["value"], json!(false));
                assert_eq!(arr[0]["ext"]["typeName"], json!("JevBool"));
                assert_eq!(arr[0]["ext"]["payload"]["negated"], json!(true));
                // DropOnDerive stripped FilePath on string-append.
                assert_eq!(arr[1], json!("/root/a"));
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // Export Sigma -> import into fresh session WITH extensions -> replay preserves JevBool.
        let sigma_json = live.export_sigma_json().expect("export sigma");
        let mut replay_ok = EngineSessionCore::new(caps.clone(), exts, None).expect("replay ok");
        replay_ok.import_sigma_json(&sigma_json).expect("import");
        let rep1 = replay_ok
            .replay_from_sigma(program, "reg-1", ReplayOptionsJson::default())
            .expect("replay");
        assert!(!rep1.ext_degraded);
        assert!(rep1.degraded_extensions.is_empty());
        assert_eq!(rep1.replayed_count, 2);
        let arr = rep1.values[0].as_array().expect("replayed list");
        assert_eq!(arr[0]["value"], json!(false));
        assert_eq!(arr[0]["ext"]["typeName"], json!("JevBool"));
        assert_eq!(arr[0]["ext"]["payload"]["negated"], json!(true));
        assert_eq!(arr[1], json!("/root/a"));

        // Replay in session WITHOUT extensions degrades honestly.
        let mut replay_deg = EngineSessionCore::new(caps, vec![], None).expect("replay deg");
        replay_deg.import_sigma_json(&sigma_json).expect("import");
        let rep2 = replay_deg
            .replay_from_sigma(program, "reg-1", ReplayOptionsJson::default())
            .expect("replay degraded");
        assert!(rep2.ext_degraded);
        assert_eq!(rep2.degraded_extensions.len(), 2);
        assert_eq!(rep2.values, vec![json!([false, "/root/a"])]);
    }

    #[test]
    fn dispose_blocks_subsequent_operations() {
        let mut session = EngineSessionCore::new(vec![], vec![], None).expect("init");
        session.dispose();
        let err = session
            .start_exec("(+ 1 2)", ExecOptionsJson::default())
            .expect_err("should fail after dispose");
        assert_eq!(err.code(), "E-RUN-DISPOSED");
    }

    #[test]
    fn semantic_model_and_static_exports_work() {
        let manifest = base_roster_manifest();
        let mut sm = SchemeSemanticModel::new("(define a (+ 1 2))\n(define b (+ 3 4))\n(car xs)", manifest);
        let _ = sm.validate_program();
        sm.reset_view_stats();
        sm.set_source("(define a (+ 1 2))\n(define b (+ 30 40))\n(car xs)");
        let _ = sm.validate_program();
        assert!(sm.view_stats().hits >= 1);

        let run_out = compile_model(&sm, CompileRegister::Run);
        let read_out = compile_model(&sm, CompileRegister::Read);
        assert!(run_out.code.contains("car(xs)"));
        assert!(read_out.code.contains("xs[0]"));

        let vt = emit_virtual_ts(&sm);
        assert!(!vt.code.contains("async"));

        let sched = arrival_provenance::revolve_plan(16, 3);
        assert_eq!(sched.steps, 16);
        assert_eq!(sched.checkpoints, 3);
        assert!(sched.max_recompute_steps < sched.naive_recompute_steps);

        let enc = encode_scheme_ident("string->number");
        assert_eq!(decode_scheme_ident(&enc).unwrap(), "string->number");
    }

    #[test]
    fn cached_base_template_preserves_session_isolation() {
        let mut s1 = EngineSessionCore::new(vec![], vec![], None).expect("s1");
        let mut s2 = EngineSessionCore::new(vec![], vec![], None).expect("s2");

        let out1 = s1
            .start_exec("(define secret 1234) secret", ExecOptionsJson::default())
            .expect("s1 exec");
        assert!(matches!(out1, StepOutcomeJson::Done { values, .. } if values == vec![json!(1234)]));

        let out2 = s2
            .start_exec("secret", ExecOptionsJson::default())
            .expect("s2 exec");
        assert!(matches!(out2, StepOutcomeJson::Error { .. }));

        // Session 3 can independently define `secret` with a different value.
        let mut s3 = EngineSessionCore::new(vec![], vec![], None).expect("s3");
        let out3 = s3
            .start_exec("(define secret 99) (+ secret 1)", ExecOptionsJson::default())
            .expect("s3 exec");
        assert!(matches!(out3, StepOutcomeJson::Done { values, .. } if values == vec![json!(100)]));

        // Verify hot-loop evaluation through cached session.
        let mut fa: i64 = 0;
        let mut fb: i64 = 1;
        for _ in 0..50_000 {
            let next = (fa + fb) % 1_000_000_007;
            fa = fb;
            fb = next;
        }
        let fib = s3
            .start_exec(
                "(let loop ((n 50000) (a 0) (b 1)) (if (= n 0) a (loop (- n 1) b (modulo (+ a b) 1000000007))))",
                ExecOptionsJson::default(),
            )
            .expect("fib 50k");
        assert!(matches!(fib, StepOutcomeJson::Done { values, .. } if values == vec![json!(fa)]));

        let hof = s3
            .start_exec(
                "(let ((xs (iota 1000 1))) (fold + 0 (map (lambda (x) (* x 3)) (filter even? xs))))",
                ExecOptionsJson::default(),
            )
            .expect("hof pipeline");
        // sum of 2..=1000 step 2 is 500 * 501 = 250500; * 3 = 751500
        assert!(matches!(hof, StepOutcomeJson::Done { values, .. } if values == vec![json!(751500)]));
    }

    #[test]
    fn host_cap_overriding_base_symbol_falls_back_cleanly() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/override".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![HostFnSpecJson {
                host_fn_id: 77,
                name: "even?".to_string(),
                min_arity: 1,
                max_arity: Some(1),
                is_rosetta: false,
                out_of_time: false,
                prelude_only: false,
                manifest: None,
            }],
            doors: vec![],
            keywords: vec![],
        }];
        let mut session = EngineSessionCore::new(caps, vec![], None).expect("override init");
        let step = session
            .start_exec("(even? 4)", ExecOptionsJson::default())
            .expect("override exec");
        assert!(matches!(
            step,
            StepOutcomeJson::YieldHostCall { host_fn_id: 77, .. }
        ));
    }

    #[test]
    fn host_proc_yields_dedicated_call_without_colliding_with_host_fn_zero() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/collide".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![
                HostFnSpecJson {
                    host_fn_id: 0,
                    name: "cap-zero".to_string(),
                    min_arity: 0,
                    max_arity: Some(0),
                    is_rosetta: false,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
                HostFnSpecJson {
                    host_fn_id: 1,
                    name: "get-cb".to_string(),
                    min_arity: 0,
                    max_arity: Some(0),
                    is_rosetta: true,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
            ],
            doors: vec![],
            keywords: vec![],
        }];
        let mut session = EngineSessionCore::new(caps, vec![], None).expect("init");

        // Capability host_fn_id: 0 still yields YieldHostCall.
        let cap_step = session
            .start_exec("(cap-zero)", ExecOptionsJson::default())
            .expect("cap-zero");
        assert!(matches!(
            cap_step,
            StepOutcomeJson::YieldHostCall { host_fn_id: 0, .. }
        ));
        let cap_done = session
            .resume_with_value(&json!(999), None, None, None)
            .expect("resume cap");
        assert!(matches!(cap_done, StepOutcomeJson::Done { values, .. } if values == vec![json!(999)]));

        // HostProc with realm_id: 1, handle_id: 0 yields YieldHostProcCall (never collides with host_fn_id: 0).
        let s1 = session
            .start_exec("(let ((cb (get-cb))) (list (procedure? cb) (cb 10 20)))", ExecOptionsJson::default())
            .expect("start host proc");
        assert!(matches!(s1, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));

        let cb_handle = json!({
            "__hostHandle": {
                "realmId": 1,
                "handleId": 0,
                "originId": 1,
                "kind": "proc"
            }
        });
        let s2 = session
            .resume_with_value(&cb_handle, None, None, None)
            .expect("resume cb");
        match &s2 {
            StepOutcomeJson::YieldHostProcCall {
                realm_id,
                handle_id,
                args,
                ..
            } => {
                assert_eq!(*realm_id, 1);
                assert_eq!(*handle_id, 0);
                assert_eq!(args, &vec![json!(10), json!(20)]);
            }
            other => panic!("expected YieldHostProcCall, got {other:?}"),
        }
        let wire = serde_json::to_value(&s2).expect("serialize");
        assert_eq!(wire["kind"], json!("yieldHostProcCall"));
        assert_eq!(wire["realmId"], json!(1));
        assert_eq!(wire["handleId"], json!(0));

        let s3 = session
            .resume_with_value(&json!(30), None, None, None)
            .expect("resume proc result");
        assert!(matches!(s3, StepOutcomeJson::Done { values, .. } if values == vec![json!([true, 30])]));

        // Error returned from HostProc is catchable by Scheme guard.
        let e1 = session
            .start_exec("(guard (e (#t (:code e))) ((get-cb) 1))", ExecOptionsJson::default())
            .expect("start guard");
        assert!(matches!(e1, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));
        let e2 = session
            .resume_with_value(&cb_handle, None, None, None)
            .expect("resume cb");
        assert!(matches!(e2, StepOutcomeJson::YieldHostProcCall { realm_id: 1, handle_id: 0, .. }));
        let e3 = session
            .resume_with_error("E-CB-FAIL", "callback boom", None)
            .expect("resume err");
        assert!(matches!(e3, StepOutcomeJson::Done { values, .. } if values == vec![json!("E-CB-FAIL")]));
    }

    #[test]
    fn session_per_form_results_matches_ts_exec_contract() {
        let mut session = EngineSessionCore::new(vec![], vec![], None).expect("init");
        let per_form = ExecOptionsJson {
            per_form_results: true,
            ..Default::default()
        };

        let out = session
            .start_exec("(define x 10) (+ x 5)", per_form.clone())
            .expect("per-form");
        match out {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values, vec![json!({ "__void": true }), json!(15)]);
            }
            other => panic!("expected Done, got {other:?}"),
        }

        let begin_out = session
            .start_exec("(begin (define y 2) (+ y 3)) (+ y 10)", per_form.clone())
            .expect("begin per-form");
        match begin_out {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values, vec![json!(5), json!(12)]);
            }
            other => panic!("expected Done, got {other:?}"),
        }

        let empty_out = session.start_exec("", per_form).expect("empty per-form");
        match empty_out {
            StepOutcomeJson::Done { values, .. } => {
                assert!(values.is_empty());
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // Default mode stays backwards-compatible (returns only the final value).
        let compat_out = session
            .start_exec("(define z 4) (+ z 6)", ExecOptionsJson::default())
            .expect("compat");
        match compat_out {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values, vec![json!(10)]);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn boxed_wire_encoding_preserves_exact_types_and_cycles() {
        let mut session = EngineSessionCore::new(vec![], vec![], None).expect("init");
        let opts = ExecOptionsJson {
            per_form_results: true,
            boxed_results: true,
            ..Default::default()
        };

        let out = session
            .start_exec(
                "(/ 1 3) '(1 . 2) #(1 2) '(1 2) 'foo :foo \"foo\" #\\a #u8(1 2) {:a 1} (if #f #f) '()",
                opts,
            )
            .expect("boxed exec");
        match out {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(
                    values,
                    vec![
                        json!({ "__sv": "exact", "n": 1, "d": 3 }),
                        json!({
                            "__sv": "pair",
                            "car": { "__sv": "exact", "n": 1, "d": 1 },
                            "cdr": { "__sv": "exact", "n": 2, "d": 1 },
                        }),
                        json!({
                            "__sv": "vector",
                            "v": [
                                { "__sv": "exact", "n": 1, "d": 1 },
                                { "__sv": "exact", "n": 2, "d": 1 },
                            ],
                        }),
                        json!({
                            "__sv": "pair",
                            "car": { "__sv": "exact", "n": 1, "d": 1 },
                            "cdr": {
                                "__sv": "pair",
                                "car": { "__sv": "exact", "n": 2, "d": 1 },
                                "cdr": { "__sv": "nil" },
                            },
                        }),
                        json!({ "__sv": "symbol", "v": "foo" }),
                        json!({ "__sv": "keyword", "v": "foo" }),
                        json!({ "__sv": "string", "v": "foo" }),
                        json!({ "__sv": "char", "v": 97 }),
                        json!({ "__sv": "bytevector", "v": [1, 2] }),
                        json!({
                            "__sv": "dict",
                            "entries": [[
                                { "__sv": "keyword", "v": "a" },
                                { "__sv": "exact", "n": 1, "d": 1 },
                            ]],
                        }),
                        json!({ "__sv": "void" }),
                        json!({ "__sv": "nil" }),
                    ]
                );
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // Verify special inexact values, EOF, cyclic pair, __proto__ dict, and R7RS error dict directly.
        let mut arena = ValueArena::new();
        let exts = ExtensionRegistry::new();

        let neg_zero = arena.alloc_inexact(AInexact(-0.0));
        assert_eq!(
            value_to_boxed_wire_json(&arena, &exts, neg_zero),
            json!({ "__sv": "inexact", "v": "-0" })
        );
        let nan = arena.alloc_inexact(AInexact(f64::NAN));
        assert_eq!(
            value_to_boxed_wire_json(&arena, &exts, nan),
            json!({ "__sv": "inexact", "v": "NaN" })
        );
        let inf = arena.alloc_inexact(AInexact(f64::INFINITY));
        assert_eq!(
            value_to_boxed_wire_json(&arena, &exts, inf),
            json!({ "__sv": "inexact", "v": "Infinity" })
        );
        let ninf = arena.alloc_inexact(AInexact(f64::NEG_INFINITY));
        assert_eq!(
            value_to_boxed_wire_json(&arena, &exts, ninf),
            json!({ "__sv": "inexact", "v": "-Infinity" })
        );
        let eof = arena.eof();
        assert_eq!(
            value_to_boxed_wire_json(&arena, &exts, eof),
            json!({ "__sv": "eof" })
        );

        let one = arena.alloc_exact(AExact::from_int(1).expect("1"));
        let placeholder = arena.cons(one, arena.nil());
        let cyc = arena.cons(one, placeholder);
        arena.tie_knot(placeholder, cyc);
        let cyc_json = value_to_boxed_wire_json(&arena, &exts, cyc);
        assert_eq!(cyc_json["__sv"], json!("pair"));
        // `tie_knot(placeholder, cyc)` copies `cyc`'s payload onto `placeholder` keeping
        // `placeholder`'s own OriginId, so `cyc.cdr` is the self-looping pair node.
        let loop_node = &cyc_json["cdr"];
        assert_eq!(loop_node["__sv"], json!("pair"));
        let ref_id = loop_node["refId"].clone();
        assert!(ref_id.is_u64());
        assert_eq!(loop_node["cdr"], json!({ "__sv": "cycleRef", "id": ref_id }));

        let proto_key = arena.alloc_string("__proto__");
        let proto_val = arena.alloc_exact(AExact::from_int(42).expect("42"));
        let proto_dict = arena.alloc_dict(&[(proto_key, proto_val)], ValueFlags::NONE);
        assert_eq!(
            value_to_boxed_wire_json(&arena, &exts, proto_dict),
            json!({
                "__sv": "dict",
                "entries": [[
                    { "__sv": "string", "v": "__proto__" },
                    { "__sv": "exact", "n": 42, "d": 1 },
                ]],
            })
        );

        let err_kw = arena.alloc_keyword("error");
        let msg_kw = arena.alloc_keyword("message");
        let irr_kw = arena.alloc_keyword("irritants");
        let msg_v = arena.alloc_string("boom");
        let irr_v = arena.alloc_list(&[one]);
        let err_dict = arena.alloc_dict(
            &[
                (err_kw, arena.bool_val(true)),
                (msg_kw, msg_v),
                (irr_kw, irr_v),
            ],
            ValueFlags::NONE,
        );
        assert_eq!(
            value_to_boxed_wire_json(&arena, &exts, err_dict),
            json!({
                "__sv": "error",
                "message": "boom",
                "irritants": {
                    "__sv": "pair",
                    "car": { "__sv": "exact", "n": 1, "d": 1 },
                    "cdr": { "__sv": "nil" },
                },
            })
        );

        let borrowed_vec = arena.alloc_vector(&[one], ValueFlags::BORROWED_JS_ARRAY);
        assert_eq!(
            value_to_boxed_wire_json(&arena, &exts, borrowed_vec),
            json!({
                "__sv": "vector",
                "v": [{ "__sv": "exact", "n": 1, "d": 1 }],
                "borrowed": true,
            })
        );
    }

    #[test]
    fn exported_scheme_callable_direct_and_reentrant_eval_stack() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/reentrant".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![
                HostFnSpecJson {
                    host_fn_id: 1,
                    name: "outer-call".to_string(),
                    min_arity: 1,
                    max_arity: Some(1),
                    is_rosetta: true,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
                HostFnSpecJson {
                    host_fn_id: 2,
                    name: "inner-hook".to_string(),
                    min_arity: 1,
                    max_arity: Some(1),
                    is_rosetta: true,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
            ],
            doors: vec![],
            keywords: vec![],
        }];
        let mut session = EngineSessionCore::new(caps, vec![], None).expect("init");

        // 1. Direct call of exported Scheme lambda `(lambda (x) (+ x 1))` -> 42.
        let exported = session
            .start_exec("(lambda (x) (+ x 1))", ExecOptionsJson::default())
            .expect("export lambda");
        let handle_id = match exported {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values[0]["__schemeCallable"]["kind"], json!("lambda"));
                values[0]["__schemeCallable"]["handleId"]
                    .as_u64()
                    .expect("handleId") as u32
            }
            other => panic!("expected Done, got {other:?}"),
        };
        let called = session
            .start_call_callable(handle_id, &json!([41]), ExecOptionsJson::default())
            .expect("call lambda");
        assert!(matches!(called, StepOutcomeJson::Done { values, .. } if values == vec![json!(42)]));

        // 2. Re-entrant call: outer YieldHostCall -> inner start_call_callable (which itself
        //    yields YieldHostCall!) -> inner completes and pops -> outer resumes and completes.
        let s1 = session
            .start_exec(
                "(+ 100 (outer-call (lambda (x) (* 2 (inner-hook x)))))",
                ExecOptionsJson::default(),
            )
            .expect("outer start");
        let cb_handle_id = match s1 {
            StepOutcomeJson::YieldHostCall {
                host_fn_id: 1,
                args,
                ..
            } => {
                assert_eq!(args[0]["__schemeCallable"]["kind"], json!("lambda"));
                args[0]["__schemeCallable"]["handleId"]
                    .as_u64()
                    .expect("cb handleId") as u32
            }
            other => panic!("expected outer YieldHostCall, got {other:?}"),
        };
        assert_eq!(session.eval_runs.len(), 1);

        // Re-enter with inner lambda invocation passing 15.
        let s2 = session
            .start_call_callable(cb_handle_id, &json!([15]), ExecOptionsJson::default())
            .expect("inner start");
        assert_eq!(session.eval_runs.len(), 2);
        match s2 {
            StepOutcomeJson::YieldHostCall {
                host_fn_id: 2,
                args,
                ..
            } => {
                assert_eq!(args, vec![json!(15)]);
            }
            other => panic!("expected inner YieldHostCall, got {other:?}"),
        }

        // Resume inner-hook with 21 -> inner lambda computes (* 2 21) = 42 and pops!
        let s3 = session
            .resume_with_value(&json!(21), None, None, None)
            .expect("resume inner");
        assert_eq!(session.eval_runs.len(), 1);
        assert!(matches!(s3, StepOutcomeJson::Done { values, .. } if values == vec![json!(42)]));

        // Resume outer-call with 42 -> outer computes (+ 100 42) = 142 and pops!
        let s4 = session
            .resume_with_value(&json!(42), None, None, None)
            .expect("resume outer");
        assert_eq!(session.eval_runs.len(), 0);
        assert!(matches!(s4, StepOutcomeJson::Done { values, .. } if values == vec![json!(142)]));

        // 3. Re-admission via `__schemeCallableRef` passes the exact ValueId back without double-wrapping.
        let readmit = session
            .start_exec("(lambda (f x) (f x))", ExecOptionsJson::default())
            .expect("export applier");
        let applier_id = match readmit {
            StepOutcomeJson::Done { values, .. } => values[0]["__schemeCallable"]["handleId"]
                .as_u64()
                .expect("applier handleId") as u32,
            other => panic!("expected Done, got {other:?}"),
        };
        let applied = session
            .start_call_callable(
                applier_id,
                &json!([{ "__schemeCallableRef": handle_id }, 99]),
                ExecOptionsJson::default(),
            )
            .expect("readmit call");
        assert!(matches!(applied, StepOutcomeJson::Done { values, .. } if values == vec![json!(100)]));
    }

    #[test]
    fn provenance_analysis_helpers_work() {
        // build_slice
        let src = r#"
            (define unused 999)
            (define (inc x) (+ x 1))
            (define (double x) (* (inc x) 2))
            (double 4)
        "#;
        let slice = build_slice(src, None).expect("build_slice");
        assert!(slice.kept_defines.contains("inc"));
        assert!(slice.kept_defines.contains("double"));
        assert!(!slice.kept_defines.contains("unused"));
        assert!(slice.source.contains("(double 4)"));

        // collapse_mdl
        let forest = vec![CandidateBox {
            id: "loop-1".to_string(),
            box_type: arrival_provenance::FlowBoxType::Loop,
            n: 10.0,
            local_bits: 16.0,
            boundary_ports: 1,
            distinct_shapes: 1,
            force: None,
            children: vec![],
        }];
        let collapsed = collapse_mdl(&forest, 1.0);
        assert!(collapsed.total_bits <= collapsed.raw_bits);
        assert_eq!(
            collapsed.decisions.get("loop-1"),
            Some(&arrival_provenance::CollapseDecision::Collapsed)
        );

        // strip_branch_track_segments
        assert_eq!(
            wasm_strip_branch_track_segments("[0,2,-1,1,3]"),
            "[0,3]"
        );
        assert_eq!(wasm_strip_branch_track_segments("[0,1,2]"), "[0,1,2]");

        // wireframe_to_flow_graph
        let mut manifest = base_roster_manifest();
        manifest.insert(SymbolContractManifest::source_fn("fetch-item", true));
        let sm = SchemeSemanticModel::new("(fetch-item \"a\")", manifest);
        let wf = sm.wireframe_program();
        let mut sigma = SigmaStore::new();
        sigma.append(
            &RegionId::new("r1"),
            ProvenanceRecord::Mint(MintRecord {
                id: RecordId::new(
                    TemplateHash::new("tpl"),
                    OrdinalPath::from([0]),
                    RegionEpoch::new("ep-1"),
                ),
                coordinate: OrdinalPath::from([0]),
                op: "fetch-item".to_string(),
                site_id: None,
                args_hash: "h".to_string(),
                payload: json!({ "ok": true }),
                ext: None,
                raised: false,
                tier: EvidenceTier::Full,
                stamp_ids: Vec::new(),
            }),
        );
        let fg = wireframe_to_flow_graph(&wf, &sigma);
        assert!(!fg.nodes.is_empty());
        assert!(
            fg.nodes
                .iter()
                .any(|n| n.op.as_deref() == Some("fetch-item") && n.mint_count == 1)
        );
    }

    #[test]
    fn start_exec_in_frame_spills_defines_and_macros_standalone_and_reentrantly() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/loader".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![HostFnSpecJson {
                host_fn_id: 1,
                name: "require-mod".to_string(),
                min_arity: 1,
                max_arity: Some(1),
                is_rosetta: false,
                out_of_time: false,
                prelude_only: false,
                manifest: None,
            }],
            doors: vec![],
            keywords: vec![],
        }];
        let mut session = EngineSessionCore::new(caps, vec![], None).expect("init");

        // 1. Standalone spill: define helper + macro, visible in subsequent turn.
        let standalone = session
            .start_exec_in_frame(
                "(define-syntax-rule (add-one x) (+ x 1)) (define (base-fn x) (+ x 10))",
                ExecOptionsJson::default(),
            )
            .expect("standalone spill");
        assert!(matches!(standalone, StepOutcomeJson::Done { .. }));

        let check1 = session
            .start_exec("(add-one (base-fn 5))", ExecOptionsJson::default())
            .expect("check standalone");
        assert!(matches!(check1, StepOutcomeJson::Done { values, .. } if values == vec![json!(16)]));

        // 2. Re-entrant spill during suspended YieldHostCall.
        let outer = session
            .start_exec(
                "(begin (require-mod \"lib.scm\") (helper 5))",
                ExecOptionsJson::default(),
            )
            .expect("outer start");
        assert!(matches!(
            outer,
            StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }
        ));
        assert_eq!(session.eval_runs.len(), 1);

        let spilled = session
            .start_exec_in_frame(
                "(define helper (lambda (x) (+ x 10)))",
                ExecOptionsJson::default(),
            )
            .expect("reentrant spill");
        assert!(matches!(spilled, StepOutcomeJson::Done { .. }));
        assert_eq!(session.eval_runs.len(), 1);

        let resumed = session
            .resume_with_value(&json!(true), None, None, None)
            .expect("resume outer");
        assert_eq!(session.eval_runs.len(), 0);
        assert!(matches!(resumed, StepOutcomeJson::Done { values, .. } if values == vec![json!(15)]));

        // Subsequent turn also sees `helper` because spilled define was adopted into outer's turn.
        let after = session
            .start_exec("(helper 20)", ExecOptionsJson::default())
            .expect("after turn");
        assert!(matches!(after, StepOutcomeJson::Done { values, .. } if values == vec![json!(30)]));
    }

    #[test]
    fn parse_program_boxed_preserves_spans_and_all_datum_types() {
        let forms = parse_program_boxed_json(
            r#"1/3 (1 . 2) #0=(1 . #0#) {:a 1 b: 2 "c" 3} #(1 2) [3 4] :kw foo "😀" 42"#,
            false,
        )
        .expect("parse_program_boxed_json");
        assert_eq!(forms.len(), 10);

        assert_eq!(forms[0]["__sv"], json!("exact"));
        assert_eq!(forms[0]["n"], json!(1));
        assert_eq!(forms[0]["d"], json!(3));
        assert_eq!(forms[0]["span"], json!([0, 3]));

        // Dotted pair
        assert_eq!(forms[1]["__sv"], json!("pair"));
        assert_eq!(forms[1]["car"]["n"], json!(1));
        assert_eq!(forms[1]["cdr"]["n"], json!(2));
        assert_eq!(forms[1]["span"], json!([4, 11]));

        // Cyclic pair #0=(1 . #0#)
        let cyc_ref = forms[2]["refId"].clone();
        assert!(cyc_ref.is_u64());
        assert_eq!(forms[2]["cdr"], json!({ "__sv": "cycleRef", "id": cyc_ref }));

        // Dict literal with suffix-colon key flipped to keyword
        assert_eq!(forms[3]["__sv"], json!("dict"));
        assert_eq!(forms[3]["dictLiteral"], json!(true));
        assert_eq!(forms[3]["entries"][0][0]["__sv"], json!("keyword"));
        assert_eq!(forms[3]["entries"][0][0]["v"], json!("a"));
        assert_eq!(forms[3]["entries"][1][0]["__sv"], json!("keyword"));
        assert_eq!(forms[3]["entries"][1][0]["v"], json!("b"));
        assert_eq!(forms[3]["entries"][2][0]["__sv"], json!("string"));
        assert_eq!(forms[3]["entries"][2][0]["v"], json!("c"));
        assert!(forms[3]["entries"][2][0]["span"].is_array());

        // #(...) vs [...] evalElements
        assert_eq!(forms[4]["__sv"], json!("vector"));
        assert!(forms[4].get("evalElements").is_none());
        assert_eq!(forms[5]["__sv"], json!("vector"));
        assert_eq!(forms[5]["evalElements"], json!(true));

        // Keyword & symbol
        assert_eq!(forms[6]["__sv"], json!("keyword"));
        assert_eq!(forms[6]["v"], json!("kw"));
        assert_eq!(forms[7]["__sv"], json!("symbol"));
        assert_eq!(forms[7]["v"], json!("foo"));

        // UTF-16 surrogate pair span for emoji before 42
        let emoji_span = forms[8]["span"].as_array().expect("emoji span");
        let after_span = forms[9]["span"].as_array().expect("42 span");
        assert_eq!(emoji_span[1].as_u64().unwrap() - emoji_span[0].as_u64().unwrap(), 4);
        assert_eq!(after_span[0].as_u64().unwrap(), emoji_span[1].as_u64().unwrap() + 1);

        // Strict mode rejects #void and #null
        assert!(parse_program_boxed_json("#void", true).is_err());
        assert!(parse_program_boxed_json("#null", true).is_err());
        assert!(parse_program_boxed_json("#void", false).is_ok());
        assert!(parse_program_boxed_json("#null", false).is_ok());
    }

    #[test]
    fn hermetic_apply_wire_evaluates_pure_and_rejects_yield() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/hermetic".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![HostFnSpecJson {
                host_fn_id: 1,
                name: "fetch-secret".to_string(),
                min_arity: 0,
                max_arity: Some(0),
                is_rosetta: false,
                out_of_time: false,
                prelude_only: false,
                manifest: None,
            }],
            doors: vec![],
            keywords: vec![],
        }];
        let mut session = EngineSessionCore::new(caps, vec![], None).expect("init");

        let mut ingress = BTreeMap::new();
        ingress.insert("x".to_string(), json!(10));
        ingress.insert("y".to_string(), json!(5));
        let out = session
            .hermetic_apply_wire(
                "(lambda (x y) (+ (* x 2) y))",
                &ingress,
                HermeticApplyOptionsJson::default(),
            )
            .expect("hermetic apply pure");
        assert_eq!(out, json!(25));

        // Non-alphabetical formal parameter order is preserved from the lambda head.
        let mut rev_ingress = BTreeMap::new();
        rev_ingress.insert("b".to_string(), json!(3));
        rev_ingress.insert("a".to_string(), json!(10));
        let rev_out = session
            .hermetic_apply_wire(
                "(lambda (b a) (- a b))",
                &rev_ingress,
                HermeticApplyOptionsJson {
                    boxed_results: true,
                    ..Default::default()
                },
            )
            .expect("hermetic apply reversed params");
        assert_eq!(rev_out, json!({ "__sv": "exact", "n": 7, "d": 1 }));

        // Host calls inside a hermetic wire are rejected with E-HERMETIC-YIELD.
        let mut yield_ingress = BTreeMap::new();
        yield_ingress.insert("x".to_string(), json!(1));
        let err = session
            .hermetic_apply_wire(
                "(lambda (x) (+ x (fetch-secret)))",
                &yield_ingress,
                HermeticApplyOptionsJson::default(),
            )
            .expect_err("expected E-HERMETIC-YIELD");
        assert_eq!(err.code(), "E-HERMETIC-YIELD");
    }

    #[test]
    fn resume_exec_replays_hits_commits_misses_and_preserves_stamps() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/resume".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![
                HostFnSpecJson {
                    host_fn_id: 1,
                    name: "first-op".to_string(),
                    min_arity: 1,
                    max_arity: Some(1),
                    is_rosetta: false,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
                HostFnSpecJson {
                    host_fn_id: 2,
                    name: "second-op".to_string(),
                    min_arity: 1,
                    max_arity: Some(1),
                    is_rosetta: false,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
            ],
            doors: vec![],
            keywords: vec![],
        }];
        let mut session = EngineSessionCore::new(caps, vec![], None).expect("init");

        // Turn 1: record first-op with provenance stamp 101 into SigmaStore.
        let t1 = session
            .start_exec(
                "(first-op \"a\")",
                ExecOptionsJson {
                    region_id: Some("reg-resume".to_string()),
                    prov_armed: true,
                    ..Default::default()
                },
            )
            .expect("turn 1 start");
        assert!(matches!(t1, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));
        let t1_done = session
            .resume_with_value(&json!(10), None, Some(101), None)
            .expect("turn 1 resume");
        assert!(matches!(t1_done, StepOutcomeJson::Done { values, .. } if values == vec![json!(10)]));

        // Turn 2: extended program hits first-op from Sigma and yields live miss on second-op.
        let prog2 = "(list (first-op \"a\") (second-op \"b\"))";
        let r1 = session
            .start_resume_exec(
                prog2,
                "reg-resume",
                ExecOptionsJson {
                    include_prov: true,
                    boxed_results: true,
                    ..Default::default()
                },
            )
            .expect("start resume");
        match r1 {
            ResumeOutcomeJson::YieldLiveHostCall {
                host_fn_id,
                op,
                args,
            } => {
                assert_eq!(host_fn_id, 2);
                assert_eq!(op, "second-op");
                assert_eq!(args, vec![json!("b")]);
            }
            other => panic!("expected YieldLiveHostCall, got {other:?}"),
        }

        let r2 = session
            .commit_resume_live_call(&json!(20), Some(vec![202]))
            .expect("commit second-op");
        match r2 {
            ResumeOutcomeJson::Done {
                values,
                replayed_count,
                live_count,
                ext_degraded,
                ..
            } => {
                assert_eq!(replayed_count, 1);
                assert_eq!(live_count, 1);
                assert!(!ext_degraded);
                assert_eq!(values[0]["__sv"], json!("pair"));
                assert_eq!(values[0]["car"]["prov"], json!([101]));
                assert_eq!(values[0]["cdr"]["car"]["prov"], json!([202]));
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // Turn 3: strict replay_from_sigma hits both crossings with liveCount == 0 and exact stamps.
        let rep = session
            .replay_from_sigma(
                prog2,
                "reg-resume",
                ReplayOptionsJson {
                    boxed_results: true,
                    include_prov: true,
                },
            )
            .expect("strict replay");
        assert_eq!(rep.replayed_count, 2);
        assert_eq!(rep.live_count, 0);
        assert_eq!(
            rep.values,
            vec![json!({
                "__sv": "pair",
                "car": { "__sv": "exact", "n": 10, "d": 1, "prov": [101] },
                "cdr": {
                    "__sv": "pair",
                    "car": { "__sv": "exact", "n": 20, "d": 1, "prov": [202] },
                    "cdr": { "__sv": "nil" },
                },
            })]
        );

        // Derived arithmetic under include_prov propagates the union of stamps across Sigma round-trip.
        let sigma_json = session.export_sigma_json().expect("export sigma");
        let mut restored = EngineSessionCore::new(
            vec![HostCapabilitySpecJson {
                name: "test/resume".to_string(),
                preludes: vec![],
                macro_preludes: vec![],
                host_fns: vec![
                    HostFnSpecJson {
                        host_fn_id: 1,
                        name: "first-op".to_string(),
                        min_arity: 1,
                        max_arity: Some(1),
                        is_rosetta: false,
                        out_of_time: false,
                        prelude_only: false,
                        manifest: None,
                    },
                    HostFnSpecJson {
                        host_fn_id: 2,
                        name: "second-op".to_string(),
                        min_arity: 1,
                        max_arity: Some(1),
                        is_rosetta: false,
                        out_of_time: false,
                        prelude_only: false,
                        manifest: None,
                    },
                ],
                doors: vec![],
                keywords: vec![],
            }],
            vec![],
            None,
        )
        .expect("restored");
        restored.import_sigma_json(&sigma_json).expect("import");
        let sum_rep = restored
            .replay_from_sigma(
                "(+ (first-op \"a\") (second-op \"b\"))",
                "reg-resume",
                ReplayOptionsJson {
                    boxed_results: true,
                    include_prov: true,
                },
            )
            .expect("replay derived sum");
        assert_eq!(sum_rep.replayed_count, 2);
        assert_eq!(sum_rep.live_count, 0);
        assert_eq!(
            sum_rep.values,
            vec![json!({ "__sv": "exact", "n": 30, "d": 1, "prov": [101, 202] })]
        );
    }

    #[test]
    fn boxed_wire_tracks_attestation_drop_on_compute_and_host_handle_prov() {
        let mut session = EngineSessionCore::new(
            vec![HostCapabilitySpecJson {
                name: "test/attest".to_string(),
                preludes: vec![],
                macro_preludes: vec![],
                host_fns: vec![
                    HostFnSpecJson {
                        host_fn_id: 1,
                        name: "src-val".to_string(),
                        min_arity: 0,
                        max_arity: Some(0),
                        is_rosetta: true,
                        out_of_time: false,
                        prelude_only: false,
                        manifest: None,
                    },
                    HostFnSpecJson {
                        host_fn_id: 2,
                        name: "pipe-val".to_string(),
                        min_arity: 0,
                        max_arity: Some(0),
                        is_rosetta: true,
                        out_of_time: false,
                        prelude_only: false,
                        manifest: None,
                    },
                ],
                doors: vec![],
                keywords: vec![],
            }],
            vec![],
            None,
        )
        .expect("session");

        let opts = ExecOptionsJson {
            boxed_results: true,
            include_prov: true,
            prov_armed: true,
            ..Default::default()
        };

        // 1. Source crossing with provenance_point attaches both prov and attested: true.
        let out = session.start_exec("(src-val)", opts.clone()).expect("start");
        assert!(matches!(out, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));
        let done = session
            .resume_with_value(&json!(42), None, Some(77), None)
            .expect("resume src-val");
        match done {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(
                    values[0],
                    json!({ "__sv": "exact", "n": 42, "d": 1, "prov": [77], "attested": true })
                );
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // 2. Derived computation preserves prov but drops attested (drop-on-compute).
        let out = session
            .start_exec("(+ (src-val) 1)", opts.clone())
            .expect("start derived");
        assert!(matches!(out, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));
        let done = session
            .resume_with_value(&json!(42), None, Some(78), None)
            .expect("resume derived");
        match done {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values[0]["prov"], json!([78]));
                assert!(values[0].get("attested").is_none(), "derived value must drop attestation");
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // 3. Pipe crossing without provenance_point does NOT mark attested.
        let out = session.start_exec("(pipe-val)", opts.clone()).expect("start pipe");
        assert!(matches!(out, StepOutcomeJson::YieldHostCall { host_fn_id: 2, .. }));
        let done = session
            .resume_with_value(&json!(99), None, None, None)
            .expect("resume pipe");
        match done {
            StepOutcomeJson::Done { values, .. } => {
                assert!(values[0].get("attested").is_none());
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // 4. Fresh boolean from source crossing is attested; bare literal #t is NOT leaked.
        let out = session
            .start_exec("(list (src-val) #t)", opts.clone())
            .expect("start bool");
        assert!(matches!(out, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));
        let done = session
            .resume_with_value(&json!(true), None, Some(79), None)
            .expect("resume bool");
        match done {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values[0]["car"]["attested"], json!(true));
                assert_eq!(values[0]["car"]["prov"], json!([79]));
                assert!(
                    values[0]["cdr"]["car"].get("attested").is_none(),
                    "bare #t singleton must never be attested"
                );
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // 5. __hostHandle carries both prov and attested when include_prov is true.
        let handle = json!({
            "__hostHandle": { "realmId": 1, "handleId": 7, "originId": 11, "kind": "object" }
        });
        let out = session.start_exec("(src-val)", opts).expect("start handle");
        assert!(matches!(out, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));
        let done = session
            .resume_with_value(&handle, None, Some(80), None)
            .expect("resume handle");
        match done {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values[0]["__hostHandle"], handle["__hostHandle"]);
                assert_eq!(values[0]["prov"], json!([80]));
                assert_eq!(values[0]["attested"], json!(true));
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn yield_host_call_propagates_arg_attested_and_inherits_pluck() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/attest-args".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![
                HostFnSpecJson {
                    host_fn_id: 1,
                    name: "src-val".to_string(),
                    min_arity: 0,
                    max_arity: Some(0),
                    is_rosetta: true,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
                HostFnSpecJson {
                    host_fn_id: 2,
                    name: "sink-fn".to_string(),
                    min_arity: 0,
                    max_arity: None,
                    is_rosetta: true,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
            ],
            doors: vec![],
            keywords: vec![],
        }];
        let mut session = EngineSessionCore::new(caps, vec![], None).expect("session");

        let opts = ExecOptionsJson {
            boxed_results: true,
            include_prov: true,
            prov_armed: true,
            ..Default::default()
        };

        // 1. Direct attested resume (without provenance_point) propagates arg_attested.
        let out = session.start_exec("(sink-fn (src-val) 99)", opts.clone()).expect("start 1");
        assert!(matches!(out, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));
        let out = session
            .resume_with_value_attested(json!(37), None, None, None, true)
            .expect("resume 1");
        match out {
            StepOutcomeJson::YieldHostCall { host_fn_id: 2, arg_attested, .. } => {
                assert_eq!(arg_attested, vec![true, false]);
            }
            other => panic!("expected sink-fn YieldHostCall, got {other:?}"),
        }
        let _ = session.resume_with_value(&json!(null), None, None, None).expect("finish 1");

        // 2. Derived computation drops arg_attested (omitted/empty on wire).
        let out = session.start_exec("(sink-fn (+ (src-val) 1))", opts.clone()).expect("start 2");
        assert!(matches!(out, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));
        let out = session
            .resume_with_value_attested(json!(37), None, None, None, true)
            .expect("resume 2");
        match out {
            StepOutcomeJson::YieldHostCall { host_fn_id: 2, arg_attested, .. } => {
                assert!(arg_attested.is_empty(), "derived arg must not be attested");
            }
            other => panic!("expected sink-fn YieldHostCall, got {other:?}"),
        }
        let _ = session.resume_with_value(&json!(null), None, None, None).expect("finish 2");

        // 3. Dict pluck inherits attestation from an attested dict return.
        let out = session.start_exec("(sink-fn (:price (src-val)))", opts.clone()).expect("start 3");
        assert!(matches!(out, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));
        let out = session
            .resume_with_value_attested(json!({ "price": 42, "ok": true }), None, None, None, true)
            .expect("resume 3");
        match out {
            StepOutcomeJson::YieldHostCall { host_fn_id: 2, arg_attested, .. } => {
                assert_eq!(arg_attested, vec![true]);
            }
            other => panic!("expected sink-fn YieldHostCall, got {other:?}"),
        }
        let _ = session.resume_with_value(&json!(null), None, None, None).expect("finish 3");

        // 4. HostObject YieldReadField pluck inherits attestation from parent handle.
        let handle = json!({
            "__hostHandle": { "realmId": 1, "handleId": 9, "originId": 12, "kind": "object" }
        });
        let out = session.start_exec("(sink-fn (:price (src-val)))", opts.clone()).expect("start 4");
        assert!(matches!(out, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));
        let out = session
            .resume_with_value_attested(handle, None, None, None, true)
            .expect("resume handle 4");
        assert!(matches!(out, StepOutcomeJson::YieldReadField { key, .. } if key == "price"));
        let out = session
            .resume_with_value(&json!(55), None, None, None)
            .expect("resume field 4");
        match out {
            StepOutcomeJson::YieldHostCall { host_fn_id: 2, arg_attested, .. } => {
                assert_eq!(arg_attested, vec![true]);
            }
            other => panic!("expected sink-fn YieldHostCall, got {other:?}"),
        }
        let _ = session.resume_with_value(&json!(null), None, None, None).expect("finish 4");

        // 5. Attested boolean inside a dict does NOT leak onto bare #t singleton.
        let out = session.start_exec("(sink-fn (:ok (src-val)) #t)", opts).expect("start 5");
        assert!(matches!(out, StepOutcomeJson::YieldHostCall { host_fn_id: 1, .. }));
        let out = session
            .resume_with_value_attested(json!({ "ok": true }), None, None, None, true)
            .expect("resume 5");
        match out {
            StepOutcomeJson::YieldHostCall { host_fn_id: 2, arg_attested, .. } => {
                assert_eq!(arg_attested, vec![true, false]);
            }
            other => panic!("expected sink-fn YieldHostCall, got {other:?}"),
        }
        let _ = session.resume_with_value(&json!(null), None, None, None).expect("finish 5");
    }

    #[test]
    fn concurrent_start_call_callable_resumes_out_of_order_by_run_id() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/concurrent".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![HostFnSpecJson {
                host_fn_id: 1,
                name: "fetch".to_string(),
                min_arity: 1,
                max_arity: Some(1),
                is_rosetta: true,
                out_of_time: false,
                prelude_only: false,
                manifest: None,
            }],
            doors: vec![],
            keywords: vec![],
        }];
        let mut session = EngineSessionCore::new(caps, vec![], None).expect("init");
        let exported = session
            .start_exec("(lambda (x) (* 10 (fetch x)))", ExecOptionsJson::default())
            .expect("export");
        let handle_id = match exported {
            StepOutcomeJson::Done { values, .. } => values[0]["__schemeCallable"]["handleId"]
                .as_u64()
                .expect("handleId") as u32,
            other => panic!("expected Done, got {other:?}"),
        };

        // Start 3 concurrent invocations; each suspends with a distinct run_id.
        let r1 = match session
            .start_call_callable(handle_id, &json!([1]), ExecOptionsJson::default())
            .expect("start 1")
        {
            StepOutcomeJson::YieldHostCall { run_id, args, .. } => {
                assert_eq!(args, vec![json!(1)]);
                run_id
            }
            other => panic!("expected YieldHostCall 1, got {other:?}"),
        };
        let r2 = match session
            .start_call_callable(handle_id, &json!([2]), ExecOptionsJson::default())
            .expect("start 2")
        {
            StepOutcomeJson::YieldHostCall { run_id, args, .. } => {
                assert_eq!(args, vec![json!(2)]);
                run_id
            }
            other => panic!("expected YieldHostCall 2, got {other:?}"),
        };
        let r3 = match session
            .start_call_callable(handle_id, &json!([3]), ExecOptionsJson::default())
            .expect("start 3")
        {
            StepOutcomeJson::YieldHostCall { run_id, args, .. } => {
                assert_eq!(args, vec![json!(3)]);
                run_id
            }
            other => panic!("expected YieldHostCall 3, got {other:?}"),
        };
        assert_ne!(r1, r2);
        assert_ne!(r2, r3);
        assert_ne!(r1, r3);
        assert_eq!(session.eval_runs.len(), 3);

        // Resume out of order: r2 -> 20, r1 -> 10, r3 -> 30.
        let d2 = session
            .resume_with_value(&json!(2), None, None, Some(r2))
            .expect("resume r2");
        assert!(matches!(d2, StepOutcomeJson::Done { values, .. } if values == vec![json!(20)]));
        let d1 = session
            .resume_with_value(&json!(1), None, None, Some(r1))
            .expect("resume r1");
        assert!(matches!(d1, StepOutcomeJson::Done { values, .. } if values == vec![json!(10)]));
        let d3 = session
            .resume_with_value(&json!(3), None, None, Some(r3))
            .expect("resume r3");
        assert!(matches!(d3, StepOutcomeJson::Done { values, .. } if values == vec![json!(30)]));
        assert_eq!(session.eval_runs.len(), 0);
    }

    #[test]
    fn parallel_map_fans_out_and_preserves_branch_tracks_across_second_read() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/pmap".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![HostFnSpecJson {
                host_fn_id: 1,
                name: "read_file".to_string(),
                min_arity: 1,
                max_arity: Some(1),
                is_rosetta: true,
                out_of_time: false,
                prelude_only: false,
                manifest: None,
            }],
            doors: vec![],
            keywords: vec![],
        }];
        let mut session = EngineSessionCore::new(caps, vec![], None).expect("init");
        let opts = ExecOptionsJson {
            prov_armed: true,
            emit_meta: true,
            ..Default::default()
        };
        let out = session
            .start_exec(
                r#"(map (lambda (p) (let ((body (read_file p))) (string-append body ":" (read_file "same")))) '("a" "b"))"#,
                opts,
            )
            .expect("start map");
        let (parent_id, branches) = match out {
            StepOutcomeJson::YieldParallelMap { run_id, branches } => (run_id, branches),
            other => panic!("expected YieldParallelMap, got {other:?}"),
        };
        assert_eq!(branches.len(), 2);

        let (b0_id, b0_track) = match &branches[0].outcome {
            StepOutcomeJson::YieldHostCall {
                run_id,
                args,
                branch_track,
                ..
            } => {
                assert_eq!(*run_id, branches[0].run_id);
                assert_eq!(args, &vec![json!("a")]);
                assert_eq!(branch_track.len(), 3);
                assert_eq!(branch_track[1], -1);
                assert_eq!(branch_track[2], 0);
                (*run_id, branch_track.clone())
            }
            other => panic!("expected branch 0 YieldHostCall, got {other:?}"),
        };
        let (b1_id, b1_track) = match &branches[1].outcome {
            StepOutcomeJson::YieldHostCall {
                run_id,
                args,
                branch_track,
                ..
            } => {
                assert_eq!(*run_id, branches[1].run_id);
                assert_eq!(args, &vec![json!("b")]);
                assert_eq!(branch_track, &vec![b0_track[0], -1, 1]);
                (*run_id, branch_track.clone())
            }
            other => panic!("expected branch 1 YieldHostCall, got {other:?}"),
        };

        // Advance branch 0 to its SECOND read ("same"); branch_track must still be [0, -1, 0].
        match session
            .resume_with_value(&json!("A1"), None, None, Some(b0_id))
            .expect("b0 first read")
        {
            StepOutcomeJson::YieldHostCall {
                run_id,
                args,
                branch_track,
                ..
            } => {
                assert_eq!(run_id, b0_id);
                assert_eq!(args, vec![json!("same")]);
                assert_eq!(branch_track, b0_track);
            }
            other => panic!("expected b0 second YieldHostCall, got {other:?}"),
        }

        // Advance branch 1 to its SECOND read ("same"); branch_track must still be [0, -1, 1].
        match session
            .resume_with_value(&json!("B1"), None, None, Some(b1_id))
            .expect("b1 first read")
        {
            StepOutcomeJson::YieldHostCall {
                run_id,
                args,
                branch_track,
                ..
            } => {
                assert_eq!(run_id, b1_id);
                assert_eq!(args, vec![json!("same")]);
                assert_eq!(branch_track, b1_track);
            }
            other => panic!("expected b1 second YieldHostCall, got {other:?}"),
        }

        // Resolve out of order (branch 1 first, then branch 0).
        let b1_done = session
            .resume_with_value(&json!("B2"), None, None, Some(b1_id))
            .expect("b1 second read");
        assert!(matches!(b1_done, StepOutcomeJson::Done { .. }));
        let b0_done = session
            .resume_with_value(&json!("A2"), None, None, Some(b0_id))
            .expect("b0 second read");
        assert!(matches!(b0_done, StepOutcomeJson::Done { .. }));

        // Parent receives results in original element order.
        let final_out = session
            .resume_parallel_map(parent_id, &[b0_id, b1_id])
            .expect("resume parallel map");
        match final_out {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values, vec![json!(["A1:A2", "B1:B2"])]);
            }
            other => panic!("expected Done, got {other:?}"),
        }
        assert_eq!(session.eval_runs.len(), 0);
        assert!(session.parallel_branch_results.is_empty());
    }

    #[test]
    fn wave0_vm01_vm03_int01_int02_prov05_regressions() {
        // VM-01: hermetic_apply_wire calling prelude closure `(sort xs <)` never panics OOB
        let mut session = EngineSessionCore::new(
            vec![],
            vec![ValueExtensionSpecJson {
                name: "prob-bool".to_string(),
                base_type: BaseType::Bool,
                propagation: ExtensionPropagationJson::ProbabilisticBool,
            }],
            None,
        )
        .expect("init session");

        let mut xs_ingress = BTreeMap::new();
        xs_ingress.insert("xs".to_string(), json!([3, 1, 2]));
        let sorted = session
            .hermetic_apply_wire(
                "(lambda (xs) (sort xs <))",
                &xs_ingress,
                HermeticApplyOptionsJson::default(),
            )
            .expect("hermetic sort");
        assert_eq!(sorted, json!([1, 2, 3]));

        // VM-01: closure escaping scratch arena returns E-HERMETIC-CLOSURE-ESCAPE
        let mut x_ingress = BTreeMap::new();
        x_ingress.insert("x".to_string(), json!(1));
        let esc_err = session
            .hermetic_apply_wire(
                "(lambda (x) (lambda (y) (+ x y)))",
                &x_ingress,
                HermeticApplyOptionsJson::default(),
            )
            .unwrap_err();
        assert_eq!(esc_err.code(), "E-HERMETIC-CLOSURE-ESCAPE");

        // Pinned Arrival law (p0-34-red-regression): outer R7RS guard intercepts raise over inner try/catch
        let out = session
            .start_exec(
                "(guard (e (#t 'outer)) (try (raise 'boom) (catch e 'inner)))",
                ExecOptionsJson::default(),
            )
            .expect("try inside guard");
        match out {
            StepOutcomeJson::Done { values, .. } => assert_eq!(values, vec![json!("outer")]),
            other => panic!("expected Done(outer), got {other:?}"),
        }

        // Pinned Arrival law (p0-34-red-regression): guard preserves raise-continuable resumption on fallthrough
        let out = session
            .start_exec(
                "(with-exception-handler (lambda (e) 'outer) (lambda () (guard (e ((eq? e 'mine) 'guard-caught)) (raise-continuable 'boom))))",
                ExecOptionsJson::default(),
            )
            .expect("raise-continuable fallthrough inside guard");
        match out {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values, vec![json!("outer")]);
            }
            other => panic!("expected Done(outer), got {other:?}"),
        }

        // VM-03: ExecOptionsJson accepts snake_case aliases
        let opts: ExecOptionsJson = serde_json::from_value(json!({
            "step_budget": 1000,
            "host_call_budget": 5
        }))
        .expect("snake_case ExecOptionsJson");
        assert_eq!(opts.step_budget, Some(1000));
        assert_eq!(opts.host_call_budget, Some(5));

        // INT-01: { "__float": ... } round-trip in js_json_to_value
        let mut arena = ValueArena::new();
        let nan_id = js_json_to_value(&mut arena, &json!({ "__float": "NaN" }), false).unwrap();
        assert!(arena.as_inexact(nan_id).unwrap().is_nan());
        let inf_id = js_json_to_value(&mut arena, &json!({ "__float": "Infinity" }), false).unwrap();
        assert!(arena.as_inexact(inf_id).unwrap().0 == f64::INFINITY);
        let ninf_id =
            js_json_to_value(&mut arena, &json!({ "__float": "-Infinity" }), false).unwrap();
        assert!(arena.as_inexact(ninf_id).unwrap().0 == f64::NEG_INFINITY);
        let neg0_id = js_json_to_value(&mut arena, &json!({ "__float": "-0" }), false).unwrap();
        let neg0 = arena.as_inexact(neg0_id).unwrap().0;
        assert!(neg0 == 0.0 && neg0.is_sign_negative());

        // PROV-05: grounding_verdict_from_arena catches hollow container
        let mut g_arena = ValueArena::new();
        let p0 = g_arena.prov.mint(10);
        let grounded_leaf = g_arena.alloc_string("real");
        let grounded_leaf = g_arena.with_provenance(grounded_leaf, p0);
        let fabricated_leaf = g_arena.alloc_string("fake");
        let hollow = g_arena.alloc_list(&[grounded_leaf, fabricated_leaf]);
        let hollow = g_arena.with_provenance(hollow, p0);
        let mut sigma = SigmaStore::new();
        let reg = RegionId::new("r1");
        sigma.append(
            &reg,
            ProvenanceRecord::Mint(MintRecord {
                id: RecordId::new(
                    TemplateHash::new("t"),
                    OrdinalPath(vec![0]),
                    RegionEpoch::new("e"),
                ),
                coordinate: OrdinalPath(vec![0]),
                op: "fetch".to_string(),
                site_id: Some(10),
                args_hash: "h".to_string(),
                payload: json!("real"),
                ext: None,
                raised: false,
                tier: EvidenceTier::Full,
                stamp_ids: vec![10],
            }),
        );
        let verdict = arrival_provenance::grounding_verdict_from_arena(&g_arena, hollow, &sigma, &reg);
        match verdict {
            arrival_provenance::GroundingVerdict::Ungrounded {
                ungrounded_paths, ..
            } => {
                assert_eq!(ungrounded_paths, vec!["$[1]".to_string()]);
            }
            other => panic!("expected Ungrounded on hollow container, got {other:?}"),
        }
    }

    #[test]
    fn wave1bc2_structural_prov_birth_stamping_per_arg_wire_sigma_and_d1_batch() {
        let mut session = EngineSessionCore::new(
            vec![HostCapabilitySpecJson {
                name: "test/w1bc2".to_string(),
                host_fns: vec![
                    HostFnSpecJson {
                        host_fn_id: 1,
                        name: "src-a".to_string(),
                        min_arity: 0,
                        max_arity: Some(0),
                        is_rosetta: false,
                        out_of_time: false,
                        prelude_only: false,
                        manifest: None,
                    },
                    HostFnSpecJson {
                        host_fn_id: 2,
                        name: "src-b".to_string(),
                        min_arity: 0,
                        max_arity: Some(0),
                        is_rosetta: false,
                        out_of_time: false,
                        prelude_only: false,
                        manifest: None,
                    },
                    HostFnSpecJson {
                        host_fn_id: 3,
                        name: "get-host".to_string(),
                        min_arity: 1,
                        max_arity: Some(1),
                        is_rosetta: false,
                        out_of_time: false,
                        prelude_only: false,
                        manifest: None,
                    },
                ],
                keywords: Vec::new(),
                preludes: Vec::new(),
                macro_preludes: Vec::new(),
                doors: Vec::new(),
            }],
            Vec::new(),
            None,
        )
        .expect("session");

        // 1. Decision D2: constructors have ∅ structural prov; no sibling contamination;
        //    `assoc` excludes `prov(v)`; `sort` keeps `lengthFact(xs)` on spine and moves
        //    comparator prov to elements; `join-by` & `deep-merge` preserve semiring prov.
        let mut out = session
            .start_exec(
                r#"
                (let ((a (src-a)) (b (src-b)))
                  (list
                    (length (list a b))
                    (car (cons a b))
                    (:x (dict :x a :y b))
                    (:x (assoc {:x a} :y b))
                    (length (sort (list a b) <))
                    (car (sort (list a b) <))
                    (:role (vector-ref (join-by [{:id a :name "Ada"}] [{:id b :role "admin"}] :id) 0))))
                "#,
                ExecOptionsJson {
                    prov_armed: true,
                    boxed_results: true,
                    include_prov: true,
                    ..Default::default()
                },
            )
            .expect("start_exec");
        loop {
            match out {
                StepOutcomeJson::YieldHostCall { host_fn_id: 1, run_id, .. } => {
                    out = session
                        .resume_with_value(&json!(2), None, Some(10), Some(run_id))
                        .unwrap();
                }
                StepOutcomeJson::YieldHostCall { host_fn_id: 2, run_id, .. } => {
                    out = session
                        .resume_with_value(&json!(2), None, Some(20), Some(run_id))
                        .unwrap();
                }
                StepOutcomeJson::Done { values, .. } => {
                    // Unpack 7-element boxed list
                    let mut elems = Vec::new();
                    let mut cur = &values[0];
                    while cur["__sv"] == "pair" {
                        elems.push(&cur["car"]);
                        cur = &cur["cdr"];
                    }
                    assert_eq!(elems.len(), 7);
                    // (length (list a b)) => 2 with ∅ prov
                    assert_eq!(elems[0]["n"], json!(2));
                    assert!(elems[0].get("prov").is_none());
                    // (car (cons a b)) => 2 with ONLY [10]
                    assert_eq!(elems[1]["prov"], json!([10]));
                    // (:x (dict :x a :y b)) => ONLY [10]
                    assert_eq!(elems[2]["prov"], json!([10]));
                    // (:x (assoc {:x a} :y b)) => ONLY [10] (no taint from :y's value b)
                    assert_eq!(elems[3]["prov"], json!([10]));
                    // (length (sort (list a b) <)) => 2 with ∅ prov (lengthFact(xs) = ∅)
                    assert_eq!(elems[4]["n"], json!(2));
                    assert!(elems[4].get("prov").is_none());
                    // (car (sort (list a b) <)) => carries comparator prov [10, 20]
                    assert_eq!(elems[5]["prov"], json!([10, 20]));
                    // join-by matched :role carries both join key provs [10, 20]
                    assert_eq!(elems[6]["prov"], json!([10, 20]));
                    break;
                }
                other => panic!("unexpected outcome: {other:?}"),
            }
        }

        // 2. PROV-04: birth-time `initial_prov` stamps both containers AND leaves on host return.
        let out = session
            .start_exec(
                "(src-a)",
                ExecOptionsJson {
                    prov_armed: true,
                    boxed_results: true,
                    include_prov: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let StepOutcomeJson::YieldHostCall { run_id, .. } = out else {
            panic!("expected yield");
        };
        let done = session
            .resume_with_value(
                &json!({ "status": "ok", "items": ["x"] }),
                None,
                Some(77),
                Some(run_id),
            )
            .unwrap();
        let StepOutcomeJson::Done { values, .. } = done else {
            panic!("expected done");
        };
        assert_eq!(values[0]["prov"], json!([77]));
        let entries = values[0]["entries"].as_array().unwrap();
        for entry in entries {
            let v = &entry[1];
            assert_eq!(v["prov"], json!([77]), "leaf/subcontainer must be born stamped");
        }

        // 3. PROV-01: per-arg stamps in `hermetic_apply_wire` & `start_call_callable` (no dead-arm leak).
        let mut ingress = BTreeMap::new();
        ingress.insert("flag".to_string(), json!(true));
        ingress.insert("p0".to_string(), json!("live"));
        ingress.insert("p1".to_string(), json!("dead"));
        let mut ingress_stamps = BTreeMap::new();
        ingress_stamps.insert("p0".to_string(), vec![101]);
        ingress_stamps.insert("p1".to_string(), vec![202]);
        let wire_res = session
            .hermetic_apply_wire(
                "(lambda (flag p0 p1) (if flag p0 p1))",
                &ingress,
                HermeticApplyOptionsJson {
                    boxed_results: true,
                    include_prov: true,
                    prelude: String::new(),
                    ingress_stamps: Some(ingress_stamps),
                },
            )
            .expect("hermetic_apply_wire");
        assert_eq!(wire_res["v"], json!("live"));
        assert_eq!(wire_res["prov"], json!([101]));

        // Exported callable with `arg_stamps` and `branch_track`.
        let fn_done = session
            .start_exec("(lambda (a b) a)", ExecOptionsJson::default())
            .unwrap();
        let StepOutcomeJson::Done { values, .. } = fn_done else {
            panic!("expected closure");
        };
        let handle_id = values[0]["__schemeCallable"]["handleId"].as_u64().unwrap() as u32;
        let call_done = session
            .start_call_callable(
                handle_id,
                &json!(["keep", "drop"]),
                ExecOptionsJson {
                    boxed_results: true,
                    include_prov: true,
                    arg_stamps: Some(vec![vec![301], vec![404]]),
                    branch_track: Some(vec![0, -1, 2]),
                    ..Default::default()
                },
            )
            .unwrap();
        let StepOutcomeJson::Done { values, .. } = call_done else {
            panic!("expected done");
        };
        assert_eq!(values[0]["v"], json!("keep"));
        assert_eq!(values[0]["prov"], json!([301]));

        // 4. PROV-06: `gensym` and `started_at_ms` recorded in `SigmaStore`.
        let g_done = session
            .start_exec(
                "(gensym \"k\")",
                ExecOptionsJson {
                    prov_armed: true,
                    region_id: Some("reg-gensym".to_string()),
                    record_sigma: Some(true),
                    started_at_ms: Some(1_700_000_000_000),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(matches!(g_done, StepOutcomeJson::Done { .. }));
        let sigma_str = session.export_sigma_json().unwrap();
        assert!(sigma_str.contains("clock/started-at-ms"));
        assert!(sigma_str.contains("1700000000000"));
        assert!(sigma_str.contains("\"op\":\"gensym\""));

        // 5. D1: `isPlainDict` distinguishes plain JS dicts from Error/class/opaque handles,
        //    and `YieldReadFieldsBatch` populates `origin_read_cache` in one shot.
        let d1_out = session
            .start_exec(
                r#"
                (let ((plain (get-host "plain"))
                      (err (get-host "err"))
                      (priv (get-host "priv")))
                  (list
                    (dict? plain)
                    (dict? err)
                    (dict? priv)
                    (dict-keys plain)
                    (:alpha plain)
                    (:beta plain)))
                "#,
                ExecOptionsJson::default(),
            )
            .unwrap();
        let mut cur = d1_out;
        let mut batch_yields = 0u32;
        let d1_vals = loop {
            match cur {
                StepOutcomeJson::YieldHostCall { args, run_id, .. } => {
                    let tag = args[0]["v"]
                        .as_str()
                        .or_else(|| args[0].as_str())
                        .unwrap();
                    let reply = match tag {
                        "plain" => json!({
                            "__hostHandle": {
                                "realmId": 1,
                                "handleId": 10,
                                "originId": 10,
                                "kind": "object",
                                "isPlainDict": true
                            }
                        }),
                        "err" => json!({
                            "__hostHandle": {
                                "realmId": 1,
                                "handleId": 11,
                                "originId": 11,
                                "kind": "object",
                                "isPlainDict": false
                            }
                        }),
                        "priv" => json!({
                            "__hostHandle": {
                                "realmId": 1,
                                "handleId": 12,
                                "originId": 12,
                                "kind": "opaque"
                            }
                        }),
                        other => panic!("unexpected tag {other}"),
                    };
                    cur = session
                        .resume_with_value(&reply, None, None, Some(run_id))
                        .unwrap();
                }
                StepOutcomeJson::YieldReadFieldsBatch { run_id, handle, .. } => {
                    assert!(handle.is_plain_dict);
                    batch_yields += 1;
                    cur = session
                        .resume_with_value(
                            &json!({ "__batchFields": { "alpha": 10, "beta": 20 } }),
                            None,
                            None,
                            Some(run_id),
                        )
                        .unwrap();
                }
                StepOutcomeJson::YieldReadField { .. } => {
                    panic!("expected (:alpha plain) and (:beta plain) to hit batch-populated cache!");
                }
                StepOutcomeJson::Done { values, .. } => break values,
                other => panic!("unexpected outcome: {other:?}"),
            }
        };
        assert_eq!(batch_yields, 1);
        assert_eq!(
            d1_vals,
            vec![json!([true, false, false, ["alpha", "beta"], 10, 20])]
        );
    }

    #[test]
    fn gc_collect_reclaims_100k_temps_and_compacts_side_pools_across_quanta() {
        let mut session = EngineSessionCore::new(vec![], vec![], None).expect("init session");

        // Pin a small live structure in session scope.
        match session
            .start_exec(
                r#"(define keep (list "survivor" [1 2 3] {:tag "ok"}))"#,
                ExecOptionsJson::default(),
            )
            .expect("define keep")
        {
            StepOutcomeJson::Done { .. } => {}
            other => panic!("expected Done, got {other:?}"),
        }

        // Run 4 turns × 25,000 iterations = 100,000 temporary strings + vectors + dicts
        // using time-sliced quanta so automatic quantum-boundary GC also exercises.
        let loop_src = r#"
            (let loop ((i 0) (acc 0))
              (if (= i 25000)
                  acc
                  (let ((s (string-append "tmp-" (number->string i)))
                        (v (vector i (+ i 1)))
                        (d {:k i :s "x"}))
                    (loop (+ i 1) (+ acc (string-length s) (vector-length v) (dict-ref d :k))))))
        "#;

        for _ in 0..4 {
            let mut outcome = session
                .start_exec(
                    loop_src,
                    ExecOptionsJson {
                        slice_steps: Some(25_000),
                        ..Default::default()
                    },
                )
                .expect("start loop turn");
            loop {
                match outcome {
                    StepOutcomeJson::YieldTimeSlice { run_id } => {
                        outcome = session.continue_slice(Some(run_id)).expect("continue slice");
                    }
                    StepOutcomeJson::Done { values, .. } => {
                        assert_eq!(values.len(), 1);
                        break;
                    }
                    other => panic!("unexpected outcome: {other:?}"),
                }
            }
        }

        let stats = session.gc_collect().expect("gc_collect");
        assert!(stats.cycles >= 2, "expected auto + explicit GC cycles: {stats:?}");
        assert!(
            stats.total_allocations >= 100_000,
            "expected >= 100k allocations, got {}",
            stats.total_allocations
        );
        // >90% of Epoch 1 delta slots must be reclaimed into free_slots (non-moving!).
        assert!(
            stats.free_slots * 100 >= stats.delta_slot_count * 90,
            "expected >90% dead slots reclaimed, got stats={stats:?}"
        );
        // Side pools must be compacted back down to O(live) (a few hundred vs 100,000+).
        assert!(
            stats.delta_strings < 1_000,
            "expected strings compacted to O(live), got {}",
            stats.delta_strings
        );
        assert!(
            stats.delta_value_pool < 1_000,
            "expected value_pool compacted to O(live), got {}",
            stats.delta_value_pool
        );
        assert!(
            stats.delta_dict_entries < 1_000,
            "expected dict_entries compacted to O(live), got {}",
            stats.delta_dict_entries
        );

        // Live session binding survived GC completely intact.
        match session
            .start_exec("keep", ExecOptionsJson::default())
            .expect("read keep")
        {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values, vec![json!(["survivor", [1, 2, 3], { "tag": "ok" }])]);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn gc_preserves_parked_runs_macros_and_callable_exports_then_collects_on_release() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/gc-host".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![HostFnSpecJson {
                host_fn_id: 1,
                name: "pause-host".to_string(),
                min_arity: 1,
                max_arity: Some(1),
                is_rosetta: true,
                out_of_time: false,
                prelude_only: false,
                manifest: None,
            }],
            doors: vec![],
            keywords: vec![],
        }];

        let mut session = EngineSessionCore::new(caps, vec![], None).expect("init session");

        // 1. Register a session macro via `start_exec_in_frame`.
        match session
            .start_exec_in_frame(
                "(define-syntax-rule (gc-inc x) (+ x 1))",
                ExecOptionsJson::default(),
            )
            .expect("define macro")
        {
            StepOutcomeJson::Done { .. } => {}
            other => panic!("expected Done, got {other:?}"),
        }

        // 2. Start a parked YieldHostCall run holding local heap values on its stack/env.
        let parked_run_id = match session
            .start_exec(
                r#"(let ((prefix (string-append "parked-" "value-")) (vec [10 20])) (string-append prefix (pause-host "go") "-" (number->string (vector-ref vec 1))))"#,
                ExecOptionsJson::default(),
            )
            .expect("start parked run")
        {
            StepOutcomeJson::YieldHostCall { run_id, .. } => run_id,
            other => panic!("expected YieldHostCall, got {other:?}"),
        };

        // 3. Export a closure capturing a 20 KB string via CallableExportTable.
        let (handle_id, export_id, export_gen) = match session
            .start_exec(
                r#"(let ((big (make-string 20000 #\z))) (lambda (n) (+ (string-length big) n)))"#,
                ExecOptionsJson::default(),
            )
            .expect("export closure")
        {
            StepOutcomeJson::Done { values, .. } => {
                let callable = values[0]
                    .get("__schemeCallable")
                    .expect("expected __schemeCallable");
                (
                    callable["handleId"].as_u64().unwrap() as u32,
                    callable["exportId"].as_u64().unwrap() as u32,
                    callable["exportGen"].as_u64().unwrap() as u32,
                )
            }
            other => panic!("expected Done, got {other:?}"),
        };
        assert_eq!(
            session.callable_exports.get(export_id, export_gen),
            Some(ValueId(handle_id))
        );

        // 4. Allocate garbage and trigger explicit GC while everything above is live.
        let _ = session
            .start_exec(
                r#"(let loop ((i 0)) (if (= i 2000) #t (let ((_ (make-string 64 #\a))) (loop (+ i 1)))))"#,
                ExecOptionsJson::default(),
            )
            .expect("garbage turn");
        let stats_while_pinned = session.gc_collect().expect("gc while pinned");
        assert!(
            stats_while_pinned.delta_string_bytes >= 20_000,
            "exported closure's 20 KB captured string must stay alive: {stats_while_pinned:?}"
        );
        assert_eq!(stats_while_pinned.callable_exports, 1);

        // 5. Verify exported closure, custom macro, and parked eval run all survived uncorrupted.
        match session
            .start_call_callable(handle_id, &json!([5]), ExecOptionsJson::default())
            .expect("call exported closure")
        {
            StepOutcomeJson::Done { values, .. } => assert_eq!(values, vec![json!(20005)]),
            other => panic!("expected Done, got {other:?}"),
        }

        match session
            .start_exec("(gc-inc 41)", ExecOptionsJson::default())
            .expect("invoke macro")
        {
            StepOutcomeJson::Done { values, .. } => assert_eq!(values, vec![json!(42)]),
            other => panic!("expected Done, got {other:?}"),
        }

        match session
            .resume_with_value(&json!("resumed"), None, None, Some(parked_run_id))
            .expect("resume parked run")
        {
            StepOutcomeJson::Done { values, .. } => {
                assert_eq!(values, vec![json!("parked-value-resumed-20")]);
            }
            other => panic!("expected Done, got {other:?}"),
        }

        // 6. Release the callable export (generational safety) and verify its 20 KB string + frame are collected.
        assert!(session.release_callable_export(export_id, export_gen));
        assert!(!session.release_callable_export(export_id, export_gen));
        assert_eq!(session.callable_exports.get(export_id, export_gen), None);

        let stats_after_release = session.gc_collect().expect("gc after release");
        assert_eq!(stats_after_release.callable_exports, 0);
        assert!(
            stats_after_release.delta_string_bytes < 5_000,
            "20 KB captured string should be reclaimed after release: {stats_after_release:?}"
        );
        assert!(
            stats_after_release.reclaimed_frames_last > 0 || stats_after_release.free_frames > 0,
            "captured closure frame should be reclaimed: {stats_after_release:?}"
        );
    }

    #[test]
    fn o1_projection_pushdown_and_multi_handle_batch_prefetch() {
        let caps = vec![HostCapabilitySpecJson {
            name: "test/o1".to_string(),
            preludes: vec![],
            macro_preludes: vec![],
            host_fns: vec![
                HostFnSpecJson {
                    host_fn_id: 1,
                    name: "get-rows".to_string(),
                    min_arity: 0,
                    max_arity: Some(0),
                    is_rosetta: true,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
                HostFnSpecJson {
                    host_fn_id: 2,
                    name: "get-orgs".to_string(),
                    min_arity: 0,
                    max_arity: Some(0),
                    is_rosetta: true,
                    out_of_time: false,
                    prelude_only: false,
                    manifest: None,
                },
            ],
            doors: vec![],
            keywords: vec![],
        }];
        let mut session = EngineSessionCore::new(caps, vec![], None).expect("init session");

        // Prepare 100 plain-dict rows (handleId 100..200) and 5 plain-dict orgs (handleId 1000..1005).
        let row_handles: Vec<JsonValue> = (0..100u32)
            .map(|i| {
                json!({
                    "__hostHandle": {
                        "realmId": 1,
                        "handleId": 100 + i,
                        "originId": 100 + i,
                        "kind": "object",
                        "isPlainDict": true
                    }
                })
            })
            .collect();
        let org_handles: Vec<JsonValue> = (0..5u32)
            .map(|i| {
                json!({
                    "__hostHandle": {
                        "realmId": 1,
                        "handleId": 1000 + i,
                        "originId": 1000 + i,
                        "kind": "object",
                        "isPlainDict": true
                    }
                })
            })
            .collect();

        // (a) `(filter (lambda (r) (:active r)) rows)` on 100 rows issues ONLY 1
        //     `YieldReadMultiFieldsBatch` with `keys: Some(["active"])`, ZERO `YieldReadField`s,
        //     and never reads unprojected fields like `heavyBlob`.
        // (b) Followed by `(join-by active orgs :tenant)` issues ONLY 1 `YieldReadMultiFieldsBatch`
        //     with `keys: None` across ALL uncached rows from both `active` (50) and `orgs` (5).
        let prog = r#"
            (let* ((rows (get-rows))
                   (orgs (get-orgs))
                   (active (filter (lambda (r) (:active r)) rows))
                   (joined (join-by active orgs :tenant)))
              (list (length active)
                    (length joined)
                    (:orgName (car joined))
                    (:id (car joined))))
        "#;
        let mut cur = session
            .start_exec(prog, ExecOptionsJson::default())
            .expect("start_exec");
        let mut multi_batches: Vec<(usize, Option<Vec<String>>)> = Vec::new();
        let vals = loop {
            match cur {
                StepOutcomeJson::YieldHostCall {
                    host_fn_id, run_id, ..
                } => {
                    let reply = match host_fn_id {
                        1 => json!(row_handles),
                        2 => json!(org_handles),
                        other => panic!("unexpected host_fn_id {other}"),
                    };
                    cur = session
                        .resume_with_value(&reply, None, None, Some(run_id))
                        .unwrap();
                }
                StepOutcomeJson::YieldReadMultiFieldsBatch {
                    run_id,
                    handles,
                    keys,
                } => {
                    multi_batches.push((handles.len(), keys.clone()));
                    let batches: Vec<JsonValue> = handles
                        .iter()
                        .map(|h| {
                            assert!(h.is_plain_dict);
                            if h.handle_id >= 1000 {
                                let oi = h.handle_id - 1000;
                                let full = json!([
                                    ["tenant", format!("t{oi}")],
                                    ["orgName", format!("Org-{oi}")]
                                ]);
                                if let Some(ref ks) = keys {
                                    assert!(!ks.iter().any(|k| k == "heavyBlob"));
                                }
                                full
                            } else {
                                let ri = h.handle_id - 100;
                                let is_active = ri % 2 == 0;
                                if let Some(ref ks) = keys {
                                    assert_eq!(ks, &vec!["active".to_string()]);
                                    // Return ONLY the projected key — never touch `heavyBlob`.
                                    json!([["active", is_active]])
                                } else {
                                    json!([
                                        ["id", ri],
                                        ["active", is_active],
                                        ["tenant", format!("t{}", ri % 5)]
                                    ])
                                }
                            }
                        })
                        .collect();
                    cur = session
                        .resume_with_value(
                            &json!({ "__batchMultiFields": batches }),
                            None,
                            None,
                            Some(run_id),
                        )
                        .unwrap();
                }
                StepOutcomeJson::YieldReadField { key, .. } => {
                    panic!("unexpected single YieldReadField({key}) — expected multi-batch cache hit!");
                }
                StepOutcomeJson::YieldReadFieldsBatch { .. } => {
                    panic!("unexpected single YieldReadFieldsBatch — expected YieldReadMultiFieldsBatch!");
                }
                StepOutcomeJson::Done { values, .. } => break values,
                other => panic!("unexpected outcome: {other:?}"),
            }
        };

        assert_eq!(
            multi_batches,
            vec![
                (100, Some(vec!["active".to_string()])),
                (55, None), // 50 active rows + 5 orgs in ONE single batch!
            ]
        );
        assert_eq!(vals, vec![json!([50, 50, "Org-0", 0])]);

        // (c) Verify `map` with `(@ r "name")` and `(dict-ref r :score 0)` plus `for-each` and
        //     `deep-merge` all collapse to 1 `YieldReadMultiFieldsBatch` each, and non-projectable
        //     `(lambda (r) r)` does NOT trigger projection pushdown.
        let fresh_handles: Vec<JsonValue> = (0..4u32)
            .map(|i| {
                json!({
                    "__hostHandle": {
                        "realmId": 1,
                        "handleId": 2000 + i,
                        "originId": 2000 + i,
                        "kind": "object",
                        "isPlainDict": true
                    }
                })
            })
            .collect();
        let prog2 = r#"
            (let* ((rows (get-rows))
                   (mapped (map (lambda (r) (list (@ r "name") (dict-ref r :score 0))) rows))
                   (id-copy (map (lambda (r) r) rows))
                   (merged (deep-merge (car id-copy) (cadr id-copy))))
              (list mapped (:name merged)))
        "#;
        let mut cur2 = session
            .start_exec(prog2, ExecOptionsJson::default())
            .expect("start_exec prog2");
        let mut batches2: Vec<(usize, Option<Vec<String>>)> = Vec::new();
        let vals2 = loop {
            match cur2 {
                StepOutcomeJson::YieldHostCall { run_id, .. } => {
                    cur2 = session
                        .resume_with_value(&json!(fresh_handles), None, None, Some(run_id))
                        .unwrap();
                }
                StepOutcomeJson::YieldReadMultiFieldsBatch {
                    run_id,
                    handles,
                    keys,
                } => {
                    batches2.push((handles.len(), keys.clone()));
                    let batches: Vec<JsonValue> = handles
                        .iter()
                        .map(|h| {
                            let idx = h.handle_id - 2000;
                            if keys.is_some() {
                                // Omit `score` on odd rows to verify missing projected keys cache as nil (triggering default 0).
                                if idx % 2 == 0 {
                                    json!([["name", format!("n{idx}")], ["score", (idx + 1) * 10]])
                                } else {
                                    json!([["name", format!("n{idx}")]])
                                }
                            } else {
                                json!([["name", format!("n{idx}")], ["extra", idx]])
                            }
                        })
                        .collect();
                    cur2 = session
                        .resume_with_value(
                            &json!({ "__batchMultiFields": batches }),
                            None,
                            None,
                            Some(run_id),
                        )
                        .unwrap();
                }
                StepOutcomeJson::YieldReadField { key, .. } => {
                    panic!("unexpected YieldReadField({key}) in prog2!");
                }
                StepOutcomeJson::Done { values, .. } => break values,
                other => panic!("unexpected outcome in prog2: {other:?}"),
            }
        };
        assert_eq!(
            batches2,
            vec![
                (4, Some(vec!["name".to_string(), "score".to_string()])),
                (2, None), // deep-merge of 2 uncached plain dicts in 1 multi-batch
            ]
        );
        assert_eq!(
            vals2,
            vec![json!([[["n0", 10], ["n1", 0], ["n2", 30], ["n3", 0]], "n1"])]
        );
    }
}
