/**
 * Plain (non-observable) mirror of an EvalTrace, for the flow-graph build.
 *
 * `snapshotTrace` is the boundary between the live, still-mutating trace and the
 * graph build (`traceToStatechart` / `traceToForest`): one linear pass copies the
 * fields the build needs into plain objects/Sets so the expensive build reads only
 * immutable-for-its-lifetime structures.
 *
 * ── structured-clone contract (the worker boundary) ─────────────────────────
 * `PlainInv.node` is not structured-clone-safe: a clone strips symbol-keyed
 * `__location__`, so `scopeId` degrades from `head@line:col` to bare `head`.
 * Pre-derive `scope` (`scopeId(node)`) while the live Pair is in hand.
 */
import { toJS } from "../membrane/rosetta.js";
import type { APair } from "../values/primitives/APair.js";
import { isDictShaped } from "../values/primitives/ADict.js";
import type { SchemeValue } from "../values/types.js";

import { AValue, EMPTY_PROVENANCE } from "../values/primitives/AValue.js";
import { R7RSError } from "../errors.js";
import { headOf, scopeId } from "./scope-id.js";
import { BRANCH_HEADS, type EvalTrace, type InvocationState } from "./trace.js";

/** Exactly the Invocation fields the flow-graph build reads. The AST `node` is a
 *  plain Pair, shared by reference — its identity is load-bearing (cells and
 *  forest boxes group by Pair identity). */
export interface PlainInv {
  id: number;
  /** Live arrival-scheme `Pair`, shared by reference — its identity is load-bearing
   *  (consumers group by Pair identity and read `__location__` via `scopeId`). This
   *  is the ONE field that is NOT structured-clone-safe: a clone loses the prototype,
   *  cross-snapshot identity, and the symbol-keyed `__location__`. A2 must project it
   *  to a plain shape before `postMessage`. See the structured-clone contract in this
   *  file's header. */
  node: APair<SchemeValue, SchemeValue>;
  /** Pre-derived `scopeId(node)` (`head@line:col`) — the clone-safe twin of `node`.
   *  `scopeId` reads the symbol-keyed `__location__` off the live Pair, which
   *  `structuredClone` strips; deriving it here (while the live Pair is in hand)
   *  is what lets the off-thread region build key by scope without the Pair. The
   *  worker-side `traceToRegions` rewrite (A2) reads THIS instead of `scopeId(node)`,
   *  and `a.node === b.node` identity checks become `a.scope === b.scope` (scopeId
   *  already collapses by Pair identity, so equal nodes yield equal strings). */
  scope: string;
  parent: PlainInv | null;
  children: PlainInv[];
  /** Upstream producer ids — materialized ONLY for direct children of provenance
   *  points, the sole place the build reads provenance (statechart step 2). Empty
   *  elsewhere: loop/plumbing invocations accumulate O(n) provenance up the
   *  recursion, so copying all of it made the snapshot O(n²); copying only the
   *  consumed sets keeps it O(n). If a consumer ever needs provenance off a
   *  non-point-child, widen this predicate. */
  provenance: ReadonlySet<number>;
  isProvenancePoint: boolean;
  /** Resolved value — copied for provenance points only (the render reads it for a
   *  node's result). `undefined` while running and for non-points. */
  value: unknown;
  /** Node metadata, bound by the rosetta fn at call time — points only (`undefined`
   *  otherwise). e.g. a `.prompt` node's `{ kind, path, model, inputs }`. */
  metadata: unknown;
  state: InvocationState;
  /** Rejection detail — `Invocation.error` stringified at snapshot time (clone-safe).
   *  Points only, `rejected` only; `undefined` otherwise. The render labels the failed
   *  card with it instead of a bare `⚠ failed`. */
  error?: string;
  /** infer cache HIT (replayed free) vs fresh (paid) call. Points only; `undefined` for
   *  non-infer. The free-vs-paid cost signal — "nothing costs anything until ▶, and a
   *  pre-cached trace replays for free". */
  cached?: boolean;
}

export interface PlainTrace {
  invocations: PlainInv[];
}

/** Materialize any peeled JS value into a genuinely structuredClone-safe value (plain arrays/objects,
 *  binary buffers, Errors/Dates/RegExps, primitives; functions/symbols/exotics stringified). */
function materializeCloneSafe(value: unknown, seen = new Map<object, unknown>()): unknown {
  if (value == null) return value;
  switch (typeof value) {
    case "boolean":
    case "number":
    case "string":
    case "bigint":
      return value;
    case "function":
      return value.name ? `#<procedure:${value.name}>` : "#<procedure>";
    case "symbol":
      return String(value);
    case "undefined":
    case "object":
      break;
  }
  if (typeof value !== "object") return String(value);
  if (seen.has(value)) return seen.get(value);
  if (value instanceof Uint8Array || value instanceof ArrayBuffer || ArrayBuffer.isView(value)) {
    return value;
  }
  if (value instanceof Error || value instanceof Date || value instanceof RegExp) {
    return value;
  }
  if (Array.isArray(value)) {
    const out: unknown[] = [];
    seen.set(value, out);
    for (let i = 0; i < value.length; i++) out.push(materializeCloneSafe(value[i], seen));
    return out;
  }
  if (isDictShaped(value)) {
    const out: Record<string, unknown> = {};
    seen.set(value, out);
    for (const key of Object.keys(value)) {
      out[key] = materializeCloneSafe((value as Record<string, unknown>)[key], seen);
    }
    return out;
  }
  const name = (value as { constructor?: { name?: string } }).constructor?.name ?? "Object";
  return `#<${name}>`;
}

/**
 * Safely project an invocation or call result (`SchemeValue`, raw JS scalar/container, binary
 * passthrough `Uint8Array`/`ArrayBuffer`/`DataView`, or `Macro`/`Syntax`) to a plain
 * structuredClone-safe JS value without throwing `RedundantCrossingError` or `DataCloneError`.
 */
export function peelSnapshotValue(value: unknown): unknown {
  if (value == null || typeof value !== "object") return materializeCloneSafe(value);
  if (value instanceof Uint8Array || value instanceof ArrayBuffer || ArrayBuffer.isView(value)) {
    return value;
  }
  if (value instanceof AValue || value instanceof R7RSError) {
    try {
      return materializeCloneSafe(toJS(value as SchemeValue));
    } catch {
      const name = (value as { constructor?: { name?: string } }).constructor?.name ?? "Object";
      return `#<${name}>`;
    }
  }
  if (Array.isArray(value)) {
    return value.map((el) => peelSnapshotValue(el));
  }
  return materializeCloneSafe(value);
}

/** Stringify a rejection for the snapshot. An `Error` is its message; anything else its
 *  `String(…)`; nullish → undefined. A string is structured-clone-safe (the live `error:
 *  unknown` / `Error` would lose its prototype across `postMessage`). */
const errText = (e: unknown): string | undefined =>
  e instanceof Error ? e.message : e == null ? undefined : String(e);

/** Shared empty set for invocations whose provenance the build never reads (throws on mutation). */
const NO_PROVENANCE: ReadonlySet<number> = EMPTY_PROVENANCE;

export function snapshotTrace(trace: EvalTrace): PlainTrace {
  const byId = new Map<number, PlainInv>();
  const invocations: PlainInv[] = [];
  for (const inv of trace.invocationLog) {
    const isPoint = inv.isProvenancePoint;
    const isRoot = !inv.parent;
    const isBranchChild = inv.parent !== null && BRANCH_HEADS.has(headOf(inv.parent.node));
    const plain: PlainInv = {
      id: inv.id,
      node: inv.node,
      scope: scopeId(inv.node),
      parent: null,
      children: [],
      provenance: inv.parent?.isProvenancePoint || isRoot ? new Set(inv.provenance) : NO_PROVENANCE,
      isProvenancePoint: isPoint,
      value: isPoint || isRoot || isBranchChild ? peelSnapshotValue(inv.value) : undefined,
      metadata: isPoint ? inv.metadata : undefined,
      state: inv.state,
      error: isPoint && inv.state === "rejected" ? errText(inv.error) : undefined,
      cached: isPoint ? inv.cached : undefined,
    };
    byId.set(inv.id, plain);
    invocations.push(plain);
  }
  // Pass 2: wire parent/children by id (both endpoints now exist as plain nodes).
  for (const inv of trace.invocationLog) {
    const plain = byId.get(inv.id)!;
    if (inv.parent) plain.parent = byId.get(inv.parent.id) ?? null;
    for (const child of inv.children) {
      const childPlain = byId.get(child.id);
      if (childPlain) plain.children.push(childPlain);
    }
  }
  return { invocations };
}
