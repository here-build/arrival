// ----------------------------------------------------------------------
// The syntax-rules engine's mint door and span stamping — shared by the matcher and the
// transcriber.
//
// MINT DOOR: every cell the matcher/expander constructs goes through consCell/listFromArray
// via the explicitly threaded `ctx` PARAMETER — not a per-value stamp. A walk of the output
// cannot tell fresh cells from call-site fragments shared by reference, so minting goes
// through this door.
//
// SPAN PROPAGATION: expansion-built pairs carry the TEMPLATE's span (same template node →
// same span on every instantiation); pattern-variable substitutions are call-site pairs by
// reference and keep their own spans. carrySpan only stamps span-less pairs, never overwrites.
// ----------------------------------------------------------------------
import type { RunContext } from "../../run/RunContext.js";
import { APair } from "../../values/primitives/APair.js";
import type { ASymbol } from "../../values/primitives/ASymbol.js";
import type { AListAlike, SchemeValue } from "../../values/types.js";

/** A pair of arbitrary Scheme values (APair's own parameters have no defaults). */
export type Pair = APair<SchemeValue, SchemeValue>;

/** Per-expansion minted object set (isolated per Syntax transformer call — no O(k^2) cross-step re-walk). */
export type MintSet = WeakSet<object>;

export function createMintSet(): MintSet {
  return new WeakSet<object>();
}

/** Gensyms minted by syntax-rules hygiene `rename()`, so nested macros can distinguish
 *  hygiene-introduced gensyms from user `(gensym)` values when un-renaming under `'quote`. */
export const HYGIENE_GENSYMS = new WeakSet<ASymbol>();

// Fallback set when standalone helpers/tests call mint helpers without an explicit MintSet.
const fallbackMinted: MintSet = new WeakSet<object>();

/** Whether the mint door built `x` in the given `minted` set (as opposed to a call-site fragment). */
export function isMinted(x: unknown, minted: MintSet = fallbackMinted): x is object {
  return typeof x === "object" && x !== null && minted.has(x);
}

/** Record a minted container (`APair` / `AVector` / `ADict`) in `minted`. */
export function markMinted<T extends object>(node: T, minted: MintSet = fallbackMinted): T {
  minted.add(node);
  return node;
}

/** The MINT DOOR (see file preamble). */
export function consCell<Car extends SchemeValue, Cdr extends SchemeValue>(
  _ctx: RunContext,
  car: Car,
  cdr: Cdr,
  minted: MintSet = fallbackMinted,
): APair<Car, Cdr> {
  const cell = new APair(car, cdr);
  minted.add(cell);
  return cell;
}

/** `APair.fromArray` through the mint door — n elements ⇒ n fresh spine cells. */
export function listFromArray<T extends SchemeValue>(
  ctx: RunContext,
  array: readonly T[],
  deep = false,
  minted: MintSet = fallbackMinted,
): AListAlike<T> {
  const list = APair.fromArray(ctx, array, deep);
  for (let cur: unknown = list; cur instanceof APair; cur = cur.cdr) minted.add(cur);
  return list;
}

/** Stamp the template's span onto a single fresh, span-less Pair (preamble SPAN
 *  PROPAGATION). Location is IMMUTABLE — a stamp mints a clone via withLocation
 *  (the clone is registered with the door too). */
export function carrySpan<T extends SchemeValue>(fresh: T, template: SchemeValue, minted: MintSet = fallbackMinted): T {
  if (fresh instanceof APair && fresh.location === undefined && template instanceof APair) {
    const loc = template.location;
    if (loc !== undefined) {
      const stamped = fresh.withLocation(loc);
      if (minted.has(fresh)) minted.add(stamped);
      return stamped as T;
    }
  }
  return fresh;
}
