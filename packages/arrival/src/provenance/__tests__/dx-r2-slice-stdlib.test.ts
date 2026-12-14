import { describe, expect, it } from "vitest";
import { stdlibCapabilities } from "../../capabilities/index.js";
import { EnvCapability } from "../../common/capability.js";
import { exec, execState, parse } from "../../eval/generator-exec.js";
import { toJS } from "../../membrane/rosetta.js";
import { buildSlice, buildSliceFromForms, EvalTrace, resumeExec, SigmaStore } from "../index.js";

describe("R2 Fix 3 — stdlibCapabilities, symbol.define/polyglot buildSliceFromForms, and separate-parse buildSlice", () => {
  it("1. capability using deps: [...stdlibCapabilities] whose symbol.define calls string-append, +, and list bakes cleanly and executes", async () => {
    const cap = EnvCapability.define("test/dx-r2-stdlib-dep", {
      deps: [...stdlibCapabilities],
      symbols: (sym, sz) => ({
        "fmt-summary": sym.define`fmt-summary: formats label and incremented count`(
          { input: [sz.string, sz.number], output: [sz.list(sz.string)] },
          `(lambda (label n) (list (string-append label ":" (number->string (+ n 1))) "ok"))`,
        ),
      }),
    });

    const [out] = await exec(`(fmt-summary "items" 4)`, { capabilities: [cap] });
    expect(out).toEqual(["items:5", "ok"]);
  });

  it("2. buildSliceFromForms on {...} and [...] polyglot roots includes mints from inside symbol.define and excludes dead defines", async () => {
    const cap = EnvCapability.define("test/dx-r2-polyglot-define-slice", {
      deps: [...stdlibCapabilities],
      symbols: (sym, sz) => ({
        "inner-read": sym.rosetta`inner-read: source inside define`(
          { input: [sz.string], output: [sz.string] },
          (s: string) => `IN:${s}`,
        ),
        src: sym.rosetta`src: direct source`({ input: [sz.string], output: [sz.string] }, (s: string) => `DIR:${s}`),
        "cap-def": sym.define`cap-def: capability define calling inner-read`(
          { input: [sz.string], output: [sz.string] },
          `(lambda (k) (string-append "[" (inner-read k) "]"))`,
        ),
      }),
    });

    for (const tail of [`{:packed (cap-def "x") :direct (src "y")}`, `[(cap-def "x") (src "y")]`]) {
      const source = `(define dead-unused (cap-def "dead"))
(define dead-direct (src "dead-src"))
${tail}`;
      const sigma = new SigmaStore();
      const regionId = `dx-r2-poly-${tail.startsWith("{") ? "dict" : "vec"}`;
      const run = await resumeExec({ source, sigma, regionId, capabilities: [cap] });
      expect(run.value).toBeDefined();

      const mints = await sigma.readMintsByCoordinate(regionId);
      // 4 total crossings: 2 dead + 2 live (inner-read inside cap-def + direct src).
      expect(mints).toHaveLength(4);

      const forms = await parse(source);
      const slice = buildSliceFromForms({
        forms,
        outputNode: forms.at(-1),
        mints,
      });

      expect(slice.program).not.toContain("dead-unused");
      expect(slice.program).not.toContain("dead-direct");
      expect(slice.points).toHaveLength(2);

      const deadIds = new Set(
        mints
          .filter((m) => m.payload.value === "IN:dead" || m.payload.value === "DIR:dead-src")
          .flatMap((m) => m.payload.stampIds),
      );
      for (const id of slice.points) {
        expect(deadIds.has(id)).toBe(false);
      }
    }
  });

  it("3. buildSlice(trace, separateForms.at(-1)) matches all inline provenance points on {...} and [...] despite separate parse(source)", async () => {
    const cap = EnvCapability.define("test/dx-r2-separate-parse-slice", {
      symbols: (sym, sz) => ({
        "src-a": sym.rosetta`src-a: source a`({ input: [], output: [sz.dict({ name: sz.pipe(sz.string) })] }, () => ({
          name: "Alice",
        })),
        "src-b": sym.rosetta`src-b: source b`(
          { input: [sz.string], output: [sz.string] },
          (who: string) => `risk:${who}`,
        ),
      }),
    });

    for (const source of [
      `{:a (src-a) :b (src-b "bob")}`,
      `[(src-a) (src-b "bob")]`,
      `(define cust (src-a))
{:customer (@ cust :name) :risk (src-b (@ cust :name))}`,
    ]) {
      const trace = new EvalTrace();
      const state = await execState(source, { capabilities: [cap], tap: trace });
      expect(toJS(state.values.at(-1)!)).toBeDefined();

      const separateForms = await parse(source);
      const slice = buildSlice(trace, separateForms.at(-1));
      expect(slice.points).toHaveLength(2);
      if (source.includes("define cust")) {
        expect(slice.program).toContain("(define cust (src-a))");
      }
    }
  });
});
