import { disposeRunContext, EnvCapability, LexicalScope, execState, parse, toJS } from "@here.build/arrival";
import { flushEmission, SigmaStore } from "@here.build/arrival/provenance";
import { describe, expect, it } from "vitest";

import { EvalTrace, loadTraceArtifact, serializeTrace, traceToRegions } from "../index.js";
import { blastOf, dagOf, whereOf } from "../reflect/handle-provenance.js";
import { ResultHandle } from "../reflect/result-handle.js";

let seq = 0;

describe("dx-r1 — TraceArtifact JSON roundtrip & ResultHandle.fromSigma sourceName", () => {
  it("1. loadTraceArtifact(JSON.parse(JSON.stringify(serializeTrace(trace)))).graph equals traceToRegions(trace) strictly", async () => {
    const cap = EnvCapability.define("test/dx-r1-roundtrip", {
      symbols: (sym, schema) => ({
        "read-item": sym.rosetta`read-item: deterministic source`(
          { input: [schema.string], output: [schema.string] },
          (s: string) => `item:${s}`,
        ),
      }),
    });

    const trace = new EvalTrace();
    await execState(
      `(define xs (map (lambda (s) (read-item s)) (list "a" "b")))
       (if (string=? (car xs) "item:a") (read-item (cadr xs)) "fallback")`,
      {
        scope: LexicalScope.fresh(`dx-r1-rt-${seq++}`),
        tap: trace,
        capabilities: [cap],
      },
    );

    const expected = traceToRegions(trace);
    const wirePayload = JSON.stringify(serializeTrace(trace));
    const wireJson: unknown = JSON.parse(wirePayload);
    const loaded = loadTraceArtifact(wireJson as ReturnType<typeof serializeTrace>).graph;

    expect(loaded).toStrictEqual(expected);
  });

  it("2. ResultHandle.fromSigma threads sourceName into parse so dagOf/blastOf match 'main.scm' spans and preserve edges", async () => {
    const cap = EnvCapability.define("test/dx-r1-fromsigma", {
      symbols: (sym, schema) => ({
        "step-a": sym.rosetta`step-a: first step`(
          { input: [schema.string], output: [schema.string] },
          (s: string) => `A:${s}`,
        ),
        "step-b": sym.rosetta`step-b: second step`(
          { input: [schema.string], output: [schema.string] },
          (s: string) => `B:${s}`,
        ),
      }),
    });

    const source = `(define x (step-a "in"))\n(step-b x)`;
    const explicitForms = await parse(source, "main.scm");
    const sigma = new SigmaStore();
    const regionId = `dx-r1-fromsigma-${seq++}`;
    const emission = sigma.emissionFor(regionId, {
      templateHash: regionId,
      ordinalPath: [0],
      regionEpoch: "e0",
    });
    const run = await execState(source, {
      scope: LexicalScope.fresh(`dx-r1-fromsigma-run-${seq++}`),
      program: { forms: explicitForms, source: "main.scm", strict: false },
      emission,
      capabilities: [cap],
    });
    await flushEmission(emission);
    await disposeRunContext(run.runCtx);

    const boxed = run.values.at(-1)!;
    const peeled = toJS(boxed);

    const withSourceName = ResultHandle.fromSigma({
      value: peeled,
      sigma,
      regionId,
      source,
      sourceName: "main.scm",
      basePacks: [cap],
      capabilities: { boxedValue: boxed },
    });

    const withForms = ResultHandle.fromSigma({
      value: peeled,
      sigma,
      regionId,
      source,
      forms: explicitForms,
      basePacks: [cap],
      capabilities: { boxedValue: boxed },
    });

    const dagFromSourceName = await dagOf(withSourceName);
    const dagFromForms = await dagOf(withForms);

    expect(dagFromSourceName).toBe(dagFromForms);
    expect(dagFromSourceName).toContain("step-a@main.scm:1:10");
    expect(dagFromSourceName).toContain("step-b@main.scm:2:0");
    expect(dagFromSourceName).toContain("(-> ");

    const locs = await whereOf(withSourceName);
    expect(locs).toContain("step-a@main.scm:1:10");
    const cone = await blastOf(withSourceName, "step-a@main.scm:1:10");
    expect(cone).toContain("step-b@main.scm:2:0");
  });
});
