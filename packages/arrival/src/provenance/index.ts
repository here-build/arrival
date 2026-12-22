// `@here.build/arrival/provenance` — P12 capture spine + prospective wireframe.
// MobX-free: captures a finished trace; never drives the evaluator.
//
// Surfaces:
//   - Trace capture — `EvalTrace` / `Invocation` / `NodeRecord` / `snapshotTrace`
//   - Scope identity — `scopeId` / `headOf` / `userCallSite`
//   - Wireframe plane — `buildWireframe` (+ `baseNamePredicate(env)`, its production
//     `isBaseName`), slice/defines, `hermeticApply` (γ)
//   - Lineage classifier — `classify` / `fieldResolve` (static plane + analysis consumers)
//
// Forest/region/flow-graph analysis lives in `@here.build/arrival-provenance`
// under `/analysis`, not here.

export { EvalTrace, Invocation, NodeRecord, DEFAULT_TRACE_CAP, type InvocationState } from "./trace.js";
export { snapshotTrace, peelSnapshotValue, type PlainTrace, type PlainInv } from "./trace-snapshot.js";
export { headOf, scopeId, SITE_ID, siteIdOf, userCallSite } from "./scope-id.js";
export {
  bindingEntries,
  clauseElements,
  literalElements,
  kindOf,
  isPair,
  isSymbol,
  symName,
  symSourceName,
  chain,
  walkQuasi,
  type BindingEntry,
  type DuckPair,
  type DuckSymbol,
} from "./surface.js";

// ── Primitive layer (re-exported by arrival-provenance's default entry) ──
export type { SourceLocation } from "../errors.js";
export {
  buildSlice,
  buildSliceFromForms,
  writeForm,
  referencedSymbols,
  defineNameOf,
  topLevelBindingNames,
  lastTopLevelForm,
  resolveReadIds,
  type FormSliceMint,
  type Slice,
  type SliceMintInput,
} from "./slice.js";
export {
  type DefineTemplate,
  type EmittedWire,
  type Wire,
  type WireConsumer,
  type WireFact,
  type WireParam,
  type WirePathStep,
  type WireSlot,
  type WireframeGraph,
  type WireframeNode,
  type WireframeProgram,
} from "./wireframe/types.js";
export { buildWireframe, type WireframeBuildOptions } from "./wireframe/builder.js";
export { baseNamePredicate } from "./base-names.js";
export { hermeticApply, type HermeticApplyOptions } from "./gamma.js";
export { execWireApplication } from "../eval/generator-exec.js";

// Cross-package reads from arrival-provenance `/analysis` (lineage engine stays core).
export {
  classify,
  countCone,
  countOpaqueNodes,
  fieldCone,
  fieldResolve,
  fullCone,
  isCallableEffectful,
  isEffectfulExpr,
  validateCallbackEffects,
  type LineageNode,
  type Bindings,
  type Classifier,
} from "./lineage.js";
export { slotsOf, type AutoBindings } from "./lineage-auto-bindings.js";
export { parseProgram, type ParsedProgram } from "../eval/exec-phases.js";
export { flushEmission, type ClosureSite, type RecordCoordinate } from "../eval/provenance-hooks.js";
export type { RunEmission } from "../run/RunContext.js";
export { ReplayDivergenceError, ReplayRaise, ReplayScopeError, SnapshotError, EpochRefusalError } from "../errors.js";
export {
  FrozenMints,
  defaultWireframeBuildOptions,
  replayBetweenRecords,
  replayGraphEgress,
  replayProgramWithPlayback,
  resumeExec,
  type PlaybackEntry,
  type PlaybackReplayOptions,
  type ReplayGraphOptions,
  type ReplayedValue,
  type ResumeExecOptions,
  type ResumeExecResult,
  type TrackPath,
} from "./replay.js";
export { walkGraphReplay, type ReplayWalkStep } from "./replay-walk.js";
export { revolvePlan, type RevolveSchedule } from "./revolve.js";
export {
  EventSourcedSession,
  restoreSession,
  snapshotSession,
  type SerializedLambda,
  type SessionEventLog,
  type SessionSnapshot,
  type SnapshotDatum,
} from "./session-snapshot.js";
export {
  SigmaStore,
  type SigmaArgsHashHit,
  type SigmaCheckpointEntry,
  type SigmaCheckpointKey,
  type SigmaCoordinateQuery,
  type SigmaMintEntry,
  type SigmaPlaybackEntry,
  type SigmaRunCacheOptions,
  type SigmaStoreSnapshot,
} from "./store/sigma.js";
export { foldRegionStream, type RegionFoldState } from "./store/fold.js";
export {
  coordinatePrecedes,
  coordinatesAreConcurrent,
  recordIdKey,
  stripBranchTrackSegments,
  type OrdinalPath,
  type RecordId,
  type RegionId,
} from "./store/ids.js";
export type { CrossingLifecycleEvent, MintRecord, ProvenanceRecord } from "./store/records.js";
export { burst, MemoryEffectLog } from "../run/effect-log.js";
