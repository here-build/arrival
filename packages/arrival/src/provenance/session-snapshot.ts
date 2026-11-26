/**
 * provenance/session-snapshot.ts — Cross-isolate JSON session snapshots and Σ event-sourced recovery.
 *
 * Captures and restores multi-turn `SessionScope` states using only JSON-safe data and
 * defunctionalized `ALambda` AST + captures (`snapshotSession` / `restoreSession`), layered over
 * Σ event logs + `resumeExec` delta replay (`EventSourcedSession`).
 */
import { formatBarSymbol } from "@here.build/arrival-syntax";
import type { EnvCapability } from "../common/capability.js";
import { AmbientRuntime, ResolvingAmbient, type AmbientValue, type EnvWithInternals } from "../env/AmbientRuntime.js";
import { BASE_ROSTER } from "../env/base-roster.js";
import { inferenceEnv } from "../env/inference-env.js";
import { buildVocabulary } from "../env/vocabulary.js";
import { Capabilities } from "../eval/Capabilities.js";
import { sealResolutionChain } from "../eval/CompiledResolutionChain.js";
import { execExpr, execInFrame, parseSync } from "../eval/generator-exec.js";
import { LexicalScope, type SessionScope } from "../eval/LexicalScope.js";
import { Resolver } from "../eval/Resolver.js";
import { AJSObject } from "../membrane/AJSObject.js";
import { toJS } from "../membrane/rosetta.js";
import { disposeRunContext } from "../run/run-lifecycle.js";
import { RunContext } from "../run/RunContext.js";
import { AKernelKeyword } from "../values/AKernelKeyword.js";
import { ABool, schemeFalse, schemeTrue } from "../values/primitives/ABool.js";
import { ABytevector } from "../values/primitives/ABytevector.js";
import { ALambda, DoorProcedure } from "../values/primitives/ACallable.js";
import { ACharacter } from "../values/primitives/ACharacter.js";
import { ADict } from "../values/primitives/ADict.js";
import { AExact } from "../values/primitives/AExact.js";
import { AInexact } from "../values/primitives/AInexact.js";
import { ANativeProcedure } from "../values/primitives/ANativeProcedure.js";
import { ANil, nil } from "../values/primitives/ANil.js";
import { AOpaqueHandle } from "../values/primitives/AOpaqueHandle.js";
import { APair } from "../values/primitives/APair.js";
import { ARosettaProcedure } from "../values/primitives/ARosettaProcedure.js";
import { AString } from "../values/primitives/AString.js";
import { AKeywordSymbol, ASymbol } from "../values/primitives/ASymbol.js";
import { AValue, EMPTY_PROVENANCE } from "../values/primitives/AValue.js";
import { AVector } from "../values/primitives/AVector.js";
import { AVoid, theVoid } from "../values/primitives/AVoid.js";
import type { SchemeValue } from "../values/types.js";
import { is_promise } from "../values/value-guards.js";
import { resumeExec } from "./replay.js";
import { SITE_ID } from "./scope-id.js";
import { writeForm } from "./slice.js";
import type { RegionId } from "./store/ids.js";
import type { SigmaStore } from "./store/sigma.js";
import type { WireframeBuildOptions } from "./wireframe/builder.js";

export class SnapshotError extends Error {
  constructor(
    readonly bindingPath: string,
    readonly detail: string,
  ) {
    super(`session-snapshot (${bindingPath}): ${detail}`);
    this.name = "SnapshotError";
  }
}

export type SnapshotDatum =
  | { readonly kind: "nil"; readonly stamps?: readonly number[] }
  | { readonly kind: "void"; readonly stamps?: readonly number[] }
  | { readonly kind: "boolean"; readonly value: boolean; readonly stamps?: readonly number[] }
  | { readonly kind: "string"; readonly value: string; readonly stamps?: readonly number[] }
  | { readonly kind: "exact"; readonly num: number; readonly denom: number; readonly stamps?: readonly number[] }
  | {
      readonly kind: "inexact";
      readonly value: number | "NaN" | "Infinity" | "-Infinity" | "-0";
      readonly stamps?: readonly number[];
    }
  | { readonly kind: "char"; readonly value: string; readonly stamps?: readonly number[] }
  | {
      readonly kind: "symbol";
      readonly name: string;
      readonly uninterned?: true;
      readonly stamps?: readonly number[];
    }
  | { readonly kind: "keyword"; readonly name: string; readonly stamps?: readonly number[] }
  | {
      readonly kind: "list";
      readonly items: readonly SnapshotDatum[];
      readonly tail?: SnapshotDatum;
      readonly stamps?: readonly number[];
    }
  | {
      readonly kind: "vector";
      readonly items: readonly SnapshotDatum[];
      readonly evalElements?: true;
      readonly stamps?: readonly number[];
    }
  | {
      readonly kind: "dict";
      readonly entries: readonly (readonly [string, SnapshotDatum])[];
      readonly stamps?: readonly number[];
    }
  | { readonly kind: "bytevector"; readonly bytes: readonly number[]; readonly stamps?: readonly number[] }
  | { readonly kind: "regex"; readonly source: string; readonly flags: string }
  | { readonly kind: "lambda-ref"; readonly id: string }
  | { readonly kind: "builtin-ref"; readonly name: string };

export interface SerializedLambda {
  readonly id: string;
  readonly name: string;
  readonly siteId?: string;
  readonly formals: readonly string[];
  readonly rest?: string;
  readonly bodySource: readonly string[];
  readonly selfName?: string;
  readonly captures: Readonly<Record<string, SnapshotDatum>>;
}

export interface SerializedFrame {
  readonly name: string;
  readonly bindings: Readonly<Record<string, SnapshotDatum>>;
}

export interface SessionSnapshot {
  readonly version: 1;
  /** Ordered oldest -> newest (reverse of `AmbientRuntime.__parent__`) so `restoreSession` preserves shadowing. */
  readonly frames: readonly SerializedFrame[];
  readonly lambdas: readonly SerializedLambda[];
  readonly metadata?: Readonly<Record<string, unknown>>;
}

export interface SessionTurnRecord {
  readonly index: number;
  readonly source: string;
  readonly regionId: RegionId;
  readonly result?: unknown;
}

export interface SessionEventLog {
  readonly version: 1;
  readonly turns: readonly SessionTurnRecord[];
  readonly latestSnapshot?: {
    readonly afterTurnIndex: number;
    readonly snapshot: SessionSnapshot;
  };
}

function stampsField(value: AValue): { readonly stamps: readonly number[] } | undefined {
  return value.provenance.size > 0 ? { stamps: [...value.provenance] } : undefined;
}

function provSetOf(stamps: readonly number[] | undefined): ReadonlySet<number> {
  return stamps === undefined || stamps.length === 0 ? EMPTY_PROVENANCE : new Set(stamps);
}

function withStamps(value: SchemeValue, stamps: readonly number[] | undefined): SchemeValue {
  const prov = provSetOf(stamps);
  return prov.size > 0 && value instanceof AValue ? value.withProvenance(prov) : value;
}

function encodeInexact(real: number): number | "NaN" | "Infinity" | "-Infinity" | "-0" {
  if (Number.isNaN(real)) return "NaN";
  if (real === Infinity) return "Infinity";
  if (real === -Infinity) return "-Infinity";
  if (Object.is(real, -0)) return "-0";
  return real;
}

function decodeInexact(raw: number | "NaN" | "Infinity" | "-Infinity" | "-0"): number {
  if (raw === "NaN") return Number.NaN;
  if (raw === "Infinity") return Infinity;
  if (raw === "-Infinity") return -Infinity;
  if (raw === "-0") return -0;
  return raw;
}

function collectLexicalFrames(scope: SessionScope | LexicalScope): AmbientRuntime[] {
  const framesRev: AmbientRuntime[] = [];
  let cur: AmbientRuntime | null = scope.env;
  while (cur !== null) {
    // Glass scopes link down into shared `inferenceEnv` or cloned stdlib roots (`+`/`car`); skip them
    // so only user/session bindings serialize, while `SessionScope` roots remain snapshottable.
    if (cur === inferenceEnv) break;
    if (!scope.isSessionHandle && cur.__parent__ === null && cur.has("+") && cur.has("car")) {
      break;
    }
    framesRev.push(cur);
    cur = cur.__parent__;
  }
  return framesRev.toReversed();
}

export function snapshotSession(
  scope: SessionScope | LexicalScope,
  opts: { readonly metadata?: Readonly<Record<string, unknown>> } = {},
): SessionSnapshot {
  const lambdaIds = new Map<ALambda, string>();
  const lambdas: SerializedLambda[] = [];
  let nextLambdaId = 0;

  const encodeLambda = (fn: ALambda, path: string): SnapshotDatum => {
    // Key on `.origin`: provenance-wrapped refs share identity; missing it breaks cyclic `letrec` dedup.
    const origin = fn.origin;
    const existing = lambdaIds.get(origin);
    if (existing !== undefined) return { kind: "lambda-ref", id: existing };

    const def = origin.defunctionalize();
    if (def === undefined) {
      throw new SnapshotError(path, "lambda has no AST descriptor and cannot be defunctionalized");
    }

    const id = `λ${nextLambdaId++}`;
    // Register before recursing into captures so cyclic `letrec` / mutual recursion terminates.
    lambdaIds.set(origin, id);

    const bodySource = def.bodyAst.map((form) => {
      try {
        return writeForm(form);
      } catch (error) {
        throw new SnapshotError(path, error instanceof Error ? error.message : String(error));
      }
    });

    const captures: Record<string, SnapshotDatum> = {};
    for (const [capName, capValue] of Object.entries(def.captures)) {
      captures[capName] = encodeDatum(capValue, `${path}->capture(${capName})`);
    }

    const lambdaName =
      typeof origin.__name__ === "string" ? origin.__name__ : typeof origin.name === "string" ? origin.name : "lambda";
    lambdas.push({
      id,
      name: lambdaName,
      ...(def.siteId === undefined ? {} : { siteId: def.siteId }),
      formals: [...def.formals],
      ...(def.rest === undefined ? {} : { rest: def.rest }),
      bodySource,
      ...(def.selfName === undefined ? {} : { selfName: def.selfName }),
      captures,
    });
    return { kind: "lambda-ref", id };
  };

  const encodeDatum = (value: unknown, path: string): SnapshotDatum => {
    if (is_promise(value)) {
      throw new SnapshotError(path, "pending promise is not snapshot-serializable");
    }
    if (value instanceof ANil) {
      return { kind: "nil", ...stampsField(value) };
    }
    if (value instanceof AVoid) {
      return { kind: "void", ...stampsField(value) };
    }
    if (value instanceof ABool) {
      return { kind: "boolean", value: value.valueOf(), ...stampsField(value) };
    }
    if (value instanceof AString) {
      return { kind: "string", value: value.valueOf(), ...stampsField(value) };
    }
    if (value instanceof AExact) {
      return { kind: "exact", num: value.num, denom: value.denom, ...stampsField(value) };
    }
    if (value instanceof AInexact) {
      return { kind: "inexact", value: encodeInexact(value.real), ...stampsField(value) };
    }
    if (value instanceof ACharacter) {
      return { kind: "char", value: value.__char__, ...stampsField(value) };
    }
    if (value instanceof AKeywordSymbol) {
      return { kind: "keyword", name: String(value.__name__), ...stampsField(value) };
    }
    if (value instanceof ASymbol) {
      if (typeof value.__name__ === "string") {
        return { kind: "symbol", name: value.__name__, ...stampsField(value) };
      }
      return { kind: "symbol", name: value.toString(), uninterned: true, ...stampsField(value) };
    }
    if (value instanceof APair) {
      const items: SnapshotDatum[] = [];
      const seenPairs = new Set<object>();
      let cur: SchemeValue = value;
      let idx = 0;
      while (cur instanceof APair) {
        if (seenPairs.has(cur)) {
          throw new SnapshotError(path, "cyclic pair datum is not snapshot-serializable");
        }
        seenPairs.add(cur);
        items.push(encodeDatum(cur.car, `${path}[${idx}]`));
        cur = cur.cdr;
        idx += 1;
      }
      if (cur instanceof ANil) {
        return { kind: "list", items, ...stampsField(value) };
      }
      return { kind: "list", items, tail: encodeDatum(cur, `${path}.cdr`), ...stampsField(value) };
    }
    if (value instanceof AVector) {
      const items = value.__vector__.map((el, i) => encodeDatum(el, `${path}[${i}]`));
      return {
        kind: "vector",
        items,
        ...(value.evalElements ? { evalElements: true as const } : {}),
        ...stampsField(value),
      };
    }
    if (value instanceof ADict) {
      const entries: Array<readonly [string, SnapshotDatum]> = [];
      for (const k of value.keys()) {
        const entry = value.get(k);
        if (is_promise(entry)) {
          throw new SnapshotError(`${path}.${k}`, "pending dict cell is not snapshot-serializable");
        }
        entries.push([k, encodeDatum(entry, `${path}.${k}`)]);
      }
      return { kind: "dict", entries, ...stampsField(value) };
    }
    if (value instanceof ABytevector) {
      return { kind: "bytevector", bytes: [...value.__bytevector__], ...stampsField(value) };
    }
    if (value instanceof RegExp) {
      return { kind: "regex", source: value.source, flags: value.flags };
    }
    if (value instanceof ALambda) {
      return encodeLambda(value, path);
    }
    if (value instanceof ARosettaProcedure) {
      if (value.contract !== undefined && typeof value.name === "string" && value.name.length > 0) {
        return { kind: "builtin-ref", name: value.name };
      }
      throw new SnapshotError(path, "host ARosettaProcedure without a declared contract is not snapshot-serializable");
    }
    if (value instanceof ANativeProcedure) {
      // `Resolver.synthesize` creates `c[ad]+r` procedures dynamically without `.contract`.
      if (typeof value.name === "string" && (value.contract !== undefined || /^c[ad]+r$/.test(value.name))) {
        return { kind: "builtin-ref", name: value.name };
      }
      throw new SnapshotError(path, "synthetic ANativeProcedure is not snapshot-serializable");
    }
    if (value instanceof AKernelKeyword) {
      return { kind: "builtin-ref", name: value.name };
    }
    if (value instanceof DoorProcedure) {
      return { kind: "builtin-ref", name: value.door.name };
    }
    if (value instanceof AJSObject || value instanceof AOpaqueHandle) {
      throw new SnapshotError(path, `${value.kind} host handle is not snapshot-serializable`);
    }
    const kindDesc = value instanceof AValue ? value.kind : typeof value;
    throw new SnapshotError(path, `unsupported value kind "${kindDesc}" is not snapshot-serializable`);
  };

  const frames: SerializedFrame[] = [];
  for (const frame of collectLexicalFrames(scope)) {
    const bindings: Record<string, SnapshotDatum> = {};
    for (const key of Object.keys(frame.__env__)) {
      bindings[key] = encodeDatum(frame.__env__[key], `${String(frame.__name__)}.${key}`);
    }
    frames.push({ name: String(frame.__name__), bindings });
  }

  return {
    version: 1,
    frames,
    lambdas,
    ...(opts.metadata === undefined ? {} : { metadata: opts.metadata }),
  };
}

function formatLambdaHeader(formals: readonly string[], rest?: string): string {
  if (formals.length === 0 && rest !== undefined) return formatBarSymbol(rest);
  if (rest !== undefined) return `(${formals.map((f) => formatBarSymbol(f)).join(" ")} . ${formatBarSymbol(rest)})`;
  return `(${formals.map((f) => formatBarSymbol(f)).join(" ")})`;
}

export async function restoreSession(
  snapshot: SessionSnapshot,
  opts: { readonly capabilities?: readonly EnvCapability[]; readonly config?: object } = {},
): Promise<SessionScope> {
  const snapshotVersion: number = snapshot.version;
  if (snapshotVersion !== 1) {
    throw new SnapshotError("snapshot.version", `unsupported snapshot version ${String(snapshotVersion)}`);
  }
  const { capabilities = [], config } = opts;
  const effectiveCapabilities = [...capabilities, ...BASE_ROSTER];
  const evalScheme = (env: unknown, src: unknown): unknown => execInFrame(src as string, env as AmbientRuntime);
  const vocab = await buildVocabulary(effectiveCapabilities, config, evalScheme);
  const chainFrame = AmbientRuntime.root("restore-vocabulary") as EnvWithInternals;
  for (const [k, v] of vocab.map) chainFrame.bind(k, v);
  const chain = sealResolutionChain(chainFrame);
  const caps = new Capabilities(chainFrame, chain);

  const tempRunCtx = new RunContext();
  const rehydratedLambdas = new Map<string, ALambda>();
  const pendingLambdas: Array<{
    readonly ser: SerializedLambda;
    readonly capEnv: EnvWithInternals<ResolvingAmbient>;
    readonly lam: ALambda;
  }> = [];

  try {
    // ── Pass 1: allocate all ALambda shells before cyclic `decodeDatum` resolution & irreversible `capEnv.seal()`. ──
    for (const ser of snapshot.lambdas) {
      const capEnv = ResolvingAmbient.root(`snap-cap-${ser.id}`) as EnvWithInternals<ResolvingAmbient>;
      const header = formatLambdaHeader(ser.formals, ser.rest);
      const lambdaSource = `(lambda ${header} ${ser.bodySource.join(" ")})`;
      const [parsedLambda] = parseSync(lambdaSource);
      if (ser.siteId !== undefined && typeof parsedLambda === "object" && parsedLambda !== null) {
        // `parseSync` omits `[SITE_ID]`; attach non-enumerably before `execExpr` bakes `descriptor.siteId`.
        Object.defineProperty(parsedLambda, SITE_ID, {
          value: ser.siteId,
          writable: true,
          configurable: true,
          enumerable: false,
        });
      }
      const rawLam = await execExpr(parsedLambda!, {
        resolver: new Resolver(capEnv, caps),
        runCtx: tempRunCtx,
      });
      if (!(rawLam instanceof ALambda)) {
        throw new SnapshotError(ser.id, `restored lambda source evaluated to non-lambda "${typeof rawLam}"`);
      }
      rawLam.__name__ = ser.name;
      rehydratedLambdas.set(ser.id, rawLam);
      pendingLambdas.push({ ser, capEnv, lam: rawLam });
    }

    const decodeDatum = (datum: SnapshotDatum, path: string): AmbientValue => {
      switch (datum.kind) {
        case "nil":
          return withStamps(nil, datum.stamps);
        case "void":
          return withStamps(theVoid, datum.stamps);
        case "boolean":
          return withStamps(datum.value ? schemeTrue : schemeFalse, datum.stamps);
        case "string":
          return new AString(datum.value, provSetOf(datum.stamps));
        case "exact":
          return new AExact(datum.num, datum.denom, provSetOf(datum.stamps));
        case "inexact":
          return new AInexact(decodeInexact(datum.value), provSetOf(datum.stamps));
        case "char":
          return new ACharacter(datum.value, provSetOf(datum.stamps));
        case "keyword":
          return new AKeywordSymbol(datum.name, provSetOf(datum.stamps));
        case "symbol": {
          if (datum.uninterned) {
            return new ASymbol(Symbol(datum.name), provSetOf(datum.stamps));
          }
          const base = new ASymbol(datum.name);
          return withStamps(base, datum.stamps);
        }
        case "list": {
          let tail: SchemeValue = datum.tail === undefined ? nil : (decodeDatum(datum.tail, path) as SchemeValue);
          for (let i = datum.items.length - 1; i >= 0; i--) {
            tail = new APair(decodeDatum(datum.items[i]!, `${path}[${i}]`) as SchemeValue, tail);
          }
          return withStamps(tail, datum.stamps);
        }
        case "vector": {
          const vec = new AVector(
            datum.items.map((el, i) => decodeDatum(el, `${path}[${i}]`) as SchemeValue),
            provSetOf(datum.stamps),
          );
          if (datum.evalElements) vec.evalElements = true;
          return vec;
        }
        case "dict": {
          const pairs = datum.entries.map(
            ([k, v]) => [new AString(k), decodeDatum(v, `${path}.${k}`) as SchemeValue] as const,
          );
          return new ADict(pairs, provSetOf(datum.stamps));
        }
        case "bytevector":
          return new ABytevector(datum.bytes, provSetOf(datum.stamps));
        case "regex":
          return new RegExp(datum.source, datum.flags) as unknown as AmbientValue;
        case "lambda-ref": {
          const lam = rehydratedLambdas.get(datum.id);
          if (lam === undefined) {
            throw new SnapshotError(path, `dangling lambda-ref "${datum.id}"`);
          }
          return lam;
        }
        case "builtin-ref": {
          const resolved = caps.lookup(datum.name) ?? new Resolver(chainFrame, caps).synthesize(datum.name);
          if (resolved === undefined) {
            throw new SnapshotError(path, `builtin "${datum.name}" is absent from restored capabilities`);
          }
          return resolved;
        }
      }
    };

    // ── Pass 2: wire cyclic captures + omitted `selfName`, then freeze irreversibly. ──
    for (const { ser, capEnv, lam } of pendingLambdas) {
      for (const [capName, capDatum] of Object.entries(ser.captures)) {
        capEnv.bindOnce(capName, decodeDatum(capDatum, `${ser.id}.${capName}`));
      }
      // `extractCaptures` omits self-references via `selfName`; bind prior to irreversible `seal()`.
      if (ser.selfName !== undefined && !(ser.selfName in ser.captures)) {
        capEnv.bindOnce(ser.selfName, lam);
      }
      capEnv.seal();
    }

    const session = LexicalScope.fresh("restored-session");
    for (const frame of snapshot.frames) {
      const entries = Object.entries(frame.bindings);
      if (entries.length === 0) continue;
      const child = session.env.child(frame.name) as EnvWithInternals<ResolvingAmbient>;
      for (const [name, datum] of entries) {
        child.bindOnce(name, decodeDatum(datum, `${frame.name}.${name}`));
      }
      session._advanceSessionFrame(child);
    }
    return session;
  } finally {
    await disposeRunContext(tempRunCtx);
  }
}

export interface EventSourcedSessionOptions {
  readonly sigma: SigmaStore;
  readonly capabilities?: readonly EnvCapability[];
  readonly config?: object;
  readonly snapshotInterval?: number;
  readonly regionPrefix?: string;
  readonly scope?: SessionScope;
  readonly turns?: readonly SessionTurnRecord[];
  readonly latestSnapshot?: SessionEventLog["latestSnapshot"];
}

export class EventSourcedSession {
  readonly sigma: SigmaStore;
  readonly scope: SessionScope;
  private readonly capabilities: readonly EnvCapability[];
  private readonly config?: object;
  private readonly snapshotInterval: number;
  private readonly regionPrefix: string;
  private readonly _turns: SessionTurnRecord[];
  private _latestSnapshot: SessionEventLog["latestSnapshot"];

  constructor(opts: EventSourcedSessionOptions) {
    this.sigma = opts.sigma;
    this.capabilities = opts.capabilities ?? [];
    this.config = opts.config;
    this.snapshotInterval = opts.snapshotInterval ?? 0;
    this.regionPrefix = opts.regionPrefix ?? "session";
    this.scope = opts.scope ?? LexicalScope.fresh(`${this.regionPrefix}-session`);
    this._turns = opts.turns === undefined ? [] : [...opts.turns];
    this._latestSnapshot = opts.latestSnapshot;
  }

  get turns(): readonly SessionTurnRecord[] {
    return this._turns;
  }

  get latestSnapshot(): SessionEventLog["latestSnapshot"] {
    return this._latestSnapshot;
  }

  async runTurn(
    source: string,
    opts: { readonly wireframe?: WireframeBuildOptions; readonly metadata?: Readonly<Record<string, unknown>> } = {},
  ): Promise<{
    readonly value: unknown;
    readonly regionId: RegionId;
    readonly replayedCount: number;
    readonly liveCount: number;
  }> {
    const index = this._turns.length;
    const regionId = `${this.regionPrefix}-turn-${index}`;
    const res = await resumeExec({
      source,
      sigma: this.sigma,
      regionId,
      capabilities: this.capabilities,
      config: this.config,
      scope: this.scope,
      wireframe: opts.wireframe,
    });
    const value = res.values.length > 0 ? toJS(res.boxed) : undefined;
    this._turns.push({ index, source, regionId, ...(value === undefined ? {} : { result: value }) });
    if (this.snapshotInterval > 0 && this._turns.length % this.snapshotInterval === 0) {
      this.takeSnapshot(opts.metadata);
    }
    return { value, regionId, replayedCount: res.replayedCount, liveCount: res.liveCount };
  }

  takeSnapshot(metadata?: Readonly<Record<string, unknown>>): SessionSnapshot {
    const snapshot = snapshotSession(this.scope, metadata === undefined ? undefined : { metadata });
    this._latestSnapshot = { afterTurnIndex: this._turns.length - 1, snapshot };
    return snapshot;
  }

  exportLog(): SessionEventLog {
    return {
      version: 1,
      turns: [...this._turns],
      ...(this._latestSnapshot === undefined ? {} : { latestSnapshot: this._latestSnapshot }),
    };
  }

  static async recover(
    log: SessionEventLog,
    sigma: SigmaStore,
    opts: {
      readonly capabilities?: readonly EnvCapability[];
      readonly config?: object;
      readonly snapshotInterval?: number;
      readonly regionPrefix?: string;
    } = {},
  ): Promise<EventSourcedSession> {
    const capabilities = opts.capabilities ?? [];
    const regionPrefix = opts.regionPrefix ?? "session";
    const startIndex = log.latestSnapshot === undefined ? 0 : log.latestSnapshot.afterTurnIndex + 1;
    const scope =
      log.latestSnapshot === undefined
        ? LexicalScope.fresh(`${regionPrefix}-session`)
        : await restoreSession(log.latestSnapshot.snapshot, { capabilities, config: opts.config });

    for (let i = startIndex; i < log.turns.length; i++) {
      const turn = log.turns[i]!;
      const res = await resumeExec({
        source: turn.source,
        sigma,
        regionId: turn.regionId,
        capabilities,
        config: opts.config,
        scope,
      });
      if (res.switchedToLive) {
        throw new SnapshotError(`turn[${i}]`, "session recovery demanded live port execution beyond recorded history");
      }
    }

    return new EventSourcedSession({
      sigma,
      capabilities,
      config: opts.config,
      snapshotInterval: opts.snapshotInterval,
      regionPrefix,
      scope,
      turns: log.turns,
      latestSnapshot: log.latestSnapshot,
    });
  }
}
