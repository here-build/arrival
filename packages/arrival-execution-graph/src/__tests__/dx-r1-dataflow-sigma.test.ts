import { disposeRunContext, EnvCapability, execState, LexicalScope, parse } from "@here.build/arrival";
import { flushEmission, SigmaStore } from "@here.build/arrival/provenance";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { buildPlan } from "../build-plan.js";
import { attachDataflow } from "../dataflow.js";
import type { PlanFrame, Vocabulary } from "../plan.js";
import { toRenderGraph } from "../render-graph.js";
import { executionGraphCallbackRoles } from "../render-roles.js";
import { SigmaExecutionCapture, SigmaProgressProjector } from "../sigma-progress.js";
import type { RenderStep } from "../types.js";

let seq = 0;

describe("dx-r1 — dataflow capability symbol.define, HOF callbacks, and SigmaProgressProjector correlation", () => {
  let cap: EnvCapability;
  let vocabulary: Vocabulary;
  let dispose: () => Promise<void>;

  beforeAll(async () => {
    cap = EnvCapability.define("test/dx-r1-dataflow-sigma", {
      symbols: (sym, sz) => ({
        "fetch-x": sym.rosetta`fetch-x: source`(
          { input: [sz.string], output: [sz.string] },
          (s: string) => `fetched:${s}`,
        ),
        "norm-x": sym.rosetta`norm-x: pure pipe`(
          { input: [sz.string], output: [sz.pipe(sz.string)], effectful: false },
          (s: string) => s.trim(),
        ),
        "wrap-x": sym.define`wrap-x: compose fetch and norm`(
          { input: [sz.string], output: [sz.string] },
          `(lambda (raw) (norm-x (fetch-x raw)))`,
        ),
        "eg/fold": sym.rosetta`eg/fold: accumulator HOF`(
          {
            input: [sz.lambda(), sz.string, sz.array(sz.string)],
            output: [sz.string],
          },
          (_fn: unknown, init: string, _xs: readonly string[]) => init,
          { metadata: executionGraphCallbackRoles(["accumulator"]) },
        ),
        "eg/on-event": sym.rosetta`eg/on-event: outOfTime callback HOF`(
          {
            input: [sz.string, sz.procedure(sz.string, sz.string, { outOfTime: true })],
            output: [sz.string],
          },
          (_event: string, fn: (...args: unknown[]) => unknown) => String(fn("payload")),
        ),
      }),
    });

    const st = await execState("(begin)", {
      scope: LexicalScope.fresh("dx-r1-vocab"),
      capabilities: [cap],
      config: {},
    });
    if (!st.runCtx.vocabulary) throw new Error("expected vocabulary");
    vocabulary = new Map(st.runCtx.vocabulary);
    dispose = () => disposeRunContext(st.runCtx);
  });

  afterAll(async () => {
    await dispose();
  });

  it("1. attachDataflow joins capability symbol.define templates cleanly with status 'complete'", async () => {
    const src = `(define r (wrap-x (fetch-x "seed")))\n(fetch-x r)`;
    const forms = await parse(src);
    const symbols = new Set(["fetch-x", "norm-x"]);
    const plan = await attachDataflow(buildPlan({ forms, symbols, vocabulary }), {
      forms,
      symbols,
      vocabulary,
    });

    expect(plan.dataflow).toEqual({ status: "complete", missing: 0 });
    expect(plan.diagnostics.some((d) => d.includes("missing from the wireframe"))).toBe(false);
    expect(plan.diagnostics.some((d) => d.includes("no dataflow for"))).toBe(false);

    const callFrame = [...plan.byKey.values()].find(
      (item): item is PlanFrame => item.kind === "frame" && item.frame === "call" && item.label === "wrap-x",
    );
    expect(callFrame).toBeDefined();
    expect(plan.edges.some((e) => e.from.key.startsWith("fetch-x@1:18") && e.to.key === callFrame!.key)).toBe(true);
    expect(plan.edges.some((e) => e.from.key === callFrame!.key && e.to.key === "fetch-x@2:0")).toBe(true);
  });

  it("2. attachDataflow wires accumulator loop & outOfTime callback HOFs without self-loops or 'has no param' notes", async () => {
    const foldSrc = `(eg/fold (lambda (acc x) (fetch-x (string-append acc ":" x))) (fetch-x "init") (list (fetch-x "item")))`;
    const foldForms = await parse(foldSrc);
    const foldSymbols = new Set(["fetch-x", "eg/fold"]);
    const foldPlan = await attachDataflow(buildPlan({ forms: foldForms, symbols: foldSymbols, vocabulary }), {
      forms: foldForms,
      symbols: foldSymbols,
      vocabulary,
    });

    expect(foldPlan.dataflow).toEqual({ status: "complete", missing: 0 });
    expect(foldPlan.diagnostics.some((d) => d.includes("has no param"))).toBe(false);

    const loopFrame = [...foldPlan.byKey.values()].find(
      (item): item is PlanFrame => item.kind === "frame" && item.frame === "loop" && item.host === "eg/fold",
    );
    expect(loopFrame).toBeDefined();
    expect(loopFrame!.params).toEqual(["acc", "x"]);
    expect(
      foldPlan.edges.some((e) => e.from.key === loopFrame!.key && e.from.port === "out" && e.to.key === loopFrame!.key),
    ).toBe(false);
    const initStep = [...foldPlan.byKey.values()].find(
      (i) => i.kind === "step" && i.args.some((a) => a.source === `"init"`),
    );
    const itemStep = [...foldPlan.byKey.values()].find(
      (i) => i.kind === "step" && i.args.some((a) => a.source === `"item"`),
    );
    expect(initStep).toBeDefined();
    expect(itemStep).toBeDefined();
    expect(
      foldPlan.edges.some((e) => e.from.key === initStep!.key && e.to.key === loopFrame!.key && e.to.port === "in:acc"),
    ).toBe(true);
    expect(
      foldPlan.edges.some((e) => e.from.key === itemStep!.key && e.to.key === loopFrame!.key && e.to.port === "in:x"),
    ).toBe(true);

    const cbSrc = `(eg/on-event "click" (lambda (evt) (fetch-x evt)))`;
    const cbForms = await parse(cbSrc);
    const cbSymbols = new Set(["fetch-x", "eg/on-event"]);
    const cbPlan = await attachDataflow(buildPlan({ forms: cbForms, symbols: cbSymbols, vocabulary }), {
      forms: cbForms,
      symbols: cbSymbols,
      vocabulary,
    });

    expect(cbPlan.dataflow).toEqual({ status: "complete", missing: 0 });
    expect(cbPlan.diagnostics.some((d) => d.includes("has no param"))).toBe(false);

    const cbFrame = [...cbPlan.byKey.values()].find(
      (item): item is PlanFrame => item.kind === "frame" && item.frame === "callback" && item.host === "eg/on-event",
    );
    expect(cbFrame).toBeDefined();
    expect(
      cbPlan.edges.some((e) => e.from.key === cbFrame!.key && e.from.port === "out" && e.to.key === cbFrame!.key),
    ).toBe(false);
    expect(cbPlan.edges.some((e) => e.from.key === cbFrame!.key && e.from.port === "in:evt")).toBe(true);
  });

  it("3. SigmaProgressProjector correlates capability symbol.define inner crossings without 'skipped' or unplanned", async () => {
    const src = `(wrap-x "hello")`;
    const forms = await parse(src);

    const sigma = new SigmaStore();
    const regionId = `dx-r1-define-${seq++}`;
    const capture = new SigmaExecutionCapture(sigma, regionId, { symbols: ["fetch-x", "wrap-x"] });
    const emission = capture.emission({
      templateHash: regionId,
      ordinalPath: [0],
      regionEpoch: "e0",
    });

    const st = await execState(src, {
      scope: LexicalScope.fresh(`dx-r1-def-run-${seq++}`),
      emission,
      capabilities: [cap],
      config: {},
    });
    await flushEmission(emission);
    await disposeRunContext(st.runCtx);

    // Case A: expanded symbol.define (wrap-x is a call frame containing fetch-x)
    const expandedSymbols = new Set(["fetch-x"]);
    const expandedPlan = await attachDataflow(buildPlan({ forms, symbols: expandedSymbols, vocabulary }), {
      forms,
      symbols: expandedSymbols,
      vocabulary,
    });
    const expandedProj = new SigmaProgressProjector(expandedPlan, capture, {
      symbols: ["fetch-x"],
      outcome: "resolved",
    });
    expect(expandedProj.counters.unplanned).toBe(0);
    const expandedGraph = toRenderGraph(expandedPlan, expandedProj);
    expect(expandedGraph.nodes.some((n) => n.kind === "step" && n.unplanned === true)).toBe(false);
    expect(expandedGraph.nodes.some((n) => n.state === "skipped")).toBe(false);
    expect(expandedGraph.nodes.some((n) => n.kind === "step" && n.symbol === "fetch-x" && n.state === "resolved")).toBe(
      true,
    );

    // Case B: un-expanded designated symbol.define (wrap-x itself is designated as a PlanStep)
    const unexpandedSymbols = new Set(["wrap-x"]);
    const unexpandedPlan = buildPlan({ forms, symbols: unexpandedSymbols, vocabulary });
    const unexpandedProj = new SigmaProgressProjector(unexpandedPlan, capture, {
      symbols: ["wrap-x", "fetch-x"],
      outcome: "resolved",
    });
    expect(unexpandedProj.counters.unplanned).toBe(0);
    const unexpandedGraph = toRenderGraph(unexpandedPlan, unexpandedProj);
    expect(unexpandedGraph.nodes.some((n) => n.kind === "step" && n.unplanned === true)).toBe(false);
    expect(unexpandedGraph.nodes.some((n) => n.state === "skipped")).toBe(false);
    const wrapStep = unexpandedGraph.nodes.find((n): n is RenderStep => n.kind === "step" && n.symbol === "wrap-x");
    expect(wrapStep).toBeDefined();
    expect(wrapStep!.state).toBe("resolved");
    expect(wrapStep!.output.value).toBe("fetched:hello");
  });

  it("4. SigmaProgressProjector falls back to filename-normalized spans when plan and SigmaStore sourceNames differ", async () => {
    const src = `(define a (fetch-x "alpha"))\n(fetch-x a)`;
    const mainForms = await parse(src, "main.scm");
    const symbols = new Set(["fetch-x"]);
    const plan = await attachDataflow(buildPlan({ forms: mainForms, symbols, vocabulary }), {
      forms: mainForms,
      symbols,
      vocabulary,
    });

    // Run without sourceName (SigmaStore records `fetch-x@1:10`, `fetch-x@2:0`)
    const sigma = new SigmaStore();
    const regionId = `dx-r1-srcname-${seq++}`;
    const capture = new SigmaExecutionCapture(sigma, regionId, { symbols });
    const emission = capture.emission({
      templateHash: regionId,
      ordinalPath: [0],
      regionEpoch: "e0",
    });
    const st = await execState(src, {
      scope: LexicalScope.fresh(`dx-r1-src-run-${seq++}`),
      emission,
      capabilities: [cap],
      config: {},
    });
    await flushEmission(emission);
    await disposeRunContext(st.runCtx);

    const proj = new SigmaProgressProjector(plan, capture, { symbols, outcome: "resolved" });
    expect(proj.counters.unplanned).toBe(0);
    const graph = toRenderGraph(plan, proj);
    const steps = graph.nodes.filter((n) => n.kind === "step");
    expect(steps).toHaveLength(2);
    expect(steps.every((s) => s.state === "resolved" && s.unplanned !== true)).toBe(true);

    // Also verify mismatched sourceName (`other.scm` vs `main.scm`) resolves cleanly
    const otherForms = await parse(src, "other.scm");
    const otherPlan = buildPlan({ forms: otherForms, symbols, vocabulary });
    const otherProj = new SigmaProgressProjector(otherPlan, capture, { symbols, outcome: "resolved" });
    expect(otherProj.counters.unplanned).toBe(0);
    const otherGraph = toRenderGraph(otherPlan, otherProj);
    const otherSteps = otherGraph.nodes.filter((n) => n.kind === "step");
    expect(otherSteps).toHaveLength(2);
    expect(otherSteps.every((s) => s.state === "resolved" && s.unplanned !== true)).toBe(true);
  });
});
