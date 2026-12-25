import * as wasmBindings from "../wasm/arrival_wasm.js";
import { ArrivalSyntaxError, type Span } from "./errors.js";

/**
 * Engine mode identifier. `arrival-syntax` itself is Rust/Wasm-only; the wider union is retained
 * for backwards compatibility with downstream consumers (e.g. `arrival-sugarcoat`).
 */
export type SyntaxEngineMode = "rust" | "ts" | "diff";

export type SyntaxWasmApi = typeof wasmBindings;

let initialized = false;
let initPromise: Promise<SyntaxWasmApi> | null = null;

function tryNodeSyncInit(): boolean {
  if (initialized) return true;
  if (typeof process === "undefined" || !process.versions?.node) return false;
  try {
    // Load Node's `fs` synchronously without a static top-level import so browser/workerd bundles stay clean.
    const req =
      typeof process.getBuiltinModule === "function"
        ? (process.getBuiltinModule("node:fs") as { readFileSync: (url: URL | string) => Uint8Array } | undefined)
        : undefined;
    if (!req) return false;
    const wasmUrl = new URL("../wasm/arrival_wasm_bg.wasm", import.meta.url);
    const fsPath =
      wasmUrl.protocol === "file:"
        ? wasmUrl
        : wasmUrl.pathname.startsWith("/@fs/")
          ? decodeURIComponent(wasmUrl.pathname.slice(4))
          : null;
    if (fsPath === null) return false;
    const rawBytes = req.readFileSync(fsPath);
    // Copy into a realm-local Uint8Array so jsdom/vm test realms accept the buffer in WebAssembly.Module.
    const bytes = new Uint8Array(rawBytes);
    wasmBindings.initSync({ module: bytes });
    initialized = true;
    return true;
  } catch {
    return false;
  }
}

/** Synchronously initialize the syntax Wasm module from a precompiled `WebAssembly.Module` or bytes (e.g. `workerd` or Worker). */
export function initSyntaxWasmSync(moduleOrBytes: wasmBindings.SyncInitInput): SyntaxWasmApi {
  if (!initialized) {
    wasmBindings.initSync({ module: moduleOrBytes });
    initialized = true;
  }
  return wasmBindings;
}

/** Asynchronously initialize the syntax Wasm module (Browser main thread, Worker, SharedWorker). */
export async function initSyntaxWasm(input?: wasmBindings.InitInput): Promise<SyntaxWasmApi> {
  if (initialized) return wasmBindings;
  if (tryNodeSyncInit()) return wasmBindings;
  if (initPromise !== null) return initPromise;
  initPromise = (async () => {
    const source = input ?? new URL("../wasm/arrival_wasm_bg.wasm", import.meta.url);
    await wasmBindings.default({ module_or_path: source });
    initialized = true;
    return wasmBindings;
  })().catch((error: unknown) => {
    initPromise = null;
    throw error;
  });
  return initPromise;
}

/** Return the active Wasm bindings if ready (auto-initializes synchronously on Node 22+), or `null` if not yet initialized. */
export function getSyntaxWasmSync(): SyntaxWasmApi | null {
  if (initialized) return wasmBindings;
  if (tryNodeSyncInit()) return wasmBindings;
  return null;
}

/** Return the active Wasm bindings (auto-initializing synchronously on Node 22+), or throw if not yet initialized. */
export function requireSyntaxWasm(): SyntaxWasmApi {
  const wasm = getSyntaxWasmSync();
  if (wasm === null) {
    throw new Error(
      "arrival-syntax Wasm module is not initialized; call await initSyntaxWasm() or initSyntaxWasmSync(bytes) first.",
    );
  }
  return wasm;
}

export function getSyntaxEngineMode(): SyntaxEngineMode {
  return "rust";
}

export function isSyntaxWasmReady(): boolean {
  return initialized || tryNodeSyncInit();
}

interface RawWasmSyntaxError {
  readonly code: string;
  readonly message: string;
  readonly span: Span;
  readonly unterminated?: boolean;
  readonly hint?: string;
}

/** Convert a structured error object thrown from `arrival_wasm` back into an `ArrivalSyntaxError` instance. */
export function rethrowSyntaxError(err: unknown): never {
  if (err instanceof ArrivalSyntaxError) throw err;
  if (typeof err === "object" && err !== null && "code" in err && "message" in err && "span" in err) {
    const raw = err as RawWasmSyntaxError;
    throw new ArrivalSyntaxError(raw.code, raw.message, raw.span, {
      unterminated: raw.unterminated,
      hint: raw.hint,
    });
  }
  throw err;
}
