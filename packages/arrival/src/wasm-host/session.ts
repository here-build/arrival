import type { EnvCapability } from "../common/capability.js";
import { isAliasDef } from "../common/capability-internals.js";
import type { DefineSymbolDef } from "../common/symbols/_bake.js";
import { AKernelKeyword } from "../values/AKernelKeyword.js";
import { DoorProcedure } from "../values/primitives/ACallable.js";
import { ANativeProcedure } from "../values/primitives/ANativeProcedure.js";
import { ARosettaProcedure } from "../values/primitives/ARosettaProcedure.js";
import { AJSObject } from "../membrane/AJSObject.js";
import { AOpaqueHandle } from "../values/primitives/AOpaqueHandle.js";
import { AValue } from "../values/primitives/AValue.js";
import type { WasmEngineSession } from "../../wasm/arrival_engine_wasm.js";
import { getArrivalWasmSync, initArrivalWasm } from "./engine-loader.js";
import { HostSlab, isHostHandleWire } from "./host-slab.js";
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

export interface ExecOptions {
  readonly stepBudget?: number;
  readonly maxSteps?: number;
  readonly provArmed?: boolean;
  readonly strict?: boolean;
  readonly regionId?: string;
  readonly recordSigma?: boolean;
  readonly templateHash?: string;
  readonly regionEpoch?: string;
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
  readonly capabilityConfigs?:
    | ReadonlyMap<EnvCapability, Record<string, unknown>>
    | Record<string, Record<string, unknown>>;
  readonly invokeRemoteHostFn?: (capName: string, fnName: string, args: unknown[]) => Promise<unknown>;
  readonly invokeRemoteHostProc?: (realmId: number, handleId: number, args: unknown[]) => Promise<unknown>;
  readonly readRemoteField?: (realmId: number, handleId: number, key: string) => Promise<unknown>;
}

interface CompiledHostFn {
  readonly hostFnId: number;
  readonly capName: string;
  readonly name: string;
  readonly isRosetta: boolean;
  readonly invoke: (args: unknown[]) => unknown;
}

interface StepOutcomeDone {
  readonly kind: "done";
  readonly values: unknown[];
}

interface StepOutcomeYieldHostCall {
  readonly kind: "yieldHostCall";
  readonly hostFnId: number;
  readonly args: unknown[];
  readonly regionId: number;
  readonly isRosetta: boolean;
}

interface StepOutcomeYieldHostProcCall {
  readonly kind: "yieldHostProcCall";
  readonly realmId: number;
  readonly handleId: number;
  readonly args: unknown[];
}

interface StepOutcomeYieldReadField {
  readonly kind: "yieldReadField";
  readonly handle: { readonly realmId: number; readonly handleId: number; readonly originId: number };
  readonly key: string;
}

interface StepOutcomeError {
  readonly kind: "error";
  readonly error: {
    readonly code: string;
    readonly message: string;
    readonly kind: string;
    readonly span?: readonly [number, number];
    readonly hint?: string;
  };
}

type StepOutcome =
  | StepOutcomeDone
  | StepOutcomeYieldHostCall
  | StepOutcomeYieldHostProcCall
  | StepOutcomeYieldReadField
  | StepOutcomeError;

export class RustEngineError extends Error {
  readonly code: string;
  readonly kind: string;
  readonly span?: readonly [number, number];
  readonly hint?: string;

  constructor(err: StepOutcomeError["error"]) {
    super(`[${err.code}] ${err.message}`);
    this.name = "RustEngineError";
    this.code = err.code;
    this.kind = err.kind;
    this.span = err.span;
    this.hint = err.hint;
  }
}

function isPlainObject(value: object): boolean {
  const proto = Object.getPrototypeOf(value) as object | null;
  return proto === Object.prototype || proto === null;
}

function isBaseRosterCapabilityName(name: string): boolean {
  return name.startsWith("scheme/") || name.startsWith("srfi/") || name === "arrival/core";
}

function makeStubCallCtx(configuration: Record<string, unknown>, resources: unknown): unknown {
  return {
    configuration,
    resources,
  };
}

function resolveCapConfig(
  cap: EnvCapability,
  configs: RustExecSessionOptions["capabilityConfigs"],
): Record<string, unknown> {
  if (!configs) return {};
  if (configs instanceof Map) {
    return configs.get(cap) ?? {};
  }
  return (configs as Record<string, Record<string, unknown>>)[cap.name] ?? {};
}

function isRustNativeOverridableName(name: string): boolean {
  return name === "arrival/overridable" || name === "arrival/schema";
}

function findOverridableParams(
  capabilities: readonly EnvCapability[],
  configs: RustExecSessionOptions["capabilityConfigs"],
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
      const cfg = resolveCapConfig(found, configs);
      const params = cfg.params;
      if (typeof params === "object" && params !== null && !Array.isArray(params)) {
        return params as Record<string, unknown>;
      }
      return {};
    }
  }
  return null;
}

function compileCapabilities(
  capabilities: readonly EnvCapability[],
  remoteCapabilities: readonly RemoteCapabilitySpec[],
  configs: RustExecSessionOptions["capabilityConfigs"],
  invokeRemoteHostFn: RustExecSessionOptions["invokeRemoteHostFn"],
  useNativeOverridable: boolean,
): {
  hostCapsWire: HostCapabilitySpecWire[];
  hostFns: Map<number, CompiledHostFn>;
} {
  const hostCapsWire: HostCapabilitySpecWire[] = [];
  const hostFns = new Map<number, CompiledHostFn>();
  const seen = new Set<EnvCapability>();
  let nextHostFnId = 1;

  const visit = (cap: EnvCapability): void => {
    if (seen.has(cap)) return;
    seen.add(cap);
    if (cap.spec.deps) {
      for (const dep of cap.spec.deps) {
        visit(dep);
      }
    }
    // Base R7RS/SRFI/polyglot capabilities (and native arrival/overridable + arrival/schema
    // when overridableParams is active) are implemented natively inside Rust.
    if (isBaseRosterCapabilityName(cap.name) || (useNativeOverridable && isRustNativeOverridableName(cap.name))) {
      return;
    }

    const preludes: string[] = [];
    const fnSpecs: HostFnSpecWire[] = [];
    const doors: DoorSpecWire[] = [];
    const keywords: string[] = [];
    const cfg = resolveCapConfig(cap, configs);
    const callCtx = makeStubCallCtx(cfg, {});

    if (cap.spec.prelude && !isBaseRosterCapabilityName(cap.name)) {
      preludes.push(cap.spec.prelude);
    }

    const symbols = cap.spec.symbols;
    if (symbols) {
      for (const [key, def] of Object.entries(symbols)) {
        if (isAliasDef(def)) continue;
        if (def instanceof AKernelKeyword) {
          keywords.push(def.name);
          continue;
        }
        if (def instanceof DoorProcedure) {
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
            preludes.push(`(define ${key} ${defineDef.body})`);
            continue;
          }
          if (kind === "macro" || kind === "define-syntax") {
            continue;
          }
        }
        if (def instanceof ARosettaProcedure) {
          const hostFnId = nextHostFnId++;
          const membrane = def.membrane;
          fnSpecs.push({
            hostFnId,
            name: key,
            minArity: def.arity.min,
            ...(def.arity.max === null ? {} : { maxArity: def.arity.max }),
            isRosetta: true,
            outOfTime: Boolean(membrane?.outOfTime),
          });
          hostFns.set(hostFnId, {
            hostFnId,
            capName: cap.name,
            name: key,
            isRosetta: true,
            invoke: (args) => {
              if (membrane) {
                return membrane.hostImpl.apply(callCtx as never, args);
              }
              return def["arrival/tagless-final/apply"](args as never, callCtx as never);
            },
          });
          continue;
        }
        if (def instanceof ANativeProcedure) {
          const hostFnId = nextHostFnId++;
          const contract = def.contract;
          fnSpecs.push({
            hostFnId,
            name: key,
            minArity: def.arity.min,
            ...(def.arity.max === null ? {} : { maxArity: def.arity.max }),
            isRosetta: false,
            outOfTime: false,
          });
          hostFns.set(hostFnId, {
            hostFnId,
            capName: cap.name,
            name: key,
            isRosetta: false,
            invoke: (args) => {
              if (contract && contract.kind === "native" && typeof contract.impl === "function") {
                return contract.impl.apply(callCtx as never, args);
              }
              return def["arrival/tagless-final/apply"](args as never, callCtx as never);
            },
          });
        }
      }
    }

    if (preludes.length > 0 || fnSpecs.length > 0 || doors.length > 0 || keywords.length > 0) {
      hostCapsWire.push({
        name: cap.name,
        ...(preludes.length === 0 ? {} : { preludes }),
        ...(fnSpecs.length === 0 ? {} : { hostFns: fnSpecs }),
        ...(doors.length === 0 ? {} : { doors }),
        ...(keywords.length === 0 ? {} : { keywords }),
      });
    }
  };

  for (const cap of capabilities) {
    visit(cap);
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

  return { hostCapsWire, hostFns };
}

/** Encode a JS value (or `ValueExtension` mint/facade) for `WasmEngineSession.resume_with_value`. */
export function encodeValueForWasm(
  value: unknown,
  slab: HostSlab,
  extensionsByName: ReadonlyMap<string, DefinedValueExtension<any, any, any>>,
  internObjects = true,
): { value: unknown; ext: { typeName: string; payload: unknown } | null } {
  if (isMintedValueExtension(value)) {
    const { tag, baseValue, meta } = value.__arrivalExt;
    const extDef = extensionsByName.get(tag);
    if (!extDef) {
      throw new Error(`Unknown ValueExtension tag '${tag}' (not registered on this RustExecSession)`);
    }
    const encodedPayload = extDef.sigmaCodec.encode(meta);
    const encodedBase = encodePlainOrHandle(baseValue, slab, extensionsByName, false);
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
    const encodedBase = encodePlainOrHandle(facadeRec.baseValue, slab, extensionsByName, false);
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
      value: encodePlainOrHandle(value.value, slab, extensionsByName, false),
      ext: {
        typeName: value.ext.typeName,
        payload: value.ext.payload,
      },
    };
  }

  return {
    value: encodePlainOrHandle(value, slab, extensionsByName, internObjects),
    ext: null,
  };
}

function encodePlainOrHandle(
  value: unknown,
  slab: HostSlab,
  extensionsByName: ReadonlyMap<string, DefinedValueExtension<any, any, any>>,
  internObjects: boolean,
): unknown {
  if (value === null || value === undefined) return null;
  if (typeof value === "boolean" || typeof value === "number" || typeof value === "string") {
    return value;
  }
  if (typeof value === "bigint") {
    return Number(value);
  }
  if (typeof value === "function") {
    return slab.internWire(value, "proc");
  }
  if (isHostHandleWire(value)) {
    return value;
  }
  if (isMintedValueExtension(value)) {
    const encoded = encodeValueForWasm(value, slab, extensionsByName, false);
    return encoded.ext ? { value: encoded.value, ext: encoded.ext } : encoded.value;
  }
  const facadeRec = getFacadeRecord(value);
  if (facadeRec) {
    const encoded = encodeValueForWasm(value, slab, extensionsByName, false);
    return encoded.ext ? { value: encoded.value, ext: encoded.ext } : encoded.value;
  }
  if (value instanceof AOpaqueHandle) {
    return slab.internWire(value.instance, "opaque");
  }
  if (value instanceof AJSObject) {
    return slab.internWire(value.source, "object");
  }
  if (value instanceof AValue) {
    return value["arrival/toJS"]();
  }
  if (Array.isArray(value)) {
    return value.map((item) => encodePlainOrHandle(item, slab, extensionsByName, internObjects));
  }
  if (typeof value === "object") {
    if (internObjects) {
      return slab.internWire(value, "object");
    }
    if (isPlainObject(value)) {
      const out: Record<string, unknown> = {};
      for (const [k, v] of Object.entries(value)) {
        out[k] = encodePlainOrHandle(v, slab, extensionsByName, false);
      }
      return out;
    }
    return slab.internWire(value, "opaque");
  }
  return null;
}

/** Decode a wire value emitted by `WasmEngineSession`, resolving local `HostHandle`s and optional `ValueExtension` facades. */
export function decodeValueFromWasm(
  wire: unknown,
  slab: HostSlab,
  extensionsByName: ReadonlyMap<string, DefinedValueExtension<any, any, any>>,
  materializeExtensions: boolean,
): unknown {
  if (wire === null || wire === undefined) return wire === null ? null : undefined;
  if (typeof wire !== "object") return wire;
  if (isHostHandleWire(wire)) {
    const handle = wire.__hostHandle;
    if (handle.realmId === slab.realmId) {
      return slab.resolve(handle.handleId);
    }
    // Preserve foreign-realm handle so the caller realm (e.g. main thread) resolves its own === object.
    return wire;
  }
  if (isWireExtendedValue(wire)) {
    const baseVal = decodeValueFromWasm(wire.value, slab, extensionsByName, materializeExtensions);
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
    return wire.map((el) => decodeValueFromWasm(el, slab, extensionsByName, materializeExtensions));
  }
  const obj = wire as Record<string, unknown>;
  if ("__opaque" in obj || "__cycle" in obj) {
    return obj;
  }
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(obj)) {
    out[k] = decodeValueFromWasm(v, slab, extensionsByName, materializeExtensions);
  }
  return out;
}

function parseErrorCodeAndMessage(err: unknown): { code: string; message: string } {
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

/**
 * High-level TypeScript session host wrapping `WasmEngineSession`, `HostSlab`,
 * TS `EnvCapability[]` adapters, and `ValueExtension` registries.
 */
export class RustExecSession {
  readonly slab: HostSlab;
  private readonly wasmSession: WasmEngineSession;
  private readonly hostFns: Map<number, CompiledHostFn>;
  private readonly extensionsByName = new Map<string, DefinedValueExtension<any, any, any>>();
  private readonly invokeRemoteHostProc?: RustExecSessionOptions["invokeRemoteHostProc"];
  private readonly readRemoteField?: RustExecSessionOptions["readRemoteField"];
  private disposed = false;

  constructor(options: RustExecSessionOptions = {}) {
    const api = getArrivalWasmSync();
    if (!api) {
      throw new Error(
        "Arrival engine Wasm is not initialized. Call `await initArrivalWasm()` or `initArrivalWasmSync(...)` before creating RustExecSession.",
      );
    }
    this.slab = new HostSlab(options.realmId ?? 1);
    this.invokeRemoteHostProc = options.invokeRemoteHostProc;
    this.readRemoteField = options.readRemoteField;

    const extensions = options.extensions ?? [];
    for (const ext of extensions) {
      this.extensionsByName.set(ext.name, ext);
    }

    const overridableParams = findOverridableParams(
      options.capabilities ?? [],
      options.capabilityConfigs,
      options.overridableParams,
    );
    const { hostCapsWire, hostFns } = compileCapabilities(
      options.capabilities ?? [],
      options.remoteCapabilities ?? [],
      options.capabilityConfigs,
      options.invokeRemoteHostFn,
      overridableParams !== null,
    );
    this.hostFns = hostFns;

    const extSpecsWire = extensions.map((ext) => ext.toWasmSpec());
    this.wasmSession = new api.WasmEngineSession(hostCapsWire, extSpecsWire, overridableParams);
  }

  /** Asynchronously ensure Wasm is initialized (for browser/Worker/SharedWorker) and create a session. */
  static async create(options: RustExecSessionOptions = {}): Promise<RustExecSession> {
    await initArrivalWasm();
    return new RustExecSession(options);
  }

  private assertAlive(): void {
    if (this.disposed) {
      throw new Error("RustExecSession has been disposed");
    }
  }

  private async runTrampoline(code: string, opts: ExecOptions = {}): Promise<unknown[]> {
    this.assertAlive();
    let outcome = this.wasmSession.start_exec(code, opts) as StepOutcome;

    while (
      outcome.kind === "yieldHostCall" ||
      outcome.kind === "yieldHostProcCall" ||
      outcome.kind === "yieldReadField"
    ) {
      if (outcome.kind === "yieldHostCall") {
        const fnEntry = this.hostFns.get(outcome.hostFnId);
        if (!fnEntry) {
          outcome = this.wasmSession.resume_with_error(
            "E-UNKNOWN-HOST-FN",
            `Unknown hostFnId ${outcome.hostFnId}`,
          ) as StepOutcome;
          continue;
        }
        try {
          const decodedArgs = outcome.args.map((arg) =>
            decodeValueFromWasm(arg, this.slab, this.extensionsByName, true),
          );
          const rawResult = await fnEntry.invoke(decodedArgs);
          const encoded = encodeValueForWasm(rawResult, this.slab, this.extensionsByName, fnEntry.isRosetta);
          outcome = this.wasmSession.resume_with_value(encoded.value, encoded.ext, null) as StepOutcome;
        } catch (error) {
          const { code: errCode, message } = parseErrorCodeAndMessage(error);
          outcome = this.wasmSession.resume_with_error(errCode, message) as StepOutcome;
        }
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
              decodeValueFromWasm(arg, this.slab, this.extensionsByName, true),
            );
            rawResult = await (fn as (...a: unknown[]) => unknown)(...decodedArgs);
          } else if (this.invokeRemoteHostProc) {
            rawResult = await this.invokeRemoteHostProc(realmId, handleId, args);
          } else {
            throw new Error(
              `Cross-realm HostProc call for realmId=${realmId}, handleId=${handleId} has no invokeRemoteHostProc handler`,
            );
          }
          const encoded = encodeValueForWasm(rawResult, this.slab, this.extensionsByName, true);
          outcome = this.wasmSession.resume_with_value(encoded.value, encoded.ext, null) as StepOutcome;
        } catch (error) {
          const { code: errCode, message } = parseErrorCodeAndMessage(error);
          outcome = this.wasmSession.resume_with_error(errCode, message) as StepOutcome;
        }
      } else {
        const { handle, key } = outcome;
        try {
          let fieldValue: unknown;
          if (handle.realmId === this.slab.realmId) {
            fieldValue = this.slab.readField(handle.handleId, key);
          } else if (this.readRemoteField) {
            fieldValue = await this.readRemoteField(handle.realmId, handle.handleId, key);
          } else {
            throw new Error(
              `Cross-realm field read for realmId=${handle.realmId}, handleId=${handle.handleId}, key=${key} has no readRemoteField handler`,
            );
          }
          const encoded = encodeValueForWasm(fieldValue, this.slab, this.extensionsByName, true);
          outcome = this.wasmSession.resume_with_value(encoded.value, encoded.ext, null) as StepOutcome;
        } catch (error) {
          const { code: errCode, message } = parseErrorCodeAndMessage(error);
          outcome = this.wasmSession.resume_with_error(errCode, message) as StepOutcome;
        }
      }
    }

    if (outcome.kind === "error") {
      throw new RustEngineError(outcome.error);
    }
    return outcome.values;
  }

  /** Execute Scheme source and return plain JS values (with local `HostHandle`s resolved to `===` objects). */
  async exec(code: string, opts?: ExecOptions): Promise<unknown[]> {
    const rawValues = await this.runTrampoline(code, opts);
    return rawValues.map((v) => decodeValueFromWasm(v, this.slab, this.extensionsByName, false));
  }

  /** Execute Scheme source and return boxed values with registered `ValueExtension` facades materialized. */
  async execState(code: string, opts?: ExecOptions): Promise<unknown[]> {
    const rawValues = await this.runTrampoline(code, opts);
    return rawValues.map((v) => decodeValueFromWasm(v, this.slab, this.extensionsByName, true));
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

  replayFromSigma(code: string, regionId: string): ReplayOutcome {
    this.assertAlive();
    const raw = this.wasmSession.replay_from_sigma(code, regionId) as ReplayOutcome;
    return {
      ...raw,
      values: raw.values.map((v) => decodeValueFromWasm(v, this.slab, this.extensionsByName, true)),
    };
  }

  /** Raw wire replay for Worker/SharedWorker RPC (preserves `{ value, ext }` envelopes). */
  replayFromSigmaWire(code: string, regionId: string): ReplayOutcome {
    this.assertAlive();
    return this.wasmSession.replay_from_sigma(code, regionId) as ReplayOutcome;
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.wasmSession.dispose();
    this.wasmSession.free();
    this.slab.dispose();
  }

  [Symbol.dispose](): void {
    this.dispose();
  }
}
