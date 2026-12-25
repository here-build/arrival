// define-bake — thin Wasm client over `arrival_semantic_model::define_bake`
// (`analyzeCapabilityDefines`). Preserves public exports (`KEYWORD_SYNTAX_BASELINE`,
// `computeCapabilityExports`, `bindCapabilityDefines`) and binds frozen metadata stubs
// with `defineTemplateForm` attached for wireframe-material defines.

import { parse as readerParse, parseSync } from "../../reader/parse.js";
import { getArrivalWasmSync, initArrivalWasm, type EngineWasmApi } from "../../wasm-host/engine-loader.js";
import { ContractPurityError, DefineForwardReferenceError, DefineLocalityError, ParseError } from "../../errors.js";
import { APair } from "../../values/primitives/APair.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { nil } from "../../values/primitives/ANil.js";
import { ANativeProcedure } from "../../values/primitives/ANativeProcedure.js";
import { Macro } from "../../eval/Macro.js";
import type { SchemeValue } from "../../values/types.js";
import type { EvalSchemeInto, SchemeEnv } from "../scheme-env.js";
import {
  assertCacheClassShape,
  type AEntity,
  type DefineSymbolDef,
  type DefineSyntaxSymbolDef,
  type SymbolProvenanceMeta,
} from "./_bake.js";
/** Narrow bind target surface for `preludeOnly` symbol bindings during vocabulary bake. */
export interface PreludeBindTarget {
  set(name: string, value: unknown): unknown;
}

// ── Local structural types (no import of capability.js) ──────────────────────

/** Slice of EnvCapability the allowlist/exports walk needs. */
export interface CapabilityLike {
  readonly name: string;
  readonly spec: {
    readonly deps?: readonly CapabilityLike[];
  };
  exports(): Promise<ReadonlySet<string>>;
}

/** Slice of CapabilitySpec for exports computation. */
export interface ExportableSpec {
  readonly symbols?: unknown;
  readonly prelude?: string;
}

export const KEYWORD_SYNTAX_BASELINE: ReadonlySet<string> = new Set([
  "lambda",
  "define",
  "let",
  "let*",
  "letrec",
  "letrec*",
  "and",
  "or",
  "if",
  "begin",
  "quote",
  "quasiquote",
  "cond",
  "case",
  "when",
  "unless",
  "do",
  "while",
  "try",
]);

const DEFINE_HEADS = new Set(["define", "define-syntax"]);

function defineHeadNameOf(form: unknown): string | null {
  if (!(form instanceof APair) || !(form.car instanceof ASymbol)) return null;
  const head = form.car.__name__;
  if (typeof head !== "string" || !DEFINE_HEADS.has(head) || !(form.cdr instanceof APair)) return null;
  const target = form.cdr.car;
  if (target instanceof APair && target.car instanceof ASymbol) {
    return typeof target.car.__name__ === "string" ? target.car.__name__ : null;
  }
  if (target instanceof ASymbol) {
    return typeof target.__name__ === "string" ? target.__name__ : null;
  }
  return null;
}

/** Top-level define/define-syntax names in source. */
export async function macroAwareDefineNames(source: string): Promise<ReadonlySet<string>> {
  const forms = await readerParse(source);
  const names = new Set<string>();
  for (const form of forms) {
    const name = defineHeadNameOf(form);
    if (name !== null) names.add(name);
  }
  return names;
}

/** Memoized by the caller, not here. */
export async function computeCapabilityExports(spec: ExportableSpec): Promise<ReadonlySet<string>> {
  const names = new Set<string>();
  if (typeof spec.symbols !== "function") {
    for (const key of Object.keys((spec.symbols as Record<string, unknown> | undefined) ?? {})) names.add(key);
  }
  if (spec.prelude !== undefined) {
    for (const n of await macroAwareDefineNames(spec.prelude)) names.add(n);
  }
  return names;
}

function transitiveDeps(roots: readonly CapabilityLike[]): CapabilityLike[] {
  const seen = new Set<CapabilityLike>();
  const out: CapabilityLike[] = [];
  const visit = (cap: CapabilityLike): void => {
    if (seen.has(cap)) return;
    seen.add(cap);
    out.push(cap);
    for (const dep of cap.spec.deps ?? []) visit(dep);
  };
  for (const r of roots) visit(r);
  return out;
}

function synthesizeDefine(name: string, body: SchemeValue): SchemeValue {
  const nameSym = new ASymbol(name);
  if (
    body instanceof APair &&
    body.car instanceof ASymbol &&
    body.car.__name__ === "lambda" &&
    body.cdr instanceof APair
  ) {
    return new APair(new ASymbol("define"), new APair(new APair(nameSym, body.cdr.car), body.cdr.cdr));
  }
  return new APair(new ASymbol("define"), new APair(nameSym, new APair(body, nil)));
}

function stampSyntaxContract(target: Macro, def: DefineSyntaxSymbolDef): void {
  if ("contract" in target) return;
  Object.defineProperty(target, "contract", {
    value: def,
    writable: false,
    enumerable: false,
    configurable: false,
  });
}

function collectExistingMeta(env: SchemeEnv): Record<string, SymbolProvenanceMeta> {
  const out: Record<string, SymbolProvenanceMeta> = {};
  for (const key of env.allBoundNames()) {
    if (typeof key !== "string") continue;
    const meta = (env.get(key, { throwError: false }) as { provenanceMeta?: SymbolProvenanceMeta } | undefined)
      ?.provenanceMeta;
    if (meta === undefined) continue;
    // Skip default pure-pipe metadata (semantically identical to absent in Rust analysis).
    if (
      !meta.effectful &&
      !meta.sink &&
      !meta.parallelizing &&
      !meta.outOfTime &&
      meta.outputOrigin === "all-pipe" &&
      meta.callables.length === 0
    ) {
      continue;
    }
    out[key] = meta;
  }
  return out;
}

type DefineBakeErrorPayload =
  | { readonly kind: "locality"; readonly variable: string; readonly define: string; readonly owner: string }
  | { readonly kind: "forwardRef"; readonly define: string; readonly reference: string; readonly owner: string }
  | { readonly kind: "contractPurity"; readonly op: string; readonly rule: string }
  | { readonly kind: "callbackPurity"; readonly op: string; readonly rule: string }
  | { readonly kind: "parse"; readonly message: string }
  | { readonly kind: "generic"; readonly message: string };

type AnalyzeCapabilityDefinesResult =
  | {
      readonly ok: true;
      readonly provenanceMetaByVerb: Record<string, SymbolProvenanceMeta>;
      readonly wireframeVerbs: readonly string[];
    }
  | {
      readonly ok: false;
      readonly error: DefineBakeErrorPayload;
    };

function throwBakeError(error: DefineBakeErrorPayload): never {
  switch (error.kind) {
    case "locality":
      throw new DefineLocalityError(error.variable, error.define, error.owner);
    case "forwardRef":
      throw new DefineForwardReferenceError(error.define, error.reference, error.owner);
    case "contractPurity":
    case "callbackPurity":
      throw new ContractPurityError(error.op, error.rule);
    case "parse":
      throw new ParseError(error.message);
    case "generic":
      throw new Error(error.message);
  }
}

export interface BindCapabilityDefinesArgs {
  readonly capabilityName: string;
  readonly ownNames: ReadonlySet<string>;
  readonly entries: readonly (readonly [string, DefineSymbolDef | DefineSyntaxSymbolDef])[];
  readonly deps: readonly CapabilityLike[];
  readonly env: SchemeEnv;
  readonly scope: SchemeEnv;
  readonly bindTarget: (def: AEntity) => PreludeBindTarget;
  readonly evalScheme?: EvalSchemeInto<SchemeEnv>;
  readonly metadataOnly?: boolean;
}

export async function bindCapabilityDefines(args: BindCapabilityDefinesArgs): Promise<void> {
  const { capabilityName, ownNames, entries, deps, env, bindTarget } = args;
  if (entries.length === 0) return;

  const wasm: EngineWasmApi = getArrivalWasmSync() ?? (await initArrivalWasm());
  const depExports = new Set<string>();
  for (const dep of transitiveDeps(deps)) {
    for (const n of await dep.exports()) depExports.add(n);
  }

  const result = wasm.analyzeCapabilityDefines({
    capabilityName,
    ownNames: [...ownNames],
    depExports: [...depExports],
    existingMeta: collectExistingMeta(env),
    entries: entries.map(([verb, def]) =>
      def.kind === "define-syntax"
        ? {
            verb,
            name: def.name,
            kind: def.kind,
            body: def.body,
            callable: false,
            hygienic: def.hygienic === undefined ? [] : [...def.hygienic],
            isConstantValue: false,
          }
        : {
            verb,
            name: def.name,
            kind: def.kind,
            body: def.body,
            callable: def.callable,
            declaredEffectful: def.effectful,
            declaredOutputOrigin: def.provenanceMeta.outputOrigin,
            hygienic: [],
            isConstantValue: !def.callable,
          },
    ),
  }) as AnalyzeCapabilityDefinesResult;

  if (!result.ok) {
    throwBakeError(result.error);
  }

  const wireframeSet = new Set<string>(result.wireframeVerbs);
  for (const [verb, def] of entries) {
    if (def.kind === "define-syntax") {
      const macro = new Macro(verb, () => {
        throw new Error(`metadataOnly vocabulary: macro "${verb}" is a metadata stub and cannot be invoked`);
      });
      macro.macroAttribute = def.macroAttribute;
      stampSyntaxContract(macro, def);
      Object.defineProperty(macro, "name", {
        value: verb,
        writable: false,
        enumerable: false,
        configurable: false,
      });
      bindTarget(def).set(verb, Object.freeze(macro));
      continue;
    }
    if (def.callable) {
      assertCacheClassShape(verb, def.cacheClass, def.in, def.out);
    }
    const templateForm = wireframeSet.has(verb)
      ? synthesizeDefine(verb, parseSync(def.body, `${capabilityName}#${def.name}`)[0]!)
      : undefined;
    const stub = new ANativeProcedure({
      name: verb,
      arity: { min: 0, max: null },
      contract: def,
      provenanceMeta: def.provenanceMeta,
      cacheClass: def.cacheClass,
      ...(templateForm === undefined ? {} : { defineTemplateForm: templateForm }),
      impl: () => {
        throw new Error(`metadataOnly vocabulary: "${verb}" is a metadata stub and cannot be invoked`);
      },
    });
    bindTarget(def).set(verb, Object.freeze(stub));
  }
}
