//! Stateless per-wire `γ` replay driver and `playback → live` resume engine.
//!
//! Connects three layers without duplicating any of their invariants:
//! - [`hermetic_apply_wire`] / [`hermetic_apply_wire_json`]: evaluate a closed
//!   [`EmittedWire`] lambda inside a disposable [`WireScratchArena`] (silent run,
//!   zero `SigmaStore` emission), promote ONLY the egress value into the caller's
//!   [`SessionSlab`], and unconditionally reset the scratch arena in `O(1)`.
//! - [`replay_with_playback`]: strict coordinate-keyed playback against [`SigmaStore`]
//!   that decodes frozen payloads and reconstructs `ValueExtension` entries via
//!   [`ExtensionRegistry::decode_sigma`] (or degrades honestly to the base R7RS value
//!   with `ext_degraded = true` when the extension is unregistered).
//! - [`resume_exec`]: `playback → live` resume driver that replays recorded hits and
//!   yields [`ResumeOutcome::LiveHostCall`] on underflow so the caller can invoke the
//!   live port, append the new [`MintRecord`] via [`PlaybackSession::commit_live_call`],
//!   and continue seamlessly.

use crate::ids::{EvidenceTier, OrdinalPath, RecordId, RegionEpoch, RegionId, TemplateHash};
use crate::sigma::{MintRecord, ProvenanceRecord, ReplayDivergenceError, SigmaStore};
use arrival_core::{
    AExact, AInexact, ArrivalError, ExtensionRegistry, HostHandle, MAX_SAFE_INT, MIN_SAFE_INT,
    OriginId, SessionSlab, ValueArena, ValueFlags, ValueId, ValuePayload, WireScratchArena,
    read_program,
};
use arrival_eval::{CompiledResolutionChain, EnvStore, Evaluator, StepOutcome};
use arrival_semantic_model::EmittedWire;
use arrival_syntax::{Span, format_bar_symbol};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::ops::DerefMut;
use std::sync::Arc;

/// Returned in strict playback mode when `Evaluator` yields a host crossing with no
/// matching record in [`SigmaStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnrecordedCrossing {
    pub region_id: RegionId,
    pub op: String,
    pub coordinate: OrdinalPath,
    pub args_hash: String,
}

impl fmt::Display for UnrecordedCrossing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unrecorded host crossing in region '{}' for op '{}' at {} (args_hash '{}')",
            self.region_id, self.op, self.coordinate, self.args_hash
        )
    }
}

impl std::error::Error for UnrecordedCrossing {}

/// Recorded when a replay hit carries an `EncodedExtension` whose type is not
/// registered in the current runtime's [`ExtensionRegistry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DegradedExtension {
    pub op: String,
    pub coordinate: OrdinalPath,
    pub type_name: String,
    pub reason: String,
}

/// Errors produced by `γ` replay and `playback → live` resume.
#[derive(Debug)]
pub enum GammaError {
    ReplayDivergence(ReplayDivergenceError),
    UnrecordedCrossing(UnrecordedCrossing),
    Arrival(ArrivalError),
}

impl fmt::Display for GammaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReplayDivergence(err) => err.fmt(f),
            Self::UnrecordedCrossing(err) => err.fmt(f),
            Self::Arrival(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for GammaError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ReplayDivergence(err) => Some(err),
            Self::UnrecordedCrossing(err) => Some(err),
            Self::Arrival(err) => Some(err),
        }
    }
}

impl From<ReplayDivergenceError> for GammaError {
    fn from(err: ReplayDivergenceError) -> Self {
        Self::ReplayDivergence(err)
    }
}

impl From<UnrecordedCrossing> for GammaError {
    fn from(err: UnrecordedCrossing) -> Self {
        Self::UnrecordedCrossing(err)
    }
}

impl From<ArrivalError> for GammaError {
    fn from(err: ArrivalError) -> Self {
        Self::Arrival(err)
    }
}

/// Terminal outcome of [`replay_with_playback`] (or completed [`resume_exec`]).
#[derive(Debug, Clone)]
pub struct ReplayResult {
    pub values: Vec<ValueId>,
    /// `true` when at least one recorded `EncodedExtension` could not be decoded because
    /// its extension type was unregistered in the replay runtime.
    pub ext_degraded: bool,
    pub degraded_extensions: Vec<DegradedExtension>,
    pub replayed_count: usize,
    pub live_count: usize,
}

/// Host port call surfaced on a playback miss during [`resume_exec`].
#[derive(Debug, Clone)]
pub struct PendingLiveCall {
    pub host_fn_id: u32,
    pub op: String,
    /// Durable `Σ` partition key.
    pub region_id: RegionId,
    /// Evaluator-internal region handle owning this suspended crossing.
    pub eval_region_id: arrival_eval::RegionId,
    pub coordinate: OrdinalPath,
    pub args: Vec<ValueId>,
    pub args_json: Vec<serde_json::Value>,
    pub args_hash: String,
    pub is_rosetta: bool,
}

/// Outcome of a single [`resume_exec`] slice.
#[derive(Debug, Clone)]
pub enum ResumeOutcome {
    Done(ReplayResult),
    LiveHostCall(PendingLiveCall),
    YieldReadField { handle: HostHandle, key: String },
}

/// Mutable cursor tracking deterministic coordinates and replay telemetry across
/// `YieldHostCall` boundaries.
#[derive(Debug, Clone)]
pub struct PlaybackSession {
    pub region_id: RegionId,
    coordinate_prefix: OrdinalPath,
    next_ordinal: i32,
    pub template_hash: TemplateHash,
    pub region_epoch: RegionEpoch,
    pub replayed_count: usize,
    pub live_count: usize,
    pub degraded_extensions: Vec<DegradedExtension>,
}

impl PlaybackSession {
    pub fn new(region_id: RegionId) -> Self {
        Self {
            region_id,
            coordinate_prefix: OrdinalPath::root(),
            next_ordinal: 0,
            template_hash: TemplateHash::new("live"),
            region_epoch: RegionEpoch::new("ep-1"),
            replayed_count: 0,
            live_count: 0,
            degraded_extensions: Vec::new(),
        }
    }

    pub fn with_coordinate_prefix(mut self, prefix: OrdinalPath) -> Self {
        self.coordinate_prefix = prefix;
        self
    }

    pub fn with_template_hash(mut self, template_hash: TemplateHash) -> Self {
        self.template_hash = template_hash;
        self
    }

    pub fn with_region_epoch(mut self, region_epoch: RegionEpoch) -> Self {
        self.region_epoch = region_epoch;
        self
    }

    pub fn ext_degraded(&self) -> bool {
        !self.degraded_extensions.is_empty()
    }

    fn next_coordinate(&mut self) -> Result<OrdinalPath, ArrivalError> {
        let ord = self.next_ordinal;
        self.next_ordinal = ord
            .checked_add(1)
            .ok_or_else(|| ArrivalError::budget_exceeded("playback ordinal counter overflow"))?;
        Ok(self.coordinate_prefix.append(ord))
    }

    /// Record a live port return value into `sigma` (including any attached
    /// `ValueExtension` encoded via `exts.encode_sigma`) and resume `eval`.
    ///
    /// # Errors
    /// Returns an [`ArrivalError`] if the return value or its extension cannot be
    /// serialized to `SigmaStore`, or if `eval` is not suspended on a host call.
    pub fn commit_live_call(
        &mut self,
        eval: &mut Evaluator,
        sigma: &mut SigmaStore,
        exts: &ExtensionRegistry,
        call: PendingLiveCall,
        value: ValueId,
        tier: EvidenceTier,
    ) -> Result<MintRecord, ArrivalError> {
        let payload = value_to_json(eval.arena(), value)?;
        let ext = match eval.arena().extension_of(value) {
            Some(entry) => Some(exts.encode_sigma(entry)?),
            None => None,
        };
        let stamp_ids = {
            let prov_id = eval.arena().prov(value);
            if eval.arena().prov.is_empty(prov_id) {
                Vec::new()
            } else {
                eval.arena().prov.members(prov_id)
            }
        };
        let record = MintRecord {
            id: RecordId::new(
                self.template_hash.clone(),
                call.coordinate.clone(),
                self.region_epoch.clone(),
            ),
            coordinate: call.coordinate,
            op: call.op,
            site_id: None,
            args_hash: call.args_hash,
            payload,
            ext,
            raised: false,
            tier,
            stamp_ids,
        };
        sigma.append(&self.region_id, ProvenanceRecord::Mint(record.clone()));
        self.live_count += 1;
        eval.resume_with_value(value)?;
        Ok(record)
    }

    /// Record a live port failure into `sigma` (`raised = true`) and resume `eval`
    /// along its fiber-local exception handler stack.
    pub fn commit_live_error(
        &mut self,
        eval: &mut Evaluator,
        sigma: &mut SigmaStore,
        call: PendingLiveCall,
        err: ArrivalError,
    ) -> Result<MintRecord, ArrivalError> {
        let payload = serde_json::json!({
            "code": err.code(),
            "message": err.message(),
        });
        let record = MintRecord {
            id: RecordId::new(
                self.template_hash.clone(),
                call.coordinate.clone(),
                self.region_epoch.clone(),
            ),
            coordinate: call.coordinate,
            op: call.op,
            site_id: None,
            args_hash: call.args_hash,
            payload,
            ext: None,
            raised: true,
            tier: EvidenceTier::Full,
            stamp_ids: Vec::new(),
        };
        sigma.append(&self.region_id, ProvenanceRecord::Mint(record.clone()));
        self.live_count += 1;
        eval.resume_with_error(err)?;
        Ok(record)
    }
}

/// Apply a closed [`EmittedWire`] lambda to `ValueId` ingress bindings living in
/// `caller_slab`, executing in a disposable [`WireScratchArena`] with zero `SigmaStore`
/// emission, promoting ONLY the egress value into `caller_slab`, and resetting `scratch`
/// in `O(1)`.
///
/// # Errors
/// - `E-INGRESS-BINDING` if any parameter declared in `wire.params` is absent from `ingress`.
/// - `E-HERMETIC-YIELD` if the wire or prelude attempts to yield to a host port or field read.
/// - Any parse, expansion, or evaluation error raised by the prelude or wire body.
pub fn hermetic_apply_wire(
    wire: &EmittedWire,
    ingress: &BTreeMap<String, ValueId>,
    prelude_source: &str,
    chain: &Arc<CompiledResolutionChain>,
    exts: &Arc<ExtensionRegistry>,
    caller_slab: &mut SessionSlab,
    scratch: &mut WireScratchArena,
) -> Result<ValueId, ArrivalError> {
    assert_ingress_covers(wire, ingress)?;
    let mut bindings = Vec::with_capacity(wire.params.len());
    for name in &wire.params {
        if let Some(&val_id) = ingress.get(name) {
            bindings.push((name.as_str(), IngressArg::Existing(val_id)));
        }
    }
    let any_ingress_prov = bindings.iter().any(|(_, b)| {
        matches!(
            b,
            IngressArg::Existing(id)
                if !caller_slab.arena().prov.is_empty(caller_slab.arena().prov(*id))
        )
    });
    hermetic_apply_inner(
        wire,
        &bindings,
        prelude_source,
        chain,
        exts,
        caller_slab,
        scratch,
        any_ingress_prov,
    )
}

/// Like [`hermetic_apply_wire`], but decodes JSON ingress directly inside `scratch` so
/// caller ingress allocations never touch `caller_slab`.
pub fn hermetic_apply_wire_json(
    wire: &EmittedWire,
    ingress: &BTreeMap<String, serde_json::Value>,
    prelude_source: &str,
    chain: &Arc<CompiledResolutionChain>,
    exts: &Arc<ExtensionRegistry>,
    caller_slab: &mut SessionSlab,
    scratch: &mut WireScratchArena,
) -> Result<ValueId, ArrivalError> {
    hermetic_apply_wire_json_with_prov(
        wire,
        ingress,
        prelude_source,
        chain,
        exts,
        caller_slab,
        scratch,
        false,
    )
}

/// Like [`hermetic_apply_wire_json`], with explicit control over provenance arming inside the
/// hermetic wire evaluation.
#[allow(clippy::too_many_arguments)]
pub fn hermetic_apply_wire_json_with_prov(
    wire: &EmittedWire,
    ingress: &BTreeMap<String, serde_json::Value>,
    prelude_source: &str,
    chain: &Arc<CompiledResolutionChain>,
    exts: &Arc<ExtensionRegistry>,
    caller_slab: &mut SessionSlab,
    scratch: &mut WireScratchArena,
    prov_armed: bool,
) -> Result<ValueId, ArrivalError> {
    assert_ingress_covers(wire, ingress)?;
    let mut bindings = Vec::with_capacity(wire.params.len());
    for name in &wire.params {
        if let Some(json_val) = ingress.get(name) {
            bindings.push((name.as_str(), IngressArg::Json(json_val)));
        }
    }
    hermetic_apply_inner(
        wire,
        &bindings,
        prelude_source,
        chain,
        exts,
        caller_slab,
        scratch,
        prov_armed,
    )
}

enum IngressArg<'a> {
    Existing(ValueId),
    Json(&'a serde_json::Value),
}

fn assert_ingress_covers<V>(
    wire: &EmittedWire,
    ingress: &BTreeMap<String, V>,
) -> Result<(), ArrivalError> {
    for name in &wire.params {
        if !ingress.contains_key(name) {
            return Err(ingress_binding_error(wire.span, name));
        }
    }
    Ok(())
}

fn ingress_binding_error(wire_span: Span, missing_param: &str) -> ArrivalError {
    ArrivalError::door_with_code(
        "E-INGRESS-BINDING",
        format!(
            "missing ingress binding for wire parameter '{missing_param}' at span [{}, {}]",
            wire_span[0], wire_span[1]
        ),
    )
    .with_span(wire_span)
    .with_hint(format!(
        "provide an entry for '{missing_param}' in the ingress map before invoking hermetic_apply_wire"
    ))
}

fn wire_application(wire: &EmittedWire) -> String {
    if wire.params.is_empty() {
        format!("({})", wire.source)
    } else {
        let params = wire
            .params
            .iter()
            .map(|p| format_bar_symbol(p))
            .collect::<Vec<_>>()
            .join(" ");
        format!("({} {params})", wire.source)
    }
}

#[allow(clippy::too_many_arguments)]
fn hermetic_apply_inner(
    wire: &EmittedWire,
    bindings: &[(&str, IngressArg<'_>)],
    prelude_source: &str,
    chain: &Arc<CompiledResolutionChain>,
    exts: &Arc<ExtensionRegistry>,
    caller_slab: &mut SessionSlab,
    scratch: &mut WireScratchArena,
    prov_armed: bool,
) -> Result<ValueId, ArrivalError> {
    // Seed scratch evaluator with caller_slab's vocabulary slots/symbols/extensions so `chain`
    // handles and existing ingress `ValueId`s stay valid while all intermediate
    // allocations remain confined to `scratch`.
    let owned_arena = caller_slab.arena().clone();

    let result = (|| -> Result<ValueId, ArrivalError> {
        let (envs, mut current_frame) =
            if let (Some(p_envs), Some(top)) = (chain.prelude_envs(), chain.prelude_top_frame()) {
                (p_envs.clone(), top)
            } else {
                let mut e = EnvStore::new();
                let root_frame = e.alloc_root_from_chain(chain);
                (e, root_frame)
            };
        let mut macro_env = chain.prelude_macros().clone();

        let mut eval = Evaluator::with_state(
            owned_arena,
            envs,
            Arc::clone(chain),
            Arc::clone(exts),
            prov_armed,
        );

        let eval_res = (|| -> Result<ValueId, ArrivalError> {
            if !prelude_source.trim().is_empty() {
                let raw_prelude = read_program(prelude_source, eval.arena_mut())?;
                let expanded_prelude = arrival_core::expand_program_with_env(
                    &raw_prelude,
                    eval.arena_mut(),
                    &mut macro_env,
                )?;
                let prelude_frame = eval.envs_mut().alloc_frame(Some(current_frame));
                eval.eval_forms_in_frame(&expanded_prelude.forms, prelude_frame);
                match eval.step_until_yield(None) {
                    StepOutcome::Done(_) => {
                        current_frame = eval.current_turn_frame();
                        eval.envs_mut().seal(current_frame);
                    }
                    StepOutcome::Err(err) => return Err(err),
                    StepOutcome::YieldHostCall { host_fn_id, .. } => {
                        return Err(ArrivalError::door_with_code(
                            "E-HERMETIC-YIELD",
                            format!(
                                "wire prelude attempted to call host fn {host_fn_id} during silent hermetic γ apply"
                            ),
                        ));
                    }
                    StepOutcome::YieldHostProcCall {
                        realm_id,
                        handle_id,
                        ..
                    } => {
                        return Err(ArrivalError::door_with_code(
                            "E-HERMETIC-YIELD",
                            format!(
                                "wire prelude attempted to call host proc {realm_id}:{handle_id} during silent hermetic γ apply"
                            ),
                        ));
                    }
                    StepOutcome::YieldReadField { key, .. } => {
                        return Err(ArrivalError::door_with_code(
                            "E-HERMETIC-YIELD",
                            format!(
                                "wire prelude attempted to read host field '{key}' during silent hermetic γ apply"
                            ),
                        ));
                    }
                    StepOutcome::YieldReadFieldsBatch { .. }
                    | StepOutcome::YieldReadMultiFieldsBatch { .. } => {
                        return Err(ArrivalError::door_with_code(
                            "E-HERMETIC-YIELD",
                            "wire prelude attempted to batch-read host fields during silent hermetic γ apply",
                        ));
                    }
                }
            }

            // Bind ONLY `wire.params` in a dedicated sealed child frame.
            let wire_frame = eval.envs_mut().alloc_frame(Some(current_frame));
            for (name, arg) in bindings {
                let val_id = match arg {
                    IngressArg::Existing(id) => *id,
                    IngressArg::Json(json) => json_to_value(eval.arena_mut(), json, false)?,
                };
                let sym = eval.arena_mut().intern_symbol(name);
                eval.envs_mut().bind_once(wire_frame, sym, val_id, name)?;
            }
            eval.envs_mut().seal(wire_frame);

            let body_frame = eval.envs_mut().alloc_frame(Some(wire_frame));
            let app_src = wire_application(wire);
            let raw_app = read_program(&app_src, eval.arena_mut())?;
            let expanded_app =
                arrival_core::expand_program_with_env(&raw_app, eval.arena_mut(), &mut macro_env)?;
            eval.eval_forms_in_frame(&expanded_app.forms, body_frame);

            match eval.step_until_yield(None) {
                StepOutcome::Done(vals) => {
                    Ok(vals.last().copied().unwrap_or_else(|| eval.arena().void()))
                }
                StepOutcome::Err(err) => Err(err),
                StepOutcome::YieldHostCall { host_fn_id, .. } => {
                    Err(ArrivalError::door_with_code(
                        "E-HERMETIC-YIELD",
                        format!(
                            "wire at span [{}, {}] attempted to call host fn {host_fn_id} during silent hermetic γ apply",
                            wire.span[0], wire.span[1]
                        ),
                    ))
                }
                StepOutcome::YieldHostProcCall {
                    realm_id,
                    handle_id,
                    ..
                } => Err(ArrivalError::door_with_code(
                    "E-HERMETIC-YIELD",
                    format!(
                        "wire at span [{}, {}] attempted to call host proc {realm_id}:{handle_id} during silent hermetic γ apply",
                        wire.span[0], wire.span[1]
                    ),
                )),
                StepOutcome::YieldReadField { key, .. } => Err(ArrivalError::door_with_code(
                    "E-HERMETIC-YIELD",
                    format!(
                        "wire at span [{}, {}] attempted to read host field '{key}' during silent hermetic γ apply",
                        wire.span[0], wire.span[1]
                    ),
                )),
                StepOutcome::YieldReadFieldsBatch { .. }
                | StepOutcome::YieldReadMultiFieldsBatch { .. } => Err(ArrivalError::door_with_code(
                    "E-HERMETIC-YIELD",
                    format!(
                        "wire at span [{}, {}] attempted to batch-read host fields during silent hermetic γ apply",
                        wire.span[0], wire.span[1]
                    ),
                )),
            }
        })();

        *scratch.deref_mut() = eval.into_arena();
        let egress_in_scratch = eval_res?;
        scratch.promote_to(egress_in_scratch, caller_slab)
    })();

    // Unconditionally return scratch arena to singleton baseline in O(1).
    scratch.reset();
    result
}

/// Strict coordinate-keyed playback against `sigma`.
///
/// Every `YieldHostCall` consults [`SigmaStore::lookup_by_coordinate`]. Never invokes
/// a live host port:
/// - Hit -> decodes `MintRecord.payload` and optional `EncodedExtension` (degrading
///   honestly with `ext_degraded = true` if the extension type is unregistered).
/// - `args_hash` mismatch -> [`GammaError::ReplayDivergence`].
/// - Miss -> [`GammaError::UnrecordedCrossing`].
pub fn replay_with_playback(
    eval: &mut Evaluator,
    chain: &CompiledResolutionChain,
    sigma: &SigmaStore,
    exts: &ExtensionRegistry,
    session: &mut PlaybackSession,
) -> Result<ReplayResult, GammaError> {
    match drive_playback(eval, chain, sigma, exts, session, false)? {
        ResumeOutcome::Done(result) => Ok(result),
        ResumeOutcome::LiveHostCall(pending) => {
            Err(GammaError::UnrecordedCrossing(UnrecordedCrossing {
                region_id: pending.region_id,
                op: pending.op,
                coordinate: pending.coordinate,
                args_hash: pending.args_hash,
            }))
        }
        ResumeOutcome::YieldReadField { key, .. } => Err(GammaError::Arrival(
            ArrivalError::door_with_code(
                "E-UNSUPPORTED-READ-FIELD",
                format!("strict replay encountered unsupported YieldReadField('{key}')"),
            ),
        )),
    }
}

/// `playback → live` resume driver.
///
/// Replays recorded crossings from `sigma` exactly like [`replay_with_playback`], and
/// on underflow returns [`ResumeOutcome::LiveHostCall`] so the caller can execute the
/// live port, append the new [`MintRecord`] via [`PlaybackSession::commit_live_call`],
/// and call `resume_exec` again to continue seamlessly.
pub fn resume_exec(
    eval: &mut Evaluator,
    chain: &CompiledResolutionChain,
    sigma: &SigmaStore,
    exts: &ExtensionRegistry,
    session: &mut PlaybackSession,
) -> Result<ResumeOutcome, GammaError> {
    drive_playback(eval, chain, sigma, exts, session, true)
}

fn drive_playback(
    eval: &mut Evaluator,
    chain: &CompiledResolutionChain,
    sigma: &SigmaStore,
    exts: &ExtensionRegistry,
    session: &mut PlaybackSession,
    allow_live_miss: bool,
) -> Result<ResumeOutcome, GammaError> {
    loop {
        match eval.step_until_yield(None) {
            StepOutcome::Done(values) => {
                return Ok(ResumeOutcome::Done(ReplayResult {
                    values,
                    ext_degraded: session.ext_degraded(),
                    degraded_extensions: session.degraded_extensions.clone(),
                    replayed_count: session.replayed_count,
                    live_count: session.live_count,
                }));
            }
            StepOutcome::Err(err) => return Err(GammaError::Arrival(err)),
            StepOutcome::YieldReadField { handle, key } => {
                return Ok(ResumeOutcome::YieldReadField { handle, key });
            }
            StepOutcome::YieldReadFieldsBatch { handle, .. } => {
                return Ok(ResumeOutcome::YieldReadField {
                    handle,
                    key: "\0__batch__".to_owned(),
                });
            }
            StepOutcome::YieldReadMultiFieldsBatch { handles, .. } => {
                if let Some(&handle) = handles.first() {
                    return Ok(ResumeOutcome::YieldReadField {
                        handle,
                        key: "\0__batch_multi__".to_owned(),
                    });
                }
                return Err(GammaError::Arrival(ArrivalError::door_with_code(
                    "E-HERMETIC-YIELD",
                    "resume_exec encountered empty YieldReadMultiFieldsBatch",
                )));
            }
            StepOutcome::YieldHostProcCall {
                realm_id,
                handle_id,
                ..
            } => {
                return Err(GammaError::Arrival(ArrivalError::door_with_code(
                    "E-UNSUPPORTED-HOST-PROC-REPLAY",
                    format!(
                        "cannot replay dynamic host proc call {realm_id}:{handle_id} from SigmaStore"
                    ),
                )));
            }
            StepOutcome::YieldHostCall {
                host_fn_id,
                args,
                region_id: eval_region_id,
                is_rosetta,
                ..
            } => {
                let op = chain
                    .host_fn(host_fn_id)
                    .map(|spec| spec.name.clone())
                    .ok_or_else(|| {
                        GammaError::Arrival(ArrivalError::door_with_code(
                            "E-UNKNOWN-HOST-FN",
                            format!("unknown host_fn_id {host_fn_id} during playback"),
                        ))
                    })?;
                let coordinate = session.next_coordinate()?;
                let mut args_json = Vec::with_capacity(args.len());
                for &arg_id in &args {
                    args_json.push(value_to_json(eval.arena(), arg_id)?);
                }
                let args_hash = hash_host_args(&op, &args_json);

                match sigma.lookup_by_coordinate(
                    &session.region_id,
                    &op,
                    &coordinate,
                    Some(&args_hash),
                ) {
                    Err(divergence) => return Err(GammaError::ReplayDivergence(divergence)),
                    Ok(Some(record)) => {
                        session.replayed_count += 1;
                        if record.raised {
                            let code = record
                                .payload
                                .get("code")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("E-REPLAY-RAISE");
                            let msg = record
                                .payload
                                .get("message")
                                .and_then(serde_json::Value::as_str)
                                .unwrap_or("replayed host call raised an error");
                            eval.resume_with_error(ArrivalError::door_with_code(code, msg))?;
                        } else {
                            let val_id = decode_mint_value(
                                eval.arena_mut(),
                                exts,
                                record,
                                &mut session.degraded_extensions,
                            )?;
                            eval.resume_with_value(val_id)?;
                        }
                    }
                    Ok(None) => {
                        if allow_live_miss {
                            return Ok(ResumeOutcome::LiveHostCall(PendingLiveCall {
                                host_fn_id,
                                op,
                                region_id: session.region_id.clone(),
                                eval_region_id,
                                coordinate,
                                args,
                                args_json,
                                args_hash,
                                is_rosetta,
                            }));
                        }
                        return Err(GammaError::UnrecordedCrossing(UnrecordedCrossing {
                            region_id: session.region_id.clone(),
                            op,
                            coordinate,
                            args_hash,
                        }));
                    }
                }
            }
        }
    }
}

fn decode_mint_value(
    arena: &mut ValueArena,
    exts: &ExtensionRegistry,
    record: &MintRecord,
    degraded_out: &mut Vec<DegradedExtension>,
) -> Result<ValueId, ArrivalError> {
    // `merge_provenance` below mints a fresh slot on its own when `stamp_ids` is non-empty,
    // so only `ext` / `site_id` require pre-allocating a fresh slot during JSON decode.
    let needs_fresh_slot = record.ext.is_some() || record.site_id.is_some();
    let mut val_id = json_to_value(arena, &record.payload, needs_fresh_slot)?;

    if let Some(sid) = record.site_id
        && !ValueArena::is_canonical_singleton(val_id)
    {
        arena.set_site_id(val_id, sid);
    }

    if let Some(encoded) = &record.ext {
        match exts.decode_sigma(encoded) {
            Ok(entry) => {
                if !ValueArena::is_canonical_singleton(val_id) {
                    arena.attach_extension(val_id, entry);
                } else {
                    degraded_out.push(DegradedExtension {
                        op: record.op.clone(),
                        coordinate: record.coordinate.clone(),
                        type_name: encoded.type_name.clone(),
                        reason: format!(
                            "cannot attach extension '{}' onto singleton value kind '{}'",
                            encoded.type_name,
                            arena.kind(val_id).as_str()
                        ),
                    });
                }
            }
            Err(err) if err.code() == "E-UNKNOWN-EXTENSION" => {
                degraded_out.push(DegradedExtension {
                    op: record.op.clone(),
                    coordinate: record.coordinate.clone(),
                    type_name: encoded.type_name.clone(),
                    reason: err.message().to_string(),
                });
            }
            Err(err) => return Err(err),
        }
    }

    if !record.stamp_ids.is_empty() {
        let prov_id = arena.prov.from_members(record.stamp_ids.iter().copied());
        val_id = arena.merge_provenance(val_id, prov_id);
    }

    Ok(val_id)
}

/// Deterministic FNV-1a 64-bit hash over `(op, args)` using canonical sorted-key JSON
/// (identical across native and `wasm32-unknown-unknown`).
pub fn hash_host_args(op: &str, args: &[serde_json::Value]) -> String {
    let mut h = Fnv1a::new();
    h.write_str("arrival-args-v1");
    h.write_str(op);
    h.write_bytes(&(args.len() as u64).to_le_bytes());
    for arg in args {
        write_canonical_json(&mut h, arg);
    }
    format!("fnv1a64:{:016x}", h.finish())
}

struct Fnv1a(u64);

impl Fnv1a {
    const OFFSET: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x00000100000001b3;

    fn new() -> Self {
        Self(Self::OFFSET)
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    fn write_str(&mut self, s: &str) {
        self.write_bytes(&(s.len() as u64).to_le_bytes());
        self.write_bytes(s.as_bytes());
    }

    fn finish(self) -> u64 {
        self.0
    }
}

fn write_canonical_json(h: &mut Fnv1a, value: &serde_json::Value) {
    match value {
        serde_json::Value::Null => h.write_bytes(b"N"),
        serde_json::Value::Bool(true) => h.write_bytes(b"T"),
        serde_json::Value::Bool(false) => h.write_bytes(b"F"),
        serde_json::Value::Number(n) => {
            h.write_bytes(b"#");
            h.write_str(&n.to_string());
        }
        serde_json::Value::String(s) => {
            h.write_bytes(b"S");
            h.write_str(s);
        }
        serde_json::Value::Array(items) => {
            h.write_bytes(b"[");
            h.write_bytes(&(items.len() as u64).to_le_bytes());
            for item in items {
                write_canonical_json(h, item);
            }
            h.write_bytes(b"]");
        }
        serde_json::Value::Object(map) => {
            h.write_bytes(b"{");
            let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
            keys.sort_unstable();
            h.write_bytes(&(keys.len() as u64).to_le_bytes());
            for k in keys {
                h.write_str(k);
                write_canonical_json(h, &map[k]);
            }
            h.write_bytes(b"}");
        }
    }
}

/// Convert a JSON value into an arena [`ValueId`].
///
/// When `fresh_bool` is `true`, booleans allocate dedicated slots via
/// [`ValueArena::alloc_bool_fresh`] so attaching a `ValueExtension` or `site_id`
/// never mutates the arena's global `#t`/`#f` singletons.
pub fn json_to_value(
    arena: &mut ValueArena,
    value: &serde_json::Value,
    fresh_bool: bool,
) -> Result<ValueId, ArrivalError> {
    match value {
        serde_json::Value::Null => Ok(arena.nil()),
        serde_json::Value::Bool(b) => Ok(if fresh_bool {
            arena.alloc_bool_fresh(*b)
        } else {
            arena.bool_val(*b)
        }),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64()
                && (MIN_SAFE_INT..=MAX_SAFE_INT).contains(&i)
            {
                return Ok(arena.alloc_exact(AExact::from_int(i)?));
            }
            if let Some(u) = n.as_u64()
                && let Ok(i) = i64::try_from(u)
                && i <= MAX_SAFE_INT
            {
                return Ok(arena.alloc_exact(AExact::from_int(i)?));
            }
            Ok(arena.alloc_inexact(AInexact(n.as_f64().unwrap_or(f64::NAN))))
        }
        serde_json::Value::String(s) => Ok(arena.alloc_string(s.as_str())),
        serde_json::Value::Array(items) => {
            let mut elems = Vec::with_capacity(items.len());
            for item in items {
                elems.push(json_to_value(arena, item, false)?);
            }
            Ok(arena.alloc_vector(&elems, ValueFlags::NONE))
        }
        serde_json::Value::Object(map) => {
            let mut entries = Vec::with_capacity(map.len());
            for (k, v) in map {
                let key = arena.alloc_keyword(k);
                let val = json_to_value(arena, v, false)?;
                entries.push((key, val));
            }
            Ok(arena.alloc_dict(&entries, ValueFlags::NONE))
        }
    }
}

/// Canonical JSON serializer shared by `gamma` replay and `arrival-engine-wasm`
/// recording so `hash_host_args` produces identical hashes on both paths.
pub fn canonical_sigma_json(
    arena: &ValueArena,
    id: ValueId,
) -> Result<serde_json::Value, ArrivalError> {
    value_to_json(arena, id)
}

/// Convert an arena [`ValueId`] into a JSON value for `SigmaStore` persistence and
/// deterministic `args_hash` computation.
pub fn value_to_json(arena: &ValueArena, id: ValueId) -> Result<serde_json::Value, ArrivalError> {
    let mut active = HashSet::new();
    value_to_json_inner(arena, id, &mut active)
}

fn value_to_json_inner(
    arena: &ValueArena,
    id: ValueId,
    active: &mut HashSet<OriginId>,
) -> Result<serde_json::Value, ArrivalError> {
    let slot = arena.slot(id);
    match slot.payload {
        ValuePayload::Nil | ValuePayload::Void | ValuePayload::Eof => Ok(serde_json::Value::Null),
        ValuePayload::Bool(b) => Ok(serde_json::Value::Bool(b)),
        ValuePayload::Exact(e) => {
            if e.denom() == 1 {
                Ok(serde_json::Value::Number(e.num().into()))
            } else {
                let f = (e.num() as f64) / (e.denom() as f64);
                Ok(serde_json::Number::from_f64(f)
                    .map(serde_json::Value::Number)
                    .unwrap_or(serde_json::Value::Null))
            }
        }
        ValuePayload::Inexact(i) => Ok(serde_json::Number::from_f64(i.0)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null)),
        ValuePayload::Char(c) => Ok(serde_json::Value::String(c.to_string())),
        ValuePayload::Symbol(s) | ValuePayload::Keyword(s) => {
            Ok(serde_json::Value::String(arena.symbol_name(s).to_owned()))
        }
        ValuePayload::String(_) => {
            let s = arena.as_string(id).unwrap_or_default();
            Ok(serde_json::Value::String(s.to_owned()))
        }
        ValuePayload::Bytevector { .. } => {
            let bytes = arena.as_bytevector(id).unwrap_or(&[]);
            Ok(serde_json::Value::Array(
                bytes
                    .iter()
                    .map(|&b| serde_json::Value::Number(u64::from(b).into()))
                    .collect(),
            ))
        }
        ValuePayload::Pair { .. } => {
            if !active.insert(slot.origin) {
                return Err(ArrivalError::door_with_code(
                    "E-SIGMA-NON-SERIALIZABLE",
                    "cannot serialize cyclic pair structure to SigmaStore JSON",
                ));
            }
            let (items, tail) = arena.split_list(id);
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(value_to_json_inner(arena, item, active)?);
            }
            if !matches!(arena.slot(tail).payload, ValuePayload::Nil) {
                out.push(value_to_json_inner(arena, tail, active)?);
            }
            active.remove(&slot.origin);
            Ok(serde_json::Value::Array(out))
        }
        ValuePayload::Vector { .. } => {
            if !active.insert(slot.origin) {
                return Err(ArrivalError::door_with_code(
                    "E-SIGMA-NON-SERIALIZABLE",
                    "cannot serialize cyclic vector to SigmaStore JSON",
                ));
            }
            let elems = arena.as_vector(id).unwrap_or(&[]);
            let mut out = Vec::with_capacity(elems.len());
            for &el in elems {
                out.push(value_to_json_inner(arena, el, active)?);
            }
            active.remove(&slot.origin);
            Ok(serde_json::Value::Array(out))
        }
        ValuePayload::Dict { .. } => {
            if !active.insert(slot.origin) {
                return Err(ArrivalError::door_with_code(
                    "E-SIGMA-NON-SERIALIZABLE",
                    "cannot serialize cyclic dict to SigmaStore JSON",
                ));
            }
            let entries = arena.as_dict(id).unwrap_or(&[]);
            let mut map = serde_json::Map::with_capacity(entries.len());
            for &(k, v) in entries {
                let key = match arena.slot(k).payload {
                    ValuePayload::Keyword(s) | ValuePayload::Symbol(s) => {
                        arena.symbol_name(s).to_owned()
                    }
                    ValuePayload::String(_) => arena.as_string(k).unwrap_or_default().to_owned(),
                    _ => arena.format_datum(k),
                };
                map.insert(key, value_to_json_inner(arena, v, active)?);
            }
            active.remove(&slot.origin);
            Ok(serde_json::Value::Object(map))
        }
        ValuePayload::Lambda(_)
        | ValuePayload::NativeProc(_)
        | ValuePayload::KernelKeyword(_)
        | ValuePayload::HostProc(_)
        | ValuePayload::HostObject(_)
        | ValuePayload::HostArray(_)
        | ValuePayload::OpaqueHandle(_) => Err(ArrivalError::door_with_code(
            "E-SIGMA-NON-SERIALIZABLE",
            format!(
                "cannot serialize value of kind '{}' to SigmaStore JSON",
                slot.kind().as_str()
            ),
        )),
    }
}
