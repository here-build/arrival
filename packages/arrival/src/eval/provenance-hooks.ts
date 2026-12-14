/**
 * Evaluator-side emission hook: port sites (membrane penetrations — rosetta
 * exits, source-roled mints) inside `src/eval/*`. The emission target (store ports,
 * region, port coordinate) is NOT ambient: it rides the run as `RunContext.emission`
 * (docs/execution.md §3, P19), so concurrent recording runs on one isolate cannot
 * cross, and the run-flag `RunContext.silent` suppresses the mint for hermetic γ replay.
 *
 * WHY NOT STRUCTURAL DETECTION: rosetta mint paths flip
 * `inv.isProvenancePoint` when an invocation id is live. This hook reuses that
 * signal after the fact — a detached sidecar, not a special-case of every apply.
 *
 * DETACHED, NOT INLINE: `notePotentialRosettaExit` never wraps or awaits the
 * value/Promise the trampoline yields — it attaches its own independent
 * `.then`/`.catch` (or runs sync off to the side) so a slow/failed emission
 * never perturbs the real call's timing, identity, or outcome.
 *
 * MINT IDENTITY: one run's emission names ONE static coordinate, yet a run can cross the
 * membrane many times; the store upserts by `RecordId`, so every mint takes the next
 * per-crossing instance ordinal appended to the coordinate's ordinal path
 * (`claimInstanceOrdinal`, shared with track events so kinds cannot collide).
 */
import type { Invocation } from "./dynamic-call-site.js";
import { is_promise } from "../values/value-guards.js";
import {
  claimInstanceOrdinal,
  emitMint,
  emitTrackClose,
  emitTrackOpen,
  flushEmission as flushEmissionWrites,
  getTrackResumeSeed,
  seedInstanceOrdinal,
  trackEmission,
} from "../provenance/store/emit.js";
import {
  appendOrdinal,
  PARALLEL_BRANCH_MARKER,
  type OrdinalPath,
  type RecordId,
  type RegionEpoch,
  type TemplateHash,
} from "../provenance/store/ids.js";
import { AValue } from "../values/primitives/AValue.js";
import { _linkRosettaExitHook } from "../values/primitives/ARosettaProcedure.js";
import { peelSnapshotValue } from "../provenance/trace-snapshot.js";
import { ArrivalError, rawRaisedValues } from "../errors.js";
import { isCrossingRaise, raiseMessage } from "../membrane/crossing-raise.js";
import type { RunContext, RunEmission } from "../run/RunContext.js";
import type { SchemeValue } from "../values/types.js";

/** One port's static address — everything an emission needs BESIDES which
 *  store/region to write to (the rest of `RunEmission`). */
export interface RecordCoordinate {
  readonly templateHash: TemplateHash;
  readonly ordinalPath: OrdinalPath;
  readonly regionEpoch: RegionEpoch;
}

/** A closure node's static address, derived by the recording host from the wireframe over the SAME
 *  parsed forms the run evaluates (`WireframeProgram.closureSites`, keyed by the lambda's BODY
 *  list — the pair a `lambda` literal and a `(define (f …) …)` shorthand share with their wireframe form): `templateHash` = content hash of the closure's private template (shared by every
 *  site of an identical lambda), `rootOrdinal` = the closure node's index in its enclosing graph. */
export interface ClosureSite {
  readonly templateHash: TemplateHash;
  readonly rootOrdinal: number;
}

/**
 * One closure CALL's emission window — a TRACK (docs/PROVENANCE.md §3): ports inside the call emit
 * under `coordinate` (= `[...parent, rootOrdinal, k]`, k = this call's instance among the parent's
 * calls of that site index), and the call opens/closes a track record at it. The parent is the
 * CALLER's window when the call runs in an apply site's synchronous prologue — calls within one
 * track are sequential, so `k` cannot depend on how sibling tracks interleave — else the window
 * that DEFINED the closure (evaluator.ts picks it; replay.ts `callerInstance` mirrors the rule).
 * Held on run-scoped state: the counters live on the parent window / the run's emission, never
 * module state.
 */
export interface ClosureCallWindow {
  readonly coordinate: RecordCoordinate;
  /** Next call ordinal per closure site INDEX (`ClosureSite.rootOrdinal`), for calls whose parent is
   *  this window. Keyed by index, not site, so two sites sharing an index still get distinct paths. */
  readonly calls: Map<number, number>;
  /** Next instance ordinal for events (port mints, track open/close) at this window. */
  instance: number;
  /** Logical step/fork counter shared across sync/async/parallel: playback advances it without burning durable `instance` ordinals; live mints sync via `Math.max(step, instance)`. */
  logicalStep?: number;
  /** Real enclosing closure owner when this window is a branch (`undefined` = closure window, `null` = root branch, `ClosureCallWindow` = enclosing closure); keeps tracks from nesting under `[-1, i]`. */
  readonly closureParent?: ClosureCallWindow | null;
}

/** Run-scoped root counters: the calls whose parent is the run's own root coordinate. */
const rootCalls = new WeakMap<RunEmission, Map<number, number>>();

/** Per-run provenance point stamp counter when running without EvalTrace (`inv.id`). */
const runStampCounters = new WeakMap<RunContext, number>();
/** Per-run untraced stamp counter for crossings inside untraced scopes (e.g. capability `symbol.define`) while EvalTrace is active (> DEFAULT_TRACE_CAP, < SENTINEL_BASE). */
const untracedStampCounters = new WeakMap<RunContext, number>();
const UNTRACED_STAMP_BASE = 1 << 20;

/** Root logical fork/step counter per run; synced up to `claimInstanceOrdinal(emission) + 1` in `mintId` so resumed live forks never collide with seeded ordinals. */
const rootLogicalSteps = new WeakMap<RunContext, number>();

function claimRootLogicalStep(runCtx: RunContext): number {
  const step = rootLogicalSteps.get(runCtx) ?? 0;
  rootLogicalSteps.set(runCtx, step + 1);
  return step;
}

export function claimRunStampId(runCtx: RunContext): number {
  const next = (runStampCounters.get(runCtx) ?? 0) + 1;
  runStampCounters.set(runCtx, next);
  return next;
}

/** Claim a unique stamp id that cannot collide with EvalTrace's low integer invocation ids (`0..DEFAULT_TRACE_CAP`). */
export function claimUntracedStampId(runCtx: RunContext): number {
  const next = (untracedStampCounters.get(runCtx) ?? UNTRACED_STAMP_BASE) + 1;
  untracedStampCounters.set(runCtx, next);
  return next;
}

/** Advance run-local stamp counter past recorded playback stamps while staying below `SENTINEL_BASE = 1 << 30` (`replay.ts`) so sentinel stamps never push live stamps into the sentinel band. */
export function bumpRunStampCounter(runCtx: RunContext, stampIds: readonly number[]): void {
  let cur = runStampCounters.get(runCtx) ?? 0;
  let untracedCur = untracedStampCounters.get(runCtx) ?? UNTRACED_STAMP_BASE;
  for (const id of stampIds) {
    if (id < 1 << 29) {
      if (id > UNTRACED_STAMP_BASE) {
        if (id > untracedCur) untracedCur = id;
      } else if (id > cur) {
        cur = id;
      }
    }
  }
  if (cur > (runStampCounters.get(runCtx) ?? 0)) runStampCounters.set(runCtx, cur);
  if (untracedCur > (untracedStampCounters.get(runCtx) ?? UNTRACED_STAMP_BASE)) {
    untracedStampCounters.set(runCtx, untracedCur);
  }
}

export function flushEmission(emission: RunEmission): Promise<void> {
  return flushEmissionWrites(emission);
}

/**
 * Open a closure call's window and its track (`track-open` now; the returned `close()` emits
 * `track-close`). `undefined` unless the run carries an emission target and `site` is a known closure.
 *
 * A SILENT run (hermetic playback replay) still opens the window — coordinates are how a replay
 * addresses the recorded payloads (`replay.ts`, D1) — but writes nothing: the counters advance exactly
 * as in the recording run, so a replayed call lands on the SAME `[…enclosing, r_C, k]` path.
 */
export function openClosureCall(
  runCtx: RunContext,
  parent: ClosureCallWindow | undefined,
  site: ClosureSite | undefined,
): { readonly window: ClosureCallWindow; readonly close: () => void } | undefined {
  const emission = runCtx.emission;
  if (emission === undefined || site === undefined) return undefined;
  const silent = runCtx.silent;
  // Unwrap parallel branches to real closure owner so `replay.ts` closure track numbering stays free of `[-1, i]`.
  const closureOwner = parent?.closureParent === undefined ? parent : (parent.closureParent ?? undefined);
  let counters = closureOwner?.calls;
  if (counters === undefined) {
    counters = rootCalls.get(emission) ?? new Map<number, number>();
    rootCalls.set(emission, counters);
  }
  const k = counters.get(site.rootOrdinal) ?? 0;
  counters.set(site.rootOrdinal, k + 1);
  const base = closureOwner?.coordinate ?? emission.coordinate;
  const coordinate: RecordCoordinate = {
    templateHash: site.templateHash,
    ordinalPath: appendOrdinal(appendOrdinal(base.ordinalPath, site.rootOrdinal), k),
    regionEpoch: base.regionEpoch,
  };
  const window: ClosureCallWindow = { coordinate, calls: new Map(), instance: 0, logicalStep: 0 };
  const eventId = (): RecordId => ({
    templateHash: coordinate.templateHash,
    ordinalPath: appendOrdinal(coordinate.ordinalPath, window.instance++),
    regionEpoch: coordinate.regionEpoch,
  });
  const trackSeed = getTrackResumeSeed(emission, coordinate.ordinalPath);
  const openId = eventId();
  if (!silent && !trackSeed?.hasOpen) {
    trackEmission(emission, emitTrackOpen({ store: emission.store, regionId: emission.regionId, id: openId }));
  }
  if (trackSeed !== undefined && trackSeed.nextOrdinal > window.instance) {
    window.instance = trackSeed.nextOrdinal;
  }
  let closed = false;
  return {
    window,
    close: () => {
      if (closed) return;
      closed = true;
      const closeId = eventId();
      if (silent || trackSeed?.hasClose) return;
      trackEmission(
        emission,
        emitTrackClose({ store: emission.store, regionId: emission.regionId, id: closeId, settled: true }),
      );
    },
  };
}

/**
 * Open deterministic parallel branch windows `[...parent, forkOrd, PARALLEL_BRANCH_MARKER, i]` synchronously
 * before launch so async completion order never scrambles coordinates; `seedInstanceOrdinal` reserves `forkOrd` against colliding root crossings.
 */
export function openParallelBranches(
  runCtx: RunContext,
  parent: ClosureCallWindow | undefined,
  count: number,
): readonly ClosureCallWindow[] {
  const emission = runCtx.emission;
  let forkOrd: number;
  if (parent === undefined) {
    forkOrd = claimRootLogicalStep(runCtx);
    if (emission !== undefined) seedInstanceOrdinal(emission, forkOrd + 1);
  } else {
    forkOrd = parent.logicalStep ?? parent.instance;
    parent.logicalStep = forkOrd + 1;
    if (parent.instance <= forkOrd) parent.instance = forkOrd + 1;
  }
  const base = parent?.coordinate ?? emission?.coordinate ?? { templateHash: "", ordinalPath: [0], regionEpoch: "" };
  let closureParent: ClosureCallWindow | null;
  if (parent === undefined) {
    closureParent = null;
  } else {
    closureParent = parent.closureParent === undefined ? parent : parent.closureParent;
  }
  const branches: ClosureCallWindow[] = [];
  for (let i = 0; i < count; i++) {
    const branchPath: OrdinalPath = [...base.ordinalPath, forkOrd, PARALLEL_BRANCH_MARKER, i];
    const seed = emission === undefined ? undefined : getTrackResumeSeed(emission, branchPath);
    branches.push({
      coordinate: {
        templateHash: base.templateHash,
        ordinalPath: branchPath,
        regionEpoch: base.regionEpoch,
      },
      calls: new Map(),
      instance: seed?.nextOrdinal ?? 0,
      logicalStep: 0,
      closureParent,
    });
  }
  return branches;
}

/** Advance `logicalStep` on playback hit without advancing durable `instance` ordinals (already seeded by `seedResumeEmission`). */
export function advanceLogicalStep(runCtx: RunContext, window: ClosureCallWindow | undefined): number {
  if (window === undefined) {
    return claimRootLogicalStep(runCtx);
  }
  const step = window.logicalStep ?? window.instance;
  window.logicalStep = step + 1;
  return step;
}

/** Claim a coordinate path for non-emitting CQS/effect/read-guard runs without writing to Sigma. */
export function claimCrossingCoordinate(runCtx: RunContext, window: ClosureCallWindow | undefined): OrdinalPath {
  if (window !== undefined) {
    const step = window.logicalStep ?? window.instance;
    window.logicalStep = step + 1;
    const ord = Math.max(step, window.instance);
    window.instance = ord + 1;
    return appendOrdinal(window.coordinate.ordinalPath, ord);
  }
  return [0, claimRootLogicalStep(runCtx)];
}

/** Allocate the coordinate for a port crossing (innermost window or root); syncs `rootLogicalSteps` to `claimed + 1` so post-underflow forks avoid colliding with seeded ordinals. */
export function mintId(emission: RunEmission, window: ClosureCallWindow | undefined, runCtx?: RunContext): RecordId {
  if (window !== undefined) {
    const step = window.logicalStep ?? window.instance;
    window.logicalStep = step + 1;
    const ord = Math.max(step, window.instance);
    window.instance = ord + 1;
    return {
      templateHash: window.coordinate.templateHash,
      ordinalPath: appendOrdinal(window.coordinate.ordinalPath, ord),
      regionEpoch: window.coordinate.regionEpoch,
    };
  }
  const claimed = claimInstanceOrdinal(emission);
  if (runCtx !== undefined) {
    const prev = rootLogicalSteps.get(runCtx) ?? 0;
    rootLogicalSteps.set(runCtx, Math.max(prev + 1, claimed + 1));
  }
  const { coordinate } = emission;
  return {
    templateHash: coordinate.templateHash,
    ordinalPath: appendOrdinal(coordinate.ordinalPath, claimed),
    regionEpoch: coordinate.regionEpoch,
  };
}

/** Structural shape of the per-invocation mint flag — opaque Invocation
 *  narrowed structurally (provenance/trace.ts owns the real shape). */
interface ProvenancePointInvocation {
  readonly id?: number;
  readonly isProvenancePoint?: boolean;
}

/** Peel a settled call result into a mint's payload shape — safe across raw binary/non-AValue results. */
function payloadOf(value: SchemeValue): { readonly value: unknown; readonly stampIds: readonly number[] } {
  const stampIds = value instanceof AValue ? [...value.provenance] : [];
  return { value: peelSnapshotValue(value), stampIds };
}

export interface RosettaExitMeta {
  readonly op?: string;
  readonly site?: string;
  readonly siteId?: string;
  readonly rootSite?: string;
  readonly argsHash?: string;
  readonly mintsPoint?: boolean;
}

const crossingRaiseRecords = new WeakMap<object, { readonly recordId: RecordId }>();
const emissionHandledCallbacks = new WeakMap<RunEmission, (id: RecordId) => void>();

/** Associate a thrown crossing-raise error object (and its unwrapped cause, if any) with its emitted `RecordId`. */
export function bindCrossingRaiseRecord(error: unknown, recordId: RecordId): void {
  if (error === null || typeof error !== "object") return;
  const entry = { recordId };
  crossingRaiseRecords.set(error, entry);
  if (error instanceof ArrivalError && error.cause !== undefined && typeof error.cause === "object") {
    crossingRaiseRecords.set(error.cause, entry);
  }
}

/** Register a per-emission callback invoked when a raised crossing is caught and handled cleanly. */
export function registerEmissionHandledCallback(emission: RunEmission, fn: (id: RecordId) => void): void {
  emissionHandledCallbacks.set(emission, fn);
}

/** Notify the active emission that `error` (from a raised crossing) was caught and recovered from. */
export function markCrossingRaiseHandled(runCtx: RunContext, error: unknown): void {
  const emission = runCtx.emission;
  if (emission === undefined || runCtx.silent) return;
  const cb = emissionHandledCallbacks.get(emission);
  if (cb === undefined || error === null || typeof error !== "object") return;
  let bound = crossingRaiseRecords.get(error);
  if (bound === undefined && error instanceof ArrivalError) {
    if (error.cause !== undefined && typeof error.cause === "object") {
      bound = crossingRaiseRecords.get(error.cause);
    }
    if (bound === undefined) {
      const raw = rawRaisedValues.get(error);
      if (raw !== null && typeof raw === "object") {
        bound = crossingRaiseRecords.get(raw);
      }
    }
  }
  if (bound !== undefined) cb(bound.recordId);
}

export function emitCrossingMint(opts: {
  readonly runCtx: RunContext;
  readonly id: RecordId;
  readonly op: string;
  readonly site?: string;
  readonly siteId?: string;
  readonly rootSite?: string;
  readonly argsHash?: string;
  readonly value: unknown;
  readonly stampIds: readonly number[];
  readonly raised?: true;
}): void {
  const emission = opts.runCtx.emission;
  if (emission === undefined || opts.runCtx.silent) return;
  trackEmission(
    emission,
    emitMint({
      store: emission.store,
      payloads: emission.payloads,
      regionId: emission.regionId,
      id: opts.id,
      op: opts.op,
      ...(opts.site === undefined ? {} : { site: opts.site }),
      ...(opts.siteId === undefined ? {} : { siteId: opts.siteId }),
      ...(opts.rootSite === undefined ? {} : { rootSite: opts.rootSite }),
      ...(opts.argsHash === undefined ? {} : { argsHash: opts.argsHash }),
      value: opts.value,
      stampIds: opts.stampIds,
      ...(opts.raised === true ? { raised: true as const } : {}),
    }),
  );
}

/**
 * THE hook — call from evaluator.ts / applyCallback for non-baked Rosetta exits
 * (e.g. hostFnToCallable / playback). Detached from `result`; tracks in-flight writes
 * for `flushEmission`.
 */
export function notePotentialRosettaExit(
  runCtx: RunContext,
  inv: Invocation,
  result: SchemeValue | Promise<SchemeValue>,
  window?: ClosureCallWindow,
  meta?: RosettaExitMeta,
): void {
  const emission = runCtx.emission;
  if (emission === undefined) return;
  // Silent run (γ / glass whole-program replay) suppresses this mint — a run flag, not a holder.
  if (runCtx.silent) return;
  const point = inv as ProvenancePointInvocation | undefined;
  const forcedPoint = meta?.mintsPoint === true;
  if (!forcedPoint && (point === undefined || typeof point.id !== "number")) return;

  // An async crossing's id is claimed at call START (ordinals follow start order, which is
  // deterministic; completion order is not — P18). A sync result settles immediately, so its claim
  // below is the same moment. A non-point async call wastes its ordinal: ids stay unique, gaps are inert.
  const started = is_promise(result) ? mintId(emission, window, runCtx) : undefined;
  const rootSite = meta?.rootSite ?? runCtx.observation.rootSite;
  const recordMeta = {
    ...(meta?.op === undefined ? {} : { op: meta.op }),
    ...(meta?.site === undefined ? {} : { site: meta.site }),
    ...(meta?.siteId === undefined ? {} : { siteId: meta.siteId }),
    ...(rootSite === undefined ? {} : { rootSite }),
    ...(meta?.argsHash === undefined ? {} : { argsHash: meta.argsHash }),
  };

  const settle = (value: SchemeValue): void => {
    try {
      // Read AFTER settlement — rosetta mint flips this flag synchronously before
      // the wrapper Promise resolves.
      if (!forcedPoint && point?.isProvenancePoint !== true) return;
      const { value: peeled, stampIds } = payloadOf(value);
      const id = started ?? mintId(emission, window, runCtx);
      trackEmission(
        emission,
        emitMint({
          store: emission.store,
          payloads: emission.payloads,
          regionId: emission.regionId,
          id,
          ...recordMeta,
          value: peeled,
          stampIds,
        }),
      );
    } catch {
      // Fire-and-forget sidecar must never escape into an unhandled async rejection.
    }
  };

  const settleRaised = (error: unknown): void => {
    // Only a HOST crossing's throw is a recorded raise; validation/abort errors mint nothing.
    if (!isCrossingRaise(error)) return;
    const id = started ?? mintId(emission, window, runCtx);
    bindCrossingRaiseRecord(error, id);
    trackEmission(
      emission,
      emitMint({
        store: emission.store,
        payloads: emission.payloads,
        regionId: emission.regionId,
        id,
        ...recordMeta,
        value: raiseMessage(error),
        stampIds: [],
        raised: true,
      }),
    );
  };

  if (is_promise(result)) {
    void (result as Promise<SchemeValue>).then(settle, settleRaised);
  } else {
    settle(result);
  }
}

// Late-bound registration breaks the `values/primitives/ARosettaProcedure.ts` ↔ `eval/provenance-hooks.ts` cycle.
_linkRosettaExitHook((runCtx, inv, result, window) => {
  notePotentialRosettaExit(runCtx, inv as Invocation, result, window as ClosureCallWindow | undefined);
});
