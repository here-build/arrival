/**
 * Tree-walking Scheme evaluator, driven by a FLAT TRAMPOLINE: `run()` holds an
 * explicit stack of generators, so recursion in the evaluated program never grows
 * the host call stack. A tail-recursive Scheme loop runs in O(1) host stack and
 * ~100x fewer promise allocations than a recursive-generator or promise-chained
 * evaluator; JS interop and cancellation are preserved (see ABORT / BUDGET).
 *
 * Lineage: trampolined style (Ganz, Friedman & Wand, "Trampolined Style", ICFP
 * 1999); generator/CPS definitional interpreter (Reynolds, "Definitional
 * Interpreters for Higher-Order Programming Languages", 1972). Proper tail calls
 * per R7RS §3.5 (Clinger, "Proper Tail Recursion and Space Efficiency", PLDI
 * 1998); delay/force promises per R7RS §4.2.5.
 *
 * ── FLAT TRAMPOLINE ─────────────────────────────────────────────────────────
 * `evaluate`/`evaluatePair` and every special form are generators. They yield:
 *   { call: gen }   push `gen` as a sub-call (flat — no host-stack growth)
 *   { tailCall: … } replace the current slot (TCO — see BOUNCE PROTOCOL)
 *   promise         a JS-interop / rosetta return; the runner awaits it
 *   TICK            an event-loop / abort / budget checkpoint
 * A `{ call }` may carry `frame` (error trace), `onResolve`/`onReject` (tap +
 * provenance transforms fired on the sub-call's settle), and `tail` (marks the
 * slot pass-through, so a bubbling tail call collapses through it).
 *
 * ── TAIL PROPAGATION (R7RS §3.5) ────────────────────────────────────────────
 * `ctx.tail` is true when this expression's value is the enclosing lambda/let
 * body's value. Only the structurally-TERMINAL sub-expression inherits it:
 * begin's last expr, if's chosen arm, and/or's last expr, cond/case/when/unless
 * matched body, let-family body, do's result. Predicates, binding RHS, call head
 * and arguments, and every non-last begin/and/or expr STRIP it (`{ ...ctx, tail:
 * false }`). A special form threads `ctx.tail` to its terminal expr and marks that
 * `{ call }` `tail: true`; body comments name only where a form DEVIATES.
 *
 * ── BOUNCE PROTOCOL (TCO) ───────────────────────────────────────────────────
 * A Scheme lambda invoked in tail position must not spawn a fresh `run()` Promise
 * per call (that grows the host stack one await per recursion and overflows V8
 * from inside await machinery, before any TICK can rescue it). Instead: the
 * calling `evaluatePair` passes `canBounce = is_lambda(fn)` as the apply term's
 * third argument; a lambda runner with `canBounce` hands back a `Bounce` (its body
 * generator) instead of running it; the trampoline COLLAPSES the tail tower (the
 * yielding slot + all consecutive `tail: true` slots) and pushes the body onto the
 * first real consumer. HOF callbacks invoke through `applyCallback`, which always
 * passes `canBounce = false`, so map/filter/reduce stay off the protocol.
 *
 * Those callbacks (and `apply`, `try` clauses, macro expansion) DO re-enter a nested `run()`
 * synchronously, and a short-stepping nested trampoline never awaits — so a deep tower of them
 * would overflow the host stack long before any TICK. Nested trampolines therefore share the
 * call's `RunBound.nesting`: `NESTED_RUN_STACK_LIMIT` live frames on the host stack and the
 * newest BOUNCES through the microtask queue (every caller up to the root is parked on a pending
 * promise, so the host stack unwinds completely and depth is heap-bounded), and the TICK
 * cadence reads the call's shared `lastYield` clock, so budget/abort reach the deepest tower.
 *
 * ── CONTROL-FLOW PROVENANCE (spec §5.3) ─────────────────────────────────────
 * A branch result's lineage must carry only union(predicate, chosen arm) — never
 * an unchosen arm. Two channels enforce it: the tap reads `inv.children` (only
 * entered arms fired enter/exit — free); the value flowing into an env binding is
 * stamped by `controlFlowResolve`, attached as the arm's `onResolve` so it fires
 * whether the arm tail-collapsed or resumed a plain value. Attached ONLY when the
 * predicate carries provenance — otherwise a deep tail loop through if/cond/when
 * retains one composed closure per iteration, breaking O(1) space.
 *
 * ── HYGIENE / AUXILIARY KEYWORDS ────────────────────────────────────────────
 * `else` / `=>` / `catch` / `finally` are matched by `ASymbol.literal()`, never
 * `symbol_name()`: inside a user syntax-rules template these free identifiers are
 * hygiene-renamed to gensyms whose JS-Symbol description ("#:else") is not "else".
 * `.literal()` reads the ORIGINAL source name the renamer stamped, so auxiliary
 * keywords survive hygiene. Head dispatch resolves by the RAW key (`first.__name__`)
 * for the same reason (see the SPECIAL_FORMS dispatch in `evaluatePair`).
 *
 * ── ABORT / BUDGET ──────────────────────────────────────────────────────────
 * `ctx.signal` (external cancel) and `run`'s `budgetMs` (internal CPU bound) are
 * checked at the TICK cadence (every 1000 iters / 5ms), so they cost nothing on
 * the hot path yet bound `(let loop () (loop))` to one cadence unit. A promise
 * PARKED at the interop await can't tick — `raceAbort` makes that await
 * signal-aware. Budget overrun throws `ArrivalError(/budget/)`; abort throws
 * `signal.reason ?? DOMException("aborted","AbortError")`.
 *
 * ── RUN STATE ───────────────────────────────────────────────────────────────
 * `ctx.runCtx` (RunContext, minted by exec) carries run-CONSTANT state — strict
 * mode, channels, signal — threaded as data through every `{ ...ctx }` spread.
 * `ctx.resolver` is the sole binding/resolution + frame channel (there is no
 * `ctx.env`; the frame env is `resolver.env`). Evaluator apply copies that
 * resolver onto `CallCtx.resolver` so a native verb (`require`) reads it off
 * `this` — it does not ride a process-global holder.
 *
 * Purity omissions: `set!`, `delay`/`force`, `parameterize`, `define-macro` are NOT
 * special forms — removed from the table so env lookup reaches their educational door
 * in the r7rs packs (unhygienic macros are strictly host-only, never inside Scheme).
 *
 * Bracket-grammar superset (`(let [a 1] …)` etc.): see the labeled section at
 * `normalizeBindings` / `normalizeClause`; executable spec in
 * src/reader/__tests__/polyglot/macro-special-brackets.spec.ts.
 */
import invariant from "tiny-invariant";
import { AVoid, theVoid } from "../values/primitives/AVoid.js";
import { CONSTANT_CTX, type RunContext, type TrampolineNesting } from "../run/RunContext.js";
import { AValue, EMPTY_PROVENANCE, unionProvenance } from "../values/primitives/AValue.js";
import {
  AmbientRuntime,
  type AmbientValue,
  isAmbientRuntime,
  type LexicalScopeInternals,
} from "../env/AmbientRuntime.js";
import type { LexicalScopeWithInternals } from "./LexicalScope.js";
import { siteIdOf } from "../provenance/scope-id.js";
import { freeVars } from "../provenance/wireframe/free-vars.js";
import { unboundVariableError } from "../unbound-variable.js";
import {
  ArityMismatchError,
  ArrivalError,
  BudgetExceededError,
  type ErrorClass,
  EvalError,
  GuardEscapeSignal,
  isHostRuntimeBug,
  isUncatchable,
  NotCallableError,
  rawRaisedValues,
  R7RSError,
  RedefinitionError,
  LetrecUnassignedError,
  ResolvedNonValueError,
  SpecialFormShapeError,
  strictGate,
  type SourceLocation,
} from "../errors.js";
import { ANativeProcedure } from "../values/primitives/ANativeProcedure.js";
import { ARosettaProcedure } from "../values/primitives/ARosettaProcedure.js";
import { is_applyable, is_false, is_lambda, is_promise } from "../values/value-guards.js";
import { is_expandable, is_macro } from "./guards.js";
import { ALambda, DoorProcedure, wrapLambdaArgs, type CallResult } from "../values/primitives/ACallable.js";
import { makeCallCtx, type CallCtx } from "../run/CallCtx.js";
import type { InvocationLike } from "../membrane/rosetta.js";
import {
  currentDynamicCallSite,
  enterCallSite,
  enterDynamicCallSite,
  type Invocation,
  withExceptionHandlers,
} from "./dynamic-call-site.js";
// Retrospective-stream emission hook (off unless the run carries `emission`) —
// see provenance-hooks.ts for the port-site rationale.
import {
  markCrossingRaiseHandled,
  notePotentialRosettaExit,
  openClosureCall,
  openParallelBranches,
  type ClosureCallWindow,
} from "./provenance-hooks.js";
// Shared scheme-visible type-namer (same helper syntax-rules uses for doors) —
// not-callable doors name the ACTUAL type instead of typeof → "object".
import { type } from "../membrane/typecheck.js";
import { schemeFalse, schemeTrue } from "../values/primitives/ABool.js";
import { AKeywordSymbol, ASymbol } from "../values/primitives/ASymbol.js";
import { Resolver } from "./Resolver.js";
import { AVector } from "../values/primitives/AVector.js";
import { ABytevector } from "../values/primitives/ABytevector.js";
import { eqv } from "../values/structural-equal.js";
import { Macro } from "./Macro.js";
import { Syntax } from "./Syntax.js";
import { APair } from "../values/primitives/APair.js";
import { DATA } from "../well-known/symbols.js";
import { AListAlike, type SchemeBounceMarker, type SchemeValue } from "../values/types.js";
import { ANil, nil } from "../values/primitives/ANil.js";
import { AKernelKeyword } from "../values/AKernelKeyword.js";
import { AString } from "../values/primitives/AString.js";
// AJSObject here is ONLY the foreign borrowed-JS wrapper face (notCallableError's
// dict-shaped-borrow check). The `{…}` dict-literal NODE face is ADict's own algebra.
import { AJSObject } from "../membrane/AJSObject.js";
import { ADict, foldKeyName, isDictShaped, type DictKey } from "../values/primitives/ADict.js";
// Quasiquote re-instantiates READER literals — evaluator reaches into the reader for re-mint.
import { tf, TF_EXPAND } from "../values/tagless-final.js";

// ── Error Handling with Stack Traces ────────────────────────────────────────

export interface StackFrame {
  code: SchemeValue;
  env_name?: string;
  procedure?: string;
  location?: SourceLocation;
}

// ── Types ───────────────────────────────────────────────────────────────────

/**
 * Tap callback surface for tracing evaluation. Fires `enter` before evaluating
 * a parsed Pair (one carrying a __location__ marker), and `exit` when that
 * Pair's evaluation completes — sync or async, value or error.
 */
export interface EvalTap {
  /**
   * `tailPosition` is the evaluator's ground-truth: this Pair is in tail
   * position (R7RS §3.5). Read this flag — don't infer TCO from flattened
   * parent structure. Optional for taps that don't care.
   */
  enter(node: AListAlike, parent: Invocation | null, tailPosition?: boolean): Invocation;
  /**
   * Returning a value-shaped result substitutes the outgoing value. Provenance
   * is computed at exit time (depends on children's provenance +
   * symbolContributions, neither of which exists at enter). Without substitution
   * the evaluator continues with the un-stamped result and lineage breaks at
   * the next env binding. Tap-as-transformer lets a primitive-shaped binding
   * inherit its producer's provenance.
   */
  exit(
    invocation: Invocation,
    result: { value: SchemeValue } | { error: unknown },
  ): { value: SchemeValue } | { error: unknown } | void;
  /**
   * Fired when a SchemeSymbol is resolved, attributed to the currently-entered
   * Pair invocation (or null at top level). Symbol eval is the one path that
   * doesn't fire enter/exit — without this the resolved value never reaches the tap.
   */
  onSymbolResolved?(invocation: Invocation | null, symbol: ASymbol, value: SchemeValue): void;
}

/** Coordinates top-level single-assignment `define` visibility and shadow-splitting within one turn; cleared on `lambda`/named-`let` entry so inner scopes stay local. */
export interface TurnDefineTracker {
  readonly defined: Set<string | symbol>;
  hasPriorForm: boolean;
  currentResolver: Resolver;
  didBind: boolean;
}

export interface EvalContext {
  /**
   * Name-resolution + scope-construction facade — the SINGLE binding/resolution
   * channel: lexical {@link LexicalScope} chain plus {@link Capabilities} base,
   * with `resolver.env` the underlying lexical frame. No coexisting `env` field —
   * the frame env is reached ONLY as `resolver.env`. Optional because an external
   * caller could hand a bare EvalContext; the evaluator's own frame sites always set it.
   */
  resolver?: Resolver;
  tap?: EvalTap;
  /**
   * Optional filter — returning false skips tap firing (atoms and
   * macro-expansion-constructed Pairs are always skipped regardless).
   */
  nodeFilter?: (node: AListAlike) => boolean;
  /** Current dynamic-stack invocation; sub-evaluations receive this as parent. */
  currentInvocation?: Invocation;
  /**
   * Execution-budget signal. When aborted the trampoline throws
   * `signal.reason ?? DOMException("aborted", "AbortError")` at the next
   * iteration boundary (1000-iter / 5ms TICK cadence). Composes with Web APIs
   * at the rosetta boundary: `fetch(url, { signal: ctx.signal })`. Without this,
   * `(define (loop) (loop))` runs forever — the 5ms yield breathes the event
   * loop but does not bound CPU.
   */
  signal?: AbortSignal;
  /**
   * Tail-position flag (R7RS §3.5). True when this expression's value is the
   * enclosing lambda/let body's value. Structural rule: preamble TAIL
   * PROPAGATION. Read at evaluatePair to choose `{ call }` vs `{ tailCall }`.
   */
  tail?: boolean;
  /**
   * Per-run context (minted by exec(); see run/RunContext). Hermetic run-state
   * — strict mode, channels, signal — as DATA. REQUIRED: both mint sites always set
   * it, and every derived EvalContext is a `{ ...ctx }` spread. Required rather
   * than `ctx.runCtx ?? CONSTANT_CTX` because that default silently drops live
   * run-state on any path that forgets to thread ctx.
   */
  runCtx: RunContext;
  /**
   * The closure-call window this form evaluates inside (provenance emission only). Inherited by
   * every `{ ...ctx }` spread, so it is LEXICAL: a closure's calls nest under the window of the
   * instance that defined it. Set by a registered lambda's runner; absent when emission is off.
   */
  closureCall?: ClosureCallWindow;
  /** Consecutive compile-time macro expansion depth on the current form chain (reset per closure call). */
  macroDepth?: number;
  /** Present only at top level of a turn; cleared on closure/named-`let` entry so inner `define`s bind locally. */
  turnDefines?: TurnDefineTracker;
  /** Internal bake seam (`execInFrame` only): permits `define-bake`'s `%%arrival-define-tmp%%` reuse. */
  allowRedefine?: boolean;
  /** Fiber-local exception handler stack (immutable array threaded per fiber across awaits). */
  exceptionHandlers?: readonly unknown[];
  /** Structural pre-expanded `[SITE_ID]` of the special form currently dispatching into its handler. */
  formSiteId?: string;
  /** Lazy cancellation provider: factory (not concrete AbortSignal) so sibling branches inherit dynamically; preserved across closures, overwritten only on nested fan-out. */
  readonly branchSignal?: () => AbortSignal;
}

interface RunOptions {
  /**
   * Execution-budget signal; see EvalContext.signal. Threaded as a runner
   * option because the trampoline lives outside any single EvalContext. Per CALL:
   * entry points arm it on `runCtx.bound`; nested trampolines pass `runCtx.bound`.
   */
  signal?: AbortSignal;
  /**
   * Absolute wall-clock deadline on the `performance.now()` basis, computed ONCE per
   * call by the entry point (so every nested `run()` shares the call's single span);
   * throws BudgetExceededError at the SAME TICK cadence as the abort signal.
   * The "L0" host bound: AbortSignal lets an EXTERNAL controller cancel, but
   * sandbox/agent code needs an INTERNAL bound that fires even when nobody holds
   * a controller. Independent of, and composable with, signal.
   */
  deadline?: number;
  /** The budget in ms, for the error message only — `deadline` is the bound. */
  budgetMs?: number;
  /** Shared live state of this call's trampolines (`RunBound.nesting`). Absent ⇒ private. */
  nesting?: TrampolineNesting;
}

/** Host-stack guard for NESTED trampolines: once this many `run()` frames of one call sit on the
 *  host stack, the newest bounces through the microtask queue before its first step — every
 *  caller up to the root is parked on an await of a pending promise, so the host stack unwinds
 *  completely and depth becomes heap-bounded (like plain non-tail recursion). */
const NESTED_RUN_STACK_LIMIT = 16;

// Dynamic call-site holder (`RunContext.ambient.dynSite` via dynamic-call-site.ts):
// evaluatePair sets it just before invoking a callable; evalLambda / named-let read it when
// building the body ctx, so a lambda body runs with the DYNAMIC parent (the call site), not
// the LEXICAL one captured at creation. Without it, a native JS HOF iterating a user lambda
// severs the parent chain at the HOF boundary — DNF path reconstruction needs the call-site
// parent. `wrapLambdaArgs` lives in `values/primitives/ACallable.ts`.

interface DataMarked {
  [DATA]?: boolean;
}

export function is_data_marked(o: unknown): o is DataMarked {
  if (o === null || typeof o !== "object") return false;
  // Data mark is the DATA registry symbol (`arrival/data`), set by quote() —
  // check by symbol, not a string key. A hygiene-gensym'd `#:quote` resolves to the
  // quote Macro and takes this path; a string-key miss would re-evaluate quoted
  // data inside syntax-rules expansions.
  return (o as Record<symbol, unknown>)[DATA] === true;
}

export type EvalGenerator = Generator<unknown, SchemeValue, SchemeValue>;

/** Yield marker: "need to check time" vs "await this promise" */
const TICK = Symbol("tick");

interface Call {
  call: Generator<unknown, unknown, unknown>;
  frame?: StackFrame;
  /**
   * Fired when the sub-generator returns normally. Returning a value
   * substitutes the outgoing result as valueToSend; `undefined` means no
   * substitution. See EvalTap.exit for why tap-as-transformer is load-bearing
   * for provenance.
   */
  onResolve?: (value: unknown) => unknown | undefined;
  /**
   * Fired when the sub-generator (or its descendants) throws. Shape-symmetric
   * with onResolve; the rejection path does not use substitution — only the
   * resolved-value transformer closes the lineage gap.
   */
  onReject?: (error: unknown) => unknown | undefined;
  /**
   * Tail-position marker (R7RS §3.5). True when the YIELDING generator does
   * nothing but return this sub-call's result (pass-through). The trampoline
   * COLLAPSES the chain: pops all consecutive `tail: true` slots down to the
   * first slot that does real work (argument collector, predicate, binding
   * RHS). Popped slots' onResolve/onReject compose onto the replacement so
   * taps stay balanced and provenance transforms still fire.
   *
   * Required for O(1) space: a self-tail-calling lambda body sits under a
   * fixed-depth tower of pass-through slots. Without collapse, stack[] grows
   * O(depth) and OOMs at shallow depth.
   */
  tail?: boolean;
}

function is_call(o: unknown): o is Call {
  return o !== null && typeof o === "object" && "call" in o;
}

/**
 * Marker for tail calls — yielded by evaluatePair when a Scheme-to-Scheme call
 * lands in tail position (R7RS §3.5). The trampoline REPLACES the current slot
 * with the callee generator: a tail call returns IN PLACE OF the caller — this
 * keeps the stack budget flat across recursion.
 *
 * Data flow: the popped slot's onResolve/onReject move to the new slot so the
 * ORIGINAL consumer still sees the value/error. Without this transfer, the
 * tap-substitution chain breaks every tail-recursive step and provenance
 * stamping disappears for values in a tight loop.
 *
 * Frame stack: the popped slot's frame goes away; the new frame represents the
 * calling Pair so the stack trace still names who initiated the dispatch.
 * EvalTap.exit fires on the popped frame BEFORE the new one is pushed.
 */
interface TailCall {
  tailCall: {
    generator: Generator<unknown, unknown, unknown>;
    frame?: StackFrame;
  };
}

function is_tailCall(o: unknown): o is TailCall {
  return o !== null && typeof o === "object" && "tailCall" in o;
}

/**
 * Sentinel returned by a Scheme lambda's runner when `canBounce` was true —
 * the calling evaluatePair speaks the bounce protocol and routes the body
 * generator back into the active trampoline. Bypasses `run(evalBegin(body))`
 * which would mint a fresh Promise and grow the host stack one await per
 * recursive call. HOF callbacks use applyCallback with canBounce=false, so
 * they never see this token.
 */
interface Bounce extends SchemeBounceMarker {
  generator: Generator<unknown, unknown, unknown>;
}

/**
 * The observation a closure body runs under: the CALLING run's tap + filter
 * ({@link RunObservation}), never the ones its definition-time `ctx` captured — a fn born
 * under run 1's tap and called in run 2 logs into run 2's trace, not run 1's.
 *
 * The definition still GATES: a closure defined unobserved (the per-run prelude pass, an
 * untapped run) stays unobserved, so stdlib internals (`iota`'s loop, …) do not flood the
 * caller's trace with library-source scopes.
 */
function observationOf(
  defCtx: EvalContext,
  callRun: RunContext,
): { tap: EvalTap | undefined; nodeFilter: EvalContext["nodeFilter"] } {
  return defCtx.tap === undefined
    ? { tap: undefined, nodeFilter: undefined }
    : { tap: callRun.observation.tap, nodeFilter: callRun.observation.nodeFilter };
}

/**
 * Give a procedural macro's span-less expansion the USE site's span, so the tap sees every
 * call it builds. Descends the fresh code positions only: a span-bearing pair is the user's
 * own (reader-made) subtree and is returned as is; a `quote`/`quasiquote` form is literal
 * data and is stamped at its head without entering it. Pairs are immutable, so a stamp mints
 * fresh cells; a cyclic spine is left untouched rather than walked.
 */
export function stampUseSiteSpan(node: SchemeValue, loc: SourceLocation): SchemeValue {
  if (node instanceof AVector && node.evalElements) {
    let changed = node.location === undefined;
    const next = node.__vector__.map((el) => {
      const s = stampUseSiteSpan(el, loc);
      if (s !== el) changed = true;
      return s;
    });
    if (!changed) return node;
    const vec = new AVector(next, node.provenance, node.location ?? loc);
    vec.evalElements = true;
    if (node.lowerCtor !== undefined) vec.lowerCtor = node.lowerCtor;
    return vec;
  }
  if (ADict.isDictLiteral(node)) {
    let changed = node.location === undefined;
    const next = node.literalForms.map((el) => {
      const s = stampUseSiteSpan(el, loc);
      if (s !== el) changed = true;
      return s;
    });
    if (!changed) return node;
    const d = ADict.fromLiteralForms(next, node.location ?? loc);
    if (node.lowerCtor !== undefined) d.lowerCtor = node.lowerCtor;
    return d;
  }
  if (!(node instanceof APair) || node.location !== undefined) return node;
  const head = node.car;
  if (
    head instanceof ASymbol &&
    !(head instanceof AKeywordSymbol) &&
    (head.literal() === "quote" || head.literal() === "quasiquote")
  ) {
    return node.withLocation(loc);
  }
  const cars: SchemeValue[] = [];
  const seen = new Set<APair<SchemeValue, SchemeValue>>();
  let cursor: SchemeValue = node;
  while (cursor instanceof APair && (cursor === node || cursor.location === undefined)) {
    if (seen.has(cursor)) return node;
    seen.add(cursor);
    cars.push(stampUseSiteSpan(cursor.car, loc));
    cursor = cursor.cdr;
  }
  let rebuilt = cursor;
  for (let i = cars.length - 1; i >= 1; i--) rebuilt = new APair(cars[i], rebuilt);
  return new APair(cars[0], rebuilt, node.provenance, loc);
}

/** The R7RS `apply` primitive — the one native that may RETURN a bounce token (its callee's
 *  body generator) when the evaluator grants `canBounce`. Matched by class + declared name:
 *  a same-named rebind merely receives the permission and never reads it. */
function isApplyPrimitive(fn: unknown): boolean {
  return fn instanceof ANativeProcedure && fn.name === "apply";
}

function is_bounce(o: unknown): o is Bounce {
  return o !== null && typeof o === "object" && (o as { __bounce?: unknown }).__bounce === true;
}

function makeBounce(generator: Generator<unknown, unknown, unknown>): Bounce {
  return { __bounce: true, generator };
}

/**
 * letrec's first-pass slot value: every binding exists (so mutually recursive lambdas
 * resolve each other) but is UNASSIGNED until its initializer runs. A module-local frozen
 * constant, identity-compared at symbol resolution — reading it is R7RS §4.2.2's error,
 * doored as {@link LetrecUnassignedError}. A distinct instance, never `theVoid`, so a real
 * void-returning initializer is not mistaken for "unassigned".
 */
const LETREC_UNASSIGNED: SchemeValue = Object.freeze(new AVoid());

/**
 * Narrow a resolved environment binding to what the evaluator can carry: a
 * value, or a Macro/Syntax expander.
 *
 * Resolver.resolve/lookup return AmbientValue | undefined. Three members can
 * never be carried and throw: unbound (`undefined`), AmbientRuntime (a scope is
 * neither value nor operator), and RegExp (internal-only — never a binding).
 * What remains is SchemeValue OR Macro/Syntax.
 *
 * Macro/Syntax is admitted on BOTH the operator path (call head, split by
 * is_macro) and the value path (define-syntax installs by returning a resolved
 * Syntax from a let-body). Callers split value vs expander with is_macro where
 * they care.
 */
function resolvedBindingOrThrow(binding: AmbientValue | undefined, sym: ASymbol): SchemeValue | Macro | Syntax {
  if (binding === LETREC_UNASSIGNED) throw new LetrecUnassignedError(symbol_name(sym));
  if (binding === undefined) {
    // Unreachable via ordinary Resolver.resolve (throws unboundVariableError
    // itself) — defensive throw for any other caller of this narrowing fn.
    throw unboundVariableError(symbol_name(sym));
  }
  if (isAmbientRuntime(binding)) {
    throw new ResolvedNonValueError(symbol_name(sym), "environment");
  }
  if (binding instanceof RegExp) {
    throw new ResolvedNonValueError(symbol_name(sym), "regexp");
  }
  return binding;
}

/**
 * Seal an evaluate result back to SchemeValue at a boundary where Macro/Syntax
 * cannot legitimately appear. evaluate admits a bare expander only as the
 * internal define-syntax mechanism (consumed through the trampoline yield and
 * immediately bound). A top-level / run(evaluate(...)) result is never a bare
 * expander — throw rather than leak a non-value.
 */
export function expectValue(result: SchemeValue | Macro | Syntax): SchemeValue {
  if (is_macro(result)) {
    throw new Error("evaluate produced a macro/syntax where a value was required");
  }
  return result;
}

// ── Symbol name extraction ──────────────────────────────────────────────────

function symbol_name(sym: ASymbol): string {
  const name = sym.__name__;
  return typeof name === "symbol" ? name.description || "" : name;
}

// Name-resolution is the Resolver's job (Resolver.ts owns the throwing,
// synth-aware env_get + c[ad]+r unfold). Every evaluator lookup goes through
// ctxResolver(ctx).resolve/.lookup.

/**
 * The ctx's resolver — sole name-resolution + frame-construction channel
 * (no coexisting EvalContext.env; the resolver IS the env, as resolver.env).
 * Present at every evaluation boundary; the invariant catches a malformed bare
 * EvalContext LOUD rather than NPEing later.
 */
function ctxResolver(ctx: EvalContext): Resolver {
  invariant(ctx.resolver, "EvalContext.resolver is required (set by exec / every frame site)");
  return ctx.resolver;
}

/**
 * Race a host promise (JS-interop / rosetta return the trampoline awaits) against
 * an AbortSignal, so a PARKED await becomes abort-aware.
 *
 * WHY on top of the TICK-boundary abort check: that check only fires while the
 * trampoline is STEPPING. While parked on a raw await — a stuck upstream — nothing
 * ticks, so signal.aborted is never read. This observes the signal at the ONE
 * choke point every host promise funnels through.
 *
 * Does NOT cancel the underlying host operation — only returns control to the
 * trampoline. Cancelling the upstream must be wired at the operation itself
 * (`fetch(url, { signal })`, MCP SDK callTool with signal). An operation that
 * accepts no signal is merely abandoned — its eventual settlement is swallowed
 * so it never surfaces as an unhandled rejection.
 */
export function raceAbort<T>(value: PromiseLike<T>, signal: AbortSignal): Promise<T> {
  // Already aborted: addEventListener would never fire — reject now, swallow later settlement.
  if (signal.aborted) {
    void Promise.resolve(value).catch(() => {});
    return Promise.reject(signal.reason ?? new DOMException("aborted", "AbortError"));
  }
  return new Promise<T>((resolve, reject) => {
    const onAbort = (): void => reject(signal.reason ?? new DOMException("aborted", "AbortError"));
    signal.addEventListener("abort", onAbort, { once: true });
    // Two-handler .then settles the race AND keeps a rejection handler for the
    // abort-loser path, so an abandoned host promise that later rejects is swallowed.
    Promise.resolve(value).then(
      (v) => {
        signal.removeEventListener("abort", onAbort);
        resolve(v);
      },
      (error) => {
        signal.removeEventListener("abort", onAbort);
        reject(error);
      },
    );
  });
}

/** Generic wrap failAndWrap mints for any throw that wasn't already an
 *  ArrivalError — raw non-Error raised value, foreign host Error, or
 *  tiny-invariant throw. error-category forwards from cause when self-classifying
 *  (R7RSError ⇒ "user-error"), else "other". */
class ForeignThrowError extends ArrivalError {
  // Covered by the nominal instanceof ArrivalError family rule — no per-class stamp.
  public readonly name = "ForeignThrowError";
  readonly "arrival/error-category": ErrorClass;

  constructor(message: string, schemeStack: StackFrame[] = [], cause?: Error) {
    super(message, schemeStack, cause);
    this["arrival/error-category"] = cause instanceof R7RSError ? "user-error" : "other";
  }
}

// ── Flat Trampoline Runner ──────────────────────────────────────────────────

/**
 * Drive a generator-based evaluator to completion on the FLAT TRAMPOLINE
 * (preamble): explicit generator stack (no host-stack growth), await yielded
 * promises, yield to the event loop every ~5ms, track frames, honor AbortSignal
 * / budget at TICK boundaries.
 */
/**
 * Promises of NESTED trampolines (`try` clauses, HOF-callback / macro `run()`s) yielded to an outer
 * trampoline. They carry the call's bound themselves and reject promptly on abort, so the outer
 * AWAITS them instead of racing: racing would settle the outer early and orphan the inner
 * trampoline, whose catch/finally would then keep running after the call disarmed its bound.
 */
const COOPERATIVE_PROMISES = new WeakSet<object>();
function cooperative<T>(promise: Promise<T>): Promise<T> {
  COOPERATIVE_PROMISES.add(promise);
  return promise;
}

/** Grace (ms) a `finally` body gets once the call's signal has aborted: cleanup still runs, but
 *  can neither run unbounded nor outlive the call's own deadline. */
const FINALLY_GRACE_MS = 250;

interface TrampolineState {
  readonly stack: Generator<unknown, unknown, unknown>[];
  readonly frameStack: (StackFrame | undefined)[];
  readonly callStack: (Call | undefined)[];
  readonly nesting: TrampolineNesting;
  readonly deadline: number | undefined;
  readonly budgetMs: number | undefined;
  signal: AbortSignal | undefined;
  iterations: number;
  valueToSend: unknown;
}

type SyncOutcome =
  | { readonly kind: "done"; readonly value: unknown }
  | { readonly kind: "promise"; readonly promise: PromiseLike<unknown> }
  | { readonly kind: "tick-yield" };

type SyncMaybeResult<T> =
  | { readonly sync: true; readonly value: T }
  | { readonly sync: false; readonly promise: Promise<T> };

function drainOnRejectState(state: TrampolineState, error: unknown): void {
  while (state.callStack.length > 0) {
    const c = state.callStack.pop();
    state.stack.pop();
    state.frameStack.pop();
    try {
      c?.onReject?.(error);
    } catch {
      // Swallow tap exceptions — must not mask the real error.
    }
  }
}

function failAndWrapState(state: TrampolineState, error: unknown): never {
  if (error instanceof GuardEscapeSignal) {
    drainOnRejectState(state, error);
    throw error;
  }
  const frames = state.frameStack.filter((f): f is StackFrame => f !== undefined);
  drainOnRejectState(state, error);
  if (error instanceof ArrivalError) {
    mergeSchemeFrames(error, frames);
    throw error;
  }
  if (!(error instanceof Error)) {
    const wrapped = new ForeignThrowError(String(error), frames, undefined);
    rawRaisedValues.set(wrapped, error as SchemeValue);
    throw wrapped;
  }
  const message = isHostRuntimeBug(error)
    ? `internal error in \`${frames.at(-1)?.procedure ?? "?"}\`: ${error.message}`
    : error.message;
  throw new ForeignThrowError(message, frames, error);
}

function finishCallSlot(state: TrampolineState, rawValue: unknown): void {
  const finishedCall = state.callStack.at(-1);
  let finalValue = rawValue;
  if (finishedCall?.onResolve) {
    try {
      const subst = finishedCall.onResolve(rawValue);
      if (subst !== undefined) finalValue = subst;
    } catch {
      // Tap exceptions must not break evaluation.
    }
  }
  state.stack.pop();
  state.frameStack.pop();
  state.callStack.pop();
  state.valueToSend = finalValue;
}

function collapseTailCall(
  state: TrampolineState,
  target: { generator: Generator<unknown, unknown, unknown>; frame?: StackFrame },
): void {
  const resolvers: Array<(value: unknown) => unknown | undefined> = [];
  const rejecters: Array<(error: unknown) => unknown | undefined> = [];
  {
    const c = state.callStack.pop();
    state.stack.pop();
    state.frameStack.pop();
    if (c?.onResolve) resolvers.push(c.onResolve);
    if (c?.onReject) rejecters.push(c.onReject);
  }
  while (state.callStack.length > 0 && state.callStack.at(-1)?.tail === true) {
    const c = state.callStack.pop();
    state.stack.pop();
    state.frameStack.pop();
    if (c?.onResolve) resolvers.push(c.onResolve);
    if (c?.onReject) rejecters.push(c.onReject);
  }
  const composedResolve =
    resolvers.length === 0
      ? undefined
      : (v: unknown): unknown | undefined => {
          let acc = v;
          for (const r of resolvers) {
            const subst = r(acc);
            if (subst !== undefined) acc = subst;
          }
          return acc === v ? undefined : acc;
        };
  const composedReject =
    rejecters.length === 0
      ? undefined
      : (e: unknown): unknown | undefined => {
          for (const r of rejecters) r(e);
          return undefined;
        };
  const replacement: Call = {
    call: target.generator,
    frame: target.frame,
    onResolve: composedResolve,
    onReject: composedReject,
    tail: true,
  };
  state.stack.push(replacement.call);
  state.frameStack.push(replacement.frame);
  state.callStack.push(replacement);
}

function stepSyncUntilYield(state: TrampolineState): SyncOutcome {
  while (state.stack.length > 0) {
    const current = state.stack.at(-1)!;
    let result: IteratorResult<unknown, unknown>;
    try {
      result = current.next(state.valueToSend);
    } catch (error) {
      failAndWrapState(state, error);
      return undefined as never;
    }

    state.valueToSend = undefined;

    if (result.done) {
      finishCallSlot(state, result.value);
      continue;
    }

    const value = result.value;

    if (is_call(value)) {
      state.stack.push(value.call);
      state.frameStack.push(value.frame);
      state.callStack.push(value);
      continue;
    }

    if (is_tailCall(value)) {
      collapseTailCall(state, value.tailCall);
      continue;
    }

    if (is_promise(value)) {
      return { kind: "promise", promise: value };
    }

    if (value === TICK) {
      state.iterations += 1;
      if (state.iterations > 1000 || performance.now() - state.nesting.lastYield > 5) {
        try {
          if (state.signal?.aborted) {
            throw state.signal.reason ?? new DOMException("aborted", "AbortError");
          }
          const now = performance.now();
          if (state.deadline !== undefined && now > state.deadline) {
            throw new BudgetExceededError(
              `execution budget exceeded (${state.budgetMs}ms)`,
              state.frameStack.filter((f): f is StackFrame => f !== undefined),
            );
          }
          return { kind: "tick-yield" };
        } catch (error) {
          failAndWrapState(state, error);
          return undefined as never;
        }
      }
      continue;
    }

    state.valueToSend = value;
  }

  return { kind: "done", value: state.valueToSend };
}

type AsyncSuspension = Exclude<SyncOutcome, { kind: "done" }> | { readonly kind: "stack-yield" };

async function awaitSuspension(state: TrampolineState, suspension: AsyncSuspension): Promise<void> {
  if (suspension.kind === "stack-yield") {
    await Promise.resolve();
    return;
  }
  if (suspension.kind === "tick-yield") {
    state.nesting.lastYield = performance.now();
    state.iterations = 0;
    await new Promise((resolve) => {
      setTimeout(resolve, 0);
    });
    return;
  }
  state.valueToSend =
    state.signal === undefined || COOPERATIVE_PROMISES.has(suspension.promise as object)
      ? await suspension.promise
      : await raceAbort(suspension.promise, state.signal);
  state.nesting.lastYield = performance.now();
  state.iterations = 0;
}

async function resumeTrampoline<T>(state: TrampolineState, initial: AsyncSuspension): Promise<T> {
  let suspension: AsyncSuspension = initial;
  for (;;) {
    try {
      await awaitSuspension(state, suspension);
    } catch (error) {
      state.nesting.depth++;
      try {
        failAndWrapState(state, error);
      } finally {
        state.nesting.depth--;
      }
    }
    state.nesting.depth++;
    let next: SyncOutcome;
    try {
      next = stepSyncUntilYield(state);
    } finally {
      state.nesting.depth--;
    }
    if (next.kind === "done") return next.value as T;
    suspension = next;
  }
}

function runMaybeSync<T>(
  generator: Generator<unknown, T, unknown>,
  options: RunOptions = {},
  getAsyncSignal?: () => AbortSignal,
): SyncMaybeResult<T> {
  const { signal, deadline, budgetMs } = options;

  if (signal?.aborted) {
    throw signal.reason ?? new DOMException("aborted", "AbortError");
  }
  if (deadline !== undefined && performance.now() >= deadline) {
    throw new BudgetExceededError(`execution budget exceeded (${budgetMs}ms)`, []);
  }

  const nesting = options.nesting ?? { depth: 0, lastYield: 0 };
  if (nesting.depth === 0) nesting.lastYield = performance.now();

  const state: TrampolineState = {
    stack: [generator],
    frameStack: [undefined],
    callStack: [undefined],
    nesting,
    deadline,
    budgetMs,
    signal,
    iterations: 0,
    valueToSend: undefined,
  };

  nesting.depth++;
  let outcome: SyncOutcome;
  try {
    if (nesting.depth > NESTED_RUN_STACK_LIMIT) {
      if (getAsyncSignal !== undefined) state.signal = getAsyncSignal();
      nesting.depth--;
      return { sync: false, promise: cooperative(resumeTrampoline<T>(state, { kind: "stack-yield" })) };
    }
    outcome = stepSyncUntilYield(state);
  } catch (error) {
    nesting.depth--;
    throw error;
  }
  if (outcome.kind === "done") {
    nesting.depth--;
    return { sync: true, value: outcome.value as T };
  }
  if (getAsyncSignal !== undefined) {
    state.signal = getAsyncSignal();
    if (state.signal.aborted) {
      try {
        failAndWrapState(state, state.signal.reason ?? new DOMException("aborted", "AbortError"));
      } catch (error) {
        nesting.depth--;
        throw error;
      }
    }
  }
  nesting.depth--;
  return { sync: false, promise: cooperative(resumeTrampoline<T>(state, outcome)) };
}

async function run<T>(generator: Generator<unknown, T, unknown>, options: RunOptions = {}): Promise<T> {
  const outcome = runMaybeSync(generator, options);
  return outcome.sync ? outcome.value : outcome.promise;
}

/**
 * Attach trampoline frames onto an ArrivalError that is being rethrown without a
 * wrapper. Sync throws (e.g. UnboundVariableError on a call head) often already
 * carry the innermost form frame from the throw site; parent frames from the
 * trampoline are prepended. Never clobbers a stack the thrower already filled.
 */
function mergeSchemeFrames(error: ArrivalError, frames: StackFrame[]): void {
  if (frames.length === 0) return;
  if (error.schemeStack.length === 0) {
    error.schemeStack.push(...frames);
    return;
  }
  const seen = new Set(error.schemeStack.map((f) => f.code));
  const parents = frames.filter((f) => !seen.has(f.code));
  if (parents.length > 0) error.schemeStack.unshift(...parents);
}

export default run;

// No sync runner (rejected alternative): the env carries promise-returning
// callables (rosettas, infer, host fetch), so a sync trampoline could honor
// only pure scheme — the first yielded promise would throw. The abort budget
// rides the event-loop yield cadence, so a sync path couldn't cancel at the
// same granularity. One async path beats a half-working escape hatch.

// ── Special Form Handlers ───────────────────────────────────────────────────

/**
 * Stamp the chosen arm's AValue result with `union(predicate, armResult)`.
 *
 * Per control-flow restriction (preamble §CONTROL-FLOW PROVENANCE): branching
 * forms must not pollute the result's lineage with unchosen arms. Without this,
 * binding `(if (= count 3) low high)` would pin BOTH low and high as ancestors —
 * including the path the predicate proved unreachable. DNF path reconstruction
 * would surface phantom contributors.
 *
 * Tap-level provenance already excludes unchosen arms (only entered children
 * fire enter/exit). THIS function is the SECOND channel — the value flowing into
 * env bindings. onSymbolResolved reads value.provenance directly, so the value
 * itself must carry union(pred, arm) before the binding fires.
 */
function restrictControlFlowProvenance(predicate: SchemeValue, armResult: SchemeValue): SchemeValue {
  if (!(armResult instanceof AValue)) return armResult;
  if (!(predicate instanceof AValue) || predicate.provenance.size === 0) return armResult;
  const prov = unionProvenance([predicate, armResult]);
  // Same reference when only one distinct set contributed — no allocation.
  return prov === armResult.provenance ? armResult : armResult.withProvenance(prov);
}

/**
 * onResolve hook for control-flow provenance restriction — ONLY when the
 * predicate carries provenance. Otherwise return undefined so the branch's
 * tail `{ call }` carries no hook.
 *
 * TCO invariant: branch arms are tail:true and may collapse. Collapsed slots'
 * onResolve hooks are RETAINED as composed closures. Unconditional attachment
 * would accumulate one closure per iteration of a deep if/cond/when tail loop —
 * O(n) memory, defeating constant-space. No-provenance case keeps O(1);
 * provenance-bearing predicates (rare in a tight loop) pay O(n) — accepted as
 * reduced tail-loop fidelity.
 */
function controlFlowResolve(predicate: SchemeValue): ((value: unknown) => unknown | undefined) | undefined {
  if (!(predicate instanceof AValue) || predicate.provenance.size === 0) return undefined;
  return (value: unknown): unknown | undefined => {
    const stamped = restrictControlFlowProvenance(predicate, value as SchemeValue);
    return stamped === value ? undefined : stamped;
  };
}

/** `(if test then else?)` — chosen arm inherits tail; predicate strips it (see
 *  preamble TAIL PROPAGATION + CONTROL-FLOW PROVENANCE). */
function* evalIf(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "if", "missing test expression");

  const testExpr = rest.car;
  const restAfterTest = rest.cdr;

  SpecialFormShapeError.invariant(restAfterTest instanceof APair, "if", "missing then expression");

  const thenExpr = restAfterTest.car;
  const elseRest = restAfterTest.cdr;
  const elseExpr = elseRest instanceof APair ? elseRest.car : undefined;

  const nonTailCtx: EvalContext = ctx.tail ? { ...ctx, tail: false } : ctx;

  let testResult = yield { call: evaluate(testExpr, nonTailCtx) };
  if (is_promise(testResult)) {
    testResult = yield testResult;
  }

  const onResolve = controlFlowResolve(testResult);
  const inTail = ctx.tail === true;
  if (is_false(testResult)) {
    if (elseExpr !== undefined) {
      return yield { call: evaluate(elseExpr, ctx), tail: inTail, onResolve };
    }
    return theVoid;
  } else {
    return yield { call: evaluate(thenExpr, ctx), tail: inTail, onResolve };
  }
}

/**
 * `(begin expr*)` — last expr inherits tail, earlier ones strip it (preamble TAIL
 * PROPAGATION). THE load-bearing primitive: evalLambda wraps every lambda body in
 * begin, so this routing is what makes `(define (loop n) (loop (- n 1)))`
 * tail-recursive. Earlier exprs MUST strip tail — a `tail:true` on a non-last expr
 * would let a Scheme lambda tail-replace this slot mid-body, breaking sequential
 * semantics (not merely a discarded value).
 */
function* evalBegin(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  let result: SchemeValue = theVoid;
  let node = rest;

  const td = ctx.turnDefines;
  const isTurnRoot = td !== undefined && ctx.resolver === td.currentResolver;

  while (node instanceof APair) {
    const isLast = node.cdr instanceof ANil || !(node.cdr instanceof APair);
    const inTail = isLast && ctx.tail === true;
    const activeCtx =
      isTurnRoot && td.currentResolver !== ctx.resolver ? { ...ctx, resolver: td.currentResolver } : ctx;
    const exprCtx = isLast ? activeCtx : activeCtx.tail ? { ...activeCtx, tail: false } : activeCtx;
    result = yield { call: evaluate(node.car, exprCtx), tail: inTail };
    if (is_promise(result)) {
      result = yield result;
    }
    if (isTurnRoot) {
      td.hasPriorForm = true;
    }
    node = node.cdr;
  }

  return result;
}

// eslint-disable-next-line require-yield, sonarjs/generator-without-yield -- trampoline protocol: special-form handlers are generators; quote returns the datum with no sub-evaluation
function* evalQuote(rest: SchemeValue, _ctx: EvalContext): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "quote", "missing argument");
  return rest.car;
}

function* evalQuasiquote(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "quasiquote", "missing argument");
  // Strip tail: unquoted sub-expressions are operands to implicit list
  // construction, so an inner `(unquote (lambda-call))` must not tail-replace this
  // slot before the surrounding structure builds.
  return yield { call: processQuasiquote(rest.car, ctx.tail ? { ...ctx, tail: false } : ctx, 1) };
}

function isUnshadowedQuasiSym(
  sym: unknown,
  kw: "quasiquote" | "unquote" | "unquote-splicing",
  ctx: EvalContext,
): boolean {
  if (!(sym instanceof ASymbol) || sym instanceof AKeywordSymbol || sym.literal() !== kw) return false;
  const resolved = ctxResolver(ctx).lookup(sym.__name__, ctx.runCtx);
  if (kw === "quasiquote") {
    return resolved === undefined || (resolved instanceof AKernelKeyword && resolved.name === "quasiquote");
  }
  return resolved === undefined;
}

/**
 * `level` tracks quasiquote nesting (R7RS §4.2.8): unquote fires only at level 1,
 * nested `` ` ``/`,` raise/lower it so inner unquotes stay quoted until their depth.
 */
function* processQuasiquote(expr: SchemeValue, ctx: EvalContext, level: number): EvalGenerator {
  if (ADict.isDictLiteral(expr)) {
    const processed: SchemeValue[] = [];
    for (const form of expr.literalForms) {
      let p = yield { call: processQuasiquote(form, ctx, level) };
      if (is_promise(p)) {
        p = yield p;
      }
      processed.push(p);
    }
    if (level > 1) {
      return ADict.fromLiteralForms(processed, expr.location);
    }
    const seen = new Set<string>();
    const pairs: [DictKey, SchemeValue][] = [];
    const flatForms: SchemeValue[] = [];
    for (let i = 0; i + 1 < processed.length; i += 2) {
      const keyForm = processed[i];
      const name = foldSubstitutedDictKey(keyForm);
      if (seen.has(name)) {
        throw new EvalError(
          `duplicate dict literal key :${name} after quasiquote substitution — each key may appear once`,
          {
            code: "E-DICT-DUP-KEY",
          },
        );
      }
      seen.add(name);
      const key: DictKey = keyForm instanceof ASymbol || keyForm instanceof AString ? keyForm : new AString(name);
      pairs.push([key, processed[i + 1]]);
      // Canonicalize bare symbol dict keys to AString in flatForms so re-reading cannot re-quote or re-resolve them as identifiers.
      const literalKey =
        key instanceof AKeywordSymbol || key instanceof AString ? key : new AString(name, key.provenance);
      flatForms.push(literalKey, processed[i + 1]);
    }
    return new ADict(pairs, expr.provenance, expr.location, flatForms);
  }

  if (expr instanceof AVector || Array.isArray(expr)) {
    const items = expr instanceof AVector ? expr.__vector__ : expr;
    const out: SchemeValue[] = [];
    for (const item of items) {
      if (level === 1 && item instanceof APair && isUnshadowedQuasiSym(item.car, "unquote-splicing", ctx)) {
        SpecialFormShapeError.invariant(item.cdr instanceof APair, "unquote-splicing", "missing argument");
        let spliced = yield { call: evaluate(item.cdr.car, ctx) };
        if (is_promise(spliced)) {
          spliced = yield spliced;
        }
        if (spliced instanceof APair) {
          let n: SchemeValue = spliced;
          while (n instanceof APair) {
            out.push(n.car);
            n = n.cdr;
          }
          SpecialFormShapeError.invariant(n instanceof ANil, "unquote-splicing", "expected proper list");
        } else {
          SpecialFormShapeError.invariant(spliced instanceof ANil, "unquote-splicing", "expected list");
        }
        continue;
      }
      let elem = yield { call: processQuasiquote(item, ctx, level) };
      if (is_promise(elem)) {
        elem = yield elem;
      }
      out.push(elem);
    }
    const vec = new AVector(out);
    vec.evalElements = expr instanceof AVector && expr.evalElements;
    return vec;
  }

  if (!(expr instanceof APair)) {
    return expr;
  }

  const first = expr.car;

  if (isUnshadowedQuasiSym(first, "unquote", ctx)) {
    if (level === 1) {
      SpecialFormShapeError.invariant(expr.cdr instanceof APair, "unquote", "missing argument");
      return yield { call: evaluate(expr.cdr.car, ctx) };
    } else {
      // Nested quasiquote: decrease level and keep the unquote wrapper (stays
      // quoted data until its own depth is reached).
      SpecialFormShapeError.invariant(expr.cdr instanceof APair, "unquote", "missing argument");
      let processed = yield { call: processQuasiquote(expr.cdr.car, ctx, level - 1) };
      if (is_promise(processed)) {
        processed = yield processed;
      }
      return new APair(new ASymbol("unquote"), new APair(processed, nil));
    }
  }

  if (isUnshadowedQuasiSym(first, "unquote-splicing", ctx)) {
    // Splicing needs list context — a bare top-level `,@x` (level 1) is invalid.
    SpecialFormShapeError.invariant(level > 1, "unquote-splicing", "invalid context");
    SpecialFormShapeError.invariant(expr.cdr instanceof APair, "unquote-splicing", "missing argument");
    let processed = yield { call: processQuasiquote(expr.cdr.car, ctx, level - 1) };
    if (is_promise(processed)) {
      processed = yield processed;
    }
    return new APair(new ASymbol("unquote-splicing"), new APair(processed, nil));
  }

  if (isUnshadowedQuasiSym(first, "quasiquote", ctx)) {
    SpecialFormShapeError.invariant(expr.cdr instanceof APair, "quasiquote", "missing argument");
    let processed = yield { call: processQuasiquote(expr.cdr.car, ctx, level + 1) };
    if (is_promise(processed)) {
      processed = yield processed;
    }
    return new APair(new ASymbol("quasiquote"), new APair(processed, nil));
  }

  const results: SchemeValue[] = [];
  let node: SchemeValue = expr;
  let tail: SchemeValue = nil;

  while (node instanceof APair) {
    const item = node.car;

    if (
      level === 1 &&
      isUnshadowedQuasiSym(node.car, "unquote", ctx) &&
      node.cdr instanceof APair &&
      node.cdr.cdr instanceof ANil
    ) {
      tail = yield { call: evaluate(node.cdr.car, ctx) };
      if (is_promise(tail)) {
        tail = yield tail;
      }
      node = nil;
      break;
    }

    if (level === 1 && item instanceof APair && isUnshadowedQuasiSym(item.car, "unquote-splicing", ctx)) {
      SpecialFormShapeError.invariant(item.cdr instanceof APair, "unquote-splicing", "missing argument");
      let spliced = yield { call: evaluate(item.cdr.car, ctx) };
      if (is_promise(spliced)) {
        spliced = yield spliced;
      }
      if (spliced instanceof APair) {
        let splicedNode: SchemeValue = spliced;
        while (splicedNode instanceof APair) {
          results.push(splicedNode.car);
          splicedNode = splicedNode.cdr;
        }
        SpecialFormShapeError.invariant(splicedNode instanceof ANil, "unquote-splicing", "expected proper list");
      } else {
        SpecialFormShapeError.invariant(spliced instanceof ANil, "unquote-splicing", "expected list");
      }
      node = node.cdr;
      continue;
    }

    let processed = yield { call: processQuasiquote(item, ctx, level) };
    if (is_promise(processed)) {
      processed = yield processed;
    }
    results.push(processed);
    node = node.cdr;
  }

  if (!(node instanceof ANil)) {
    tail = yield { call: processQuasiquote(node, ctx, level) };
    if (is_promise(tail)) {
      tail = yield tail;
    }
  }

  let result: SchemeValue = tail;
  for (let i = results.length; i--; ) {
    result = new APair(results[i], result);
  }
  return result;
}

/** `(define name value)` or `(define (name . args) body)` — the procedure shorthand desugars to a lambda. */
function* evalDefine(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "define", "missing name");

  const first = rest.car;
  const valueRest = rest.cdr;

  if (first instanceof APair) {
    const name = first.car;
    const args = first.cdr;

    SpecialFormShapeError.invariant(name instanceof ASymbol, "define", "expected symbol for function name");

    let target: LexicalScopeInternals = defineTarget(ctxResolver(ctx), name);
    let evalCtx = ctx;
    const td = ctx.turnDefines;
    const isTurnTopLevel = td !== undefined && target.env === td.currentResolver.env;
    if (isTurnTopLevel) {
      if (td.defined.has(name.__name__)) {
        throw new RedefinitionError(symbol_name(name), name.location);
      }
      if (td.hasPriorForm && target.env.hasInAncestor(name)) {
        target.env.seal();
        const nextResolver = td.currentResolver.child("define-shadow", "define") as LexicalScopeWithInternals<Resolver>;
        td.currentResolver = nextResolver;
        target = nextResolver;
        evalCtx = { ...ctx, resolver: nextResolver };
      }
    }

    const value = yield { call: evalLambda(new APair(args, valueRest), evalCtx, symbol_name(name)) };

    if (is_lambda(value)) {
      value.__name__ = symbol_name(name);
    }

    if (isTurnTopLevel) {
      if (td.defined.has(name.__name__)) {
        throw new RedefinitionError(symbol_name(name), name.location);
      }
      td.defined.add(name.__name__);
      td.didBind = true;
    }
    if (ctx.allowRedefine) target.env.bind(name, value);
    else target.env.bindOnce(name, value, name.location);
    return theVoid;
  }

  SpecialFormShapeError.invariant(first instanceof ASymbol, "define", "expected symbol");
  SpecialFormShapeError.invariant(valueRest instanceof APair, "define", "missing value");

  let target: LexicalScopeInternals = defineTarget(ctxResolver(ctx), first);
  const td = ctx.turnDefines;
  const isTurnTopLevel = td !== undefined && target.env === td.currentResolver.env;
  if (isTurnTopLevel && td.defined.has(first.__name__)) {
    throw new RedefinitionError(symbol_name(first), first.location);
  }
  const needsSplit = isTurnTopLevel && td.hasPriorForm && target.env.hasInAncestor(first);

  // Strip tail: the value must return HERE to be bound. A `tail:true` would let
  // `(define x (some-lambda))` tail-replace this slot and skip the bind below.
  // Evaluate RHS under pre-split ctx so `(define x (+ x 1))` reads the ancestor `x`.
  let value = yield { call: evaluate(valueRest.car, ctx.tail ? { ...ctx, tail: false } : ctx) };
  if (is_promise(value)) {
    value = yield value;
  }

  if (is_lambda(value) && !value.__name__) {
    value.__name__ = symbol_name(first);
  }

  if (isTurnTopLevel) {
    if (td.defined.has(first.__name__)) {
      throw new RedefinitionError(symbol_name(first), first.location);
    }
    if (needsSplit) {
      td.currentResolver.env.seal();
      const nextResolver = td.currentResolver.child("define-shadow", "define") as LexicalScopeWithInternals<Resolver>;
      td.currentResolver = nextResolver;
      target = nextResolver;
    } else if (td.currentResolver.env !== target.env) {
      target = td.currentResolver as LexicalScopeWithInternals<Resolver>;
    }
    td.defined.add(first.__name__);
    td.didBind = true;
  }
  if (ctx.allowRedefine) target.env.bind(first, value);
  else target.env.bindOnce(first, value, first.location);
  return theVoid;
}

/** The frame a `define` of `name` binds into. A syntax-rules expansion evaluates in a MERGE frame
 *  (the hygiene overlay holding template-introduced gensyms). A gensym name stays there —
 *  invisible outside the expansion. A user-spelled name (a pattern variable the call site
 *  supplied) is the call site's own identifier: it binds in the USE-SITE frame the expansion
 *  splices into, so `(def2 x y 9) x` sees the definition. */
function defineTarget(resolver: Resolver, name: ASymbol): LexicalScopeWithInternals {
  let scope = resolver.scope;
  if (!name.is_gensym()) {
    while (scope.kind === "merge" && scope.parent !== null) scope = scope.parent;
  }
  return scope as LexicalScopeWithInternals;
}

// set! is a purity omission (preamble): doored in r7rs/binding. Lexical rebinding
// severs the WHERE-bound lineage every value carries. AmbientRuntime.ref /
// Resolver.env.ref has no evaluator mutation caller — survives only as hygiene's
// Capabilities.refFrame IDENTITY probe.

/** Arity door for a user lambda / named-let loop: a call whose argument count disagrees with
 *  the declared parameter list is refused with the taught message (before any binding, so
 *  the membrane's internal "raw JS undefined refused" never leaks and extras are never
 *  silently dropped). `arity.max === null` ⇔ a rest parameter. */
function arityDoor(proc: ALambda, got: number): void {
  const { min, max } = proc.arity;
  if (got >= min && (max === null || got <= max)) return;
  const name = proc.__name__ ?? proc.name;
  throw new ArityMismatchError(
    name === "lambda" ? undefined : typeof name === "symbol" ? String(name.description) : name,
    proc.__params__ ?? [],
    max === null,
    got,
  );
}

function rejectBadParam(p: SchemeValue, formLabel: string, definedName?: string): never {
  if (p instanceof AVector) {
    const els = p.__vector__;
    if (
      els.length === 2 &&
      els[0] instanceof ASymbol &&
      !(els[0] instanceof AKeywordSymbol) &&
      !(els[1] instanceof ASymbol)
    ) {
      const paramName = symbol_name(els[0]);
      const fix = definedName
        ? `write \`(define (${definedName} . args) ...)\` and check \`(null? args)\` for default values`
        : "write `(lambda (. args) ...)` and check `(null? args)` for default values";
      throw new EvalError(`Default parameter \`[${paramName} ${String(els[1])}]\` is not supported — ${fix}.`, {
        code: "E-DEFINE-DEFAULT-PARAM",
      });
    }
    throw new EvalError(
      "Vector destructuring in parameters is not supported — bind a single symbol (e.g. (lambda (xs) ...)) and extract elements with car / cadr or vector-ref.",
      { code: "E-DESTRUCTURING-UNSUPPORTED" },
    );
  }
  if (p instanceof ADict) {
    throw new EvalError(
      "Dict destructuring in parameters is not supported — bind a single symbol (e.g. (lambda (d) ...)) and read fields with (:key d) or (@ d :key).",
      { code: "E-DESTRUCTURING-UNSUPPORTED" },
    );
  }
  throw new EvalError(`${formLabel}: parameter must be a symbol, got ${type(p)} (${String(p)})`, {
    code: "E-LAMBDA-BRACKET-FORMALS",
  });
}

function normalizeLambdaParams(args: SchemeValue, ctx: EvalContext, definedName?: string): SchemeValue {
  const formLabel = definedName ? "define" : "lambda";
  if (args instanceof AVector) {
    if (!args.evalElements) {
      throw new EvalError(
        "Constant vector `#(...)' is not a valid parameter list — use parentheses: `(lambda (x y) ...)`.",
        { code: "E-LAMBDA-BRACKET-FORMALS" },
      );
    }
    const els = args.__vector__;
    for (const el of els) {
      if (el instanceof AVector || el instanceof ADict) {
        rejectBadParam(el, formLabel, definedName);
      }
    }
    if (
      els.length === 2 &&
      els[0] instanceof ASymbol &&
      !(els[0] instanceof AKeywordSymbol) &&
      !(els[1] instanceof ASymbol)
    ) {
      rejectBadParam(args, formLabel, definedName);
    }
    for (const el of els) {
      if (!(el instanceof ASymbol) || el instanceof AKeywordSymbol) {
        rejectBadParam(el, formLabel, definedName);
      }
    }
    strictGate(ctx.runCtx, {
      op: "lambda",
      rule: "bracket parameter list `[x y]` is a loose-mode Clojure tolerance",
      alternative: "use parentheses: `(lambda (x y) ...)`",
    });
    return APair.fromArray(CONSTANT_CTX, els, false);
  }
  if (args instanceof APair) {
    let w: SchemeValue = args;
    while (w instanceof APair) {
      if (!(w.car instanceof ASymbol) || w.car instanceof AKeywordSymbol) {
        rejectBadParam(w.car, formLabel, definedName);
      }
      w = w.cdr;
    }
    if (!(w instanceof ANil) && (!(w instanceof ASymbol) || w instanceof AKeywordSymbol)) {
      rejectBadParam(w, formLabel, definedName);
    }
    return args;
  }
  if (!(args instanceof ANil) && (!(args instanceof ASymbol) || args instanceof AKeywordSymbol)) {
    rejectBadParam(args, formLabel, definedName);
  }
  return args;
}

function pairToFormsArray(body: SchemeValue): SchemeValue[] {
  const forms: SchemeValue[] = [];
  let cur: SchemeValue = body;
  while (cur instanceof APair) {
    forms.push(cur.car);
    cur = cur.cdr;
  }
  return forms;
}

function extractLexicalCaptures(
  resolver: Resolver,
  formalsAst: SchemeValue,
  body: SchemeValue,
  selfName?: string,
): Readonly<Record<string, SchemeValue>> {
  const lambdaForm = new APair(new ASymbol("lambda"), new APair(formalsAst, body));
  const fvs = freeVars(lambdaForm);
  const out: Record<string, SchemeValue> = {};
  const assembled = resolver.capabilities.isAssembled;
  for (const fv of fvs) {
    if (fv === selfName) continue;
    for (let e: AmbientRuntime | null = resolver.scope.env; e && (assembled || e.__parent__); e = e.__parent__) {
      if (e.has(fv)) {
        out[fv] = e.get(fv, { throwError: false }) as SchemeValue;
        break;
      }
    }
  }
  return out;
}

/** `(lambda args body)` — closes over the definition-time env; body starts in tail position (R7RS §3.5). */
// eslint-disable-next-line require-yield, sonarjs/generator-without-yield -- trampoline protocol: this form constructs the closure; the injected runner yields, this handler does not
function* evalLambda(rest: SchemeValue, ctx: EvalContext, definedName?: string): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "lambda", "missing arguments");

  const args = normalizeLambdaParams(rest.car, ctx, definedName);
  const body = rest.cdr;

  // Capture the resolver (lexical scope) at definition time
  const closureResolver = ctxResolver(ctx);

  // Runner — lambda body INJECTED into the ALambda value (value layer names no
  // evaluator symbol; same seam Macro uses). canBounce drives the bounce protocol
  // (preamble): true ⇒ Bounce token; false ⇒ run to completion for a JS/HOF caller.
  // LEXICAL axis stays definition-time (closureResolver); RUN axis swaps to the
  // CALLING run at invocation (callCtx.runCtx: meter, strict, channels, signal,
  // cache). bodyCtx takes resolver/dynamic frame from def-time ctx, runCtx/
  // signal from callCtx.
  const runner = (values: readonly SchemeValue[], callCtx: CallCtx, canBounce: boolean): CallResult => {
    arityDoor(lambda, values.length);
    const callResolver = closureResolver.child("lambda", "lambda") as LexicalScopeWithInternals<Resolver>;
    let argNode: SchemeValue = args;
    let i = 0;
    while (argNode instanceof APair) {
      const argName = argNode.car;
      if (argName instanceof ASymbol) callResolver.env.bind(argName, values[i]);
      i++;
      argNode = argNode.cdr;
    }
    // Rest arg: (lambda (a b . rest) …) — allocate against the CALLER's meter.
    if (argNode instanceof ASymbol) {
      callResolver.env.bind(argNode, APair.fromArray(callCtx.runCtx, values.slice(i), false));
    }
    // Dynamic call site: set by evaluatePair / wrapLambdaValue just before invoke;
    // else fall back to lexical ctx. Read in the synchronous prologue so a later
    // finally-restore is harmless (bodyCtx already captured it).
    const dynamicInv =
      currentDynamicCallSite(callCtx.runCtx) ?? callCtx.invocation.currentInvocation ?? ctx.currentInvocation;
    // The CALLER's window, published by the apply site for its synchronous prologue; outside one
    // (a host verb calling back after an await) the definer's.
    const callerWindow =
      "closureCall" in callCtx.runCtx.ambient
        ? callCtx.runCtx.ambient.closureCall
        : (callCtx.closureCall ?? ctx.closureCall);
    // Closure-node emission window (P17): a registered lambda's CALL is a track, numbered among its
    // caller's calls (provenance-hooks.ts `ClosureCallWindow`). Gated on the run carrying
    // `emission.closureSites` — one field read when off.
    const opened = openClosureCall(callCtx.runCtx, callerWindow, callCtx.runCtx.emission?.closureSites?.get(body));
    // A lambda that is NOT a track (a define'd function: its template instantiates inline in the
    // caller's graph) runs its body in the caller's window too; crossings inside it belong to
    // whichever track called it.
    // Body starts in tail position (preamble TAIL PROPAGATION). Exception extent is ALWAYS call-time fiber state.
    const activeHandlers =
      callCtx.exceptionHandlers ??
      ("exceptionHandlers" in callCtx.runCtx.ambient ? callCtx.runCtx.ambient.exceptionHandlers : undefined);
    const bodyCtx: EvalContext = {
      ...ctx,
      closureCall: opened === undefined ? callerWindow : opened.window,
      resolver: callResolver,
      currentInvocation: dynamicInv,
      tail: true,
      macroDepth: 0,
      turnDefines: undefined,
      exceptionHandlers: activeHandlers,
      branchSignal: callCtx.branchSignal,
      // Run axis (call-time). Everything else on ctx stays def-time.
      runCtx: callCtx.runCtx,
      signal: callCtx.runCtx.bound.signal,
      ...observationOf(ctx, callCtx.runCtx),
    };
    const callSignal = callCtx.branchSignal?.() ?? callCtx.runCtx.bound.signal;
    const callBound: RunOptions =
      callSignal === callCtx.runCtx.bound.signal
        ? callCtx.runCtx.bound
        : { ...callCtx.runCtx.bound, signal: callSignal };
    if (opened === undefined) {
      if (canBounce) return makeBounce(evalBegin(body, bodyCtx));
      return cooperative(run(evalBegin(body, bodyCtx), callBound));
    }
    // The call is a track: close it when the body settles (a tail call out of it settles it too).
    const tracked = (function* (): EvalGenerator {
      try {
        return yield* evalBegin(body, bodyCtx);
      } finally {
        opened.close();
      }
    })();
    if (canBounce) return makeBounce(tracked);
    return cooperative(run(tracked, callBound));
  };

  // Positional parameter names + arity (introspection + tracer↔param-slot correlation).
  const params: string[] = [];
  let walk: SchemeValue = args;
  while (walk instanceof APair) {
    const p = walk.car;
    if (p instanceof ASymbol) params.push(symbol_name(p));
    walk = walk.cdr;
  }
  const hasRest = walk instanceof ASymbol;
  const restName = walk instanceof ASymbol ? symbol_name(walk) : undefined;
  const formSiteId = ctx.formSiteId;

  const lambda = new ALambda({
    name: "lambda",
    arity: { min: params.length, max: hasRest ? null : params.length },
    scope: closureResolver,
    descriptor: {
      ...(formSiteId === undefined ? {} : { siteId: formSiteId }),
      formals: params,
      ...(restName === undefined ? {} : { rest: restName }),
      bodyAst: pairToFormsArray(body),
      extractCaptures: () => extractLexicalCaptures(closureResolver, args, body),
    },
    runner,
  });
  lambda.__params__ = params;
  return lambda;
}

// ── let-family bracket-binding consumption ──────────────────────────────────
// Consumption site for the bracket-bindings superset (docs/grammar.md §BINDINGS).
// normalizeBindings runs a pure syntactic rewrite ONCE, before the per-binding
// walk, lowering either bracket surface to the SAME cons-list-of-pairs a hand-
// written paren form produces — equivalence is structural. Detection is
// evalElements === true at a binding-position node; #(…) (evalElements === false)
// falls through the generic is_pair invariant. Malformed shapes throw door codes
// E-LET-BRACKET-BINDINGS-LIST / E-LET-BRACKET-BINDING.
// Executable spec: src/reader/__tests__/polyglot/macro-special-brackets.spec.ts.

/** `do` doesn't accept the whole-list form (BG2a exclusion) — its 3-element
 *  steps make pairwise grouping ambiguous; the other five forms consume this
 *  shape instead. */
function bracketBindingsListError(bindings: AVector, form: string): Error {
  const els = bindings.__vector__;
  const rendered = els.map(String).join(" ");
  const pairs: string[] = [];
  for (let i = 0; i < els.length; i += 2) {
    pairs.push(i + 1 < els.length ? `(${String(els[i])} ${String(els[i + 1])})` : String(els[i]));
  }
  return new EvalError(
    `${form} bindings must be a parenthesized list of pairs — [${rendered}] here is a […] vector literal, not ` +
      `binding syntax. Wrap each binding in parens and the list in parens: (${pairs.join(" ")}).`,
    { code: "E-LET-BRACKET-BINDINGS-LIST", hint: `(${pairs.join(" ")})` },
  );
}

/** BG2a/BG4: a whole-list vector's element count is odd — pairwise grouping leaves
 *  the last name with no value. Same code as `bracketBindingsListError` above
 *  (both are "the whole bracketed bindings LIST is malformed for this form"). */
function wholeListOddCountError(bindings: AVector, form: string): Error {
  const els = bindings.__vector__;
  const rendered = els.map(String).join(" ");
  // Two clear readings, neither guessable to a concrete value (the missing value is a
  // hole): keep the even whole-list, filling it — or reparenthesize into pairs. Both
  // shapes carry `<value>` where the dropped value belongs. This is the sole bracket
  // door whose `hint` is a list (see EvalError.hint): the ambiguity is real but bounded.
  const parenPairs: string[] = [];
  for (let i = 0; i < els.length; i += 2) {
    parenPairs.push(i + 1 < els.length ? `(${String(els[i])} ${String(els[i + 1])})` : `(${String(els[i])} <value>)`);
  }
  return new EvalError(
    `${form} bindings [${rendered}] has an odd number of elements (${els.length}) — a whole-list binding vector ` +
      `is name/value pairs (\`[s1 v1 s2 v2 …]\`), so the count must be even. Add the missing value, or write the ` +
      `bindings as a parenthesized list of pairs.`,
    { code: "E-LET-BRACKET-BINDINGS-LIST", hint: [`[${rendered} <value>]`, parenPairs.join(" ")] },
  );
}

/** BG2b/BG4: a per-element vector's length is wrong (≠2; ≠2-3 for `do`). Code
 *  `E-LET-BRACKET-BINDING` — shared with the non-symbol-name door below; both
 *  are "this bracket binding ELEMENT is malformed" (the per-element sibling
 *  of the whole-list code above). `location` is the enclosing binding-list
 *  cons cell — the `[…]` literal itself carries no location (Parser.ts never
 *  stamps one on it). */
function bindingArityError(
  binding: AVector,
  form: string,
  minLen: number,
  maxLen: number,
  location?: SourceLocation,
): Error {
  const els = binding.__vector__;
  const rendered = els.map(String).join(" ");
  const arity = minLen === maxLen ? `exactly ${minLen}` : `${minLen}–${maxLen}`;
  const shape = maxLen > minLen ? "[name init] or [name init step]" : "[name value]";
  return new EvalError(
    `${form} binding [${rendered}] has ${els.length} element${els.length === 1 ? "" : "s"} — a bracketed ${form} ` +
      `binding is ${shape} (${arity}), not ${els.length}. Fix the count, or write the binding with parens: ` +
      `(${rendered}).`,
    { location, code: "E-LET-BRACKET-BINDING", hint: `(${rendered})` },
  );
}

/** BG2b/BG4: a non-symbol in the binding-name slot. SPECIAL-cased text when the
 *  name is itself a vector (Clojure destructuring: `[[x y] v]`) — that's not
 *  a malformed pair but an unsupported binding FORM. Same code as the arity
 *  door above. Reached from BOTH surfaces (BG2a whole-list even-position names
 *  and BG2b per-element first-elements) via `buildBindingPair`. */
function bindingNameError(name: SchemeValue, form: string, location?: SourceLocation): Error {
  if (name instanceof AVector) {
    return new EvalError(
      `${form}: destructuring is not supported — bind the whole value to one name, then read parts with accessors (e.g. car / cadr or vector-ref).`,
      { location, code: "E-LET-BRACKET-BINDING" },
    );
  }
  if (name instanceof ADict) {
    return new EvalError(
      `${form}: dict destructuring is not supported — bind the whole dict to one name, then read keys with (:key d) or (@ d :key).`,
      { location, code: "E-LET-BRACKET-BINDING" },
    );
  }
  return new EvalError(
    `${form} binding name must be a symbol, got ${type(name)} (${String(name)}) — each binding is (name value); ` +
      `give the value a plain symbol name.`,
    { location, code: "E-LET-BRACKET-BINDING" },
  );
}

/** Builds the cons-pair `(name val…)` a rewritten bracket binding lowers to —
 *  shared by both BG2a (whole-list) and BG2b (per-element) rewriting so the
 *  name-slot validation (and its destructuring special-case) is written once.
 *  `parts` is `[name, value]` or `[name, value, step]` (do). */
function buildBindingPair<Car extends SchemeValue, Cdr extends SchemeValue[]>(
  form: string,
  parts: readonly [Car, ...Cdr],
  location: SourceLocation | undefined,
) {
  const name = parts[0];
  if (!(name instanceof ASymbol)) {
    throw bindingNameError(name, form, location);
  }
  let cdr: APair<any, any> | ANil = nil;
  for (let i = parts.length - 1; i >= 1; i--) {
    cdr = new APair(parts[i], cdr, EMPTY_PROVENANCE, location);
  }
  // Built element-by-element from `parts[1..]` in reverse (the loop above) — exactly the
  // tuple-shaped spine `AListAlike<Cdr>` describes. TS's structural checker can't see that
  // the loop's generic `APair<any,any> | ANil` accumulator matches the specific `Cdr` tuple
  // shape it was just built from, so this narrows what the construction already proves.
  return new APair<Car, AListAlike<Cdr>>(name, cdr as AListAlike<Cdr>, EMPTY_PROVENANCE, location);
}

/**
 * The BG2/BG3 syntactic rewrite: lowers a let-family `bindings` slot that uses
 * either bracket surface into the plain cons-list-of-pairs shape the existing
 * per-binding walk already understands, throwing door-grade errors (BG4) for
 * malformed shapes right here — BEFORE any walk begins. Once this returns,
 * every line downstream evaluates a form with no bracket bindings in it at
 * all, which is what makes BG3's equivalence structural rather than
 * case-by-case.
 *
 *  - `#(…)` (`evalElements === false`) and anything that isn't an `AVector`
 *    pass straight through unchanged — BG5 (never consumed) / the generic
 *    invariant downstream is the right door for anything else malformed.
 *  - `bindings` itself an `evalElements` vector (BG2a whole-list) is rewritten
 *    wholesale, unless `allowWholeList` is false (`do`'s BG2a exclusion — the
 *    caller passes `allowWholeList: false` and gets the ORIGINAL door).
 *  - Each ELEMENT of a (paren, or whole-list-just-rewritten) bindings list
 *    that is itself an `evalElements` vector (BG2b per-element) is rewritten
 *    in place; a paren-pair element (or anything else — the generic
 *    invariant's job) passes through with its OWN identity, giving BG2c
 *    mixing for free.
 */
function normalizeBindings(
  bindings: SchemeValue,
  form: string,
  allowWholeList: boolean,
  minLen: number,
  maxLen: number,
): SchemeValue {
  if (bindings instanceof AVector) {
    if (!bindings.evalElements) return bindings;
    if (!allowWholeList) throw bracketBindingsListError(bindings, form);
    const els = bindings.__vector__;
    if (els.length % 2 !== 0) throw wholeListOddCountError(bindings, form);
    const items: SchemeValue[] = [];
    for (let i = 0; i < els.length; i += 2) {
      items.push(buildBindingPair(form, [els[i], els[i + 1]], bindings.location));
    }
    return APair.fromArray(CONSTANT_CTX, items, false);
  }
  if (!(bindings instanceof APair)) return bindings;

  const items: SchemeValue[] = [];
  let node: SchemeValue = bindings;
  while (node instanceof APair) {
    const binding = node.car;
    if (binding instanceof AVector && binding.evalElements) {
      const els = binding.__vector__;
      if (els.length < minLen || els.length > maxLen) {
        throw bindingArityError(binding, form, minLen, maxLen, node.location);
      }
      // Nonempty by the arity guard just above (every caller passes minLen ≥ 2).
      items.push(buildBindingPair(form, els as readonly [SchemeValue, ...SchemeValue[]], node.location));
    } else if (binding instanceof APair && !(binding.car instanceof ASymbol)) {
      throw bindingNameError(binding.car, form, node.location);
    } else {
      items.push(binding);
    }
    node = node.cdr;
  }
  return APair.fromArray(CONSTANT_CTX, items, false);
}

/** `(let ((var val) …) body…)`, plus named let `(let name ((var val) …) body…)`. */
function* evalLet(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "let", "missing bindings");

  let bindings: SchemeValue;
  let body: SchemeValue;
  let name: ASymbol | null = null;

  if (rest.car instanceof ASymbol) {
    name = rest.car;
    const afterName = rest.cdr;
    SpecialFormShapeError.invariant(afterName instanceof APair, "let", "missing bindings after name");
    bindings = afterName.car;
    body = afterName.cdr;
  } else {
    bindings = rest.car;
    body = rest.cdr;
  }

  // "named let" as the door-form name reads clearer than "let" when the model
  // bracketed `(let loop […]) …)`'s bindings.
  const letForm = name ? "named let" : "let";
  // BG2/BG3: consume both bracket surfaces into the plain cons-list-of-pairs
  // shape everything below already understands (see normalizeBindings).
  const normalizedBindings = normalizeBindings(bindings, letForm, true, 2, 2);

  const letResolver = ctxResolver(ctx).child("let", "let") as LexicalScopeWithInternals<Resolver>;
  let loopLambda: ALambda | undefined;

  if (name) {
    const params: ASymbol[] = [];
    let bindNode: SchemeValue = normalizedBindings;
    while (bindNode instanceof APair) {
      const binding = bindNode.car;
      if (binding instanceof APair && binding.car instanceof ASymbol) {
        params.push(binding.car);
      }
      bindNode = bindNode.cdr;
    }

    // Named-let is sugar for a letrec-bound lambda; its loop binding is a real
    // ALambda whose runner speaks the bounce protocol (preamble), same as evalLambda.
    // Recursive `(loop ...)` MUST bounce, not re-`run(...)`: each `run(...)` would add
    // a pending await, blowing V8's call-stack from inside PromiseRejectCallback
    // before any TICK check runs (the budget can't rescue an overflow in await
    // machinery). The `run(...)` fallback (HOF escape, `canBounce` false) forwards
    // `signal`; the bounce path inherits the outer ctx's signal directly.
    const runner = (values: readonly SchemeValue[], callCtx: CallCtx, canBounce: boolean): CallResult => {
      arityDoor(loop, values.length);
      const loopResolver = letResolver.child("named-let", "named-let") as LexicalScopeWithInternals<Resolver>;

      for (const [i, param] of params.entries()) {
        loopResolver.env.bind(param, values[i]);
      }

      const dynamicInv =
        currentDynamicCallSite(callCtx.runCtx) ?? callCtx.invocation.currentInvocation ?? ctx.currentInvocation;
      const activeHandlers =
        callCtx.exceptionHandlers ??
        ("exceptionHandlers" in callCtx.runCtx.ambient ? callCtx.runCtx.ambient.exceptionHandlers : undefined);
      const bodyCtx: EvalContext = {
        ...ctx,
        closureCall: callCtx.closureCall ?? ctx.closureCall,
        resolver: loopResolver,
        currentInvocation: dynamicInv,
        // Named-let body is tail w.r.t. the `(loop ...)` call site (preamble TAIL
        // PROPAGATION) — this is what makes `(loop (+ i 1))` tail-dispatch.
        tail: true,
        turnDefines: undefined,
        exceptionHandlers: activeHandlers,
        branchSignal: callCtx.branchSignal ?? ctx.branchSignal,
        // Run axis (call-time): the loop lambda is a real ALambda, so a cross-run
        // `(loop …)` swaps the run and its flat mirrors like evalLambda above; the
        // lexical `letResolver` stays def-time.
        runCtx: callCtx.runCtx,
        signal: callCtx.runCtx.bound.signal,
        ...observationOf(ctx, callCtx.runCtx),
      };
      if (canBounce) {
        return makeBounce(evalBegin(body, bodyCtx));
      }
      const callSignal = callCtx.branchSignal?.() ?? callCtx.runCtx.bound.signal;
      const callBound: RunOptions =
        callSignal === callCtx.runCtx.bound.signal
          ? callCtx.runCtx.bound
          : { ...callCtx.runCtx.bound, signal: callSignal };
      return cooperative(run(evalBegin(body, bodyCtx), callBound));
    };

    // letrec shape (R7RS's own definition of named let: `(letrec ((name (lambda
    // (var…) body…))) name)`): the loop's own name must be bound in `letResolver`
    // — the SAME resolver the runner closes over — before any recursive
    // `(loop …)` call inside `body` can resolve back to this ALambda. Binding it
    // right after construction (below) is that letrec tie; the ALambda's
    // `scope: letResolver` is what makes the runner's `letResolver.child(...)`
    // read the binding a call later.
    const selfName = symbol_name(name);
    const paramNames = params.map((p) => symbol_name(p));
    const formSiteId = ctx.formSiteId;
    const loop = new ALambda({
      name: selfName,
      arity: { min: params.length, max: params.length },
      scope: letResolver,
      descriptor: {
        ...(formSiteId === undefined ? {} : { siteId: formSiteId }),
        formals: paramNames,
        bodyAst: pairToFormsArray(body),
        selfName,
        extractCaptures: () =>
          extractLexicalCaptures(letResolver, APair.fromArray(ctx.runCtx, params, false), body, selfName),
      },
      runner,
    });
    loop.__name__ = selfName;
    loop.__params__ = paramNames;

    letResolver.env.bind(name, loop);
    loopLambda = loop;
  }

  // Binding RHS: non-tail (values feed the let frame; only the body is tail).
  const names: ASymbol[] = [];
  const valExprs: SchemeValue[] = [];
  const bindingCtx: EvalContext = ctx.tail ? { ...ctx, tail: false } : ctx;

  let bindNode: SchemeValue = normalizedBindings;
  while (bindNode instanceof APair) {
    const binding = bindNode.car;
    SpecialFormShapeError.invariant(binding instanceof APair, "let", "invalid binding");

    const varName = binding.car;
    SpecialFormShapeError.invariant(varName instanceof ASymbol, "let", "expected symbol in binding");

    names.push(varName);

    const bindingCdr = binding.cdr;
    SpecialFormShapeError.invariant(bindingCdr instanceof APair, "let", "missing value in binding");
    valExprs.push(bindingCdr.car);

    bindNode = bindNode.cdr;
  }

  const valuesResult = yield { call: evaluateParallel(valExprs, bindingCtx) };
  invariant(Array.isArray(valuesResult), "evaluateParallel must return array");
  const values = valuesResult;

  for (const [i, varName] of names.entries()) {
    letResolver.env.bind(varName, values[i]);
  }

  if (loopLambda !== undefined) {
    // R7RS: named let is `((letrec ((name (lambda (var…) body…))) name) init…)`. Kick the loop
    // off by APPLYING the loop lambda to the initial values — the same entry every recur takes —
    // so the first iteration is not evaluated inline under the let's own ctx.tail (which made
    // the first body's recur call log tailPosition=false at top level). The runner's bounce is
    // routed like evaluatePair's: a tailCall in tail position, a pass-through sub-call otherwise.
    const callCtx = makeCallCtx(
      ctx.runCtx,
      ctx.currentInvocation as InvocationLike | undefined,
      undefined,
      undefined,
      undefined,
      ctx.closureCall,
      ctx.exceptionHandlers,
      ctx.branchSignal,
    );
    // The runner parents its body on the dynamic call site; the loop is entered FROM this let,
    // so install the let's own invocation for the synchronous prologue (evaluatePair's pattern).
    const bounce: unknown = enterDynamicCallSite(ctx.runCtx, ctx.currentInvocation, () =>
      withExceptionHandlers(ctx.runCtx, ctx.exceptionHandlers, () => loopLambda[tf("apply")](values, callCtx, true)),
    );
    invariant(is_bounce(bounce), "named let: the loop runner must bounce when canBounce is set");
    if (ctx.tail) return yield { tailCall: { generator: bounce.generator } } as unknown as SchemeValue;
    return yield { call: bounce.generator, tail: true };
  }

  // Body inherits the let's tail flag; pass-through (tail-collapsible).
  return yield {
    call: evalBegin(body, { ...ctx, resolver: letResolver, turnDefines: undefined }),
    tail: ctx.tail === true,
  };
}

/** `(let* ((var val) …) body…)` — sequential binding; each RHS sees the previous. */
function* evalLetStar(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "let*", "missing bindings");

  const bindings = rest.car;
  const body = rest.cdr;

  // BG2/BG3: consume both bracket surfaces (see normalizeBindings).
  const normalizedBindings = normalizeBindings(bindings, "let*", true, 2, 2);

  const letStarResolver = ctxResolver(ctx).child("let*", "let*") as LexicalScopeWithInternals<Resolver>;

  let bindNode: SchemeValue = normalizedBindings;
  while (bindNode instanceof APair) {
    const binding = bindNode.car;
    SpecialFormShapeError.invariant(binding instanceof APair, "let*", "invalid binding");

    const varName = binding.car;
    SpecialFormShapeError.invariant(varName instanceof ASymbol, "let*", "expected symbol in binding");

    const bindingCdr = binding.cdr;
    SpecialFormShapeError.invariant(bindingCdr instanceof APair, "let*", "missing value in binding");
    const valExpr = bindingCdr.car;

    // Sequential semantics: evaluated in the growing let* environment.
    let value = yield { call: evaluate(valExpr, { ...ctx, resolver: letStarResolver, tail: false }) };
    if (is_promise(value)) {
      value = yield value;
    }

    letStarResolver.env.bind(varName, value);
    bindNode = bindNode.cdr;
  }

  return yield {
    call: evalBegin(body, { ...ctx, resolver: letStarResolver, turnDefines: undefined }),
    tail: ctx.tail === true,
  };
}

/** `(letrec ((var val) …) body…)` — recursive binding; all bindings see each other. */
function* evalLetrec(rest: SchemeValue, ctx: EvalContext, formName: "letrec" | "letrec*" = "letrec"): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, formName, "missing bindings");

  const bindings = rest.car;
  const body = rest.cdr;

  const normalizedBindings = normalizeBindings(bindings, formName, true, 2, 2);

  const letrecResolver = ctxResolver(ctx).child(formName, "letrec") as LexicalScopeWithInternals<Resolver>;

  const bindingList: Array<{ name: ASymbol; expr: SchemeValue }> = [];
  let bindNode: SchemeValue = normalizedBindings;
  while (bindNode instanceof APair) {
    const binding = bindNode.car;
    SpecialFormShapeError.invariant(binding instanceof APair, formName, "invalid binding");

    const varName = binding.car;
    SpecialFormShapeError.invariant(varName instanceof ASymbol, formName, "expected symbol in binding");

    const bindingCdr = binding.cdr;
    SpecialFormShapeError.invariant(bindingCdr instanceof APair, formName, "missing value in binding");
    const valExpr = bindingCdr.car;

    // letrec first pass: the name exists but is unassigned until the second pass
    // overwrites it. LETREC_UNASSIGNED is the unassigned-slot sentinel; reading it is
    // an R7RS error, doored at symbol resolution (evaluate()). `undefined` is not a
    // SchemeValue / AmbientValue.
    letrecResolver.env.bind(varName, LETREC_UNASSIGNED);
    bindingList.push({ name: varName, expr: valExpr });
    bindNode = bindNode.cdr;
  }

  // Second pass: evaluate and assign, in the letrec environment (RHS non-tail).
  for (const { name, expr } of bindingList) {
    let value = yield { call: evaluate(expr, { ...ctx, resolver: letrecResolver, tail: false }) };
    if (is_promise(value)) {
      value = yield value;
    }
    letrecResolver.env.bind(name, value);
  }

  return yield {
    call: evalBegin(body, { ...ctx, resolver: letrecResolver, turnDefines: undefined }),
    tail: ctx.tail === true,
  };
}

/**
 * `(and expr…)` — short-circuit: returns the first `#f` or the last value. Only the
 * LAST expr inherits tail (earlier ones short-circuit before tail dispatch).
 */
function* evalAnd(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  if (!(rest instanceof APair) || rest instanceof ANil) {
    return schemeTrue;
  }

  let node: SchemeValue = rest;
  let result: SchemeValue = schemeTrue;
  const nonTailCtx: EvalContext = ctx.tail ? { ...ctx, tail: false } : ctx;

  while (node instanceof APair) {
    const isLast = node.cdr instanceof ANil || !(node.cdr instanceof APair);
    const inTail = isLast && ctx.tail === true;
    const exprCtx = isLast ? ctx : nonTailCtx;
    // Last expr pass-through, tail-collapsible; the short-circuit below only
    // gates non-last exprs, so collapsing past it on the last is safe.
    result = yield { call: evaluate(node.car, exprCtx), tail: inTail };
    if (is_promise(result)) {
      result = yield result;
    }

    if (is_false(result)) {
      return result;
    }

    node = node.cdr;
  }

  return result;
}

/**
 * `(or expr…)` — short-circuit: returns the first truthy or the last value. Only the
 * LAST expr inherits tail (earlier ones short-circuit before tail dispatch).
 */
function* evalOr(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  if (!(rest instanceof APair) || rest instanceof ANil) {
    return schemeFalse;
  }

  let node: SchemeValue = rest;
  let result: SchemeValue = schemeFalse;
  const nonTailCtx: EvalContext = ctx.tail ? { ...ctx, tail: false } : ctx;

  while (node instanceof APair) {
    const isLast = node.cdr instanceof ANil || !(node.cdr instanceof APair);
    const inTail = isLast && ctx.tail === true;
    const exprCtx = isLast ? ctx : nonTailCtx;
    // Last expr pass-through, tail-collapsible (safe past the short-circuit below).
    result = yield { call: evaluate(node.car, exprCtx), tail: inTail };
    if (is_promise(result)) {
      result = yield result;
    }

    if (!is_false(result)) {
      return result;
    }

    node = node.cdr;
  }

  return result;
}

/**
 * The `=>` arm of `cond`/`case`: apply an already-evaluated procedure to one
 * already-evaluated argument through the SAME trampoline tail path `evaluatePair`
 * uses. R7RS §3.5 puts `(proc test-value)` in tail position when the enclosing form
 * is — so this must ride the bounce protocol (preamble), not a direct `run(...)`
 * call, or a self-recursive `=>` loop overflows the host stack. Non-lambda callables
 * (builtins) can't tail-recurse into Scheme, so they keep the direct apply.
 *
 * Provenance: this helper does NOT stamp control-flow provenance. The caller wraps
 * the `{ call: applyArrowProc(...) }` yield with `onResolve:
 * controlFlowResolve(predicate)`; because this slot is pass-through, the tailCall
 * collapse composes that `onResolve` onto the replacement, so the predicate's
 * lineage rides both the collapsed and resumed paths — exactly like the non-`=>` arms.
 */
function* applyArrowProc(proc: SchemeValue, arg: SchemeValue, ctx: EvalContext): EvalGenerator {
  // Built ONCE here — the invocation this dispatch site actually holds — and threaded WHOLE
  // through the apply term (callable branch) or as `this` (builtin branch) below, rather than
  // reconstructed downstream from ambient state. `proc` is passed as the resolved value (Stage
  // 1b, docs/execution.md §CALLCTX) so `makeCallCtx` enriches `callCtx` with that capability's
  // `configuration`/`resources` when `common/capability.ts` associated one at bind time — a
  // plain WeakMap miss (no-op) for every callable with no activation (lambdas, resource-less
  // capabilities' procs, …).
  const dynSite = ctx.currentInvocation;
  const callCtx = makeCallCtx(
    ctx.runCtx,
    dynSite as InvocationLike | undefined,
    undefined,
    proc,
    ctx.resolver,
    ctx.closureCall,
    ctx.exceptionHandlers,
  );

  // A callable VALUE dispatches through its apply term. An ALambda in tail position
  // hands back a Bounce so a self-recursive `=>` collapses (TCO); an ANativeProcedure/
  // ARosettaProcedure returns a value/promise (canBounce ignored). Every
  // scheme-authored lambda (including named-let's loop binding) is a callable VALUE.
  // is_applyable admits both ACallable procedures and self-applying `:keyword` accessors.
  if (!is_applyable(proc)) {
    throw notCallableError(proc);
  }
  const r: CallResult = enterDynamicCallSite(ctx.runCtx, dynSite, () =>
    withExceptionHandlers(ctx.runCtx, ctx.exceptionHandlers, () =>
      proc[tf("apply")](
        wrapLambdaArgs([arg], dynSite, ctx.exceptionHandlers, ctx.closureCall),
        callCtx,
        is_lambda(proc),
      ),
    ),
  );
  if (is_bounce(r)) {
    if (ctx.tail) return yield { tailCall: { generator: r.generator } } as unknown as SchemeValue;
    return yield { call: r.generator, tail: true };
  }
  if (proc instanceof ARosettaProcedure && proc.membrane === undefined) {
    notePotentialRosettaExit(ctx.runCtx, dynSite, r as SchemeValue | Promise<SchemeValue>, ctx.closureCall);
  }
  return is_promise(r) ? yield r : (r as SchemeValue);
}

// ── bracket CLAUSE consumption (cond / case / do) ───────────────────────────────
// Consumption site for the bracket-clauses superset. The model — a bracket clause
// elementwise ≡ the parenthesized clause, the BG9 datum-list-stays-a-LIST rule, and
// the non-intersection argument (bracket clauses are a purely Racket surface — Clojure's
// `cond` is flat — so no dialect conflict exists) — is docs/grammar.md §CLAUSES.
// `cond`/`case`/`do` are evaluator SPECIAL FORMS (this file), so consumption lands here
// beside §BINDINGS's `normalizeBindings`: `normalizeClause` runs ONCE per clause, before
// the existing clause walk, producing the plain-list shape a paren clause already is (same
// structural-equivalence argument as BG3). It converts ONLY the clause's own wrapper —
// never element 0 — which is what keeps a `case` clause's datum-list head a LIST (BG9):
// `[(1 2) "low"]`'s elements `[(1 2), "low"]` rewrap to `((1 2) "low")`, the inner `(1 2)`
// untouched. `#(…)` and non-vector clauses pass through (BG5, never consumed); the
// `is_pair(clause)` invariants below are the door for anything else malformed. Malformed
// bracket shapes throw the BG4-family doors below (E-COND-BRACKET-CLAUSE,
// E-CASE-BRACKET-DATUM-LIST). BG-numbering: see §BINDINGS's BG-numbering note.
function normalizeClause(clause: SchemeValue, form: string): SchemeValue {
  if (!(clause instanceof AVector) || !clause.evalElements) return clause;
  const els = clause.__vector__;
  if (els.length === 0) throw emptyClauseError(form);
  return APair.fromArray(CONSTANT_CTX, els, false);
}

/** BG9/BG4-family: an empty bracket clause `[]` — cond/case/do's clause vector
 *  must contain at least the test/datum slot. Code `E-COND-BRACKET-CLAUSE`
 *  (shared across cond/case/do — this is "the whole bracketed CLAUSE is
 *  malformed for this form", the clause-position sibling of
 *  `E-LET-BRACKET-BINDINGS-LIST`). */
function emptyClauseError(form: string): Error {
  // `case` genuinely has two clause shapes (datum-list clause vs `else` clause), so its
  // hint is a list; cond/do have the single `[test expr…]` shape.
  const hint = form === "case" ? ["[(datum…) expr…]", "[else expr…]"] : "[test expr…]";
  return new EvalError(
    `${form} clause [] is empty — a bracketed clause needs at least a test/datum slot ` +
      `(\`[test expr…]\` for cond/do, \`[(datum…) expr…]\` or \`[else expr…]\` for case). ` +
      `Add the missing slot, or remove the empty clause.`,
    { code: "E-COND-BRACKET-CLAUSE", hint },
  );
}

/** BG9: a `case` clause's datum-list HEAD is itself a bracket vector — the
 *  datum list is DATA and is never bracket-converted (BG9), even inside a
 *  bracketed clause. `[[1 2] "low"]` therefore does NOT lower to
 *  `((1 2) "low")`; it stays `([1 2] "low")` and would otherwise fall through
 *  to the generic "case: expected list of datums" invariant with no hint
 *  about why. This door names the vector-ness itself as the confusion (per
 *  BG9: "the bracket door only where the vector-ness itself is the
 *  confusion") and points at the fix. */
function caseDatumListVectorError(datums: AVector): Error {
  const els = datums.__vector__;
  const rendered = els.map(String).join(" ");
  return new EvalError(
    `case clause datum list [${rendered}] is a vector — the datum-list head is data and is never ` +
      `bracket-converted, even inside a bracketed clause. Write it as a parenthesized list: (${rendered}).`,
    { code: "E-CASE-BRACKET-DATUM-LIST", hint: `(${rendered})` },
  );
}

/**
 * R7RS §4.2.1 / §4.3.2 auxiliary keyword match (`else`, `=>`, `catch`, `finally`):
 * matches by `.literal()` (so macro hygiene-renamed gensyms survive) AND verifies
 * that `sym.__name__` has NOT been lexically shadowed in `ctx` (`lookup === undefined`).
 */
function isUnshadowedAuxKeyword(sym: unknown, kw: string, ctx: EvalContext): sym is ASymbol {
  return (
    sym instanceof ASymbol &&
    !(sym instanceof AKeywordSymbol) &&
    sym.literal() === kw &&
    ctxResolver(ctx).lookup(sym.__name__, ctx.runCtx) === undefined
  );
}

function acceptColonElse(sym: unknown, op: "cond" | "case", ctx: EvalContext): boolean {
  if (!(sym instanceof AKeywordSymbol) || sym.literal() !== ":else") return false;
  strictGate(ctx.runCtx, {
    op,
    rule: `\`:else\` in \`${op}\` is a loose-mode Clojure tolerance`,
    alternative: "use `(else ...)`",
  });
  return true;
}

function* evalCond(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  // Reject flat Clojure-style `(cond test1 expr1 test2 expr2 ...)` upfront before
  // evaluating any clause test (otherwise e.g. `(> x 0)` parses as `(> x 0)` test+expr).
  for (let check: SchemeValue = rest; check instanceof APair; check = check.cdr) {
    const raw = check.car;
    if (raw instanceof APair || raw instanceof AVector) continue;
    // Let a trailing bare `else` fall through to the clause loop's `cond: invalid clause` door instead of misreporting it as flat Clojure clauses.
    if (isUnshadowedAuxKeyword(raw, "else", ctx) && check.cdr instanceof ANil) {
      continue;
    }
    throw new EvalError(
      "cond clauses must each be wrapped in parentheses or brackets `((test expr) ...)` — " +
        "flat Clojure-style `(cond test expr ...)` is not valid in Scheme; wrap each test/result pair: " +
        '`(cond ((> x 0) "pos") (else "zero"))`',
      {
        code: "E-COND-FLAT-CLAUSES",
        hint: "wrap each test and expression in parens/brackets: (cond ((test1) expr1) (else expr2))",
      },
    );
  }

  let node: SchemeValue = rest;
  const nonTailCtx: EvalContext = ctx.tail ? { ...ctx, tail: false } : ctx;

  while (node instanceof APair) {
    // BG9: consume a bracket clause (see normalizeClause above) before the
    // existing invariant/walk.
    const clause = normalizeClause(node.car, "cond");
    SpecialFormShapeError.invariant(clause instanceof APair, "cond", "invalid clause");

    const test = clause.car;
    const exprs = clause.cdr;

    if (isUnshadowedAuxKeyword(test, "else", ctx) || (exprs instanceof APair && acceptColonElse(test, "cond", ctx))) {
      return yield { call: evalBegin(exprs, ctx), tail: ctx.tail === true };
    }

    let testResult = yield { call: evaluate(test, nonTailCtx) };
    if (is_promise(testResult)) {
      testResult = yield testResult;
    }

    if (!is_false(testResult)) {
      // `(test => proc)`: the application is tail per R7RS §3.5, so route through
      // applyArrowProc (see its doc). Provenance rides as `onResolve`.
      if (exprs instanceof APair && isUnshadowedAuxKeyword(exprs.car, "=>", ctx)) {
        const exprsCdr = exprs.cdr;
        SpecialFormShapeError.invariant(
          exprsCdr instanceof APair && exprsCdr.cdr instanceof ANil,
          "cond",
          "=> clause must be (test => proc)",
        );
        const procExpr = exprsCdr.car;
        let proc = yield { call: evaluate(procExpr, nonTailCtx) };
        if (is_promise(proc)) {
          proc = yield proc;
        }
        if (!is_applyable(proc)) {
          throw notCallableError(proc);
        }
        return yield {
          call: applyArrowProc(proc, testResult, ctx),
          tail: ctx.tail === true,
          onResolve: controlFlowResolve(testResult),
        };
      }

      // A clause with no body returns the test result (R7RS; carries its own provenance).
      if (!(exprs instanceof APair) || exprs instanceof ANil) {
        return testResult;
      }

      return yield { call: evalBegin(exprs, ctx), tail: ctx.tail === true, onResolve: controlFlowResolve(testResult) };
    }

    node = node.cdr;
  }

  return theVoid;
}

function* evalCase(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "case", "missing key");

  const nonTailCtx: EvalContext = ctx.tail ? { ...ctx, tail: false } : ctx;

  let key = yield { call: evaluate(rest.car, nonTailCtx) };
  if (is_promise(key)) {
    key = yield key;
  }

  let node: SchemeValue = rest.cdr;

  while (node instanceof APair) {
    // BG9: consume a bracket clause (see normalizeClause above) before the
    // existing invariant/walk.
    const clause = normalizeClause(node.car, "case");
    SpecialFormShapeError.invariant(clause instanceof APair, "case", "invalid clause");

    const datums = clause.car;
    const exprs = clause.cdr;

    if (isUnshadowedAuxKeyword(datums, "else", ctx) || acceptColonElse(datums, "case", ctx)) {
      // R7RS §6.3 also allows `(else => proc)`: apply proc to the key in tail position.
      const arrowProc = yield* evalCaseArrowProc(exprs, nonTailCtx);
      if (arrowProc !== undefined) {
        return yield {
          call: applyArrowProc(arrowProc, key, ctx),
          tail: ctx.tail === true,
          onResolve: controlFlowResolve(key),
        };
      }
      return yield { call: evalBegin(exprs, ctx), tail: ctx.tail === true, onResolve: controlFlowResolve(key) };
    }

    // BG9: the datum-list head is data and is NEVER bracket-converted — a vector here
    // (evalElements) is the confusion itself, not a generic malformation, so it gets
    // its own door (see caseDatumListVectorError).
    if (datums instanceof AVector && datums.evalElements) {
      throw caseDatumListVectorError(datums);
    }
    SpecialFormShapeError.invariant(datums instanceof APair, "case", "expected list of datums");
    let datumNode: SchemeValue = datums;
    let matched = false;

    while (datumNode instanceof APair) {
      const datum = datumNode.car;
      // R7RS §4.2.1: `case` compares with eqv?, which is identity for heap values — a
      // string/list/vector/bytevector/dict datum can never match anything, so it is a door,
      // not a silent dead clause.
      if (
        datum instanceof AString ||
        datum instanceof APair ||
        datum instanceof AVector ||
        datum instanceof ABytevector ||
        datum instanceof ADict
      ) {
        throw new SpecialFormShapeError(
          "case",
          datum instanceof ADict
            ? "`case` compares with eqv?, which never matches a dict literal — " +
                "use `(cond ((equal? x …) …))` or destructure with `:key`"
            : "`case` compares with eqv?, which never matches a string/list literal — " +
                'use `(cond ((string=? s "foo") …))` or `(member s \'(…))`',
        );
      }
      if (eqv(key, datum)) {
        matched = true;
        break;
      }
      datumNode = datumNode.cdr;
    }

    if (matched) {
      // R7RS §6.3 `=>` arm: `((d1 ...) => proc)` applies proc to the key (applyArrowProc).
      const arrowProc = yield* evalCaseArrowProc(exprs, nonTailCtx);
      if (arrowProc !== undefined) {
        return yield {
          call: applyArrowProc(arrowProc, key, ctx),
          tail: ctx.tail === true,
          onResolve: controlFlowResolve(key),
        };
      }
      // Per spec §5.3 the case key plays the predicate role — its lineage picked this
      // arm; provenance rides as onResolve (preamble CONTROL-FLOW PROVENANCE).
      return yield { call: evalBegin(exprs, ctx), tail: ctx.tail === true, onResolve: controlFlowResolve(key) };
    }

    node = node.cdr;
  }

  return theVoid;
}

/**
 * Detect and evaluate a `case` clause's `=> proc` form. Returns the evaluated
 * procedure if `exprs` is `(=> proc)`, else `undefined` (a normal body). The
 * procedure is evaluated in non-tail context; the application itself is routed
 * through applyArrowProc by the caller so it stays on the TCO surface.
 */
function* evalCaseArrowProc(
  exprs: SchemeValue,
  nonTailCtx: EvalContext,
): Generator<unknown, SchemeValue | undefined, SchemeValue> {
  if (!(exprs instanceof APair)) return undefined;
  const first = exprs.car;
  if (!isUnshadowedAuxKeyword(first, "=>", nonTailCtx)) return undefined;
  const exprsCdr = exprs.cdr;
  SpecialFormShapeError.invariant(
    exprsCdr instanceof APair && exprsCdr.cdr instanceof ANil,
    "case",
    "=> clause must be ((datum ...) => proc)",
  );
  let proc = yield { call: evaluate(exprsCdr.car, nonTailCtx) };
  if (is_promise(proc)) {
    proc = yield proc;
  }
  if (!is_applyable(proc)) {
    throw notCallableError(proc);
  }
  return proc;
}

/** `(when test expr...)` — body in tail position inherits when's tail flag (R7RS §3.5). */
function* evalWhen(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "when", "missing test");

  const test = rest.car;
  const body = rest.cdr;
  const nonTailCtx: EvalContext = ctx.tail ? { ...ctx, tail: false } : ctx;

  let testResult = yield { call: evaluate(test, nonTailCtx) };
  if (is_promise(testResult)) {
    testResult = yield testResult;
  }

  if (!is_false(testResult)) {
    return yield { call: evalBegin(body, ctx), tail: ctx.tail === true, onResolve: controlFlowResolve(testResult) };
  }

  return theVoid;
}

/** `(unless test expr...)` — the `#f`-guarded mirror of `when`; body in tail position. */
function* evalUnless(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "unless", "missing test");

  const test = rest.car;
  const body = rest.cdr;
  const nonTailCtx: EvalContext = ctx.tail ? { ...ctx, tail: false } : ctx;

  let testResult = yield { call: evaluate(test, nonTailCtx) };
  if (is_promise(testResult)) {
    testResult = yield testResult;
  }

  if (is_false(testResult)) {
    return yield { call: evalBegin(body, ctx), tail: ctx.tail === true, onResolve: controlFlowResolve(testResult) };
  }

  return theVoid;
}

function* evalDo(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "do", "missing bindings");

  const bindings = rest.car;
  // BG2/BG3: consume the per-element bracket surface only — do does NOT accept
  // the whole-list form (BG2a exclusion; allowWholeList: false keeps the
  // ORIGINAL door, unchanged). Arity is 2-3 ([name init] / [name init step]).
  const normalizedBindings = normalizeBindings(bindings, "do", false, 2, 3);
  const restCdr = rest.cdr;
  SpecialFormShapeError.invariant(restCdr instanceof APair, "do", "missing test clause");

  // BG9: do's test clause may be a bracket vector, elementwise ≡ the
  // parenthesized clause (see normalizeClause above).
  const testClause = normalizeClause(restCdr.car, "do");
  const body = restCdr.cdr;

  SpecialFormShapeError.invariant(testClause instanceof APair, "do", "invalid test clause");

  const test = testClause.car;
  const resultExprs = testClause.cdr;

  const vars: Array<{ name: ASymbol; step: SchemeValue | null }> = [];
  let current: SchemeValue[] = [];

  // R7RS §4.2.4: each iteration REBINDS the loop variables to fresh locations, so a closure
  // captured in one iteration keeps that iteration's values. One fresh child frame per
  // iteration (never a re-bind of one shared frame).
  // Only the result-expression(s) are tail; bindings/test/step/body are non-tail.
  // The loop itself iterates inside ONE generator's `while (true)`, so recursion is
  // flat regardless — the tail flag matters only for what the result exprs do.
  const iterationFrame = (values: readonly SchemeValue[]) => {
    const frame = ctxResolver(ctx).child("do", "do") as LexicalScopeWithInternals<Resolver>;
    for (const [i, { name }] of vars.entries()) frame.env.bind(name, values[i]);
    return {
      doNonTail: { ...ctx, resolver: frame, tail: false, turnDefines: undefined } as EvalContext,
      doTail: { ...ctx, resolver: frame, turnDefines: undefined } as EvalContext,
    };
  };

  let bindNode: SchemeValue = normalizedBindings;
  while (bindNode instanceof APair) {
    const binding = bindNode.car;
    SpecialFormShapeError.invariant(binding instanceof APair, "do", "invalid binding");

    const varName = binding.car;
    SpecialFormShapeError.invariant(varName instanceof ASymbol, "do", "expected symbol");

    const bindingCdr = binding.cdr;
    // No init form → unspecified. theVoid is self-evaluating (evaluate's non-pair
    // return), so a missing init yields void; `undefined` is not a SchemeValue.
    let initExpr: SchemeValue = theVoid;
    let stepExpr: SchemeValue | null = null;

    if (bindingCdr instanceof APair) {
      initExpr = bindingCdr.car;
      const bindingCddr = bindingCdr.cdr;
      if (bindingCddr instanceof APair) {
        stepExpr = bindingCddr.car;
      }
    }

    let initValue = yield { call: evaluate(initExpr, ctx.tail ? { ...ctx, tail: false } : ctx) };
    if (is_promise(initValue)) {
      initValue = yield initValue;
    }

    current.push(initValue);
    vars.push({ name: varName, step: stepExpr });

    bindNode = bindNode.cdr;
  }

  let { doNonTail, doTail } = iterationFrame(current);
  while (true) {
    let testResult = yield { call: evaluate(test, doNonTail) };
    if (is_promise(testResult)) {
      testResult = yield testResult;
    }

    if (!is_false(testResult)) {
      // Test true — result expressions in tail position.
      if (resultExprs instanceof APair) {
        return yield { call: evalBegin(resultExprs, doTail), tail: ctx.tail === true };
      }
      return theVoid;
    }

    if (body instanceof APair) {
      yield { call: evalBegin(body, doNonTail) };
    }

    const newValues: SchemeValue[] = [];
    for (const [i, { step }] of vars.entries()) {
      if (step === null) {
        // A step-less var carries its current value into the next iteration's frame.
        newValues.push(current[i]);
      } else {
        let newValue = yield { call: evaluate(step, doNonTail) };
        if (is_promise(newValue)) {
          newValue = yield newValue;
        }
        newValues.push(newValue);
      }
    }

    current = newValues;
    ({ doNonTail, doTail } = iterationFrame(current));
  }
}

/**
 * `(while test body...)` — iterate body while `test` is truthy; returns nil. Like
 * `do`, the whole loop runs inside ONE generator's `while (true)`, so the host stack
 * stays flat across any number of iterations (nothing here is in tail position).
 */
function* evalWhile(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "while", "missing test");

  const test = rest.car;
  const body = rest.cdr;

  const nonTailCtx: EvalContext = ctx.tail ? { ...ctx, tail: false } : ctx;

  while (true) {
    let testResult = yield { call: evaluate(test, nonTailCtx) };
    if (is_promise(testResult)) {
      testResult = yield testResult;
    }

    if (is_false(testResult)) {
      return theVoid;
    }

    if (body instanceof APair) {
      yield { call: evalBegin(body, nonTailCtx) };
    }
  }
}

/**
 * Handle 'try' special form: (try body (catch (var) handler...) [(finally expr...)])
 *
 * Exception handling with optional catch and finally clauses.
 * At least one of catch or finally must be present.
 */
function* evalTry(rest: SchemeValue, ctx: EvalContext): EvalGenerator {
  SpecialFormShapeError.invariant(rest instanceof APair, "try", "missing body");

  const bodyForms: SchemeValue[] = [];
  let catchClause: APair<SchemeValue, SchemeValue> | null = null;
  const finallyClauses: APair<SchemeValue, SchemeValue>[] = [];

  let clauseNode: SchemeValue = rest;
  while (clauseNode instanceof APair) {
    const clause = clauseNode.car;
    if (clause instanceof APair && isUnshadowedAuxKeyword(clause.car, "catch", ctx)) {
      if (catchClause === null) catchClause = clause;
    } else if (clause instanceof APair && isUnshadowedAuxKeyword(clause.car, "finally", ctx)) {
      finallyClauses.push(clause);
    } else {
      SpecialFormShapeError.invariant(
        catchClause === null && finallyClauses.length === 0,
        "try",
        "body expressions must precede catch/finally clauses",
      );
      bodyForms.push(clause);
    }
    clauseNode = clauseNode.cdr;
  }

  SpecialFormShapeError.invariant(bodyForms.length > 0, "try", "missing body");
  SpecialFormShapeError.invariant(
    catchClause !== null || finallyClauses.length > 0,
    "try",
    "requires catch or finally clause",
  );

  // Each clause runs in its OWN fresh `run()` (nested trampoline) so the outer
  // try/catch can intercept thrown errors. `tail` is stripped so body/handlers sit
  // top-of-trampoline, keeping the bounce protocol from reaching across the `run()`
  // boundary; a tail loop INSIDE the body still gets full TCO within its own trampoline.
  const bodyCtx: EvalContext = ctx.tail ? { ...ctx, tail: false } : ctx;
  const resultPromise = (async () => {
    let result: SchemeValue;
    let caughtError: Error | null = null;
    let caughtEscape: GuardEscapeSignal | null = null;

    // Execute body under the call's bound (signal + deadline) — read off the run.
    // Call signal/deadline captured at entry: the decisions below must not depend on the live
    // holder, which the call's `finally` resets.
    const bound = ctx.runCtx.bound;
    const { deadline, budgetMs } = bound;
    const signal = ctx.branchSignal?.() ?? bound.signal;
    const tryBound: RunOptions =
      signal === bound.signal ? bound : { signal, deadline, budgetMs, nesting: bound.nesting };
    try {
      if (bodyForms.length === 1) {
        result = expectValue(await run(evaluate(bodyForms[0], bodyCtx), tryBound));
      } else {
        const bodyList = APair.fromArray(ctx.runCtx, bodyForms, false);
        result = expectValue(await run(evalBegin(bodyList, bodyCtx), tryBound));
      }
    } catch (error) {
      if (error instanceof GuardEscapeSignal) {
        caughtEscape = error;
      } else {
        caughtError = error instanceof Error ? error : new Error(String(error));
      }
    }

    // Containment is not a condition: budget, abort and host-runtime faults skip the catch
    // clause (finally still runs below) and rethrow.
    if (caughtError && catchClause && !isUncatchable(caughtError, signal)) {
      SpecialFormShapeError.invariant(catchClause instanceof APair, "try", "invalid catch clause");
      const catchCdr = catchClause.cdr;
      SpecialFormShapeError.invariant(catchCdr instanceof APair, "try", "invalid catch syntax");

      const varSpec = catchCdr.car;
      SpecialFormShapeError.invariant(varSpec instanceof APair, "try", "catch requires (var)");

      const varName = varSpec.car;
      SpecialFormShapeError.invariant(varName instanceof ASymbol, "try", "catch variable must be a symbol");

      const handlers = catchCdr.cdr;

      const catchResolver = ctxResolver(ctx).child("catch", "catch") as LexicalScopeWithInternals<Resolver>;

      // Bind the error. A `%raise` of a raw (non-Error) scheme value is stringified by the
      // trampoline's `failAndWrap` (`rawRaisedValues`' own doc comment above `run()`) —
      // recover the ORIGINAL raised value from that side channel when present, so a guard
      // clause like `(assq 'a condition)` sees the real structure R7RS §6.11 promises (raise
      // accepts ANY object), not a printed re-presentation of it.
      const rawRaised = caughtError instanceof ArrivalError ? rawRaisedValues.get(caughtError) : undefined;
      let errorValue: SchemeValue;
      // eslint-disable-next-line unicorn/no-negated-condition -- recover the original raised value first; the host-Error unwrap is the fallback
      if (rawRaised !== undefined) {
        errorValue = rawRaised;
      } else {
        // Unwrap an ArrivalError to the original raised value; the remaining catch path
        // only ever surfaces host `Error`s here (error()/make-error-object already produce
        // a real Error, and `ArrivalError.cause` carries it), so `caught` is an `Error`.
        const caught: Error =
          caughtError instanceof ArrivalError && caughtError.cause ? caughtError.cause : caughtError;
        // Conformance + security: a raw host `Error` here would make `error-object?`
        // return #f (non-conformant per §6.11) and leak host file paths (`.stack`/
        // `.fileName` are OWN properties the membrane's fast path hands across). Every
        // path re-presents to an `R7RSError` carrying only the message — the one Error
        // subtype the SchemeValue union admits as a value.
        errorValue = caught instanceof R7RSError ? caught : new R7RSError(caught.message);
        // Even a freshly-minted R7RSError carries an OWN `.stack` (V8 sets it on
        // construction) plus any inherited `.cause`/`.fileName`. The membrane's
        // own-property fast path would hand those host frames to Scheme code, so
        // strip them — the message is the only datum a §6.11 handler needs.
        const errObj = errorValue as { stack?: unknown; cause?: unknown; fileName?: unknown };
        delete errObj.stack;
        delete errObj.cause;
        delete errObj.fileName;
      }
      catchResolver.env.bind(varName, errorValue);

      try {
        // A catch handler running an unbounded computation (e.g. a recovery loop)
        // respects the same call bound.
        result = await run(evalBegin(handlers, { ...ctx, resolver: catchResolver, tail: false }), tryBound);
        markCrossingRaiseHandled(ctx.runCtx, caughtError);
        caughtError = null;
      } catch (error) {
        caughtError = error instanceof Error ? error : new Error(String(error));
      }
    }

    // finally is bounded by the same call bound; errors in it are swallowed (JS semantics).
    for (const finallyClause of finallyClauses) {
      const finallyCdr = finallyClause.cdr;
      try {
        // After an abort the signal is spent — finally runs on the deadline alone, capped at
        // FINALLY_GRACE_MS so cleanup still happens but can never run unbounded. (A spent
        // deadline leaves no time to clean up.)
        let finallyBound: RunOptions = tryBound;
        if (signal?.aborted === true) {
          const graceDeadline = performance.now() + FINALLY_GRACE_MS;
          finallyBound =
            deadline === undefined || graceDeadline < deadline
              ? { deadline: graceDeadline, budgetMs: FINALLY_GRACE_MS, nesting: bound.nesting }
              : { deadline, budgetMs, nesting: bound.nesting };
        }
        await run(evalBegin(finallyCdr, { ...ctx, tail: false }), finallyBound);
      } catch {
        // Errors in finally are ignored (per JS semantics)
      }
    }

    if (caughtEscape !== null) {
      throw caughtEscape;
    }

    if (caughtError) {
      throw caughtError;
    }

    return result!;
  })();

  // Cooperative: the clauses' own trampolines carry the call's bound, so the outer awaits (never
  // races) this promise — see COOPERATIVE_PROMISES.
  return yield cooperative(resultPromise);
}

// ============================================================================
// `[…]` / `{…}` collection literals — code-position lowering
// ============================================================================
// The reader mints literal NODES (a frozen `evalElements` AVector / a `literalForms`
// ADict) so `quote` yields them unchanged as data. In CODE position their
// elements EVALUATE (Clojure semantics): the node's own `arrival/tagless-final/lower`
// term (AVector.ts / ADict.ts) lowers ONCE (cached on the term, keyed by node
// identity) to the equivalent `(vector …)` / `(dict …)` application, which is then
// evaluated — so the semantics are BY CONSTRUCTION the documented equivalences
// (`{:k v}` ≡ `(dict :k v)`), including membrane marshaling and
// provenance. `#(…)` literals carry no flag and a non-literal ADict has no
// `literalForms`; both answer null from `lower()` and keep self-evaluating semantics.

/**
 * Post-substitution key fold for a quasiquote-instantiated `{…}` template
 * (`` `{,k v} `` — the reader admits unquote forms in key position, validated HERE
 * once the substituted value exists). Admits what `dict`'s own key fold admits:
 * `:keyword` symbols (self-evaluating), strings, and
 * bare symbols — everything folds to the same string key. Anything else (numbers,
 * composites) is doored: these literals feed JSON-shaped tool args, keys ARE strings.
 */
function foldSubstitutedDictKey(v: SchemeValue): string {
  if (v instanceof AString || v instanceof ASymbol) return foldKeyName(v);
  if (typeof v === "string") return v;
  throw new EvalError(
    `dict literal key substituted a non-string value (${String(v)}) — keys must be :keywords or "strings"`,
    {
      code: "E-DICT-BAD-KEY",
    },
  );
}

// ============================================================================
// Core Evaluator
// ============================================================================

/** Map of special form names to their handlers. `set!` / `delay` / `force` /
 *  `parameterize` are intentionally ABSENT (preamble purity omissions) — kept out
 *  of the table so env lookup reaches their door in the r7rs packs. The core macros
 *  (let-family, cond/case/…) are implemented as special forms for performance.
 *  A Map, not a plain object: dispatch keys are USER-controlled identifier names, and an
 *  object lookup of `toString`/`constructor`/`__proto__` would answer an inherited
 *  Object.prototype member as if it were a special form. */
const SPECIAL_FORMS = new Map<string, (rest: SchemeValue, ctx: EvalContext) => EvalGenerator>(
  Object.entries({
    if: evalIf,
    begin: evalBegin,
    quote: evalQuote,
    quasiquote: evalQuasiquote,
    define: evalDefine,
    lambda: evalLambda,
    let: evalLet,
    "let*": evalLetStar,
    letrec: evalLetrec,
    "letrec*": (rest, ctx) => evalLetrec(rest, ctx, "letrec*"), // R7RS: letrec* evaluates bindings left-to-right (same as our letrec impl)
    and: evalAnd,
    or: evalOr,
    cond: evalCond,
    case: evalCase,
    when: evalWhen,
    unless: evalUnless,
    do: evalDo,
    while: evalWhile,
    try: evalTry,
    // `raise` / `error` are deliberately NOT here: core.ts defines them as R7RS
    // procedures that walk *current-exception-handlers* (§6.11). Special-form dispatch
    // precedes env lookup, so a table entry would shadow them and leave the whole
    // exception tower (with-exception-handler / guard / raise-continuable) inert.
  }),
);

/**
 * Evaluate a Scheme expression (yield protocol: preamble FLAT TRAMPOLINE).
 *
 * The return widens SchemeValue to also admit Macro/Syntax: evaluating a bare symbol can
 * resolve a transformer — define-syntax expands to
 * `(define name (let ((g <transformer>)) (typecheck …) g))`, so the let-body resolves a
 * Syntax and returns it to be bound. Only the terminal return widens; yield-send stays
 * SchemeValue so trampoline consumers never see an expander escape through them. A direct
 * `run(evaluate(...))` seals with expectValue (a run/top-level result is never a bare
 * expander).
 */
export function* evaluate(
  code: SchemeValue,
  ctx: EvalContext,
): Generator<unknown, SchemeValue | Macro | Syntax, SchemeValue> {
  yield TICK;

  if (code === null || code instanceof ANil) {
    return code;
  }

  // Symbol lookup. A symbol can resolve to a value OR — via the define-syntax
  // mechanism (a `let`-bound transformer returned to be bound) — a Macro/Syntax.
  if (code instanceof ASymbol) {
    let value: SchemeValue | Macro | Syntax;
    try {
      value = resolvedBindingOrThrow(ctxResolver(ctx).resolve(code, ctx.runCtx), code);
    } catch (error) {
      // Bare-symbol miss has no pair frame yet — stamp the symbol so the door
      // can still show location / name on the host error surface.
      if (error instanceof ArrivalError && error.schemeStack.length === 0) {
        error.schemeStack.push({
          code,
          env_name: String(ctxResolver(ctx).env.__name__),
        });
      }
      throw error;
    }
    // The tap reports resolved VALUES; skip it for a macro/syntax binding (no value).
    if (!is_macro(value)) {
      ctx.tap?.onSymbolResolved?.(ctx.currentInvocation ?? null, code, value);
    }
    return value;
  }

  // `[…]` / `{…}` collection literals lower to `(vector …)` / `(dict …)` in code
  // position — see the collection-literal section header above. `lower()` answers
  // the cached application (preserving source location for EvalTap) when `code` IS
  // a reader literal in lowering position; every other value answers null.
  const lowered = code[tf("lower")]?.();
  const target = lowered instanceof APair ? lowered : code;
  if (!(target instanceof APair)) {
    return target;
  }

  // Tap: fire enter/exit for parsed Pairs (those carrying a `.location`); atoms and
  // macro-expansion-constructed Pairs (no location) are skipped.
  const tap = ctx.tap;
  if (tap && target.location !== undefined && (!ctx.nodeFilter || ctx.nodeFilter(target))) {
    const inv = tap.enter(target, ctx.currentInvocation ?? null, ctx.tail === true);
    const childCtx: EvalContext = { ...ctx, currentInvocation: inv };
    return yield {
      call: evaluatePair(target, childCtx),
      // Pass-through, tail-collapsible: on a tail call this slot's tap.exit composes
      // onto the replacement so it still fires when the tail chain returns.
      tail: true,
      // Surface the tap's substituted value back through the trampoline: `tap.exit`
      // computes provenance and returns a `withProvenance` clone via `{ value }`, so
      // the stamped clone — not the raw result — is what the surrounding
      // `define`/`let`/arg binds.
      onResolve: (value) => {
        const result = tap.exit(inv, { value: value as SchemeValue });
        return result && "value" in result ? result.value : undefined;
      },
      onReject: (error) => {
        tap.exit(inv, { error });
        return undefined;
      },
    };
  }

  return yield* evaluatePair(target, ctx);
}

// ── Not-callable doors ───────────────────────────────────────────────────────
// Both application-position invariants below are MODEL-REACHABLE (a model can
// trivially quote a call head or over-parenthesize), so per Rule 0 (assert
// internally, validate at the boundary) they throw plain doors, not `invariant()`:
// an `invariant()` failure prefixes "Invariant failed: ", reading like an engine
// bug rather than a program mistake. The door names the offending value's TYPE, not
// its content — a message echoing a quoted string head's own content reads like a
// failed TOOL CALL rather than the syntax mistake it is.

/**
 * Shared "operator position holds a non-callable value" door — used both by
 * `nonCallableHeadError` below (a literal head that isn't a string, e.g. a
 * bare number/vector/boolean) and by the post-dispatch site at the bottom of
 * `evaluatePair` (a COMPUTED head — `((f x) y)` — or any resolved value that
 * fell through every callable check). Names the actual scheme-visible type via
 * `type()` (dict/vector/pair/number/…) rather than `typeof`, which collapses
 * every boxed value to "object". The over-parenthesization hint targets `((call))` /
 * Python-habit `print(x)`, the most common route to a non-function value in call-head
 * position.
 */
function notCallableError(value: unknown): Error {
  if (value instanceof AVector && !value.evalElements) {
    return new NotCallableError("clojure-anon-fn", "vector");
  }
  const looksDictShaped = value instanceof AJSObject && isDictShaped(value.source);
  if (value instanceof ADict || looksDictShaped) {
    return new NotCallableError("dict", "dict");
  }
  return new NotCallableError("type", type(value));
}

/**
 * Door for a non-callable LITERAL directly in operator position —
 * `[("open-library/get_book_by_title" :title "…")]` or `(42 :x 1)`. A quoted string
 * head is the most common shape: a model writes a tool/symbol name as a STRING (data,
 * not a reference), so the door must NOT echo the string's content or it reads like
 * the tool itself failed. Every other literal type (number, vector, boolean, …) falls
 * through to the shared `notCallableError` door so the wording never drifts between
 * the two application-position sites.
 */
function nonCallableHeadError(first: SchemeValue): Error {
  if (first instanceof AString) {
    const content = first.valueOf();
    return new NotCallableError("quoted-string", "string", content);
  }
  return notCallableError(first);
}

function wrapGuardThunk(thunk: ALambda, onReject: (error: unknown) => void): ALambda {
  const base = thunk.origin;
  const wrapped = new ALambda({
    name: thunk.name,
    arity: thunk.arity,
    scope: thunk.scope,
    origin: base,
    descriptor: base.descriptor,
    runner: (values, thunkCallCtx, thunkCanBounce) => {
      try {
        const res = thunk[tf("apply")](values, thunkCallCtx, thunkCanBounce);
        if (is_promise(res)) {
          return res.then(undefined, (error: unknown) => {
            onReject(error);
            throw error;
          });
        }
        return res;
      } catch (error) {
        onReject(error);
        throw error;
      }
    },
  });
  wrapped.__name__ = thunk.__name__;
  wrapped.__params__ = thunk.__params__;
  return wrapped;
}

// `code`'s car/cdr are SchemeValues: every caller narrows via the evaluator's
// `is_pair` (→ `APair<SchemeValue, SchemeValue>`) before dispatching here, so the
// form head and tail are boxed scheme values, not the generic `unknown` slots
// `APair`'s default parameters carry for the membrane/reader boundary.
function* evaluatePair(code: APair<SchemeValue, SchemeValue>, ctx: EvalContext): EvalGenerator {
  const first = code.car;
  const rest = code.cdr;

  // Error-report frame. The debug name is the lexical frame's `__name__` (the
  // LexicalScope env underlying the resolver) — `resolver.env`.
  const frame: StackFrame = {
    code,
    env_name: String(ctxResolver(ctx).env.__name__),
    procedure: first instanceof ASymbol ? symbol_name(first) : undefined,
  };

  // Head and args evaluate NON-tail; only the final fn.apply is tail (preamble TAIL
  // PROPAGATION). The parent's tail flag passes into the special handler, which threads
  // it to its own terminal sub-expression.
  const nonTailCtx: EvalContext = ctx.tail ? { ...ctx, tail: false } : ctx;

  // Special-form dispatch, PURE VALUE-FIRST: a head resolving to an AKernelKeyword marker
  // dispatches the handler by the marker's NAME, so special-ness travels with the VALUE
  // (aliasable via `(define => lambda)`). Unbound names still dispatch kernel syntax if no
  // binding shadows them (`resolved === undefined`), while ANY lexical or top-level binding
  // (`(let ((if 5)) (if))`, `(define (cond x) ...)` ) shadows the special form cleanly.
  if (first instanceof ASymbol && !(first instanceof AKeywordSymbol)) {
    const resolved = ctxResolver(ctx).lookup(first.__name__, ctx.runCtx);
    const handler =
      resolved instanceof AKernelKeyword
        ? SPECIAL_FORMS.get(resolved.name)
        : resolved === undefined
          ? SPECIAL_FORMS.get(symbol_name(first))
          : undefined;
    if (handler) {
      const formSiteId = siteIdOf(code);
      const formCtx = formSiteId === ctx.formSiteId ? ctx : { ...ctx, formSiteId };
      // Pass-through dispatch — the special form's result IS this Pair's result; tail so a
      // tail call from its terminal expression collapses this frame too.
      return yield { call: handler(rest, formCtx), frame, tail: true };
    }
  }

  // Operator position admits a value (procedure) OR — when the head is a symbol resolving
  // to one — a `Macro`/`Syntax` expander (split below by `is_expandable`/`is_applyable`). A
  // computed head (pair) or a literal head can only be a value: macros are not first-class.
  const computedHead = first instanceof APair;
  let fn: SchemeValue | Macro | Syntax;
  if (computedHead) {
    fn = yield { call: evaluate(first, nonTailCtx), frame };
    if (is_promise(fn)) {
      fn = yield fn;
    }
    if (is_expandable(fn)) {
      throw notCallableError(fn);
    }
  } else if (first instanceof ASymbol) {
    try {
      fn = resolvedBindingOrThrow(ctxResolver(ctx).resolve(first, ctx.runCtx), first);
    } catch (error) {
      // Call-head unbound throws BEFORE this pair yields `{ call, frame }` onto the
      // trampoline — so failAndWrap would only see parent frames. Stamp THIS pair
      // (the form that was applied) as the innermost scheme stack frame first.
      if (error instanceof ArrivalError && error.schemeStack.length === 0) {
        error.schemeStack.push(frame);
      }
      throw error;
    }
    // Fire the tap on this call-head fast path (it bypasses `evaluate()`), else tracers
    // miss every function name's resolved value. Skip it for a macro/syntax operator.
    if (!is_macro(fn)) {
      ctx.tap?.onSymbolResolved?.(ctx.currentInvocation ?? null, first, fn);
    }
  } else {
    // Only apply-term values are first-class heads — bare host fns are doored.
    if (!is_applyable(first)) {
      throw nonCallableHeadError(first);
    }
    fn = first;
  }

  // RAW-ARG discipline FIRST (keyword → macro-expand → apply → non-callable):
  // a head carrying TF_EXPAND is a macro/syntax transformer — consumes UNEVALUATED
  // operands, hands back a replacement FORM. Dispatched STRUCTURALLY (is_expandable),
  // not by instanceof — calling discipline travels with the value's terms. Macros are
  // not first-class (a computed head can only be a value).
  if (is_expandable(fn)) {
    const useResolver = ctxResolver(ctx);
    const evalArgs = {
      // Macro's `this` is the use-site LEXICAL frame (Macro.invoke). Sourced FROM
      // the resolver so env/resolver stay structurally synced.
      env: useResolver.env,
      // Use-site resolver; hygiene consults the def-time Resolver a Syntax captures.
      resolver: useResolver,
      runCtx: ctx.runCtx,
    };

    // TF_EXPAND reconciles both transformer shapes into `{ expr, scope? }`:
    // Syntax supplies hygiene scope (matches FULL code); define-macro fexpr omits
    // scope (consumes keyword-stripped code.cdr). The term carries that code-vs-rest
    // off-by-one, so the gate need not.
    const expansion = fn[TF_EXPAND](code, evalArgs);
    // expr may be a promise (async define-macro __fn__); await before evaluating.
    let expr = expansion.expr;
    if (is_promise(expr)) {
      expr = yield expr;
    }

    // Data-marked expansion is literal data — no further evaluation.
    if (is_data_marked(expr)) {
      return expr;
    }

    // A procedural macro (define-macro / quasiquote) builds its expansion span-less, so the
    // tap would skip every call in it. Stamp the use site's span (syntax-rules does the same
    // at its template-instantiation seam); a span-bearing expansion is left alone.
    if (code.location !== undefined) expr = stampUseSiteSpan(expr, code.location);

    // Hygiene scope (Syntax) → fresh Resolver over that scope, still resolving
    // builtins through the run's capability base (thread evalArgs.resolver's
    // capabilities, NOT a glass re-derivation from the null-rooted merge env).
    // Scope-less (fexpr) → use-site ctx. Either way the expansion takes the
    // PARENT's tail flag: a TCO-critical form rewritten through a macro
    // (`when` → `(if test body)`) must keep its tail position — form-returning
    // gives a tail-position macro the same O(1) TCO as a special form
    // (transformer is Exp→Exp; it must never evaluate inside itself).
    const nextMacroDepth = (ctx.macroDepth ?? 0) + 1;
    if (nextMacroDepth > 1000) {
      throw new EvalError("macro expansion exceeded maximum recursion depth", {
        code: "E-MACRO-RECURSION-LIMIT",
        hint: "ensure recursive syntax-rules patterns reach a base case before expanding infinitely",
      });
    }
    const expansionCtx: EvalContext = expansion.scope
      ? {
          ...ctx,
          resolver: new Resolver(expansion.scope, evalArgs.resolver.capabilities, undefined, evalArgs.resolver.meta),
          macroDepth: nextMacroDepth,
        }
      : { ...ctx, macroDepth: nextMacroDepth };
    let result = yield { call: evaluate(expr, expansionCtx), tail: true };
    if (is_promise(result)) {
      result = yield result;
    }
    return result;
  }

  // Syntax-shaped macro doors (define-macro, defmacro, syntax-case, …) fire before
  // evaluating their syntactic operands so invalid/unbound arg forms don't mask the door.
  if (fn instanceof DoorProcedure && fn.door.syntax) {
    return enterCallSite(
      ctx.runCtx,
      ctx.currentInvocation,
      ctx.closureCall,
      code,
      () => fn[tf("apply")](),
      ctx.exceptionHandlers,
    );
  }

  // EVAL-ARG discipline: a head carrying tf("apply") is a procedure — operands
  // evaluate first. is_applyable alone is the call-head gate (every ACallable
  // declares the apply term; self-applying keywords too). Macro case returned above.
  if (is_applyable(fn)) {
    const argsResult = yield { call: evaluateArgs(rest, nonTailCtx) };
    invariant(Array.isArray(argsResult), "evaluateArgs must return array");
    const args = argsResult;

    // Thread the dynamic call site so user lambdas invoked from native JS
    // (map/filter) pick up THIS Pair's invocation as parent. Two-pronged:
    // (a) module-level holder for synchronous HOF iteration; (b) per-lambda
    // wrapper for HOFs that recurse via promises (reduce/fold/find fire from
    // a microtask AFTER finally restores the holder) — wrapLambdaArgs re-installs
    // per invocation so iter N+1 still sees the right parent.
    //
    // canBounce = is_lambda(fn) opts a Scheme lambda into the bounce protocol.
    const dynSite = ctx.currentInvocation;
    // Built ONCE and threaded WHOLE through the apply term. fn is passed as the
    // resolved value (docs/execution.md §CALLCTX) so makeCallCtx enriches callCtx
    // with that capability's configuration/resources when one was associated at
    // bind time — WeakMap miss (no-op) for every callable with no activation.
    const callCtx = makeCallCtx(
      ctx.runCtx,
      dynSite as InvocationLike | undefined,
      undefined,
      fn,
      ctx.resolver,
      ctx.closureCall,
      ctx.exceptionHandlers,
      ctx.branchSignal,
    );
    // A lambda bounces its body; the `apply` primitive forwards the permission to the callee
    // it spreads onto (R7RS §3.5: apply in tail position is a tail call).
    const canBounce = is_lambda(fn) || isApplyPrimitive(fn);
    const wrappedArgs = wrapLambdaArgs(args, dynSite, ctx.exceptionHandlers, ctx.closureCall, code);
    const isGuardEval = fn instanceof ANativeProcedure && fn.name === "%guard-eval";
    let guardedThunkError: unknown;
    let hasGuardedThunkError = false;
    const effectiveArgs =
      isGuardEval && wrappedArgs[0] instanceof ALambda
        ? [
            wrapGuardThunk(wrappedArgs[0], (err) => {
              guardedThunkError = err;
              hasGuardedThunkError = true;
            }),
            ...wrappedArgs.slice(1),
          ]
        : wrappedArgs;
    // A callable VALUE dispatches through its apply term with the computed `canBounce`
    // (the whole `callCtx` threaded explicitly, no `this`-smuggling); an ALambda bounces in
    // tail position, an ANativeProcedure ignores canBounce. NOT `applyCallback`, which forces
    // canBounce=false (the HOF-callback contract).
    const result = enterCallSite(
      ctx.runCtx,
      dynSite,
      ctx.closureCall,
      code,
      () => fn[tf("apply")](effectiveArgs, callCtx, canBounce) as SchemeValue,
      ctx.exceptionHandlers,
    );

    // Bounce result — the callee handed back its body generator (preamble BOUNCE
    // PROTOCOL). In tail position, yield a `tailCall` so the trampoline collapses the
    // whole tail tower. Otherwise push the body as a sub-call marked `tail` (this
    // `return yield { call }` is itself pass-through), so a tail call from INSIDE the
    // body still collapses up to — but not through — the non-tail consumer beneath this
    // frame (e.g. the evaluateArgs collector when the callee is an argument).
    if (is_bounce(result)) {
      if (ctx.tail) {
        return yield { tailCall: { generator: result.generator, frame } } as unknown as SchemeValue;
      }
      return yield { call: result.generator, frame, tail: true };
    }

    // Retrospective-stream emission hook for non-baked Rosetta procedures (e.g. hostFnToCallable);
    // baked symbol.rosetta emits directly in common/symbols/rosetta.ts without needing EvalTrace.
    if (fn instanceof ARosettaProcedure && fn.membrane === undefined) {
      notePotentialRosettaExit(ctx.runCtx, ctx.currentInvocation, result, ctx.closureCall);
    }

    if (is_promise(result)) {
      if (isGuardEval) {
        return yield result.then((val) => {
          if (hasGuardedThunkError) {
            markCrossingRaiseHandled(ctx.runCtx, guardedThunkError);
          }
          return val;
        });
      }
      return yield result;
    }
    if (isGuardEval && hasGuardedThunkError) {
      markCrossingRaiseHandled(ctx.runCtx, guardedThunkError);
    }
    return result;
  }

  // Nothing above matched — fn is not a callable kind. (A borrowed JS function crosses
  // the membrane as #void, so it never reaches here as a call head.)
  throw notCallableError(fn);
}

function isCompoundExpr(expr: SchemeValue): boolean {
  return expr instanceof APair || expr instanceof AVector || expr instanceof ADict;
}

function silencePending(pending: readonly { readonly promise: Promise<unknown> }[]): void {
  for (const p of pending) {
    void p.promise.catch(() => {});
  }
}

function* evaluateSequential(
  exprs: readonly SchemeValue[],
  ctx: EvalContext,
): Generator<unknown, SchemeValue[], SchemeValue> {
  const out: SchemeValue[] = [];
  for (const expr of exprs) {
    let value = yield { call: evaluate(expr, ctx) };
    if (is_promise(value)) value = yield value;
    out.push(value);
  }
  return out;
}

/**
 * Evaluate independent expressions (arguments or `let` RHS bindings) concurrently.
 * Skips Task/Promise allocation unless at least two items are compound expressions (calls/literals); runs cooperatively on the evaluator trampoline.
 */
function* evaluateParallel(
  exprs: readonly SchemeValue[],
  ctx: EvalContext,
): Generator<unknown, SchemeValue[], SchemeValue> {
  if (exprs.length <= 1) {
    return yield* evaluateSequential(exprs, ctx);
  }
  let compoundCount = 0;
  for (const expr of exprs) {
    if (isCompoundExpr(expr)) {
      compoundCount += 1;
      if (compoundCount >= 2) break;
    }
  }
  if (compoundCount < 2) {
    return yield* evaluateSequential(exprs, ctx);
  }

  const needCoords =
    ctx.runCtx.emission !== undefined ||
    ctx.runCtx.effects !== undefined ||
    ctx.runCtx.reads !== undefined ||
    ctx.runCtx.resourcePaths !== undefined;
  const branchWindows = needCoords ? openParallelBranches(ctx.runCtx, ctx.closureCall, exprs.length) : undefined;

  const parentSignal = ctx.branchSignal?.() ?? ctx.runCtx.bound.signal;
  let groupController: AbortController | undefined;
  let groupSignal: AbortSignal | undefined;
  const ensureGroupSignal = (): AbortSignal => {
    if (groupSignal === undefined) {
      groupController = new AbortController();
      groupSignal =
        parentSignal === undefined ? groupController.signal : AbortSignal.any([parentSignal, groupController.signal]);
    }
    return groupSignal;
  };
  const baseBound = ctx.runCtx.bound;
  const branchRunOpts: RunOptions = {
    signal: parentSignal,
    ...(baseBound.deadline === undefined ? {} : { deadline: baseBound.deadline }),
    ...(baseBound.budgetMs === undefined ? {} : { budgetMs: baseBound.budgetMs }),
    nesting: baseBound.nesting,
  };

  const results: SchemeValue[] = Array.from({ length: exprs.length });
  const pending: { readonly index: number; readonly promise: Promise<SchemeValue | Macro | Syntax> }[] = [];

  for (let i = 0; i < exprs.length; i++) {
    const branchWindow = branchWindows?.[i];
    const branchCtx: EvalContext = {
      ...ctx,
      tail: false,
      branchSignal: ensureGroupSignal,
      ...(branchWindow === undefined ? {} : { closureCall: branchWindow }),
    };
    let outcome: SyncMaybeResult<SchemeValue | Macro | Syntax>;
    try {
      outcome = runMaybeSync(evaluate(exprs[i]!, branchCtx), branchRunOpts, ensureGroupSignal);
    } catch (error) {
      if (pending.length > 0) {
        ensureGroupSignal();
        groupController?.abort(new DOMException("parallel sibling failed; cancelling", "AbortError"));
        silencePending(pending);
      }
      throw error;
    }
    if (outcome.sync) {
      results[i] = outcome.value as SchemeValue;
    } else {
      pending.push({ index: i, promise: outcome.promise });
    }
  }

  if (pending.length === 0) return results;

  yield cooperative(
    new Promise<void>((resolve, reject) => {
      let remaining = pending.length;
      let settled = false;
      for (const { index, promise } of pending) {
        promise.then(
          (value) => {
            if (settled) return;
            results[index] = value as SchemeValue;
            remaining -= 1;
            if (remaining === 0) {
              settled = true;
              resolve();
            }
          },
          (error: unknown) => {
            if (settled) return;
            settled = true;
            ensureGroupSignal();
            groupController?.abort(new DOMException("parallel sibling failed; cancelling", "AbortError"));
            silencePending(pending);
            reject(error);
          },
        );
      }
    }),
  );
  return results;
}

function* evaluateArgs(rest: SchemeValue, ctx: EvalContext): Generator<unknown, SchemeValue[], SchemeValue> {
  const exprs: SchemeValue[] = [];
  let node: SchemeValue = rest;
  while (node instanceof APair) {
    exprs.push(node.car);
    node = node.cdr;
  }
  SpecialFormShapeError.invariant(node instanceof ANil || node === null, "apply", "improper list in function call");
  return yield* evaluateParallel(exprs, ctx);
}
