/**
 * Public `exec`/`parse` entry: bridges the reader (reader/parse.ts) to the
 * generator evaluator. Every run resolves through the self-hosted `Vocabulary`
 * (env/vocabulary.ts + env/base-roster.ts). Drives each top-level form through
 * `run()`.
 */
import { ResolvingAmbient, AmbientRuntime, isAmbientRuntime, type EnvWithInternals } from "../env/AmbientRuntime.js";
import { buildVocabulary, buildVocabularyMetadata, type Vocabulary } from "../env/vocabulary.js";
import { assembleRun, preludeDefinesOf, vocabularyOf } from "../env/assemble-run.js";
import { BASE_ROSTER } from "../env/base-roster.js";
import { inferenceEnv } from "../env/inference-env.js";
import run, { evaluate, expectValue, type EvalTap, type TurnDefineTracker } from "./evaluator.js";
import { ArrivalError, AmbientShapeError, isHostRuntimeBug, OutputContractError, R7RSError } from "../errors.js";
import { HYGIENE_BINDINGS_KEY, Resolver } from "./Resolver.js";
import { Capabilities } from "./Capabilities.js";
import { LexicalScope } from "./LexicalScope.js";
import { sealResolutionChain, type CompiledResolutionChain } from "./CompiledResolutionChain.js";
import { StaticValidationError, type Diagnostic } from "../static-validation/validate-program.js";
import { EnvCapability } from "../common/capability.js";
import type { EvalPreludeInto, EvalSchemeInto, SchemeEnv } from "../common/scheme-env.js";
import { parse as readerParse, parseSync as readerParseSync } from "../reader/parse.js";
import { expandProgram, isExpandedProgram } from "./expand-program.js";
import { parseProgram, validateAgainstResolution, type ParsedProgram } from "./exec-phases.js";
import { validateCallbackEffects, type Classifier } from "../provenance/lineage.js";
import { schemaContainsNamed, type SymbolProvenanceMeta } from "../common/symbols/_bake.js";
import { scopeId } from "../provenance/scope-id.js";
import { isPair } from "../provenance/surface.js";
import {
  applyMembraneClosure,
  CONSTANT_CTX,
  RunContext,
  type MembraneClosure,
  type RunEmission,
  type RunPlayback,
} from "../run/RunContext.js";
import { disposeRunContext, onRunContextDispose } from "../run/run-lifecycle.js";
import type { DisplaySink, NoteSink } from "../run/note-sink.js";
import type { RunCache } from "../run/run-cache.js";
import type { EffectLog } from "../run/effect-log.js";
import { checkReadWriteGuard, type ReadGuard } from "../run/read-guard.js";
import type { ResourcePathLog } from "../run/resource-paths.js";
// TYPE-ONLY (erased — no runtime scheme-zod edge): exec exit contract's schema type.
import type { output as ZodOutputOf, ZodType } from "../common/scheme-zod/index.js";
import type { AListAlike, SchemeValue } from "../values/types.js";
import { isAliasDef } from "../common/capability-internals.js";
import { jsToScheme, toJS } from "../membrane/rosetta.js";
import { openRegionScope, withRegionScope } from "../membrane/region-scope.js";
import { AKernelKeyword } from "../values/AKernelKeyword.js";
import { AValue } from "../values/primitives/AValue.js";
import { theVoid } from "../values/primitives/AVoid.js";
import { DoorProcedure } from "../values/primitives/ACallable.js";
import { is_callable_value, is_promise } from "../values/value-guards.js";
import { ANativeProcedure } from "../values/primitives/ANativeProcedure.js";
import { ARosettaProcedure } from "../values/primitives/ARosettaProcedure.js";
import { getArrivalWasmSync, isArrivalWasmReady } from "../wasm-host/engine-loader.js";
import { validateSourceViaWasm } from "../wasm-host/static-validate.js";

// ── CALL BOUND ARMING ───────────────────────────────────────────────────────
// Bounds are per CALL (docs/execution.md §5). Each entry computes the absolute deadline ONCE,
// arms it on the run handle (`runCtx.bound`) for the call's extent, and releases in `finally`;
// every nested trampoline reads the same holder, so the whole call is bounded at every depth.

/** Arm this call's bound on `runCtx`. Public entries (`inherit` false) throw
 *  RunContextBusyError on an already-armed run. Internal sub-program entries (`inherit` true:
 *  `require`, prelude eval) INHERIT an armed bound untouched only when genuinely nested — the
 *  caller supplied neither its own signal nor budgetMs; supplying either on an armed run is a
 *  concurrent call and a door (never silently dropped). A call passing no signal falls back to
 *  the mint-time seed signal. */
function armCall(
  runCtx: RunContext,
  signal: AbortSignal | undefined,
  budgetMs: number | undefined,
  inherit = false,
): { release(): void; fail(): void } {
  const bound = runCtx.bound;
  // Inherited (nested) arm: the OWNING call decides failure — a nested failure a `try` catches
  // must not cancel the rest of the call.
  if (inherit && bound.armed && signal === undefined && budgetMs === undefined) {
    return { release() {}, fail() {} };
  }
  const deadline = budgetMs === undefined ? undefined : performance.now() + budgetMs;
  const token = bound.arm({ signal: signal ?? bound.seedSignal, deadline, budgetMs });
  return { release: () => bound.disarm(token), fail: () => bound.abortCall() };
}

/** Evaluate ONE top-level form under the armed call bound. Host TypeErrors unwrap to the
 *  original (user-facing) error; host-runtime BUGS keep their internal-error wrapper. */
async function runOne(
  expr: SchemeValue,
  resolver: Resolver,
  runCtx: RunContext,
  tap: EvalTap | undefined,
  nodeFilter: ((node: AListAlike) => boolean) | undefined,
  tracked: boolean,
  turnDefines?: TurnDefineTracker,
  allowRedefine = false,
): Promise<SchemeValue> {
  const runForm = () =>
    run(
      evaluate(expr, { resolver, tap, nodeFilter, signal: runCtx.bound.signal, runCtx, turnDefines, allowRedefine }),
      runCtx.bound,
    );
  // Call-time observation: closures defined under another run's tap read THIS one (RunObservation).
  const rootSite = runCtx.observation.rootSite ?? (isPair(expr) ? scopeId(expr) : undefined);
  const observation = runCtx.observation.arm(tap, nodeFilter, rootSite);
  try {
    return expectValue(await (tracked && runCtx.reads ? runCtx.reads.tracker.region(runForm) : runForm()));
  } catch (error) {
    if (error instanceof ArrivalError && error.cause instanceof TypeError && !isHostRuntimeBug(error.cause))
      throw error.cause;
    throw error;
  } finally {
    runCtx.observation.disarm(observation);
  }
}

interface RunFormsOutcome {
  readonly values: SchemeValue[];
  readonly turnDefines: TurnDefineTracker;
}

/** The per-form loop shared by {@link execState} and {@link execStateOverFrame}. */
async function runForms(
  forms: readonly SchemeValue[],
  resolver: Resolver,
  runCtx: RunContext,
  { tap, nodeFilter }: { tap: EvalTap | undefined; nodeFilter: ((node: AListAlike) => boolean) | undefined },
): Promise<RunFormsOutcome> {
  const results: SchemeValue[] = [];
  const turnDefines: TurnDefineTracker = {
    defined: new Set<string | symbol>(),
    hasPriorForm: false,
    currentResolver: resolver,
    didBind: false,
  };
  for (const expr of forms) {
    results.push(await runOne(expr, turnDefines.currentResolver, runCtx, tap, nodeFilter, true, turnDefines));
    turnDefines.hasPriorForm = true;
    if (runCtx.reads !== undefined && runCtx.effects !== undefined && runCtx.cache?.mode !== "replay") {
      checkReadWriteGuard(runCtx.effects.entries, runCtx.reads.tracker.log, runCtx.reads.writeSetOf);
    }
  }
  return { values: results, turnDefines };
}

/**
 * INTERNAL BAKE SEAM — not reachable through public ExecOptions. Evaluate parsed
 * `source` against a live `frame`: a Resolver wrapping `frame` alone composes
 * `capabilities = new Capabilities(frame)`, so defines land in `frame` and
 * builtins resolve up its OWN `__parent__` chain.
 *
 * Production seams that need a literal live-frame bake:
 *   - `buildVocabulary`'s Pass-2 `symbol.define`/`defineSyntax` evaluator
 *     (`capabilityEvalScheme` — `frame` is vocabulary.ts's null-rooted bakeEnv)
 *   - `assembleRun`'s per-run prelude pass (`preludeEvalScheme` — `frame` is
 *     assemble-run.ts's discarded preludeScope)
 *
 * `runCtx` reused when supplied (prelude pass threads its own run's handle);
 * absent (define-bake, no run) ⇒ a throwaway one is minted and disposed here.
 */
export async function execInFrame(
  source: string | readonly SchemeValue[],
  frame: AmbientRuntime,
  runCtx?: RunContext,
): Promise<unknown[]> {
  const forms = Array.isArray(source)
    ? (source as readonly SchemeValue[])
    : (await parseProgram(source as string)).forms;
  const runResolver = new Resolver(frame);
  const ownRunCtx = runCtx === undefined;
  const actualRunCtx = runCtx ?? new RunContext({ strict: false });
  const callBound = armCall(actualRunCtx, undefined, undefined, true);
  try {
    const results: SchemeValue[] = [];
    for (const expr of forms) {
      results.push(await runOne(expr, runResolver, actualRunCtx, undefined, undefined, false, undefined, true));
    }
    return results.map((v) => applyMembraneClosure(actualRunCtx, () => toJS(v)));
  } catch (error) {
    callBound.fail();
    throw error;
  } finally {
    callBound.release();
    if (ownRunCtx) await disposeRunContext(actualRunCtx);
  }
}

// Build-time evalScheme — injected into buildVocabulary's Pass-2 define bake.
// Shared across every run of a given tuple; no runCtx to carry.
const capabilityEvalScheme: EvalSchemeInto = (env, source, forms) => {
  if (!isAmbientRuntime(env))
    throw new AmbientShapeError("capability define-bake", "expected a concrete AmbientRuntime");
  return execInFrame((forms as readonly SchemeValue[] | undefined) ?? source, env);
};

// Per-run prelude evalScheme — carries THIS run's runCtx so a resource-touching
// prelude verb spawns/reads THIS run's bag.
const preludeEvalScheme: EvalPreludeInto = (env, source, runCtx) => {
  if (!isAmbientRuntime(env)) throw new AmbientShapeError("prelude evalScheme", "expected a concrete AmbientRuntime");
  return execInFrame(source, env, runCtx);
};

export interface ExecOptions {
  /** Run's MODEL-FACING NOTE CHANNEL (run/note-sink.ts). Rides onto
   *  RunContext.notes. A caller that RENDERS an observation (MCP runner) mints
   *  one and drains it after the call; everyone else omits it. */
  notes?: NoteSink;
  /** DISPLAY channel — where the MCP runner's `display` affordance records what
   *  a model asked to see. Arrival binds no display verb; this is the seam a
   *  HOST uses to offer one without the language acquiring an IO surface. */
  display?: DisplaySink;
  /**
   * EnvCapability packs assembled onto the self-hosted base (BASE_ROSTER,
   * folded in automatically). A bare `exec(code)` is the degenerate case
   * (`capabilities` empty — closure is just BASE_ROSTER).
   */
  capabilities?: readonly EnvCapability[];
  /**
   * SHARED CONFIG BAG for `capabilities` (inert without them). ONE object
   * handed to buildVocabulary, which threads it to every capability: each
   * validates its OWN slice against its configuration zod schemas. Reference-
   * shared, never cloned: the SAME raw object reaches a capability's root AND
   * dep appearances, so the closure-walk's identity dedup matches by IDENTITY
   * instead of tripping VocabularyCapabilityConflictError.
   */
  config?: object;
  /**
   * Lexical root the run's top-level defines land in. Pass a persistent
   * {@link LexicalScope} across calls for REPL-style multi-step accumulation;
   * default is a fresh isolated root (LexicalScope.fresh()). Builtins still
   * resolve through the capability base.
   */
  scope?: LexicalScope;
  /**
   * REUSE an existing RunContext (REPL continuity) instead of minting a fresh
   * one. CALLER-owned: exec/execState will NOT dispose it. For a bare `exec()`,
   * a self-minted RunContext is disposed at call end unless the call exports a
   * Scheme callable (in which case the RunContext stays live for the exported
   * wrapper until GC). Also honored by {@link execExpr}.
   */
  runCtx?: RunContext;
  /**
   * Pre-parsed program — skip the reader (parse-once-run-many,
   * {@link parseProgram}). When set, the `code` argument is ignored. The
   * program's READER strictness is its own stamped identity
   * (ParsedProgram.strict); ExecOptions.strict keeps governing the RUN mode.
   */
  program?: ParsedProgram;
  /**
   * MODULE-EVAL RESOLVER PASSTHROUGH — consumed by {@link execExpr} only;
   * exec/execState ignore it. Evaluate through an EXISTING composed Resolver
   * instead of building one from the default base. THE seam `(require …)` uses:
   * a required module's forms must resolve through the SAME scope+capability
   * composition as the requiring program. Obtained via `this.resolver` at the
   * require apply (`runResolverOf`).
   */
  resolver?: Resolver;
  tap?: EvalTap;
  /** Predicate to suppress tap firing for specific nodes (atoms always skipped).
   *  Piped to EvalContext.nodeFilter (evaluator.ts) — domain is full AListAlike. */
  nodeFilter?: (node: AListAlike) => boolean;
  /**
   * Execution-budget signal. When aborted, the trampoline throws at the next
   * iteration boundary. See EvalContext.signal (evaluator.ts) — the 5ms
   * event-loop yield does NOT bound CPU, so `(define (loop) (loop))` needs an
   * external bound for sandbox use.
   */
  signal?: AbortSignal;
  /**
   * Wall-clock execution budget (ms). INTERNAL bound: trampoline throws
   * ArrivalError(/budget/) once budgetMs elapses, checked at the same iteration
   * boundary that yields to the event loop. Composable with signal — whichever
   * fires first wins.
   */
  budgetMs?: number;
  /**
   * THE RUN CACHE (run/run-cache.ts). When set, rides onto RunContext.cache and
   * every baked rosetta penetration is intercepted per the mode law
   * (docs/execution.md §MODE-LAW). Unset ⇒ no interception. Session identity
   * (epoch/roster/configDigest) is the session layer's concern, checked BEFORE
   * a cache is handed to a run.
   */
  cache?: RunCache;
  /**
   * THE EFFECT LOG (run/effect-log.ts). When set, rides onto RunContext.effects,
   * arming the burst gather (docs/execution.md §BURST). A SIBLING of cache, not
   * a field on it. Unset ⇒ sink fires immediately. Draining the log is HOST
   * territory; this option only wires the gather.
   */
  effects?: EffectLog;
  /**
   * THE READ GUARD (run/read-guard.ts). When set, rides onto RunContext.reads,
   * arming the read-tracking region + read∩write deferral guard
   * (docs/execution.md §READ-GUARD). Unset ⇒ no tracking. A reads with no
   * writeSetOf armed never crashes — the guard degrades to a no-op.
   */
  reads?: ReadGuard;
  /**
   * Opt-in runtime assert that every CQS path segment is a string (default false).
   * Type-level `ResourcePath` is the law; use this in non-prod harnesses to catch
   * producers that smuggle non-strings past TS. Rides onto RunContext.strictCQSstrings.
   */
  strictCQSstrings?: boolean;
  /**
   * Override the per-run resource-path prior-effect log (run/resource-paths.ts).
   * Default: fresh MemoryResourcePathLog on ordinary mint. Harness spies inject here
   * (same channel as cache/effects/reads). CONSTANT_CTX stays facility-off.
   */
  resourcePaths?: ResourcePathLog;
  /**
   * Host wrap around every membrane interaction (docs/execution.md §REACTIVITY).
   * Rides onto RunContext.membraneClosure. Unset ⇒ identity. Reentrant — a wrap's
   * `work()` may itself cross. Reverse-membrane wrappers close over this run's
   * wrap at mint, so a late JS→Scheme call after exec returns still sees it.
   */
  membraneClosure?: MembraneClosure;
  /**
   * Channel 7 — where this run's provenance records land (docs/execution.md §3). Rides onto
   * RunContext.emission. Unset ⇒ emission off.
   */
  emission?: RunEmission;
  /** Optional resume playback oracle (`playback → live` on underflow). */
  playback?: RunPlayback;
  /** Region-silent run (hermetic replay). Rides onto RunContext.silent. Default false. */
  silent?: boolean;
  /** Eager value-plane stamps (hermetic replay). Rides onto RunContext.eagerStamps. Default false. */
  eagerStamps?: boolean;
  /**
   * THE EXIT CONTRACT. When supplied, the LAST form's result is validated
   * against this schema at the exit boundary — AFTER toJS unwrap, so the schema
   * describes the plain-JS value exec hands back. A mismatch throws a teaching
   * door naming expected vs got — the outbound twin of define/overridable's
   * validation. Parse RESULT replaces the last element (transforms apply),
   * driving the static return type. Consumed by exec only — execState/execExpr
   * hand back boxed values and perform no exit validation.
   */
  output?: ZodType;
  /**
   * Interpreter-level NIL-TOLERANCE mode. When true, projection ops
   * (car/cdr and friends) applied to null/nil THROW instead of resolving
   * tolerantly to nil. Default false is TOLERANT. Threaded through
   * RunContext.strict; the inference-plane car/cdr read it off ctx.runCtx.strict.
   * A wrong-TYPE arg throws in BOTH modes — tolerance is scoped to absence.
   */
  strict?: boolean;
  /**
   * THE STATIC VALIDATION PASS. `"on"` runs validateProgram over the parsed
   * forms against the sealed chain + session scope after parse, before the
   * first form evaluates; error-tier diagnostics throw ONE StaticValidationError
   * carrying the COMPLETE list. Also opts this run's capability lowering into
   * degradation: "doors".
   *
   * DEFAULT `"off"` (opt-in). exec is the low-level primitive the door/purity/
   * typo LAW suites use to exercise RUNTIME behavior; a global default flip
   * turns law assertions into parse-phase throws. Production entry points
   * (DiscoveryTool.call, runProgram) opt IN by passing `"on"`.
   */
  staticValidation?: "on" | "off";
}

/**
 * COMPLEX tier — "run, get reusable state": boxed, provenance-bearing results
 * PLUS the session handles a caller needs to continue or introspect. Not a
 * membrane crossing — hands boxed state to JS-side tooling (law tests, REPL,
 * arrival-chain). exec (SIMPLE tier) delegates here and unwraps.
 */
export interface ExecState {
  /** Boxed, provenance-bearing results — one per top-level form. */
  readonly values: readonly SchemeValue[];
  /**
   * The run's lexical accumulation handle — the SAME type ExecOptions.scope
   * accepts. When the caller passed scope, this IS that object; when not, it
   * wraps the run's lexicalRoot so a follow-up execState continues the session.
   */
  readonly scope: LexicalScope;
  readonly runCtx: RunContext;
}

/**
 * SHARED SEALED CHAIN, memoized ONCE per {@link Vocabulary} OBJECT (WeakMap so
 * it's GC'd with the tuple's own memo entry). Base symbols are ordinary members
 * of the tuple's map (BASE_ROSTER folded in by execStateViaVocabulary), so this
 * bind loop is costly — amortize across every run sharing the tuple.
 *
 * `chainFrame` is NULL-ROOTED — the ambient species ("I exist before program
 * start and I'm static," never attributed to any run). Exists only to satisfy
 * sealResolutionChain's frame-shaped input; once sealed, `chain` is the only
 * artifact that matters.
 *
 * Per-run cost: obtain the run's OWN lexical scope and wrap this SHARED
 * `{ chainFrame, chain }` in a fresh Capabilities — Resolver composes
 * `scope.lookup ?? capabilities.lookup` as two genuinely separate fields, so
 * nothing a run does ever writes into chainFrame.
 */
const sealedChainByVocabulary = new WeakMap<
  Vocabulary,
  { readonly chainFrame: AmbientRuntime; readonly chain: CompiledResolutionChain }
>();
export function resolverForRun(env: ResolvingAmbient, runCtx: RunContext): Resolver {
  const vocab = vocabularyOf(runCtx);
  if (vocab === undefined) return new Resolver(env);
  const { chainFrame, chain } = sealedVocabularyChain(vocab);
  return new Resolver(env, new Capabilities(chainFrame, chain));
}

function sealedVocabularyChain(vocabulary: Vocabulary): {
  readonly chainFrame: AmbientRuntime;
  readonly chain: CompiledResolutionChain;
} {
  let sealed = sealedChainByVocabulary.get(vocabulary);
  if (sealed === undefined) {
    const chainFrame = AmbientRuntime.root("exec-vocabulary") as EnvWithInternals;
    for (const [name, value] of vocabulary.map) chainFrame.bind(name, value);
    const chain = sealResolutionChain(chainFrame);
    sealed = Object.freeze({ chainFrame, chain });
    sealedChainByVocabulary.set(vocabulary, sealed);
  }
  return sealed;
}

/**
 * Fresh per-call lexical scope rooted at the run's prelude-define frame:
 * session → prelude defines → capabilities. Prelude `(define …)` is a main-phase
 * binding; preludeOnly seeds stay unresolvable. A run minted outside assembleRun
 * has no define frame — plain fresh root.
 */
function runRootedScope(runCtx: RunContext): LexicalScope {
  const defines = preludeDefinesOf(runCtx);
  return defines === undefined ? LexicalScope.fresh() : LexicalScope.for(defines.child("session"));
}

export interface ValidateSourceOptions {
  readonly capabilities?: readonly EnvCapability[];
  readonly config?: object;
  readonly scope?: LexicalScope;
  readonly program?: ParsedProgram;
  readonly strict?: boolean;
}

/**
 * Pure static validation against the assembled, memoized `Vocabulary` — parses (unless
 * `program` is provided), folds `[...capabilities, ...BASE_ROSTER]`, seals the chain, and
 * runs `validateAgainstResolution`. Never calls `assembleRun`, never mints capability
 * resources, never executes preludes or user forms, and returns ALL diagnostics (including
 * warnings).
 */
function normalizeCapabilitiesOption(capabilities: unknown, fnName: string): readonly EnvCapability[] {
  if (capabilities === undefined) return [];
  if (
    typeof capabilities === "string" ||
    capabilities === null ||
    typeof (capabilities as { [Symbol.iterator]?: unknown })[Symbol.iterator] !== "function"
  ) {
    const got =
      capabilities instanceof EnvCapability
        ? `a single EnvCapability ("${capabilities.name}") — wrap it in an array: { capabilities: [cap] }`
        : `${capabilities === null ? "null" : typeof capabilities}`;
    throw new TypeError(
      `${fnName}(..., { capabilities }): \`capabilities\` must be an iterable array of EnvCapability packs (e.g. { capabilities: [cap] }), got ${got}.`,
    );
  }
  return [...(capabilities as Iterable<EnvCapability>)];
}

export async function validateSource(
  code: string | SchemeValue,
  options: ValidateSourceOptions = {},
): Promise<readonly Diagnostic[]> {
  const { capabilities, config, scope, program: passedProgram, strict } = options;
  const normalizedCaps = normalizeCapabilitiesOption(capabilities, "validateSource");
  const wasm =
    typeof code === "string" &&
    passedProgram === undefined &&
    (typeof process === "undefined" || process.env?.ARRIVAL_ENGINE !== "ts")
      ? getArrivalWasmSync()
      : null;
  if (wasm !== null) {
    return validateSourceViaWasm(wasm, code as string, normalizedCaps, config, scope);
  }
  const program = passedProgram ?? (await parseProgram(code, { strict }));
  const effectiveCapabilities = [...normalizedCaps, ...BASE_ROSTER];
  const vocabulary = await buildVocabulary(effectiveCapabilities, config, capabilityEvalScheme);
  const { chain } = sealedVocabularyChain(vocabulary);
  return validateAgainstResolution(program, chain, vocabulary.degraded, scope ?? LexicalScope.fresh());
}

/**
 * Parse and execute Scheme code — COMPLEX tier (see {@link ExecState}). EVERY
 * run resolves through the self-hosted, memoized Vocabulary:
 *
 *   1. THE FOLD — `effectiveCapabilities = [...capabilities, ...BASE_ROSTER]`:
 *      caller capabilities FIRST, base stdlib LAST. With no deps edge between
 *      an unrelated user capability and a base pack, C3's root-list tie-break
 *      decides who's bound FIRST. Base LAST ⇒ LOWEST precedence ⇒ processed
 *      FIRST (bindings exist before any user define-bake); user FIRST ⇒ HIGHEST
 *      precedence ⇒ WIN a same-name conflict against a base pack.
 *      See base-roster.ts for the full ordering argument.
 *   2. buildVocabulary — C3 walk, doors, config validation, define-bake (ONCE
 *      per tuple, memoized by closure identity).
 *   3. sealedVocabularyChain — shared, memoized `{ chainFrame, chain }` for this
 *      tuple.
 *   3.5. STATIC VALIDATION (staticValidation: "on") — validateAgainstResolution
 *      BEFORE assembleRun, so an error throws with ZERO prelude effects fired.
 *   4. assembleRun — mints RunContext (or REUSES ExecOptions.runCtx) AND runs
 *      the PER-RUN PRELUDE PASS against it (fresh mint only).
 *   5. Capabilities (wrapping the shared chain) → Resolver → per-form loop.
 *
 * ISOLATION: top-level defines land in scope's env when the caller passes one
 * (REPL continuity), else a FRESH per-call null-rooted scope. Two bare execs do
 * not share top-level defines. Cross-call continuity requires explicit scope
 * (or runCtx reuse).
 *
 * SymbolDeclaration rejects bare `{ fn }` records at the type level — they cannot
 * reach this function.
 */
function vocabularyClassifier(vocabulary: Vocabulary, scope?: LexicalScope): Classifier {
  const scopeEnv = scope?.env;
  return {
    metaOf: (op) => {
      const scoped = scopeEnv?.get(op, { throwError: false }) as { provenanceMeta?: SymbolProvenanceMeta } | undefined;
      const entry = scoped ?? (vocabulary.map.get(op) as { provenanceMeta?: SymbolProvenanceMeta } | undefined);
      return entry?.provenanceMeta;
    },
  };
}

type AttachedRustSession = import("../wasm-host/session.js").RustExecSession;

const rustSessionByRunCtx = new WeakMap<RunContext, AttachedRustSession>();
const rustSessionByScope = new WeakMap<LexicalScope, AttachedRustSession>();
const runCtxByRustSession = new WeakMap<AttachedRustSession, RunContext>();

function boxForExecState(runCtx: RunContext, value: unknown): SchemeValue {
  if (value === undefined) return theVoid;
  if (value instanceof AValue || value instanceof R7RSError) return value as SchemeValue;
  return jsToScheme(runCtx, value) as SchemeValue;
}

function getAttachedRustSession(
  scope: LexicalScope | undefined,
  runCtx: RunContext | undefined,
): AttachedRustSession | undefined {
  if (scope !== undefined) {
    const byScope = rustSessionByScope.get(scope);
    if (byScope !== undefined) return byScope;
  }
  if (runCtx !== undefined) {
    return rustSessionByRunCtx.get(runCtx);
  }
  return undefined;
}

async function acquireRustSession(
  options: ExecOptions,
  attachVocabulary = false,
): Promise<{
  readonly session: AttachedRustSession;
  readonly baseScope: LexicalScope;
  readonly runCtx: RunContext;
  readonly runCtxOwned: boolean;
}> {
  const existing = getAttachedRustSession(options.scope, options.runCtx);
  if (existing !== undefined) {
    const baseScope = options.scope ?? LexicalScope.fresh();
    const runCtx = options.runCtx ?? runCtxByRustSession.get(existing) ?? new RunContext({ strict: options.strict ?? false });
    if (options.scope !== undefined) {
      rustSessionByScope.set(baseScope, existing);
    }
    rustSessionByRunCtx.set(runCtx, existing);
    return { session: existing, baseScope, runCtx, runCtxOwned: false };
  }

  const { RustExecSession } = await import("../wasm-host/session.js");
  const baseScope = options.scope ?? LexicalScope.fresh();
  const runCtxOwned = options.runCtx === undefined;
  let vocabulary: Vocabulary | undefined;
  if (runCtxOwned && attachVocabulary) {
    const effectiveCapabilities = [...normalizeCapabilitiesOption(options.capabilities, "execState"), ...BASE_ROSTER];
    vocabulary = await buildVocabularyMetadata(effectiveCapabilities, options.config);
  }
  const runCtx =
    options.runCtx ??
    new RunContext({
      strict: options.strict ?? false,
      signal: options.signal,
      ...(options.notes === undefined ? {} : { notes: options.notes }),
      ...(options.display === undefined ? {} : { display: options.display }),
      ...(options.cache === undefined ? {} : { cache: options.cache }),
      ...(options.effects === undefined ? {} : { effects: options.effects }),
      ...(options.reads === undefined ? {} : { reads: options.reads }),
      ...(options.strictCQSstrings === undefined ? {} : { strictCQSstrings: options.strictCQSstrings }),
      ...(options.resourcePaths === undefined ? {} : { resourcePaths: options.resourcePaths }),
      ...(options.membraneClosure === undefined ? {} : { membraneClosure: options.membraneClosure }),
      ...(options.emission === undefined ? {} : { emission: options.emission }),
      ...(options.playback === undefined ? {} : { playback: options.playback }),
      ...(options.silent === undefined ? {} : { silent: options.silent }),
      ...(options.eagerStamps === undefined ? {} : { eagerStamps: options.eagerStamps }),
      ...(vocabulary === undefined ? {} : { vocabulary: vocabulary.map }),
    });
  const session = await RustExecSession.create({
    capabilities: options.capabilities,
    config: options.config,
    runCtx,
    strictMembrane: true,
  });
  rustSessionByRunCtx.set(runCtx, session);
  rustSessionByScope.set(baseScope, session);
  runCtxByRustSession.set(session, runCtx);
  onRunContextDispose(runCtx, async () => {
    if (rustSessionByScope.get(baseScope) === session) {
      rustSessionByScope.delete(baseScope);
    }
    await session.disposeAsync();
  });
  return { session, baseScope, runCtx, runCtxOwned };
}

function rustSourceOf(code: string | SchemeValue, options: ExecOptions): string | undefined {
  if (options.program !== undefined) {
    // Already-expanded programs carry JS hygiene bindings, SITE_IDs, and ALambda defunctionalization metadata.
    if (isExpandedProgram(options.program)) return undefined;
    if (
      options.program.source !== undefined &&
      (typeof code !== "string" || options.program.source === code) &&
      (options.program.strict === undefined || options.program.strict === (options.strict ?? false))
    ) {
      return options.program.source;
    }
    return undefined;
  }
  return typeof code === "string" ? code : undefined;
}

/** Whether `execState()` may run on the Rust/Wasm engine.
 *
 *  With lossless boxed wire encoding (`boxedResults: true`), `execState()` defaults
 *  to Rust for all compatible calls while preserving TS gates for callers that require
 *  TS `Vocabulary` on `runCtx`, provenance/emission/playback, or pre-bound TS `scope`. */
function canUseRustExecState(code: string | SchemeValue, options: ExecOptions): boolean {
  return canUseRustEngine(code, options);
}

function validateBeforeRustExec(code: string, options: ExecOptions, fnName: string): void {
  if (options.staticValidation !== "on") return;
  const wasm = getArrivalWasmSync();
  if (wasm === null) return;
  const normalizedCaps = normalizeCapabilitiesOption(options.capabilities, fnName);
  const extraBoundNames = options.scope === undefined ? undefined : rustSessionByScope.get(options.scope)?.getBoundNames();
  const diagnostics = validateSourceViaWasm(wasm, code, normalizedCaps, options.config, options.scope, undefined, extraBoundNames);
  if (diagnostics.some((d) => d.severity === "error")) {
    throw new StaticValidationError(diagnostics);
  }
}

export async function execState(code: string | SchemeValue, options: ExecOptions = {}): Promise<ExecState> {
  if (options.capabilities !== undefined) {
    normalizeCapabilitiesOption(options.capabilities, "execState");
  }
  const rustCode = canUseRustExecState(code, options) ? rustSourceOf(code, options) : undefined;
  if (rustCode !== undefined) {
    validateBeforeRustExec(rustCode, options, "execState");
    const { session, baseScope, runCtx, runCtxOwned } = await acquireRustSession(options, true);
    const ephemeralScope = options.scope === undefined && options.runCtx !== undefined;
    const callBound = armCall(runCtx, options.signal, options.budgetMs);
    const effectiveSignal = options.signal ?? runCtx.bound.seedSignal;
    let succeeded = false;
    try {
      const rawValues = await session.execState(rustCode, {
        ...(options.strict === undefined ? {} : { strict: options.strict }),
        ...(effectiveSignal === undefined ? {} : { signal: effectiveSignal }),
        ...(options.budgetMs === undefined ? {} : { budgetMs: options.budgetMs }),
        ...(ephemeralScope ? { ephemeralScope: true } : {}),
        perFormResults: true,
        boxedResults: true,
      });
      succeeded = true;
      if (options.scope !== undefined && !baseScope.env.sealed) {
        baseScope.env.seal();
      }
      return {
        values: rawValues.map((v) => boxForExecState(runCtx, v)),
        scope: baseScope,
        runCtx,
      };
    } catch (error) {
      callBound.fail();
      throw error;
    } finally {
      callBound.release();
      if (!succeeded && runCtxOwned) await disposeRunContext(runCtx);
    }
  }
  const {
    capabilities,
    config,
    scope,
    runCtx: passedRunCtx,
    program: passedProgram,
    tap,
    nodeFilter,
    signal,
    budgetMs,
    cache,
    effects,
    reads,
    strictCQSstrings,
    resourcePaths,
    notes,
    display,
    membraneClosure,
    emission,
    playback,
    silent,
    eagerStamps,
    strict,
    staticValidation,
  } = options;

  const program = passedProgram ?? (await parseProgram(code, { strict }));

  // THE FOLD — see this function's doc for the ordering rationale. Skipped entirely on the reuse
  // path: a run carries the vocabulary it was spawned against, so re-folding a tuple to rebuild
  // one is redundant. `capabilities`/`config` are SPAWN inputs; a call that already holds a run
  // needs neither.
  const effectiveCapabilities = [...normalizeCapabilitiesOption(capabilities, "execState"), ...BASE_ROSTER];

  const vocabulary =
    (passedRunCtx === undefined ? undefined : vocabularyOf(passedRunCtx)) ??
    (await buildVocabulary(effectiveCapabilities, config, capabilityEvalScheme));
  const { chainFrame, chain } = sealedVocabularyChain(vocabulary);

  // STATIC VALIDATION — AFTER the chain seals, BEFORE assembleRun's prelude pass.
  // Validation is deliberately BLIND to prelude defines (they are dynamic — a prelude
  // is arbitrary scheme, ruling 2026-08-13): it sees the caller's scope, or an empty
  // fresh one, exactly what is statically knowable pre-run.
  if (staticValidation === "on") {
    const diagnostics = validateAgainstResolution(program, chain, vocabulary.degraded, scope ?? LexicalScope.fresh());
    if (diagnostics.some((d) => d.severity === "error")) throw new StaticValidationError(diagnostics);
    const expandEnv = (scope?.env ?? ResolvingAmbient.root("static-validate")) as EnvWithInternals<ResolvingAmbient>;
    const expandedForCheck = isExpandedProgram(program)
      ? program
      : await expandProgram(program, new Resolver(expandEnv, new Capabilities(chainFrame, chain)), CONSTANT_CTX);
    validateCallbackEffects(expandedForCheck.forms, vocabularyClassifier(vocabulary, scope));
  }

  // assembleRun is THE ONE place preludes run — mints RunContext THEN runs the
  // per-run prelude. runCtx: passedRunCtx — REUSE when supplied (tuple-identity
  // invariant; skips re-preluding on a match — see assemble-run.ts).
  const runCtxOwned = passedRunCtx === undefined;
  const runCtx = await assembleRun({
    capabilities: effectiveCapabilities,
    config,
    evalScheme: capabilityEvalScheme,
    evalPrelude: preludeEvalScheme,
    runCtx: passedRunCtx,
    strict,
    signal,
    cache,
    effects,
    reads,
    strictCQSstrings,
    resourcePaths,
    notes,
    display,
    membraneClosure,
    emission,
    playback,
    silent,
    eagerStamps,
  });

  // Prelude-define-framed root keeps seeds out of the walk; session/sealed scopes run each
  // turn in an isolated child frame that stays sealed until commit.
  const baseScope = scope ?? runRootedScope(runCtx);
  const usesTurnChild = baseScope.isSessionHandle || baseScope.env.sealed;
  const runEnv = usesTurnChild ? (baseScope.env.child("turn") as ResolvingAmbient) : baseScope.env;
  const runResolver = new Resolver(runEnv, new Capabilities(chainFrame, chain));

  const callBound = armCall(runCtx, signal, budgetMs);
  let committedResolver = runResolver;
  let didBind = false;
  let succeeded = false;
  try {
    const expanded = isExpandedProgram(program) ? program : await expandProgram(program, runResolver, runCtx);
    const activeResolver =
      expanded.hygieneBindings.size > 0
        ? runResolver.withMeta(HYGIENE_BINDINGS_KEY, expanded.hygieneBindings)
        : runResolver;
    committedResolver = activeResolver;
    const outcome = await runForms(expanded.forms, activeResolver, runCtx, { tap, nodeFilter });
    committedResolver = outcome.turnDefines.currentResolver;
    didBind = outcome.turnDefines.didBind;
    succeeded = true;
    if (didBind && (baseScope.isSessionHandle || usesTurnChild || scope === undefined)) {
      committedResolver.env.seal();
      if (baseScope.isSessionHandle) {
        baseScope._advanceSessionFrame(committedResolver.env as ResolvingAmbient);
      }
    }
    return {
      values: outcome.values,
      scope: baseScope.isSessionHandle ? baseScope : didBind || !usesTurnChild ? committedResolver.scope : baseScope,
      runCtx,
    };
  } catch (error) {
    callBound.fail();
    throw error;
  } finally {
    // Seal even on abort so escaped closures cannot write back into the aborted turn frame.
    if (!succeeded && (baseScope.isSessionHandle || usesTurnChild || scope === undefined)) {
      committedResolver.env.seal();
    }
    callBound.release();
    // On success, execState returns `runCtx` for session reuse (or exec's own egress); only a
    // failed self-minted RunContext is disposed here.
    if (!succeeded && runCtxOwned) await disposeRunContext(runCtx);
  }
}

/** Cycle-safe check for any Scheme callable (or pending dict entry that may resolve to one)
 *  reachable in `values` at the `exec` exit boundary. */
function containsCallable(values: readonly unknown[]): boolean {
  const seen = new Set<object>();
  const stack: unknown[] = [...values];
  while (stack.length > 0) {
    const value = stack.pop();
    if (value === null || (typeof value !== "object" && typeof value !== "function")) continue;
    if (seen.has(value)) continue;
    seen.add(value);
    if (is_callable_value(value)) return true;
    if (value instanceof AValue) {
      const isDict = value.kind === "dict";
      for (const child of value["arrival/provenanceChildren"]()) {
        if (isDict && is_promise(child)) return true;
        stack.push(child);
      }
    } else if (value instanceof R7RSError) {
      stack.push(...value.irritants);
    } else if (Array.isArray(value)) {
      stack.push(...value);
    }
  }
  return false;
}

/** Unwrap `execState.values` across the membrane. When any returned value reaches a callable,
 *  pin an open export RegionScope over `runCtx` so late JS→Scheme invocations keep this run's
 *  configuration, resources, cache, signal, and `membraneClosure`. */
function egressExecValues(
  values: readonly SchemeValue[],
  runCtx: RunContext,
): { readonly jsValues: unknown[]; readonly hasCallable: boolean } {
  const hasCallable = containsCallable(values);
  const exportScope = hasCallable ? openRegionScope({ runCtx, dynSite: undefined }) : undefined;
  const jsValues = values.map((v) =>
    applyMembraneClosure(runCtx, () =>
      exportScope === undefined ? toJS(v) : withRegionScope(exportScope, () => toJS(v)),
    ),
  );
  return { jsValues, hasCallable };
}

/** Short, safe rendering of an arrived value for the exit-contract door's "got …"
 *  clause — same rendering define/overridable's door uses. */
function describeExitValue(value: unknown): string {
  try {
    return JSON.stringify(value) ?? String(value);
  } catch {
    return String(value);
  }
}

/** Short human phrase for the declared output schema, for the door's "expected …"
 *  clause. zod 4's public `.def.type` names the schema's kind; anything
 *  unreadable falls back to a generic phrase. */
function describeExitSchema(schema: ZodType): string {
  const type = (schema as { def?: { type?: string } }).def?.type;
  return typeof type === "string" ? `a value matching the declared ${type} contract` : "the declared output contract";
}

function isRustSupportedSymbolDef(def: unknown): boolean {
  if (def instanceof ARosettaProcedure) {
    return true;
  }
  if (def instanceof DoorProcedure) return true;
  if (def instanceof AKernelKeyword) return true;
  if (typeof def === "object" && def !== null && "kind" in def) {
    const kind = (def as { readonly kind: unknown }).kind;
    if (kind === "define") {
      // `symbol.define` entries with declared output contracts require Zod validation on bake.
      if ("out" in def && (def as { readonly out?: unknown }).out !== undefined) return false;
      return true;
    }
    return kind === "alias";
  }
  return false;
}

function isPureSyntaxRulesDef(def: object): boolean {
  const d = def as {
    readonly kind?: unknown;
    readonly hygienic?: readonly string[];
    readonly body?: unknown;
    readonly preludeOnly?: boolean;
  };
  if (d.kind !== "define-syntax") return false;
  if (d.preludeOnly) return false;
  if (d.hygienic !== undefined && d.hygienic.length > 0) return false;
  if (typeof d.body !== "string") return false;
  let i = 0;
  const src = d.body;
  while (i < src.length) {
    const ch = src.charCodeAt(i);
    if (ch === 32 || ch === 9 || ch === 10 || ch === 13) {
      i++;
      continue;
    }
    if (ch === 59 /* ; */) {
      while (i < src.length && src.charCodeAt(i) !== 10 && src.charCodeAt(i) !== 13) i++;
      continue;
    }
    if (ch === 35 /* # */ && src.charCodeAt(i + 1) === 124 /* | */) {
      let depth = 1;
      i += 2;
      while (i < src.length && depth > 0) {
        if (src.charCodeAt(i) === 35 && src.charCodeAt(i + 1) === 124) {
          depth++;
          i += 2;
        } else if (src.charCodeAt(i) === 124 && src.charCodeAt(i + 1) === 35) {
          depth--;
          i += 2;
        } else {
          i++;
        }
      }
      continue;
    }
    break;
  }
  return /^\(\s*syntax-rules(?=[\s()[\]{};"']|$)/.test(src.slice(i));
}

function hasRustIncompatibleCapability(capabilities: readonly EnvCapability[] | undefined): boolean {
  if (!capabilities || capabilities.length === 0) return false;
  const seen = new Set<EnvCapability>();
  const isNativeCap = (name: string): boolean =>
    name.startsWith("scheme/") ||
    name.startsWith("srfi/") ||
    name === "arrival/core" ||
    name === "arrival/overridable" ||
    name === "arrival/schema";

  const visit = (cap: EnvCapability): boolean => {
    if (seen.has(cap)) return false;
    seen.add(cap);
    if (cap.spec.deps) {
      for (const dep of cap.spec.deps) {
        if (visit(dep)) return true;
      }
    }
    if (isNativeCap(cap.name)) return false;
    const symbols = cap.spec.symbols;
    if (typeof symbols === "function") return true;
    if (symbols) {
      for (const def of Object.values(symbols)) {
        if (isAliasDef(def)) continue;
        if (typeof def === "object" && def !== null && "kind" in def) {
          const kind = (def as { readonly kind: unknown }).kind;
          if (kind === "macro") return true;
          if (kind === "define-syntax") {
            if (!isPureSyntaxRulesDef(def)) return true;
            continue;
          }
        }
        if (def instanceof ANativeProcedure) continue;
        if (!isRustSupportedSymbolDef(def)) return true;
      }
    }
    return false;
  };
  return capabilities.some((c) => visit(c));
}

function isScopeRustCompatible(scope: LexicalScope | undefined): boolean {
  if (scope === undefined) return true;
  if (rustSessionByScope.has(scope)) return true;
  if (!scope.isSessionHandle) return false;
  if (scope.env.__parent__ !== null) return false;
  if (scope.env.list().length > 0) return false;
  if (scope.ownSymbolEntries().length > 0) return false;
  if (scope.env instanceof ResolvingAmbient && scope.env.resolverSpecs().length > 0) return false;
  return true;
}

const PROCEDURE_SCHEMA_NAMES: ReadonlySet<string> = new Set(["procedure"]);

function hasCallbackPurityConstraint(capabilities: readonly EnvCapability[] | undefined): boolean {
  if (!capabilities || capabilities.length === 0) return false;
  const seen = new Set<EnvCapability>();
  const visit = (cap: EnvCapability): boolean => {
    if (seen.has(cap)) return false;
    seen.add(cap);
    if (
      cap.name.startsWith("scheme/") ||
      cap.name.startsWith("srfi/") ||
      cap.name === "arrival/core" ||
      cap.name === "arrival/overridable" ||
      cap.name === "arrival/schema"
    ) {
      return false;
    }
    if (cap.spec.deps?.some((d) => visit(d))) return true;
    const symbols = cap.spec.symbols;
    if (typeof symbols === "function" || !symbols) return false;
    for (const def of Object.values(symbols)) {
      if (def instanceof ARosettaProcedure && def.membrane && schemaContainsNamed(def.membrane.inSchema, PROCEDURE_SCHEMA_NAMES)) {
        return true;
      }
    }
    return false;
  };
  return capabilities.some((c) => visit(c));
}

function hasCqsEffectsCapability(capabilities: readonly EnvCapability[] | undefined): boolean {
  if (!capabilities || capabilities.length === 0) return false;
  const seen = new Set<EnvCapability>();
  const visit = (cap: EnvCapability): boolean => {
    if (seen.has(cap)) return false;
    seen.add(cap);
    if (
      cap.name.startsWith("scheme/") ||
      cap.name.startsWith("srfi/") ||
      cap.name === "arrival/core" ||
      cap.name === "arrival/overridable" ||
      cap.name === "arrival/schema"
    ) {
      return false;
    }
    if (cap.spec.deps?.some((d) => visit(d))) return true;
    const symbols = cap.spec.symbols;
    if (typeof symbols === "function" || !symbols) return false;
    for (const def of Object.values(symbols)) {
      if (def instanceof ARosettaProcedure && def.membrane?.effects !== undefined) {
        return true;
      }
    }
    return false;
  };
  return capabilities.some((c) => visit(c));
}

function hasMixedOutputPlanCapability(capabilities: readonly EnvCapability[] | undefined): boolean {
  if (!capabilities || capabilities.length === 0) return false;
  const seen = new Set<EnvCapability>();
  const visit = (cap: EnvCapability): boolean => {
    if (seen.has(cap)) return false;
    seen.add(cap);
    if (
      cap.name.startsWith("scheme/") ||
      cap.name.startsWith("srfi/") ||
      cap.name === "arrival/core" ||
      cap.name === "arrival/overridable" ||
      cap.name === "arrival/schema"
    ) {
      return false;
    }
    if (cap.spec.deps?.some((d) => visit(d))) return true;
    const symbols = cap.spec.symbols;
    if (typeof symbols === "function" || !symbols) return false;
    for (const def of Object.values(symbols)) {
      if (def instanceof ARosettaProcedure && def.membrane?.outputPlan.origin === "mixed") {
        return true;
      }
    }
    return false;
  };
  return capabilities.some((c) => visit(c));
}

function needsTsEmission(emission: RunEmission | undefined, silent: boolean): boolean {
  // Non-silent `emission` stays on TS until Rust `YieldHostCall` carries AST `site`/`siteId`/`rootSite`
  // (required by `ResultHandle.fromSigma`, `buildUneval`, `buildSliceFromForms`, `SigmaProgressProjector`),
  // P18 `[-1, i]` parallel branch markers, and `srfi/95` `sort` `host-schedule` records.
  // `silent: true` with `emission` (and standalone `playback` / `eagerStamps`) run on Rust.
  return emission !== undefined && !silent;
}

function isRunCtxRustCompatible(runCtx: RunContext | undefined, silentOverride?: boolean): boolean {
  if (runCtx === undefined) return true;
  if (runCtx.bound.armed) return false;
  if (rustSessionByRunCtx.has(runCtx)) return true;
  if (vocabularyOf(runCtx) !== undefined) return false;
  if (needsTsEmission(runCtx.emission, silentOverride ?? runCtx.silent) || runCtx.signal !== undefined) {
    return false;
  }
  return true;
}

function canUseRustEngine(code: string | SchemeValue, options: ExecOptions): boolean {
  const engine = typeof process === "undefined" ? undefined : process.env?.ARRIVAL_ENGINE;
  if (engine === "ts") return false;
  const src = rustSourceOf(code, options);
  if (src === undefined) return false;
  const isSilent = options.silent ?? options.runCtx?.silent ?? false;
  const hasEmission = options.emission !== undefined || options.runCtx?.emission !== undefined;
  const hasProv =
    hasEmission ||
    options.playback !== undefined ||
    options.runCtx?.playback !== undefined ||
    Boolean(options.eagerStamps || options.runCtx?.eagerStamps);

  return (
    isArrivalWasmReady() &&
    options.tap === undefined &&
    options.nodeFilter === undefined &&
    isScopeRustCompatible(options.scope) &&
    isRunCtxRustCompatible(options.runCtx, options.silent) &&
    options.resolver === undefined &&
    !needsTsEmission(options.emission, isSilent) &&
    options.resourcePaths === undefined &&
    // Rust `resume_with_value` carries one `Option<u32>` stamp, so mixed `z.pipe` outputs stay on TS.
    !(hasProv && hasMixedOutputPlanCapability(options.capabilities)) &&
    !((options.effects !== undefined || options.runCtx?.effects !== undefined) && hasCqsEffectsCapability(options.capabilities)) &&
    !(options.staticValidation === "on" && hasCallbackPurityConstraint(options.capabilities)) &&
    !hasRustIncompatibleCapability(options.capabilities)
  );
}

function applyOutputContract(values: unknown[], contract: ZodType | undefined): unknown[] {
  if (contract === undefined) return values;
  // THE EXIT DOOR — outbound twin of define/overridable's validation.
  if (values.length === 0) {
    throw new OutputContractError(describeExitSchema(contract), "no-forms");
  }
  const last = values.length - 1;
  const outcome = contract.safeParse(values[last]);
  if (!outcome.success) {
    const issues = outcome.error.issues
      .map((i) => (i.path.length > 0 ? `${i.path.join(".")}: ${i.message}` : i.message))
      .join("; ");
    throw new OutputContractError(describeExitSchema(contract), describeExitValue(values[last]), issues);
  }
  values[last] = outcome.data; // parse result — transforms apply
  return values;
}

/**
 * SIMPLE tier — THE default exec surface, "run, get JS". Delegates to
 * {@link execState} and fully unwraps each result through {@link toJS} — a true
 * membrane crossing. Outside this function only plain-JS-observable values
 * exist. Callers that need boxed values, the lexical scope, or the run context
 * use {@link execState} directly.
 *
 * RETURN SHAPE: a generic per-form tuple. Caller may assert
 * `const [, users] = await exec<[void, User[]]>(…)` — zero runtime change.
 * When ExecOptions.output is supplied WITHOUT an explicit tuple, the schema's
 * output face drives the LAST element's static type.
 *
 * @param code - String of Scheme code or pre-parsed SchemeValue
 * @param options - Optional environment and dynamic binding options
 * @returns one plain-JS value per top-level expression
 *
 * @example
 * ```typescript
 * const [result] = await exec("(+ 1 2 3)");  // result = 6
 * const results = await exec("(define x 10) (+ x 5)");  // [undefined, 15]
 * const [, sum] = await exec<[void, number]>("(define x 10) (+ x 5)");
 * const results = await exec("(+ 1 2)", { output: z.number() });  // last: number
 * ```
 */
export async function exec<O extends ZodType>(
  code: string | SchemeValue,
  options: ExecOptions & { output: O },
): Promise<[...unknown[], ZodOutputOf<O>]>;
export async function exec<T extends readonly unknown[] = unknown[]>(
  code: string | SchemeValue,
  options?: ExecOptions,
): Promise<T>;
export async function exec(code: string | SchemeValue, options: ExecOptions = {}): Promise<readonly unknown[]> {
  if (options.capabilities !== undefined) {
    normalizeCapabilitiesOption(options.capabilities, "exec");
  }
  const rustCode = canUseRustEngine(code, options) ? rustSourceOf(code, options) : undefined;
  if (rustCode !== undefined) {
    validateBeforeRustExec(rustCode, options, "exec");
    if (options.scope === undefined && options.signal?.aborted) {
      throw options.signal.reason ?? new DOMException("aborted", "AbortError");
    }
    if (options.scope !== undefined || options.runCtx !== undefined) {
      const { session, baseScope, runCtx, runCtxOwned } = await acquireRustSession(options);
      const ephemeralScope = options.scope === undefined && options.runCtx !== undefined;
      const callBound = armCall(runCtx, options.signal, options.budgetMs);
      const effectiveSignal = options.signal ?? runCtx.bound.seedSignal;
      let succeeded = false;
      let keepSession = false;
      try {
        const values = await session.exec(rustCode, {
          ...(options.strict === undefined ? {} : { strict: options.strict }),
          ...(effectiveSignal === undefined ? {} : { signal: effectiveSignal }),
          ...(options.budgetMs === undefined ? {} : { budgetMs: options.budgetMs }),
          ...(ephemeralScope ? { ephemeralScope: true } : {}),
          perFormResults: true,
        });
        const out = applyOutputContract(values, options.output);
        if (options.scope !== undefined && !baseScope.env.sealed) {
          baseScope.env.seal();
        }
        const { containsSchemeCallableDeep } = await import("../wasm-host/session.js");
        keepSession = containsSchemeCallableDeep(out);
        succeeded = true;
        return out;
      } catch (error) {
        callBound.fail();
        throw error;
      } finally {
        callBound.release();
        if (runCtxOwned && (!succeeded || (options.scope === undefined && !keepSession))) {
          await disposeRunContext(runCtx);
        }
      }
    }
    const { RustExecSession, containsSchemeCallableDeep } = await import("../wasm-host/session.js");
    const needsRunCtx =
      options.notes !== undefined ||
      options.display !== undefined ||
      options.cache !== undefined ||
      options.effects !== undefined ||
      options.reads !== undefined ||
      options.strictCQSstrings !== undefined ||
      options.resourcePaths !== undefined ||
      options.membraneClosure !== undefined ||
      options.emission !== undefined ||
      options.playback !== undefined ||
      options.silent !== undefined ||
      options.eagerStamps !== undefined;
    const runCtx = needsRunCtx
      ? new RunContext({
          strict: options.strict ?? false,
          ...(options.signal === undefined ? {} : { signal: options.signal }),
          ...(options.notes === undefined ? {} : { notes: options.notes }),
          ...(options.display === undefined ? {} : { display: options.display }),
          ...(options.cache === undefined ? {} : { cache: options.cache }),
          ...(options.effects === undefined ? {} : { effects: options.effects }),
          ...(options.reads === undefined ? {} : { reads: options.reads }),
          ...(options.strictCQSstrings === undefined ? {} : { strictCQSstrings: options.strictCQSstrings }),
          ...(options.resourcePaths === undefined ? {} : { resourcePaths: options.resourcePaths }),
          ...(options.membraneClosure === undefined ? {} : { membraneClosure: options.membraneClosure }),
          ...(options.emission === undefined ? {} : { emission: options.emission }),
          ...(options.playback === undefined ? {} : { playback: options.playback }),
          ...(options.silent === undefined ? {} : { silent: options.silent }),
          ...(options.eagerStamps === undefined ? {} : { eagerStamps: options.eagerStamps }),
        })
      : undefined;
    const session = await RustExecSession.create({
      capabilities: options.capabilities,
      config: options.config,
      ...(options.signal === undefined ? {} : { signal: options.signal }),
      ...(runCtx === undefined ? {} : { runCtx }),
      strictMembrane: true,
    });
    let keepSession = false;
    try {
      const values = await session.exec(rustCode, {
        ...(options.strict === undefined ? {} : { strict: options.strict }),
        ...(options.signal === undefined ? {} : { signal: options.signal }),
        ...(options.budgetMs === undefined ? {} : { budgetMs: options.budgetMs }),
        perFormResults: true,
      });
      const out = applyOutputContract(values, options.output);
      keepSession = containsSchemeCallableDeep(out);
      return out;
    } finally {
      if (!keepSession) {
        await session.disposeAsync();
        if (runCtx !== undefined) await disposeRunContext(runCtx);
      }
    }
  }
  const runCtxOwned = options.runCtx === undefined;
  const state = await execState(code, options);
  let keepRunCtx = false;
  try {
    const { jsValues: values, hasCallable } = egressExecValues(state.values, state.runCtx);
    applyOutputContract(values, options.output);
    keepRunCtx = hasCallable;
    return values;
  } finally {
    if (runCtxOwned && !keepRunCtx) await disposeRunContext(state.runCtx);
  }
}

/**
 * Parse Scheme code without evaluating (delegates to reader/parse.ts).
 * `source` (filename / module path) is stamped onto every produced location,
 * so frames built from these forms read as `file:line` — used by `(require …)`.
 * Pure reader-leaf call — no env consulted.
 */
export function parseSync(code: string, source?: string, strict = false): SchemeValue[] {
  return readerParseSync(code, source, strict);
}

export async function parse(code: string, source?: string): Promise<SchemeValue[]> {
  return readerParse(code, source);
}

/**
 * Execute a single pre-parsed expression. COMPLEX tier — internal form-at-a-time
 * entry (require, prelude eval); returns one boxed SchemeValue, never unwrapped.
 *
 * `ExecOptions.runCtx` CONTRACT: supplied ⇒ evaluate WITHIN that run — its
 * vocabulary/degraded/capabilityConfigurations, meter, strict, signal, per-run
 * extension registry — reused verbatim, never re-minted, left for the CALLER to
 * dispose. Absent ⇒ standalone throwaway run.
 *
 * Standalone default is VOCABULARY-BEARING: with no resolver and no runCtx, this
 * mints the degenerate BASE_ROSTER tuple (same memoized Vocabulary a bare
 * execState shares) via assembleRun, so the standalone run carries a real
 * vocabulary.
 *
 * require's module-eval loop threads the requiring run's LIVE runCtx so a nested
 * `(require …)` inside a .scm module resolves through the SAME run as its parent.
 */
export async function execExpr(
  expr: SchemeValue,
  {
    resolver,
    tap,
    nodeFilter,
    signal,
    budgetMs,
    cache,
    effects,
    reads,
    strictCQSstrings,
    resourcePaths,
    membraneClosure,
    emission,
    playback,
    silent,
    eagerStamps,
    runCtx: passedRunCtx,
  }: ExecOptions = {},
): Promise<SchemeValue> {
  const runCtxOwned = passedRunCtx === undefined;
  // STANDALONE DEFAULT — degenerate BASE_ROSTER tuple. A passed-resolver caller
  // threads its OWN runCtx alongside it on every sanctioned path, so this only
  // mints fresh when BOTH are absent.
  const runCtx =
    passedRunCtx ??
    (await assembleRun({
      capabilities: BASE_ROSTER,
      evalScheme: capabilityEvalScheme,
      evalPrelude: preludeEvalScheme,
      signal,
      cache,
      effects,
      reads,
      strictCQSstrings,
      resourcePaths,
      membraneClosure,
      emission,
      playback,
      silent,
      eagerStamps,
    }));
  let runResolver = resolver;
  if (runResolver === undefined) {
    const vocabulary = await buildVocabulary(BASE_ROSTER, undefined, capabilityEvalScheme);
    const { chainFrame, chain } = sealedVocabularyChain(vocabulary);
    runResolver = new Resolver(runRootedScope(runCtx).env, new Capabilities(chainFrame, chain));
  }
  // Nested (require) calls INHERIT the armed bound; a standalone call arms its own.
  const callBound = armCall(runCtx, signal, budgetMs, true);

  try {
    // Top-level form evaluates to a value, never a bare expander — seal it.
    return await runOne(expr, runResolver, runCtx, tap, nodeFilter, false);
  } catch (error) {
    callBound.fail();
    throw error;
  } finally {
    callBound.release();
    // A passed-in runCtx is CALLER-owned — only a runCtx THIS call minted is torn down.
    if (runCtxOwned) await disposeRunContext(runCtx);
  }
}

// ── INTERNAL LIVE-FRAME SEAM ────────────────────────────────────────────────
// NOT part of public ExecOptions, NOT barrel-exported. For test harnesses that
// mint their OWN live AmbientRuntime frame, bind bespoke rosettas/resolvers by
// hand, and evaluate directly against that frame — rather than declaring an
// EnvCapability and going through { capabilities }. Production code
// (execState/exec/execExpr above) never uses this seam.
//
// ExecOptionsOverFrame is ExecOptions plus a REQUIRED env — never optional, so
// a caller reaching this seam is always explicit about it.

export type ExecOptionsOverFrame = ExecOptions & { readonly env: SchemeEnv };

/**
 * Lazily bind the full self-hosted BASE_ROSTER vocabulary flatly onto
 * {@link inferenceEnv}, once (memoized). Idempotent-cheap to call unconditionally
 * (every *OverFrame entry does): a frame unrelated to inferenceEnv is unaffected.
 */
// Keyed residency: the population promise lives with the env it populates (one env today).
const inferenceEnvPopulation = new WeakMap<object, Promise<void>>();
export function ensureInferenceEnvPopulated(): Promise<void> {
  let populated = inferenceEnvPopulation.get(inferenceEnv);
  if (populated === undefined) {
    populated = (async () => {
      const vocabulary = await buildVocabulary(BASE_ROSTER, undefined, capabilityEvalScheme);
      const env = inferenceEnv as EnvWithInternals<typeof inferenceEnv>;
      for (const [name, value] of vocabulary.map) env.bind(name, value);
    })();
    inferenceEnvPopulation.set(inferenceEnv, populated);
  }
  return populated;
}

/**
 * COMPLEX tier over a caller-held live frame. env's `__parent__` chain resolves
 * builtins (glass Resolver(env) composition); scope/runCtx reuse are honored
 * exactly like the vocabulary path's execState.
 */
export async function execStateOverFrame(
  code: string | SchemeValue,
  options: ExecOptionsOverFrame,
): Promise<ExecState> {
  const {
    env,
    scope,
    runCtx: passedRunCtx,
    program: passedProgram,
    tap,
    nodeFilter,
    signal,
    budgetMs,
    cache,
    effects,
    reads,
    strictCQSstrings,
    resourcePaths,
    notes,
    display,
    membraneClosure,
    emission,
    playback,
    silent,
    eagerStamps,
    strict,
  } = options;
  if (!isAmbientRuntime(env)) throw new AmbientShapeError("execStateOverFrame", "expected a concrete AmbientRuntime");
  await ensureInferenceEnvPopulated();

  const program = passedProgram ?? (await parseProgram(code, { strict }));
  // eslint-disable-next-line unicorn/no-negated-condition -- provided scope is the live arm; a fresh Resolver(env) is the default
  const runResolver = scope !== undefined ? new Resolver(scope.env) : new Resolver(env);
  const runCtxOwned = passedRunCtx === undefined;
  const runCtx =
    passedRunCtx ??
    new RunContext({
      strict: strict ?? false,
      signal,
      cache,
      effects,
      reads,
      strictCQSstrings,
      resourcePaths,
      notes,
      display,
      membraneClosure,
      emission,
      playback,
      silent,
      eagerStamps,
    });

  const callBound = armCall(runCtx, signal, budgetMs);
  let succeeded = false;
  try {
    const expanded = isExpandedProgram(program) ? program : await expandProgram(program, runResolver, runCtx);
    const activeResolver =
      expanded.hygieneBindings.size > 0
        ? runResolver.withMeta(HYGIENE_BINDINGS_KEY, expanded.hygieneBindings)
        : runResolver;
    const { values: results, turnDefines } = await runForms(expanded.forms, activeResolver, runCtx, {
      tap,
      nodeFilter,
    });
    succeeded = true;
    return { values: results, scope: turnDefines.currentResolver.scope, runCtx };
  } catch (error) {
    callBound.fail();
    throw error;
  } finally {
    callBound.release();
    if (!succeeded && runCtxOwned) await disposeRunContext(runCtx);
  }
}

/** SIMPLE tier over a caller-held live frame. Delegates to
 *  {@link execStateOverFrame} and unwraps through {@link toJS}. */
export async function execOverFrame(
  code: string | SchemeValue,
  options: ExecOptionsOverFrame,
): Promise<readonly unknown[]> {
  const runCtxOwned = options.runCtx === undefined;
  const state = await execStateOverFrame(code, options);
  let keepRunCtx = false;
  try {
    const { jsValues, hasCallable } = egressExecValues(state.values, state.runCtx);
    keepRunCtx = hasCallable;
    return jsValues;
  } finally {
    if (runCtxOwned && !keepRunCtx) await disposeRunContext(state.runCtx);
  }
}

/** Single-form COMPLEX tier over a caller-held live frame — mirrors execExpr,
 *  minus the standalone-default machinery (caller always holds a real frame). */
export async function execExprOverFrame(
  expr: SchemeValue,
  {
    env,
    tap,
    nodeFilter,
    signal,
    budgetMs,
    cache,
    effects,
    reads,
    strictCQSstrings,
    resourcePaths,
    membraneClosure,
    emission,
    playback,
    silent,
    eagerStamps,
    runCtx: passedRunCtx,
  }: ExecOptionsOverFrame,
): Promise<SchemeValue> {
  if (!isAmbientRuntime(env)) throw new AmbientShapeError("execExprOverFrame", "expected a concrete AmbientRuntime");
  await ensureInferenceEnvPopulated();
  const runResolver = new Resolver(env);
  const runCtxOwned = passedRunCtx === undefined;
  const runCtx =
    passedRunCtx ??
    new RunContext({
      signal,
      cache,
      effects,
      reads,
      strictCQSstrings,
      resourcePaths,
      membraneClosure,
      emission,
      playback,
      silent,
      eagerStamps,
    });
  const callBound = armCall(runCtx, signal, budgetMs, true);
  try {
    return await runOne(expr, runResolver, runCtx, tap, nodeFilter, false);
  } catch (error) {
    callBound.fail();
    throw error;
  } finally {
    callBound.release();
    if (runCtxOwned) await disposeRunContext(runCtx);
  }
}
