import { tf } from "./tagless-final.js";

/**
 * The co-induction visited set threaded through a single `equal?` walk. Maps each
 * visited `a`-reference to the SET of `b`-partners it has been compared against on
 * the current path; a re-encountered `(a, b)` short-circuits to true. Shared by the
 * harness AND by each term's `arrival/tagless-final/equals` (Pair/Vector recurse
 * through `structuralEqual` threading this map), so mutually-cyclic structures
 * terminate. Exported so AValue's abstract Setoid can type its optional `seen`
 * parameter identically.
 */
export type SeenMap = Map<object, Set<object>>;

/**
 * Cycle-safe structural deep-equality for Scheme values — the ONE `equal?`
 * implementation (R7RS-small §6.1). Routed to by every surface (`env/r7rs/equality.ts`'s
 * `equal?`, `env/r7rs/lists.ts`'s `member`/`assoc`, and each term's own Setoid recursion)
 * — a single walker so every caller agrees on cycles, SchemeCharacter, and
 * Scheme numeric/provenance types.
 *
 * Walks the two values in lock-step, tracking visited `(a, b)` reference pairs
 * so cycles terminate co-inductively (a node already being compared against its
 * partner is assumed equal — the standard occurs-check). Never throws a native
 * serialization error; always returns a boolean.
 *
 * Equality dispatches through each value's Fantasy Land Setoid
 * (`arrival/tagless-final/equals`).
 */
export function structuralEqual(a: unknown, b: unknown, seen: SeenMap = new Map()): boolean {
  // Fast paths: identity, then valueOf-equality (covers SchemeExact/Inexact,
  // boxed primitives, SchemeCharacter's __char__ via valueOf) and SchemeString's
  // `__string__`.
  if (a === b) return true;
  if (a == null || b == null) return a === b;

  // Re-entrant call from inside a Setoid / container step of a walk already draining on this
  // `seen`: DEFER the pair to that walk's worklist instead of recursing natively. Every
  // recursion site (Pair car, Vector/Dict/array/object element) is a conjunction, so "true now,
  // verified when drained" is exact — and a 100k-deep car-nested list costs heap, not host stack.
  const pending = WALKS.get(seen);
  if (pending !== undefined) {
    pending.push(a, b);
    return true;
  }
  const work: unknown[] = [a, b];
  WALKS.set(seen, work);
  try {
    while (work.length > 0) {
      const y = work.pop();
      const x = work.pop();
      if (!structuralEqualStep(x, y, seen)) return false;
    }
    return true;
  } finally {
    WALKS.delete(seen);
  }
}

/** Active worklists, keyed by the walk's `seen` map (per-walk state, never global): a Setoid that
 *  recurses through `structuralEqual(…, seen)` finds its walk here and enqueues. */
const WALKS = new WeakMap<SeenMap, unknown[]>();

/** One node of the walk: identity / co-induction bookkeeping, then the type's own comparison,
 *  whose child comparisons re-enter `structuralEqual` and land on the worklist. */
function structuralEqualStep(a: unknown, b: unknown, seen: SeenMap): boolean {
  if (a === b) return true;
  if (a == null || b == null) return a === b;

  // Co-induction bookkeeping applies only to object pairs; record the (a, b)
  // partner BEFORE descending so cyclic structures (Pair/Vector/array/plain
  // object) terminate. Primitives can't carry cycles and fall straight through.
  if (typeof a === "object" && typeof b === "object") {
    const partners = seen.get(a);
    if (partners?.has(b)) return true;
    if (partners) partners.add(b);
    else seen.set(a, new Set([b]));
  }

  // Setoid (Fantasy Land): a value that defines its own equality OWNS the comparison.
  // Now total over every AValue (the abstract method forces it) — Pair and SchemeVector
  // route HERE, each threading the shared `seen` so cyclic terms terminate. Opaque
  // entities (IP/hash/SID) whose canonical match differs from structural key comparison
  // also own it; an entity compared to a non-entity (a bare literal) returns false.
  // Symmetric. The `seen` is forwarded so a Setoid's element recursion co-inducts
  // through the SAME visited set this harness just recorded into.
  // Narrow to a record only for the bracket dispatch; the original operand keeps its
  // type for the valueOf/`__string__` primitive fast-paths below.
  const ao = a as Record<PropertyKey, unknown>;
  const bo = b as Record<PropertyKey, unknown>;
  const aEquals = ao[tf("equals")];
  if (typeof aEquals === "function") return Boolean(aEquals.call(ao, b, seen));
  const bEquals = bo[tf("equals")];
  if (typeof bEquals === "function") return Boolean(bEquals.call(bo, a, seen));

  // valueOf covers SchemeExact/Inexact, boxed primitives, SchemeCharacter; __string__
  // covers SchemeString. These fast-paths are reachable for BOTH objects and primitives
  // (a boxed SchemeString vs a raw string compares equal here), so they run before the
  // object-only recursion below.
  const av = (ao.valueOf as (() => unknown) | undefined)?.call(ao);
  const bv = (bo.valueOf as (() => unknown) | undefined)?.call(bo);
  if (av === bv && (typeof av !== "object" || av === null)) return true;
  const aStr = ao.__string__ as unknown;
  const bStr = bo.__string__ as unknown;
  if (aStr != null && bStr != null) return aStr === bStr;

  if (typeof a !== "object" || typeof b !== "object") return false;

  // Arrays (incl. AJSArray sources are raw arrays by this point).
  const aArr = Array.isArray(a);
  const bArr = Array.isArray(b);
  if (aArr || bArr) {
    if (!aArr || !bArr || (a as unknown[]).length !== (b as unknown[]).length) return false;
    const aArr2 = a as unknown[];
    const bArr2 = b as unknown[];

    for (let i = 0; i < aArr2.length; i++) {
      if (!structuralEqual(aArr2[i], bArr2[i], seen)) return false;
    }
    return true;
  }

  const aKeys = Object.keys(a);
  const bKeys = Object.keys(b);
  if (aKeys.length !== bKeys.length) return false;
  const ao2 = a as Record<string, unknown>;
  const bo2 = b as Record<string, unknown>;
  for (const k of aKeys) {
    if (!Object.prototype.hasOwnProperty.call(bo2, k)) return false;
    if (!structuralEqual(ao2[k], bo2[k], seen)) return false;
  }
  return true;
}
