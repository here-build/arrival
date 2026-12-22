// Every arrival callable is an AValue with an EXPLICIT `run(args, callCtx)` surface.
// `callCtx` is the ONLY threaded context — wraps run-level state (strict, channels,
// via `callCtx.runCtx`) with the per-call invocation (provenance minting), built ONCE
// at dispatch and threaded whole. Provenance is NOT threaded separately: it rides
// the values and is minted only at the rosetta membrane, as `union(args)`.
//
// Three concrete callables, sibling classes each extending AValue directly — NO abstract
// parent. Exported `ACallable` is a UNION (narrows better than an abstract base):
//   • ALambda            — scheme body + captured lexical scope
//   • ANativeProcedure   — host-JS CONTOUR (stays in the value algebra)
//   • ARosettaProcedure  — host-JS MEMBRANE (decode → host → encode → mint)
//
// toJS IS the membrane: a callable's `arrival/toJS` returns a HOST-CALLABLE function —
// reverse-membrane projection (JS args cross IN, apply term runs, result crosses OUT).
// Not display (that's `arrival/print`). Crossings call `jsToScheme`/`toJS` directly.
//
// REGION-DISCIPLINED (docs/membrane.md §REGION): wrapper closes over
// `exit.scope ?? currentRegionScope() ?? detachedScope()`, minted/cached on THAT scope's own `cache` —
// one cache a callable's host projection ever lives in, regardless of which door reached it.

import { AValue } from "./AValue.js";
import type { MembraneExit, SchemeValue, WrapperKey } from "../types.js";
import { tf } from "../tagless-final.js";
import { applyMembraneClosure, type RunContext } from "../../run/RunContext.js";
// CallCtx lives here-ward specifically so this file never transitively imports
// common/scheme-zod/index.ts (would close a cycle that could leave z.instanceof codecs undefined).
import { makeCallCtx, withResolvedCallee, type CallCtx } from "../../run/CallCtx.js";
import { PurityError, NotCallableError } from "../../errors.js";
import type { DoorSymbolDef } from "../../common/symbols/_bake.js";
import { jsToScheme, toJS, type InvocationLike } from "../../membrane/rosetta.js";
// Region discipline sits BELOW this file — safe runtime edge, no cycle.
import { currentRegionScope, detachedScope, withRegionCall, withRegionScopeCall } from "../../membrane/region-scope.js";
import { withDynamicCallSite } from "../../eval/dynamic-call-site.js";
import { ARosettaProcedure, _getRosettaExitHook, _linkRosettaHostProjection } from "./ARosettaProcedure.js";
import { ANativeProcedure, _linkNativeHostProjection } from "./ANativeProcedure.js";
import type { MaybePromise } from "../../types/utility.js";

export type CallResult = MaybePromise<SchemeValue>;

/** Arity bounds. `max: null` ⇒ variadic. Drives arity check and MCP/type-lens introspection. */
export interface Arity {
  readonly min: number;
  readonly max: number | null;
}

/** Construction-time closure descriptor supplied by the evaluator (keeps `values` free of `eval`). */
export interface LambdaDescriptor {
  readonly siteId?: string;
  readonly formals: readonly string[];
  readonly rest?: string;
  readonly bodyAst: readonly SchemeValue[];
  readonly selfName?: string;
  readonly extractCaptures: () => Readonly<Record<string, SchemeValue>>;
}

// Shared leaf behavior as free functions. Procedure identity is load-bearing
// (`(eq? car car)`), so provenance stamping is a no-op and equality is reference identity.
const callableEquals = (self: object, other: unknown): boolean => other === self;

// ── Inbound reverse-membrane lens (hostFnToCallable) — bifunctor's OTHER leg ──
// hostProjectionOf is outbound (scheme callable → host fn); this is js→scheme.
// Lives here for the same reason hostProjectionOf does — one module owns both
// directions off the injected marshal seam.

/** Reverse of WRAPPER_KEY cache: reverse-membrane wrapper → original ACallable.
 *  Re-admission claim: a wrapper crossing back IN re-admits as its original callable
 *  (`eq?`) instead of double-wrapping — round-trip-to-identity law. */
const WRAPPER_ORIGIN = new WeakMap<object, ACallable>();

/** Inverse of hostProjectionOf's mint: undefined for anything not one of this
 *  module's own reverse-membrane wrappers under the scope it was minted under. */
export function originalCallableOf(fn: object): ACallable | undefined {
  return WRAPPER_ORIGIN.get(fn);
}

/** Receiver slot for a bare-fn crossing (no owning object). Module-local frozen key. */
const NO_RECEIVER: object = Object.freeze({});

/** Run-scoped mint-or-reuse: `(RunContext, receiver, host fn) → the ONE ARosettaProcedure`.
 *  Run-scoped so provenance ids from run A never pollute run B's numbering; receiver-keyed
 *  so the SAME fn read off two borrowed objects binds two different `this`. */
const HOST_FN_CACHE = new WeakMap<
  RunContext,
  WeakMap<object, WeakMap<(...args: unknown[]) => unknown, ARosettaProcedure>>
>();

/**
 * INBOUND REVERSE-MEMBRANE LENS: bare host function → scheme-callable ARosettaProcedure.
 * When scheme applies it: args scheme→js, host fn runs (with `this` = `receiver` when a
 * borrowed object supplied one), result js→scheme under the CALLING invocation's runCtx.
 * IDENTITY: mint-or-reuse per `(RunContext, receiver ?? none, fn)`.
 * Provenance stamps ONLY the first mint — later crossings answer the cached value
 * unchanged (procedure identity is load-bearing; unlike AOpaqueHandle).
 */
export function hostFnToCallable(
  ctx: RunContext,
  fn: (...args: unknown[]) => unknown,
  provenance: ReadonlySet<number>,
  receiver?: object,
): ARosettaProcedure {
  let byReceiver = HOST_FN_CACHE.get(ctx);
  if (byReceiver === undefined) {
    byReceiver = new WeakMap();
    HOST_FN_CACHE.set(ctx, byReceiver);
  }
  const slot = receiver ?? NO_RECEIVER;
  let byFn = byReceiver.get(slot);
  if (byFn === undefined) {
    byFn = new WeakMap();
    byReceiver.set(slot, byFn);
  }
  const cached = byFn.get(fn);
  if (cached !== undefined) return cached;
  const proc = new ARosettaProcedure(
    {
      name: fn.name || "host-function",
      // Unknown arity by construction — arbitrary host fn's arity is not introspectable.
      arity: { min: 0, max: null },
      contract: undefined,
      strategy: undefined,
      hostApply: (args, callCtx): CallResult =>
        applyMembraneClosure(callCtx.runCtx, () => {
          const jsArgs = args.map((a) => toJS(a));
          const result = Reflect.apply(fn, receiver, jsArgs);
          return result instanceof Promise
            ? result.then((r) => jsToScheme(callCtx.runCtx, r))
            : jsToScheme(callCtx.runCtx, result);
        }),
    },
    provenance,
  );
  byFn.set(fn, proc);
  return proc;
}

/** Wrapper cache key for this crossing family. Callable host projection never varies by
 *  RosettaOptions — `"mem"` is this family's fixed slot (alongside scheme-zod's `"typed"`). */
const WRAPPER_KEY: WrapperKey = "mem";

/**
 * Build (once per (callable, scope)) the host-callable reverse-membrane wrapper.
 * Region-disciplined: closes over scope AT MINT TIME, never re-reads ambient later.
 * `exit` when supplied is reused VERBATIM for the result leg; bare falls back to `toJS`.
 */
/** JS calling convention: callbacks receive extra args (Array#map's index, array). Drop those
 *  past a finite `arity.max`; too-few args are untouched so the scheme-side arity door still fires. */
export function trimToArity(jsArgs: unknown[], callable: { readonly arity: Arity }): unknown[] {
  const max = callable.arity.max;
  return max !== null && jsArgs.length > max ? jsArgs.slice(0, max) : jsArgs;
}

function hostProjectionOf(self: ACallable, exit?: MembraneExit): (...args: unknown[]) => unknown {
  const target = self instanceof ALambda ? self.origin : self;
  const scope = exit?.scope ?? currentRegionScope() ?? detachedScope();
  let byKey = scope.cache.get(target);
  if (byKey === undefined) {
    byKey = new Map();
    scope.cache.set(target, byKey);
  }
  const cached = byKey.get(WRAPPER_KEY);
  if (cached) return cached;
  const wrapper = (...rawJsArgs: unknown[]): Promise<unknown> =>
    applyMembraneClosure(scope.runCtx, () =>
      withRegionCall(scope, async () => {
        const jsArgs = trimToArity(rawJsArgs, target);
        // Args mint under the ENCLOSING invocation's runCtx (scope.runCtx), never CONSTANT_CTX.
        const schemeArgs = (await Promise.all(
          jsArgs.map(async (a) => jsToScheme(scope.runCtx, await a)),
        )) as SchemeValue[];
        const callCtx = makeCallCtx(scope.runCtx, scope.dynSite as InvocationLike | undefined);
        // Re-entry trace nests under the exporting invocation.
        const raw = await withDynamicCallSite(scope.runCtx, scope.dynSite, () =>
          applyCallback(target, schemeArgs, callCtx),
        );
        return withRegionScopeCall(scope, () => (exit === undefined ? toJS(raw) : exit.element(raw)));
      }),
    );
  byKey.set(WRAPPER_KEY, wrapper);
  // Register reverse-admission mapping at mint time (before returning).
  WRAPPER_ORIGIN.set(wrapper, target);
  return wrapper;
}

// arrival/print display name — gensym'd names print their readable description.
function displayName(name: string | symbol): string {
  return typeof name === "symbol" ? (name.description ?? "").replace(/^#:/, "") : name;
}

/** Scheme lambda: body + lexical scope captured at definition. Evaluator injects the
 *  `runner` closure (value→eval cycle avoidance). `scope` is the captured Resolver. */
export class ALambda extends AValue {
  readonly kind = "lambda" as const;
  readonly name: string | symbol;
  readonly arity: Arity;
  /** Captured lexical scope (a Resolver). */
  readonly scope: unknown;
  /** Canonical closure identity preserved across dynSite wrapper projections. */
  readonly origin: ALambda;
  /** Mutable display name — `(define foo (lambda …))` stamps it post-construction. */
  __name__?: string | symbol;
  /** Positional parameter names, for tracer↔param-slot correlation. */
  __params__?: string[];
  readonly descriptor?: LambdaDescriptor;
  readonly #runner: (args: readonly SchemeValue[], callCtx: CallCtx) => CallResult;

  constructor(opts: {
    name: string | symbol;
    arity: Arity;
    scope: unknown;
    origin?: ALambda;
    descriptor?: LambdaDescriptor;
    runner: (args: readonly SchemeValue[], callCtx: CallCtx) => CallResult;
  }) {
    // Identity minted at bake/define time; live work threads callCtx per-call.
    super();
    this.name = opts.name;
    this.arity = opts.arity;
    this.scope = opts.scope;
    this.origin = opts.origin ?? this;
    this.descriptor = opts.descriptor;
    this.#runner = opts.runner;
  }

  get siteId(): string | undefined {
    return this.descriptor?.siteId;
  }

  get formals(): readonly string[] {
    return this.descriptor?.formals ?? [];
  }

  get rest(): string | undefined {
    return this.descriptor?.rest;
  }

  ["arrival/toJS"](exit?: MembraneExit): unknown {
    // see preamble, toJS IS the membrane
    return hostProjectionOf(this, exit);
  }
  ["arrival/print"](): string {
    return `#<procedure:${displayName(this.__name__ ?? this.name)}>`;
  }
  withProvenance(): SchemeValue {
    return this;
  }

  override ["arrival/tagless-final/apply"](args: readonly SchemeValue[], callCtx: CallCtx): CallResult {
    return this.#runner(args, callCtx);
  }

  ["arrival/tagless-final/equals"](other: unknown): boolean {
    return other instanceof ALambda && this.origin === other.origin;
  }
}

_linkNativeHostProjection((self, exit) => hostProjectionOf(self, exit));
_linkRosettaHostProjection((self, exit) => hostProjectionOf(self, exit));

/** Bound DOOR VALUE (errors-as-doors). Resolves like any other binding — bare reference
 *  is legal, only APPLICATION throws. Carries the teaching PurityError. Sibling of
 *  ACallable's other concretes so it fires through the same apply term. */
export class DoorProcedure extends AValue {
  readonly kind = "procedure" as const;
  /** Door fires unconditionally regardless of arg count. `{min: 0, max: null}` names that
   *  honestly and keeps `ACallable.arity` total across every union member. */
  readonly arity: Arity = { min: 0, max: null };

  constructor(readonly door: DoorSymbolDef) {
    // Bound once at capability-assembly; never mints run-tagged output.
    super();
  }

  /** Mark this door as a syntax-form door (fires before evaluating operand subforms). */
  asSyntax(): this {
    (this.door as { syntax?: boolean }).syntax = true;
    return this;
  }

  ["arrival/toJS"](exit?: MembraneExit): unknown {
    // Faithful: host-callable that THROWS the same PurityError — crossing does not disarm.
    return hostProjectionOf(this, exit);
  }
  ["arrival/print"](): string {
    return `#<procedure:${this.door.name}>`;
  }
  withProvenance(): SchemeValue {
    return this;
  }
  ["arrival/tagless-final/equals"](other: unknown): boolean {
    return callableEquals(this, other);
  }
  override ["arrival/tagless-final/apply"](): never {
    const owner = this.door.cause?.owner;
    const message = owner
      ? `${this.door.name} @ ${owner} is not available.\n  Why: ${this.door.reason}`
      : `${this.door.name} is not available.\n  Why: ${this.door.reason}`;
    throw new PurityError(message, this.door.name, owner);
  }
}

/** Callable union — concrete classes, not abstract parent. DoorProcedure joins so
 *  is_callable_value stays sound. */
export type ACallable = ALambda | ANativeProcedure | ARosettaProcedure | DoorProcedure;

/**
 * Single invocation seam every callback site routes through — evaluator call-head,
 * R7RS `apply`, every HOF element callback. Dispatches `arrival/tagless-final/apply`
 * when the callee is a callable VALUE. Bare host functions are DOORED.
 *
 * `args` is `readonly SchemeValue[]`. `callCtx` has no default — every remaining
 * `makeCallCtx(runCtx)` is a literal, grep-able confession (real CallCtx with no
 * invocation), not a silent fallback.
 */
export function assertNotClojureAnonFnVector(fn: unknown): void {
  if (
    fn !== null &&
    typeof fn === "object" &&
    "kind" in fn &&
    (fn as { kind?: unknown }).kind === "vector" &&
    "evalElements" in fn &&
    (fn as { evalElements?: unknown }).evalElements === false
  ) {
    throw new NotCallableError("clojure-anon-fn", "vector");
  }
}

export function applyCallback(
  fn: ACallable | null | undefined,
  args: readonly SchemeValue[],
  callCtx: CallCtx,
): MaybePromise<SchemeValue> {
  assertNotClojureAnonFnVector(fn);
  TypeError.invariant(typeof fn?.[tf("apply")] === "function", () =>
    typeof fn === "function"
      ? "not applicable: bare host function (mint an ANativeProcedure / ARosettaProcedure / hostFnToCallable)"
      : `not applicable: ${fn === null ? "null" : typeof fn === "object" ? "a non-callable value" : typeof fn}`,
  );
  const result = fn[tf("apply")](args, withResolvedCallee(callCtx, fn)) as MaybePromise<SchemeValue>;
  if (fn instanceof ARosettaProcedure && fn.membrane === undefined) {
    const hook = _getRosettaExitHook();
    if (hook !== undefined) {
      hook(
        callCtx.runCtx,
        callCtx.invocation.currentInvocation,
        result as SchemeValue | Promise<SchemeValue>,
        callCtx.closureCall,
      );
    }
  }
  return result;
}
