// String wrapper — immutable (string-set!/string-fill! are notImplemented stubs; every
// "mutator" returns a fresh AString) over a code-point view, with provenance and Fantasy
// Land algebras. `freeze()` is JS-level defense-in-depth for a parsed literal, not a
// runtime-enforced mutation guard.
// Lineage: R7RS-small §6.7 strings; Setoid + Functor/Semigroup/Monoid/Applicative are Fantasy Land.
import { AValue, EMPTY_PROVENANCE } from "./AValue.js";
import { ACharacter } from "./ACharacter.js";
import { applyCallback, type ACallable } from "./ACallable.js";
import { charValue, withInputProvenance } from "../op-helpers.js";
import { is_promise } from "../value-guards.js";
import { makeCallCtx } from "../../run/CallCtx.js";
import { CONSTANT_CTX, type RunContext } from "../../run/RunContext.js";
import { strictGate, type SourceLocation } from "../../errors.js";
import { promise_all } from "../../utils/promises.js";
import type { MaybePromise } from "../../types/utility.js";
import type { SchemeValue } from "../types.js";

type StringLike = string | AString | { valueOf(): string };

export class AString extends AValue {
  readonly kind = "string" as const;

  __string__: string;
  declare readonly origin: AString;

  constructor(
    string: ACharacter[] | StringLike,
    provenance: ReadonlySet<number> = EMPTY_PROVENANCE,
    location?: SourceLocation,
    origin?: AString,
  ) {
    super(provenance, location);
    this.__string__ = Array.isArray(string) ? string.map((x) => x.toString()).join("") : string.valueOf();
    Object.defineProperty(this, "origin", { value: origin ?? this, enumerable: false });
  }

  get length(): number {
    // R7RS strings are sequences of Unicode code points, not UTF-16 code units.
    return [...this.__string__].length;
  }

  // Monoid — empty string is identity for append. No-arg static has no crossing to derive a live ctx from.
  static ["arrival/tagless-final/empty"](): AString {
    return new AString("");
  }

  // Applicative — lift a value into a SchemeString. Same "no crossing" note as empty.
  static ["arrival/tagless-final/of"](value: unknown): AString {
    return new AString(String(value));
  }

  *[Symbol.iterator]() {
    const chars = [...this.__string__];
    for (const char of chars) {
      yield new ACharacter(char);
    }
  }

  freeze(): void {
    Object.defineProperty(this, "__string__", {
      value: this.__string__,
      // Non-configurable + non-writable — frozen string literals are immutable per R7RS §6.7.
      configurable: false,
      writable: false,
      enumerable: true,
    });
  }

  // Setoid — REPRESENTATION-BLIND: boxed AString equals both another AString of the same
  // content AND the same value unboxed. A string has no exact/inexact-style grade; identity
  // is purely its characters. Comparing only `instanceof AString` made `(equal? boxed "x")`
  // ⇒ #f and broke dedup/`member?` over derived strings. structuralEqual consults Setoid
  // before valueOf, so this is THE place string equality is decided.
  ["arrival/tagless-final/equals"](other: unknown): boolean {
    return this.__string__ === (other instanceof AString ? other.__string__ : other);
  }

  // Ord — lexicographic via JS `<=` (total code-unit order). Non-AString → false.
  override ["arrival/tagless-final/lte"](other: unknown): boolean {
    return other instanceof AString && this.__string__ <= other.__string__;
  }

  // Functor — map over characters by code point. Supports both bare JS unary mappers
  // (for algebra laws) and Scheme ACallable with loose/strict gating + provenance.
  override ["arrival/tagless-final/map"](
    fn: ACallable | ((char: string) => string),
    runCtx: RunContext = CONSTANT_CTX,
  ): MaybePromise<AString> {
    if (typeof fn === "function") {
      return withInputProvenance(runCtx, [this], new AString([...this.__string__].map(fn).join("")));
    }
    strictGate(runCtx, {
      op: "map",
      rule: "R7RS `map` operates on lists; a string is not a list",
      alternative: "use `string-map` for strings",
    });
    const coerceChar = (v: SchemeValue): string =>
      v instanceof ACharacter ? v.__char__ : v instanceof AString ? v.__string__ : charValue(v);
    const results = [...this.__string__].map((ch) => applyCallback(fn, [new ACharacter(ch)], makeCallCtx(runCtx)));
    if (results.some(is_promise)) {
      return (promise_all(results) as Promise<SchemeValue[]>).then((resolved) =>
        withInputProvenance(runCtx, [this], new AString(resolved.map(coerceChar).join(""))),
      );
    }
    return withInputProvenance(runCtx, [this], new AString((results as SchemeValue[]).map(coerceChar).join("")));
  }

  // Element-count — code-point length. Characters carry no element ids, so this carries
  // the STRING's OWN provenance (unlike Pair/Vector element-union). Code-point length
  // (spread), so astral chars count once.
  override ["arrival/tagless-final/length"](runCtx: RunContext): AValue | number {
    return withInputProvenance(runCtx, [this], [...this.__string__].length);
  }

  override ["arrival/tagless-final/concat"](other: AString): AString {
    return new AString(this.__string__ + other.valueOf());
  }

  override valueOf(): string {
    return this.__string__;
  }

  override toString(): string {
    return this.__string__;
  }

  ["arrival/print"](): string {
    return this.toString();
  }

  ["arrival/toJS"](): string {
    return this.__string__;
  }

  withProvenance(p: ReadonlySet<number>): AString {
    return new AString(this.__string__, p, this.location, this.origin);
  }
}
