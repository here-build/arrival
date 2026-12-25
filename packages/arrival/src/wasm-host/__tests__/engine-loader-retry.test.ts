import { afterEach, describe, expect, it, vi } from "vitest";

describe("initArrivalWasm loader hardening", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.resetModules();
  });

  it("clears initPromise after a transient failure so a subsequent retry succeeds", async () => {
    let attempts = 0;
    const defaultMock = vi.fn(async () => {
      attempts += 1;
      if (attempts === 1) {
        throw new Error("transient network error");
      }
      return {};
    });

    // Simulate a non-Node browser environment so tryNodeSyncInit() is skipped.
    const origGetBuiltin = process.getBuiltinModule;
    vi.stubGlobal("process", { ...process, versions: {} });
    vi.doMock("../../../wasm/arrival_engine_wasm.js", () => ({
      default: defaultMock,
      initSync: vi.fn(),
    }));

    try {
      const loader = await import("../engine-loader.js");

      await expect(loader.initArrivalWasm("https://example.invalid/engine.wasm")).rejects.toThrow(
        "transient network error",
      );
      expect(loader.isArrivalWasmReady()).toBe(false);

      // Second call must retry (not return the wedged rejected promise).
      const api = await loader.initArrivalWasm("https://example.invalid/engine.wasm");
      expect(api).toBeDefined();
      expect(loader.isArrivalWasmReady()).toBe(true);
      expect(defaultMock).toHaveBeenCalledTimes(2);
    } finally {
      vi.unstubAllGlobals();
      if (origGetBuiltin !== undefined) {
        process.getBuiltinModule = origGetBuiltin;
      }
    }
  });
});
