import type { EnvCapability } from "../common/capability.js";
import type { InitInput, WasmSemanticModel } from "../../wasm/arrival_engine_wasm.js";
import { initArrivalWasm, isArrivalWasmReady } from "./engine-loader.js";
import {
  collectTransferables,
  isEngineRpcRequest,
  isHostReverseRpcResponse,
  postMessageWithTransfer,
  type CreateSessionRpcPayload,
  type EngineRpcRequest,
  type EngineRpcResponse,
  type HostReverseRpcRequest,
  type MessagePortLike,
  type SerializedEngineError,
  type SharedWorkerScopeLike,
} from "./rpc-protocol.js";
import { ArrivalError } from "../errors.js";
import { RustEngineError, RustExecSession, type ExecOptions } from "./session.js";
import { ValueExtension, type DefinedValueExtension, type WasmValueExtensionSpec } from "./value-extension.js";

export interface AttachArrivalWorkerOptions {
  readonly wasmInput?: InitInput;
  /** Worker-local capabilities executed directly inside the Worker without bouncing to the main thread. */
  readonly capabilities?: readonly EnvCapability[];
  /** Worker-local ValueExtension definitions (additional extensions from client specs are synthesized automatically). */
  readonly extensions?: readonly DefinedValueExtension<any, any, any>[];
  readonly workerRealmId?: number;
}

class PassthroughFacade {
  constructor(
    readonly value: unknown,
    readonly meta: unknown,
  ) {}
}

function serializeError(err: unknown): SerializedEngineError {
  if (err instanceof RustEngineError) {
    return {
      kind: "RustEngineError",
      code: err.code,
      errorKind: err.kind,
      message: err.message,
      ...(err.span === undefined ? {} : { span: err.span }),
      ...(err.hint === undefined ? {} : { hint: err.hint }),
    };
  }
  if (err instanceof ArrivalError) {
    const meta = err as unknown as {
      code?: unknown;
      kind?: unknown;
      span?: readonly [number, number];
      hint?: string;
    };
    if (typeof meta.code === "string" && typeof meta.kind === "string") {
      return {
        kind: "RustEngineError",
        code: meta.code,
        errorKind: meta.kind,
        message: err.message,
        ...(meta.span === undefined ? {} : { span: meta.span }),
        ...(meta.hint === undefined ? {} : { hint: meta.hint }),
      };
    }
  }
  const code =
    typeof err === "object" && err !== null && "code" in err && typeof err.code === "string" ? err.code : undefined;
  return {
    kind: "Error",
    ...(code === undefined ? {} : { code }),
    message: err instanceof Error ? err.message : String(err),
  };
}

function mergeWorkerExtensions(
  local: readonly DefinedValueExtension<any, any, any>[],
  remoteSpecs: readonly WasmValueExtensionSpec[] | undefined,
): DefinedValueExtension<any, any, any>[] {
  const byName = new Map<string, DefinedValueExtension<any, any, any>>();
  for (const ext of local) {
    byName.set(ext.name, ext);
  }
  for (const spec of remoteSpecs ?? []) {
    if (!byName.has(spec.name)) {
      byName.set(
        spec.name,
        ValueExtension.define(spec.name, {
          base: spec.baseType,
          facade: PassthroughFacade,
          propagation: spec.propagation,
        }),
      );
    }
  }
  return [...byName.values()];
}

/**
 * Attach the Rust/Wasm Arrival runtime (`WasmEngineSession` + `WasmSemanticModel`) to a
 * Dedicated Worker scope or a SharedWorker `MessagePort`.
 *
 * Supports both worker-local `EnvCapability`s and main-thread-bridged capabilities via
 * reverse RPC over the same `MessagePort`, preserving `===` object identity across realms.
 */
export function attachArrivalWorker(port: MessagePortLike, opts?: AttachArrivalWorkerOptions): () => void {
  const sessions = new Map<string, RustExecSession>();
  const models = new Map<string, WasmSemanticModel>();
  const pendingHostCalls = new Map<number, { resolve: (value: unknown) => void; reject: (err: unknown) => void }>();
  let nextHostReqId = 1;
  let nextSessionSeq = 1;
  let nextModelSeq = 1;
  const workerRealmId = opts?.workerRealmId ?? 2;

  const callHost = (
    payload:
      | Omit<Extract<HostReverseRpcRequest, { op: "hostCall" }>, "kind" | "id">
      | Omit<Extract<HostReverseRpcRequest, { op: "callHostProc" }>, "kind" | "id">
      | Omit<Extract<HostReverseRpcRequest, { op: "readField" }>, "kind" | "id">,
    transfer?: readonly Transferable[],
  ): Promise<unknown> => {
    const id = nextHostReqId++;
    return new Promise((resolve, reject) => {
      pendingHostCalls.set(id, { resolve, reject });
      const msg: HostReverseRpcRequest = {
        kind: "arrival-engine-rpc:host-req",
        id,
        ...payload,
      } as HostReverseRpcRequest;
      const xfer = transfer ?? collectTransferables(msg);
      postMessageWithTransfer(port, msg, xfer);
    });
  };

  const dispatch = async (req: EngineRpcRequest): Promise<unknown> => {
    const api = await initArrivalWasm(opts?.wasmInput);
    switch (req.method) {
      case "ping":
        return { ready: isArrivalWasmReady() };
      case "createSession": {
        const [payload] = req.args as readonly [CreateSessionRpcPayload];
        const sessionId = `s-${nextSessionSeq++}`;
        const mergedExts = mergeWorkerExtensions(opts?.extensions ?? [], payload.extensions);
        const session = new RustExecSession({
          realmId: workerRealmId,
          capabilities: opts?.capabilities ?? [],
          remoteCapabilities: payload.remoteCapabilities ?? [],
          extensions: mergedExts,
          overridableParams: payload.overridableParams ?? null,
          invokeRemoteHostFn: async (capName, fnName, args) =>
            callHost({
              sessionId,
              op: "hostCall",
              capName,
              fnName,
              args,
            }),
          invokeRemoteHostProc: async (realmId, handleId, args) =>
            callHost({
              sessionId,
              op: "callHostProc",
              realmId,
              handleId,
              args,
            }),
          readRemoteField: async (realmId, handleId, key) =>
            callHost({
              sessionId,
              op: "readField",
              realmId,
              handleId,
              key,
            }),
        });
        sessions.set(sessionId, session);
        return { sessionId, workerRealmId };
      }
      case "execWire": {
        const [sessionId, code, execOpts] = req.args as readonly [string, string, ExecOptions | undefined];
        const session = sessions.get(sessionId);
        if (!session) throw new Error(`Unknown Arrival worker session '${sessionId}'`);
        const values = await session.execWire(code, execOpts);
        return { values };
      }
      case "callSchemeCallable": {
        const [sessionId, handleId, args] = req.args as readonly [string, number, readonly unknown[]];
        const session = sessions.get(sessionId);
        if (!session) throw new Error(`Unknown Arrival worker session '${sessionId}'`);
        const value = await session.invokeSchemeCallableWire(handleId, [...args]);
        return { value };
      }
      case "releaseCallableExport": {
        const [sessionId, handleId] = req.args as readonly [string, number];
        const session = sessions.get(sessionId);
        if (session) {
          (session as { releaseCallableExport?: (id: number) => void }).releaseCallableExport?.(handleId);
        }
        return true;
      }
      case "exportSigmaJson": {
        const [sessionId] = req.args as readonly [string];
        const session = sessions.get(sessionId);
        if (!session) throw new Error(`Unknown Arrival worker session '${sessionId}'`);
        return session.exportSigmaJson();
      }
      case "importSigmaJson": {
        const [sessionId, json] = req.args as readonly [string, string];
        const session = sessions.get(sessionId);
        if (!session) throw new Error(`Unknown Arrival worker session '${sessionId}'`);
        session.importSigmaJson(json);
        return true;
      }
      case "replayFromSigmaWire": {
        const [sessionId, code, regionId] = req.args as readonly [string, string, string];
        const session = sessions.get(sessionId);
        if (!session) throw new Error(`Unknown Arrival worker session '${sessionId}'`);
        return session.replayFromSigmaWire(code, regionId);
      }
      case "disposeSession": {
        const [sessionId] = req.args as readonly [string];
        const session = sessions.get(sessionId);
        if (session) {
          session.dispose();
          sessions.delete(sessionId);
        }
        return true;
      }
      case "modelCreate": {
        const [source, manifest] = req.args as readonly [string, unknown];
        const modelId = `m-${nextModelSeq++}`;
        models.set(modelId, new api.WasmSemanticModel(source, manifest ?? null));
        return { modelId };
      }
      case "modelSetSource": {
        const [modelId, source] = req.args as readonly [string, string];
        const model = models.get(modelId);
        if (!model) throw new Error(`Unknown WasmSemanticModel '${modelId}'`);
        model.set_source(source);
        return true;
      }
      case "modelViewStats": {
        const [modelId] = req.args as readonly [string];
        const model = models.get(modelId);
        if (!model) throw new Error(`Unknown WasmSemanticModel '${modelId}'`);
        return model.view_stats();
      }
      case "modelValidate": {
        const [modelId] = req.args as readonly [string];
        const model = models.get(modelId);
        if (!model) throw new Error(`Unknown WasmSemanticModel '${modelId}'`);
        return model.validate_program();
      }
      case "modelScanOracle": {
        const [modelId, prefix] = req.args as readonly [string, string];
        const model = models.get(modelId);
        if (!model) throw new Error(`Unknown WasmSemanticModel '${modelId}'`);
        return model.scan_oracle_prefix(prefix);
      }
      case "modelWireframe": {
        const [modelId] = req.args as readonly [string];
        const model = models.get(modelId);
        if (!model) throw new Error(`Unknown WasmSemanticModel '${modelId}'`);
        return model.wireframe_program();
      }
      case "modelCompileTs": {
        const [modelId, register, typeFacts] = req.args as readonly [string, "run" | "read", unknown];
        const model = models.get(modelId);
        if (!model) throw new Error(`Unknown WasmSemanticModel '${modelId}'`);
        return model.compile_ts(register, typeFacts ?? null);
      }
      case "modelEmitVirtualTs": {
        const [modelId] = req.args as readonly [string];
        const model = models.get(modelId);
        if (!model) throw new Error(`Unknown WasmSemanticModel '${modelId}'`);
        return model.emit_virtual_ts();
      }
      case "modelDispose": {
        const [modelId] = req.args as readonly [string];
        const model = models.get(modelId);
        if (model) {
          model.free();
          models.delete(modelId);
        }
        return true;
      }
      case "disconnect": {
        cleanup();
        return true;
      }
    }
  };

  let cleanedUp = false;
  const cleanup = (): void => {
    if (cleanedUp) return;
    cleanedUp = true;
    port.removeEventListener("message", listener);
    for (const session of sessions.values()) {
      session.dispose();
    }
    sessions.clear();
    for (const model of models.values()) {
      model.free();
    }
    models.clear();
    for (const slot of pendingHostCalls.values()) {
      slot.reject(new Error("Arrival worker detached"));
    }
    pendingHostCalls.clear();
  };

  const listener = (event: { readonly data: unknown }): void => {
    const data = event.data;
    if (isHostReverseRpcResponse(data)) {
      const slot = pendingHostCalls.get(data.id);
      if (!slot) return;
      pendingHostCalls.delete(data.id);
      if (data.ok) {
        slot.resolve(data.ext ? { value: data.value, ext: data.ext } : data.value);
      } else {
        const err = new Error(data.error.message);
        if (data.error.code) {
          (err as { code?: string }).code = data.error.code;
        }
        slot.reject(err);
      }
      return;
    }

    if (!isEngineRpcRequest(data)) return;
    if (data.method === "disconnect") {
      cleanup();
      return;
    }
    void dispatch(data).then(
      (value) => {
        const res: EngineRpcResponse = { kind: "arrival-engine-rpc:res", id: data.id, ok: true, value };
        postMessageWithTransfer(port, res, collectTransferables(value));
      },
      (error: unknown) => {
        const res: EngineRpcResponse = {
          kind: "arrival-engine-rpc:res",
          id: data.id,
          ok: false,
          error: serializeError(error),
        };
        postMessageWithTransfer(port, res);
      },
    );
  };

  port.addEventListener("message", listener);
  port.start?.();

  return cleanup;
}

/**
 * Attach the Rust/Wasm Arrival runtime to a SharedWorker global scope so multiple tabs/panes
 * share one instantiated Wasm module.
 */
export function attachArrivalSharedWorker(scope: SharedWorkerScopeLike, opts?: AttachArrivalWorkerOptions): void {
  scope.addEventListener("connect", (event) => {
    for (const port of event.ports) {
      attachArrivalWorker(port, opts);
    }
  });
}
