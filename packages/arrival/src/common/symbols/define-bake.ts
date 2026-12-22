// define-bake — bake-time machinery for `symbol.define`/`symbol.defineSyntax` that cannot
// run at factory-call time: body parse + span-location, FV locality + eager-forward-reference
// check, derived-role classification, evaluate-then-bind (two-phase, sequential-RHS).
// Invoked from `../capability.ts` apply() Pass 2 after phase 1 (every non-define kind) binds.
//
// docs/environments.md §PRELUDE — Pass-2 order, FV locality, derived-role (§AXES). This file
// is the enforcement site.
//
// Kept out of capability.ts: pulls reader, lineage classifier, prelude fixpoint, call-function/
// Macro — machinery capability otherwise never touches. One-directional edge; CapabilityLike/
// ExportableSpec are local structural types so this file never imports the class it serves.

import invariant from "tiny-invariant";
import { ZodError } from "zod";
import * as z from "../scheme-zod/index.js";
import { formatPositionalRejection } from "./positional-rejection.js";
import { parse as readerParse } from "../../reader/parse.js";
import { freeVars } from "../../provenance/wireframe/free-vars.js";
import { isCallableEffectful, validateCallbackEffects, type Classifier } from "../../provenance/lineage.js";
import { theVoid } from "../../values/primitives/AVoid.js";
import { classifyProgramPrelude } from "../../provenance/prelude.js";
import { referencedSymbols, writeForm } from "../../provenance/slice.js";
import { ContractPurityError, DefineForwardReferenceError, DefineLocalityError } from "../../errors.js";
import { APair } from "../../values/primitives/APair.js";
import { AKeywordSymbol, ASymbol } from "../../values/primitives/ASymbol.js";
import { ANil, nil } from "../../values/primitives/ANil.js";
import { AVector } from "../../values/primitives/AVector.js";
import { ADict } from "../../values/primitives/ADict.js";
import { type ACallable } from "../../values/primitives/ACallable.js";
import { ANativeProcedure } from "../../values/primitives/ANativeProcedure.js";
import { call_function } from "../../eval/call-function.js";
import { Macro, type TransformerArgs } from "../../eval/Macro.js";
import { Syntax } from "../../eval/Syntax.js";
import { gensym } from "../../values/values-repr.js";
import { ResolvingAmbient, type AmbientValue, type EnvWithInternals } from "../../env/AmbientRuntime.js";
import type { SchemeValue } from "../../values/types.js";
import type { EvalSchemeInto, SchemeEnv } from "../scheme-env.js";
import type { PreludeBindTarget } from "../kernel.js";
import {
  assertCacheClassShape,
  type AEntity,
  type DefineSymbolDef,
  type DefineSyntaxSymbolDef,
  type SymbolProvenanceMeta,
} from "./_bake.js";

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
  readonly symbols?: unknown; // plain record; typeof guard defends type-erased specs
  readonly prelude?: string;
}

// ── KEYWORD_SYNTAX baseline ──────────────────────────────────────────────────
// Core's keyword-bound names, unconditional: every SPECIAL_FORMS entry is also a
// symbol.keyword in env/core. Hardcoded (not derived from scheme/core dep) — assembled
// mode roots core universally; gating on dep-declaration would under-allow defines using
// if/cond/let merely because THIS capability doesn't list scheme/core.

// ── Resolver-synth family ────────────────────────────────────────────────────
// car/cdr/c[ad]+r are NOT capability exports — synthesized by eval/Resolver.ts cxrUnfold
// after ordinary env miss. Local CXR_RE copy (same convention as vocabulary.ts / Resolver.ts).

const CXR_RE = /^c[ad]+r$/;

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

// ── Parse + span-locate, memoized per def object ─────────────────────────────

const parseCache = new WeakMap<DefineSymbolDef | DefineSyntaxSymbolDef, SchemeValue>();

/** Parse body with `source = "«capability»#«name»"` so errors locate. Exactly one top-level
 *  form (the RHS expression) — 0 or 2+ is an authoring bug. */
export async function parseDefineBody(
  capabilityName: string,
  def: DefineSymbolDef | DefineSyntaxSymbolDef,
): Promise<SchemeValue> {
  const cached = parseCache.get(def);
  if (cached !== undefined) return cached;
  const forms = await readerParse(def.body, `${capabilityName}#${def.name}`);
  invariant(
    forms.length === 1,
    `symbol.${def.kind} "${def.name}" @ ${capabilityName}: body must parse to exactly ONE expression (the RHS), got ${forms.length}`,
  );
  const form = forms[0];
  parseCache.set(def, form);
  return form;
}

// ── Local walkers (same per-file convention as slice/prelude/free-vars) ──────

/** Top-level form is `(lambda …)`? Lambda RHS late-binds — forward refs resolve at call time. */
function isLambdaForm(body: unknown): boolean {
  return body instanceof APair && body.car instanceof ASymbol && body.car.__name__ === "lambda";
}

function unevaluatedMacroArgForms(code: unknown): SchemeValue[] {
  const out: SchemeValue[] = [];
  let cur: unknown = code;
  while (cur instanceof APair) {
    out.push(cur.car);
    cur = cur.cdr;
  }
  return out;
}

/** Synthesize the form classifyProgramPrelude expects from a define's RHS.
 *  Callable: reconstruct `(define (name . formals) . bodyForms)` so the classifier's function
 *  arm strips the lambda and classifies the last body form — plain `(define name (lambda …))`
 *  would make every procedure look port-free. Constant: plain `(define name value)`.
 *  CONSTANT_CTX is a structural sentinel (pre-run bake; walks never read .ctx). */
function synthesizeDefine(name: string, body: SchemeValue): SchemeValue {
  const nameSym = new ASymbol(name);
  if (
    body instanceof APair &&
    body.car instanceof ASymbol &&
    body.car.__name__ === "lambda" &&
    body.cdr instanceof APair
  ) {
    const formals = body.cdr.car;
    const bodyForms = body.cdr.cdr;
    return new APair(new ASymbol("define"), new APair(new APair(nameSym, formals), bodyForms));
  }
  return new APair(new ASymbol("define"), new APair(nameSym, new APair(body, nil)));
}

/** Every EnvCapability reachable from roots (identity-deduped, roots first). */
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

// ── EnvCapability.exports() — symbols keys ∪ prelude define names ────────────

const DEFINE_HEADS = new Set(["define", "define-syntax"]);

/** Top-level define/define-macro/define-syntax names in source. */
export async function macroAwareDefineNames(source: string): Promise<ReadonlySet<string>> {
  const forms = await readerParse(source);
  const names = new Set<string>();
  for (const form of forms) {
    const name = defineHeadNameOf(form);
    if (name !== null) names.add(name);
  }
  return names;
}

function defineHeadNameOf(form: unknown): string | null {
  if (!(form instanceof APair) || !(form.car instanceof ASymbol)) return null;
  const head = form.car.__name__;
  if (typeof head !== "string" || !DEFINE_HEADS.has(head)) return null;
  if (!(form.cdr instanceof APair)) return null;
  const target = form.cdr.car;
  if (target instanceof APair && target.car instanceof ASymbol) {
    // (define (name args…) …) / (define-macro (name . args) …)
    return typeof target.car.__name__ === "string" ? target.car.__name__ : null;
  }
  if (target instanceof ASymbol) {
    // (define name value) / (define-syntax name (syntax-rules …))
    return typeof target.__name__ === "string" ? target.__name__ : null;
  }
  return null;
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

// ── Evaluate-then-bind ───────────────────────────────────────────────────────
// Eval `(define tmp body)` against scope via injected evalScheme (never import
// generator-exec — boundary + cycle). Recover boxed value via scope.get(tmp).

/** Per-bake temp-name counter (one object per `bakeDefines` call — no module counter). */
interface TempCounter {
  next: number;
}

function buildDefinePair(tempName: string, bodyForm: SchemeValue): SchemeValue {
  return new APair(new ASymbol("define"), new APair(new ASymbol(tempName), new APair(bodyForm, nil)));
}

async function evaluateBody(
  scope: SchemeEnv,
  evalScheme: EvalSchemeInto<SchemeEnv>,
  counter: TempCounter,
  bodyString: string,
  bodyForm?: SchemeValue,
): Promise<unknown> {
  const tempName = `%%arrival-define-tmp%%${counter.next++}`;
  const source = `(define ${tempName} ${bodyString})`;
  await evalScheme(scope, source, bodyForm === undefined ? undefined : [buildDefinePair(tempName, bodyForm)]);
  return scope.get(tempName);
}

// RUNCTX SHARING — lambda-form defines batch: evalLambda always evaluates a lambda body
// against its DEFINITION-TIME ctx.runCtx. Separate evalScheme calls mint separate RunContexts,
// so sibling ALambdas cannot share a WeakMap-keyed dynamic-extent slot. A prelude text blob
// never had this problem (one evalScheme, one RunContext). Fix: batch every lambda-form
// `(define tmp body)` into ONE evalScheme call. Safe because minting a lambda value never
// touches its body (forward refs still resolve at call time). Eager entries stay per-entry
// evaluate-THEN-bindTarget — an eager RHS may need an earlier sibling already bound.

async function evaluateBodies(
  scope: SchemeEnv,
  evalScheme: EvalSchemeInto<SchemeEnv>,
  counter: TempCounter,
  entries: readonly { readonly source: string; readonly form?: SchemeValue }[],
): Promise<unknown[]> {
  if (entries.length === 0) return [];
  const tempNames = entries.map(() => `%%arrival-define-tmp%%${counter.next++}`);
  const combinedSource = entries.map((entry, i) => `(define ${tempNames[i]} ${entry.source})`).join("\n");
  const allHaveForms = entries.every((entry) => entry.form !== undefined);
  const forms = allHaveForms ? entries.map((entry, i) => buildDefinePair(tempNames[i]!, entry.form!)) : undefined;
  await evalScheme(scope, combinedSource, forms);
  return tempNames.map((tempName) => scope.get(tempName));
}

function stampSyntaxContract(target: Macro | Syntax, def: DefineSyntaxSymbolDef): void {
  if ("contract" in target) return;
  Object.defineProperty(target, "contract", {
    value: def,
    writable: false,
    enumerable: false,
    configurable: false,
  });
}

function decodeDefineOutput(def: DefineSymbolDef, resultVector: readonly unknown[]): void {
  try {
    z.decode(def.out, resultVector);
  } catch (error) {
    if (error instanceof ZodError) {
      throw new Error(
        formatPositionalRejection(def.name, error, resultVector, def.out).replace(
          "arguments rejected",
          "return value rejected",
        ),
      );
    }
    throw error;
  }
}

/** Scheme-face validating wrapper: z.decode for throw-on-mismatch only — decoded value
 *  discarded; original scheme args/return flow through (nothing crosses the membrane). */
function buildDefineProcedure(
  verb: string,
  def: DefineSymbolDef,
  closureValue: unknown,
  defineTemplateForm?: SchemeValue,
): ANativeProcedure {
  const closure = closureValue as ACallable;
  assertCacheClassShape(verb, def.cacheClass, def.in, def.out);
  return new ANativeProcedure({
    name: verb,
    // Arity introspection-only (same as other kinds) — tighten from def.in when surface needs it.
    arity: { min: 0, max: null },
    contract: def,
    provenanceMeta: def.provenanceMeta,
    cacheClass: def.cacheClass,
    ...(defineTemplateForm === undefined ? {} : { defineTemplateForm }),
    // impl(args, callCtx) — thread callCtx.runCtx to call_function. Necessary but not
    // sufficient alone: evalLambda uses definition-time runCtx (see evaluateBodies).
    impl: (rawArgs, callCtx) => {
      const runCtx = callCtx.runCtx;
      // SPINE ADOPTION BEFORE validation. Order is load-bearing: a z.pair slot means
      // "non-empty spine"; a borrowed JS array satisfies that only once projected.
      // Validate first and z.pair rejects the raw array before adoption runs.
      // Adoption ≠ decode: z.decode is plane crossing (discarded here on purpose); adoption
      // is representation on the scheme plane — AValue in, AValue out, O(1), same store.
      const args = def.adoptArgs === undefined ? rawArgs : def.adoptArgs(rawArgs);
      // Rejection is a door: raw ZodError.message is unactionable JSON. Same positional
      // humanizer as the tool-call surface.
      if (def.validate) {
        try {
          z.decode(def.in, args);
        } catch (error) {
          if (error instanceof ZodError) throw new Error(formatPositionalRejection(def.name, error, args, def.in));
          throw error;
        }
      }
      return (async (): Promise<SchemeValue> => {
        // unknown until validated: multi-value arm reads as array. Promise.resolve for honest Thenable.
        const result: unknown = await Promise.resolve(call_function(closure, args as SchemeValue[], { runCtx }));
        if (def.voidOut) return theVoid;
        if (def.validate) {
          const resultVector: readonly unknown[] = def.singleOut ? [result] : (result as readonly unknown[]);
          decodeDefineOutput(def, resultVector);
        }
        return result as SchemeValue;
      })();
    },
  });
}

/** Wind evaluated `(lambda (formals expr . body) …)` into a Macro fexpr transformer.
 *  Transformer receives unevaluated call-site forms; applies through call_function
 *  (closure's definition-time scope, not use site's env). */
function buildMacro(verb: string, def: DefineSyntaxSymbolDef, closureValue: unknown): Macro {
  const closure = closureValue as ACallable;
  const macro = new Macro(verb, function (
    this: unknown,
    code: unknown,
    evalArgs: TransformerArgs,
  ): Promise<SchemeValue> {
    const argForms = unevaluatedMacroArgForms(code);
    // evalArgs.runCtx is required — is_macro dispatch always threads live EvalContext.runCtx.
    return Promise.resolve(call_function(closure, argForms, { runCtx: evalArgs.runCtx })) as Promise<SchemeValue>;
  });
  // Declared ternary walk attribute for assembled-mode vocabulary.
  macro.macroAttribute = def.macroAttribute;
  return macro;
}

// ── Orchestration — capability.ts apply() Pass 2 ─────────────────────────────

export interface BindCapabilityDefinesArgs {
  readonly capabilityName: string;
  /** Every verb this capability declares (phase 1 + phase 2) — letrec* name visibility. */
  readonly ownNames: ReadonlySet<string>;
  /** define/define-syntax entries in declaration order. */
  readonly entries: readonly (readonly [string, DefineSymbolDef | DefineSyntaxSymbolDef])[];
  readonly deps: readonly CapabilityLike[];
  /** Names outside this define set resolve from here (phase 1 + deps). */
  readonly env: SchemeEnv;
  /** Body evaluation target (`ctx?.preludeEvalScope ?? env`). */
  readonly scope: SchemeEnv;
  readonly bindTarget: (def: AEntity) => PreludeBindTarget;
  readonly evalScheme?: EvalSchemeInto<SchemeEnv>;
  /** Skip evalScheme and bind frozen metadata stubs (for Rust execution / wireframe planning). */
  readonly metadataOnly?: boolean;
}

export async function bindCapabilityDefines(args: BindCapabilityDefinesArgs): Promise<void> {
  const { capabilityName, ownNames, entries, deps, env, scope, bindTarget, metadataOnly = false } = args;
  if (entries.length === 0) return;
  if (!metadataOnly) {
    invariant(
      args.evalScheme !== undefined,
      `capability "${capabilityName}" has symbol.define/symbol.defineSyntax declarations but no evalScheme was provided to lower()`,
    );
  }

  const parsedByDef = new Map<DefineSymbolDef | DefineSyntaxSymbolDef, SchemeValue>();
  for (const [, def] of entries) parsedByDef.set(def, await parseDefineBody(capabilityName, def));
  const parsedBodyOf = (def: DefineSymbolDef | DefineSyntaxSymbolDef): SchemeValue => {
    const parsed = parsedByDef.get(def);
    invariant(parsed !== undefined, `missing parsed AST for ${def.name}`);
    return parsed;
  };

  const allowlist = new Set<string>(KEYWORD_SYNTAX_BASELINE);
  for (const n of ownNames) allowlist.add(n);
  for (const dep of transitiveDeps(deps)) for (const n of await dep.exports()) allowlist.add(n);

  // FV law + eager-forward-ref — define bodies only (defineSyntax FVs name expansion env).
  const remaining = new Set(entries.map(([verb]) => verb));
  for (const [verb, def] of entries) {
    remaining.delete(verb); // remaining = names declared strictly AFTER this one
    if (def.kind !== "define") continue;
    const body = parsedBodyOf(def);
    const free = freeVars(body);
    for (const name of free) {
      if (allowlist.has(name)) continue;
      if (CXR_RE.test(name)) continue; // resolver-synth family
      throw new DefineLocalityError(name, def.name, capabilityName);
    }
    if (!isLambdaForm(body)) {
      for (const name of free) {
        if (remaining.has(name)) throw new DefineForwardReferenceError(def.name, name, capabilityName);
      }
    }
  }

  // Derived provenance/purity drift check: fixpoint over this capability's define set;
  // env-derived classifier for everything outside (phase 1 + deps).
  const defineEntries = entries.filter((e): e is readonly [string, DefineSymbolDef] => e[1].kind === "define");
  const classifier: Classifier = {
    metaOf: (op) =>
      (env.get(op, { throwError: false }) as { provenanceMeta?: SymbolProvenanceMeta } | undefined)?.provenanceMeta,
  };
  const syntheticForms: SchemeValue[] = [];
  const syntheticFormByVerb = new Map<string, SchemeValue>();
  for (const [verb, def] of defineEntries) {
    const form = synthesizeDefine(verb, parsedBodyOf(def));
    syntheticForms.push(form);
    syntheticFormByVerb.set(verb, form);
  }
  const membership = classifyProgramPrelude(syntheticForms, classifier);
  // Separate transitive effectfulness fixpoint so a read-only `symbol.define` wrapping
  // a read-only source (`effectful: false`, non-piped output) is allowed to declare `effectful: false`.
  const effectfulDefines = new Set<string>();
  const refsByVerb = new Map<string, ReadonlySet<string>>();
  for (const [verb, def] of defineEntries) {
    const form = syntheticFormByVerb.get(verb);
    invariant(form !== undefined, `missing synthesized form for define verb "${verb}"`);
    const refs = referencedSymbols(form);
    refsByVerb.set(verb, refs);
    if (isCallableEffectful(parsedBodyOf(def), classifier)) {
      effectfulDefines.add(verb);
      continue;
    }
    for (const ref of refs) {
      if (ref !== verb && classifier.metaOf(ref)?.effectful === true) {
        effectfulDefines.add(verb);
        break;
      }
    }
  }
  let effChanged = true;
  while (effChanged) {
    effChanged = false;
    for (const [verb] of defineEntries) {
      if (effectfulDefines.has(verb)) continue;
      for (const ref of refsByVerb.get(verb) ?? []) {
        if (ref !== verb && effectfulDefines.has(ref)) {
          effectfulDefines.add(verb);
          effChanged = true;
          break;
        }
      }
    }
  }
  for (const [verb, def] of defineEntries) {
    if (!def.effectful && effectfulDefines.has(verb)) {
      throw new ContractPurityError(def.name, `declared effectful: false, but its body reaches an effectful symbol`);
    }
    if (def.provenanceMeta.outputOrigin === "all-pipe" && membership.wireframe.has(verb)) {
      const reason = membership.reasons.get(verb) ?? "its body reaches a port or effectful symbol";
      throw new ContractPurityError(def.name, `declared all-pipe output (z.pipe), but ${reason}`);
    }
  }
  validateCallbackEffects(syntheticForms, classifier);

  if (metadataOnly) {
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
      const templateForm = membership.wireframe.has(verb) ? syntheticFormByVerb.get(verb) : undefined;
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
    return;
  }

  const evalScheme = args.evalScheme!;

  function rewriteHygienicTemplate(
    node: SchemeValue,
    qqDepth: number,
    hygMap: ReadonlyMap<string, ASymbol>,
    tempCounter: TempCounter,
    tempBinds: Map<string, ASymbol>,
  ): SchemeValue {
    if (qqDepth === 0) {
      if (node instanceof APair) {
        if (node.car instanceof ASymbol && !(node.car instanceof AKeywordSymbol) && node.car.literal() === "quote") {
          return node;
        }
        if (
          node.car instanceof ASymbol &&
          !(node.car instanceof AKeywordSymbol) &&
          node.car.literal() === "quasiquote" &&
          node.cdr instanceof APair &&
          node.cdr.cdr instanceof ANil
        ) {
          return new APair(
            node.car,
            new APair(rewriteHygienicTemplate(node.cdr.car, 1, hygMap, tempCounter, tempBinds), nil),
          );
        }
        const nextCar = rewriteHygienicTemplate(node.car, 0, hygMap, tempCounter, tempBinds);
        const nextCdr = rewriteHygienicTemplate(node.cdr, 0, hygMap, tempCounter, tempBinds);
        return nextCar === node.car && nextCdr === node.cdr ? node : new APair(nextCar, nextCdr);
      }
      return node;
    }

    // qqDepth >= 1: inside quasiquote template
    if (node instanceof ASymbol && !(node instanceof AKeywordSymbol) && !node.is_gensym()) {
      const g = hygMap.get(node.literal());
      if (g !== undefined) {
        const tmp = `%%arrival-hyg%%${tempCounter.next++}`;
        tempBinds.set(tmp, g);
        return new APair(new ASymbol("unquote"), new APair(new ASymbol(tmp), nil));
      }
      return node;
    }
    if (node instanceof AVector) {
      let changed = false;
      const items = node.__vector__.map((el) => {
        const next = rewriteHygienicTemplate(el, qqDepth, hygMap, tempCounter, tempBinds);
        if (next !== el) changed = true;
        return next;
      });
      if (!changed) return node;
      const vec = new AVector(items, node.provenance, node.location);
      vec.evalElements = node.evalElements;
      return vec;
    }
    if (ADict.isDictLiteral(node)) {
      let changed = false;
      const forms = node.literalForms.map((el) => {
        const next = rewriteHygienicTemplate(el, qqDepth, hygMap, tempCounter, tempBinds);
        if (next !== el) changed = true;
        return next;
      });
      return changed ? ADict.fromLiteralForms(forms, node.location) : node;
    }
    if (node instanceof APair) {
      if (node.car instanceof ASymbol && !(node.car instanceof AKeywordSymbol)) {
        const headLit = node.car.literal();
        if (
          (headLit === "unquote" || headLit === "unquote-splicing") &&
          node.cdr instanceof APair &&
          node.cdr.cdr instanceof ANil
        ) {
          const nextInner = rewriteHygienicTemplate(node.cdr.car, qqDepth - 1, hygMap, tempCounter, tempBinds);
          return nextInner === node.cdr.car ? node : new APair(node.car, new APair(nextInner, nil));
        }
        if (headLit === "quasiquote" && node.cdr instanceof APair && node.cdr.cdr instanceof ANil) {
          const nextCar = rewriteHygienicTemplate(node.car, qqDepth, hygMap, tempCounter, tempBinds);
          const nextInner = rewriteHygienicTemplate(node.cdr.car, qqDepth + 1, hygMap, tempCounter, tempBinds);
          return nextCar === node.car && nextInner === node.cdr.car
            ? node
            : new APair(nextCar, new APair(nextInner, nil));
        }
      }
      const nextCar = rewriteHygienicTemplate(node.car, qqDepth, hygMap, tempCounter, tempBinds);
      const nextCdr = rewriteHygienicTemplate(node.cdr, qqDepth, hygMap, tempCounter, tempBinds);
      return nextCar === node.car && nextCdr === node.cdr ? node : new APair(nextCar, nextCdr);
    }
    return node;
  }

  // Evaluate + bind sequentially. Lambda forms pre-evaluated as one batch (shared RunContext);
  // eager entries interleaved evaluate-then-bindTarget.
  const hygByDef = new Map<DefineSyntaxSymbolDef, { hygMap: Map<string, ASymbol>; source: string }>();
  const hygCounter: TempCounter = { next: 0 };
  const hygTempBinds = new Map<string, ASymbol>();
  for (const [, def] of entries) {
    if (def.kind === "define-syntax" && def.hygienic !== undefined && def.hygienic.length > 0) {
      const hygMap = new Map<string, ASymbol>();
      for (const name of def.hygienic) hygMap.set(name, gensym(name));
      const rewritten = rewriteHygienicTemplate(parsedBodyOf(def), 0, hygMap, hygCounter, hygTempBinds);
      hygByDef.set(def, { hygMap, source: writeForm(rewritten) });
    }
  }
  let evalScope: SchemeEnv = scope;
  if (hygTempBinds.size > 0 && scope instanceof ResolvingAmbient) {
    const child = scope.child("define-bake-hyg") as EnvWithInternals<ResolvingAmbient>;
    for (const [tmpName, g] of hygTempBinds) {
      child.bind(tmpName, g);
    }
    evalScope = child;
  }

  const bodySourceFor = (def: DefineSymbolDef | DefineSyntaxSymbolDef): string =>
    def.kind === "define-syntax" ? (hygByDef.get(def)?.source ?? def.body) : def.body;
  const bodyFormFor = (def: DefineSymbolDef | DefineSyntaxSymbolDef): SchemeValue | undefined =>
    def.kind === "define-syntax" && hygByDef.has(def) ? undefined : parsedBodyOf(def);

  const lambdaValueByDef = new Map<DefineSymbolDef | DefineSyntaxSymbolDef, unknown>();
  const counter: TempCounter = { next: 0 };
  {
    const lambdaEntries = entries.filter(([, def]) => isLambdaForm(parsedBodyOf(def)));
    const lambdaValues = await evaluateBodies(
      evalScope,
      evalScheme,
      counter,
      lambdaEntries.map(([, def]) => ({ source: bodySourceFor(def), form: bodyFormFor(def) })),
    );
    for (let i = 0; i < lambdaEntries.length; i++) lambdaValueByDef.set(lambdaEntries[i][1], lambdaValues[i]);
  }
  const deferredHygiene: { verb: string; macro: Macro; hygMap: Map<string, ASymbol> }[] = [];
  for (const [verb, def] of entries) {
    const value = lambdaValueByDef.has(def)
      ? lambdaValueByDef.get(def)
      : await evaluateBody(evalScope, evalScheme, counter, bodySourceFor(def), bodyFormFor(def));
    if (def.kind === "define-syntax") {
      if (value instanceof Syntax) {
        value.macroAttribute = def.macroAttribute;
        value.__name__ = verb;
        stampSyntaxContract(value, def);
        bindTarget(def).set(verb, value);
        continue;
      }
      const macro = buildMacro(verb, def, value);
      stampSyntaxContract(macro, def);
      const hygInfo = hygByDef.get(def);
      if (hygInfo !== undefined) {
        deferredHygiene.push({ verb, macro, hygMap: hygInfo.hygMap });
      }
      bindTarget(def).set(verb, macro);
      continue;
    }
    if (!def.callable) {
      if (def.validate) decodeDefineOutput(def, [value]);
      bindTarget(def).set(verb, value);
      continue;
    }
    const templateForm = membership.wireframe.has(verb) ? syntheticFormByVerb.get(verb) : undefined;
    const proc = buildDefineProcedure(verb, def, value, templateForm);
    bindTarget(def).set(verb, proc);
  }
  for (const { verb, macro, hygMap } of deferredHygiene) {
    const hygieneBindings: Record<symbol, AmbientValue> = Object.create(null);
    for (const [name, g] of hygMap) {
      const resolved = name === verb ? macro : scope.get(name, { throwError: false });
      if (resolved !== undefined) {
        hygieneBindings[g.__name__ as symbol] = resolved as AmbientValue;
      }
    }
    macro.__hygiene__ = hygieneBindings;
  }
}
