import { EnvCapability, parse } from "@here.build/arrival";
import { stdlibCapabilities } from "@here.build/arrival/capabilities";
import { buildWireframe, defaultWireframeBuildOptions, resumeExec, SigmaStore } from "@here.build/arrival/provenance";
import { describe, expect, it } from "vitest";

import { wireframeToFlowGraph } from "../analysis.js";
import { ResultHandle } from "../reflect/result-handle.js";
import { dagOf, whereOf, whyOf } from "../reflect/handle-provenance.js";

describe("R2 Fix 3 — ResultHandle.fromSigma polyglot root & cross-source wireframeToFlowGraph", () => {
  it("1. ResultHandle.fromSigma root whyOf(h) and whereOf(h) on {...} include all symbol.define inner mints", async () => {
    const cap = EnvCapability.define("test/dx-r2-sigma-polyglot-define", {
      deps: [...stdlibCapabilities],
      symbols: (sym, sz) => ({
        "inner-a": sym.rosetta`inner-a: inner source a`(
          { input: [sz.string], output: [sz.string] },
          (s: string) => `IA:${s}`,
        ),
        "inner-b": sym.rosetta`inner-b: inner source b`(
          { input: [sz.string], output: [sz.string] },
          (s: string) => `IB:${s}`,
        ),
        src: sym.rosetta`src: top-level direct source`(
          { input: [sz.string], output: [sz.string] },
          (s: string) => `TOP:${s}`,
        ),
        "cap-def": sym.define`cap-def: calls two inner ports`(
          { input: [sz.string], output: [sz.string] },
          `(lambda (k) (string-append (inner-a k) "+" (inner-b k)))`,
        ),
      }),
    });

    const source = `{:packed (cap-def "x") :direct (src "y")}`;
    const sigma = new SigmaStore();
    const regionId = "dx-r2-sigma-polyglot-define";
    const run = await resumeExec({ source, sigma, regionId, capabilities: [cap] });
    expect(run.value).toEqual({ packed: "IA:x+IB:x", direct: "TOP:y" });

    const h = ResultHandle.fromSigma({
      value: run.value,
      sigma,
      regionId,
      source,
      basePacks: [cap],
      capabilities: { boxedValue: run.boxed },
    });

    const mints = await sigma.readMintsByCoordinate(regionId);
    expect(mints).toHaveLength(3);
    const allMintIds = mints.flatMap((m) => [...m.payload.stampIds]).sort((a, b) => a - b);

    const rootWhy = (await whyOf(h)).toSorted((a, b) => a - b);
    expect(rootWhy).toEqual(allMintIds);
    expect(rootWhy).toHaveLength(3);

    const rootWhere = await whereOf(h);
    expect(rootWhere).toHaveLength(3);
    expect(rootWhere.some((s) => s.startsWith("inner-a@"))).toBe(true);
    expect(rootWhere.some((s) => s.startsWith("inner-b@"))).toBe(true);
    expect(rootWhere.some((s) => s.startsWith("src@"))).toBe(true);
  });

  it("2. cross-source ResultHandle.fromSigma (other.scm vs workflow.scm) preserves dagOf edges and wireframeToFlowGraph layers", async () => {
    const cap = EnvCapability.define("test/dx-r2-cross-source", {
      symbols: (sym, sz) => ({
        "step-a": sym.rosetta`step-a: first stage`(
          { input: [sz.string], output: [sz.string] },
          (s: string) => `A:${s}`,
        ),
        "step-b": sym.rosetta`step-b: second stage`(
          { input: [sz.string], output: [sz.string] },
          (s: string) => `B:${s}`,
        ),
      }),
    });

    const source = `(define a (step-a "seed"))
(define b (step-b a))
b`;
    const sigma = new SigmaStore();
    const regionId = "dx-r2-cross-source";
    const run = await resumeExec({
      source,
      sourceName: "workflow.scm",
      sigma,
      regionId,
      capabilities: [cap],
    });
    expect(run.value).toBe("B:A:seed");

    const h = ResultHandle.fromSigma({
      value: run.value,
      sigma,
      regionId,
      source,
      sourceName: "other.scm",
      basePacks: [cap],
    });

    const dag = await dagOf(h);
    expect(dag).toContain(`(-> "step-a@other.scm:1:10" "step-b@other.scm:2:10")`);

    const forms = await parse(source, "other.scm");
    const wfOpts = await defaultWireframeBuildOptions({
      mintOps: ["step-a", "step-b"],
      basePacks: [cap],
    });
    const program = buildWireframe(forms, wfOpts);
    const mints = await sigma.readMintsByCoordinate(regionId);
    const fg = wireframeToFlowGraph(program, mints);

    expect(fg.edges).toEqual([
      {
        from: "step-a@other.scm:1:10",
        to: "step-b@other.scm:2:10",
        kind: "forward",
      },
    ]);
    const nodeA = fg.nodes.find((n) => n.id === "step-a@other.scm:1:10");
    const nodeB = fg.nodes.find((n) => n.id === "step-b@other.scm:2:10");
    expect(nodeA?.layer).toBe(0);
    expect(nodeB?.layer).toBe(1);
    expect(fg.nodes).toHaveLength(2);
  });

  it("3. ResultHandle.fromSigma without boxedValue answers whyOf(:at) on map capturing symbol.define without RunContextBusyError", async () => {
    const cap = EnvCapability.define("test/dx-r3-map-define-no-boxed", {
      deps: [...stdlibCapabilities],
      symbols: (sym, sz) => ({
        "fetch-items": sym.rosetta`fetch-items: list source`(
          { input: [sz.string], output: [sz.list(sz.string)] },
          async () => ["a", "b"],
        ),
        "fetch-factor": sym.rosetta`fetch-factor: scalar factor`(
          { input: [sz.string], output: [sz.number] },
          async () => 7,
        ),
        "scaled-factor": sym.define`scaled-factor: cap define template-ref`(
          { input: [sz.string], output: [sz.number] },
          `(lambda (env) (* 2 (fetch-factor env)))`,
        ),
        "score-it": sym.rosetta`score-it: pair item and factor`(
          { input: [sz.string, sz.number], output: [sz.dynamic] },
          async (id: string, factor: number) => ({ id, factor }),
        ),
      }),
    });

    const source = `
(define items (fetch-items "prod"))
(define f (scaled-factor "prod"))
(map (lambda (it) (score-it it f)) items)
`;
    const sigma = new SigmaStore();
    const regionId = "dx-r3-map-define-no-boxed";
    const run = await resumeExec({ source, sourceName: "impact.scm", sigma, regionId, capabilities: [cap] });
    expect(run.value).toEqual([
      { id: "a", factor: 14 },
      { id: "b", factor: 14 },
    ]);

    const handleNoBox = ResultHandle.fromSigma({
      value: run.value,
      sigma,
      regionId,
      source,
      sourceName: "impact.scm",
      basePacks: [cap],
      eagerStamps: true,
    });
    const itemIdWhy = await whyOf(handleNoBox, undefined, [0, "id"]);
    expect(itemIdWhy).toHaveLength(1);
    const itemIdWhere = await whereOf(handleNoBox, undefined, [0, "id"]);
    expect(itemIdWhere.some((s) => s.startsWith("score-it@"))).toBe(true);
  });
});
