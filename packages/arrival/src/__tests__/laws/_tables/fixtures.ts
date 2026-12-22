/**
 * F1 shared minting kit (docs/test-suite-architecture.md F1).
 *
 * Every law cell needs a 3-element carrier whose elements are individually
 * provenance-stamped, so the term's box discipline is observable. This module is
 * the ONE place that mints. W8: `src` / `borrow-array` are ANativeProcedures
 * (scheme-arg callables) — they receive already-boxed scheme args and return
 * stamped scheme values without a membrane unwrap.
 *
 * Unlike golden-prov-infer's FIXED mint ids (a deterministic golden capture), `src`
 * here mints a FRESH id per call (P11 — mint at the edge, one point per crossing),
 * so a 3-argument mint3 snippet produces three DISTINCT ids in call order —
 * exactly what the F1 grid's conservation/box-discipline checks need to track.
 */
import { AValue } from "../../../values/primitives/AValue.js";

/**
 * Deep-unwrap to plain JS for VALUE comparisons — recurses through `.valueOf()`
 * so a leftover boxed leaf (AVector/AJSArray's `arrival/toJS` intentionally
 * returns elements still-boxed, "lazily", per their own doc comments) compares
 * equal to its raw counterpart. Sidesteps AExact-vs-AInexact exactness noise too
 * (both `.valueOf()` to the same JS number). NOT a provenance reader — this is
 * for the "value: reference semantics" cells only.
 */
export function toPlain(value: unknown): unknown {
  // `["arrival/toJS"]()`, NOT `.valueOf()` — APair/ADict don't override valueOf (it inherits
  // Object.prototype's `return this`), which would recurse forever on a boxed container.
  // Every AValue implements toJS (AValue.ts's abstract contract), and some (AVector/AJSArray)
  // deliberately leave elements still-boxed ("convert lazily") — recursing `toPlain` over the
  // toJS result unwraps those too, so the comparison is genuinely deep either way.
  if (value instanceof AValue) return toPlain((value as AValue)["arrival/toJS"]());
  if (Array.isArray(value)) return value.map(toPlain);
  if (value instanceof Uint8Array) return [...value];
  if (value !== null && typeof value === "object") {
    return Object.fromEntries(Object.entries(value as Record<string, unknown>).map(([k, v]) => [k, toPlain(v)]));
  }
  return value;
}
