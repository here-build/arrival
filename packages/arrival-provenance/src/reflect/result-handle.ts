// result-handle.ts — the handle a `(require/eval …)` / `(require/call …)` hands back to DISCOVERY.
//
// A run is CAUSAL by default (the cheap, sequential reduction — an untraced `runProgram`): the VALUE
// comes back fast and almost always succeeds. Provenance is the TELEOLOGICAL view — the whole
// derivation grasped at once (`why`/`where`/`how`/`dag`) — and it is built LAZILY, by a replay-bound
// traced re-run, only when first asked. A causal run reads the program forward one step at a time;
// a teleological run holds the entire computation as a single object.
//
// The payoff: value-delivery and provenance are independent failure domains. The data path can't be
// taken down by tracing overhead — only the lazy provenance re-run can hit the trace cap, and when it
// does it surfaces a "provenance unavailable here" door while `(result-value h)` still returns the data.
//
// A THIRD view, `attested()`, answers a different question — can this value be TRUSTED, not
// where did it come from. Same single-flight memoize-once discipline as `teleological()`.
// `attested()` resolves with a REAL, per-leaf verdict when the host-injected `attestProvider`
// capability is present, and throws when it is not; `grounded?`/`attest` call it first and fall
// back to a per-leaf trace-based advisory on unavailable errors (while rethrowing cancellations).
//
// HOST-INJECTED CAPABILITIES (#23/#15/T6c) — `capabilities` is the seam a host that already
// depends on both this analysis plane and the compiler (mcp-worker's `discovery-run.ts`) uses to
// hand this handle wiring `/reflect` must not build for itself:
//   - `circuitProvider` lets `circuitOf` (handle-provenance.ts) render a REAL static attribution
//     circuit instead of its architectural door.
//   - `boxedValue` is the RAW pre-`toJS`-peel AValue behind `value`.
//   - `attestProvider` (T6c) is the live static∧probe conjunction, per leaf.
//   - `attestFieldProvider` (BC-4) seals one addressed field (`:at <path>`).

import { parse, type EnvCapability, type SchemeValue } from "@here.build/arrival";
import { arrival } from "@here.build/arrival/host-internals";
import {
  buildWireframe,
  defaultWireframeBuildOptions,
  type OrdinalPath,
  type RegionId,
  type SigmaStore,
  type WireframeBuildOptions,
  type WireframeProgram,
} from "@here.build/arrival/provenance";

import type { EvalTrace } from "../trace.js";
import { detachEgressProxies } from "./wire-safe.js";

/** Extract an explicit cancellation reason from an aborted `AbortSignal`. */
export function abortReasonOf(signal: AbortSignal): unknown {
  const reason: unknown = signal.reason;
  return reason === undefined ? new DOMException("The operation was aborted.", "AbortError") : reason;
}

/** True iff `signal` aborted and `error` represents cancellation (not a permanent runtime failure). */
export function isAbortFailure(signal: AbortSignal | undefined, error: unknown): boolean {
  if (!signal?.aborted) return false;
  const reason: unknown = signal.reason;
  if (reason !== undefined && error === reason) return true;
  if (error instanceof DOMException && error.name === "AbortError") return true;
  return (
    error instanceof Error &&
    (error.name === "AbortError" || error.name === "TimeoutError" || /abort/i.test(error.name))
  );
}

function raceWithSignal<T>(
  promise: Promise<T>,
  signal: AbortSignal | undefined,
  onAbort?: () => void,
  onSettle?: () => void,
): Promise<T> {
  if (signal === undefined) {
    return onSettle === undefined
      ? promise
      : promise.finally(() => {
          onSettle();
        });
  }
  if (signal.aborted) {
    onAbort?.();
    return Promise.reject(abortReasonOf(signal) as Error);
  }
  return new Promise<T>((resolve, reject) => {
    let settled = false;
    const onSignalAbort = (): void => {
      if (settled) return;
      settled = true;
      onAbort?.();
      reject(abortReasonOf(signal) as Error);
    };
    signal.addEventListener("abort", onSignalAbort, { once: true });
    promise.then(
      (val) => {
        if (settled) return;
        settled = true;
        signal.removeEventListener("abort", onSignalAbort);
        onSettle?.();
        resolve(val);
      },
      (error: unknown) => {
        if (settled) return;
        settled = true;
        signal.removeEventListener("abort", onSignalAbort);
        onSettle?.();
        reject(error as Error);
      },
    );
  });
}

async function runFlightStart<T>(start: (signal: AbortSignal) => Promise<T>, signal: AbortSignal): Promise<T> {
  return await start(signal);
}

interface InFlight<T> {
  promise: Promise<T>;
  readonly controller: AbortController;
  waiters: number;
}

function driveSingleFlight<T>(opts: {
  signal: AbortSignal | undefined;
  cachedValue: T | undefined;
  cachedError: Error | undefined;
  missingError: () => Error;
  start: ((signal: AbortSignal) => Promise<T>) | undefined;
  wrapError: (error: unknown) => Error;
  getFlight: () => InFlight<T> | undefined;
  setFlight: (f: InFlight<T> | undefined) => void;
  setSuccess: (v: T) => void;
  setPermanentError: (e: Error) => void;
}): Promise<T> {
  const {
    signal,
    cachedValue,
    cachedError,
    missingError,
    start,
    wrapError,
    getFlight,
    setFlight,
    setSuccess,
    setPermanentError,
  } = opts;

  if (signal?.aborted) return Promise.reject(abortReasonOf(signal) as Error);
  if (cachedError !== undefined) return Promise.reject(cachedError);
  if (cachedValue !== undefined) return Promise.resolve(cachedValue);
  if (!start) {
    const err = missingError();
    setPermanentError(err);
    return Promise.reject(err);
  }

  let flight = getFlight();
  if (flight === undefined) {
    const controller = new AbortController();
    const raw = runFlightStart(start, controller.signal);
    const created: InFlight<T> = { promise: raw, controller, waiters: 0 };
    const promise = raw.then(
      (value) => {
        // Guard against clearing a newer flight already started after an all-waiters-abort reset.
        if (getFlight() === created) setFlight(undefined);
        setSuccess(value);
        return value;
      },
      (error: unknown) => {
        if (getFlight() === created) setFlight(undefined);
        if (controller.signal.aborted && isAbortFailure(controller.signal, error)) {
          throw error;
        }
        const wrapped = wrapError(error);
        setPermanentError(wrapped);
        throw wrapped;
      },
    );
    created.promise = promise;
    flight = created;
    setFlight(flight);
    // Prevent unhandled-rejection noise if every waiter aborts before `raw` settles.
    promise.catch(() => {});
  }

  const activeFlight = flight;
  activeFlight.waiters++;
  let released = false;
  const release = (abortReason?: unknown): void => {
    if (released) return;
    released = true;
    activeFlight.waiters--;
    // Last waiter aborting cancels the shared underlying flight and vacates the slot so future callers start fresh.
    if (abortReason !== undefined && activeFlight.waiters === 0) {
      if (getFlight() === activeFlight) setFlight(undefined);
      activeFlight.controller.abort(abortReason);
    }
  };

  return raceWithSignal(
    activeFlight.promise,
    signal,
    () => release(signal ? abortReasonOf(signal) : undefined),
    () => release(),
  );
}

/**
 * A field's address inside a (possibly nested) VALUE: an object key or an array index,
 * root-to-field. `[]` addresses the root value itself. Structurally identical to
 * `@here.build/arrival-mercury`'s `FieldPath`.
 */
export type FieldPath = readonly (string | number)[];

/**
 * One leaf's sealed verdict — structurally identical to `@here.build/arrival-mercury`'s
 * `SealVerdict`, duck-typed here rather than imported. `content-attested`/`selection-attested`
 * are the only two POSITIVE kinds; everything else is `not-attestable`.
 */
export type AttestedLeafVerdict =
  | { readonly kind: "content-attested" }
  | { readonly kind: "selection-attested"; readonly vocabulary: ReadonlySet<string> }
  | { readonly kind: "not-attestable"; readonly reason: string };

export interface AttestedLeaf {
  readonly path: number;
  readonly at: FieldPath;
  readonly display: string;
  readonly verdict: AttestedLeafVerdict;
}

/**
 * One `(… :at <path>)`-scoped field query's full result — the single-field sibling of
 * {@link AttestedLeaf}'s whole-artifact enumeration. `cone` is a pre-rendered sexpr string.
 */
export interface AttestedField {
  readonly at: FieldPath;
  readonly verdict: AttestedLeafVerdict;
  /** `circuitToSexpr(cone)`, pre-rendered host-side. Absent on a §2.5 query refusal. */
  readonly cone?: string;
  /** Present iff the static descent stopped before consuming the whole path (§2.4 frontier). */
  readonly frontier?: FieldPath;
  /** `StaticProv` NodeIds of every fan the descent crossed, root to leaf. */
  readonly crossedFans?: readonly number[];
}

/** Host-injected capabilities (#23/#15/T6c). */
export interface ResultHandleCapabilities {
  /** Renders the static attribution circuit for the same source this handle's run executed (sync). */
  readonly circuitProvider?: (path?: FieldPath) => string;
  /**
   * The RAW pre-`toJS`-peel AValue. Presence is checked with `Object.hasOwn` at the read
   * site, NEVER `!== undefined` — a captured raw result can legitimately be `undefined`.
   */
  readonly boxedValue?: unknown;
  /** T6c — the live static∧probe conjunction, per leaf. Present iff the causal run finished. */
  readonly attestProvider?: (signal?: AbortSignal) => Promise<readonly AttestedLeaf[]>;
  /**
   * BC-4 — seals the one field `path` addresses (`sealField`). Present iff the causal run
   * finished. Under the §2.5 contract, a query refusal (an absent key, a step into a scalar,
   * etc.) resolves normally as `{ at, verdict: { kind: "not-attestable", reason } }` with `cone`
   * omitted; a conservatism (dead mux, fan crossing, frontier) resolves with coarseness in
   * `verdict`/`frontier`/`crossedFans`; only provider crashes/cancellation reject. Not memoized.
   */
  readonly attestFieldProvider?: (path: FieldPath, signal?: AbortSignal) => Promise<AttestedField>;
}

export interface WireframeTeleologicalView {
  readonly kind: "wireframe";
  readonly trace?: undefined;
  readonly program: WireframeProgram;
  readonly sigma: SigmaStore;
  readonly regionId: RegionId;
  readonly forms: readonly SchemeValue[];
  readonly source: string;
  readonly outputNode: unknown;
  readonly rootCoord?: OrdinalPath;
  readonly basePacks?: readonly EnvCapability[];
  readonly config?: object;
  readonly eagerStamps?: boolean;
  boxedResult?: SchemeValue;
}

/** Legacy / test-only P15 oracle teleological view backed by an in-memory `EvalTrace`. */
export interface LegacyTraceTeleologicalView {
  readonly kind?: "trace";
  readonly trace: EvalTrace;
  readonly outputNode: unknown;
}

export type TeleologicalView = WireframeTeleologicalView | LegacyTraceTeleologicalView;

export function isWireframeTeleologicalView(v: TeleologicalView): v is WireframeTeleologicalView {
  return v.kind === "wireframe";
}

export interface ResultHandleFromSigmaOptions {
  readonly value: unknown;
  readonly sigma: SigmaStore;
  readonly regionId: RegionId;
  readonly source: string;
  readonly sourceName?: string;
  readonly forms?: readonly SchemeValue[];
  readonly outputNode?: unknown;
  readonly rootCoord?: OrdinalPath;
  readonly wireframe?: WireframeProgram;
  readonly wireframeOptions?: WireframeBuildOptions;
  readonly basePacks?: readonly EnvCapability[];
  readonly config?: object;
  readonly eagerStamps?: boolean;
  readonly capabilities?: ResultHandleCapabilities;
}

/** A run's value, plus a lazy door to its teleological (provenance) view. Not wire-safe by design. */
export class ResultHandle {
  readonly #brand = true;
  readonly value: unknown;
  readonly #build?: (signal?: AbortSignal) => Promise<TeleologicalView>;
  readonly capabilities?: ResultHandleCapabilities;

  #teleological?: TeleologicalView;
  #error?: Error;
  #teleologicalFlight?: InFlight<TeleologicalView>;
  #attestedError?: Error;
  #attested?: readonly AttestedLeaf[];
  #attestedFlight?: InFlight<readonly AttestedLeaf[]>;

  constructor(
    /** The wire-safe causal value (egress proxies detached on entry so child run identity cannot leak). */
    value: unknown,
    build?: (signal?: AbortSignal) => Promise<TeleologicalView>,
    capabilities?: ResultHandleCapabilities,
  ) {
    this.value = detachEgressProxies(value);
    this.#build = build;
    this.capabilities = capabilities === undefined ? undefined : Object.freeze({ ...capabilities });
    Object.freeze(this);
  }

  static fromSigma(opts: ResultHandleFromSigmaOptions): ResultHandle {
    return new ResultHandle(
      opts.value,
      async (signal?: AbortSignal): Promise<WireframeTeleologicalView> => {
        if (signal?.aborted) throw abortReasonOf(signal) as Error;
        let forms: readonly SchemeValue[];
        if (opts.forms !== undefined && opts.forms.length > 0) {
          forms = opts.forms;
        } else if (opts.source.trim().length > 0) {
          forms = await parse(opts.source, opts.sourceName);
        } else {
          forms = [];
        }
        if (signal?.aborted) throw abortReasonOf(signal) as Error;

        let program = opts.wireframe;
        if (program === undefined) {
          let wfOpts = opts.wireframeOptions;
          if (wfOpts === undefined) {
            const mints = await opts.sigma.readMintsByCoordinate(opts.regionId, opts.rootCoord);
            if (signal?.aborted) throw abortReasonOf(signal) as Error;
            const mintOps = mints.map((m) => m.record.op).filter((op): op is string => op !== undefined);
            wfOpts = await defaultWireframeBuildOptions({
              mintOps,
              ...(opts.basePacks === undefined ? {} : { basePacks: opts.basePacks }),
              ...(opts.config === undefined ? {} : { config: opts.config }),
            });
            if (signal?.aborted) throw abortReasonOf(signal) as Error;
          }
          program = buildWireframe(forms, wfOpts);
        }

        const outputNode = opts.outputNode === undefined ? forms.at(-1) : opts.outputNode;
        return {
          kind: "wireframe",
          program,
          sigma: opts.sigma,
          regionId: opts.regionId,
          forms,
          source: opts.source,
          outputNode,
          ...(opts.rootCoord === undefined ? {} : { rootCoord: opts.rootCoord }),
          ...(opts.basePacks === undefined ? {} : { basePacks: opts.basePacks }),
          ...(opts.config === undefined ? {} : { config: opts.config }),
          ...(opts.eagerStamps === undefined ? {} : { eagerStamps: opts.eagerStamps }),
        };
      },
      opts.capabilities,
    );
  }

  /** Unforgeable private-field brand check — cannot be spoofed with plain `{ [Symbol.for(...)]: true }`. */
  static is(v: unknown): v is ResultHandle {
    return typeof v === "object" && v !== null && #brand in v;
  }

  /** The teleological view: `(WireframeProgram, Σ)` (or legacy trace) + output node. Single-flight + memoized once; upstream aborts do not poison. */
  async teleological(signal?: AbortSignal): Promise<TeleologicalView> {
    return driveSingleFlight({
      signal,
      cachedValue: this.#teleological,
      cachedError: this.#error,
      missingError: () =>
        new Error(
          "provenance unavailable: this run did not finish (timed out / too large), so it has no derivation to grasp.",
        ),
      start: this.#build ? (flightSignal) => this.#build!(flightSignal) : undefined,
      wrapError: (error) =>
        new Error(
          `provenance unavailable: the run is too large to trace (${error instanceof Error ? error.message : String(error)}).`,
        ),
      getFlight: () => this.#teleologicalFlight,
      setFlight: (f) => {
        this.#teleologicalFlight = f;
      },
      setSuccess: (val) => {
        this.#teleological = val;
      },
      setPermanentError: (err) => {
        this.#error = err;
      },
    });
  }

  /** The attestation view: single-flight + memoized once like {@link teleological}; upstream aborts do not poison. */
  async attested(signal?: AbortSignal): Promise<readonly AttestedLeaf[]> {
    const provider = this.capabilities?.attestProvider;
    return driveSingleFlight({
      signal,
      cachedValue: this.#attested,
      cachedError: this.#attestedError,
      missingError: () =>
        new Error(
          "attestation unavailable: no live attestProvider capability on this handle — " +
            "(grounded? h) returns the fail-closed verdict with a trace-based advisory.",
        ),
      start: provider ? (flightSignal) => provider(flightSignal) : undefined,
      wrapError: (error) =>
        new Error(
          `attestation unavailable: the live conjunction failed (${error instanceof Error ? error.message : String(error)}).`,
        ),
      getFlight: () => this.#attestedFlight,
      setFlight: (f) => {
        this.#attestedFlight = f;
      },
      setSuccess: (val) => {
        this.#attested = val;
      },
      setPermanentError: (err) => {
        this.#attestedError = err;
      },
    });
  }

  /**
   * BC-4 — seal the field `path` addresses. Not memoized. Throws when no `attestFieldProvider`
   * capability is present, on upstream cancellation, or on unexpected provider crash; under §2.5,
   * query refusals resolve normally as a `not-attestable` {@link AttestedField} with no `cone`.
   */
  async attestedField(path: FieldPath, signal?: AbortSignal): Promise<AttestedField> {
    if (signal?.aborted) throw abortReasonOf(signal);
    const provider = this.capabilities?.attestFieldProvider;
    if (!provider) {
      throw new Error(
        "attestation unavailable: no live attestFieldProvider capability on this handle — " +
          "(grounded?/attest h) (without :at) still returns the whole-artifact fail-closed advisory.",
      );
    }
    const pending = signal === undefined ? provider(path) : provider(path, signal);
    return raceWithSignal(pending, signal);
  }
}

// `@arrival.private` crosses the membrane as an opaque `AOpaqueHandle`.
arrival.private(ResultHandle);

export function is_result_handle(v: unknown): v is ResultHandle {
  return ResultHandle.is(v);
}
