import {
  balanceSchemePrefix,
  closeSuffix,
  decodeSchemeString,
  encodeSchemeString,
  formatBarSymbol,
  lexScheme,
  normalizePolyglotScheme,
  parseSexprs,
  parseSexprsTolerant,
  parseSyntax,
  tokenAtOffset,
  trailingAtomRange,
} from "./engine.js";
import { ArrivalSyntaxError } from "./errors.js";
import {
  isSyntaxRpcRequest,
  type MessagePortLike,
  type SharedWorkerScopeLike,
  type SyntaxRpcRequest,
  type SyntaxRpcResponse,
} from "./rpc-protocol.js";
import { getSyntaxEngineMode, initSyntaxWasm, isSyntaxWasmReady } from "./wasm-bridge.js";
import type { InitInput } from "../wasm/arrival_wasm.js";

export interface AttachSyntaxWorkerOptions {
  readonly wasmInput?: InitInput;
}

async function dispatch(req: SyntaxRpcRequest, opts?: AttachSyntaxWorkerOptions): Promise<unknown> {
  await initSyntaxWasm(opts?.wasmInput);
  switch (req.method) {
    case "ping":
      return { ready: isSyntaxWasmReady(), engine: getSyntaxEngineMode() };
    case "lexScheme": {
      const [src, lexOpts] = req.args as [string, Parameters<typeof lexScheme>[1]];
      return lexScheme(src, lexOpts);
    }
    case "parseSyntax": {
      const [src, parseOpts] = req.args as [string, Parameters<typeof parseSyntax>[1]];
      return parseSyntax(src, parseOpts);
    }
    case "parseSexprs": {
      const [src] = req.args as [string];
      return parseSexprs(src);
    }
    case "parseSexprsTolerant": {
      const [src] = req.args as [string];
      return parseSexprsTolerant(src);
    }
    case "normalizePolyglotScheme": {
      const [forms, normOpts] = req.args as [
        Parameters<typeof normalizePolyglotScheme>[0],
        Parameters<typeof normalizePolyglotScheme>[1],
      ];
      return normalizePolyglotScheme(forms, normOpts);
    }
    case "closeSuffix": {
      const [src] = req.args as [string];
      return closeSuffix(src);
    }
    case "balanceSchemePrefix": {
      const [src] = req.args as [string];
      return balanceSchemePrefix(src);
    }
    case "tokenAtOffset": {
      const [src, offset] = req.args as [string, number];
      return tokenAtOffset(src, offset);
    }
    case "trailingAtomRange": {
      const [src] = req.args as [string];
      return trailingAtomRange(src);
    }
    case "decodeSchemeString": {
      const [rawInner] = req.args as [string];
      return decodeSchemeString(rawInner);
    }
    case "encodeSchemeString": {
      const [value] = req.args as [string];
      return encodeSchemeString(value);
    }
    case "formatBarSymbol": {
      const [name] = req.args as [string];
      return formatBarSymbol(name);
    }
  }
}

function serializeError(err: unknown): Extract<SyntaxRpcResponse, { ok: false }>["error"] {
  if (err instanceof ArrivalSyntaxError) {
    return {
      kind: "ArrivalSyntaxError",
      code: err.code,
      message: err.message,
      span: err.span,
      unterminated: err.unterminated,
      ...(err.hint === undefined ? {} : { hint: err.hint }),
    };
  }
  return {
    kind: "Error",
    message: err instanceof Error ? err.message : String(err),
  };
}

/**
 * Attach the Rust/Wasm syntax server to a dedicated Worker scope or a SharedWorker `MessagePort`.
 * Returns a disposer that removes the listener.
 */
export function attachSyntaxWorker(port: MessagePortLike, opts?: AttachSyntaxWorkerOptions): () => void {
  const listener = (event: { readonly data: unknown }): void => {
    if (!isSyntaxRpcRequest(event.data)) return;
    const req = event.data;
    void dispatch(req, opts).then(
      (value) => {
        const res: SyntaxRpcResponse = { kind: "arrival-syntax-rpc:res", id: req.id, ok: true, value };
        port.postMessage(res);
      },
      (error: unknown) => {
        const res: SyntaxRpcResponse = {
          kind: "arrival-syntax-rpc:res",
          id: req.id,
          ok: false,
          error: serializeError(error),
        };
        port.postMessage(res);
      },
    );
  };
  port.addEventListener("message", listener);
  port.start?.();
  return () => {
    port.removeEventListener("message", listener);
  };
}

/**
 * Attach the Rust/Wasm syntax server to a SharedWorker global scope so multiple tabs/panes
 * share one instantiated Wasm module.
 */
export function attachSyntaxSharedWorker(scope: SharedWorkerScopeLike, opts?: AttachSyntaxWorkerOptions): void {
  scope.addEventListener("connect", (event) => {
    for (const port of event.ports) {
      attachSyntaxWorker(port, opts);
    }
  });
}
