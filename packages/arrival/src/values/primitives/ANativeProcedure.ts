// ANativeProcedure — host-JS CONTOUR callable (native / sequence / tagless / define).
// Own module so NativeSymbolDef lives next to the class that stamps it.

import { AValue } from "./AValue.js";
import type { MembraneExit, SchemeBounceMarker, SchemeValue } from "../types.js";
import type { CallCtx } from "../../run/CallCtx.js";
import type {
  CacheClass,
  DefineSymbolDef,
  MetadataRecord,
  SequenceSymbolDef,
  SymbolProvenanceMeta,
  TaglessGuardSymbolDef,
  TaglessSymbolDef,
} from "../../common/symbols/_bake.js";
import type { EmitRule, RefPolicy } from "../../emit/emit-rule.js";
import type { ZodTypeAny } from "zod";

/** Local CallResult / Arity / CallableImpl — no runtime import of ACallable (cycle with re-exports). */
export interface Arity {
  readonly min: number;
  readonly max: number | null;
}
type CallResult = SchemeValue | SchemeBounceMarker | Promise<SchemeValue>;
export type CallableImpl = (args: readonly SchemeValue[], callCtx: CallCtx) => CallResult;

type AnyFn = (...args: any[]) => unknown;

/** Native symbol def: impl over scheme values, no validation. Identity schemas for .d.ts harvest. */
export interface NativeSymbolDef {
  readonly kind: "native";
  readonly name: string;
  readonly doc?: string;
  readonly in: ZodTypeAny;
  readonly out: ZodTypeAny;
  readonly impl: AnyFn;
  /** See `Contract.type` (`_bake.ts`). */
  readonly type?: string;
  /** See `Contract.preludeOnly`. */
  readonly preludeOnly?: boolean;
  /** See `Contract.requiresConfig` — bind loop auto-mints a config-gated door. */
  readonly requiresConfig?: readonly (string | readonly string[])[];
  /** Side-effect declaration (default true). */
  readonly effectful: boolean;
  /** Derived provenance & callable summary from contract schemas. */
  readonly provenanceMeta: SymbolProvenanceMeta;
  /** Resolved cache class — optional; absent = regenerateable. */
  readonly cacheClass?: CacheClass;
  /** Compiler harvest — see `Contract.emit`. */
  readonly emit?: EmitRule;
  /** See `Contract.narrows`. */
  readonly narrows?: { readonly witness: string };
  /** See `Contract.refPolicy` — authored value; harvest resolves `"shim"` default. */
  readonly refPolicy?: RefPolicy;
  readonly metadata?: MetadataRecord;
}

/**
 * Def bags stamped by factories that mint ANativeProcedure.
 * Primary is {@link NativeSymbolDef}; sequence/tagless/define share this class until kind-split.
 */
export type ANativeProcedureContract =
  | NativeSymbolDef
  | SequenceSymbolDef
  | TaglessSymbolDef
  | TaglessGuardSymbolDef
  | DefineSymbolDef;

const callableEquals = (self: object, other: unknown): boolean => other === self;

function displayName(name: string | symbol): string {
  return typeof name === "symbol" ? (name.description ?? "").replace(/^#:/, "") : name;
}

// Linked from ACallable.ts after hostProjectionOf is defined.
let hostProjectionOf: (self: ANativeProcedure, exit?: MembraneExit) => unknown = () => {
  throw new Error("ANativeProcedure: host projection not linked (ACallable.ts not loaded)");
};
/** ACallable.ts module-init only. */
export function _linkNativeHostProjection(fn: (self: ANativeProcedure, exit?: MembraneExit) => unknown): void {
  hostProjectionOf = fn;
}

/** Host-JS CONTOUR primitive — stays in the value algebra (no membrane encode/decode). */
export class ANativeProcedure extends AValue {
  readonly kind = "procedure" as const;
  readonly name: string | symbol;
  readonly arity: Arity;
  /**
   * Baked contour def. Native factory stamps {@link NativeSymbolDef}; sequence/tagless/define
   * stamp their own kind. Undefined only for synthetic test/host mints with no harvest bag.
   */
  readonly contract: ANativeProcedureContract | undefined;
  readonly provenanceMeta?: SymbolProvenanceMeta;
  readonly cacheClass?: CacheClass;
  /** Synthesized `(define (name . formals) . body)` AST for port/effect-reaching capability
   *  `symbol.define` procedures so `buildWireframe` compiles them into `DefineTemplate`s. */
  readonly defineTemplateForm?: SchemeValue;
  readonly #impl: CallableImpl;

  constructor(opts: {
    name: string | symbol;
    arity: Arity;
    contract?: ANativeProcedureContract;
    impl: CallableImpl;
    provenanceMeta?: SymbolProvenanceMeta;
    cacheClass?: CacheClass;
    defineTemplateForm?: SchemeValue;
  }) {
    super();
    this.name = opts.name;
    this.arity = opts.arity;
    // Contract freezes at construct; remint via `_withDeclarationFields`.
    this.contract = opts.contract === undefined ? undefined : Object.freeze(opts.contract);
    this.provenanceMeta = opts.provenanceMeta;
    this.cacheClass = opts.cacheClass;
    this.defineTemplateForm = opts.defineTemplateForm;
    this.#impl = opts.impl;
  }

  /** Declaration-site re-mint (`_bake.ts` withContractFields ONLY): the
   *  contract freezes at construction, so the declaration channel builds a NEW instance
   *  around the same #impl instead of stamping in place. */
  _withDeclarationFields(contract: ANativeProcedureContract): ANativeProcedure {
    return new ANativeProcedure({
      name: this.name,
      arity: this.arity,
      contract,
      impl: this.#impl,
      provenanceMeta: this.provenanceMeta,
      cacheClass: this.cacheClass,
      defineTemplateForm: this.defineTemplateForm,
    });
  }

  ["arrival/toJS"](exit?: MembraneExit): unknown {
    return hostProjectionOf(this, exit);
  }
  ["arrival/print"](): string {
    return `#<procedure:${displayName(this.name)}>`;
  }
  withProvenance(): SchemeValue {
    return this;
  }
  ["arrival/tagless-final/apply"](args: readonly SchemeValue[], callCtx: CallCtx, canBounce = false): CallResult {
    // The bounce permission rides THIS call's ctx only (a fresh object), never the shared one:
    // a HOF's `this` reused for its callbacks must not leak the grant to them.
    return this.#impl(args, canBounce ? { ...callCtx, canBounce } : callCtx);
  }
  ["arrival/tagless-final/equals"](other: unknown): boolean {
    return callableEquals(this, other);
  }
}
