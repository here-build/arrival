/**
 * Browser-bundle safety law: importing `@here.build/arrival` (or any subpath) MUST NOT
 * touch Wasm during module evaluation, before user code can call `await initArrivalWasm()`.
 */
import { describe, expect, it, vi } from "vitest";

let allowWasm = false;

vi.mock("../engine-loader.js", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../engine-loader.js")>();
  return {
    ...actual,
    getArrivalWasmSync: () => (allowWasm ? actual.getArrivalWasmSync() : null),
    isArrivalWasmReady: () => (allowWasm ? actual.isArrivalWasmReady() : false),
  };
});

describe("browser-safe lazy module evaluation (no eager top-level Wasm calls)", () => {
  it("imports every public entrypoint before initArrivalWasm(), then hydrates lazily once ready", async () => {
    allowWasm = false;

    const [
      { EnvCapability },
      rootMod,
      capsMod,
      schemaMod,
      overridableMod,
      lspMod,
      provMod,
      baseRosterMod,
      vocabMod,
      loaderMod,
    ] = await Promise.all([
      import("../../common/capability.js"),
      import("../../index.js"),
      import("../../capabilities/index.js"),
      import("../../capabilities/schema.js"),
      import("../../capabilities/overridable.js"),
      import("../../lsp-internals/index.js"),
      import("../../provenance/index.js"),
      import("../../env/base-roster.js"),
      import("../../env/vocabulary.js"),
      import("../../env/rust-capability-loader.js"),
    ]);

    expect(typeof rootMod.exec).toBe("function");
    expect(typeof vocabMod.buildVocabularyMetadata).toBe("function");
    expect(Array.isArray(baseRosterMod.BASE_ROSTER)).toBe(true);
    expect(Array.isArray(capsMod.stdlibCapabilities)).toBe(true);
    expect(Array.isArray(lspMod.BASE_ROSTER)).toBe(true);
    expect(typeof provMod.parseProgram).toBe("function");

    // Lazy capabilities preserve instanceof and .name without touching Wasm.
    expect(schemaMod.schemaCapability).toBeInstanceOf(EnvCapability);
    expect(overridableMod.overridableCapability).toBeInstanceOf(EnvCapability);
    expect(schemaMod.schemaCapability.name).toBe("arrival/schema");
    expect(overridableMod.overridableCapability.name).toBe("arrival/overridable");
    expect(capsMod.schemaCapability).toBe(schemaMod.schemaCapability);
    expect(capsMod.overridableCapability).toBe(overridableMod.overridableCapability);

    // Capability metadata now lives in JS (`capability-metadata.generated.ts`), so inspecting
    // `BASE_ROSTER` and capability specs works in browsers even before `initArrivalWasm()`.
    expect(baseRosterMod.BASE_ROSTER.length).toBeGreaterThan(20);
    expect(schemaMod.schemaCapability.spec.symbols).toBeDefined();

    // Now simulate `await initArrivalWasm()` having completed.
    allowWasm = true;

    expect(baseRosterMod.BASE_ROSTER.length).toBeGreaterThan(20);
    expect([...baseRosterMod.BASE_ROSTER].every((c) => c instanceof EnvCapability)).toBe(true);
    expect(schemaMod.schemaCapability.spec.symbols).toBeDefined();
    expect(loaderMod.loadRustCapability("arrival/schema")).toBe(schemaMod.schemaCapability);
    expect(overridableMod.overridableCapability.spec.symbols).toBeDefined();
    expect(loaderMod.loadRustCapability("arrival/overridable")).toBe(overridableMod.overridableCapability);
  });
});
