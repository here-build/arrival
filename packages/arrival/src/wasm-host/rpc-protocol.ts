import type { ExecOptions, RemoteCapabilitySpec, ReplayOutcome } from "./session.js";
import type { WasmValueExtensionSpec } from "./value-extension.js";

/** Minimal structural MessagePort / Worker interface working in Browser Worker, SharedWorker, and Node MessageChannel. */
export interface MessagePortLike {
  postMessage(message: unknown, transfer?: Transferable[]): void;
  addEventListener(type: "message", listener: (event: { readonly data: unknown }) => void): void;
  removeEventListener(type: "message", listener: (event: { readonly data: unknown }) => void): void;
  start?(): void;
}

/**
 * Post an RPC message across `port`, passing `transfer` only when non-empty so
 * simple single-argument mock ports remain compatible while real Worker/MessagePort
 * instances transfer `ArrivalWireTape` `ArrayBuffer`s zero-copy.
 */
export function postMessageWithTransfer(
  port: MessagePortLike,
  message: unknown,
  transfer?: readonly Transferable[],
): void {
  if (transfer && transfer.length > 0) {
    port.postMessage(message, [...transfer]);
  } else {
    port.postMessage(message);
  }
}

/**
 * Collect unique transferable `ArrayBuffer`s owned by `Uint8Array` wire-tape buffers
 * embedded in an RPC payload (shallowly or nested inside plain arrays/records).
 */
export function collectTransferables(value: unknown, maxDepth = 4): Transferable[] {
  const seen = new Set<ArrayBuffer>();
  const out: Transferable[] = [];
  const visit = (v: unknown, depth: number): void => {
    if (depth > maxDepth || v === null || v === undefined || typeof v !== "object") return;
    if (v instanceof Uint8Array) {
      const buf = v.buffer;
      if (
        buf instanceof ArrayBuffer &&
        v.byteOffset === 0 &&
        v.byteLength === buf.byteLength &&
        !seen.has(buf)
      ) {
        seen.add(buf);
        out.push(buf);
      }
      return;
    }
    if (v instanceof ArrayBuffer) {
      if (!seen.has(v)) {
        seen.add(v);
        out.push(v);
      }
      return;
    }
    if (Array.isArray(v)) {
      for (const item of v) {
        visit(item, depth + 1);
      }
      return;
    }
    const proto = Object.getPrototypeOf(v) as object | null;
    if (proto === Object.prototype || proto === null) {
      for (const key of Object.keys(v)) {
        visit((v as Record<string, unknown>)[key], depth + 1);
      }
    }
  };
  visit(value, 0);
  return out;
}

export interface SharedWorkerScopeLike {
  addEventListener(type: "connect", listener: (event: { readonly ports: readonly MessagePortLike[] }) => void): void;
}

export interface CreateSessionRpcPayload {
  readonly realmId?: number;
  readonly remoteCapabilities?: readonly RemoteCapabilitySpec[];
  readonly extensions?: readonly WasmValueExtensionSpec[];
  readonly overridableParams?: Record<string, unknown> | null;
}

export type EngineRpcMethod =
  | "ping"
  | "createSession"
  | "execWire"
  | "callSchemeCallable"
  | "releaseCallableExport"
  | "exportSigmaJson"
  | "importSigmaJson"
  | "replayFromSigmaWire"
  | "disposeSession"
  | "modelCreate"
  | "modelSetSource"
  | "modelViewStats"
  | "modelValidate"
  | "modelScanOracle"
  | "modelWireframe"
  | "modelCompileTs"
  | "modelEmitVirtualTs"
  | "modelDispose"
  | "disconnect";

export interface EngineRpcRequestMap {
  readonly ping: readonly [];
  readonly createSession: readonly [payload: CreateSessionRpcPayload];
  readonly execWire: readonly [sessionId: string, code: string, opts?: ExecOptions];
  readonly callSchemeCallable: readonly [sessionId: string, handleId: number, args: readonly unknown[]];
  readonly releaseCallableExport: readonly [sessionId: string, handleId: number];
  readonly exportSigmaJson: readonly [sessionId: string];
  readonly importSigmaJson: readonly [sessionId: string, json: string];
  readonly replayFromSigmaWire: readonly [sessionId: string, code: string, regionId: string];
  readonly disposeSession: readonly [sessionId: string];
  readonly modelCreate: readonly [source: string, manifest?: unknown];
  readonly modelSetSource: readonly [modelId: string, source: string];
  readonly modelViewStats: readonly [modelId: string];
  readonly modelValidate: readonly [modelId: string];
  readonly modelScanOracle: readonly [modelId: string, prefix: string];
  readonly modelWireframe: readonly [modelId: string];
  readonly modelCompileTs: readonly [modelId: string, register: "run" | "read", typeFacts?: unknown];
  readonly modelEmitVirtualTs: readonly [modelId: string];
  readonly modelDispose: readonly [modelId: string];
  readonly disconnect: readonly [];
}

export interface EngineRpcResponseMap {
  readonly ping: { readonly ready: boolean };
  readonly createSession: { readonly sessionId: string; readonly workerRealmId: number };
  readonly execWire: { readonly values: unknown[] };
  readonly callSchemeCallable: { readonly value: unknown };
  readonly releaseCallableExport: true;
  readonly exportSigmaJson: string;
  readonly importSigmaJson: true;
  readonly replayFromSigmaWire: ReplayOutcome;
  readonly disposeSession: true;
  readonly modelCreate: { readonly modelId: string };
  readonly modelSetSource: true;
  readonly modelViewStats: unknown;
  readonly modelValidate: unknown;
  readonly modelScanOracle: unknown;
  readonly modelWireframe: unknown;
  readonly modelCompileTs: unknown;
  readonly modelEmitVirtualTs: unknown;
  readonly modelDispose: true;
  readonly disconnect: true;
}

export interface EngineRpcRequest<M extends EngineRpcMethod = EngineRpcMethod> {
  readonly kind: "arrival-engine-rpc:req";
  readonly id: number;
  readonly method: M;
  readonly args: EngineRpcRequestMap[M];
}

export interface SerializedEngineError {
  readonly kind: "RustEngineError" | "Error";
  readonly code?: string;
  readonly errorKind?: string;
  readonly message: string;
  readonly span?: readonly [number, number];
  readonly hint?: string;
}

export type EngineRpcResponse =
  | {
      readonly kind: "arrival-engine-rpc:res";
      readonly id: number;
      readonly ok: true;
      readonly value: unknown;
    }
  | {
      readonly kind: "arrival-engine-rpc:res";
      readonly id: number;
      readonly ok: false;
      readonly error: SerializedEngineError;
    };

/** Reverse RPC from Worker back to main thread to execute host-only capabilities, HostProc callbacks, or read main-thread HostSlab fields. */
export type HostReverseRpcRequest =
  | {
      readonly kind: "arrival-engine-rpc:host-req";
      readonly id: number;
      readonly sessionId: string;
      readonly op: "hostCall";
      readonly capName: string;
      readonly fnName: string;
      readonly args: readonly unknown[];
    }
  | {
      readonly kind: "arrival-engine-rpc:host-req";
      readonly id: number;
      readonly sessionId: string;
      readonly op: "callHostProc";
      readonly realmId: number;
      readonly handleId: number;
      readonly args: readonly unknown[];
    }
  | {
      readonly kind: "arrival-engine-rpc:host-req";
      readonly id: number;
      readonly sessionId: string;
      readonly op: "readField";
      readonly realmId: number;
      readonly handleId: number;
      readonly key: string;
    };

export type HostReverseRpcResponse =
  | {
      readonly kind: "arrival-engine-rpc:host-res";
      readonly id: number;
      readonly ok: true;
      readonly value: unknown;
      readonly ext: { readonly typeName: string; readonly payload: unknown } | null;
    }
  | {
      readonly kind: "arrival-engine-rpc:host-res";
      readonly id: number;
      readonly ok: false;
      readonly error: SerializedEngineError;
    };

export function isEngineRpcRequest(value: unknown): value is EngineRpcRequest {
  return (
    typeof value === "object" &&
    value !== null &&
    (value as { kind?: unknown }).kind === "arrival-engine-rpc:req" &&
    typeof (value as { id?: unknown }).id === "number" &&
    typeof (value as { method?: unknown }).method === "string" &&
    Array.isArray((value as { args?: unknown }).args)
  );
}

export function isEngineRpcResponse(value: unknown): value is EngineRpcResponse {
  return (
    typeof value === "object" &&
    value !== null &&
    (value as { kind?: unknown }).kind === "arrival-engine-rpc:res" &&
    typeof (value as { id?: unknown }).id === "number"
  );
}

export function isHostReverseRpcRequest(value: unknown): value is HostReverseRpcRequest {
  if (
    typeof value !== "object" ||
    value === null ||
    (value as { kind?: unknown }).kind !== "arrival-engine-rpc:host-req" ||
    typeof (value as { id?: unknown }).id !== "number" ||
    typeof (value as { sessionId?: unknown }).sessionId !== "string"
  ) {
    return false;
  }
  const op = (value as { op?: unknown }).op;
  if (op === "hostCall" || op === "callHostProc") {
    return Array.isArray((value as { args?: unknown }).args);
  }
  if (op === "readField") {
    return typeof (value as { key?: unknown }).key === "string";
  }
  return false;
}

export function isHostReverseRpcResponse(value: unknown): value is HostReverseRpcResponse {
  return (
    typeof value === "object" &&
    value !== null &&
    (value as { kind?: unknown }).kind === "arrival-engine-rpc:host-res" &&
    typeof (value as { id?: unknown }).id === "number"
  );
}
