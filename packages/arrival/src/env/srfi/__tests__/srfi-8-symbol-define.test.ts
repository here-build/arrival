// srfi-8-symbol-define.test.ts — SRFI-8 is doors-only under multi-return ban.
// Single export `receive` is sugar over call-with-values; both are purity-doored.
import { describe, expect, it } from "vitest";
import { exec, execInFrame } from "../../../eval/generator-exec.js";
import { PurityError } from "../../../errors.js";
const srfi8 = loadRustCapability("scheme/srfi-8");
import type { ResolvingAmbient } from "../../AmbientRuntime.js";
import { DoorProcedure } from "../../../values/primitives/ACallable.js";
import { freshEnv } from "../../../__tests__/_fresh-env.js";
import { buildVocabulary } from "../../vocabulary.js";
import { harvestContracts } from "../../../__tests__/_symbols-harvest.js";
import { loadRustCapability } from "../../rust-capability-loader.js";

const evalScheme = (env: unknown, src: unknown): unknown => execInFrame(src as string, env as ResolvingAmbient);

describe("scheme/srfi-8 — doors-only (all-or-nothing multi-return ban)", () => {
  it("receive is kind door", () => {
    const symbols = harvestContracts(srfi8.spec.symbols);
    expect(Object.keys(symbols)).toEqual(["receive"]);
    expect(symbols.receive?.kind).toBe("door");
  });

  it("bakes standalone without bake FV errors", async () => {
    await expect(buildVocabulary([srfi8], undefined, evalScheme)).resolves.not.toThrow();
  });

  it("receive binds as DoorProcedure and fires PurityError", async () => {
    const env = await freshEnv();
    expect(env.get("receive")).toBeInstanceOf(DoorProcedure);
    let caught: unknown;
    try {
      await exec("(receive 1 2)");
    } catch (error) {
      caught = error;
    }
    expect(caught).toBeDefined();
    const purity = caught instanceof PurityError || (caught as { cause?: unknown })?.cause instanceof PurityError;
    expect(purity).toBe(true);
    expect((caught as Error).message).toMatch(
      /multiple-value returns are omitted from arrival by design|continuation arity/,
    );
  });
});
