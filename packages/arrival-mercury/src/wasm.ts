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
export type MercuryWasmInitInput = string | URL | Request | Response | ArrayBuffer | ArrayBufferView | object;

/** Input supported by `wasm-bindgen`'s sync initializer (`BufferSource | WebAssembly.Module`). */
export type MercuryWasmSyncInitInput = ArrayBuffer | ArrayBufferView | object;

/** Subset of `arrival_engine_wasm` bindings required by `@here.build/arrival-mercury`. */
export interface MercuryWasmApi {
  readonly WasmSemanticModel: WasmSemanticModelCtor;
  baseRosterManifest(): unknown;
  encodeSchemeIdent(name: string): string;
  decodeSchemeIdent(ident: string): string;
  initSync?: (arg: { module: MercuryWasmSyncInitInput }) => unknown;
  default?: (arg: { module_or_path?: MercuryWasmInitInput }) => Promise<unknown>;
}

interface ArrivalWasmHostModule {
  readonly initArrivalWasm?: (input?: MercuryWasmInitInput) => Promise<MercuryWasmApi>;
  readonly getArrivalWasmSync?: () => MercuryWasmApi | null;
}

let activeApi: MercuryWasmApi | null = null;
let initPromise: Promise<MercuryWasmApi> | null = null;

function isMercuryWasmApi(value: unknown): value is MercuryWasmApi {
  if (typeof value !== "object" || value === null) return false;
  return (
    "WasmSemanticModel" in value &&
    typeof value.WasmSemanticModel === "function" &&
    "baseRosterManifest" in value &&
    typeof value.baseRosterManifest === "function" &&
    "encodeSchemeIdent" in value &&
    typeof value.encodeSchemeIdent === "function" &&
    "decodeSchemeIdent" in value &&
    typeof value.decodeSchemeIdent === "function"
  );
}

function readNodeWasmBytes(wasmUrl: URL): Uint8Array | null {
  if (typeof process === "undefined" || !process.versions?.node) return null;
  try {
    // Load Node's `fs` dynamically without a static top-level import so browser/workerd bundles stay clean.
    const fs =
      typeof process.getBuiltinModule === "function"
        ? (process.getBuiltinModule("node:fs") as { readFileSync: (url: URL) => Uint8Array } | undefined)
        : undefined;
    if (!fs) return null;
    return fs.readFileSync(wasmUrl);
  } catch {
    return null;
  }
}

async function tryInitViaArrivalWasmHost(input?: MercuryWasmInitInput): Promise<MercuryWasmApi | null> {
  try {
    const specifier = "@here.build/arrival/wasm-host";
    const host = (await import(/* @vite-ignore */ specifier)) as ArrivalWasmHostModule;
    if (typeof host.getArrivalWasmSync === "function") {
      const existing = host.getArrivalWasmSync();
      if (isMercuryWasmApi(existing)) return existing;
    }
    if (typeof host.initArrivalWasm === "function") {
      const loaded = await host.initArrivalWasm(input);
      if (isMercuryWasmApi(loaded)) return loaded;
    }
    return null;
  } catch {
    return null;
  }
}

/** Register an already-initialized `arrival_engine_wasm` module (for hosts or unit tests). */
export function setMercuryWasm(api: MercuryWasmApi): MercuryWasmApi {
  activeApi = api;
  return api;
}

/** Synchronously initialize an `arrival_engine_wasm` bindings object from a precompiled module or bytes. */
export function initMercuryWasmSync(api: MercuryWasmApi, moduleOrBytes: MercuryWasmSyncInitInput): MercuryWasmApi {
  if (activeApi !== null) return activeApi;
  if (typeof api.initSync === "function") {
    api.initSync({ module: moduleOrBytes });
  }
  activeApi = api;
  return api;
}

/**
 * Asynchronously initialize `arrival_engine_wasm` for `@here.build/arrival-mercury`.
 *
 * Prefers `@here.build/arrival/wasm-host` when exported by the workspace, and falls back
 * to loading `../../arrival/wasm/arrival_engine_wasm.js` (and reading its `.wasm` bytes on Node 22+).
 */
export async function initMercuryWasm(input?: MercuryWasmInitInput): Promise<MercuryWasmApi> {
  if (activeApi !== null) return activeApi;
  if (initPromise !== null) return initPromise;

  initPromise = (async () => {
    const fromHost = await tryInitViaArrivalWasmHost(input);
    if (fromHost !== null) {
      activeApi = fromHost;
      return fromHost;
    }

    const jsUrl = new URL("../../arrival/wasm/arrival_engine_wasm.js", import.meta.url);
    const mod: unknown = await import(/* @vite-ignore */ jsUrl.href);
    if (!isMercuryWasmApi(mod)) {
      throw new Error("arrival_engine_wasm module does not expose the expected Mercury API");
    }

    if (input !== undefined && typeof mod.default === "function") {
      await mod.default({ module_or_path: input });
    } else {
      const wasmUrl = new URL("../../arrival/wasm/arrival_engine_wasm_bg.wasm", import.meta.url);
      const nodeBytes = readNodeWasmBytes(wasmUrl);
      if (nodeBytes !== null && typeof mod.initSync === "function") {
        mod.initSync({ module: nodeBytes });
      } else if (typeof mod.default === "function") {
        await mod.default({ module_or_path: wasmUrl });
      } else {
        throw new TypeError("arrival_engine_wasm module exposes neither initSync nor default initializer");
      }
    }

    activeApi = mod;
    return mod;
  })().catch((error: unknown) => {
    initPromise = null;
    throw error;
  });

  return initPromise;
}

/** Return the initialized Mercury Wasm API, or `null` if `initMercuryWasm()` has not completed. */
export function getMercuryWasmSync(): MercuryWasmApi | null {
  return activeApi;
}

/** Return the initialized Mercury Wasm API, or throw a descriptive initialization error. */
export function requireMercuryWasm(): MercuryWasmApi {
  if (activeApi === null) {
    throw new Error(
      "@here.build/arrival-mercury Wasm engine is not initialized. Call `await initMercuryWasm()` (or `setMercuryWasm`) before invoking compiler APIs.",
    );
  }
  return activeApi;
}

/** Report whether the Mercury Wasm engine is ready for synchronous calls. */
export function isMercuryWasmReady(): boolean {
  return activeApi !== null;
}

/** Return the merged static `CapabilityManifest` covering all of Arrival's `BASE_ROSTER`. */
export function baseRosterManifest(): unknown {
  return requireMercuryWasm().baseRosterManifest();
}
