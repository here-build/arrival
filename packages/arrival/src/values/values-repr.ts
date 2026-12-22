// Value/symbol representation helpers — `hidden_prop` (non-enumerable symbol metadata)
// and `quote` (marks pairs/symbols as quoted data). Kept as a sibling LEAF so callers
// don't back-edge into higher modules.
//
// `is_promise` comes from value-guards.ts, the true value-kernel leaf (promoted out
// of eval/guards.ts's false-leaf home — hermeticity audit P3).
// ----------------------------------------------------------------------
import { is_promise } from "./value-guards.js";
import { ASymbol } from "./primitives/ASymbol.js";
import { DATA } from "../well-known/symbols.js";
import type { SchemeValue } from "./types.js";
import { APair } from "./primitives/APair.js";

/** Non-enumerable, non-writable Symbol-keyed slot — used for metadata that must
 *  not surface in enumeration or be clobbered (e.g. a gensym's `__literal__` name). The stored `value` is arbitrary hidden
 *  metadata, not a boxed Scheme value — hence `unknown`. */
export function hidden_prop(obj: SchemeValue, name: string, value: unknown): void {
  Object.defineProperty(obj, Symbol.for(name), {
    get: () => value,
    set: () => {},
    configurable: false,
    enumerable: false,
  });
}

// ----------------------------------------------------------------------
// Marks a value as quoted data so the evaluator won't re-evaluate it. Pairs/symbols
// carry the __data__ flag. A still-pending datum (async macro expansion can hand
// back a thenable) threads through and quotes on settle — hence PromiseLike is
// part of the signature even though SchemeValue itself excludes promises.
// Overloads pin the shape: sync in → sync out, thenable in → thenable out.
// ----------------------------------------------------------------------
export function quote(value: SchemeValue): SchemeValue;
export function quote(value: PromiseLike<SchemeValue>): PromiseLike<SchemeValue>;
export function quote(value: SchemeValue | PromiseLike<SchemeValue>): SchemeValue | PromiseLike<SchemeValue> {
  // Narrows the DECLARED union rather than routing through `is_promise`'s lossy
  // `Promise<unknown>` guard: the only thenable this admits is `PromiseLike<SchemeValue>`,
  // so `.then(quote)` stays fully typed with no cast.
  if (isPendingDatum(value)) {
    return value.then(quote);
  }
  if (value instanceof APair) {
    value[DATA] = true;
  } else if (value instanceof ASymbol) {
    value[DATA] = true;
  }
  return value;
}

/** Same runtime test as `is_promise`, but expressed as a predicate over the
 *  value-repr union so the resolved payload keeps its `SchemeValue` type instead
 *  of collapsing to `unknown` (the cost of `is_promise`'s generic guard). */
function isPendingDatum(value: SchemeValue | PromiseLike<SchemeValue>): value is PromiseLike<SchemeValue> {
  return is_promise(value);
}
