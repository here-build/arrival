import * as wasmBindings from "../../wasm/arrival_engine_wasm.js";

export type EngineWasmApi = typeof wasmBindings;

const loaderState: {
  initialized: boolean;
  initPromise: Promise<EngineWasmApi> | null;
} = {
  initialized: false,
  initPromise: null,
};

function tryNodeSyncInit(): boolean {
  if (loaderState.initialized) return true;
  if (typeof process === "undefined" || !process.versions?.node) return false;
  try {
    // Load Node's `fs` dynamically via getBuiltinModule so browser/workerd bundles stay free of node:fs imports.
    const fsMod =
      typeof process.getBuiltinModule === "function"
        ? (process.getBuiltinModule("node:fs") as { readFileSync: (url: URL | string) => Uint8Array } | undefined)
        : undefined;
    if (!fsMod) return false;
    const wasmUrl = new URL("../../wasm/arrival_engine_wasm_bg.wasm", import.meta.url);
    const fsPath =
      wasmUrl.protocol === "file:"
        ? wasmUrl
        : wasmUrl.pathname.startsWith("/@fs/")
          ? decodeURIComponent(wasmUrl.pathname.slice(4))
          : null;
    if (fsPath === null) return false;
    const rawBytes = fsMod.readFileSync(fsPath);
    // Copy into a realm-local Uint8Array so jsdom/vm test realms accept the buffer in WebAssembly.Module.
    const bytes = new Uint8Array(rawBytes);
    wasmBindings.initSync({ module: bytes });
    loaderState.initialized = true;
    return true;
  } catch {
    return false;
  }
}

/** Synchronously initialize the Arrival engine Wasm module from a precompiled `WebAssembly.Module` or bytes (e.g. `workerd` or Worker). */
export function initArrivalWasmSync(moduleOrBytes: wasmBindings.SyncInitInput): EngineWasmApi {
  if (!loaderState.initialized) {
    wasmBindings.initSync({ module: moduleOrBytes });
    loaderState.initialized = true;
    loaderState.initPromise = null;
  }
  return wasmBindings;
}

/** Asynchronously initialize the Arrival engine Wasm module (Browser main thread, Worker, SharedWorker). */
export async function initArrivalWasm(input?: wasmBindings.InitInput): Promise<EngineWasmApi> {
  if (loaderState.initialized) return wasmBindings;
  if (tryNodeSyncInit()) return wasmBindings;
  if (loaderState.initPromise !== null) return loaderState.initPromise;
  loaderState.initPromise = (async () => {
    const source = input ?? new URL("../../wasm/arrival_engine_wasm_bg.wasm", import.meta.url);
    await wasmBindings.default({ module_or_path: source });
    loaderState.initialized = true;
    return wasmBindings;
  })().catch((error: unknown) => {
    loaderState.initPromise = null;
    throw error;
  });
  return loaderState.initPromise;
}

/** Return the active Wasm bindings if ready (auto-initializes synchronously on Node >=22), or `null` if not yet initialized. */
export function getArrivalWasmSync(): EngineWasmApi | null {
  if (loaderState.initialized) return wasmBindings;
  if (tryNodeSyncInit()) return wasmBindings;
  return null;
}

export function isArrivalWasmReady(): boolean {
  return loaderState.initialized || tryNodeSyncInit();
}
