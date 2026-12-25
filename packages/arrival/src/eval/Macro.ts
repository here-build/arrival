import { INTEROP_BOUNDARY } from "../well-known/symbols.js";
import type { SchemeValue } from "../values/types.js";
import type { AmbientRuntime } from "../env/AmbientRuntime.js";

/**
 * Duck-shape of a macro-transformer body carried on metadata `Macro` stubs.
 * Macro expansion itself executes in Rust (`crates/arrival-core/src/expander.rs`).
 */
export type MacroTransformer = (
  this: AmbientRuntime,
  code: SchemeValue,
  ctx: Record<string, unknown>,
  name: string | symbol,
) => SchemeValue | Promise<SchemeValue> | Macro;

/**
 * Metadata token for a macro / `syntax-rules` binding in JS-side vocabularies.
 */
export class Macro {
  // Outside the AValue/ArrivalError families that FAMILY RULEs cover — own stamp
  // (membrane.ts is_macro_value dispatch can reach the interop read path).
  static [INTEROP_BOUNDARY] = true;
  // Value-layer downward-readable macro identity — is_macro_value (value-guards.ts)
  // with no value→eval runtime edge.
  readonly ["arrival/is-macro"] = true;

  __name__: string;
  __fn__: MacroTransformer;
  /** Ternary static-walk attribute, stamped by `symbol.defineSyntax`'s bind arm
   *  (common/symbols/define-bake.ts) from `DefineSyntaxSymbolDef.macroAttribute`.
   *  `undefined` reads as `"opaque"` — the safe under-report default. */
  macroAttribute?: "opaque" | "expression" | "binder";

  constructor(name: string, fn: MacroTransformer) {
    this.__name__ = name;
    this.__fn__ = fn;
  }

  toString(): string {
    return `#<macro:${this.__name__}>`;
  }
}
