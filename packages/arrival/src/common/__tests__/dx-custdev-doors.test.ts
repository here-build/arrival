import { describe, expect, it } from "vitest";
import { EnvCapability } from "../capability.js";
import { stdlibCapabilities } from "../../capabilities/index.js";
import { WorldFlipError } from "../../errors.js";
import { exec, execState, validateSource } from "../../eval/generator-exec.js";

describe("Inhuman Custdev Block B — boundary errors-as-doors", () => {
  it("EnvCapability.define throws an educational TypeError door when called with { name } or bare callback", () => {
    expect(() => EnvCapability.define({ name: "bad/cap" } as never, undefined as never)).toThrow(
      /EnvCapability\.define\(name, spec\): arg 1 must be a non-empty capability name string/,
    );
    expect(() => EnvCapability.define("bad/cap", (() => ({})) as never)).toThrow(
      /EnvCapability\.define\("bad\/cap", spec\): arg 2 must be a spec object .* not a bare factory function/,
    );
    expect(() => EnvCapability.define("bad/cap", {} as never)).toThrow(
      /EnvCapability\.define\("bad\/cap", spec\): arg 2 must be a spec object with a `symbols:/,
    );
  });

  it("execState and validateSource throw a clear TypeError door when capabilities is a single pack instead of an array", async () => {
    const singleCap = EnvCapability.define("test/single-pack", {
      symbols: () => ({}),
    });

    await expect(execState("(+ 1 2)", { capabilities: singleCap as never })).rejects.toThrow(
      /execState\(\.\.\., \{ capabilities \}\): `capabilities` must be an iterable array.*single EnvCapability \("test\/single-pack"\)/,
    );
    await expect(validateSource("(+ 1 2)", { capabilities: singleCap as never })).rejects.toThrow(
      /validateSource\(\.\.\., \{ capabilities \}\): `capabilities` must be an iterable array.*single EnvCapability \("test\/single-pack"\)/,
    );
  });

  it("reports nested unresolved Promises explicitly instead of dumping truncated {} object JSON", async () => {
    const cap = EnvCapability.define("test/promise-leaf-door", {
      deps: [...stdlibCapabilities],
      symbols: (symbol, z) => ({
        "fetch-claim": symbol.rosetta`fetch-claim: returns nested promise`(
          { input: [], output: [z.dynamic] },
          async function () {
            return { id: "c1", at: { source: Promise.resolve("wikipedia") } };
          },
        ),
        "format-verdict": symbol.define`format-verdict: consumes typed dict`(
          {
            input: [z.dict({ id: z.string, at: z.dict({ source: z.string }) })],
            output: [z.string],
            effectful: false,
          },
          `(lambda (d) (@ (@ d :at) :source))`,
        ),
      }),
    });

    const rejected = await exec(`(format-verdict (fetch-claim))`, { capabilities: [cap] }).catch(
      (error: Error) => error,
    );
    expect(rejected).toBeInstanceOf(Error);
    const msg = (rejected as Error).message;
    expect(msg).toContain("arg 1.at.source");
    expect(msg).toContain("got Promise");
    expect(msg).toContain(
      "unresolved Promise — await nested Promises inside symbol.rosetta before returning to Scheme",
    );
  });

  it("WorldFlipError guides callers away from z.procedure(..., z.dynamic) returning boxed AValues", async () => {
    const cap = EnvCapability.define("test/world-flip-proc-hint", {
      symbols: (symbol, z) => ({
        "bad/map": symbol.rosetta`bad/map: dynamic procedure callback`(
          { input: [z.procedure(z.number, z.dynamic)], output: [z.dynamic] },
          async function (fn) {
            return fn(1);
          },
        ),
      }),
    });

    const rejected = await exec(`(bad/map (lambda (x) (+ x 1)))`, { capabilities: [cap] }).catch(
      (error: Error) => error,
    );
    expect(rejected).toBeInstanceOf(Error);
    const msg = (rejected as Error).message;
    expect(msg).toContain("illegal world flip");
    expect(msg).toContain("z.procedure(..., z.dynamic)");
    expect(new WorldFlipError("bad/map", "AExact").message).toContain("z.procedure(..., z.dynamic)");
  });
});
