import { z, ZodError } from "zod";
import invariant from "tiny-invariant";
import type { EnvCapability } from "../common/capability.js";
import {
  isAliasDef,
  missingRequiresConfig,
  requiresConfigNeeds,
  requiresConfigReason,
} from "../common/capability-internals.js";
import * as schemeZod from "../common/scheme-zod/index.js";
import { decodeKwargsStrict, drainDroppedKwargNotes } from "../common/kwargs-rejection.js";
import { linearizeDag } from "../common/dag-linearize.js";
import {
  collectKwargsObject,
  normalizeVector,
  type DefineSymbolDef,
  type DefineSyntaxSymbolDef,
  type RosettaSymbolDef,
} from "../common/symbols/_bake.js";
import { formatPositionalRejection } from "../common/symbols/positional-rejection.js";
import {
  AliasTargetError,
  ArityMismatchError,
  ArrivalError,
  AssembleCycleError,
  AssembleLinearizationError,
  attachOffendingValue,
  BudgetExceededError,
  ComplexNumberError,
  type ErrorClass,
  EvalError,
  InteropAccessError,
  LetrecUnassignedError,
  NoLensError,
  NotCallableError,
  ParseError,
  PortabilityError,
  PurityError,
  R7RSError,
  RedefinitionError,
  RegionEscapeError,
  ReplayDivergenceError,
  ReplayScopeError,
  RunDisposedError,
  type SourceLocation,
  SpecialFormShapeError,
  SyntaxRulesError,
  TraceBudgetError,
  UnboundVariableError,
  Unterminated,
  VocabularyCapabilityConflictError,
  WorldFlipError,
} from "../errors.js";
import { applyMembraneClosure, CONSTANT_CTX, RunContext } from "../run/RunContext.js";
import { makeCallCtx, type CallCtx } from "../run/CallCtx.js";
import { disposeRunContext } from "../run/run-lifecycle.js";
import { applyResourcePathCqs } from "../run/resource-paths.js";
import type { ResourcePath } from "../run/path-algebra.js";
import { penetrateThroughCache } from "../run/penetration.js";
import { checkReadWriteGuard } from "../run/read-guard.js";
import { runCacheKey } from "../run/run-cache.js";
import type { CacheClass } from "../common/symbols/_bake.js";
import { isCrossingRaise, markCrossingRaise, raiseMessage } from "../membrane/crossing-raise.js";
import {
  advanceLogicalStep,
  bindCrossingRaiseRecord,
  bumpRunStampCounter,
  claimCrossingCoordinate,
  claimRunStampId,
  emitCrossingMint,
  mintId,
  type ClosureCallWindow,
} from "../eval/provenance-hooks.js";
import { emitHostSchedule, trackEmission } from "../provenance/store/emit.js";
import { appendOrdinal, type OrdinalPath } from "../provenance/store/ids.js";
import { peelSnapshotValue } from "../provenance/trace-snapshot.js";
import { SITE_ID } from "../provenance/scope-id.js";
import { EvalTrace, type Invocation } from "../provenance/trace.js";
import type { EvalTap } from "../eval-types.js";
import { is_callable_value, is_promise } from "../values/value-guards.js";
import {
  closeRegionScope,
  currentRegionScope,
  openRegionScope,
  withRegionScope,
  withRegionScopeCall,
} from "../membrane/region-scope.js";
import { AKernelKeyword } from "../values/AKernelKeyword.js";
import { ABool, schemeFalse, schemeTrue } from "../values/primitives/ABool.js";
import { ABytevector } from "../values/primitives/ABytevector.js";
import { ACharacter } from "../values/primitives/ACharacter.js";
import { DoorProcedure, hostFnToCallable, type ACallable } from "../values/primitives/ACallable.js";
import { ADict, foldKeyName, type DictKey } from "../values/primitives/ADict.js";
import { AExact } from "../values/primitives/AExact.js";
import { AInexact } from "../values/primitives/AInexact.js";
import { ANativeProcedure } from "../values/primitives/ANativeProcedure.js";
import { ANil, nil } from "../values/primitives/ANil.js";
import { __tieKnot, APair } from "../values/primitives/APair.js";
import { ARosettaProcedure, type RosettaMembrane } from "../values/primitives/ARosettaProcedure.js";
import { AString } from "../values/primitives/AString.js";
import { ASymbol } from "../values/primitives/ASymbol.js";
import { AVector } from "../values/primitives/AVector.js";
import { theVoid } from "../values/primitives/AVoid.js";
import { eof } from "../values/primitives/EOF.js";
import { AJSArray } from "../membrane/AJSArray.js";
import { AJSObject } from "../membrane/AJSObject.js";
import { accessHas, hasInheritedInteropStamp, isMarkedInteropPrivate } from "../membrane/interop-access.js";
import { jsToScheme } from "../membrane/rosetta.js";
import { AOpaqueHandle } from "../values/primitives/AOpaqueHandle.js";
import { attest, freshIfSingleton, isAttested } from "../values/attestation.js";
import { AValue, EMPTY_PROVENANCE } from "../values/primitives/AValue.js";
import type { SchemeValue } from "../values/types.js";
import type { WasmEngineSession } from "../../wasm/arrival_engine_wasm.js";
import { getArrivalWasmSync, initArrivalWasm } from "./engine-loader.js";
import { HostSlab, isHostHandleWire, type HostHandlePayload } from "./host-slab.js";
import {
  getFacadeRecord,
  isMintedValueExtension,
  isWireExtendedValue,
  type DefinedValueExtension,
} from "./value-extension.js";

export type DoorCategoryWire =
  | "prohibited-dynamics"
  | "not-implemented"
  | "missing-configuration"
  | "unsupported-form"
  | "opaque";

export interface HostFnSpecWire {
  readonly hostFnId: number;
  readonly name: string;
  readonly minArity?: number;
  readonly maxArity?: number;
  readonly isRosetta?: boolean;
  readonly outOfTime?: boolean;
  readonly preludeOnly?: boolean;
}

export interface DoorSpecWire {
  readonly name: string;
  readonly category: DoorCategoryWire;
  readonly reason: string;
  readonly owner?: string;
  readonly needsConfig?: string;
}

export interface HostCapabilitySpecWire {
  readonly name: string;
  readonly preludes?: readonly string[];
  readonly macroPreludes?: readonly string[];
  readonly hostFns?: readonly HostFnSpecWire[];
  readonly doors?: readonly DoorSpecWire[];
  readonly keywords?: readonly string[];
}

export interface RemoteHostFnDescriptor {
  readonly name: string;
  readonly minArity?: number;
  readonly maxArity?: number;
  readonly isRosetta?: boolean;
  readonly outOfTime?: boolean;
}

export interface RemoteCapabilitySpec {
  readonly name: string;
  readonly preludes?: readonly string[];
  readonly keywords?: readonly string[];
  readonly doors?: readonly DoorSpecWire[];
  readonly hostFns: readonly RemoteHostFnDescriptor[];
}

export interface CrossingLifecycleEventLite {
  readonly kind: "start" | "resolve" | "reject";
  readonly op: string;
  readonly capName: string;
  readonly hostFnId: number;
  readonly durationMs?: number;
}

export interface ExecOptions {
  readonly stepBudget?: number;
  readonly maxSteps?: number;
  readonly sliceSteps?: number;
  readonly budgetMs?: number;
  readonly hostCallBudget?: number;
  readonly signal?: AbortSignal;
  readonly provArmed?: boolean;
  readonly strict?: boolean;
  readonly perFormResults?: boolean;
  readonly boxedResults?: boolean;
  readonly includeProv?: boolean;
  readonly regionId?: string;
  readonly recordSigma?: boolean;
  readonly templateHash?: string;
  readonly regionEpoch?: string;
  readonly onCrossing?: (event: CrossingLifecycleEventLite) => void;
  /** Optional `EvalTap` (`EvalTrace` crossing-mode when running on Rust/Wasm). */
  readonly tap?: EvalTap;
  /** Enforce TS `exec()` membrane laws (`NoLensError` for unbranded class returns, `z.dynamic` callable door, boxed plain containers). Default `false` to preserve direct `HostSlab` pass-by-reference interop. */
  readonly strictMembrane?: boolean;
  /** Evaluate against the post-prelude base scope without advancing the session's committed scope (used when reusing `runCtx` without an explicit `scope`). */
  readonly ephemeralScope?: boolean;
  /** Optional structural `SITE_ID` prefix stamped on AST slots produced by `execInFrame` (e.g. `mod:lib.scm:`). */
  readonly sitePrefix?: string;
}

export interface DegradedExtensionInfo {
  readonly op: string;
  readonly coordinate: unknown;
  readonly typeName: string;
  readonly reason: string;
}

export interface ReplayOutcome {
  readonly values: unknown[];
  readonly extDegraded: boolean;
  readonly degradedExtensions: DegradedExtensionInfo[];
  readonly replayedCount: number;
  readonly liveCount: number;
}

export interface RustExecSessionOptions {
  readonly realmId?: number;
  readonly capabilities?: readonly EnvCapability[];
  readonly remoteCapabilities?: readonly RemoteCapabilitySpec[];
  readonly extensions?: readonly DefinedValueExtension<any, any, any>[];
  readonly overridableParams?: Record<string, unknown> | null;
  readonly config?: object;
  readonly runCtx?: RunContext;
  readonly signal?: AbortSignal;
  readonly capabilityConfigs?:
    | ReadonlyMap<EnvCapability, Record<string, unknown>>
    | Record<string, Record<string, unknown>>;
  readonly invokeRemoteHostFn?: (capName: string, fnName: string, args: unknown[]) => Promise<unknown>;
  readonly invokeRemoteHostProc?: (realmId: number, handleId: number, args: unknown[]) => Promise<unknown>;
  readonly readRemoteField?: (realmId: number, handleId: number, key: string) => Promise<unknown>;
  readonly onCrossing?: (event: CrossingLifecycleEventLite) => void;
  /** Optional `EvalTap` (`EvalTrace` crossing-mode when running on Rust/Wasm). */
  readonly tap?: EvalTap;
  /** Enforce TS `exec()` membrane laws (`NoLensError` for unbranded class returns, `z.dynamic` callable door, boxed plain containers). Default `false` to preserve direct `HostSlab` pass-by-reference interop. */
  readonly strictMembrane?: boolean;
  /** Evaluate against the post-prelude base scope without advancing the session's committed scope (used when reusing `runCtx` without an explicit `scope`). */
  readonly ephemeralScope?: boolean;
  /** Optional structural `SITE_ID` prefix stamped on AST slots produced by `execInFrame` (e.g. `mod:lib.scm:`). */
  readonly sitePrefix?: string;
}

interface HostFnStampBox {
  stampId?: number;
  attested?: boolean;
  argAttested?: readonly boolean[];
  internObjects?: boolean;
  site?: string;
  rootSite?: string;
  branchTrack?: readonly number[];
  parentTraceInv?: Invocation;
}

interface CompiledHostFn {
  readonly hostFnId: number;
  readonly capName: string;
  readonly name: string;
  readonly isRosetta: boolean;
  readonly voidOut?: boolean;
  readonly isRemote?: boolean;
  readonly invoke: (args: unknown[], stampOut?: HostFnStampBox) => unknown;
}

interface HostScheduleTripleWire {
  readonly left: readonly number[];
  readonly right: readonly number[];
  readonly verdict: number;
}

interface StepOutcomeDone {
  readonly kind: "done";
  readonly values: unknown[];
  readonly hostSchedules?: readonly (readonly HostScheduleTripleWire[])[];
}

interface StepOutcomeYieldHostCall {
  readonly kind: "yieldHostCall";
  readonly runId: number;
  readonly hostFnId: number;
  readonly args: unknown[];
  readonly argAttested?: readonly boolean[];
  readonly regionId: number;
  readonly isRosetta: boolean;
  readonly site?: string;
  readonly rootSite?: string;
  readonly branchTrack?: readonly number[];
  readonly hostSchedules?: readonly (readonly HostScheduleTripleWire[])[];
}

interface StepOutcomeYieldHostProcCall {
  readonly kind: "yieldHostProcCall";
  readonly runId: number;
  readonly realmId: number;
  readonly handleId: number;
  readonly args: unknown[];
}

interface StepOutcomeYieldReadField {
  readonly kind: "yieldReadField";
  readonly runId: number;
  readonly handle: { readonly realmId: number; readonly handleId: number; readonly originId: number };
  readonly key: string;
}

interface StepOutcomeYieldReadFieldsBatch {
  readonly kind: "yieldReadFieldsBatch";
  readonly runId: number;
  readonly handle: { readonly realmId: number; readonly handleId: number; readonly originId: number };
  readonly keys: readonly string[] | null;
}

interface StepOutcomeYieldReadMultiFieldsBatch {
  readonly kind: "yieldReadMultiFieldsBatch";
  readonly runId: number;
  readonly handles: readonly {
    readonly realmId: number;
    readonly handleId: number;
    readonly originId: number;
  }[];
  readonly keys: readonly string[] | null;
}

interface ParallelMapBranchWire {
  readonly runId: number;
  readonly outcome: StepOutcome;
}

interface StepOutcomeYieldParallelMap {
  readonly kind: "yieldParallelMap";
  readonly runId: number;
  readonly branches: readonly ParallelMapBranchWire[];
}

interface StepOutcomeYieldTimeSlice {
  readonly kind: "yieldTimeSlice";
  readonly runId: number;
}

interface StepOutcomeError {
  readonly kind: "error";
  readonly error: {
    readonly code: string;
    readonly message: string;
    readonly kind: string;
    readonly span?: readonly [number, number];
    readonly hint?: string;
    readonly offendingValue?: unknown;
    readonly stack?: readonly string[];
  };
}

type StepOutcome =
  | StepOutcomeDone
  | StepOutcomeYieldHostCall
  | StepOutcomeYieldHostProcCall
  | StepOutcomeYieldReadField
  | StepOutcomeYieldReadFieldsBatch
  | StepOutcomeYieldReadMultiFieldsBatch
  | StepOutcomeYieldParallelMap
  | StepOutcomeYieldTimeSlice
  | StepOutcomeError;

interface ResumeStepOutcomeDone {
  readonly kind: "done";
  readonly values: unknown[];
  readonly replayedCount: number;
  readonly liveCount: number;
  readonly extDegraded: boolean;
  readonly degradedExtensions: DegradedExtensionInfo[];
}

interface ResumeStepOutcomeYieldLiveHostCall {
  readonly kind: "yieldLiveHostCall";
  readonly hostFnId: number;
  readonly op: string;
  readonly args: unknown[];
}

type ResumeStepOutcome = ResumeStepOutcomeDone | ResumeStepOutcomeYieldLiveHostCall | StepOutcomeError;

function classifyRustErrorCategory(err: StepOutcomeError["error"]): ErrorClass {
  switch (err.kind) {
    case "unboundVariable":
      return "unbound-variable";
    case "redefinitionError":
    case "prohibitedDynamics":
      return "prohibited-dynamics";
    case "typeError":
      return "type-mismatch";
    case "numericOverflow":
      return "exact-overflow";
    case "contractPurityError":
      return "contract-shape";
    case "schemeRaise":
      return "user-error";
    default:
      break;
  }
  switch (err.code) {
    case "E-UNBOUND":
      return "unbound-variable";
    case "E-REDEFINE":
    case "E-PROHIBITED-DYNAMICS":
      return "prohibited-dynamics";
    case "E-TYPE-ERROR":
      return "type-mismatch";
    case "E-NUMERIC-OVERFLOW":
      return "exact-overflow";
    case "E-CONTRACT-PURITY":
      return "contract-shape";
    case "E-SCHEME-RAISE":
      return "user-error";
    default:
      return "other";
  }
}

export class RustEngineError extends ArrivalError {
  public override readonly name = "RustEngineError";
  readonly "arrival/error-category": ErrorClass;
  readonly code: string;
  readonly kind: string;
  readonly span?: readonly [number, number];
  readonly hint?: string;

  constructor(err: StepOutcomeError["error"]) {
    super(`[${err.code}] ${err.message}${err.hint ? ` — ${err.hint}` : ""}`);
    this.code = err.code;
    this.kind = err.kind;
    this.span = err.span;
    this.hint = err.hint;
    this["arrival/error-category"] = classifyRustErrorCategory(err);
  }
}

function attachRustMeta(target: ArrivalError, err: StepOutcomeError["error"]): ArrivalError {
  const meta = target as unknown as {
    code?: string;
    kind?: string;
    span?: readonly [number, number];
    hint?: string;
  };
  if (meta.code === undefined) meta.code = err.code;
  if (meta.kind === undefined) meta.kind = err.kind;
  if (meta.span === undefined && err.span !== undefined) meta.span = err.span;
  if (meta.hint === undefined && err.hint !== undefined) meta.hint = err.hint;
  if (err.stack && err.stack.length > 0 && target.schemeStack.length === 0) {
    for (const form of err.stack) {
      target.schemeStack.push({ code: { toString: () => form } } as never);
    }
  }
  return target;
}

function spanToSourceLocation(code: string, span?: readonly [number, number]): SourceLocation | undefined {
  if (!span) return undefined;
  const offset = Math.max(0, Math.min(span[0], code.length));
  let line = 1;
  let col = 0;
  for (let i = 0; i < offset; i++) {
    if (code.charCodeAt(i) === 10) {
      line++;
      col = 0;
    } else {
      col++;
    }
  }
  return { line, col, offset };
}

function isSyntaxRulesMessage(message: string): boolean {
  return (
    /^syntax-rules\b/.test(message) ||
    /^no matching syntax in macro\b/.test(message) ||
    /^macro expansion\b/.test(message)
  );
}

export function rustErrorToArrivalError(err: StepOutcomeError["error"], sourceCode?: string): Error {
  const location = sourceCode !== undefined ? spanToSourceLocation(sourceCode, err.span) : undefined;
  switch (true) {
    case err.code === "E-UNBOUND" || err.kind === "unboundVariable": {
      const m = err.message.match(/^unbound variable:\s*(.+)$/);
      const name = m ? m[1]!.trim() : err.message;
      return attachRustMeta(new UnboundVariableError(name, [], err.hint, err.code), err);
    }
    case err.code === "E-UNINITIALIZED-BINDING": {
      const m = err.message.match(/letrec binding `([^']+)'|cannot read letrec binding '([^']+)'/);
      const name = m ? (m[1] ?? m[2] ?? err.message) : err.message;
      return attachRustMeta(new LetrecUnassignedError(name), err);
    }
    case err.code === "E-REDEFINE" || err.kind === "redefinitionError": {
      const m = err.message.match(/^cannot redefine immutable binding:\s*(.+)$/);
      const name = m ? m[1]!.trim() : err.message;
      return attachRustMeta(new RedefinitionError(name), err);
    }
    case err.code === "E-PROHIBITED-DYNAMICS" || err.kind === "prohibitedDynamics": {
      const doorMatch = err.message.match(/^(\S+) @ (\S+) is not available\./);
      if (doorMatch) {
        return attachRustMeta(new PurityError(err.message, doorMatch[1]!, doorMatch[2]!), err);
      }
      return attachRustMeta(new PurityError(`[${err.code}] ${err.message}`, err.code), err);
    }
    case err.code === "E-PORTABILITY":
      return attachRustMeta(new PortabilityError(err.message, err.hint ?? err.message), err);
    case err.code === "E-BUDGET-EXCEEDED" || err.kind === "budgetExceeded":
      return attachRustMeta(new BudgetExceededError(`[${err.code}] ${err.message}`), err);
    case err.code === "E-COMPLEX-UNSUPPORTED":
      return attachRustMeta(new ComplexNumberError(), err);
    case err.code === "E-REGION-ESCAPE" || err.kind === "regionEscapeError":
      return attachRustMeta(new RegionEscapeError(), err);
    case err.code === "E-RUN-DISPOSED" || err.kind === "runDisposedError":
      return attachRustMeta(new RunDisposedError(), err);
    case err.code === "E-UNTERMINATED":
      return new Unterminated(err.message, location);
    case err.code === "E-NUMERIC-OVERFLOW" && err.span !== undefined:
      return new ParseError(err.message, location, err.code);
    case err.code === "E-SYNTAX" || err.kind === "syntax": {
      const cleanMessage = err.message.replace(/^syntax:\s*/, "");
      if (isSyntaxRulesMessage(cleanMessage)) {
        return attachRustMeta(
          new SyntaxRulesError(cleanMessage, {
            hint: err.hint,
            location,
            macro: /^syntax-rules\b/.test(cleanMessage) ? cleanMessage : undefined,
          }),
          err,
        );
      }
      let effectiveHint: string | string[] | undefined = err.hint;
      if (
        err.code === "E-LET-BRACKET-BINDINGS-LIST" &&
        typeof err.hint === "string" &&
        cleanMessage.includes("has an odd number of elements")
      ) {
        const inner = err.hint.slice(1, -1).trim();
        const parts = inner.split(/\s+/).filter(Boolean);
        const pairs: string[] = [];
        for (let i = 0; i + 1 < parts.length; i += 2) {
          pairs.push(`(${parts[i]} ${parts[i + 1]})`);
        }
        if (pairs.length > 0) {
          effectiveHint = [err.hint, pairs.join(" ")];
        }
      } else if (err.code === "E-COND-BRACKET-CLAUSE" && cleanMessage.startsWith("case clause [] is empty")) {
        effectiveHint = ["[(datum…) expr…]", "[else expr…]"];
      }
      const colonIdx = cleanMessage.indexOf(":");
      const cause = new EvalError(cleanMessage, {
        code: err.code,
        hint: effectiveHint,
        location,
      });
      if (colonIdx > 0 && colonIdx < 32 && /^[a-zA-Z0-9_*\-+!?]+$/.test(cleanMessage.slice(0, colonIdx))) {
        const form = cleanMessage.slice(0, colonIdx);
        const problem = cleanMessage.slice(colonIdx + 1).trimStart();
        const shapeErr = new SpecialFormShapeError(form, problem, err.code, location);
        (shapeErr as { cause?: Error }).cause = cause;
        if (effectiveHint !== undefined) (shapeErr as { hint?: string | string[] }).hint = effectiveHint;
        return attachRustMeta(shapeErr, err);
      }
      const shapeErr = new SpecialFormShapeError("syntax", cleanMessage, err.code, location);
      shapeErr.message = location
        ? `${cleanMessage} at ${location.line}:${location.col}`
        : cleanMessage;
      (shapeErr as { cause?: Error }).cause = cause;
      if (effectiveHint !== undefined) (shapeErr as { hint?: string | string[] }).hint = effectiveHint;
      return attachRustMeta(shapeErr, err);
    }
    case err.code === "E-CLOJURE-ANON-FN-VECTOR":
      return attachRustMeta(new NotCallableError("clojure-anon-fn", "vector"), err);
    case err.code === "E-DICT-AS-OPERATOR":
      return attachRustMeta(new NotCallableError("dict", "dict"), err);
    case err.code === "E-TYPE-ERROR" || err.kind === "typeError": {
      if (/^:[^:]+: cannot access field on /.test(err.message)) {
        return new TypeError(err.message);
      }
      const notCallVec = err.message.match(/^Not callable: a vector sits in operator\/call-head position/);
      if (notCallVec) {
        return attachRustMeta(new NotCallableError("clojure-anon-fn", "vector"), err);
      }
      const notCallDict = err.message.match(/^Not callable: a dict sits in operator\/call-head position/);
      if (notCallDict) {
        return attachRustMeta(new NotCallableError("dict", "dict"), err);
      }
      const notCallStr = err.message.match(/^"([^"]*)" is a string, not a function/);
      if (notCallStr) {
        return attachRustMeta(new NotCallableError("quoted-string", "string", notCallStr[1]), err);
      }
      const notCallType = err.message.match(/^Not callable: a (\S+) sits in operator\/call-head position/);
      if (notCallType) {
        return attachRustMeta(new NotCallableError("type", notCallType[1]!), err);
      }
      const wrapMatch = err.message.match(/^cannot apply ([+\-*/]) to \((.*)\)$/);
      if (wrapMatch) {
        const cause = new Error(`Cannot convert to SchemeNumeric (args: ${wrapMatch[2]})`);
        return new TypeError(err.message, { cause });
      }
      const arityMatch = err.message.match(
        /^(?:`([^`]+)`|this lambda) takes (exactly|at least) \d+ arguments? \(([^)]*)\), got (\d+)/,
      );
      if (arityMatch) {
        const procName = arityMatch[1];
        const variadic = arityMatch[2] === "at least";
        const rawParams = arityMatch[3]!.trim();
        const params = rawParams
          ? rawParams
              .replace(/\s*\.\s*\S+$/, "")
              .trim()
              .split(/\s+/)
              .filter(Boolean)
          : [];
        const got = Number(arityMatch[4]);
        return attachRustMeta(new ArityMismatchError(procName, params, variadic, got), err);
      }
      return attachRustMeta(new RustEngineError(err), err);
    }
    default:
      return attachRustMeta(new RustEngineError(err), err);
  }
}

function isPlainObject(value: object): boolean {
  const proto = Object.getPrototypeOf(value) as object | null;
  return proto === Object.prototype || proto === null;
}

function isPlainDictObject(value: object): boolean {
  if (value instanceof Error) return false;
  if (isMarkedInteropPrivate(value)) return false;
  return isPlainObject(value);
}

function internObjectWire(
  slab: HostSlab,
  obj: object,
): { readonly __hostHandle: HostHandlePayload & { readonly isPlainDict?: true } } {
  const payload = slab.intern(obj, "object");
  if (isPlainDictObject(obj)) {
    return { __hostHandle: { ...payload, isPlainDict: true } };
  }
  return { __hostHandle: payload };
}

const BATCH_BLOCKED_KEYS: ReadonlySet<string> = new Set(["__proto__", "constructor", "prototype"]);

function makeTypeTagError(message: string): Error {
  return Object.assign(new Error(message), { code: "E-TYPE-TAG" });
}

function stripOptionalSuffixTag(tag: string): readonly [string, boolean] {
  return tag.endsWith("/optional") ? [tag.slice(0, -"/optional".length), true] : [tag, false];
}

function validateOverridableSchemaTag(
  tag: unknown,
  val: unknown,
  bindingName: string,
  isOverride: boolean,
): void {
  const sourceSuffix = isOverride ? " (from an environment override)" : " (from the in-form default)";
  const got = () => (typeof val === "string" ? JSON.stringify(val) : String(val));
  if (typeof tag === "string") {
    const [base, isOpt] = stripOptionalSuffixTag(tag);
    if (isOpt && (val === null || val === undefined)) return;
    let ok: boolean;
    switch (base) {
      case "string":
        ok = typeof val === "string";
        break;
      case "number":
        ok = typeof val === "number";
        break;
      case "integer":
        ok = typeof val === "number" && Number.isInteger(val);
        break;
      case "boolean":
        ok = typeof val === "boolean";
        break;
      case "dict":
      case "object":
        ok = typeof val === "object" && val !== null && !Array.isArray(val);
        break;
      case "array":
      case "list":
        ok = val === null || Array.isArray(val);
        break;
      case "any":
        ok = true;
        break;
      default:
        throw makeTypeTagError(`define/overridable ${bindingName}: unrecognized type tag '${base}'`);
    }
    if (!ok) {
      throw makeTypeTagError(`define/overridable ${bindingName}: expected ${base}, got ${got()}${sourceSuffix}`);
    }
    return;
  }
  if (Array.isArray(tag) && tag.length > 0 && typeof tag[0] === "string") {
    const [base, isOpt] = stripOptionalSuffixTag(tag[0]);
    if (isOpt && (val === null || val === undefined)) return;
    const rest = tag.slice(1);
    switch (base) {
      case "enum": {
        const matched = rest.some((choice) => Object.is(choice, val) || JSON.stringify(choice) === JSON.stringify(val));
        if (!matched) {
          const choices = rest.map((c) => (typeof c === "string" ? JSON.stringify(c) : String(c))).join(",");
          throw makeTypeTagError(
            `define/overridable ${bindingName}: expected one of [${choices}], got ${got()}${sourceSuffix}`,
          );
        }
        return;
      }
      case "array": {
        if (rest.length < 1) {
          throw makeTypeTagError(`define/overridable ${bindingName}: s/array requires an element tag`);
        }
        if (val !== null && !Array.isArray(val)) {
          throw makeTypeTagError(`define/overridable ${bindingName}: expected array/list, got ${got()}${sourceSuffix}`);
        }
        for (const elem of (val as unknown[] | null) ?? []) {
          validateOverridableSchemaTag(rest[0], elem, bindingName, isOverride);
        }
        return;
      }
      case "object": {
        if (typeof val !== "object" || val === null || Array.isArray(val)) {
          throw makeTypeTagError(`define/overridable ${bindingName}: expected object/dict, got ${got()}${sourceSuffix}`);
        }
        const rec = val as Record<string, unknown>;
        for (const fieldSpec of rest) {
          if (!Array.isArray(fieldSpec) || fieldSpec.length < 2 || typeof fieldSpec[0] !== "string") {
            throw makeTypeTagError(`define/overridable ${bindingName}: malformed s/field entry`);
          }
          const [fname, ftag] = fieldSpec as [string, unknown];
          if (Object.hasOwn(rec, fname)) {
            validateOverridableSchemaTag(ftag, rec[fname], bindingName, isOverride);
          } else {
            const isFieldOpt =
              (typeof ftag === "string" && ftag.endsWith("/optional")) ||
              (Array.isArray(ftag) && typeof ftag[0] === "string" && ftag[0].endsWith("/optional"));
            if (!isFieldOpt) {
              throw makeTypeTagError(
                `define/overridable ${bindingName}: expected object with field '${fname}', got ${got()}${sourceSuffix}`,
              );
            }
          }
        }
        return;
      }
      default:
        throw makeTypeTagError(`define/overridable ${bindingName}: unrecognized type tag '${base}'`);
    }
  }
  throw makeTypeTagError(`define/overridable ${bindingName}: unrecognized type tag ${String(tag)}`);
}

/** Exact set of built-in Scheme/Arrival base-roster capability IDs already provided natively by Rust. */
const BASE_ROSTER_CAPABILITY_NAMES: ReadonlySet<string> = new Set([
  "arrival/core",
  "scheme/bytevectors",
  "scheme/chars",
  "scheme/core",
  "scheme/equality",
  "scheme/exceptions",
  "scheme/lists",
  "scheme/numeric",
  "scheme/polyglot",
  "scheme/polyglot-clojure",
  "scheme/polyglot-lisp",
  "scheme/polyglot-racket",
  "scheme/polyglot-stubs",
  "scheme/r7rs/binding",
  "scheme/r7rs/booleans",
  "scheme/r7rs/bytevectors",
  "scheme/r7rs/characters",
  "scheme/r7rs/control",
  "scheme/r7rs/equality",
  "scheme/r7rs/eval",
  "scheme/r7rs/exceptions",
  "scheme/r7rs/host",
  "scheme/r7rs/numeric",
  "scheme/r7rs/strings",
  "scheme/r7rs/syntax",
  "scheme/r7rs/vectors",
  "scheme/srfi-1",
  "scheme/srfi-2",
  "scheme/srfi-8",
  "scheme/srfi-13",
  "scheme/srfi-26",
  "scheme/srfi-28",
  "scheme/srfi-43",
  "scheme/srfi-95",
  "scheme/srfi-128",
  "scheme/srfi-151",
  "scheme/srfi-189",
  "scheme/srfi-235",
  "scheme/srfi-stubs",
  "scheme/strings",
  "scheme/sugarcoat",
  "scheme/vectors",
]);

function isBaseRosterCapabilityName(name: string): boolean {
  return BASE_ROSTER_CAPABILITY_NAMES.has(name);
}

const branchWindowsByRunCtx = new WeakMap<RunContext, Map<string, ClosureCallWindow>>();

function getBranchWindow(
  runCtx: RunContext,
  branchTrack: readonly number[] | undefined,
): ClosureCallWindow | undefined {
  if (branchTrack === undefined || branchTrack.length === 0) return undefined;
  let byKey = branchWindowsByRunCtx.get(runCtx);
  if (byKey === undefined) {
    byKey = new Map();
    branchWindowsByRunCtx.set(runCtx, byKey);
  }
  const key = branchTrack.join(",");
  let win = byKey.get(key);
  if (win === undefined) {
    const baseCoord = runCtx.emission?.coordinate;
    const ordinalPath: OrdinalPath = [...(baseCoord?.ordinalPath ?? [0]), ...branchTrack];
    win = {
      coordinate: {
        templateHash: baseCoord?.templateHash ?? "",
        ordinalPath,
        regionEpoch: baseCoord?.regionEpoch ?? "",
      },
      calls: new Map(),
      instance: 0,
      logicalStep: 0,
    };
    byKey.set(key, win);
  }
  return win;
}

function makeHostCallCtx(
  runCtx: RunContext,
  configuration: Record<string, unknown>,
  resources: unknown,
  currentInvocation?: Invocation,
  closureCall?: ClosureCallWindow,
): unknown {
  return {
    runCtx,
    invocation: { currentInvocation },
    configuration,
    resources,
    ...(closureCall === undefined ? {} : { closureCall }),
  };
}

function resolveCapConfig(
  cap: EnvCapability,
  configs: RustExecSessionOptions["capabilityConfigs"],
  flatConfig: RustExecSessionOptions["config"],
): Record<string, unknown> {
  let raw: Record<string, unknown>;
  if (configs instanceof Map) {
    raw = configs.get(cap) ?? (flatConfig as Record<string, unknown> | undefined) ?? {};
  } else if (configs) {
    raw =
      (configs as Record<string, Record<string, unknown>>)[cap.name] ??
      (flatConfig as Record<string, unknown> | undefined) ??
      {};
  } else {
    raw = (flatConfig as Record<string, unknown> | undefined) ?? {};
  }
  const schema = cap.spec.configuration ? z.object(cap.spec.configuration) : z.object({});
  return schema.parse(raw);
}

function missingConfigDoor(
  capName: string,
  symbolName: string,
  missing: readonly (string | readonly string[])[],
  doc: string | undefined,
): DoorSpecWire {
  const needs = requiresConfigNeeds(missing);
  return {
    name: symbolName,
    category: "missing-configuration",
    reason: requiresConfigReason(missing, doc),
    owner: capName,
    ...(needs[0] === undefined ? {} : { needsConfig: needs[0] }),
  };
}

function assertNoWorldFlip(symbolName: string, value: unknown, seen?: WeakSet<object>): void {
  if (getFacadeRecord(value) !== undefined) return;
  if (value instanceof AValue) throw new WorldFlipError(symbolName, value.constructor.name);
  if (value === null || typeof value !== "object") return;
  const marked = seen ?? new WeakSet<object>();
  if (marked.has(value)) return;
  marked.add(value);
  if (Array.isArray(value)) {
    for (const element of value) assertNoWorldFlip(symbolName, element, marked);
    return;
  }
  const proto = Object.getPrototypeOf(value) as object | null;
  if (proto === Object.prototype || proto === null) {
    for (const element of Object.values(value)) assertNoWorldFlip(symbolName, element, marked);
  }
}

function slotSchemaAt(inSchema: unknown, index: number): unknown {
  const def = schemeZod.defOf(inSchema);
  if (def?.type === "tuple") {
    const items = def.items ?? [];
    return index < items.length ? items[index] : def.rest;
  }
  if (def?.type === "array") return def.element;
  return inSchema;
}

function schemaAcceptsUndefined(schema: unknown): boolean {
  if (!schema || typeof schema !== "object") return false;
  const name = schemeZod.lookupName(schema);
  if (name === "undefinedResult") return false;
  const def = schemeZod.defOf(schema);
  if (!def) return false;
  if (def.type === "optional" || def.type === "default") return true;
  if (def.type === "union" && def.options) {
    return def.options.some((opt) => schemaAcceptsUndefined(opt));
  }
  return false;
}

const SCHEME_CALLABLE_REF = Symbol("arrival/scheme-callable-ref");

interface SchemeCallableRefMeta {
  readonly owner: object;
  readonly handleId: number;
  readonly minArity?: number;
  readonly maxArity?: number | null;
}

export interface SchemeCallableWire {
  readonly __schemeCallable: {
    readonly handleId: number;
    readonly kind: "lambda" | "native";
    readonly name?: string | null;
    readonly minArity?: number;
    readonly maxArity?: number | null;
  };
}

export interface SchemeCallableRefWire {
  readonly __schemeCallableRef: number;
}

export interface SchemeCallableInvoker {
  readonly owner: object;
  readonly invoke: (handleId: number, args: unknown[]) => Promise<unknown>;
  readonly invokeHostFn?: (hostFnId: number, args: unknown[]) => Promise<unknown>;
  readonly hostFnName?: (hostFnId: number) => string | undefined;
}

export function isSchemeCallableWire(value: unknown): value is SchemeCallableWire {
  if (typeof value !== "object" || value === null) return false;
  const keys = Object.keys(value);
  if (keys.length !== 1 || keys[0] !== "__schemeCallable") return false;
  const inner = (value as { readonly __schemeCallable?: unknown }).__schemeCallable;
  if (typeof inner !== "object" || inner === null) return false;
  const candidate = inner as { handleId?: unknown; kind?: unknown };
  return (
    typeof candidate.handleId === "number" &&
    (candidate.kind === "lambda" || candidate.kind === "native")
  );
}

export function isSchemeCallableRefWire(value: unknown): value is SchemeCallableRefWire {
  if (typeof value !== "object" || value === null) return false;
  const keys = Object.keys(value);
  if (keys.length !== 1 || keys[0] !== "__schemeCallableRef") return false;
  return typeof (value as { readonly __schemeCallableRef?: unknown }).__schemeCallableRef === "number";
}

export function getSchemeCallableRef(value: unknown): SchemeCallableRefMeta | undefined {
  if (typeof value !== "function" && (typeof value !== "object" || value === null)) return undefined;
  const rec = (value as Record<symbol, unknown>)[SCHEME_CALLABLE_REF];
  if (typeof rec === "object" && rec !== null && "handleId" in rec && "owner" in rec) {
    return rec as SchemeCallableRefMeta;
  }
  return undefined;
}

export function wrapSchemeCallable(
  meta: SchemeCallableWire["__schemeCallable"],
  owner: object,
  invoke: (handleId: number, args: unknown[]) => Promise<unknown>,
): (...args: unknown[]) => Promise<unknown> {
  const fn = async (...args: unknown[]): Promise<unknown> => invoke(meta.handleId, args);
  Object.defineProperty(fn, "name", { value: meta.name ?? "" });
  (fn as unknown as Record<symbol, SchemeCallableRefMeta>)[SCHEME_CALLABLE_REF] = {
    owner,
    handleId: meta.handleId,
    ...(typeof meta.minArity === "number" ? { minArity: meta.minArity } : {}),
    ...(meta.maxArity === undefined ? {} : { maxArity: meta.maxArity }),
  };
  return fn;
}

export function containsSchemeCallableDeep(value: unknown, seen = new WeakSet<object>()): boolean {
  if (getSchemeCallableRef(value) !== undefined) return true;
  if (value === null || typeof value !== "object" || seen.has(value)) return false;
  seen.add(value);
  if (Array.isArray(value)) return value.some((el) => containsSchemeCallableDeep(el, seen));
  if (isPlainObject(value)) return Object.values(value).some((el) => containsSchemeCallableDeep(el, seen));
  return false;
}

function stripSchemeCallablesDeep(value: unknown, seen = new WeakMap<object, unknown>()): unknown {
  if (getSchemeCallableRef(value) !== undefined) return null;
  if (value === null || typeof value !== "object") return value;
  if (seen.has(value)) return seen.get(value);
  if (Array.isArray(value)) {
    const out: unknown[] = [];
    seen.set(value, out);
    for (const el of value) out.push(stripSchemeCallablesDeep(el, seen));
    return out;
  }
  if (isPlainObject(value)) {
    const out: Record<string, unknown> =
      Object.getPrototypeOf(value) === null ? (Object.create(null) as Record<string, unknown>) : {};
    seen.set(value, out);
    for (const [k, v] of Object.entries(value)) out[k] = stripSchemeCallablesDeep(v, seen);
    return out;
  }
  return value;
}

function schemaMayExpectCallable(schema: unknown, seen = new WeakSet<object>()): boolean {
  if (!schema || typeof schema !== "object") return false;
  if (seen.has(schema)) return false;
  seen.add(schema);
  const name = schemeZod.lookupName(schema);
  if (name === "procedure" || name === "lambda" || name === "schemeValue") return true;
  const def = schemeZod.defOf(schema);
  if (!def) return false;
  if (def.innerType !== undefined && schemaMayExpectCallable(def.innerType, seen)) return true;
  if (def.out !== undefined && schemaMayExpectCallable(def.out, seen)) return true;
  if (def.options !== undefined && def.options.some((opt) => schemaMayExpectCallable(opt, seen))) return true;
  return false;
}

function collectSchemaArrayKinds(
  schema: unknown,
  state: { hasList: boolean; hasVector: boolean },
  seen: WeakSet<object>,
): void {
  if (!schema || typeof schema !== "object" || seen.has(schema)) return;
  seen.add(schema);
  const name = schemeZod.lookupName(schema);
  if (name === "list") {
    state.hasList = true;
    return;
  }
  if (name === "vector") {
    state.hasVector = true;
    return;
  }
  const def = schemeZod.defOf(schema);
  if (!def) return;
  if (def.type === "array" || def.type === "tuple") {
    state.hasVector = true;
    return;
  }
  if (def.type === "lazy" && typeof def.getter === "function") {
    collectSchemaArrayKinds(def.getter(), state, seen);
  }
  if (def.innerType !== undefined) collectSchemaArrayKinds(def.innerType, state, seen);
  if (def.out !== undefined) collectSchemaArrayKinds(def.out, state, seen);
  if (def.options !== undefined) {
    for (const opt of def.options) collectSchemaArrayKinds(opt, state, seen);
  }
}

function schemaAcceptsListOnly(schema: unknown, seen = new WeakSet<object>()): boolean {
  const state = { hasList: false, hasVector: false };
  collectSchemaArrayKinds(schema, state, seen);
  return state.hasList && !state.hasVector;
}

function wrapSchemeCallableForSlab(
  callable: ACallable,
  runCtx: RunContext,
  callCtx?: CallCtx,
): (...callArgs: unknown[]) => Promise<unknown> {
  return async (...callArgs: unknown[]) => {
    const effectiveCallCtx = callCtx ?? makeCallCtx(runCtx, undefined);
    const schemeCallArgs = callArgs.map((x) => jsToScheme(effectiveCallCtx.runCtx, x) as SchemeValue);
    const out = await callable["arrival/tagless-final/apply"](schemeCallArgs, effectiveCallCtx);
    if (out instanceof AOpaqueHandle) return out.instance;
    if (out instanceof AJSObject) return out.source;
    if (is_callable_value(out)) return wrapSchemeCallableForSlab(out, effectiveCallCtx.runCtx, effectiveCallCtx);
    if (out instanceof AValue) return out["arrival/toJS"]();
    return out;
  };
}

function findArrayElementSchema(
  schema: unknown,
  index: number,
  seen = new WeakSet<object>(),
): unknown {
  if (!schema || typeof schema !== "object" || seen.has(schema)) return undefined;
  seen.add(schema);
  const name = schemeZod.lookupName(schema);
  if (name === "list" || name === "cons") {
    const col = schemeZod.lookupCollectionElement(schema);
    if (col !== undefined) {
      return Array.isArray(col) ? col[index] : col;
    }
  }
  const def = schemeZod.defOf(schema);
  if (!def) return undefined;
  if (def.element !== undefined) return def.element;
  if (def.items !== undefined) {
    return index < def.items.length ? def.items[index] : def.rest;
  }
  if (def.innerType !== undefined) {
    const hit = findArrayElementSchema(def.innerType, index, seen);
    if (hit !== undefined) return hit;
  }
  if (def.out !== undefined) {
    const hit = findArrayElementSchema(def.out, index, seen);
    if (hit !== undefined) return hit;
  }
  if (def.options !== undefined) {
    for (const opt of def.options) {
      const hit = findArrayElementSchema(opt, index, seen);
      if (hit !== undefined) return hit;
    }
  }
  return undefined;
}

function findObjectFieldSchema(
  schema: unknown,
  key: string,
  seen = new WeakSet<object>(),
): unknown {
  if (!schema || typeof schema !== "object" || seen.has(schema)) return undefined;
  seen.add(schema);
  const def = schemeZod.defOf(schema);
  if (!def) return undefined;
  if (def.shape !== undefined && key in def.shape) return def.shape[key];
  if (def.valueType !== undefined) return def.valueType;
  if (def.innerType !== undefined) {
    const hit = findObjectFieldSchema(def.innerType, key, seen);
    if (hit !== undefined) return hit;
  }
  if (def.out !== undefined) {
    const hit = findObjectFieldSchema(def.out, key, seen);
    if (hit !== undefined) return hit;
  }
  if (def.options !== undefined) {
    for (const opt of def.options) {
      const hit = findObjectFieldSchema(opt, key, seen);
      if (hit !== undefined) return hit;
    }
  }
  return undefined;
}

function boxWireValue(
  runCtx: RunContext,
  value: unknown,
  schema: unknown,
  seen = new WeakSet<object>(),
  strictMembrane = false,
  slab?: HostSlab,
): unknown {
  if (value instanceof AValue || value instanceof R7RSError) return value;
  if (typeof value === "function") {
    const ref = getSchemeCallableRef(value);
    if (ref !== undefined && (schema === undefined || schemaMayExpectCallable(schema))) {
      const wrapped = new ANativeProcedure({
        name: value.name || "scheme-lambda",
        arity: {
          min: ref.minArity ?? 0,
          max: ref.maxArity === undefined ? null : ref.maxArity,
        },
        contract: undefined,
        impl: async (schemeArgs, callCtx) => {
          const jsArgs = schemeArgs.map((a) => {
            if (a instanceof AOpaqueHandle) return a.instance;
            if (a instanceof AJSObject) return a.source;
            if (is_callable_value(a)) return wrapSchemeCallableForSlab(a, callCtx.runCtx, callCtx);
            if (a instanceof AValue) return a["arrival/toJS"]();
            return a;
          });
          const res = await (value as (...a: unknown[]) => unknown)(...jsArgs);
          return jsToScheme(callCtx.runCtx, res) as SchemeValue;
        },
      });
      (wrapped as unknown as Record<symbol, SchemeCallableRefMeta>)[SCHEME_CALLABLE_REF] = ref;
      return wrapped;
    }
    return value;
  }
  if (value === null) return nil;
  if (value === undefined) {
    return schemaAcceptsUndefined(schema) ? undefined : theVoid;
  }
  if (typeof value === "boolean") return new ABool(value);
  if (typeof value === "number") return Number.isSafeInteger(value) ? new AExact(value) : new AInexact(value);

  const schemaName = schemeZod.lookupName(schema);
  const def = schemeZod.defOf(schema);

  if (typeof value === "string") {
    if (schemaName === "char" && value.length === 1) return new ACharacter(value);
    if (schemaName === "symbol" || schemaName === "foldName") return new ASymbol(value);
    if (def?.type === "union" && def.options) {
      for (const opt of def.options) {
        const optName = schemeZod.lookupName(opt);
        if (optName === "symbol" || optName === "foldName") return new ASymbol(value);
        if (optName === "char" && value.length === 1) return new ACharacter(value);
      }
    }
    return new AString(value);
  }
  if (value instanceof Uint8Array) return new ABytevector(value);
  if (typeof value === "object") {
    if (seen.has(value)) return value;
    if (schemaName === "instance") {
      return AOpaqueHandle.for(runCtx, value);
    }
    if (schemaName === "box") {
      return new AJSObject(value);
    }
    if (schemaName === "dynamic" && Array.isArray(value) && !slab?.byRef.has(value)) {
      seen.add(value);
      const items = value.map((el) => boxWireValue(runCtx, el, schema, seen, strictMembrane, slab) as SchemeValue);
      return APair.fromArray(runCtx, items, false);
    }
    if (schemaName === "dynamic") {
      if (!strictMembrane) {
        return AOpaqueHandle.for(runCtx, value);
      }
      if (isPlainObject(value) && slab?.byRef.has(value)) {
        return new AJSObject(value);
      }
      if (!Array.isArray(value) && !isPlainObject(value)) {
        return AOpaqueHandle.for(runCtx, value);
      }
    }
    if (schemaName === "error" && value instanceof Error) {
      return new R7RSError(value.message);
    }
    if (def?.innerType !== undefined) {
      return boxWireValue(runCtx, value, def.innerType, seen, strictMembrane);
    }
    if (def?.type === "union" && def.options) {
      const proto = Object.getPrototypeOf(value) as object | null;
      const isPlain = proto === Object.prototype || proto === null;
      if (!isPlain && !Array.isArray(value)) {
        if (def.options.some((opt) => schemeZod.lookupName(opt) === "box")) {
          return new AJSObject(value);
        }
        if (
          def.options.some((opt) => {
            const n = schemeZod.lookupName(opt);
            return n === "dynamic" || n === "instance";
          })
        ) {
          return AOpaqueHandle.for(runCtx, value);
        }
      }
    }
    if (Array.isArray(value)) {
      if (value.length === 0) {
        if (schemaName === "nil" || schemaName === "list") return nil;
        if (def?.type === "union" && def.options) {
          if (def.options.some((opt) => schemeZod.lookupName(opt) === "nil")) return nil;
        }
      }
      seen.add(value);
      if (
        schemaName === "bytevector" &&
        value.every((x) => typeof x === "number" && Number.isInteger(x) && x >= 0 && x <= 255)
      ) {
        return new ABytevector(Uint8Array.from(value as number[]));
      }
      if (schemaName === "list" || schemaAcceptsListOnly(schema)) {
        const items = value.map((el, i) => {
          const sub = findArrayElementSchema(schema, i);
          return boxWireValue(runCtx, el, sub, seen, strictMembrane) as SchemeValue;
        });
        return APair.fromArray(runCtx, items, false);
      }
      if (schemaName === "cons") {
        const carS = findArrayElementSchema(schema, 0);
        const cdrS = findArrayElementSchema(schema, 1);
        const car = boxWireValue(runCtx, value[0], carS, seen, strictMembrane) as SchemeValue;
        const cdr =
          value.length === 2 ? (boxWireValue(runCtx, value[1], cdrS, seen, strictMembrane) as SchemeValue) : nil;
        return new APair(car, cdr);
      }
      const items = value.map((el, i) => {
        const elemSchema = findArrayElementSchema(schema, i);
        return boxWireValue(runCtx, el, elemSchema, seen, strictMembrane) as SchemeValue;
      });
      return new AVector(items);
    }
    if (isPlainObject(value)) {
      seen.add(value);
      if (schemaName === "box") {
        return new AJSObject(value);
      }
      const entries: [DictKey, SchemeValue][] = [];
      for (const [k, v] of Object.entries(value)) {
        const sub = findObjectFieldSchema(schema, k);
        entries.push([new ASymbol(k), boxWireValue(runCtx, v, sub, seen, strictMembrane) as SchemeValue]);
      }
      return new ADict(entries);
    }
    return AOpaqueHandle.for(runCtx, value);
  }
  return value;
}

function safeArgsHash(op: string, decodedArgs: readonly unknown[]): string | undefined {
  try {
    return runCacheKey(op, decodedArgs);
  } catch {
    return undefined;
  }
}

function isOpaqueSnapshotScalar(value: object): boolean {
  return (
    value instanceof Uint8Array ||
    value instanceof ArrayBuffer ||
    ArrayBuffer.isView(value) ||
    value instanceof Error ||
    value instanceof Date ||
    value instanceof RegExp
  );
}

function snapshotRawOf(value: unknown): unknown {
  if (value instanceof AValue) {
    try {
      return value["arrival/toJS"]();
    } catch {
      return value;
    }
  }
  if (value instanceof R7RSError) {
    return value;
  }
  if (Array.isArray(value)) {
    return value.map((el) => snapshotRawOf(el));
  }
  return value;
}

function hasSnapshotPromise(value: unknown, seen = new WeakSet<object>()): boolean {
  if (is_promise(value)) return true;
  if (value === null || typeof value !== "object" || isOpaqueSnapshotScalar(value)) return false;
  if (seen.has(value)) return false;
  seen.add(value);
  if (Array.isArray(value)) {
    return value.some((el) => hasSnapshotPromise(el, seen));
  }
  if (isPlainObject(value)) {
    const rec = value as Record<string, unknown>;
    return Object.keys(rec).some((k) => hasSnapshotPromise(rec[k], seen));
  }
  return false;
}

async function awaitResolveSnapshotPromises(value: unknown, seen = new Map<object, unknown>()): Promise<unknown> {
  if (is_promise(value)) {
    return awaitResolveSnapshotPromises(snapshotRawOf(await value), seen);
  }
  if (value === null || typeof value !== "object" || isOpaqueSnapshotScalar(value)) return value;
  if (value instanceof AValue || value instanceof R7RSError) {
    return awaitResolveSnapshotPromises(snapshotRawOf(value), seen);
  }
  if (seen.has(value)) return seen.get(value);
  if (Array.isArray(value)) {
    const out: unknown[] = [];
    seen.set(value, out);
    const resolved = await Promise.all(value.map((el) => awaitResolveSnapshotPromises(el, seen)));
    out.push(...resolved);
    return out;
  }
  if (isPlainObject(value)) {
    const rec = value as Record<string, unknown>;
    const out: Record<string, unknown> = {};
    seen.set(value, out);
    await Promise.all(
      Object.keys(rec).map(async (key) => {
        out[key] = await awaitResolveSnapshotPromises(rec[key], seen);
      }),
    );
    return out;
  }
  return value;
}

async function invokeRosettaThroughMembrane(
  name: string,
  membrane: RosettaMembrane,
  cacheClass: CacheClass | undefined,
  rawArgs: readonly unknown[],
  runCtx: RunContext,
  configuration: Record<string, unknown>,
  resources: unknown,
  strictMembrane: boolean,
  stampOut?: HostFnStampBox,
  suppressEmission = false,
  slab?: HostSlab,
): Promise<unknown> {
  const scope = membrane.carriesCallable
    ? openRegionScope({ runCtx, dynSite: undefined, outOfTime: membrane.outOfTime })
    : undefined;
  const emission = runCtx.emission;
  const emitActive = !suppressEmission && emission !== undefined && !runCtx.silent && !membrane.forwards;
  const tap = runCtx.observation.tap;
  const trace = tap instanceof EvalTrace ? tap : undefined;
  let traceInv: Invocation | undefined;
  const site = stampOut?.site;
  const rootSite = stampOut?.rootSite ?? runCtx.observation.rootSite;
  const branchTrack = stampOut?.branchTrack;
  const hasBranchTrack = branchTrack !== undefined && branchTrack.length > 0;
  let argsHash: string | undefined;
  let startedId: ReturnType<typeof mintId> | undefined;
  let wasCached = false;
  let result: unknown;
  try {
    let boxedForLog: readonly unknown[] = rawArgs;
    const argAttested = stampOut?.argAttested;
    const decode = (): readonly unknown[] => {
      if (membrane.kwargsShape) {
        const kwargsShape = membrane.kwargsShape;
        const boxedArgs = rawArgs.map((arg, i) => {
          if (i % 2 === 0) return arg;
          const key = String(rawArgs[i - 1]).replace(/^:/, "");
          const boxed = boxWireValue(runCtx, arg, kwargsShape[key], undefined, strictMembrane, slab);
          return applyBoxedAttestation(boxed as SchemeValue, argAttested?.[i] === true);
        });
        boxedForLog = boxedArgs;
        const decoded = decodeKwargsStrict(name, kwargsShape, collectKwargsObject(boxedArgs));
        const dropped = drainDroppedKwargNotes(decoded);
        if (dropped !== undefined) {
          const sink = runCtx.notes;
          for (const line of dropped) sink?.push(`${name}: ${line}`);
        }
        return [decoded];
      }
      const boxedArgs = rawArgs.map((arg, i) =>
        applyBoxedAttestation(
          boxWireValue(runCtx, arg, slotSchemaAt(membrane.inSchema, i), undefined, strictMembrane, slab) as SchemeValue,
          argAttested?.[i] === true,
        ),
      );
      boxedForLog = boxedArgs;
      try {
        return schemeZod.decode(membrane.inSchema, boxedArgs) as readonly unknown[];
      } catch (error) {
        if (error instanceof ZodError) {
          throw new Error(formatPositionalRejection(name, error, boxedArgs, membrane.inSchema));
        }
        throw error;
      }
    };
    let decodedArgs: readonly unknown[] = scope ? withRegionScope(scope, decode) : decode();

    if (membrane.unwrapOpaqueHandles) {
      decodedArgs = membrane.unwrapOpaqueHandles(decodedArgs);
    }
    if (membrane.checkDynamicSlots) {
      const checkArgs =
        !strictMembrane && containsSchemeCallableDeep(decodedArgs)
          ? (stripSchemeCallablesDeep(decodedArgs) as readonly unknown[])
          : decodedArgs;
      membrane.checkDynamicSlots(checkArgs);
    }

    let producedQueries: readonly ResourcePath[] = [];
    let producedEffects: readonly ResourcePath[] = [];
    const branchWindow = getBranchWindow(runCtx, branchTrack);

    if (!suppressEmission && runCtx.playback !== undefined && !membrane.forwards) {
      const pb = runCtx.playback;
      const track: readonly number[] = hasBranchTrack ? branchTrack : [];
      argsHash = safeArgsHash(name, decodedArgs);
      const lookedUp = pb.consume({
        op: name,
        track,
        ...(site === undefined ? {} : { site }),
        argsHash,
      });
      if (lookedUp.hit) {
        const step = advanceLogicalStep(runCtx, branchWindow);
        const replayCoord: OrdinalPath = hasBranchTrack
          ? [...(runCtx.emission?.coordinate.ordinalPath ?? [0]), ...branchTrack, step]
          : appendOrdinal(runCtx.emission?.coordinate.ordinalPath ?? [0], step);
        if (membrane.queries !== undefined || membrane.effects !== undefined) {
          const produced = applyResourcePathCqs({
            verbName: name,
            decodedArgs,
            queries: membrane.queries,
            effects: membrane.effects,
            log: runCtx.resourcePaths,
            strictCQSstrings: runCtx.strictCQSstrings,
            coordinate: replayCoord,
          });
          producedEffects = produced.effects;
        }
        if (lookedUp.payload.raised === true) {
          throw markCrossingRaise(new Error(String(lookedUp.payload.value)));
        }
        bumpRunStampCounter(runCtx, lookedUp.payload.stampIds);
        if (stampOut !== undefined && lookedUp.payload.stampIds.length > 0) {
          stampOut.stampId = lookedUp.payload.stampIds[0];
        }
        if (membrane.sink && runCtx.effects !== undefined && runCtx.cache?.mode !== "replay") {
          runCtx.effects.enqueue({
            verbName: name,
            decodedArgs,
            ...(runCtx.reads === undefined ? {} : { enqueuedAtReadClock: runCtx.reads.tracker.log.length }),
            rawArgs: boxedForLog,
            ...(producedEffects.length > 0 ? { resourcePaths: producedEffects } : {}),
            coordinate: replayCoord,
          });
        }
        if (membrane.sink || membrane.voidOut) {
          return membrane.voidOut ? undefined : theVoid;
        }
        if (stampOut !== undefined) {
          stampOut.internObjects = false;
        }
        return lookedUp.payload.value === undefined ? theVoid : lookedUp.payload.value;
      }
    }

    let crossingCoord: OrdinalPath | undefined;
    if (emitActive) {
      argsHash ??= safeArgsHash(name, decodedArgs);
      startedId = mintId(emission, branchWindow, runCtx);
      crossingCoord = startedId.ordinalPath;
    } else if (
      runCtx.resourcePaths !== undefined ||
      runCtx.effects !== undefined ||
      runCtx.reads !== undefined
    ) {
      crossingCoord = claimCrossingCoordinate(runCtx, branchWindow);
    }

    if (membrane.queries !== undefined || membrane.effects !== undefined) {
      const produced = applyResourcePathCqs({
        verbName: name,
        decodedArgs,
        queries: membrane.queries,
        effects: membrane.effects,
        log: runCtx.resourcePaths,
        strictCQSstrings: runCtx.strictCQSstrings,
        coordinate: crossingCoord,
      });
      producedQueries = produced.queries;
      producedEffects = produced.effects;
    }

    if (emitActive && startedId !== undefined) {
      emission.onCrossing?.({
        phase: "start",
        id: startedId,
        op: name,
        ...(site === undefined ? {} : { site }),
        ...(rootSite === undefined ? {} : { rootSite }),
        args: decodedArgs,
      });
    }

    traceInv = trace?.enterCrossing(name, site, stampOut?.parentTraceInv);
    if (traceInv !== undefined && trace !== undefined && !membrane.forwards) {
      trace.markProvenancePoint(traceInv);
    }

    const callCtx = makeHostCallCtx(runCtx, configuration, resources, traceInv, branchWindow);
    const runCache = runCtx.cache;
    const burstLog = runCtx.effects;
    const runReads = runCtx.reads;
    const fire = async (): Promise<unknown> => {
      try {
        return await applyMembraneClosure(runCtx, () =>
          scope
            ? withRegionScopeCall(scope, () => membrane.hostImpl.call(callCtx as never, ...decodedArgs))
            : membrane.hostImpl.call(callCtx as never, ...decodedArgs),
        );
      } catch (error) {
        throw markCrossingRaise(error);
      }
    };
    const needsPathStorage =
      (producedEffects.length > 0 && burstLog !== undefined) || (producedQueries.length > 0 && runCache !== undefined);
    try {
      result =
        runCache === undefined && burstLog === undefined && !needsPathStorage
          ? await fire()
          : await penetrateThroughCache(
              runCache,
              {
                symbolName: name,
                cacheClass,
                sink: membrane.sink,
                rawArgs: boxedForLog,
                pathQueries: producedQueries,
                pathEffects: producedEffects,
                ...(crossingCoord === undefined ? {} : { coordinate: crossingCoord }),
                onServed: () => {
                  wasCached = true;
                },
              },
              decodedArgs,
              fire,
              burstLog,
              runReads?.tracker,
            );
    } catch (error) {
      if (emitActive && startedId !== undefined) {
        if (isCrossingRaise(error)) {
          emitCrossingMint({
            runCtx,
            id: startedId,
            op: name,
            ...(site === undefined ? {} : { site }),
            ...(rootSite === undefined ? {} : { rootSite }),
            argsHash,
            value: raiseMessage(error),
            stampIds: [],
            raised: true,
          });
          bindCrossingRaiseRecord(error, startedId);
        }
        emission.onCrossing?.({
          phase: "reject",
          id: startedId,
          op: name,
          ...(site === undefined ? {} : { site }),
          ...(rootSite === undefined ? {} : { rootSite }),
          error,
        });
      }
      if (traceInv !== undefined && trace !== undefined) {
        trace.failCrossing(traceInv, error);
        traceInv = undefined;
      }
      throw error;
    }
  } finally {
    if (scope) closeRegionScope(scope);
  }
  let stampId: number | undefined;
  let outValue: unknown;
  try {
    assertNoWorldFlip(name, result);

    if (stampOut !== undefined && !membrane.forwards && membrane.outputPlan.origin !== "all-pipe") {
      stampOut.attested = true;
    }
    if (!membrane.forwards && (emitActive || runCtx.eagerStamps)) {
      stampId = claimRunStampId(runCtx);
      if (stampOut !== undefined && membrane.outputPlan.origin !== "all-pipe") {
        stampOut.stampId = stampId;
      }
    } else if (traceInv !== undefined && (!membrane.forwards || traceInv.isProvenancePoint)) {
      stampId = traceInv.id;
      if (stampOut !== undefined && membrane.outputPlan.origin !== "all-pipe") {
        stampOut.stampId = stampId;
      }
    }

    const assertHasLens = (val: unknown): void => {
      if (
        val !== null &&
        typeof val === "object" &&
        !Array.isArray(val) &&
        !isPlainObject(val) &&
        !isMarkedInteropPrivate(val) &&
        !hasInheritedInteropStamp(val) &&
        !(val instanceof Error) &&
        !(val instanceof Uint8Array)
      ) {
        throw new NoLensError("unbranded-class", val.constructor?.name ?? "<anonymous object>");
      }
    };
    if (membrane.voidOut) {
      outValue = undefined;
    } else if (membrane.singleOut) {
      if (membrane.escapeSlots[0]) {
        if (strictMembrane) assertHasLens(result);
        outValue = result;
      } else {
        outValue = (schemeZod.withMarshalCtx(runCtx, () => schemeZod.encode(membrane.outSchema, [result])) as unknown[])[0];
      }
    } else {
      invariant(Array.isArray(result), `${name}: multi-value rosetta impl must return an array`);
      const resultVector: readonly unknown[] = result;
      const outputSlots = membrane.outputSlots;
      outValue = schemeZod.withMarshalCtx(runCtx, () =>
        membrane.escapeSlots.some(Boolean) && outputSlots
          ? resultVector.map((v, i) => {
              const slot = outputSlots[i];
              return membrane.escapeSlots[i] || slot === undefined
                ? v
                : (schemeZod.encode(normalizeVector([slot]), [v]) as unknown[])[0];
            })
          : (schemeZod.encode(membrane.outSchema, resultVector) as unknown[]),
      );
    }

    if (emitActive && startedId !== undefined) {
      let peeledValue: unknown;
      const rawSnapshot = snapshotRawOf(outValue);
      if (hasSnapshotPromise(rawSnapshot)) {
        try {
          peeledValue = peelSnapshotValue(await awaitResolveSnapshotPromises(rawSnapshot));
        } catch (error) {
          emission.onCrossing?.({
            phase: "reject",
            id: startedId,
            op: name,
            ...(site === undefined ? {} : { site }),
            ...(rootSite === undefined ? {} : { rootSite }),
            error,
          });
          throw error;
        }
      } else {
        peeledValue = peelSnapshotValue(outValue);
      }
      const stampIds = stampId === undefined ? [] : [stampId];
      emitCrossingMint({
        runCtx,
        id: startedId,
        op: name,
        ...(site === undefined ? {} : { site }),
        ...(rootSite === undefined ? {} : { rootSite }),
        argsHash,
        value: peeledValue,
        stampIds,
      });
      emission.onCrossing?.({
        phase: "resolve",
        id: startedId,
        op: name,
        ...(site === undefined ? {} : { site }),
        ...(rootSite === undefined ? {} : { rootSite }),
        value: peeledValue,
        stampIds,
        ...(wasCached ? { cached: true } : {}),
      });
    }
    if (traceInv !== undefined && trace !== undefined) {
      if (wasCached) traceInv.cached = true;
      const traceVal = outValue instanceof AValue ? outValue : (jsToScheme(runCtx, outValue) as SchemeValue);
      trace.exitCrossing(traceInv, traceVal);
      traceInv = undefined;
    }
  } catch (error) {
    if (traceInv !== undefined && trace !== undefined) {
      trace.failCrossing(traceInv, error);
      traceInv = undefined;
    }
    throw error;
  }
  return outValue;
}

function isRustNativeOverridableName(name: string): boolean {
  return name === "arrival/overridable" || name === "arrival/schema";
}

function findOverridableParams(
  capabilities: readonly EnvCapability[],
  configs: RustExecSessionOptions["capabilityConfigs"],
  flatConfig: RustExecSessionOptions["config"],
  explicitParams: RustExecSessionOptions["overridableParams"],
): Record<string, unknown> | null {
  if (explicitParams !== undefined && explicitParams !== null) {
    return explicitParams;
  }
  const seen = new Set<EnvCapability>();
  const find = (cap: EnvCapability): EnvCapability | undefined => {
    if (seen.has(cap)) return undefined;
    seen.add(cap);
    if (cap.name === "arrival/overridable") return cap;
    if (cap.spec.deps) {
      for (const dep of cap.spec.deps) {
        const hit = find(dep);
        if (hit) return hit;
      }
    }
    return undefined;
  };
  for (const cap of capabilities) {
    const found = find(cap);
    if (found) {
      const cfg = resolveCapConfig(found, configs, flatConfig);
      const params = cfg.params;
      if (typeof params === "object" && params !== null && !Array.isArray(params)) {
        return params as Record<string, unknown>;
      }
      return {};
    }
  }
  return null;
}

interface RuntimePreludeEntry {
  readonly capName: string;
  readonly text: string;
  readonly commitDefines: boolean;
}

function stripLeadingSchemeComments(src: string): string {
  let i = 0;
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
  return src.slice(i);
}

/** True when a `symbol.defineSyntax` entry is a pure `syntax-rules` transformer (including `preludeOnly`). */
export function isPureSyntaxRulesDefineSyntax(def: DefineSyntaxSymbolDef): boolean {
  if (def.kind !== "define-syntax") return false;
  if (def.hygienic !== undefined && def.hygienic.length > 0) return false;
  if (typeof def.body !== "string") return false;
  const trimmed = stripLeadingSchemeComments(def.body);
  return /^\(\s*syntax-rules(?=[\s()[\]{};"']|$)/.test(trimmed);
}

function compileCapabilities(
  capabilities: readonly EnvCapability[],
  remoteCapabilities: readonly RemoteCapabilitySpec[],
  configs: RustExecSessionOptions["capabilityConfigs"],
  flatConfig: RustExecSessionOptions["config"],
  invokeRemoteHostFn: RustExecSessionOptions["invokeRemoteHostFn"],
  useNativeOverridable: boolean,
  getRunCtx: () => RunContext,
  getCapResources: (cap: EnvCapability, cfg: Record<string, unknown>) => unknown,
  strictMembrane: boolean,
  isInPrelude: () => boolean,
  slab?: HostSlab,
): {
  hostCapsWire: HostCapabilitySpecWire[];
  hostFns: Map<number, CompiledHostFn>;
  runtimePreludes: RuntimePreludeEntry[];
  preludeOnlyHostFns: Record<string, number>;
  configsByCapability: Map<object, unknown>;
} {
  const hostCapsWire: HostCapabilitySpecWire[] = [];
  const hostFns = new Map<number, CompiledHostFn>();
  const preludeSeedDefines: RuntimePreludeEntry[] = [];
  const runtimePreludes: RuntimePreludeEntry[] = [];
  const preludeOnlyHostFnsMap = new Map<string, number>();
  const configsByCapability = new Map<object, unknown>();
  let nextHostFnId = 1;

  const { order, byName } = linearizeDag(capabilities, {
    onRevisit: (existing, candidate) => {
      if (existing !== candidate) throw new VocabularyCapabilityConflictError(candidate.name);
    },
    onCycle: (path) => {
      throw new AssembleCycleError(path);
    },
    onInconsistent: (owner, conflicting) => {
      throw new AssembleLinearizationError(owner, conflicting);
    },
  });

  // Deps-first (reverse C3 order), identity-deduped: matches `buildVocabulary`.
  for (const capName of [...order].toReversed()) {
    const cap = byName.get(capName)!;
    // Base R7RS/SRFI/polyglot capabilities (and native arrival/overridable + arrival/schema
    // when overridableParams is active) are implemented natively inside Rust.
    if (isBaseRosterCapabilityName(cap.name) || (useNativeOverridable && isRustNativeOverridableName(cap.name))) {
      continue;
    }

    const preludes: string[] = [];
    const macroPreludes: string[] = [];
    const fnSpecs: HostFnSpecWire[] = [];
    const doors: DoorSpecWire[] = [];
    const keywords: string[] = [];
    const cfg = resolveCapConfig(cap, configs, flatConfig);
    configsByCapability.set(cap, cfg);

    if (cap.spec.prelude !== undefined && cap.spec.prelude.length > 0 && !isBaseRosterCapabilityName(cap.name)) {
      runtimePreludes.push({ capName: cap.name, text: cap.spec.prelude, commitDefines: true });
    }

    const symbols = cap.spec.symbols;
    if (symbols) {
      for (const [key, rawDef] of Object.entries(symbols)) {
        let def = rawDef;
        if (isAliasDef(rawDef)) {
          const targetDef = symbols[rawDef.target];
          if (targetDef === undefined) {
            throw new AliasTargetError(cap.name, key, rawDef.target, "missing-target");
          }
          if (isAliasDef(targetDef)) {
            throw new AliasTargetError(cap.name, key, rawDef.target, "chained-alias");
          }
          def = targetDef;
        }
        if (def instanceof AKernelKeyword) {
          keywords.push(def.name);
          continue;
        }
        if (def instanceof DoorProcedure) {
          if (def.door.preludeOnly) continue;
          const needs = def.door.cause?.needs?.[0]?.key;
          doors.push({
            name: key,
            category: needs ? "missing-configuration" : "not-implemented",
            reason: def.door.reason,
            owner: def.door.cause?.owner ?? cap.name,
            ...(needs === undefined ? {} : { needsConfig: needs }),
          });
          continue;
        }
        if (typeof def === "object" && def !== null && "kind" in def) {
          const kind = (def as { readonly kind: unknown }).kind;
          if (kind === "define") {
            const defineDef = def as DefineSymbolDef;
            const missing = missingRequiresConfig(defineDef.requiresConfig, cfg);
            if (missing !== undefined) {
              if (!defineDef.preludeOnly) {
                doors.push(missingConfigDoor(cap.name, key, missing, defineDef.doc));
              }
              continue;
            }
            if (defineDef.preludeOnly) {
              preludeSeedDefines.push({
                capName: cap.name,
                text: `(define ${key} ${defineDef.body})`,
                commitDefines: false,
              });
              continue;
            }
            preludes.push(`(define ${key} ${defineDef.body})`);
            continue;
          }
          if (kind === "define-syntax") {
            const syntaxDef = def as DefineSyntaxSymbolDef;
            if (isPureSyntaxRulesDefineSyntax(syntaxDef)) {
              if (syntaxDef.preludeOnly) {
                preludeSeedDefines.push({
                  capName: cap.name,
                  text: `(define-syntax ${key} ${syntaxDef.body})`,
                  commitDefines: false,
                });
              } else {
                macroPreludes.push(`(define-syntax ${key} ${syntaxDef.body})`);
              }
            }
            continue;
          }
          if (kind === "macro") {
            continue;
          }
        }
        if (def instanceof ARosettaProcedure) {
          const contract = def.contract as RosettaSymbolDef | undefined;
          const isPreludeOnly = Boolean(contract?.preludeOnly);
          const missing = missingRequiresConfig(contract?.requiresConfig, cfg);
          if (missing !== undefined) {
            if (!isPreludeOnly) {
              doors.push(missingConfigDoor(cap.name, key, missing, contract?.doc));
            }
            continue;
          }
          const hostFnId = nextHostFnId++;
          const membrane = def.membrane;
          fnSpecs.push({
            hostFnId,
            name: key,
            minArity: def.arity.min,
            ...(def.arity.max === null ? {} : { maxArity: def.arity.max }),
            isRosetta: true,
            outOfTime: Boolean(membrane?.outOfTime),
            ...(isPreludeOnly ? { preludeOnly: true } : {}),
          });
          if (isPreludeOnly) {
            preludeOnlyHostFnsMap.set(key, hostFnId);
          }
          hostFns.set(hostFnId, {
            hostFnId,
            capName: cap.name,
            name: key,
            isRosetta: true,
            voidOut: Boolean(membrane?.voidOut),
            invoke: async (args, stampOut) => {
              const maybeResources = getCapResources(cap, cfg);
              const resources = maybeResources instanceof Promise ? await maybeResources : maybeResources;
              const runCtx = getRunCtx();
              if (membrane) {
                return invokeRosettaThroughMembrane(
                  key,
                  membrane,
                  def.cacheClass,
                  args,
                  runCtx,
                  cfg,
                  resources,
                  strictMembrane,
                  stampOut,
                  isInPrelude(),
                  slab,
                );
              }
              const tap = runCtx.observation.tap;
              const trace = tap instanceof EvalTrace ? tap : undefined;
              const traceInv = trace?.enterCrossing(key, stampOut?.site, stampOut?.parentTraceInv);
              if (traceInv !== undefined && trace !== undefined) {
                trace.markProvenancePoint(traceInv);
              }
              try {
                const argAttested = stampOut?.argAttested;
                const callArgs = argAttested
                  ? args.map((arg, i) =>
                      argAttested[i] === true && arg instanceof AValue ? applyBoxedAttestation(arg as SchemeValue, true) : arg,
                    )
                  : args;
                const rawResult = await def["arrival/tagless-final/apply"](
                  callArgs as never,
                  makeHostCallCtx(runCtx, cfg, resources, traceInv, getBranchWindow(runCtx, stampOut?.branchTrack)) as never,
                );
                if (stampOut !== undefined && isAttested(rawResult)) {
                  stampOut.attested = true;
                }
                if (traceInv !== undefined && trace !== undefined) {
                  if (stampOut !== undefined && stampOut.stampId === undefined) {
                    stampOut.stampId = traceInv.id;
                  }
                  const traceVal = rawResult instanceof AValue ? rawResult : (jsToScheme(runCtx, rawResult) as SchemeValue);
                  trace.exitCrossing(traceInv, traceVal);
                }
                return rawResult;
              } catch (error) {
                if (traceInv !== undefined && trace !== undefined) {
                  trace.failCrossing(traceInv, error);
                }
                throw error;
              }
            },
          });
          continue;
        }
        if (def instanceof ANativeProcedure) {
          const contract = def.contract;
          const isPreludeOnly = Boolean(contract && "preludeOnly" in contract && contract.preludeOnly);
          if (contract && (contract.kind === "native" || contract.kind === "sequence")) {
            const missing = missingRequiresConfig(contract.requiresConfig, cfg);
            if (missing !== undefined) {
              if (!isPreludeOnly) {
                doors.push(missingConfigDoor(cap.name, key, missing, contract.doc));
              }
              continue;
            }
          }
          const hostFnId = nextHostFnId++;
          fnSpecs.push({
            hostFnId,
            name: key,
            minArity: def.arity.min,
            ...(def.arity.max === null ? {} : { maxArity: def.arity.max }),
            isRosetta: false,
            outOfTime: false,
            ...(isPreludeOnly ? { preludeOnly: true } : {}),
          });
          if (isPreludeOnly) {
            preludeOnlyHostFnsMap.set(key, hostFnId);
          }
          hostFns.set(hostFnId, {
            hostFnId,
            capName: cap.name,
            name: key,
            isRosetta: false,
            invoke: async (args, stampOut) => {
              const maybeResources = getCapResources(cap, cfg);
              const resources = maybeResources instanceof Promise ? await maybeResources : maybeResources;
              const runCtx = getRunCtx();
              const tap = runCtx.observation.tap;
              const trace = tap instanceof EvalTrace ? tap : undefined;
              const traceInv = trace?.enterCrossing(key, stampOut?.site, stampOut?.parentTraceInv);
              const callCtx = makeHostCallCtx(runCtx, cfg, resources, traceInv, getBranchWindow(runCtx, stampOut?.branchTrack));
              try {
                const inSchema = contract && "in" in contract ? contract.in : undefined;
                const argAttested = stampOut?.argAttested;
                const boxedArgs = args.map((arg, i) => {
                  const boxed =
                    arg instanceof AValue
                      ? (arg as SchemeValue)
                      : (boxWireValue(runCtx, arg, slotSchemaAt(inSchema, i)) as SchemeValue);
                  return applyBoxedAttestation(boxed, argAttested?.[i] === true);
                }) as SchemeValue[];
                const provActive =
                  runCtx.emission !== undefined ||
                  runCtx.playback !== undefined ||
                  runCtx.eagerStamps ||
                  runCtx.silent ||
                  trace !== undefined;
                const rawResult =
                  !provActive && contract && contract.kind === "native" && typeof contract.impl === "function"
                    ? await contract.impl.apply(callCtx as never, boxedArgs)
                    : await def["arrival/tagless-final/apply"](boxedArgs as never, callCtx as never);
                if (stampOut !== undefined && isAttested(rawResult)) {
                  stampOut.attested = true;
                }
                if (traceInv !== undefined && trace !== undefined) {
                  if (traceInv.isProvenancePoint && stampOut !== undefined && stampOut.stampId === undefined) {
                    stampOut.stampId = traceInv.id;
                  }
                  const traceVal = rawResult instanceof AValue ? rawResult : (jsToScheme(runCtx, rawResult) as SchemeValue);
                  trace.exitCrossing(traceInv, traceVal);
                }
                if (stampOut !== undefined && stampOut.stampId === undefined && rawResult instanceof AValue && rawResult.provenance.size > 0) {
                  stampOut.stampId = rawResult.provenance.values().next().value;
                }
                return rawResult;
              } catch (error) {
                if (traceInv !== undefined && trace !== undefined) {
                  trace.failCrossing(traceInv, error);
                }
                throw error;
              }
            },
          });
          continue;
        }
        // `symbol.value`: bind any Scheme/JS value via a 0-arg prelude-only host thunk so
        // primitives, AValues, dicts, vectors, and opaque/host objects all cross losslessly.
        const valHostFnId = nextHostFnId++;
        const valThunkName = `%arrival-val-thunk-${valHostFnId}`;
        fnSpecs.push({
          hostFnId: valHostFnId,
          name: valThunkName,
          minArity: 0,
          maxArity: 0,
          isRosetta: false,
          outOfTime: false,
          preludeOnly: true,
        });
        preludeOnlyHostFnsMap.set(valThunkName, valHostFnId);
        hostFns.set(valHostFnId, {
          hostFnId: valHostFnId,
          capName: cap.name,
          name: valThunkName,
          isRosetta: false,
          invoke: async () => def,
        });
        preludeSeedDefines.push({
          capName: cap.name,
          text: `(define ${key} (${valThunkName}))`,
          commitDefines: true,
        });
      }
    }

    if (
      preludes.length > 0 ||
      macroPreludes.length > 0 ||
      fnSpecs.length > 0 ||
      doors.length > 0 ||
      keywords.length > 0
    ) {
      hostCapsWire.push({
        name: cap.name,
        ...(preludes.length === 0 ? {} : { preludes }),
        ...(macroPreludes.length === 0 ? {} : { macroPreludes }),
        ...(fnSpecs.length === 0 ? {} : { hostFns: fnSpecs }),
        ...(doors.length === 0 ? {} : { doors }),
        ...(keywords.length === 0 ? {} : { keywords }),
      });
    }
  }

  for (const remote of remoteCapabilities) {
    const fnSpecs: HostFnSpecWire[] = [];
    for (const fn of remote.hostFns) {
      const hostFnId = nextHostFnId++;
      fnSpecs.push({
        hostFnId,
        name: fn.name,
        minArity: fn.minArity ?? 0,
        ...(fn.maxArity === undefined ? {} : { maxArity: fn.maxArity }),
        isRosetta: fn.isRosetta ?? true,
        outOfTime: fn.outOfTime ?? false,
      });
      hostFns.set(hostFnId, {
        hostFnId,
        capName: remote.name,
        name: fn.name,
        isRosetta: fn.isRosetta ?? true,
        isRemote: true,
        invoke: (args) => {
          if (!invokeRemoteHostFn) {
            throw new Error(`Remote capability '${remote.name}.${fn.name}' invoked without invokeRemoteHostFn handler`);
          }
          return invokeRemoteHostFn(remote.name, fn.name, args);
        },
      });
    }
    hostCapsWire.push({
      name: remote.name,
      ...(remote.preludes ? { preludes: remote.preludes } : {}),
      ...(remote.keywords ? { keywords: remote.keywords } : {}),
      ...(remote.doors ? { doors: remote.doors } : {}),
      ...(fnSpecs.length > 0 ? { hostFns: fnSpecs } : {}),
    });
  }

  const allRuntimePreludes =
    preludeSeedDefines.length > 0 ? [...preludeSeedDefines, ...runtimePreludes] : runtimePreludes;
  const preludeOnlyHostFns: Record<string, number> = Object.fromEntries(preludeOnlyHostFnsMap);

  // `hostCapsWire` was pushed in deps-first order (for `runtimePreludes` ordering);
  // reverse it back to C3 order (dependents first, deps last) so Rust `Vocabulary`
  // binds deps first and lets dependents override symbols cleanly.
  hostCapsWire.reverse();

  return { hostCapsWire, hostFns, runtimePreludes: allRuntimePreludes, preludeOnlyHostFns, configsByCapability };
}

/** Encode a JS value (or `ValueExtension` mint/facade) for `WasmEngineSession.resume_with_value`. */
export function encodeValueForWasm(
  value: unknown,
  slab: HostSlab,
  extensionsByName: ReadonlyMap<string, DefinedValueExtension<any, any, any>>,
  internObjects = true,
  schemeCallableOwner?: object,
): { value: unknown; ext: { typeName: string; payload: unknown } | null } {
  if (isMintedValueExtension(value)) {
    const { tag, baseValue, meta } = value.__arrivalExt;
    const extDef = extensionsByName.get(tag);
    if (!extDef) {
      throw new Error(`Unknown ValueExtension tag '${tag}' (not registered on this RustExecSession)`);
    }
    const encodedPayload = extDef.sigmaCodec.encode(meta);
    const encodedBase = encodePlainOrHandle(baseValue, slab, extensionsByName, false, schemeCallableOwner);
    return {
      value: encodedBase,
      ext: {
        typeName: extDef.name,
        payload: encodedPayload,
      },
    };
  }

  const facadeRec = getFacadeRecord(value);
  if (facadeRec) {
    const encodedPayload = facadeRec.ext.sigmaCodec.encode(facadeRec.meta);
    const encodedBase = encodePlainOrHandle(facadeRec.baseValue, slab, extensionsByName, false, schemeCallableOwner);
    return {
      value: encodedBase,
      ext: {
        typeName: facadeRec.ext.name,
        payload: encodedPayload,
      },
    };
  }

  if (isWireExtendedValue(value)) {
    return {
      value: encodePlainOrHandle(value.value, slab, extensionsByName, false, schemeCallableOwner),
      ext: {
        typeName: value.ext.typeName,
        payload: value.ext.payload,
      },
    };
  }

  return {
    value: encodePlainOrHandle(value, slab, extensionsByName, internObjects, schemeCallableOwner),
    ext: null,
  };
}

function encodeNumberWire(value: number): number | { readonly __float: string } {
  if (!Number.isFinite(value)) {
    return { __float: Number.isNaN(value) ? "NaN" : value > 0 ? "Infinity" : "-Infinity" };
  }
  if (Object.is(value, -0)) {
    return { __float: "-0" };
  }
  return value;
}

function encodePlainOrHandle(
  value: unknown,
  slab: HostSlab,
  extensionsByName: ReadonlyMap<string, DefinedValueExtension<any, any, any>>,
  internObjects: boolean,
  schemeCallableOwner?: object,
): unknown {
  if (value === null || value === undefined) return null;
  if (typeof value === "number") {
    return encodeNumberWire(value);
  }
  if (typeof value === "boolean" || typeof value === "string") {
    return value;
  }
  if (typeof value === "bigint") {
    return Number(value);
  }
  if (typeof value === "function") {
    const ref = getSchemeCallableRef(value);
    if (ref && schemeCallableOwner !== undefined && ref.owner === schemeCallableOwner) {
      return { __schemeCallableRef: ref.handleId };
    }
    return slab.internWire(value, "proc");
  }
  if (isHostHandleWire(value) || isSchemeCallableRefWire(value)) {
    return value;
  }
  if (isMintedValueExtension(value)) {
    const encoded = encodeValueForWasm(value, slab, extensionsByName, false, schemeCallableOwner);
    return encoded.ext ? { value: encoded.value, ext: encoded.ext } : encoded.value;
  }
  const facadeRec = getFacadeRecord(value);
  if (facadeRec) {
    const encoded = encodeValueForWasm(value, slab, extensionsByName, false, schemeCallableOwner);
    return encoded.ext ? { value: encoded.value, ext: encoded.ext } : encoded.value;
  }
  if (value instanceof AOpaqueHandle) {
    return slab.internWire(value.instance, "opaque");
  }
  if (value instanceof AJSObject) {
    return internObjectWire(slab, value.source);
  }
  if (value instanceof ANil) {
    return { __list: [] };
  }
  if (value instanceof APair) {
    const items: unknown[] = [];
    let cur: unknown = value;
    const seen = new Set<object>();
    while (cur instanceof APair) {
      if (seen.has(cur)) break;
      seen.add(cur);
      items.push(encodePlainOrHandle(cur.car, slab, extensionsByName, internObjects, schemeCallableOwner));
      cur = cur.cdr;
    }
    if (cur instanceof ANil) {
      return { __list: items };
    }
    items.push(encodePlainOrHandle(cur, slab, extensionsByName, internObjects, schemeCallableOwner));
    return items;
  }
  if (value instanceof AVector) {
    return value.__vector__.map((el) =>
      encodePlainOrHandle(el, slab, extensionsByName, internObjects, schemeCallableOwner),
    );
  }
  if (value instanceof ADict) {
    const out: Record<string, unknown> = {};
    for (const k of value.keys()) {
      Object.defineProperty(out, k, {
        value: encodePlainOrHandle(value.get(k), slab, extensionsByName, false, schemeCallableOwner),
        enumerable: true,
        writable: true,
        configurable: true,
      });
    }
    return out;
  }
  if (value instanceof ABytevector) {
    return { __bv: Array.from(value.__bytevector__) };
  }
  if (value instanceof Uint8Array && !internObjects) {
    return { __bv: Array.from(value) };
  }
  if (value instanceof AValue) {
    if (value.kind === "void") return { __void: true };
    const ref = getSchemeCallableRef(value);
    if (ref && schemeCallableOwner !== undefined && ref.owner === schemeCallableOwner) {
      return { __schemeCallableRef: ref.handleId };
    }
    if (is_callable_value(value)) {
      const runCtx =
        currentRegionScope()?.runCtx ??
        (schemeCallableOwner !== undefined ? sessionRunCtxByOwner.get(schemeCallableOwner) : undefined) ??
        CONSTANT_CTX;
      return slab.internWire(wrapSchemeCallableForSlab(value, runCtx), "proc");
    }
    const jsVal = value["arrival/toJS"]();
    if (typeof jsVal === "number") {
      return encodeNumberWire(jsVal);
    }
    if (typeof jsVal === "function") {
      return slab.internWire(jsVal, "proc");
    }
    return jsVal;
  }
  if (Array.isArray(value)) {
    return value.map((item) =>
      encodePlainOrHandle(item, slab, extensionsByName, internObjects, schemeCallableOwner),
    );
  }
  if (typeof value === "object") {
    if (isMarkedInteropPrivate(value)) {
      return slab.internWire(value, "opaque");
    }
    if (internObjects) {
      return internObjectWire(slab, value);
    }
    if (isPlainObject(value)) {
      const out: Record<string, unknown> = {};
      for (const [k, v] of Object.entries(value)) {
        Object.defineProperty(out, k, {
          value: encodePlainOrHandle(v, slab, extensionsByName, false, schemeCallableOwner),
          enumerable: true,
          writable: true,
          configurable: true,
        });
      }
      return out;
    }
    return slab.internWire(value, "opaque");
  }
  return null;
}

function unwrapKeywordWireDeep(wire: unknown): unknown {
  if (wire === null || typeof wire !== "object") return wire;
  if (Array.isArray(wire)) return wire.map(unwrapKeywordWireDeep);
  const obj = wire as Record<string, unknown>;
  if ("__kw" in obj && typeof obj.__kw === "string" && Object.keys(obj).length === 1) {
    return `:${obj.__kw}`;
  }
  if ("__improperPair" in obj && Object.keys(obj).length === 1 && typeof obj.__improperPair === "object" && obj.__improperPair !== null) {
    const inner = obj.__improperPair as { readonly items?: unknown; readonly tail?: unknown };
    const items = Array.isArray(inner.items) ? inner.items.map(unwrapKeywordWireDeep) : [];
    return [...items, unwrapKeywordWireDeep(inner.tail)];
  }
  if (isHostHandleWire(wire) || isSchemeCallableWire(wire)) return wire;
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(obj)) out[k] = unwrapKeywordWireDeep(v);
  return out;
}

/** Decode a wire value emitted by `WasmEngineSession`, resolving local `HostHandle`s, exported Scheme callables, and optional `ValueExtension` facades. */
export function decodeValueFromWasm(
  wire: unknown,
  slab: HostSlab,
  extensionsByName: ReadonlyMap<string, DefinedValueExtension<any, any, any>>,
  materializeExtensions: boolean,
  schemeCallableInvoker?: SchemeCallableInvoker,
  preserveKeywords = false,
): unknown {
  if (wire === null || wire === undefined) return wire === null ? null : undefined;
  if (typeof wire !== "object") return wire;
  if (isSchemeCallableWire(wire)) {
    if (schemeCallableInvoker) {
      return wrapSchemeCallable(
        wire.__schemeCallable,
        schemeCallableInvoker.owner,
        schemeCallableInvoker.invoke,
      );
    }
    return wire;
  }
  if (isHostHandleWire(wire)) {
    const handle = wire.__hostHandle;
    if (handle.realmId === slab.realmId) {
      return slab.resolve(handle.handleId);
    }
    if (handle.realmId === 0 && handle.kind === "proc" && schemeCallableInvoker?.invokeHostFn) {
      const invokeHostFn = schemeCallableInvoker.invokeHostFn;
      const fn = async (...args: unknown[]): Promise<unknown> => invokeHostFn(handle.handleId, args);
      (fn as unknown as Record<symbol, SchemeCallableRefMeta>)[SCHEME_CALLABLE_REF] = {
        owner: schemeCallableInvoker.owner,
        handleId: handle.handleId,
      };
      return fn;
    }
    // Preserve foreign-realm handle so the caller realm (e.g. main thread) resolves its own === object.
    return wire;
  }
  if (isWireExtendedValue(wire)) {
    const baseVal = decodeValueFromWasm(
      wire.value,
      slab,
      extensionsByName,
      materializeExtensions,
      schemeCallableInvoker,
      preserveKeywords,
    );
    if (!materializeExtensions) {
      return baseVal;
    }
    const extDef = extensionsByName.get(wire.ext.typeName);
    if (!extDef) {
      return baseVal;
    }
    return extDef.materialize(baseVal, wire.ext.payload);
  }
  if (Array.isArray(wire)) {
    return wire.map((el) =>
      decodeValueFromWasm(
        el,
        slab,
        extensionsByName,
        materializeExtensions,
        schemeCallableInvoker,
        preserveKeywords,
      ),
    );
  }
  const obj = wire as Record<string, unknown>;
  if ("__kw" in obj && typeof obj.__kw === "string" && Object.keys(obj).length === 1) {
    return preserveKeywords ? new ASymbol(`:${obj.__kw}`) : `:${obj.__kw}`;
  }
  if (
    "__improperPair" in obj &&
    Object.keys(obj).length === 1 &&
    typeof obj.__improperPair === "object" &&
    obj.__improperPair !== null
  ) {
    const inner = obj.__improperPair as { readonly items?: unknown; readonly tail?: unknown };
    const rawItems = Array.isArray(inner.items) ? inner.items : [];
    const decodedItems = rawItems.map((el) =>
      decodeValueFromWasm(el, slab, extensionsByName, materializeExtensions, schemeCallableInvoker, preserveKeywords),
    );
    const decodedTail = decodeValueFromWasm(
      inner.tail,
      slab,
      extensionsByName,
      materializeExtensions,
      schemeCallableInvoker,
      preserveKeywords,
    );
    if (!preserveKeywords) {
      return [...decodedItems, decodedTail];
    }
    const runCtx = new RunContext({ strict: false });
    let acc: SchemeValue = jsToScheme(runCtx, decodedTail) as SchemeValue;
    for (let i = decodedItems.length - 1; i >= 0; i--) {
      acc = new APair(jsToScheme(runCtx, decodedItems[i]) as SchemeValue, acc);
    }
    return acc;
  }
  if (
    "__bv" in obj &&
    Object.keys(obj).length === 1 &&
    Array.isArray(obj.__bv) &&
    obj.__bv.every((x) => typeof x === "number" && Number.isInteger(x) && x >= 0 && x <= 255)
  ) {
    return Uint8Array.from(obj.__bv as number[]);
  }
  if ("__void" in obj && Object.keys(obj).length === 1) {
    return undefined;
  }
  if ("__float" in obj && Object.keys(obj).length === 1) {
    const tag = obj.__float;
    if (tag === "NaN") return Number.NaN;
    if (tag === "Infinity") return Number.POSITIVE_INFINITY;
    if (tag === "-Infinity") return Number.NEGATIVE_INFINITY;
  }
  if ("__opaque" in obj || "__cycle" in obj) {
    return obj;
  }
  if (
    obj.error === true &&
    typeof obj.message === "string" &&
    Array.isArray(obj.irritants) &&
    Object.keys(obj).length === 3
  ) {
    const irritants = obj.irritants.map((el) =>
      decodeValueFromWasm(
        el,
        slab,
        extensionsByName,
        materializeExtensions,
        schemeCallableInvoker,
        preserveKeywords,
      ),
    );
    return new R7RSError(obj.message, ...irritants);
  }
  if ("__protoEntries" in obj && Object.keys(obj).length === 1 && Array.isArray(obj.__protoEntries)) {
    const out: Record<string, unknown> = {};
    for (const entry of obj.__protoEntries) {
      if (!Array.isArray(entry) || entry.length !== 2) continue;
      const [k, v] = entry as [string, unknown];
      const decoded = decodeValueFromWasm(
        v,
        slab,
        extensionsByName,
        materializeExtensions,
        schemeCallableInvoker,
        preserveKeywords,
      );
      if (k === "__proto__") {
        Object.defineProperty(out, k, {
          value: decoded,
          enumerable: true,
          writable: true,
          configurable: true,
        });
      } else {
        out[k] = decoded;
      }
    }
    return out;
  }
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(obj)) {
    const decoded = decodeValueFromWasm(
      v,
      slab,
      extensionsByName,
      materializeExtensions,
      schemeCallableInvoker,
      preserveKeywords,
    );
    if (k === "__proto__") {
      Object.defineProperty(out, k, {
        value: decoded,
        enumerable: true,
        writable: true,
        configurable: true,
      });
    } else {
      out[k] = decoded;
    }
  }
  return out;
}

function isPlainJsWorldValue(value: unknown, seen = new WeakSet<object>()): boolean {
  if (value === null || value === undefined) return true;
  const t = typeof value;
  if (t === "boolean" || t === "number" || t === "string") return true;
  if (t !== "object") return false;
  if (value instanceof AValue || value instanceof R7RSError) return false;
  if (seen.has(value)) return true;
  seen.add(value);
  if (Array.isArray(value)) {
    return value.every((el) => isPlainJsWorldValue(el, seen));
  }
  if (isPlainObject(value)) {
    return Object.values(value).every((el) => isPlainJsWorldValue(el, seen));
  }
  return false;
}

function flattenErrorIrritants(value: SchemeValue): SchemeValue[] {
  const out: SchemeValue[] = [];
  let cur: unknown = value;
  const seen = new Set<object>();
  while (cur instanceof APair) {
    if (seen.has(cur)) break;
    seen.add(cur);
    out.push(cur.car);
    cur = cur.cdr;
  }
  if (cur === nil) return out;
  if (cur instanceof AVector && out.length === 0) return [...cur.__vector__];
  if (cur instanceof AJSArray && out.length === 0) return [...cur.__vector__];
  if (out.length === 0) return [value];
  out.push(cur as SchemeValue);
  return out;
}

/** Precomputed O(N) UTF-16 line-start index matching CRLF, LF, and standalone CR line endings. */
class FastLineIndex {
  private readonly lineStarts: number[] = [0];

  constructor(
    private readonly source: string,
    private readonly sourceName?: string,
  ) {
    for (let i = 0; i < source.length; i++) {
      const ch = source.charCodeAt(i);
      if (ch === 10) {
        this.lineStarts.push(i + 1);
      } else if (ch === 13) {
        if (source.charCodeAt(i + 1) === 10) i++;
        this.lineStarts.push(i + 1);
      }
    }
  }

  locationAt(span: unknown): SourceLocation | undefined {
    if (!Array.isArray(span) || span.length < 2) return undefined;
    const offset = Math.max(0, Math.min(Number(span[0]), this.source.length));
    let lo = 0;
    let hi = this.lineStarts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (this.lineStarts[mid]! <= offset) lo = mid;
      else hi = mid - 1;
    }
    const loc: SourceLocation = {
      line: lo + 1,
      col: offset - this.lineStarts[lo]!,
      offset,
    };
    if (this.sourceName !== undefined) loc.source = this.sourceName;
    return loc;
  }
}

const READER_NAN = new AInexact(Number.NaN);
const READER_POS_INF = new AInexact(Number.POSITIVE_INFINITY);
const READER_NEG_INF = new AInexact(Number.NEGATIVE_INFINITY);
const EMPTY_EXTENSIONS: ReadonlyMap<string, DefinedValueExtension<any, any, any>> = new Map();
const READER_STATE: { slab?: HostSlab; runCtx?: RunContext } = {};

function parseBoxedProv(rawProv: unknown): ReadonlySet<number> {
  if (!Array.isArray(rawProv) || rawProv.length === 0) return EMPTY_PROVENANCE;
  const out = new Set<number>();
  for (const id of rawProv) {
    if (typeof id === "number") out.add(id);
  }
  return out.size === 0 ? EMPTY_PROVENANCE : out;
}

function applyBoxedAttestation(val: SchemeValue, attestedFlag: boolean): SchemeValue {
  return attestedFlag ? attest(freshIfSingleton(val)) : val;
}

interface UnwrappedHostHandleWire {
  readonly handle: {
    readonly realmId: number;
    readonly handleId: number;
    readonly originId: number;
    readonly kind: "object" | "array" | "opaque" | "proc";
  };
  readonly prov: ReadonlySet<number>;
  readonly attested: boolean;
}

function unwrapHostHandleWire(raw: unknown): UnwrappedHostHandleWire | undefined {
  if (isHostHandleWire(raw)) {
    return { handle: raw.__hostHandle, prov: EMPTY_PROVENANCE, attested: false };
  }
  if (typeof raw !== "object" || raw === null) return undefined;
  const rec = raw as Record<string, unknown>;
  if (!("__hostHandle" in rec)) return undefined;
  for (const k of Object.keys(rec)) {
    if (k !== "__hostHandle" && k !== "prov" && k !== "attested") return undefined;
  }
  if (!isHostHandleWire({ __hostHandle: rec.__hostHandle })) return undefined;
  return {
    handle: (rec as { readonly __hostHandle: UnwrappedHostHandleWire["handle"] }).__hostHandle,
    prov: parseBoxedProv(rec.prov),
    attested: rec.attested === true,
  };
}

function readerErrorToArrivalError(err: StepOutcomeError["error"], location?: SourceLocation): Error {
  switch (err.code) {
    case "E-UNTERMINATED":
      if (err.message.includes("character literal '#\\'")) {
        return new ParseError(err.message, location, "E-CHAR-INVALID");
      }
      return new Unterminated(err.message, location);
    case "E-COMPLEX-UNSUPPORTED":
      return attachRustMeta(new ComplexNumberError(), err);
    case "E-PORTABILITY":
      return attachRustMeta(new PortabilityError(err.message, err.hint ?? err.message), err);
    default:
      return new ParseError(err.message, location, err.code);
  }
}

/** Parse Scheme source through the Rust/Wasm reader into exact `SchemeValue` datums with `__location__` spans. */
export function parseProgramViaWasm(
  source: string,
  sourceName?: string,
  strict = false,
): SchemeValue[] {
  const api = getArrivalWasmSync();
  if (!api) {
    throw new Error(
      "Arrival engine Wasm is not initialized. Call `await initArrivalWasm()` or `initArrivalWasmSync(...)` before calling parseSync.",
    );
  }
  let rawForms: unknown[];
  try {
    rawForms = api.parseProgramBoxed(source, strict) as unknown[];
  } catch (err) {
    if (typeof err === "object" && err !== null && "code" in err && "message" in err && "kind" in err) {
      const wasmErr = err as StepOutcomeError["error"];
      const loc = spanToSourceLocation(source, wasmErr.span);
      if (loc && sourceName !== undefined) loc.source = sourceName;
      throw readerErrorToArrivalError(wasmErr, loc);
    }
    throw err;
  }
  READER_STATE.slab ??= new HostSlab(0);
  READER_STATE.runCtx ??= new RunContext({ strict: false });
  const lineIndex = new FastLineIndex(source, sourceName);
  return rawForms.map((raw) =>
    decodeBoxedWireValue(
      raw,
      READER_STATE.slab!,
      EMPTY_EXTENSIONS,
      READER_STATE.runCtx!,
      new Map(),
      undefined,
      lineIndex,
    ),
  );
}

/** Decode a lossless `__sv`-tagged wire value emitted with `boxedResults: true` (or `parseProgramBoxed`) into exact `SchemeValue` instances. */
export function decodeBoxedWireValue(
  raw: unknown,
  slab: HostSlab,
  extensionsByName: ReadonlyMap<string, DefinedValueExtension<any, any, any>>,
  runCtx: RunContext,
  refs: Map<number, SchemeValue> = new Map(),
  schemeCallableInvoker?: SchemeCallableInvoker,
  lineIndex?: FastLineIndex,
): SchemeValue {
  if (raw === null || raw === undefined) return raw === null ? nil : theVoid;
  if (typeof raw !== "object") return jsToScheme(runCtx, raw) as SchemeValue;

  if (isSchemeCallableWire(raw)) {
    const meta = raw.__schemeCallable;
    const fn = decodeValueFromWasm(raw, slab, extensionsByName, true, schemeCallableInvoker);
    if (typeof fn === "function") {
      const wrapped = new ANativeProcedure({
        name: meta.name ?? "",
        arity: {
          min: typeof meta.minArity === "number" ? meta.minArity : 0,
          max: meta.maxArity === undefined ? null : meta.maxArity,
        },
        contract: undefined,
        impl: async (callArgs: readonly SchemeValue[]) =>
          jsToScheme(
            runCtx,
            await (fn as (...a: unknown[]) => Promise<unknown>)(
              ...callArgs.map((a) => (a instanceof AValue ? a["arrival/toJS"]() : a)),
            ),
          ) as SchemeValue,
      });
      const ref = getSchemeCallableRef(fn);
      if (ref !== undefined) {
        (wrapped as unknown as Record<symbol, SchemeCallableRefMeta>)[SCHEME_CALLABLE_REF] = ref;
      }
      return wrapped;
    }
    return fn as SchemeValue;
  }

  const handleWire = unwrapHostHandleWire(raw);
  if (handleWire) {
    const { handle, prov, attested: attestedFlag } = handleWire;
    if (handle.realmId === slab.realmId) {
      const target = slab.resolve(handle.handleId);
      if (target instanceof AValue) {
        const stamped = (prov.size > 0 ? target.withProvenance(prov) : target) as SchemeValue;
        return applyBoxedAttestation(stamped, attestedFlag);
      }
      if (target instanceof R7RSError) {
        return target as unknown as SchemeValue;
      }
      if (handle.kind === "proc" && typeof target === "function") {
        return applyBoxedAttestation(
          hostFnToCallable(runCtx, target as (...args: unknown[]) => unknown, prov),
          attestedFlag,
        ) as SchemeValue;
      }
      if (handle.kind === "array" && Array.isArray(target)) {
        const arr = new AJSArray(target, prov);
        return applyBoxedAttestation(arr as unknown as SchemeValue, attestedFlag);
      }
      if (handle.kind === "opaque" && typeof target === "object" && target !== null) {
        const h = AOpaqueHandle.for(runCtx, target);
        return applyBoxedAttestation(prov.size > 0 ? h.withProvenance(prov) : h, attestedFlag);
      }
      if (handle.kind === "object" && typeof target === "object" && target !== null) {
        return applyBoxedAttestation(new AJSObject(target, prov), attestedFlag);
      }
      return applyBoxedAttestation(jsToScheme(runCtx, target, {}, prov) as SchemeValue, attestedFlag);
    }
    if (handle.realmId === 0 && handle.kind === "proc" && schemeCallableInvoker?.invokeHostFn) {
      const invokeHostFn = schemeCallableInvoker.invokeHostFn;
      const fnName = schemeCallableInvoker.hostFnName?.(handle.handleId) ?? "host-proc";
      return applyBoxedAttestation(
        new ANativeProcedure({
          name: fnName,
          arity: { min: 0, max: null },
          impl: async (args) => {
            const jsArgs = args.map((a) => (a instanceof AValue ? a["arrival/toJS"]() : a));
            const res = await invokeHostFn(handle.handleId, jsArgs);
            return jsToScheme(runCtx, res) as SchemeValue;
          },
        }),
        attestedFlag,
      );
    }
    const opaque = AOpaqueHandle.for(runCtx, raw as object);
    return applyBoxedAttestation(prov.size > 0 ? opaque.withProvenance(prov) : opaque, attestedFlag);
  }

  const obj = raw as Record<string, unknown>;

  if ("__ext" in obj && typeof obj.__ext === "object" && obj.__ext !== null) {
    const extObj = obj.__ext as { readonly typeName?: unknown; readonly meta?: unknown; readonly base?: unknown };
    const baseVal = decodeBoxedWireValue(
      extObj.base,
      slab,
      extensionsByName,
      runCtx,
      refs,
      schemeCallableInvoker,
      lineIndex,
    );
    if (typeof extObj.typeName === "string") {
      const extDef = extensionsByName.get(extObj.typeName);
      if (extDef) {
        const rawBase = baseVal instanceof AValue ? baseVal["arrival/toJS"]() : baseVal;
        const facade = extDef.materialize(rawBase, extObj.meta);
        if (facade instanceof AValue && baseVal instanceof AValue) {
          if (baseVal.provenance.size > 0) {
            // Attach provenance directly onto the materialized facade instance so its
            // FACADE_RECORDS WeakMap identity is preserved.
            Object.defineProperty(facade, "provenance", {
              value: baseVal.provenance,
              enumerable: true,
              writable: true,
              configurable: true,
            });
          }
          if (isAttested(baseVal)) {
            attest(facade);
          }
        }
        return facade as SchemeValue;
      }
    }
    return baseVal;
  }

  const tag = obj.__sv;
  if (typeof tag === "string") {
    const loc = lineIndex?.locationAt(obj.span);
    const prov = parseBoxedProv(obj.prov);
    const attestedFlag = obj.attested === true;
    switch (tag) {
      case "nil":
        return prov.size > 0 ? nil.withProvenance(prov) : nil;
      case "void":
        return prov.size > 0 ? theVoid.withProvenance(prov) : theVoid;
      case "eof":
        return eof as unknown as SchemeValue;
      case "bool": {
        const b = obj.v ? schemeTrue : schemeFalse;
        const stamped = prov.size > 0 ? b.withProvenance(prov) : b;
        return applyBoxedAttestation(stamped, attestedFlag);
      }
      case "exact":
        return applyBoxedAttestation(new AExact(Number(obj.n), Number(obj.d ?? 1), prov, loc), attestedFlag);
      case "inexact": {
        const v = obj.v;
        if (v === "NaN") {
          const base = lineIndex ? READER_NAN : new AInexact(Number.NaN);
          return applyBoxedAttestation(prov.size > 0 ? base.withProvenance(prov) : base, attestedFlag);
        }
        if (v === "Infinity") {
          const base = lineIndex ? READER_POS_INF : new AInexact(Number.POSITIVE_INFINITY);
          return applyBoxedAttestation(prov.size > 0 ? base.withProvenance(prov) : base, attestedFlag);
        }
        if (v === "-Infinity") {
          const base = lineIndex ? READER_NEG_INF : new AInexact(Number.NEGATIVE_INFINITY);
          return applyBoxedAttestation(prov.size > 0 ? base.withProvenance(prov) : base, attestedFlag);
        }
        if (v === "-0") return applyBoxedAttestation(new AInexact(-0, prov, loc), attestedFlag);
        return applyBoxedAttestation(new AInexact(Number(v), prov, loc), attestedFlag);
      }
      case "char":
        return applyBoxedAttestation(new ACharacter(String.fromCodePoint(Number(obj.v)), prov, loc), attestedFlag);
      case "string": {
        const str = new AString(String(obj.v), prov, loc);
        if (lineIndex) str.freeze();
        return applyBoxedAttestation(str, attestedFlag);
      }
      case "symbol": {
        const sym = new ASymbol(String(obj.v), undefined, true, true);
        return prov.size > 0 ? sym.withProvenance(prov) : sym;
      }
      case "keyword": {
        const name = String(obj.v);
        const kw = new ASymbol(name.startsWith(":") ? name : `:${name}`);
        return prov.size > 0 ? kw.withProvenance(prov) : kw;
      }
      case "bytevector": {
        const arr = Array.isArray(obj.v) ? (obj.v as number[]) : [];
        return applyBoxedAttestation(new ABytevector(Uint8Array.from(arr), prov, loc), attestedFlag);
      }
      case "cycleRef": {
        const id = Number(obj.id);
        return refs.get(id) ?? nil;
      }
      case "pair": {
        const refId = typeof obj.refId === "number" ? obj.refId : undefined;
        if (refId !== undefined) {
          const pair = new APair<SchemeValue, SchemeValue>(nil, nil, prov, loc);
          if (typeof obj.siteId === "string") {
            Object.defineProperty(pair, SITE_ID, { value: obj.siteId, writable: true, configurable: true, enumerable: false });
          }
          refs.set(refId, pair);
          const car = decodeBoxedWireValue(
            obj.car,
            slab,
            extensionsByName,
            runCtx,
            refs,
            schemeCallableInvoker,
            lineIndex,
          );
          const cdr = decodeBoxedWireValue(
            obj.cdr,
            slab,
            extensionsByName,
            runCtx,
            refs,
            schemeCallableInvoker,
            lineIndex,
          );
          __tieKnot(pair, "car", car);
          __tieKnot(pair, "cdr", cdr);
          return applyBoxedAttestation(pair, attestedFlag);
        }
        // Iterative cdr-spine decoding so long lists (e.g. `(iota 3000)`) never overflow V8's call stack.
        const spine: Array<{
          readonly car: SchemeValue;
          readonly prov: ReadonlySet<number>;
          readonly loc: SourceLocation | undefined;
          readonly siteId: string | undefined;
          readonly attested: boolean;
        }> = [];
        let curRaw: unknown = obj;
        while (
          typeof curRaw === "object" &&
          curRaw !== null &&
          (curRaw as Record<string, unknown>).__sv === "pair" &&
          typeof (curRaw as Record<string, unknown>).refId !== "number"
        ) {
          const curObj = curRaw as Record<string, unknown>;
          const curProv = parseBoxedProv(curObj.prov);
          const curLoc = lineIndex?.locationAt(curObj.span);
          const curCar = decodeBoxedWireValue(
            curObj.car,
            slab,
            extensionsByName,
            runCtx,
            refs,
            schemeCallableInvoker,
            lineIndex,
          );
          spine.push({
            car: curCar,
            prov: curProv,
            loc: curLoc,
            siteId: typeof curObj.siteId === "string" ? curObj.siteId : undefined,
            attested: curObj.attested === true,
          });
          curRaw = curObj.cdr;
        }
        let tail = decodeBoxedWireValue(
          curRaw,
          slab,
          extensionsByName,
          runCtx,
          refs,
          schemeCallableInvoker,
          lineIndex,
        );
        for (let i = spine.length - 1; i >= 0; i--) {
          const node = spine[i]!;
          const pair = new APair(node.car, tail, node.prov, node.loc);
          if (node.siteId !== undefined) {
            Object.defineProperty(pair, SITE_ID, { value: node.siteId, writable: true, configurable: true, enumerable: false });
          }
          tail = applyBoxedAttestation(pair, node.attested);
        }
        return tail;
      }
      case "vector": {
        const rawElems = Array.isArray(obj.v) ? obj.v : [];
        const refId = typeof obj.refId === "number" ? obj.refId : undefined;
        if (refId !== undefined) {
          const elems: SchemeValue[] = [];
          const vec = new AVector(elems, prov, loc);
          if (obj.evalElements === true) vec.evalElements = true;
          if (typeof obj.siteId === "string") {
            Object.defineProperty(vec, SITE_ID, { value: obj.siteId, writable: true, configurable: true, enumerable: false });
          }
          refs.set(refId, vec);
          for (const el of rawElems) {
            elems.push(
              decodeBoxedWireValue(
                el,
                slab,
                extensionsByName,
                runCtx,
                refs,
                schemeCallableInvoker,
                lineIndex,
              ),
            );
          }
          return applyBoxedAttestation(vec, attestedFlag);
        }
        const elems = rawElems.map((el) =>
          decodeBoxedWireValue(
            el,
            slab,
            extensionsByName,
            runCtx,
            refs,
            schemeCallableInvoker,
            lineIndex,
          ),
        );
        if (obj.borrowed === true && elems.every((el): el is Exclude<SchemeValue, R7RSError> => el instanceof AValue)) {
          const unboxed = elems.map((el) => el["arrival/toJS"]());
          if (isPlainJsWorldValue(unboxed)) {
            const arr = new AJSArray(unboxed);
            const stamped = (prov.size > 0 ? arr.withProvenance(prov) : arr) as unknown as SchemeValue;
            return applyBoxedAttestation(stamped, attestedFlag);
          }
        }
        const vec = new AVector(elems, prov, loc);
        if (obj.evalElements === true) vec.evalElements = true;
        if (typeof obj.siteId === "string") {
          Object.defineProperty(vec, SITE_ID, { value: obj.siteId, writable: true, configurable: true, enumerable: false });
        }
        return applyBoxedAttestation(vec, attestedFlag);
      }
      case "dict": {
        const rawEntries = Array.isArray(obj.entries) ? obj.entries : [];
        if (obj.dictLiteral === true) {
          const flatForms: SchemeValue[] = [];
          for (const entry of rawEntries) {
            if (!Array.isArray(entry) || entry.length !== 2) continue;
            flatForms.push(
              decodeBoxedWireValue(
                entry[0],
                slab,
                extensionsByName,
                runCtx,
                refs,
                schemeCallableInvoker,
                lineIndex,
              ),
            );
            flatForms.push(
              decodeBoxedWireValue(
                entry[1],
                slab,
                extensionsByName,
                runCtx,
                refs,
                schemeCallableInvoker,
                lineIndex,
              ),
            );
          }
          const dict = ADict.fromLiteralForms(flatForms, loc);
          const stamped = prov.size > 0 ? dict.withProvenance(prov) : dict;
          if (typeof obj.siteId === "string") {
            Object.defineProperty(stamped, SITE_ID, { value: obj.siteId, writable: true, configurable: true, enumerable: false });
          }
          return applyBoxedAttestation(stamped, attestedFlag);
        }
        const deduped = new Map<string, [DictKey, SchemeValue]>();
        for (const entry of rawEntries) {
          if (!Array.isArray(entry) || entry.length !== 2) continue;
          const decodedKey = decodeBoxedWireValue(
            entry[0],
            slab,
            extensionsByName,
            runCtx,
            refs,
            schemeCallableInvoker,
            lineIndex,
          );
          const key: DictKey =
            decodedKey instanceof ASymbol || decodedKey instanceof AString || decodedKey instanceof ACharacter
              ? decodedKey
              : new ASymbol(String(entry[0]), undefined, true, true);
          const val = decodeBoxedWireValue(
            entry[1],
            slab,
            extensionsByName,
            runCtx,
            refs,
            schemeCallableInvoker,
            lineIndex,
          );
          deduped.set(foldKeyName(key), [key, val]);
        }
        const dict = new ADict([...deduped.values()], prov, loc);
        if (typeof obj.siteId === "string") {
          Object.defineProperty(dict, SITE_ID, { value: obj.siteId, writable: true, configurable: true, enumerable: false });
        }
        return applyBoxedAttestation(dict, attestedFlag);
      }
      case "error": {
        const message = typeof obj.message === "string" ? obj.message : String(obj.message ?? "");
        const rawIrritants =
          obj.irritants === undefined
            ? nil
            : decodeBoxedWireValue(
                obj.irritants,
                slab,
                extensionsByName,
                runCtx,
                refs,
                schemeCallableInvoker,
                lineIndex,
              );
        const irritants = flattenErrorIrritants(rawIrritants);
        return new R7RSError(message, ...irritants) as unknown as SchemeValue;
      }
      case "opaque": {
        if (obj.kind === "kernel-keyword" && typeof obj.label === "string") {
          return new AKernelKeyword(obj.label);
        }
        return AOpaqueHandle.for(runCtx, { kind: obj.kind, label: obj.label });
      }
      default:
        break;
    }
  }

  return jsToScheme(runCtx, decodeValueFromWasm(raw, slab, extensionsByName, true)) as SchemeValue;
}

function parseErrorCodeAndMessage(err: unknown): { code: string; message: string } {
  if (err instanceof RangeError && /stack/i.test(err.message)) {
    return { code: "E-STACK-OVERFLOW", message: err.message };
  }
  if (typeof err === "object" && err !== null) {
    const code = "code" in err && typeof err.code === "string" ? err.code : "E-HOST-ERROR";
    const message =
      err instanceof Error
        ? err.message
        : "message" in err && typeof err.message === "string"
          ? err.message
          : String(err);
    return { code, message };
  }
  return { code: "E-HOST-ERROR", message: String(err) };
}

const DEFAULT_SLICE_STEPS = 25_000;
const FINALLY_GRACE_MS = 250;
const MACRO_YIELD_INTERVAL_MS = 5;

interface BoundHit {
  readonly code: "E-ABORTED" | "E-BUDGET-EXCEEDED";
  readonly message: string;
  readonly error: unknown;
}

class ExecBoundRejected {
  constructor(readonly hit: BoundHit) {}
}

function abortReasonOf(signal: AbortSignal): unknown {
  return signal.reason ?? new DOMException("aborted", "AbortError");
}

function budgetExceededOf(budgetMs: number): BudgetExceededError {
  return new BudgetExceededError(`execution budget exceeded (${budgetMs}ms)`);
}

function raceExecBound<T>(
  value: PromiseLike<T> | T,
  signal: AbortSignal | undefined,
  deadline: number | undefined,
  budgetMs: number | undefined,
  unwinding: boolean,
): Promise<T> {
  if (signal === undefined && deadline === undefined) {
    return Promise.resolve(value);
  }
  if (!unwinding && signal?.aborted) {
    void Promise.resolve(value).catch(() => {});
    return Promise.reject(
      new ExecBoundRejected({ code: "E-ABORTED", message: "aborted", error: abortReasonOf(signal) }),
    );
  }
  const remainingMs = deadline === undefined ? undefined : deadline - performance.now();
  if (remainingMs !== undefined && remainingMs <= 0) {
    void Promise.resolve(value).catch(() => {});
    return Promise.reject(
      new ExecBoundRejected({
        code: "E-BUDGET-EXCEEDED",
        message: `execution budget exceeded (${budgetMs}ms)`,
        error: budgetExceededOf(budgetMs ?? 0),
      }),
    );
  }
  return new Promise<T>((resolve, reject) => {
    let settled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const cleanup = (): void => {
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
      if (!unwinding && signal !== undefined) {
        signal.removeEventListener("abort", onAbort);
      }
    };
    const onAbort = (): void => {
      if (settled || signal === undefined) return;
      settled = true;
      cleanup();
      reject(new ExecBoundRejected({ code: "E-ABORTED", message: "aborted", error: abortReasonOf(signal) }));
    };
    if (!unwinding && signal !== undefined) {
      signal.addEventListener("abort", onAbort, { once: true });
    }
    if (remainingMs !== undefined) {
      timer = setTimeout(() => {
        if (settled) return;
        settled = true;
        cleanup();
        reject(
          new ExecBoundRejected({
            code: "E-BUDGET-EXCEEDED",
            message: `execution budget exceeded (${budgetMs}ms)`,
            error: budgetExceededOf(budgetMs ?? 0),
          }),
        );
      }, remainingMs);
    }
    Promise.resolve(value).then(
      (v) => {
        if (settled) return;
        settled = true;
        cleanup();
        resolve(v);
      },
      (error) => {
        if (settled) return;
        settled = true;
        cleanup();
        reject(error);
      },
    );
  });
}

function splitExecWireOpts(opts: ExecOptions): {
  readonly wireOpts: Record<string, unknown>;
  readonly onCrossing: ExecOptions["onCrossing"];
  readonly tap: ExecOptions["tap"];
  readonly signal: AbortSignal | undefined;
  readonly budgetMs: number | undefined;
} {
  const { onCrossing, tap, signal, budgetMs, sliceSteps, ...rest } = opts;
  const wireOpts: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(rest)) {
    if (v !== undefined) wireOpts[k] = v;
  }
  const effectiveSlice =
    sliceSteps !== undefined ? sliceSteps : signal !== undefined || budgetMs !== undefined ? DEFAULT_SLICE_STEPS : undefined;
  if (effectiveSlice !== undefined) {
    wireOpts.sliceSteps = effectiveSlice;
  }
  return { wireOpts, onCrossing, tap, signal, budgetMs };
}

function splitTopLevelFormSources(code: string, strict: boolean): string[] | undefined {
  const api = getArrivalWasmSync();
  if (!api) return undefined;
  try {
    const rawForms = api.parseProgramBoxed(code, strict) as unknown[];
    if (!Array.isArray(rawForms) || rawForms.length <= 1) return undefined;
    const slices: string[] = [];
    for (const form of rawForms) {
      if (typeof form !== "object" || form === null || !("span" in form)) return undefined;
      const span = (form as { readonly span?: unknown }).span;
      if (!Array.isArray(span) || span.length < 2) return undefined;
      const start = span[0];
      const end = span[1];
      if (typeof start !== "number" || typeof end !== "number" || start < 0 || end < start || end > code.length) {
        return undefined;
      }
      slices.push(code.slice(start, end));
    }
    return slices;
  } catch {
    return undefined;
  }
}

function checkPreflightBound(signal: AbortSignal | undefined, budgetMs: number | undefined): number | undefined {
  if (signal?.aborted) {
    throw abortReasonOf(signal);
  }
  if (budgetMs === undefined) return undefined;
  if (budgetMs <= 0) {
    throw budgetExceededOf(budgetMs);
  }
  return performance.now() + budgetMs;
}

/**
 * High-level TypeScript session host wrapping `WasmEngineSession`, `HostSlab`,
 * TS `EnvCapability[]` adapters, and `ValueExtension` registries.
 */
export type RustExecInFrameFn = (
  code: string,
  opts?: { boxedResults?: boolean; sitePrefix?: string },
) => Promise<unknown[]>;

const rustExecInFrameByRunCtx = new WeakMap<RunContext, RustExecInFrameFn>();
const sessionRunCtxByOwner = new WeakMap<object, RunContext>();

/** Return the `execInFrame` callback for the `RustExecSession` bound to `runCtx`, if any. */
export function rustExecInFrameOf(runCtx: RunContext): RustExecInFrameFn | undefined {
  return rustExecInFrameByRunCtx.get(runCtx);
}

export class RustExecSession {
  readonly slab: HostSlab;
  private readonly wasmSession: WasmEngineSession;
  private readonly hostFns: Map<number, CompiledHostFn>;
  private readonly runtimePreludes: readonly RuntimePreludeEntry[];
  private readonly preludeOnlyHostFns: Record<string, number>;
  private readonly extensionsByName = new Map<string, DefinedValueExtension<any, any, any>>();
  private readonly invokeRemoteHostProc?: RustExecSessionOptions["invokeRemoteHostProc"];
  private readonly readRemoteField?: RustExecSessionOptions["readRemoteField"];
  private readonly onCrossing?: RustExecSessionOptions["onCrossing"];
  private readonly tap?: RustExecSessionOptions["tap"];
  private readonly strictMembrane: boolean;
  private runCtx: RunContext;
  private readonly ownRunCtx: boolean;
  private readonly capabilityResources = new Map<EnvCapability, unknown>();
  private readonly resourceDisposables = new Set<object>();
  private readonly disposedResources = new WeakSet<object>();
  private readonly callableInvoker: SchemeCallableInvoker;
  private readonly exportSignal?: AbortSignal;
  private readonly execInFrameEntry: RustExecInFrameFn;
  private inPrelude = false;
  private disposed = false;

  constructor(options: RustExecSessionOptions = {}) {
    const api = getArrivalWasmSync();
    if (!api) {
      throw new Error(
        "Arrival engine Wasm is not initialized. Call `await initArrivalWasm()` or `initArrivalWasmSync(...)` before creating RustExecSession.",
      );
    }
    this.slab = new HostSlab(options.realmId ?? 1);
    this.callableInvoker = {
      owner: this,
      invoke: (handleId, args) => this.invokeSchemeCallable(handleId, args),
      invokeHostFn: (hostFnId, args) => this.invokeDirectHostFn(hostFnId, args),
      hostFnName: (hostFnId) => this.hostFns.get(hostFnId)?.name,
    };
    this.exportSignal = options.signal;
    this.invokeRemoteHostProc = options.invokeRemoteHostProc;
    this.readRemoteField = options.readRemoteField;
    this.onCrossing = options.onCrossing;
    this.tap = options.tap;
    this.strictMembrane = Boolean(options.strictMembrane);
    this.ownRunCtx = options.runCtx === undefined;
    this.runCtx = options.runCtx ?? new RunContext({ strict: false });
    sessionRunCtxByOwner.set(this, this.runCtx);
    this.execInFrameEntry = (code, opts) => this.execInFrame(code, opts);
    rustExecInFrameByRunCtx.set(this.runCtx, this.execInFrameEntry);

    const collectedExtensions: DefinedValueExtension<any, any, any>[] = [];
    const seenCapsForExt = new Set<EnvCapability>();
    const visitCapForExt = (cap: EnvCapability): void => {
      if (seenCapsForExt.has(cap)) return;
      seenCapsForExt.add(cap);
      if (cap.spec.deps) {
        for (const dep of cap.spec.deps) visitCapForExt(dep);
      }
      if (cap.spec.extensions) {
        for (const rawExt of cap.spec.extensions) {
          const ext = rawExt as DefinedValueExtension<any, any, any>;
          if (ext && typeof ext.name === "string" && !this.extensionsByName.has(ext.name)) {
            this.extensionsByName.set(ext.name, ext);
            collectedExtensions.push(ext);
          }
        }
      }
    };
    for (const cap of options.capabilities ?? []) visitCapForExt(cap);
    for (const ext of options.extensions ?? []) {
      if (!this.extensionsByName.has(ext.name)) {
        collectedExtensions.push(ext);
      }
      this.extensionsByName.set(ext.name, ext);
    }
    const extensions = collectedExtensions;

    const overridableParams = findOverridableParams(
      options.capabilities ?? [],
      options.capabilityConfigs,
      options.config,
      options.overridableParams,
    );
    const { hostCapsWire, hostFns, runtimePreludes, preludeOnlyHostFns, configsByCapability } = compileCapabilities(
      options.capabilities ?? [],
      options.remoteCapabilities ?? [],
      options.capabilityConfigs,
      options.config,
      options.invokeRemoteHostFn,
      overridableParams !== null,
      () => this.runCtx,
      (cap, cfg) => this.resolveCapResources(cap, cfg),
      Boolean(options.strictMembrane),
      () => this.inPrelude,
      this.slab,
    );
    if (configsByCapability.size > 0) {
      const existingConfigs = this.runCtx.capabilityConfigurations;
      if (existingConfigs === undefined) {
        (this.runCtx as { capabilityConfigurations?: ReadonlyMap<object, unknown> }).capabilityConfigurations =
          configsByCapability;
      } else {
        let needsMerge = false;
        for (const cap of configsByCapability.keys()) {
          if (!existingConfigs.has(cap)) {
            needsMerge = true;
            break;
          }
        }
        if (needsMerge) {
          const merged = new Map<object, unknown>(existingConfigs);
          for (const [cap, cfg] of configsByCapability) {
            if (!merged.has(cap)) merged.set(cap, cfg);
          }
          (this.runCtx as { capabilityConfigurations?: ReadonlyMap<object, unknown> }).capabilityConfigurations = merged;
        }
      }
    }
    this.hostFns = hostFns;
    this.runtimePreludes = runtimePreludes;
    this.preludeOnlyHostFns = preludeOnlyHostFns;

    if (this.runCtx.emission !== undefined || this.runCtx.playback !== undefined) {
      const overridableHostFnId = 1_000_000;
      const paramsBag = overridableParams ?? {};
      hostFns.set(overridableHostFnId, {
        hostFnId: overridableHostFnId,
        capName: "arrival/overridable",
        name: "overridable/resolve",
        isRosetta: true,
        invoke: async (args, stampOut) => {
          const rawName = args[0];
          const bindingName = typeof rawName === "string" ? rawName.replace(/^'/, "") : String(rawName);
          const defaultVal = args[2];
          const runCtx = this.runCtx;
          const emission = runCtx.emission;
          const branchTrack = stampOut?.branchTrack;
          const hasBranchTrack = branchTrack !== undefined && branchTrack.length > 0;
          const branchWindow = getBranchWindow(runCtx, branchTrack);
          const site = stampOut?.site;
          const rootSite = stampOut?.rootSite ?? runCtx.observation.rootSite;
          const argsHash = safeArgsHash("overridable/resolve", [bindingName, defaultVal]);
          if (!this.inPrelude && runCtx.playback !== undefined) {
            const lookedUp = runCtx.playback.consume({
              op: "overridable/resolve",
              track: hasBranchTrack ? branchTrack : [],
              ...(site === undefined ? {} : { site }),
              argsHash,
            });
            if (lookedUp.hit) {
              advanceLogicalStep(runCtx, branchWindow);
              bumpRunStampCounter(runCtx, lookedUp.payload.stampIds);
              if (stampOut !== undefined && lookedUp.payload.stampIds.length > 0) {
                stampOut.stampId = lookedUp.payload.stampIds[0];
              }
              return lookedUp.payload.value;
            }
          }
          const typeTag = args[1];
          const isOverride = Object.hasOwn(paramsBag, bindingName);
          const resolved = isOverride ? paramsBag[bindingName] : defaultVal;
          validateOverridableSchemaTag(typeTag, resolved, bindingName, isOverride);
          if (!this.inPrelude && emission !== undefined && !runCtx.silent) {
            const id = mintId(emission, branchWindow, runCtx);
            const stampId = claimRunStampId(runCtx);
            if (stampOut !== undefined) stampOut.stampId = stampId;
            emitCrossingMint({
              runCtx,
              id,
              op: "overridable/resolve",
              ...(site === undefined ? {} : { site }),
              ...(rootSite === undefined ? {} : { rootSite }),
              argsHash,
              value: peelSnapshotValue(resolved),
              stampIds: [stampId],
            });
          }
          return resolved;
        },
      });
      hostCapsWire.push({
        name: "arrival/overridable-sigma",
        hostFns: [
          {
            hostFnId: overridableHostFnId,
            name: "overridable/resolve",
            minArity: 3,
            maxArity: 3,
            isRosetta: true,
            outOfTime: false,
          },
        ],
        doors: [],
        keywords: [],
        preludes: [],
        macroPreludes: [],
      });
    }

    const extSpecsWire = extensions.map((ext) => ext.toWasmSpec());
    this.wasmSession = new api.WasmEngineSession(hostCapsWire, extSpecsWire, overridableParams);
  }

  private resolveCapResources(cap: EnvCapability, cfg: Record<string, unknown>): unknown {
    if (!cap.producesRunResources()) return undefined;
    if (this.capabilityResources.has(cap)) {
      return this.capabilityResources.get(cap);
    }
    const existingOnRunCtx = this.runCtx.capabilityResources?.get(cap);
    if (existingOnRunCtx !== undefined) {
      this.capabilityResources.set(cap, existingOnRunCtx);
      return existingOnRunCtx;
    }
    const produced = cap["arrival/get-resources"](this.runCtx, cfg);
    this.capabilityResources.set(cap, produced);
    this.runCtx.capabilityResources?.set(cap, produced);
    const track = (bag: unknown): void => {
      if (typeof bag !== "object" || bag === null) return;
      const d = bag as { dispose?: unknown };
      // `onRunContextDispose` handles `ResourceCell` wind-down and `DefinedEnvCapability`'s
      // `[Symbol.asyncDispose]` when `disposeRunContext(this.runCtx)` runs; only track plain `.dispose()`.
      if (typeof d.dispose === "function") {
        this.resourceDisposables.add(bag);
      }
    };
    if (produced instanceof Promise) {
      void produced.then((resolved) => {
        this.capabilityResources.set(cap, resolved);
        this.runCtx.capabilityResources?.set(cap, resolved);
        track(resolved);
      });
    } else {
      track(produced);
    }
    return produced;
  }

  getBoundNames(): string[] {
    if (this.disposed) return [];
    const raw = this.wasmSession.boundNames();
    return Array.isArray(raw) ? (raw as string[]) : [];
  }

  /** Asynchronously ensure Wasm is initialized (for browser/Worker/SharedWorker), create a session, and execute capability runtime preludes in C3 deps-first order. */
  static async create(options: RustExecSessionOptions = {}): Promise<RustExecSession> {
    await initArrivalWasm();
    const session = new RustExecSession(options);
    if (session.runtimePreludes.length > 0) {
      try {
        await session.runRuntimePreludes(options.signal);
      } catch (err) {
        await session.disposeAsync();
        throw err;
      }
    }
    return session;
  }

  private async runRuntimePreludes(signal?: AbortSignal): Promise<void> {
    this.assertAlive();
    const wireOpts: Record<string, unknown> =
      signal !== undefined ? { sliceSteps: DEFAULT_SLICE_STEPS } : {};
    this.inPrelude = true;
    try {
      for (const entry of this.runtimePreludes) {
        const outcome = this.wasmSession.startExecPrelude(
          entry.text,
          this.preludeOnlyHostFns,
          entry.commitDefines,
          wireOpts,
        ) as StepOutcome;
        await this.driveOutcome(outcome, entry.text, this.onCrossing, signal);
      }
      this.wasmSession.commitPreludes();
    } finally {
      this.inPrelude = false;
    }
  }

  private assertAlive(): void {
    if (this.disposed) {
      throw new Error("RustExecSession has been disposed");
    }
  }

  private async emitHostSchedules(
    schedules: readonly (readonly HostScheduleTripleWire[])[] | undefined,
  ): Promise<void> {
    if (this.inPrelude || schedules === undefined || schedules.length === 0) return;
    const emission = this.runCtx.emission;
    if (emission === undefined || this.runCtx.silent) return;
    for (const triples of schedules) {
      if (triples.length === 0) continue;
      const id = mintId(emission, undefined, this.runCtx);
      const p = emitHostSchedule({
        store: emission.store,
        regionId: emission.regionId,
        id,
        triples,
      });
      trackEmission(emission, p);
      await p;
    }
  }

  private async driveOutcome(
    initialOutcome: StepOutcome,
    sourceCode?: string,
    onCrossingOpt?: (event: CrossingLifecycleEventLite) => void,
    signal?: AbortSignal,
    deadline?: number,
    budgetMs?: number,
    traceCap?: number,
    sliceSteps?: number,
    isCancelled?: () => boolean,
    parentTraceInv?: Invocation,
  ): Promise<unknown[]> {
    let outcome = initialOutcome;
    let lastHostError: { readonly error: unknown; readonly message: string } | undefined;
    const onCrossing = onCrossingOpt ?? this.onCrossing;
    const hasObserver = onCrossing !== undefined;
    let lastMacroYield = performance.now();
    let unwinding = false;
    let finallyDeadline: number | undefined;
    let terminalBound: BoundHit | undefined;
    const traceStepBudget = traceCap !== undefined ? Math.max(200, traceCap * 4) : undefined;
    let traceSteps = 0;

    const checkBound = (): BoundHit | null => {
      if (!unwinding) {
        if (signal?.aborted) {
          return { code: "E-ABORTED", message: "aborted", error: abortReasonOf(signal) };
        }
        if (deadline !== undefined && performance.now() > deadline) {
          return {
            code: "E-BUDGET-EXCEEDED",
            message: `execution budget exceeded (${budgetMs}ms)`,
            error: budgetExceededOf(budgetMs ?? 0),
          };
        }
        if (traceStepBudget !== undefined && traceSteps >= traceStepBudget) {
          return {
            code: "E-BUDGET-EXCEEDED",
            message: `trace budget exceeded (${traceCap} entries)`,
            error: new TraceBudgetError(traceCap!),
          };
        }
        return null;
      }
      if (finallyDeadline !== undefined && performance.now() > finallyDeadline) {
        return terminalBound ?? { code: "E-ABORTED", message: "aborted", error: new DOMException("aborted", "AbortError") };
      }
      return null;
    };

    const triggerBound = (hit: BoundHit, runId: number): boolean => {
      if (!unwinding) {
        unwinding = true;
        terminalBound = hit;
        finallyDeadline = performance.now() + FINALLY_GRACE_MS;
        outcome = this.wasmSession.abortActive(hit.code, hit.message, true, runId) as StepOutcome;
        return false;
      }
      this.wasmSession.abortActive(
        terminalBound?.code ?? hit.code,
        terminalBound?.message ?? hit.message,
        false,
        runId,
      );
      return true;
    };

    let activeRunId: number | undefined;
    try {
      while (
        outcome.kind === "yieldHostCall" ||
        outcome.kind === "yieldHostProcCall" ||
        outcome.kind === "yieldReadField" ||
        outcome.kind === "yieldReadFieldsBatch" ||
        outcome.kind === "yieldReadMultiFieldsBatch" ||
        outcome.kind === "yieldParallelMap" ||
        outcome.kind === "yieldTimeSlice"
      ) {
        if (isCancelled?.()) {
          activeRunId = undefined;
          return [];
        }
        const runId = outcome.runId;
        activeRunId = runId;
        if (outcome.kind === "yieldTimeSlice") {
          if (traceStepBudget !== undefined && sliceSteps !== undefined) {
            traceSteps += sliceSteps;
          }
          const hit = checkBound();
          if (hit !== null) {
            if (triggerBound(hit, runId)) {
              activeRunId = undefined;
              throw terminalBound!.error;
            }
            continue;
          }
          const now = performance.now();
          if (now - lastMacroYield >= MACRO_YIELD_INTERVAL_MS) {
            await new Promise<void>((resolve) => setTimeout(resolve, 0));
            lastMacroYield = performance.now();
          } else {
            await Promise.resolve();
          }
          if (isCancelled?.()) {
            activeRunId = undefined;
            return [];
          }
          const postYieldHit = checkBound();
          if (postYieldHit !== null) {
            if (triggerBound(postYieldHit, runId)) {
              activeRunId = undefined;
              throw terminalBound!.error;
            }
            continue;
          }
          outcome = this.wasmSession.continueSlice(runId) as StepOutcome;
          continue;
        }

        if (outcome.kind === "yieldParallelMap") {
          const branchEntries = outcome.branches;
          const branchRunIds = branchEntries.map((b) => b.runId);
          let fanCancelled = false;
          const branchIsCancelled = (): boolean => fanCancelled || Boolean(isCancelled?.());
          const tap = this.runCtx.observation.tap;
          const trace = tap instanceof EvalTrace ? tap : undefined;
          const fanInv = trace?.enterCrossing("map", undefined, parentTraceInv ?? null);
          const iterInvs =
            fanInv !== undefined && trace !== undefined
              ? branchEntries.map(() => trace.enterCrossing("apply", undefined, fanInv))
              : undefined;
          try {
            await Promise.all(
              branchEntries.map(async (b, idx) => {
                const iterInv = iterInvs?.[idx];
                try {
                  if (b.outcome.kind === "done") {
                    await this.emitHostSchedules(b.outcome.hostSchedules);
                    if (iterInv !== undefined && trace !== undefined) {
                      trace.exitCrossing(iterInv, theVoid);
                    }
                    return;
                  }
                  if (b.outcome.kind === "error") {
                    throw rustErrorToArrivalError(b.outcome.error, sourceCode);
                  }
                  await this.driveOutcome(
                    b.outcome,
                    sourceCode,
                    onCrossing,
                    signal,
                    deadline,
                    budgetMs,
                    traceCap,
                    sliceSteps,
                    branchIsCancelled,
                    iterInv,
                  );
                  if (iterInv !== undefined && trace !== undefined) {
                    trace.exitCrossing(iterInv, theVoid);
                  }
                } catch (branchError) {
                  if (iterInv !== undefined && trace !== undefined) {
                    trace.failCrossing(iterInv, branchError);
                  }
                  throw branchError;
                }
              }),
            );
            if (fanInv !== undefined && trace !== undefined) {
              trace.exitCrossing(fanInv, theVoid);
            }
            if (isCancelled?.()) {
              activeRunId = undefined;
              return [];
            }
            outcome = this.wasmSession.resumeParallelMap(runId, branchRunIds) as StepOutcome;
          } catch (error) {
            if (fanInv !== undefined && trace !== undefined) {
              trace.failCrossing(fanInv, error);
            }
            fanCancelled = true;
            if (isCancelled?.()) {
              activeRunId = undefined;
              return [];
            }
            if (error instanceof ReplayDivergenceError || error instanceof ReplayScopeError) {
              for (const bRunId of branchRunIds) {
                try {
                  this.wasmSession.abortActive("E-REPLAY-ERROR", error.message, false, bRunId);
                } catch {
                  // Branch may already have terminated.
                }
              }
              this.wasmSession.abortActive("E-REPLAY-ERROR", error.message, false, runId);
              activeRunId = undefined;
              throw error;
            }
            const isAbortErr =
              (error instanceof DOMException && error.name === "AbortError") ||
              (error instanceof Error && error.name === "AbortError");
            const boundHit: BoundHit | null =
              error instanceof ExecBoundRejected
                ? error.hit
                : error instanceof BudgetExceededError
                  ? { code: "E-BUDGET-EXCEEDED", message: error.message, error }
                  : isAbortErr
                    ? { code: "E-ABORTED", message: "aborted", error }
                    : checkBound();
            if (boundHit !== null) {
              for (const bRunId of branchRunIds) {
                try {
                  this.wasmSession.abortActive(boundHit.code, boundHit.message, false, bRunId);
                } catch {
                  // Branch may already have terminated.
                }
              }
              if (triggerBound(boundHit, runId)) {
                activeRunId = undefined;
                throw terminalBound!.error;
              }
              continue;
            }
            const { code: errCode, message } = parseErrorCodeAndMessage(error);
            lastHostError = { error, message };
            outcome = this.wasmSession.abortParallelMap(runId, branchRunIds, errCode, message) as StepOutcome;
          }
          continue;
        }

        const activeDeadline = unwinding ? finallyDeadline : deadline;
        if (outcome.kind === "yieldHostCall") {
          await this.emitHostSchedules(outcome.hostSchedules);
          if (isCancelled?.()) {
            activeRunId = undefined;
            return [];
          }
          const fnEntry = this.hostFns.get(outcome.hostFnId);
          if (!fnEntry) {
            outcome = this.wasmSession.resume_with_error(
              "E-UNKNOWN-HOST-FN",
              `Unknown hostFnId ${outcome.hostFnId}`,
              runId,
            ) as StepOutcome;
            continue;
          }
          const t0 = hasObserver ? performance.now() : 0;
          if (hasObserver) {
            onCrossing({
              kind: "start",
              op: fnEntry.name,
              capName: fnEntry.capName,
              hostFnId: fnEntry.hostFnId,
            });
          }
          const stampBox: HostFnStampBox = {
            ...(outcome.site === undefined ? {} : { site: outcome.site }),
            ...(outcome.rootSite === undefined ? {} : { rootSite: outcome.rootSite }),
            ...(outcome.branchTrack === undefined || outcome.branchTrack.length === 0
              ? {}
              : { branchTrack: outcome.branchTrack }),
            ...(outcome.argAttested === undefined || outcome.argAttested.length === 0
              ? {}
              : { argAttested: outcome.argAttested }),
            ...(parentTraceInv === undefined ? {} : { parentTraceInv }),
          };
          let encoded: { value: unknown; ext: { typeName: string; payload: unknown } | null };
          try {
            const decodedArgs = fnEntry.isRemote
              ? outcome.args.map(unwrapKeywordWireDeep)
              : !fnEntry.isRosetta
                ? outcome.args.map((arg) =>
                    decodeBoxedWireValue(
                      arg,
                      this.slab,
                      this.extensionsByName,
                      this.runCtx,
                      new Map(),
                      this.callableInvoker,
                    ),
                  )
                : outcome.args.map((arg) =>
                    decodeValueFromWasm(
                      arg,
                      this.slab,
                      this.extensionsByName,
                      true,
                      this.callableInvoker,
                      this.strictMembrane && fnEntry.isRosetta,
                    ),
                  );
            const rawResult = await raceExecBound(
              fnEntry.invoke(decodedArgs, stampBox),
              signal,
              activeDeadline,
              budgetMs,
              unwinding,
            );
            if (isCancelled?.()) {
              activeRunId = undefined;
              return [];
            }
            encoded =
              fnEntry.voidOut && rawResult === undefined
                ? { value: { __void: true }, ext: null }
                : encodeValueForWasm(
                    rawResult,
                    this.slab,
                    this.extensionsByName,
                    stampBox.internObjects ?? fnEntry.isRosetta,
                    this,
                  );
          } catch (error) {
            if (isCancelled?.()) {
              activeRunId = undefined;
              return [];
            }
            if (error instanceof ReplayDivergenceError || error instanceof ReplayScopeError) {
              if (hasObserver) {
                onCrossing({
                  kind: "reject",
                  op: fnEntry.name,
                  capName: fnEntry.capName,
                  hostFnId: fnEntry.hostFnId,
                  durationMs: performance.now() - t0,
                });
              }
              this.wasmSession.abortActive("E-REPLAY-ERROR", error.message, false, runId);
              activeRunId = undefined;
              throw error;
            }
            if (error instanceof ExecBoundRejected) {
              if (hasObserver) {
                onCrossing({
                  kind: "reject",
                  op: fnEntry.name,
                  capName: fnEntry.capName,
                  hostFnId: fnEntry.hostFnId,
                  durationMs: performance.now() - t0,
                });
              }
              if (triggerBound(error.hit, runId)) {
                activeRunId = undefined;
                throw terminalBound!.error;
              }
              continue;
            }
            if (hasObserver) {
              onCrossing({
                kind: "reject",
                op: fnEntry.name,
                capName: fnEntry.capName,
                hostFnId: fnEntry.hostFnId,
                durationMs: performance.now() - t0,
              });
            }
            const { code: errCode, message } = parseErrorCodeAndMessage(error);
            lastHostError = { error, message };
            outcome = this.wasmSession.resume_with_error(errCode, message, runId) as StepOutcome;
            continue;
          }
          if (hasObserver) {
            onCrossing({
              kind: "resolve",
              op: fnEntry.name,
              capName: fnEntry.capName,
              hostFnId: fnEntry.hostFnId,
              durationMs: performance.now() - t0,
            });
          }
          outcome = this.wasmSession.resume_with_value(
            encoded.value,
            encoded.ext,
            stampBox.stampId ?? null,
            runId,
            stampBox.attested ?? null,
          ) as StepOutcome;
        } else if (outcome.kind === "yieldHostProcCall") {
          const { realmId, handleId, args } = outcome;
          try {
            let rawResult: unknown;
            if (realmId === this.slab.realmId) {
              const fn = this.slab.resolve(handleId);
              if (typeof fn !== "function") {
                throw new TypeError(
                  `HostProc handle ${realmId}:${handleId} is not callable (got ${typeof fn})`,
                );
              }
              const decodedArgs = args.map((arg) =>
                decodeValueFromWasm(arg, this.slab, this.extensionsByName, true, this.callableInvoker),
              );
              rawResult = await raceExecBound(
                applyMembraneClosure(this.runCtx, () => (fn as (...a: unknown[]) => unknown)(...decodedArgs)),
                signal,
                activeDeadline,
                budgetMs,
                unwinding,
              );
            } else if (this.invokeRemoteHostProc) {
              rawResult = await raceExecBound(
                applyMembraneClosure(this.runCtx, () => this.invokeRemoteHostProc!(realmId, handleId, args)),
                signal,
                activeDeadline,
                budgetMs,
                unwinding,
              );
            } else {
              throw new Error(
                `Cross-realm HostProc call for realmId=${realmId}, handleId=${handleId} has no invokeRemoteHostProc handler`,
              );
            }
            if (isCancelled?.()) {
              activeRunId = undefined;
              return [];
            }
            const encoded = encodeValueForWasm(rawResult, this.slab, this.extensionsByName, true, this);
            outcome = this.wasmSession.resume_with_value(encoded.value, encoded.ext, null, runId) as StepOutcome;
          } catch (error) {
            if (isCancelled?.()) {
              activeRunId = undefined;
              return [];
            }
            if (error instanceof ExecBoundRejected) {
              if (triggerBound(error.hit, runId)) {
                activeRunId = undefined;
                throw terminalBound!.error;
              }
              continue;
            }
            const { code: errCode, message } = parseErrorCodeAndMessage(error);
            lastHostError = { error, message };
            outcome = this.wasmSession.resume_with_error(errCode, message, runId) as StepOutcome;
          }
        } else if (outcome.kind === "yieldReadFieldsBatch") {
          const { handle, keys: requestedKeys } = outcome;
          try {
            const entries: [string, unknown][] = [];
            if (handle.realmId === this.slab.realmId) {
              const target = this.slab.resolve(handle.handleId);
              const isObj = typeof target === "object" && target !== null;
              const lookup = isObj
                ? ((target as Record<PropertyKey, unknown>)[Symbol.for("arrival/opaque-lookup")] as
                    | { get?: (k: string) => unknown; has?: (k: string) => boolean; keys?: () => readonly string[] }
                    | undefined)
                : undefined;
              const hasLookup = typeof lookup === "object" && lookup !== null;
              if (isObj && isMarkedInteropPrivate(target) && !hasLookup) {
                const label = target.constructor?.name ?? "opaque";
                throw new TypeError(`cannot read fields on opaque handle #<${label}>`);
              }
              const keysToRead: readonly string[] =
                requestedKeys !== null
                  ? requestedKeys
                  : hasLookup && typeof lookup.keys === "function"
                    ? [...lookup.keys()]
                    : isObj
                      ? Object.keys(target)
                      : [];
              for (const k of keysToRead) {
                if (BATCH_BLOCKED_KEYS.has(k)) continue;
                if (target instanceof Error && k === "stack") continue;
                if (requestedKeys !== null) {
                  const exists =
                    hasLookup && typeof lookup.has === "function"
                      ? Boolean(lookup.has(k))
                      : isObj && accessHas(target, k);
                  if (!exists) continue;
                }
                let fieldValue: unknown;
                try {
                  fieldValue = applyMembraneClosure(this.runCtx, () => this.slab.readField(handle.handleId, k));
                } catch (error) {
                  if (error instanceof InteropAccessError && error.message.includes("blocked at interop boundary")) {
                    continue;
                  }
                  throw error;
                }
                if (typeof fieldValue === "function" && isObj) {
                  fieldValue = (fieldValue as (...args: unknown[]) => unknown).bind(target);
                }
                entries.push([k, encodePlainOrHandle(fieldValue, this.slab, this.extensionsByName, true, this)]);
              }
            } else if (this.readRemoteField) {
              const keysToRead: readonly string[] =
                requestedKeys !== null
                  ? requestedKeys
                  : ((await raceExecBound(
                      applyMembraneClosure(this.runCtx, () =>
                        this.readRemoteField!(handle.realmId, handle.handleId, "\0__keys__"),
                      ),
                      signal,
                      activeDeadline,
                      budgetMs,
                      unwinding,
                    )) as string[]);
              for (const k of keysToRead) {
                if (BATCH_BLOCKED_KEYS.has(k)) continue;
                if (requestedKeys !== null) {
                  const exists = await raceExecBound(
                    applyMembraneClosure(this.runCtx, () =>
                      this.readRemoteField!(handle.realmId, handle.handleId, `\0__has__:${k}`),
                    ),
                    signal,
                    activeDeadline,
                    budgetMs,
                    unwinding,
                  );
                  if (!exists) continue;
                }
                const fieldValue = await raceExecBound(
                  applyMembraneClosure(this.runCtx, () =>
                    this.readRemoteField!(handle.realmId, handle.handleId, k),
                  ),
                  signal,
                  activeDeadline,
                  budgetMs,
                  unwinding,
                );
                entries.push([k, encodePlainOrHandle(fieldValue, this.slab, this.extensionsByName, true, this)]);
              }
            } else {
              throw new Error(
                `Cross-realm batch field read for realmId=${handle.realmId}, handleId=${handle.handleId} has no readRemoteField handler`,
              );
            }
            if (isCancelled?.()) {
              activeRunId = undefined;
              return [];
            }
            outcome = this.wasmSession.resume_with_value(
              { __batchFields: entries },
              null,
              null,
              runId,
            ) as StepOutcome;
          } catch (error) {
            if (isCancelled?.()) {
              activeRunId = undefined;
              return [];
            }
            if (error instanceof ExecBoundRejected) {
              if (triggerBound(error.hit, runId)) {
                activeRunId = undefined;
                throw terminalBound!.error;
              }
              continue;
            }
            const { code: errCode, message } = parseErrorCodeAndMessage(error);
            lastHostError = { error, message };
            outcome = this.wasmSession.resume_with_error(errCode, message, runId) as StepOutcome;
          }
        } else if (outcome.kind === "yieldReadMultiFieldsBatch") {
          const { handles, keys: requestedKeys } = outcome;
          try {
            const allBatches: [string, unknown][][] = new Array(handles.length);
            for (let hi = 0; hi < handles.length; hi++) {
              const handle = handles[hi]!;
              const entries: [string, unknown][] = [];
              if (handle.realmId === this.slab.realmId) {
                const target = this.slab.resolve(handle.handleId);
                const isObj = typeof target === "object" && target !== null;
                const lookup = isObj
                  ? ((target as Record<PropertyKey, unknown>)[Symbol.for("arrival/opaque-lookup")] as
                      | { get?: (k: string) => unknown; has?: (k: string) => boolean; keys?: () => readonly string[] }
                      | undefined)
                  : undefined;
                const hasLookup = typeof lookup === "object" && lookup !== null;
                if (isObj && isMarkedInteropPrivate(target) && !hasLookup) {
                  const label = target.constructor?.name ?? "opaque";
                  throw new TypeError(`cannot read fields on opaque handle #<${label}>`);
                }
                const keysToRead: readonly string[] =
                  requestedKeys !== null
                    ? requestedKeys
                    : hasLookup && typeof lookup.keys === "function"
                      ? [...lookup.keys()]
                      : isObj
                        ? Object.keys(target)
                        : [];
                for (const k of keysToRead) {
                  if (BATCH_BLOCKED_KEYS.has(k)) continue;
                  if (target instanceof Error && k === "stack") continue;
                  if (requestedKeys !== null) {
                    const exists =
                      hasLookup && typeof lookup.has === "function"
                        ? Boolean(lookup.has(k))
                        : isObj && accessHas(target, k);
                    if (!exists) continue;
                  }
                  let fieldValue: unknown;
                  try {
                    fieldValue = applyMembraneClosure(this.runCtx, () => this.slab.readField(handle.handleId, k));
                  } catch (error) {
                    if (error instanceof InteropAccessError && error.message.includes("blocked at interop boundary")) {
                      continue;
                    }
                    throw error;
                  }
                  if (typeof fieldValue === "function" && isObj) {
                    fieldValue = (fieldValue as (...args: unknown[]) => unknown).bind(target);
                  }
                  entries.push([k, encodePlainOrHandle(fieldValue, this.slab, this.extensionsByName, true, this)]);
                }
              } else if (this.readRemoteField) {
                const keysToRead: readonly string[] =
                  requestedKeys !== null
                    ? requestedKeys
                    : ((await raceExecBound(
                        applyMembraneClosure(this.runCtx, () =>
                          this.readRemoteField!(handle.realmId, handle.handleId, "\0__keys__"),
                        ),
                        signal,
                        activeDeadline,
                        budgetMs,
                        unwinding,
                      )) as string[]);
                for (const k of keysToRead) {
                  if (BATCH_BLOCKED_KEYS.has(k)) continue;
                  if (requestedKeys !== null) {
                    const exists = await raceExecBound(
                      applyMembraneClosure(this.runCtx, () =>
                        this.readRemoteField!(handle.realmId, handle.handleId, `\0__has__:${k}`),
                      ),
                      signal,
                      activeDeadline,
                      budgetMs,
                      unwinding,
                    );
                    if (!exists) continue;
                  }
                  const fieldValue = await raceExecBound(
                    applyMembraneClosure(this.runCtx, () =>
                      this.readRemoteField!(handle.realmId, handle.handleId, k),
                    ),
                    signal,
                    activeDeadline,
                    budgetMs,
                    unwinding,
                  );
                  entries.push([k, encodePlainOrHandle(fieldValue, this.slab, this.extensionsByName, true, this)]);
                }
              } else {
                throw new Error(
                  `Cross-realm batch field read for realmId=${handle.realmId}, handleId=${handle.handleId} has no readRemoteField handler`,
                );
              }
              allBatches[hi] = entries;
            }
            if (isCancelled?.()) {
              activeRunId = undefined;
              return [];
            }
            outcome = this.wasmSession.resume_with_value(
              { __batchMultiFields: allBatches },
              null,
              null,
              runId,
            ) as StepOutcome;
          } catch (error) {
            if (isCancelled?.()) {
              activeRunId = undefined;
              return [];
            }
            if (error instanceof ExecBoundRejected) {
              if (triggerBound(error.hit, runId)) {
                activeRunId = undefined;
                throw terminalBound!.error;
              }
              continue;
            }
            const { code: errCode, message } = parseErrorCodeAndMessage(error);
            lastHostError = { error, message };
            outcome = this.wasmSession.resume_with_error(errCode, message, runId) as StepOutcome;
          }
        } else {
          const { handle, key } = outcome;
          try {
            let fieldValue: unknown;
            if (handle.realmId === this.slab.realmId) {
              const target = this.slab.resolve(handle.handleId);
              if (typeof target === "object" && target !== null && isMarkedInteropPrivate(target)) {
                const targetRec = target as Record<PropertyKey, unknown>;
                const hasLookup =
                  typeof targetRec[Symbol.for("arrival/opaque-lookup")] === "object" &&
                  targetRec[Symbol.for("arrival/opaque-lookup")] !== null;
                const hasElements = typeof targetRec[Symbol.for("arrival/opaque-elements")] === "function";
                const isElementKey =
                  key === "\0__length__" ||
                  key === "\0__car__" ||
                  key === "\0__cdr__" ||
                  key.startsWith("\0__elements__:") ||
                  key.startsWith("\0__elem__:") ||
                  key.startsWith("\0__vref__:");
                const isLookupKey = key === "\0__keys__" || key.startsWith("\0__has__:") || !key.startsWith("\0__");
                const allowedByProtocol =
                  (isElementKey && hasElements) ||
                  (key.startsWith("\0__has__:") && (hasLookup || hasElements)) ||
                  (isLookupKey && hasLookup);
                if (!allowedByProtocol) {
                  const label = target.constructor?.name ?? "opaque";
                  if (key.startsWith("\0__elements__:")) {
                    const op = key.slice("\0__elements__:".length);
                    throw new TypeError(`${op}: cannot iterate over opaque handle #<${label}>`);
                  }
                  throw new TypeError(`:${key}: cannot access field on opaque handle #<${label}>`);
                }
              }
              if (target instanceof Error && key === "stack") {
                fieldValue = null;
              } else {
                try {
                  fieldValue = applyMembraneClosure(this.runCtx, () => this.slab.readField(handle.handleId, key));
                } catch (error) {
                  if (error instanceof InteropAccessError && error.message.includes("blocked at interop boundary")) {
                    fieldValue = null;
                  } else {
                    throw error;
                  }
                }
                if (typeof fieldValue === "function" && target !== null && typeof target === "object") {
                  fieldValue = (fieldValue as (...args: unknown[]) => unknown).bind(target);
                }
              }
            } else if (this.readRemoteField) {
              fieldValue = await raceExecBound(
                applyMembraneClosure(this.runCtx, () => this.readRemoteField!(handle.realmId, handle.handleId, key)),
                signal,
                activeDeadline,
                budgetMs,
                unwinding,
              );
            } else {
              throw new Error(
                `Cross-realm field read for realmId=${handle.realmId}, handleId=${handle.handleId}, key=${key} has no readRemoteField handler`,
              );
            }
            if (isCancelled?.()) {
              activeRunId = undefined;
              return [];
            }
            const encoded =
              (key === "\0__cdr__" || key.startsWith("\0__elements__:")) && Array.isArray(fieldValue)
                ? {
                    value: {
                      __list: fieldValue.map((el) =>
                        encodePlainOrHandle(el, this.slab, this.extensionsByName, true, this),
                      ),
                    },
                    ext: null,
                  }
                : encodeValueForWasm(fieldValue, this.slab, this.extensionsByName, true, this);
            outcome = this.wasmSession.resume_with_value(encoded.value, encoded.ext, null, runId) as StepOutcome;
          } catch (error) {
            if (isCancelled?.()) {
              activeRunId = undefined;
              return [];
            }
            if (error instanceof ExecBoundRejected) {
              if (triggerBound(error.hit, runId)) {
                activeRunId = undefined;
                throw terminalBound!.error;
              }
              continue;
            }
            const { code: errCode, message } = parseErrorCodeAndMessage(error);
            lastHostError = { error, message };
            outcome = this.wasmSession.resume_with_error(errCode, message, runId) as StepOutcome;
          }
        }
      }
      activeRunId = undefined;
    } finally {
      if (activeRunId !== undefined) {
        try {
          this.wasmSession.abortActive("E-ABORTED", "aborted", false, activeRunId);
        } catch {
          // Run may already have completed or been aborted.
        }
      }
    }

    if (terminalBound !== undefined) {
      throw terminalBound.error;
    }

    if (outcome.kind === "error") {
      const errPayload = outcome.error;
      const attachOffending = (err: Error): Error => {
        if (errPayload.offendingValue !== undefined) {
          const decoded = decodeBoxedWireValue(
            errPayload.offendingValue,
            this.slab,
            this.extensionsByName,
            this.runCtx,
            new Map(),
            this.callableInvoker,
          );
          attachOffendingValue(err, decoded);
        }
        return err;
      };
      if (lastHostError !== undefined && errPayload.message === lastHostError.message) {
        if (errPayload.code === "E-HOST-ERROR") {
          throw lastHostError.error;
        }
        const wrapped = attachOffending(rustErrorToArrivalError(errPayload, sourceCode));
        (wrapped as { cause?: unknown }).cause = lastHostError.error;
        throw wrapped;
      }
      throw attachOffending(rustErrorToArrivalError(errPayload, sourceCode));
    }
    await this.emitHostSchedules(outcome.hostSchedules);
    return outcome.values;
  }

  private applyProvWireOpts(wireOpts: Record<string, unknown>, opts: ExecOptions, activeTap?: EvalTap): void {
    const hasEvalTrace = activeTap instanceof EvalTrace;
    const propagateProv = Boolean(
      this.runCtx.eagerStamps || this.runCtx.silent || this.runCtx.playback !== undefined || hasEvalTrace,
    );
    const wantsEmitMeta =
      (this.runCtx.emission !== undefined && !this.runCtx.silent) ||
      this.runCtx.playback !== undefined ||
      this.runCtx.resourcePaths !== undefined ||
      this.runCtx.effects !== undefined ||
      this.runCtx.reads !== undefined ||
      hasEvalTrace;
    if (propagateProv && opts.provArmed === undefined) {
      wireOpts.provArmed = true;
    }
    if (wantsEmitMeta) {
      wireOpts.emitMeta = true;
    }
    if ((propagateProv || wantsEmitMeta) && opts.includeProv === undefined && opts.boxedResults) {
      wireOpts.includeProv = true;
    }
  }

  private async runTrampoline(code: string, opts: ExecOptions = {}): Promise<unknown[]> {
    this.assertAlive();
    const { wireOpts, onCrossing, tap, signal, budgetMs } = splitExecWireOpts(opts);
    const activeTap = tap ?? this.runCtx.observation.tap ?? this.tap;
    this.applyProvWireOpts(wireOpts, opts, activeTap);
    const traceCap =
      activeTap instanceof EvalTrace && Number.isFinite(activeTap.maxEntries) ? activeTap.maxEntries : undefined;
    if (traceCap !== undefined && wireOpts.sliceSteps === undefined) {
      wireOpts.sliceSteps = Math.max(100, traceCap * 2);
    }
    const effectiveSliceSteps = typeof wireOpts.sliceSteps === "number" ? wireOpts.sliceSteps : undefined;
    const deadline = checkPreflightBound(signal, budgetMs);
    if (activeTap instanceof EvalTrace) {
      activeTap.beginRun();
      try {
        const topForms = parseProgramViaWasm(code, undefined, Boolean(opts.strict));
        for (const form of topForms) {
          if (
            form instanceof APair &&
            form.car instanceof ASymbol &&
            (form.car.valueOf() === "define" || form.car.valueOf() === "define/overridable")
          ) {
            const inv = activeTap.enter(form, null);
            if (inv !== undefined) {
              activeTap.exit(inv, { value: theVoid });
            }
          }
        }
      } catch {
        // Malformed source will surface through Rust's reader error path below.
      }
    }
    const obsToken = this.runCtx.observation.arm(activeTap, this.runCtx.observation.nodeFilter);
    try {
      const runReads = this.runCtx.reads;
      const checkReadsAfterForm = (): void => {
        if (
          runReads !== undefined &&
          this.runCtx.effects !== undefined &&
          this.runCtx.cache?.mode !== "replay"
        ) {
          checkReadWriteGuard(this.runCtx.effects.entries, runReads.tracker.log, runReads.writeSetOf);
        }
      };
      const runOnce = async (source: string): Promise<unknown[]> => {
        const outcome = this.wasmSession.start_exec(source, wireOpts) as StepOutcome;
        return this.driveOutcome(outcome, source, onCrossing, signal, deadline, budgetMs, traceCap, effectiveSliceSteps);
      };
      if (runReads === undefined) {
        return await runOnce(code);
      }
      const formSources = splitTopLevelFormSources(code, Boolean(opts.strict));
      if (formSources === undefined) {
        const values = await runReads.tracker.region(() => runOnce(code));
        checkReadsAfterForm();
        return values;
      }
      const results: unknown[] = [];
      for (const formSource of formSources) {
        const formValues = await runReads.tracker.region(() => runOnce(formSource));
        if (opts.perFormResults) {
          results.push(...formValues);
        } else {
          results.length = 0;
          results.push(...formValues);
        }
        checkReadsAfterForm();
      }
      return results;
    } finally {
      this.runCtx.observation.disarm(obsToken);
    }
  }

  /** Evaluate Scheme source directly inside the session's active turn frame (standalone or re-entrant inside a suspended host call) so top-level defines and macros spill into the caller. */
  async execInFrame(code: string, opts: ExecOptions = {}): Promise<unknown[]> {
    this.assertAlive();
    const { wireOpts, onCrossing, tap, signal, budgetMs } = splitExecWireOpts(opts);
    const activeTap = tap ?? this.runCtx.observation.tap ?? this.tap;
    this.applyProvWireOpts(wireOpts, opts, activeTap);
    const traceCap =
      activeTap instanceof EvalTrace && Number.isFinite(activeTap.maxEntries) ? activeTap.maxEntries : undefined;
    if (traceCap !== undefined && wireOpts.sliceSteps === undefined) {
      wireOpts.sliceSteps = Math.max(100, traceCap * 2);
    }
    const effectiveSliceSteps = typeof wireOpts.sliceSteps === "number" ? wireOpts.sliceSteps : undefined;
    const deadline = checkPreflightBound(signal, budgetMs);
    const obsToken = this.runCtx.observation.arm(activeTap, this.runCtx.observation.nodeFilter);
    try {
      const outcome = this.wasmSession.startExecInFrame(code, wireOpts) as StepOutcome;
      const rawValues = await this.driveOutcome(
        outcome,
        code,
        onCrossing,
        signal,
        deadline,
        budgetMs,
        traceCap,
        effectiveSliceSteps,
      );
      if (opts.boxedResults) {
        return rawValues.map((v) =>
          decodeBoxedWireValue(v, this.slab, this.extensionsByName, this.runCtx, new Map(), this.callableInvoker),
        );
      }
      return rawValues.map((v) =>
        decodeValueFromWasm(v, this.slab, this.extensionsByName, false, this.callableInvoker),
      );
    } finally {
      this.runCtx.observation.disarm(obsToken);
    }
  }

  private async invokeDirectHostFn(hostFnId: number, args: unknown[]): Promise<unknown> {
    if (this.disposed) {
      throw new RunDisposedError();
    }
    const fnEntry = this.hostFns.get(hostFnId);
    if (!fnEntry) {
      throw new Error(`Unknown hostFnId ${hostFnId}`);
    }
    const raw = await fnEntry.invoke(args);
    return raw instanceof AValue ? raw["arrival/toJS"]() : raw;
  }

  /** Invoke an exported Scheme callable returning raw wire output (for Worker RPC). */
  async invokeSchemeCallableWire(
    handleId: number,
    args: unknown[],
    opts?: { readonly hostCallBudget?: number },
  ): Promise<unknown> {
    if (this.disposed) {
      throw new RunDisposedError();
    }
    const encodedArgs = args.map((arg) => {
      const encoded = encodeValueForWasm(arg, this.slab, this.extensionsByName, true, this);
      return encoded.ext ? { value: encoded.value, ext: encoded.ext } : encoded.value;
    });
    const signal = this.exportSignal;
    const sliceSteps = signal !== undefined ? DEFAULT_SLICE_STEPS : undefined;
    const outcome = this.wasmSession.startCallCallable(handleId, encodedArgs, {
      perFormResults: false,
      ...(sliceSteps === undefined ? {} : { sliceSteps }),
      ...(opts?.hostCallBudget === undefined ? {} : { hostCallBudget: opts.hostCallBudget }),
    }) as StepOutcome;
    const values = await this.driveOutcome(outcome, undefined, undefined, signal);
    return values.length > 0 ? values[0] : undefined;
  }

  /** Invoke an exported Scheme callable directly from JS, preserving `===` object identity. */
  async invokeSchemeCallable(handleId: number, args: unknown[]): Promise<unknown> {
    const raw = await this.invokeSchemeCallableWire(handleId, args);
    return decodeValueFromWasm(raw, this.slab, this.extensionsByName, false, this.callableInvoker);
  }

  /** Invoke an exported Scheme callable directly from JS and decode the result as a boxed `SchemeValue`. */
  async invokeSchemeCallableBoxed(handleId: number, args: unknown[]): Promise<unknown> {
    const raw = await this.invokeSchemeCallableWire(handleId, args);
    return applyMembraneClosure(this.runCtx, () =>
      decodeBoxedWireValue(raw, this.slab, this.extensionsByName, this.runCtx, new Map(), this.callableInvoker),
    );
  }

  /** Execute Scheme source and return plain JS values (with local `HostHandle`s resolved to `===` objects). */
  async exec(code: string, opts?: ExecOptions): Promise<unknown[]> {
    const rawValues = await this.runTrampoline(code, opts);
    return rawValues.map((v) =>
      applyMembraneClosure(this.runCtx, () =>
        decodeValueFromWasm(v, this.slab, this.extensionsByName, false, this.callableInvoker),
      ),
    );
  }

  /** Execute Scheme source and return boxed values with registered `ValueExtension` facades materialized. */
  async execState(code: string, opts?: ExecOptions): Promise<unknown[]> {
    const rawValues = await this.runTrampoline(code, opts);
    if (opts?.boxedResults) {
      return rawValues.map((v) =>
        applyMembraneClosure(this.runCtx, () =>
          decodeBoxedWireValue(v, this.slab, this.extensionsByName, this.runCtx, new Map(), this.callableInvoker),
        ),
      );
    }
    return rawValues.map((v) =>
      applyMembraneClosure(this.runCtx, () =>
        decodeValueFromWasm(v, this.slab, this.extensionsByName, true, this.callableInvoker),
      ),
    );
  }

  /** Raw wire execution for Worker/SharedWorker RPC (preserves foreign `HostHandle`s and `{ value, ext }` envelopes). */
  async execWire(code: string, opts?: ExecOptions): Promise<unknown[]> {
    return this.runTrampoline(code, opts);
  }

  exportSigmaJson(): string {
    this.assertAlive();
    return this.wasmSession.export_sigma_json();
  }

  importSigmaJson(json: string): void {
    this.assertAlive();
    this.wasmSession.import_sigma_json(json);
  }

  /** Evaluate a closed pure wire lambda hermetically in a disposable `WireScratchArena` with zero `SigmaStore` emission. */
  async hermeticApplyWire(
    wireExpr: string,
    ingress: Record<string, unknown>,
    opts?: { boxedResults?: boolean },
  ): Promise<unknown> {
    this.assertAlive();
    const encodedIngress: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(ingress)) {
      const enc = encodeValueForWasm(v, this.slab, this.extensionsByName, false, this);
      encodedIngress[k] = enc.ext ? { value: enc.value, ext: enc.ext } : enc.value;
    }
    const raw = this.wasmSession.hermeticApplyWire(wireExpr, encodedIngress, opts ?? {});
    if (opts?.boxedResults) {
      return decodeBoxedWireValue(raw, this.slab, this.extensionsByName, this.runCtx, new Map(), this.callableInvoker);
    }
    return decodeValueFromWasm(raw, this.slab, this.extensionsByName, true, this.callableInvoker);
  }

  /** Execute `source` in `playback -> live` resume mode against `SigmaStore` for `regionId`, invoking TS capabilities only on playback misses and committing new mints back into `SigmaStore`. */
  async resumeExec(source: string, regionId: string, opts: ExecOptions = {}): Promise<ReplayOutcome> {
    this.assertAlive();
    const { onCrossing: onCrossingOpt, ...rest } = opts;
    const wireOpts: Record<string, unknown> = {};
    for (const [k, v] of Object.entries(rest)) {
      if (v !== undefined) wireOpts[k] = v;
    }
    const onCrossing = onCrossingOpt ?? this.onCrossing;
    const hasObserver = onCrossing !== undefined;
    let outcome = this.wasmSession.startResumeExec(source, regionId, wireOpts) as ResumeStepOutcome;
    let lastHostError: { readonly error: unknown; readonly message: string } | undefined;

    while (outcome.kind === "yieldLiveHostCall") {
      const fnEntry = this.hostFns.get(outcome.hostFnId);
      if (!fnEntry) {
        outcome = this.wasmSession.commitResumeLiveError(
          "E-UNKNOWN-HOST-FN",
          `Unknown hostFnId ${outcome.hostFnId}`,
        ) as ResumeStepOutcome;
        continue;
      }
      const t0 = hasObserver ? performance.now() : 0;
      if (hasObserver) {
        onCrossing({
          kind: "start",
          op: fnEntry.name,
          capName: fnEntry.capName,
          hostFnId: fnEntry.hostFnId,
        });
      }
      let encoded: { value: unknown; ext: { typeName: string; payload: unknown } | null };
      let stampIds: Uint32Array | undefined;
      try {
        const decodedArgs = fnEntry.isRemote
          ? outcome.args.map(unwrapKeywordWireDeep)
          : outcome.args.map((arg) =>
              decodeValueFromWasm(
                arg,
                this.slab,
                this.extensionsByName,
                true,
                this.callableInvoker,
                this.strictMembrane && fnEntry.isRosetta,
              ),
            );
        const rawResult = await fnEntry.invoke(decodedArgs);
        if (rawResult instanceof AValue && rawResult.provenance.size > 0) {
          stampIds = Uint32Array.from(rawResult.provenance);
        }
        encoded =
          fnEntry.voidOut && rawResult === undefined
            ? { value: { __void: true }, ext: null }
            : encodeValueForWasm(rawResult, this.slab, this.extensionsByName, fnEntry.isRosetta, this);
      } catch (error) {
        if (hasObserver) {
          onCrossing({
            kind: "reject",
            op: fnEntry.name,
            capName: fnEntry.capName,
            hostFnId: fnEntry.hostFnId,
            durationMs: performance.now() - t0,
          });
        }
        const { code: errCode, message } = parseErrorCodeAndMessage(error);
        if (errCode === "E-HOST-ERROR") {
          lastHostError = { error, message };
        }
        outcome = this.wasmSession.commitResumeLiveError(errCode, message) as ResumeStepOutcome;
        continue;
      }
      if (hasObserver) {
        onCrossing({
          kind: "resolve",
          op: fnEntry.name,
          capName: fnEntry.capName,
          hostFnId: fnEntry.hostFnId,
          durationMs: performance.now() - t0,
        });
      }
      const commitPayload = encoded.ext ? { value: encoded.value, ext: encoded.ext } : encoded.value;
      outcome = this.wasmSession.commitResumeLiveCall(commitPayload, stampIds) as ResumeStepOutcome;
    }

    if (outcome.kind === "error") {
      if (
        lastHostError !== undefined &&
        outcome.error.code === "E-HOST-ERROR" &&
        outcome.error.message === lastHostError.message
      ) {
        throw lastHostError.error;
      }
      throw rustErrorToArrivalError(outcome.error, source);
    }

    const decodedValues = opts.boxedResults
      ? outcome.values.map((v) =>
          decodeBoxedWireValue(v, this.slab, this.extensionsByName, this.runCtx, new Map(), this.callableInvoker),
        )
      : outcome.values.map((v) =>
          decodeValueFromWasm(v, this.slab, this.extensionsByName, true, this.callableInvoker),
        );

    return {
      values: decodedValues,
      extDegraded: outcome.extDegraded,
      degradedExtensions: outcome.degradedExtensions,
      replayedCount: outcome.replayedCount,
      liveCount: outcome.liveCount,
    };
  }

  replayFromSigma(
    code: string,
    regionId: string,
    opts?: { boxedResults?: boolean; includeProv?: boolean },
  ): ReplayOutcome {
    this.assertAlive();
    const raw = this.wasmSession.replay_from_sigma(code, regionId, opts ?? {}) as ReplayOutcome;
    const values = opts?.boxedResults
      ? raw.values.map((v) =>
          decodeBoxedWireValue(v, this.slab, this.extensionsByName, this.runCtx, new Map(), this.callableInvoker),
        )
      : raw.values.map((v) =>
          decodeValueFromWasm(v, this.slab, this.extensionsByName, true, this.callableInvoker),
        );
    return {
      ...raw,
      values,
    };
  }

  /** Raw wire replay for Worker/SharedWorker RPC (preserves `{ value, ext }` envelopes). */
  replayFromSigmaWire(
    code: string,
    regionId: string,
    opts?: { boxedResults?: boolean; includeProv?: boolean },
  ): ReplayOutcome {
    this.assertAlive();
    return this.wasmSession.replay_from_sigma(code, regionId, opts ?? {}) as ReplayOutcome;
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    if (rustExecInFrameByRunCtx.get(this.runCtx) === this.execInFrameEntry) {
      rustExecInFrameByRunCtx.delete(this.runCtx);
    }
    for (const bag of this.resourceDisposables) {
      if (this.disposedResources.has(bag)) continue;
      this.disposedResources.add(bag);
      const d = bag as { dispose?: () => unknown };
      if (typeof d.dispose === "function") {
        void Promise.resolve()
          .then(() => d.dispose!())
          .catch(() => {});
      }
    }
    this.resourceDisposables.clear();
    this.capabilityResources.clear();
    if (this.ownRunCtx) {
      void disposeRunContext(this.runCtx).catch(() => {});
    }
    this.wasmSession.dispose();
    this.wasmSession.free();
    this.slab.dispose();
  }

  async disposeAsync(): Promise<void> {
    if (this.disposed) return;
    this.disposed = true;
    if (rustExecInFrameByRunCtx.get(this.runCtx) === this.execInFrameEntry) {
      rustExecInFrameByRunCtx.delete(this.runCtx);
    }
    const tasks: Promise<unknown>[] = [];
    for (const bag of this.resourceDisposables) {
      if (this.disposedResources.has(bag)) continue;
      this.disposedResources.add(bag);
      const d = bag as { dispose?: () => unknown };
      if (typeof d.dispose === "function") {
        tasks.push(Promise.resolve().then(() => d.dispose!()));
      }
    }
    this.resourceDisposables.clear();
    this.capabilityResources.clear();
    if (this.ownRunCtx) {
      tasks.push(disposeRunContext(this.runCtx));
    }
    this.wasmSession.dispose();
    this.wasmSession.free();
    this.slab.dispose();
    await Promise.allSettled(tasks);
  }

  /** Look up a lexical binding in the session's live Wasm scope and decode it as a boxed `SchemeValue`. */
  lookupBinding(name: string): SchemeValue | undefined {
    if (this.disposed) return undefined;
    const raw = this.wasmSession.lookupBindingBoxed(name);
    if (raw === null || raw === undefined) return undefined;
    return decodeBoxedWireValue(raw, this.slab, this.extensionsByName, this.runCtx, new Map(), this.callableInvoker);
  }

  /** Rebind this session to a new `RunContext` (e.g., when a persistent `LexicalScope`
   *  moves from a throwaway fold-replay run to its live run while preserving Rust bindings). */
  setRunCtx(nextRunCtx: RunContext): void {
    if (this.runCtx === nextRunCtx) return;
    this.runCtx = nextRunCtx;
    this.capabilityResources.clear();
    sessionRunCtxByOwner.set(this, nextRunCtx);
    rustExecInFrameByRunCtx.set(nextRunCtx, this.execInFrameEntry);
  }

  [Symbol.dispose](): void {
    this.dispose();
  }
}
