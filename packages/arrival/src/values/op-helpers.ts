/**
 * op-helpers — cross-cutting leaf shared by every primitive cluster.
 *
 * Type-coercion + provenance + allocation-guard helpers. Own leaf module
 * (value-type classes, plus the run-neutral CallCtx/RunContext leaf and named
 * membrane crossing seams — never the env layer) so cluster packs import
 * without a cycle. Dependency: clusters → op-helpers → value-type classes.
 */

import { CONSTANT_CTX, type RunContext } from "../run/RunContext.js";
import { makeCallCtx } from "../run/CallCtx.js";
import { ACallable, applyCallback } from "./primitives/ACallable.js";
import {
  closeRegionScope,
  currentRegionScope,
  openRegionScope,
  recordHostScheduleVerdict,
  type RegionScope,
} from "../membrane/region-scope.js";
import type { InvocationLike } from "../membrane/rosetta.js";
import type { MaybePromise } from "../types/utility.js";
import { maybeThen } from "../utils/promises.js";

import { AValue, EMPTY_PROVENANCE, unionProvenance } from "./primitives/AValue.js";
import { type ABool, schemeFalse, schemeTrue } from "./primitives/ABool.js";
import { fromJs } from "../membrane/boxing.js";
import { AExact } from "./primitives/AExact.js";
import { AInexact } from "./primitives/AInexact.js";
import { is_false, is_promise } from "../values/value-guards.js";
import { type ANumeric } from "./numbers.js";
import { type SchemeValue } from "./types.js";
import { ACharacter } from "./primitives/ACharacter.js";
import { ANil } from "./primitives/ANil.js";
import { attachOffendingValue, ComparatorRequiredError } from "../errors.js";
import { tf } from "./tagless-final.js";

/**
 * EFFECTIVE accumulation switch, read off THE RUN (P17-P19: no module flag):
 * `runCtx.eagerStamps` (test/CI agreement oracle; OFF in production so hot paths skip
 * accumulation while boxing stays intact) OR `runCtx.silent` (γ/replay faces).
 *
 * WHY the OR is load-bearing: every γ/replay face re-executes a wire's body through
 * this SAME interpreter on a hermetic run minted `silent`. Ingress values carry recorded
 * stamp ids; the only mechanism that unions those ids into the egress's own
 * `.provenance` is accumulation. If γ did not force it on, replay would silently produce
 * correct-looking values with EMPTY provenance — breaking the wire-γ adjunction.
 *
 * EXPORTED because hand-rolled `unionProvenance` sites (numeric arithmetic) import
 * this instead of duplicating the OR.
 */
export function isEagerAccumulationActive(runCtx: RunContext): boolean {
  return runCtx.eagerStamps || runCtx.silent;
}

/**
 * Unwrap an `ACharacter`. Refuses anything else — never silently mints a wrong value.
 * A blind cast on a non-character silently reads `undefined` and `chars.join("")`
 * swallows that into `""` — `(list->string '(1 2))` would look like a correct empty result.
 */
export function charValue(char: unknown): string {
  if (char instanceof ACharacter) return char.__char__;
  throw attachOffendingValue(
    new TypeError(`expected a character, got ${char instanceof AValue ? char.kind : typeof char}: ${previewOf(char)}`),
    char,
  );
}

/** Best-effort short preview for a door message — never throws, truncated. */
function previewOf(v: unknown): string {
  let s: string;
  try {
    s = String(v);
  } catch {
    s = "<unprintable>";
  }
  return s.length > 40 ? `${s.slice(0, 40)}…` : s;
}


// ── Fantasy Land Ord — type-agnostic ordered-comparison chain ──
// All four relations derive from the single `lte`. Nil = universal-order BOTTOM
// (SRFI-128 + Clojure). Shared by deriveSortCompare and fl-interop loose ops.

export interface AOrd {
  "arrival/tagless-final/lte"(other: unknown): boolean;
}
export const isOrd = (x: unknown): x is AOrd => x != null && typeof (x as Partial<AOrd>)[tf("lte")] === "function";
const lte = (a: AOrd, b: unknown): boolean => Boolean(a[tf("lte")](b));

const isNilValue = (x: unknown): boolean => x == null || x instanceof ANil;
export function nilOrderCompare(a: unknown, b: unknown): -1 | 0 | 1 | undefined {
  const aN = isNilValue(a);
  const bN = isNilValue(b);
  if (!aN && !bN) return undefined;
  return aN && bN ? 0 : aN ? -1 : 1;
}
const describeOrdElement = (v: unknown): string =>
  v instanceof AValue ? v.kind : v === null || v === undefined ? String(v) : Array.isArray(v) ? "array" : typeof v;

function defaultSortCompare(a: SchemeValue, b: SchemeValue): number {
  const nilCmp = nilOrderCompare(a, b);
  if (nilCmp !== undefined) return nilCmp;
  if (!isOrd(a)) throw new ComparatorRequiredError(describeOrdElement(a));
  if (!isOrd(b)) throw new ComparatorRequiredError(describeOrdElement(b));
  const aLE = lte(a, b);
  const bLE = lte(b, a);
  return aLE ? (bLE ? 0 : -1) : bLE ? 1 : 0;
}

function toSortVerdict(
  v: SchemeValue,
  a: SchemeValue,
  b: SchemeValue,
  call: (x: SchemeValue, y: SchemeValue) => MaybePromise<SchemeValue>,
): MaybePromise<number> {
  if (typeof v === "number") return v;
  if (v instanceof AExact || v instanceof AInexact) return Number(v.valueOf());
  if (!is_false(v)) return -1;
  return maybeThen(call(b, a), (rv) => (is_false(rv) ? 0 : 1));
}

function mergeSorted(
  left: readonly SchemeValue[],
  right: readonly SchemeValue[],
  comparePair: (a: SchemeValue, b: SchemeValue) => MaybePromise<number>,
): MaybePromise<SchemeValue[]> {
  const out: SchemeValue[] = [];
  let i = 0;
  let j = 0;
  const step = (): MaybePromise<SchemeValue[]> => {
    while (i < left.length && j < right.length) {
      const l = left[i]!;
      const r = right[j]!;
      const verdict = comparePair(l, r);
      if (is_promise(verdict)) {
        return verdict.then((v) => {
          if (v <= 0) {
            out.push(l);
            i++;
          } else {
            out.push(r);
            j++;
          }
          return step();
        });
      }
      if (verdict <= 0) {
        out.push(l);
        i++;
      } else {
        out.push(r);
        j++;
      }
    }
    while (i < left.length) out.push(left[i++]!);
    while (j < right.length) out.push(right[j++]!);
    return out;
  };
  return step();
}

function mergeSortRange(
  items: readonly SchemeValue[],
  start: number,
  end: number,
  comparePair: (a: SchemeValue, b: SchemeValue) => MaybePromise<number>,
): MaybePromise<SchemeValue[]> {
  const len = end - start;
  if (len <= 1) return len === 1 ? [items[start]!] : [];
  const mid = start + (len >> 1);
  return maybeThen(mergeSortRange(items, start, mid, comparePair), (left) =>
    maybeThen(mergeSortRange(items, mid, end, comparePair), (right) => mergeSorted(left, right, comparePair)),
  );
}

/**
 * Stable sort for every primitive's `arrival/tagless-final/sort`:
 * • No comparator → operand's OWN total order via `lte` (synchronous fast path).
 * • Comparator present → async-aware stable merge sort (supports sync native
 *   comparators AND async Scheme lambda / Rosetta comparators) while recording
 *   host-schedule comparator verdicts under the active or owned `RegionScope`.
 */
export function sortValues(
  items: readonly SchemeValue[],
  comparator: ACallable | undefined,
  runCtx: RunContext,
): MaybePromise<SchemeValue[]> {
  if (items.length <= 1) return [...items];
  if (comparator === undefined || comparator === null) {
    return [...items].sort(defaultSortCompare);
  }
  const existingScope = currentRegionScope();
  const ownedScope: RegionScope | undefined =
    existingScope === undefined ? openRegionScope({ runCtx, dynSite: undefined }) : undefined;
  const scope = existingScope ?? ownedScope;
  const callCtx = makeCallCtx(runCtx, scope?.dynSite as InvocationLike | undefined);
  const call = (x: SchemeValue, y: SchemeValue): MaybePromise<SchemeValue> =>
    applyCallback(comparator, [x, y], callCtx);
  let callOrdinal = 0;

  const comparePair = (a: SchemeValue, b: SchemeValue): MaybePromise<number> => {
    const ord = callOrdinal;
    callOrdinal += 2;
    return maybeThen(
      maybeThen(call(a, b), (v) => toSortVerdict(v, a, b, call)),
      (verdict) => {
        if (scope !== undefined) {
          recordHostScheduleVerdict(scope, [ord], [ord + 1], verdict);
        }
        return verdict;
      },
    );
  };

  try {
    const sorted = mergeSortRange(items, 0, items.length, comparePair);
    if (is_promise(sorted)) {
      return sorted.finally(() => {
        if (ownedScope !== undefined) closeRegionScope(ownedScope);
      });
    }
    if (ownedScope !== undefined) closeRegionScope(ownedScope);
    return sorted;
  } catch (error) {
    if (ownedScope !== undefined) {
      try {
        closeRegionScope(ownedScope);
      } catch {
        // Preserve the comparator error that aborted sorting.
      }
    }
    throw error;
  }
}

// Numeric coercion into AExact/AInexact tower

/**
 * Coerce to scheme numeric. Safe ints exact; non-safe + floats inexact.
 * Host bigint doors (NoLensError at membrane) — never mint an out-of-range exact.
 * `ctx` defaults to CONSTANT_CTX; live call sites may thread their own runCtx.
 * The default is safe: minting a numeric wrapper reads no run-varying state
 * (no env, no clock, no counters) — it is run-neutral, so CONSTANT_CTX and a
 * threaded live ctx are indistinguishable at this call.
 */
export function coerceNumeric(value: unknown, _ctx: RunContext = CONSTANT_CTX): ANumeric {
  switch (true) {
    case value instanceof AExact:
    case value instanceof AInexact:
      return value;
    case typeof value === "bigint":
      throw new TypeError(
        "host bigint is not a scheme number — convert with Number/bigintToNumber in the safe range before crossing",
      );
    case typeof value === "number":
      return Number.isSafeInteger(value) ? new AExact(value) : new AInexact(value);
    case value && typeof value === "object" && "valueOf" in value && typeof value.valueOf === "function": {
      const val = value.valueOf();
      switch (true) {
        case typeof val === "bigint":
          throw new TypeError(
            "host bigint is not a scheme number — convert with Number/bigintToNumber in the safe range before crossing",
          );
        case typeof val === "number":
          return Number.isSafeInteger(val) ? new AExact(val) : new AInexact(val);
        default:
          throw new TypeError(`Cannot convert to SchemeNumeric: ${val}`);
      }
      break;
    }
    default:
      throw new TypeError(`Cannot convert to SchemeNumeric: ${value}`);
  }
}

// Provenance stamping

/**
 * Stamp `result` with union of `args`' provenances. Cluster-pack builtins produce
 * fresh results whose provenance must inherit from inputs.
 *
 * Scalars boxed UNCONDITIONALLY (bare-value purge): inside the membrane only boxed
 * AValues. Non-scalars stay raw — structural provenance, fromJs double-wraps.
 *
 * RETURN-TYPE CAST — `fromJs(…) as T` is inherent: seam between layers modeling
 * values differently (provenance boxes; contract layer types by decoded shape).
 */
export function withInputProvenance<T>(runCtx: RunContext, args: readonly unknown[], result: T): T {
  // Oracle inactive skips accumulation, NOT boxing. "Inactive" is the EFFECTIVE
  // switch (ambient flag OR silent-region γ — see isEagerAccumulationActive).
  if (!isEagerAccumulationActive(runCtx)) {
    if (result instanceof AValue) return result;
    const t = typeof result;
    if (t === "string" || t === "number" || t === "boolean") {
      // Host bigint is not boxable (NoLensError at fromJs).
      return fromJs(runCtx, result, EMPTY_PROVENANCE) as T;
    }
    return result;
  }
  const inputs = args.filter((a): a is AValue => a instanceof AValue);
  if (result instanceof AValue) {
    if (inputs.length === 0) return result;
    const prov = unionProvenance(inputs);
    return (prov.size === 0 ? result : result.withProvenance(prov)) as T;
  }
  const t = typeof result;
  if (t === "string" || t === "number" || t === "boolean") {
    const prov = inputs.length > 0 ? unionProvenance(inputs) : EMPTY_PROVENANCE;
    return fromJs(runCtx, result, prov) as T;
  }
  return result;
}

/** Scheme face of predicate verdict — shared flyweights (eq?-stable, empty provenance). */
export const schemeBool = (v: boolean): ABool => (v ? schemeTrue : schemeFalse);

/**
 * THE ONE boolean-verdict boxing point: provenance-free operands → eq?-stable flyweight;
 * stamped operands → fresh ABool carrying union. Every boolean-verdict site routes here.
 */
export function mintVerdict(runCtx: RunContext, operands: readonly unknown[], verdict: boolean): ABool {
  return withInputProvenance(runCtx, operands, schemeBool(verdict));
}
