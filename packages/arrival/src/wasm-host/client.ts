import type { EnvCapability } from "../common/capability.js";
import { isAliasDef } from "../common/capability-internals.js";
import type { DefineSymbolDef } from "../common/symbols/_bake.js";
import { AKernelKeyword } from "../values/AKernelKeyword.js";
import { DoorProcedure } from "../values/primitives/ACallable.js";
import { ANativeProcedure } from "../values/primitives/ANativeProcedure.js";
import { ARosettaProcedure } from "../values/primitives/ARosettaProcedure.js";
import { InteropAccessError, RunDisposedError } from "../errors.js";
import { isMarkedInteropPrivate } from "../membrane/interop-access.js";
import { HostSlab, isHostHandleWire } from "./host-slab.js";
import {
  collectTransferables,
  isEngineRpcResponse,
  isHostReverseRpcRequest,
  postMessageWithTransfer,
  type EngineRpcMethod,
  type EngineRpcRequest,
  type EngineRpcRequestMap,
  type EngineRpcResponseMap,
  type HostReverseRpcResponse,
  type MessagePortLike,
} from "./rpc-protocol.js";
import {
  getSchemeCallableRef,
  isSchemeCallableRefWire,
  isSchemeCallableWire,
  wrapSchemeCallable,
  type ExecOptions,
  type RemoteCapabilitySpec,
  type RemoteHostFnDescriptor,
  type ReplayOutcome,
  type SchemeCallableInvoker,
} from "./session.js";
import {
  getFacadeRecord,
  isMintedValueExtension,
  isWireExtendedValue,
  type DefinedValueExtension,
} from "./value-extension.js";

export interface ArrivalWorkerSessionOptions {
  readonly realmId?: number;
  /** Main-thread `EnvCapability`s bridged into the Worker via reverse RPC over `MessagePort`. */
  readonly capabilities?: readonly EnvCapability[];
  readonly extensions?: readonly DefinedValueExtension<any, any, any>[];
  readonly overridableParams?: Record<string, unknown> | null;
}

export interface ArrivalWorkerSessionClient {
  readonly slab: HostSlab;
  exec(code: string, opts?: ExecOptions): Promise<unknown[]>;
  execState(code: string, opts?: ExecOptions): Promise<unknown[]>;
  exportSigmaJson(): Promise<string>;
  importSigmaJson(json: string): Promise<void>;
  replayFromSigma(code: string, regionId: string): Promise<ReplayOutcome>;
  releaseCallableExport(handleId: number): Promise<void>;
  dispose(): Promise<void>;
}

export interface ArrivalWorkerModelClient {
  setSource(source: string): Promise<void>;
  viewStats(): Promise<unknown>;
  validate(): Promise<unknown>;
  scanOracle(prefix: string): Promise<unknown>;
  wireframe(): Promise<unknown>;
  compileTs(register: "run" | "read", typeFacts?: unknown): Promise<unknown>;
  emitVirtualTs(): Promise<unknown>;
  dispose(): Promise<void>;
}

export interface ArrivalWorkerClient {
  ping(): Promise<EngineRpcResponseMap["ping"]>;
  createSession(opts?: ArrivalWorkerSessionOptions): Promise<ArrivalWorkerSessionClient>;
  createModel(source: string, manifest?: unknown): Promise<ArrivalWorkerModelClient>;
  dispose(): void;
}

interface HostSessionBridge {
  readonly slab: HostSlab;
  readonly fns: Map<string, (args: unknown[]) => unknown>;
  readonly extensionsByName: Map<string, DefinedValueExtension<any, any, any>>;
  readonly callableInvoker: SchemeCallableInvoker;
  disposed: boolean;
}

function isPlainObject(value: object): boolean {
  const proto = Object.getPrototypeOf(value) as object | null;
  return proto === Object.prototype || proto === null;
}

function compileMainThreadCapabilities(capabilities: readonly EnvCapability[]): {
  specs: RemoteCapabilitySpec[];
  fns: Map<string, (args: unknown[]) => unknown>;
} {
  const specs: RemoteCapabilitySpec[] = [];
  const fns = new Map<string, (args: unknown[]) => unknown>();
  const seen = new Set<EnvCapability>();
  const callCtx = { configuration: {}, resources: {} };

  const visit = (cap: EnvCapability): void => {
    if (seen.has(cap)) return;
    seen.add(cap);
    if (cap.spec.deps) {
      for (const dep of cap.spec.deps) {
        visit(dep);
      }
    }
    const preludes: string[] = [];
    const keywords: string[] = [];
    const hostFns: RemoteHostFnDescriptor[] = [];

    if (cap.spec.prelude && !cap.name.startsWith("scheme/") && !cap.name.startsWith("srfi/")) {
      preludes.push(cap.spec.prelude);
    }

    if (cap.spec.symbols) {
      for (const [key, def] of Object.entries(cap.spec.symbols)) {
        if (isAliasDef(def) || def instanceof DoorProcedure) continue;
        if (def instanceof AKernelKeyword) {
          keywords.push(def.name);
          continue;
        }
        if (typeof def === "object" && def !== null && "kind" in def) {
          const kind = (def as { readonly kind: unknown }).kind;
          if (kind === "define") {
            preludes.push(`(define ${key} ${(def as DefineSymbolDef).body})`);
            continue;
          }
          if (kind === "macro" || kind === "define-syntax") continue;
        }
        const mapKey = `${cap.name}::${key}`;
        if (def instanceof ARosettaProcedure) {
          const membrane = def.membrane;
          hostFns.push({
            name: key,
            minArity: def.arity.min,
            ...(def.arity.max === null ? {} : { maxArity: def.arity.max }),
            isRosetta: true,
            outOfTime: Boolean(membrane?.outOfTime),
          });
          fns.set(mapKey, (args) =>
            membrane
              ? membrane.hostImpl.apply(callCtx as never, args)
              : def["arrival/tagless-final/apply"](args as never, callCtx as never),
          );
          continue;
        }
        if (def instanceof ANativeProcedure) {
          const contract = def.contract;
          hostFns.push({
            name: key,
            minArity: def.arity.min,
            ...(def.arity.max === null ? {} : { maxArity: def.arity.max }),
            isRosetta: false,
            outOfTime: false,
          });
          fns.set(mapKey, (args) =>
            contract && contract.kind === "native" && typeof contract.impl === "function"
              ? contract.impl.apply(callCtx as never, args)
              : def["arrival/tagless-final/apply"](args as never, callCtx as never),
          );
        }
      }
    }

    if (preludes.length > 0 || keywords.length > 0 || hostFns.length > 0) {
      specs.push({
        name: cap.name,
        ...(preludes.length === 0 ? {} : { preludes }),
        ...(keywords.length === 0 ? {} : { keywords }),
        hostFns,
      });
    }
  };

  for (const cap of capabilities) {
    visit(cap);
  }
  return { specs, fns };
}

function encodeClientValue(
  value: unknown,
  slab: HostSlab,
  extensionsByName: ReadonlyMap<string, DefinedValueExtension<any, any, any>>,
  schemeCallableOwner?: object,
): { value: unknown; ext: { typeName: string; payload: unknown } | null } {
  if (isMintedValueExtension(value)) {
    const { tag, baseValue, meta } = value.__arrivalExt;
    const extDef = extensionsByName.get(tag);
    if (!extDef) {
      throw new Error(`Unknown ValueExtension '${tag}'`);
    }
    return {
      value: encodeClientInner(baseValue, slab, extensionsByName, false, schemeCallableOwner),
      ext: { typeName: extDef.name, payload: extDef.sigmaCodec.encode(meta) },
    };
  }
  const facadeRec = getFacadeRecord(value);
  if (facadeRec) {
    return {
      value: encodeClientInner(facadeRec.baseValue, slab, extensionsByName, false, schemeCallableOwner),
      ext: { typeName: facadeRec.ext.name, payload: facadeRec.ext.sigmaCodec.encode(facadeRec.meta) },
    };
  }
  if (isWireExtendedValue(value)) {
    return {
      value: encodeClientInner(value.value, slab, extensionsByName, false, schemeCallableOwner),
      ext: { typeName: value.ext.typeName, payload: value.ext.payload },
    };
  }
  return {
    value: encodeClientInner(value, slab, extensionsByName, true, schemeCallableOwner),
    ext: null,
  };
}

function encodeClientInner(
  value: unknown,
  slab: HostSlab,
  extensionsByName: ReadonlyMap<string, DefinedValueExtension<any, any, any>>,
  internObjects: boolean,
  schemeCallableOwner?: object,
): unknown {
  if (value === null || value === undefined) return null;
  if (typeof value === "number") {
    if (!Number.isFinite(value)) {
      return { __float: Number.isNaN(value) ? "NaN" : value > 0 ? "Infinity" : "-Infinity" };
    }
    if (Object.is(value, -0)) {
      return { __float: "-0" };
    }
    return value;
  }
  if (typeof value === "boolean" || typeof value === "string") return value;
  if (typeof value === "bigint") return Number(value);
  if (typeof value === "function") {
    const ref = getSchemeCallableRef(value);
    if (ref && schemeCallableOwner !== undefined && ref.owner === schemeCallableOwner) {
      return { __schemeCallableRef: ref.handleId };
    }
    return slab.internWire(value, "proc");
  }
  if (isHostHandleWire(value) || isSchemeCallableRefWire(value)) return value;
  if (Array.isArray(value)) {
    return value.map((item) => encodeClientInner(item, slab, extensionsByName, internObjects, schemeCallableOwner));
  }
  if (typeof value === "object") {
    if (isMarkedInteropPrivate(value)) {
      return slab.internWire(value, "opaque");
    }
    if (internObjects) {
      const payload = slab.intern(value, "object");
      if (!(value instanceof Error) && isPlainObject(value)) {
        return { __hostHandle: { ...payload, isPlainDict: true } };
      }
      return { __hostHandle: payload };
    }
    if (isPlainObject(value)) {
      const out: Record<string, unknown> = {};
      for (const [k, v] of Object.entries(value)) {
        Object.defineProperty(out, k, {
          value: encodeClientInner(v, slab, extensionsByName, false, schemeCallableOwner),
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

function decodeClientValue(
  wire: unknown,
  slab: HostSlab,
  extensionsByName: ReadonlyMap<string, DefinedValueExtension<any, any, any>>,
  materializeExtensions: boolean,
  schemeCallableInvoker?: SchemeCallableInvoker,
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
    return wire.__hostHandle.realmId === slab.realmId ? slab.resolve(wire.__hostHandle.handleId) : wire;
  }
  if (isWireExtendedValue(wire)) {
    const baseVal = decodeClientValue(
      wire.value,
      slab,
      extensionsByName,
      materializeExtensions,
      schemeCallableInvoker,
    );
    if (!materializeExtensions) return baseVal;
    const extDef = extensionsByName.get(wire.ext.typeName);
    return extDef ? extDef.materialize(baseVal, wire.ext.payload) : baseVal;
  }
  if (Array.isArray(wire)) {
    return wire.map((item) =>
      decodeClientValue(item, slab, extensionsByName, materializeExtensions, schemeCallableInvoker),
    );
  }
  const obj = wire as Record<string, unknown>;
  if ("__opaque" in obj || "__cycle" in obj) return obj;
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(obj)) {
    out[k] = decodeClientValue(v, slab, extensionsByName, materializeExtensions, schemeCallableInvoker);
  }
  return out;
}

/**
 * Lightweight main-thread client for a Worker- or SharedWorker-hosted Arrival engine.
 * Imports zero Wasm bindings into the caller bundle.
 */
export function connectArrivalWorker(port: MessagePortLike): ArrivalWorkerClient {
  let nextId = 1;
  let disposed = false;
  const pending = new Map<number, { resolve: (v: unknown) => void; reject: (e: unknown) => void }>();
  const hostSessions = new Map<string, HostSessionBridge>();

  const listener = (event: { readonly data: unknown }): void => {
    const data = event.data;
    if (isHostReverseRpcRequest(data)) {
      const bridge = hostSessions.get(data.sessionId);
      const reply = (res: HostReverseRpcResponse, transfer?: readonly Transferable[]): void => {
        postMessageWithTransfer(port, res, transfer ?? collectTransferables(res));
      };
      if (!bridge) {
        reply({
          kind: "arrival-engine-rpc:host-res",
          id: data.id,
          ok: false,
          error: { kind: "Error", code: "E-UNKNOWN-SESSION", message: `Unknown host session '${data.sessionId}'` },
        });
        return;
      }

      const work = async (): Promise<{ value: unknown; ext: { typeName: string; payload: unknown } | null }> => {
        if (data.op === "hostCall") {
          const fn = bridge.fns.get(`${data.capName}::${data.fnName}`);
          if (!fn) {
            throw new Error(`Unknown main-thread capability function '${data.capName}.${data.fnName}'`);
          }
          const decodedArgs = data.args.map((arg) =>
            decodeClientValue(arg, bridge.slab, bridge.extensionsByName, true, bridge.callableInvoker),
          );
          const result = await fn(decodedArgs);
          return encodeClientValue(result, bridge.slab, bridge.extensionsByName, bridge);
        }
        if (data.op === "callHostProc") {
          const fn = bridge.slab.resolve(data.handleId);
          if (typeof fn !== "function") {
            throw new TypeError(
              `Main-thread HostProc handle ${data.realmId}:${data.handleId} is not callable (got ${typeof fn})`,
            );
          }
          const decodedArgs = data.args.map((arg) =>
            decodeClientValue(arg, bridge.slab, bridge.extensionsByName, true, bridge.callableInvoker),
          );
          const result = await (fn as (...a: unknown[]) => unknown)(...decodedArgs);
          return encodeClientValue(result, bridge.slab, bridge.extensionsByName, bridge);
        }
        const target = bridge.slab.resolve(data.handleId);
        const key = data.key;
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
        let fieldValue: unknown;
        if (target instanceof Error && key === "stack") {
          fieldValue = null;
        } else {
          try {
            fieldValue = bridge.slab.readField(data.handleId, key);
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
        if ((key === "\0__cdr__" || key.startsWith("\0__elements__:")) && Array.isArray(fieldValue)) {
          return {
            value: {
              __list: fieldValue.map((el) =>
                encodeClientInner(el, bridge.slab, bridge.extensionsByName, true, bridge),
              ),
            },
            ext: null,
          };
        }
        return encodeClientValue(fieldValue, bridge.slab, bridge.extensionsByName, bridge);
      };

      void work().then(
        (encoded) => {
          reply({
            kind: "arrival-engine-rpc:host-res",
            id: data.id,
            ok: true,
            value: encoded.value,
            ext: encoded.ext,
          });
        },
        (error: unknown) => {
          const code =
            typeof error === "object" && error !== null && "code" in error && typeof error.code === "string"
              ? error.code
              : undefined;
          reply({
            kind: "arrival-engine-rpc:host-res",
            id: data.id,
            ok: false,
            error: {
              kind: "Error",
              ...(code === undefined ? {} : { code }),
              message: error instanceof Error ? error.message : String(error),
            },
          });
        },
      );
      return;
    }

    if (!isEngineRpcResponse(data)) return;
    const slot = pending.get(data.id);
    if (!slot) return;
    pending.delete(data.id);
    if (data.ok) {
      slot.resolve(data.value);
    } else {
      const err = new Error(data.error.message);
      if (data.error.code) {
        (err as { code?: string }).code = data.error.code;
      }
      slot.reject(err);
    }
  };

  port.addEventListener("message", listener);
  port.start?.();

  const call = <M extends EngineRpcMethod>(
    method: M,
    ...args: EngineRpcRequestMap[M]
  ): Promise<EngineRpcResponseMap[M]> => {
    if (disposed) return Promise.reject(new Error("ArrivalWorkerClient is disposed"));
    const id = nextId++;
    return new Promise<EngineRpcResponseMap[M]>((resolve, reject) => {
      pending.set(id, {
        resolve: resolve as (v: unknown) => void,
        reject,
      });
      const req: EngineRpcRequest<M> = { kind: "arrival-engine-rpc:req", id, method, args };
      postMessageWithTransfer(port, req, collectTransferables(args));
    });
  };

  return {
    ping: () => call("ping"),
    createSession: async (opts: ArrivalWorkerSessionOptions = {}): Promise<ArrivalWorkerSessionClient> => {
      const { specs, fns } = compileMainThreadCapabilities(opts.capabilities ?? []);
      const extensions = opts.extensions ?? [];
      const extensionsByName = new Map<string, DefinedValueExtension<any, any, any>>();
      for (const ext of extensions) {
        extensionsByName.set(ext.name, ext);
      }
      const slab = new HostSlab(opts.realmId ?? 1);
      const created = await call("createSession", {
        realmId: slab.realmId,
        remoteCapabilities: specs,
        extensions: extensions.map((ext) => ext.toWasmSpec()),
        overridableParams: opts.overridableParams ?? null,
      });
      const { sessionId } = created;
      const bridge: HostSessionBridge = {
        slab,
        fns,
        extensionsByName,
        disposed: false,
        callableInvoker: null as unknown as SchemeCallableInvoker,
      };
      (bridge as { callableInvoker: SchemeCallableInvoker }).callableInvoker = {
        owner: bridge,
        invoke: async (handleId, args) => {
          if (bridge.disposed || disposed) {
            throw new RunDisposedError();
          }
          const encodedArgs = args.map((arg) => {
            const encoded = encodeClientValue(arg, slab, extensionsByName, bridge);
            return encoded.ext ? { value: encoded.value, ext: encoded.ext } : encoded.value;
          });
          const res = await call("callSchemeCallable", sessionId, handleId, encodedArgs);
          return decodeClientValue(res.value, slab, extensionsByName, false, bridge.callableInvoker);
        },
      };
      hostSessions.set(sessionId, bridge);

      return {
        slab,
        exec: async (code, execOpts) => {
          const res = await call("execWire", sessionId, code, execOpts);
          return res.values.map((v) => decodeClientValue(v, slab, extensionsByName, false, bridge.callableInvoker));
        },
        execState: async (code, execOpts) => {
          const res = await call("execWire", sessionId, code, execOpts);
          return res.values.map((v) => decodeClientValue(v, slab, extensionsByName, true, bridge.callableInvoker));
        },
        exportSigmaJson: () => call("exportSigmaJson", sessionId),
        importSigmaJson: async (json) => {
          await call("importSigmaJson", sessionId, json);
        },
        replayFromSigma: async (code, regionId) => {
          const raw = await call("replayFromSigmaWire", sessionId, code, regionId);
          return {
            ...raw,
            values: raw.values.map((v) => decodeClientValue(v, slab, extensionsByName, true, bridge.callableInvoker)),
          };
        },
        releaseCallableExport: async (handleId) => {
          await call("releaseCallableExport", sessionId, handleId);
        },
        dispose: async () => {
          bridge.disposed = true;
          hostSessions.delete(sessionId);
          slab.dispose();
          await call("disposeSession", sessionId);
        },
      };
    },
    createModel: async (source: string, manifest?: unknown): Promise<ArrivalWorkerModelClient> => {
      const { modelId } = await call("modelCreate", source, manifest);
      return {
        setSource: async (nextSource) => {
          await call("modelSetSource", modelId, nextSource);
        },
        viewStats: () => call("modelViewStats", modelId),
        validate: () => call("modelValidate", modelId),
        scanOracle: (prefix) => call("modelScanOracle", modelId, prefix),
        wireframe: () => call("modelWireframe", modelId),
        compileTs: (register, typeFacts) => call("modelCompileTs", modelId, register, typeFacts),
        emitVirtualTs: () => call("modelEmitVirtualTs", modelId),
        dispose: async () => {
          await call("modelDispose", modelId);
        },
      };
    },
    dispose: () => {
      if (disposed) return;
      disposed = true;
      try {
        const req: EngineRpcRequest<"disconnect"> = {
          kind: "arrival-engine-rpc:req",
          id: nextId++,
          method: "disconnect",
          args: [],
        };
        postMessageWithTransfer(port, req);
      } catch {
        // Port may already be closed or terminated.
      }
      port.removeEventListener("message", listener);
      for (const bridge of hostSessions.values()) {
        bridge.disposed = true;
        bridge.slab.dispose();
      }
      hostSessions.clear();
      for (const slot of pending.values()) {
        slot.reject(new Error("ArrivalWorkerClient disposed"));
      }
      pending.clear();
    },
  };
}
