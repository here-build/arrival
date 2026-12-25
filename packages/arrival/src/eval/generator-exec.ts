/**
 * Public `exec`/`parse` entry: bridges the reader (reader/parse.ts) to the
 * Rust/Wasm engine (`RustExecSession`). Every run executes 100% on Rust/Wasm;
 * the legacy TS evaluator and expander have been retired.
 */
import { AmbientRuntime, type EnvWithInternals } from "../env/AmbientRuntime.js";
import { buildVocabularyMetadata, type Vocabulary } from "../env/vocabulary.js";
import { BASE_ROSTER } from "../env/base-roster.js";
import type { EvalTap } from "../eval-types.js";
import { OutputContractError, R7RSError } from "../errors.js";
import { clearScopeLookupFallback, LexicalScope, registerScopeLookupFallback } from "./LexicalScope.js";
import { sealResolutionChain, type CompiledResolutionChain } from "./CompiledResolutionChain.js";
import { StaticValidationError, type Diagnostic } from "../static-validation/validate-program.js";
import { EnvCapability } from "../common/capability.js";
import { parse as readerParse, parseSync as readerParseSync } from "../reader/parse.js";
import {
  parseProgram,
  validateAgainstResolution,
  type ParsedProgram,
  type SourceParsedProgram,
} from "./exec-phases.js";
import {
  RunContext,
  type MembraneClosure,
  type RunEmission,
  type RunPlayback,
} from "../run/RunContext.js";
import { disposeRunContext, onRunContextDispose } from "../run/run-lifecycle.js";
import type { DisplaySink, NoteSink } from "../run/note-sink.js";
import type { RunCache } from "../run/run-cache.js";
import type { EffectLog } from "../run/effect-log.js";
import type { ReadGuard } from "../run/read-guard.js";
import type { ResourcePathLog } from "../run/resource-paths.js";
// TYPE-ONLY (erased — no runtime scheme-zod edge): exec exit contract's schema type.
import type { output as ZodOutputOf, ZodType } from "../common/scheme-zod/index.js";
import type { AListAlike, SchemeValue } from "../values/types.js";
import { jsToScheme } from "../membrane/rosetta.js";
import { ADict } from "../values/primitives/ADict.js";
import { APair } from "../values/primitives/APair.js";
import { AValue, mergeProvenance } from "../values/primitives/AValue.js";
import { ABytevector } from "../values/primitives/ABytevector.js";
import { ACharacter } from "../values/primitives/ACharacter.js";
import { AString } from "../values/primitives/AString.js";
import { ASymbol } from "../values/primitives/ASymbol.js";
import { printValue } from "../values/print.js";
import { AVector } from "../values/primitives/AVector.js";
import { theVoid } from "../values/primitives/AVoid.js";
import { getArrivalWasmSync, initArrivalWasm, isArrivalWasmReady } from "../wasm-host/engine-loader.js";
import { getSchemeCallableRef } from "../wasm-host/session.js";
import type { DefinedValueExtension } from "../wasm-host/value-extension.js";
import { validateSourceViaWasm } from "../wasm-host/static-validate.js";
import { EvalTrace } from "../provenance/trace.js";

// ── CALL BOUND ARMING ───────────────────────────────────────────────────────
// Bounds are per CALL (docs/execution.md §5). Each entry computes the absolute deadline ONCE,
// arms it on the run handle (`runCtx.bound`) for the call's extent, and releases in `finally`.

function armCall(
  runCtx: RunContext,
  signal: AbortSignal | undefined,
  budgetMs: number | undefined,
  inherit = false,
): { release(): void; fail(): void } {
  const bound = runCtx.bound;
  if (inherit && bound.armed && signal === undefined && budgetMs === undefined) {
    return { release() {}, fail() {} };
  }
  const deadline = budgetMs === undefined ? undefined : performance.now() + budgetMs;
  const token = bound.arm({ signal: signal ?? bound.seedSignal, deadline, budgetMs });
  return { release: () => bound.disarm(token), fail: () => bound.abortCall() };
}

async function ensureWasmReady(fnName: string): Promise<void> {
  if (!isArrivalWasmReady()) {
    await initArrivalWasm();
  }
  if (!isArrivalWasmReady()) {
    throw new Error(`${fnName}: Arrival Wasm engine failed to initialize; the legacy TS evaluator has been removed.`);
  }
}

export interface ExecOptions {
  /** Run's MODEL-FACING NOTE CHANNEL (run/note-sink.ts). */
  notes?: NoteSink;
  /** DISPLAY channel. */
  display?: DisplaySink;
  /** EnvCapability packs assembled onto the self-hosted base (BASE_ROSTER). */
  capabilities?: readonly EnvCapability[];
  /** First-class `ValueExtension` definitions registered on the Wasm session. */
  extensions?: readonly DefinedValueExtension<any, any, any>[];
  /** Shared config bag for `capabilities`. */
  config?: object;
  /** Lexical root the run's top-level defines land in. */
  scope?: LexicalScope;
  /** REUSE an existing RunContext (REPL continuity) instead of minting a fresh one. */
  runCtx?: RunContext;
  /** Pre-parsed program carrying `.source`. */
  program?: SourceParsedProgram;
  /** Retired legacy TS module-eval resolver passthrough. */
  resolver?: unknown;
  tap?: EvalTap;
  /** Retired legacy TS tap node filter. */
  nodeFilter?: (node: AListAlike) => boolean;
  /** Execution-budget signal. */
  signal?: AbortSignal;
  /** Wall-clock execution budget (ms). */
  budgetMs?: number;
  /** Maximum number of host-function calls allowed per exec turn. */
  hostCallBudget?: number;
  /** The run cache (run/run-cache.ts). */
  cache?: RunCache;
  /** The effect log (run/effect-log.ts). */
  effects?: EffectLog;
  /** The read guard (run/read-guard.ts). */
  reads?: ReadGuard;
  /** Opt-in runtime assert that every CQS path segment is a string (default false). */
  strictCQSstrings?: boolean;
  /** Override the per-run resource-path prior-effect log. */
  resourcePaths?: ResourcePathLog;
  /** Host wrap around every membrane interaction. */
  membraneClosure?: MembraneClosure;
  /** Channel 7 — where this run's provenance records land. */
  emission?: RunEmission;
  /** Optional resume playback oracle (`playback → live` on underflow). */
  playback?: RunPlayback;
  /** Region-silent run (hermetic replay). */
  silent?: boolean;
  /** Eager value-plane stamps (hermetic replay). */
  eagerStamps?: boolean;
  /** The exit contract schema validated against the last form's unwrapped JS value. */
  output?: ZodType;
  /** Interpreter-level NIL-TOLERANCE mode. */
  strict?: boolean;
  /** Static validation pass before execution (`"on"` | `"off"`). */
  staticValidation?: "on" | "off";
}

/**
 * COMPLEX tier — "run, get reusable state": boxed, provenance-bearing results
 * PLUS the session handles a caller needs to continue or introspect.
 */
export interface ExecState {
  /** Boxed, provenance-bearing results — one per top-level form. */
  readonly values: readonly SchemeValue[];
  /** The run's lexical accumulation handle. */
  readonly scope: LexicalScope;
  readonly runCtx: RunContext;
}

const sealedChainByVocabulary = new WeakMap<
  Vocabulary,
  { readonly chainFrame: AmbientRuntime; readonly chain: CompiledResolutionChain }
>();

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

export interface ValidateSourceOptions {
  readonly capabilities?: readonly EnvCapability[];
  readonly config?: object;
  readonly scope?: LexicalScope;
  readonly program?: ParsedProgram;
  readonly strict?: boolean;
}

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
  if (!isArrivalWasmReady()) {
    await initArrivalWasm();
  }
  const { capabilities, config, scope, program: passedProgram, strict } = options;
  const normalizedCaps = normalizeCapabilitiesOption(capabilities, "validateSource");
  if (typeof code === "string" && passedProgram === undefined) {
    const wasm = getArrivalWasmSync();
    if (wasm !== null) {
      return validateSourceViaWasm(wasm, code, normalizedCaps, config, scope);
    }
  }
  const program = passedProgram ?? (await parseProgram(code, { strict }));
  const effectiveCapabilities = [...normalizedCaps, ...BASE_ROSTER];
  const vocabulary = await buildVocabularyMetadata(effectiveCapabilities, config);
  const { chain } = sealedVocabularyChain(vocabulary);
  return validateAgainstResolution(program, chain, vocabulary.degraded, scope ?? LexicalScope.fresh());
}

type AttachedRustSession = import("../wasm-host/session.js").RustExecSession;

const rustSessionByRunCtx = new WeakMap<RunContext, AttachedRustSession>();
const rustSessionByScope = new WeakMap<LexicalScope, AttachedRustSession>();
const runCtxByRustSession = new WeakMap<AttachedRustSession, RunContext>();
const disposedRunCtxs = new WeakSet<RunContext>();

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
    const prevRunCtx = runCtxByRustSession.get(existing);
    const needsFreshRunCtx =
      options.runCtx === undefined &&
      (prevRunCtx === undefined ||
        disposedRunCtxs.has(prevRunCtx) ||
        prevRunCtx.cache !== options.cache ||
        prevRunCtx.effects !== options.effects ||
        prevRunCtx.reads !== options.reads);
    const runCtx =
      options.runCtx ??
      (needsFreshRunCtx
        ? new RunContext({
            strict: options.strict ?? prevRunCtx?.strict ?? false,
            signal: options.signal,
            ...(prevRunCtx?.degraded !== undefined && prevRunCtx.degraded.length > 0
              ? { degraded: prevRunCtx.degraded }
              : {}),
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
            ...(prevRunCtx?.vocabulary === undefined ? {} : { vocabulary: prevRunCtx.vocabulary }),
            ...(prevRunCtx?.capabilityConfigurations === undefined
              ? {}
              : { capabilityConfigurations: prevRunCtx.capabilityConfigurations }),
          })
        : prevRunCtx!);
    if (options.runCtx !== undefined || needsFreshRunCtx) {
      existing.setRunCtx(runCtx);
      runCtxByRustSession.set(existing, runCtx);
      if (needsFreshRunCtx) {
        onRunContextDispose(runCtx, async () => {
          disposedRunCtxs.add(runCtx);
          if (rustSessionByRunCtx.get(runCtx) === existing) {
            rustSessionByRunCtx.delete(runCtx);
          }
        });
      }
    } else {
      const mutable = runCtx as {
        emission?: RunEmission;
        playback?: RunPlayback;
        notes?: NoteSink;
        display?: DisplaySink;
        silent?: boolean;
        eagerStamps?: boolean;
      };
      if (options.emission !== undefined) mutable.emission = options.emission;
      if (options.playback !== undefined) mutable.playback = options.playback;
      if (options.notes !== undefined) mutable.notes = options.notes;
      if (options.display !== undefined) mutable.display = options.display;
      if (options.silent !== undefined) mutable.silent = options.silent;
      if (options.eagerStamps !== undefined) mutable.eagerStamps = options.eagerStamps;
    }
    if (options.scope !== undefined) {
      rustSessionByScope.set(baseScope, existing);
      registerScopeLookupFallback(baseScope, (name) => existing.lookupBinding(name));
    }
    rustSessionByRunCtx.set(runCtx, existing);
    return { session: existing, baseScope, runCtx, runCtxOwned: needsFreshRunCtx };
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
      ...(vocabulary !== undefined && vocabulary.degraded.length > 0 ? { degraded: vocabulary.degraded } : {}),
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
      ...(vocabulary === undefined
        ? {}
        : { vocabulary: vocabulary.map, capabilityConfigurations: vocabulary.configsByCapability }),
    });
  const session = await RustExecSession.create({
    capabilities: options.capabilities,
    ...(options.extensions === undefined ? {} : { extensions: options.extensions }),
    config: options.config,
    runCtx,
    strictMembrane: true,
  });
  rustSessionByRunCtx.set(runCtx, session);
  rustSessionByScope.set(baseScope, session);
  registerScopeLookupFallback(baseScope, (name) => session.lookupBinding(name));
  runCtxByRustSession.set(session, runCtx);
  const sessionOwnedByScope = options.scope !== undefined;
  onRunContextDispose(runCtx, async () => {
    disposedRunCtxs.add(runCtx);
    if (rustSessionByRunCtx.get(runCtx) === session) {
      rustSessionByRunCtx.delete(runCtx);
    }
    if (!sessionOwnedByScope) {
      if (rustSessionByScope.get(baseScope) === session) {
        rustSessionByScope.delete(baseScope);
        clearScopeLookupFallback(baseScope);
      }
      await session.disposeAsync();
    }
  });
  return { session, baseScope, runCtx, runCtxOwned };
}

export function datumToSchemeSource(value: unknown): string {
  if (value instanceof AString) return JSON.stringify(value.valueOf());
  if (value instanceof ACharacter) return value.toString();
  if (value instanceof ASymbol) return value.toString(true);
  if (value instanceof APair) {
    const parts: string[] = [];
    let cur: unknown = value;
    while (cur instanceof APair) {
      parts.push(datumToSchemeSource(cur.car));
      cur = cur.cdr;
    }
    if (cur instanceof AValue && cur.kind === "nil") {
      return `(${parts.join(" ")})`;
    }
    return `(${parts.join(" ")} . ${datumToSchemeSource(cur)})`;
  }
  if (value instanceof AVector) {
    return `#(${Array.from(value, (el) => datumToSchemeSource(el)).join(" ")})`;
  }
  if (value instanceof ABytevector) {
    return `#u8(${Array.from(value.__bytevector__).join(" ")})`;
  }
  if (value instanceof ADict) {
    const parts = value.keys().map((k) => `:${k} ${datumToSchemeSource(value.get(k))}`);
    return `(dict${parts.length > 0 ? ` ${parts.join(" ")}` : ""})`;
  }
  return printValue(value);
}

function requireRustSource(code: string | SchemeValue, options: ExecOptions, fnName: string): string {
  if (options.resolver !== undefined) {
    throw new Error(`${fnName}: legacy \`resolver\` option is unsupported; the TS evaluator has been removed.`);
  }
  if (options.nodeFilter !== undefined) {
    throw new Error(`${fnName}: legacy \`nodeFilter\` option is unsupported on the Rust/Wasm engine.`);
  }
  if (options.tap !== undefined && !(options.tap instanceof EvalTrace)) {
    throw new Error(`${fnName}: only EvalTrace taps are supported on the Rust/Wasm engine.`);
  }
  if (options.program !== undefined) {
    if (options.program.source !== undefined) {
      return options.program.source;
    }
    throw new Error(`${fnName}: pre-parsed \`program\` without \`.source\` is unsupported on the Rust/Wasm engine.`);
  }
  if (typeof code === "string") return code;
  if (code instanceof AValue) return datumToSchemeSource(code);
  throw new Error(`${fnName}: executing pre-parsed SchemeValue ASTs directly is unsupported; pass source string.`);
}

function validateBeforeRustExec(code: string, options: ExecOptions, fnName: string): void {
  if (options.staticValidation !== "on") return;
  const wasm = getArrivalWasmSync();
  if (wasm === null) return;
  const normalizedCaps = normalizeCapabilitiesOption(options.capabilities, fnName);
  const extraBoundNames =
    options.scope === undefined ? undefined : rustSessionByScope.get(options.scope)?.getBoundNames();
  const diagnostics = validateSourceViaWasm(
    wasm,
    code,
    normalizedCaps,
    options.config,
    options.scope,
    undefined,
    extraBoundNames,
  );
  if (diagnostics.some((d) => d.severity === "error")) {
    throw new StaticValidationError(diagnostics);
  }
}

export async function execState(code: string | SchemeValue, options: ExecOptions = {}): Promise<ExecState> {
  if (options.capabilities !== undefined) {
    normalizeCapabilitiesOption(options.capabilities, "execState");
  }
  await ensureWasmReady("execState");
  const rustCode = requireRustSource(code, options, "execState");
  validateBeforeRustExec(rustCode, options, "execState");
  const { session, baseScope, runCtx, runCtxOwned } = await acquireRustSession(options, true);
  const ephemeralScope = options.scope === undefined && options.runCtx !== undefined;
  const callBound = armCall(runCtx, options.signal, options.budgetMs);
  const effectiveSignal = options.signal ?? runCtx.bound.seedSignal;
  let succeeded = false;
  if (options.tap instanceof EvalTrace) {
    options.tap.source = options.tap.source === undefined ? rustCode : `${options.tap.source}\n${rustCode}`;
  }
  try {
    const rawValues = await session.execState(rustCode, {
      ...(options.strict === undefined ? {} : { strict: options.strict }),
      ...(effectiveSignal === undefined ? {} : { signal: effectiveSignal }),
      ...(options.budgetMs === undefined ? {} : { budgetMs: options.budgetMs }),
      ...(options.hostCallBudget === undefined ? {} : { hostCallBudget: options.hostCallBudget }),
      ...(ephemeralScope ? { ephemeralScope: true } : {}),
      ...(options.tap instanceof EvalTrace ? { tap: options.tap } : {}),
      ...(options.eagerStamps ? { provArmed: true, includeProv: true } : {}),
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

function collectDeepProvenance(value: unknown, out: Set<number>, seen = new Set<object>()): void {
  if (value === null || typeof value !== "object") return;
  if (seen.has(value)) return;
  if (value instanceof APair) {
    let cur: unknown = value;
    while (cur instanceof APair) {
      if (seen.has(cur)) return;
      seen.add(cur);
      if (cur.provenance.size > 0) {
        for (const id of cur.provenance) out.add(id);
      }
      collectDeepProvenance(cur.car, out, seen);
      cur = cur.cdr;
    }
    collectDeepProvenance(cur, out, seen);
    return;
  }
  seen.add(value);
  if (value instanceof AValue && value.provenance.size > 0) {
    for (const id of value.provenance) out.add(id);
  }
  if (value instanceof AVector) {
    for (const item of value.__vector__) collectDeepProvenance(item, out, seen);
  } else if (value instanceof ADict) {
    for (const k of value.keys()) collectDeepProvenance(value.get(k), out, seen);
  }
}

/**
 * Evaluate a wire procedure `wireSource` and apply it to `args` directly on the
 * Rust/Wasm session attached to `options.scope` / `options.runCtx`, bypassing
 * JS-only `wireScope.env` bindings that the Wasm engine cannot observe.
 */
export async function execWireApplication(
  wireSource: string,
  params: readonly string[],
  args: readonly unknown[],
  options: ExecOptions = {},
): Promise<SchemeValue> {
  if (params.length === 0) {
    const state = await execState(`(${wireSource})`, options);
    return state.values.at(-1) ?? theVoid;
  }
  if (params.length === 1) {
    const idMatch = /^\s*\(\s*lambda\s*\(\s*([^\s()|]+)\s*\)\s*([^\s()|]+)\s*\)\s*$/.exec(wireSource);
    if (idMatch !== null && idMatch[1] === idMatch[2]) {
      return args[0] as SchemeValue;
    }
  }
  if (options.capabilities !== undefined) {
    normalizeCapabilitiesOption(options.capabilities, "execWireApplication");
  }
  await ensureWasmReady("execWireApplication");
  const { session, runCtx, runCtxOwned } = await acquireRustSession(options, true);
  const callBound = armCall(runCtx, options.signal, options.budgetMs);
  const effectiveSignal = options.signal ?? runCtx.bound.seedSignal;
  let succeeded = false;
  if (options.tap instanceof EvalTrace) {
    options.tap.source = options.tap.source === undefined ? wireSource : `${options.tap.source}\n${wireSource}`;
  }
  try {
    const procValues = await session.execState(wireSource, {
      ...(options.strict === undefined ? {} : { strict: options.strict }),
      ...(effectiveSignal === undefined ? {} : { signal: effectiveSignal }),
      ...(options.budgetMs === undefined ? {} : { budgetMs: options.budgetMs }),
      ...(options.hostCallBudget === undefined ? {} : { hostCallBudget: options.hostCallBudget }),
      ephemeralScope: true,
      ...(options.eagerStamps ? { provArmed: true, includeProv: true } : {}),
      perFormResults: true,
      boxedResults: true,
    });
    const proc = procValues.at(-1);
    const ref = getSchemeCallableRef(proc);
    if (ref === undefined) {
      throw new Error(`execWireApplication: wire expression did not evaluate to a Scheme callable: ${wireSource}`);
    }
    const rawResult = await session.invokeSchemeCallableBoxed(ref.handleId, [...args]);
    succeeded = true;
    const boxed = boxForExecState(runCtx, rawResult);
    if (runCtx.eagerStamps) {
      const prov = new Set<number>();
      for (const arg of args) collectDeepProvenance(arg, prov);
      if (prov.size > 0 && boxed instanceof AValue) {
        return boxed.withProvenance(mergeProvenance(boxed.provenance, prov)) as SchemeValue;
      }
    }
    return boxed;
  } catch (error) {
    callBound.fail();
    throw error;
  } finally {
    callBound.release();
    if (!succeeded && runCtxOwned) await disposeRunContext(runCtx);
  }
}

function describeExitValue(value: unknown): string {
  try {
    return JSON.stringify(value) ?? String(value);
  } catch {
    return String(value);
  }
}

function describeExitSchema(schema: ZodType): string {
  const type = (schema as { def?: { type?: string } }).def?.type;
  return typeof type === "string" ? `a value matching the declared ${type} contract` : "the declared output contract";
}

function applyOutputContract(values: unknown[], contract: ZodType | undefined): unknown[] {
  if (contract === undefined) return values;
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
  values[last] = outcome.data;
  return values;
}

/**
 * SIMPLE tier — THE default exec surface, "run, get JS". Executes 100% on Rust/Wasm.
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
  await ensureWasmReady("exec");
  const rustCode = requireRustSource(code, options, "exec");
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
        ...(options.hostCallBudget === undefined ? {} : { hostCallBudget: options.hostCallBudget }),
        ...(ephemeralScope ? { ephemeralScope: true } : {}),
        ...(options.tap instanceof EvalTrace ? { tap: options.tap } : {}),
        ...(options.eagerStamps ? { provArmed: true } : {}),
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
    ...(options.extensions === undefined ? {} : { extensions: options.extensions }),
    config: options.config,
    ...(options.signal === undefined ? {} : { signal: options.signal }),
    ...(runCtx === undefined ? {} : { runCtx }),
    strictMembrane: true,
    ...(options.tap instanceof EvalTrace ? { tap: options.tap } : {}),
  });
  let keepSession = false;
  try {
    const values = await session.exec(rustCode, {
      ...(options.strict === undefined ? {} : { strict: options.strict }),
      ...(options.signal === undefined ? {} : { signal: options.signal }),
      ...(options.budgetMs === undefined ? {} : { budgetMs: options.budgetMs }),
      ...(options.hostCallBudget === undefined ? {} : { hostCallBudget: options.hostCallBudget }),
      ...(options.tap instanceof EvalTrace ? { tap: options.tap } : {}),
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

export function parseSync(code: string, source?: string, strict = false): SchemeValue[] {
  return readerParseSync(code, source, strict);
}

export async function parse(code: string, source?: string): Promise<SchemeValue[]> {
  return readerParse(code, source);
}
