import * as wasmBindings from "../wasm/arrival_mercury_wasm.js";

/** Instance interface for the Wasm-backed `WasmSemanticModel`. */
export interface WasmSemanticModelHandle {
  set_source(source: string): void;
  view_stats(): unknown;
  validate_program(): unknown;
  scan_oracle_prefix(prefix: string): unknown;
  wireframe_program(): unknown;
  compile_ts(register: string, type_facts_json: unknown): unknown;
  emit_virtual_ts(): unknown;
  free(): void;
}

/** Constructor interface for `WasmSemanticModel`. */
export type WasmSemanticModelCtor = new (source: string, manifest_json: unknown) => WasmSemanticModelHandle;

/** Input supported by `wasm-bindgen`'s async initializer (`RequestInfo | URL | Response | BufferSource | WebAssembly.Module`). */
export type MercuryWasmInitInput = wasmBindings.InitInput;

/** Input supported by `wasm-bindgen`'s sync initializer (`BufferSource | WebAssembly.Module`). */
export type MercuryWasmSyncInitInput = wasmBindings.SyncInitInput;

/** Subset of `arrival_mercury_wasm` bindings required by `@here.build/arrival-mercury`. */
export interface MercuryWasmApi {
  readonly WasmSemanticModel: WasmSemanticModelCtor;
  baseRosterManifest(): unknown;
  scanOraclePrefix?(prefix: string, manifest_json: unknown): unknown;
  encodeSchemeIdent(name: string): string;
  decodeSchemeIdent(ident: string): string;
  initSync?: (arg: { module: MercuryWasmSyncInitInput }) => unknown;
  default?: (arg: { module_or_path?: MercuryWasmInitInput }) => Promise<unknown>;
}

const loaderState: {
  activeApi: MercuryWasmApi | null;
  initPromise: Promise<MercuryWasmApi> | null;
} = {
  activeApi: null,
  initPromise: null,
};

function tryNodeSyncInit(): boolean {
  if (loaderState.activeApi !== null) return true;
  if (typeof process === "undefined" || !process.versions?.node) return false;
  try {
    // Load Node's `fs` dynamically via getBuiltinModule so browser/workerd bundles stay free of node:fs imports.
    const fsMod =
      typeof process.getBuiltinModule === "function"
        ? (process.getBuiltinModule("node:fs") as { readFileSync: (url: URL | string) => Uint8Array } | undefined)
        : undefined;
    if (!fsMod) return false;
    const wasmUrl = new URL("../wasm/arrival_mercury_wasm_bg.wasm", import.meta.url);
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
    loaderState.activeApi = wasmBindings;
    return true;
  } catch {
    return false;
  }
}

/** Register an already-initialized `arrival_mercury_wasm` module (for hosts or unit tests). */
export function setMercuryWasm(api: MercuryWasmApi): MercuryWasmApi {
  loaderState.activeApi = api;
  loaderState.initPromise = null;
  return api;
}

/** Synchronously initialize an `arrival_mercury_wasm` bindings object from a precompiled module or bytes. */
export function initMercuryWasmSync(api: MercuryWasmApi, moduleOrBytes: MercuryWasmSyncInitInput): MercuryWasmApi {
  if (loaderState.activeApi !== null) return loaderState.activeApi;
  if (typeof api.initSync === "function") {
    api.initSync({ module: moduleOrBytes });
  }
  loaderState.activeApi = api;
  loaderState.initPromise = null;
  return api;
}

/**
 * Asynchronously initialize `arrival_mercury_wasm` for `@here.build/arrival-mercury`.
 *
 * Uses synchronous `node:fs` loading on Node >=22 (via `process.getBuiltinModule`, keeping
 * browser/workerd bundles free of `node:fs`), and `fetch`/Wasm streaming in browsers and workers.
 */
export async function initMercuryWasm(input?: MercuryWasmInitInput): Promise<MercuryWasmApi> {
  if (loaderState.activeApi !== null) return loaderState.activeApi;
  if (input === undefined && tryNodeSyncInit()) return loaderState.activeApi!;
  if (loaderState.initPromise !== null) return loaderState.initPromise;

  loaderState.initPromise = (async () => {
    const source = input ?? new URL("../wasm/arrival_mercury_wasm_bg.wasm", import.meta.url);
    await wasmBindings.default({ module_or_path: source });
    loaderState.activeApi = wasmBindings;
    return wasmBindings;
  })().catch((error: unknown) => {
    loaderState.initPromise = null;
    throw error;
  });

  return loaderState.initPromise;
}

/** Return the initialized Mercury Wasm API (auto-initializes synchronously on Node >=22), or `null` if not yet initialized. */
export function getMercuryWasmSync(): MercuryWasmApi | null {
  if (loaderState.activeApi !== null) return loaderState.activeApi;
  if (tryNodeSyncInit()) return loaderState.activeApi;
  return null;
}

/** Return the initialized Mercury Wasm API, or throw a descriptive initialization error. */
export function requireMercuryWasm(): MercuryWasmApi {
  const api = getMercuryWasmSync();
  if (api === null) {
    throw new Error(
      "@here.build/arrival-mercury Wasm engine is not initialized. Call `await initMercuryWasm()` (or `setMercuryWasm`) before invoking compiler APIs.",
    );
  }
  return api;
}

/** Report whether the Mercury Wasm engine is ready for synchronous calls. */
export function isMercuryWasmReady(): boolean {
  return loaderState.activeApi !== null || tryNodeSyncInit();
}

/** Return the merged static `CapabilityManifest` covering all of Arrival's `BASE_ROSTER`. */
export function baseRosterManifest(): unknown {
  return requireMercuryWasm().baseRosterManifest();
}
