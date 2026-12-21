import { ArrivalSyntaxError } from "./errors.js";
import {
  isSyntaxRpcResponse,
  type MessagePortLike,
  type SyntaxRpcMethod,
  type SyntaxRpcRequest,
  type SyntaxRpcRequestMap,
  type SyntaxRpcResponseMap,
} from "./rpc-protocol.js";

export interface SyntaxWorkerClient {
  ping(): Promise<SyntaxRpcResponseMap["ping"]>;
  lexScheme(...args: SyntaxRpcRequestMap["lexScheme"]): Promise<SyntaxRpcResponseMap["lexScheme"]>;
  parseSyntax(...args: SyntaxRpcRequestMap["parseSyntax"]): Promise<SyntaxRpcResponseMap["parseSyntax"]>;
  parseSexprs(...args: SyntaxRpcRequestMap["parseSexprs"]): Promise<SyntaxRpcResponseMap["parseSexprs"]>;
  parseSexprsTolerant(
    ...args: SyntaxRpcRequestMap["parseSexprsTolerant"]
  ): Promise<SyntaxRpcResponseMap["parseSexprsTolerant"]>;
  normalizePolyglotScheme(
    ...args: SyntaxRpcRequestMap["normalizePolyglotScheme"]
  ): Promise<SyntaxRpcResponseMap["normalizePolyglotScheme"]>;
  closeSuffix(...args: SyntaxRpcRequestMap["closeSuffix"]): Promise<SyntaxRpcResponseMap["closeSuffix"]>;
  balanceSchemePrefix(
    ...args: SyntaxRpcRequestMap["balanceSchemePrefix"]
  ): Promise<SyntaxRpcResponseMap["balanceSchemePrefix"]>;
  tokenAtOffset(...args: SyntaxRpcRequestMap["tokenAtOffset"]): Promise<SyntaxRpcResponseMap["tokenAtOffset"]>;
  trailingAtomRange(
    ...args: SyntaxRpcRequestMap["trailingAtomRange"]
  ): Promise<SyntaxRpcResponseMap["trailingAtomRange"]>;
  decodeSchemeString(
    ...args: SyntaxRpcRequestMap["decodeSchemeString"]
  ): Promise<SyntaxRpcResponseMap["decodeSchemeString"]>;
  encodeSchemeString(
    ...args: SyntaxRpcRequestMap["encodeSchemeString"]
  ): Promise<SyntaxRpcResponseMap["encodeSchemeString"]>;
  formatBarSymbol(...args: SyntaxRpcRequestMap["formatBarSymbol"]): Promise<SyntaxRpcResponseMap["formatBarSymbol"]>;
  dispose(): void;
}

/**
 * Lightweight main-thread client for a Worker- or SharedWorker-hosted `arrival-syntax` Wasm instance.
 * Imports zero Wasm bindings into the caller bundle.
 */
export function connectSyntaxWorker(port: MessagePortLike): SyntaxWorkerClient {
  let nextId = 1;
  let disposed = false;
  const pending = new Map<number, { resolve: (v: unknown) => void; reject: (e: unknown) => void }>();

  const listener = (event: { readonly data: unknown }): void => {
    if (!isSyntaxRpcResponse(event.data)) return;
    const res = event.data;
    const slot = pending.get(res.id);
    if (!slot) return;
    pending.delete(res.id);
    if (res.ok) {
      slot.resolve(res.value);
    } else if (res.error.kind === "ArrivalSyntaxError") {
      slot.reject(
        new ArrivalSyntaxError(res.error.code, res.error.message, res.error.span, {
          unterminated: res.error.unterminated,
          hint: res.error.hint,
        }),
      );
    } else {
      slot.reject(new Error(res.error.message));
    }
  };

  port.addEventListener("message", listener);
  port.start?.();

  const call = <M extends SyntaxRpcMethod>(
    method: M,
    ...args: SyntaxRpcRequestMap[M]
  ): Promise<SyntaxRpcResponseMap[M]> => {
    if (disposed) return Promise.reject(new Error("SyntaxWorkerClient is disposed"));
    const id = nextId++;
    return new Promise<SyntaxRpcResponseMap[M]>((resolve, reject) => {
      pending.set(id, {
        resolve: resolve as (v: unknown) => void,
        reject,
      });
      const req: SyntaxRpcRequest<M> = { kind: "arrival-syntax-rpc:req", id, method, args };
      port.postMessage(req);
    });
  };

  return {
    ping: () => call("ping"),
    lexScheme: (...args) => call("lexScheme", ...args),
    parseSyntax: (...args) => call("parseSyntax", ...args),
    parseSexprs: (...args) => call("parseSexprs", ...args),
    parseSexprsTolerant: (...args) => call("parseSexprsTolerant", ...args),
    normalizePolyglotScheme: (...args) => call("normalizePolyglotScheme", ...args),
    closeSuffix: (...args) => call("closeSuffix", ...args),
    balanceSchemePrefix: (...args) => call("balanceSchemePrefix", ...args),
    tokenAtOffset: (...args) => call("tokenAtOffset", ...args),
    trailingAtomRange: (...args) => call("trailingAtomRange", ...args),
    decodeSchemeString: (...args) => call("decodeSchemeString", ...args),
    encodeSchemeString: (...args) => call("encodeSchemeString", ...args),
    formatBarSymbol: (...args) => call("formatBarSymbol", ...args),
    dispose: () => {
      if (disposed) return;
      disposed = true;
      port.removeEventListener("message", listener);
      for (const slot of pending.values()) {
        slot.reject(new Error("SyntaxWorkerClient disposed"));
      }
      pending.clear();
    },
  };
}
