/**
 * Zero-Trace Execution Graph Logic Suite (`SigmaExecutionCapture`, `SigmaProgressProjector`,
 * P15 parity vs `EvalTrace`, and P18 parallel fan segment stripping).
 */
import { configure } from "mobx";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { disposeRunContext, execState, LexicalScope, parse } from "@here.build/arrival";
import { flushEmission, SigmaStore } from "@here.build/arrival/provenance";

import { attachDataflow } from "../dataflow.js";
import { buildPlan } from "../build-plan.js";
import { createExecutionCapture } from "../capture.js";
import type { Plan, Vocabulary } from "../plan.js";
import { ProgressProjector, type FrameInstanceLike } from "../progress.js";
import { toRenderGraph } from "../render-graph.js";
import { SigmaExecutionCapture, SigmaProgressProjector } from "../sigma-progress.js";
import type { RenderFrame, RenderStep } from "../types.js";
import { Gate, ioCapability, start, until } from "./program-harness.js";

let seq = 0;

async function makePlan(src: string, symbols: readonly string[], vocabulary: Vocabulary): Promise<Plan> {
  const forms = await parse(src);
  const symSet = new Set(symbols);
  return attachDataflow(buildPlan({ forms, symbols: symSet, vocabulary }), {
    forms,
    symbols: symSet,
    vocabulary,
  });
}

beforeAll(() => configure({ enforceActions: "observed" }));
afterAll(() => configure({ enforceActions: "never" }));

describe("Wave 4 Logic — SigmaExecutionCapture, SigmaProgressProjector & P18 Fan Attribution", () => {
  let vocabulary: Vocabulary;

  beforeAll(async () => {
    const st = await execState("(begin)", {
      scope: LexicalScope.fresh("w4-eg-logic-vocab"),
      capabilities: [ioCapability(new Gate())],
      config: {},
    });
    vocabulary = new Map(st.runCtx.vocabulary);
    await disposeRunContext(st.runCtx);
  });

  it("1. projects live running -> resolved and running -> rejected transitions without EvalTrace", async () => {
    const src = `(define a (io "first"))
(io a)`;
    const symbols = ["io"];
    const plan = await makePlan(src, symbols, vocabulary);
    const gate = new Gate();
    gate.hold = true;

    const sigma = new SigmaStore();
    const regionId = `w4-eg-live-${seq++}`;
    const capture = new SigmaExecutionCapture(sigma, regionId, { symbols });
    const projector = new SigmaProgressProjector(plan, capture, { symbols });

    const emission = capture.emission({
      templateHash: regionId,
      ordinalPath: [0],
      regionEpoch: "e0",
    });
    const runDone = execState(src, {
      scope: LexicalScope.fresh(`w4-eg-run-${seq++}`),
      emission,
      capabilities: [ioCapability(gate)],
      config: {},
    }).then(async (state) => {
      await flushEmission(emission);
      await disposeRunContext(state.runCtx);
    });

    await until(() => gate.held.length === 1);
    projector.update("running");
    const midGraph = toRenderGraph(plan, projector);
    const runningSteps = midGraph.nodes.filter((n): n is RenderStep => n.kind === "step" && n.state === "running");
    expect(runningSteps).toHaveLength(1);
    expect(runningSteps[0]!.symbol).toBe("io");

    gate.release("first");
    await until(() => gate.held.length === 1);
    expect(gate.held[0]!.arg).toBe("first!");
    gate.releaseAll();
    await runDone;

    projector.update("resolved");
    const doneGraph = toRenderGraph(plan, projector);
    const resolvedSteps = doneGraph.nodes.filter((n): n is RenderStep => n.kind === "step" && n.state === "resolved");
    expect(resolvedSteps).toHaveLength(2);
    expect(String(resolvedSteps[0]!.output.value)).toBe("first!");
    expect(String(resolvedSteps[1]!.output.value)).toBe("first!!");

    const failSrc = `(fail "boom")`;
    const failPlan = await makePlan(failSrc, ["fail"], vocabulary);
    const failRegion = `w4-eg-fail-${seq++}`;
    const failCapture = new SigmaExecutionCapture(sigma, failRegion, { symbols: ["fail"] });
    const failProjector = new SigmaProgressProjector(failPlan, failCapture, { symbols: ["fail"] });
    const failEmission = failCapture.emission({
      templateHash: failRegion,
      ordinalPath: [0],
      regionEpoch: "e0",
    });
    await expect(
      execState(failSrc, {
        scope: LexicalScope.fresh(`w4-eg-failrun-${seq++}`),
        emission: failEmission,
        capabilities: [ioCapability(new Gate())],
        config: {},
      }),
    ).rejects.toThrow(/fail boom/);
    await flushEmission(failEmission);

    failProjector.update("rejected");
    const failGraph = toRenderGraph(failPlan, failProjector);
    const rejSteps = failGraph.nodes.filter((n): n is RenderStep => n.kind === "step" && n.state === "rejected");
    expect(rejSteps).toHaveLength(1);
    expect(String(rejSteps[0]!.output.error)).toContain("fail boom");
  });

  it("2. capture.syncFromSigma() rehydrates finished SigmaStore without live onCrossing events", async () => {
    const src = `(define a (io "alpha"))
(io (string-append a ":beta"))`;
    const symbols = ["io"];
    const plan = await makePlan(src, symbols, vocabulary);
    const sigma = new SigmaStore();
    const regionId = `w4-eg-cold-${seq++}`;
    const plainEmission = sigma.emissionFor(regionId, {
      templateHash: regionId,
      ordinalPath: [0],
      regionEpoch: "e0",
    });

    const state = await execState(src, {
      scope: LexicalScope.fresh(`w4-eg-coldrun-${seq++}`),
      emission: plainEmission,
      capabilities: [ioCapability(new Gate())],
      config: {},
    });
    await flushEmission(plainEmission);
    await disposeRunContext(state.runCtx);

    const rehydrated = new SigmaExecutionCapture(sigma, regionId, { symbols });
    expect(rehydrated.records()).toHaveLength(0);
    await rehydrated.syncFromSigma();
    expect(rehydrated.records()).toHaveLength(2);

    const projector = new SigmaProgressProjector(plan, rehydrated, { symbols }).update("resolved");
    const graph = toRenderGraph(plan, projector);
    const steps = graph.nodes.filter((n) => n.kind === "step");
    expect(steps).toHaveLength(2);
    expect(steps.every((s) => s.state === "resolved")).toBe(true);
    expect(steps.map((s) => String(s.output.value))).toEqual(["alpha!", "alpha!:beta!"]);
  });

  it("3. P15 parity: SigmaProgressProjector matches legacy ProgressProjector over EvalTrace", async () => {
    const src = `(define a (io "x"))
(io a)`;
    const symbols = ["io"];
    const plan = await makePlan(src, symbols, vocabulary);

    const trace = createExecutionCapture(symbols);
    await start(src, trace, new Gate()).done;
    const traceProj = new ProgressProjector(plan, trace, { symbols }).update("resolved");
    const traceGraph = toRenderGraph(plan, traceProj);

    const sigma = new SigmaStore();
    const regionId = `w4-eg-parity-${seq++}`;
    const capture = new SigmaExecutionCapture(sigma, regionId, { symbols });
    const emission = capture.emission({
      templateHash: regionId,
      ordinalPath: [0],
      regionEpoch: "e0",
    });
    const st = await execState(src, {
      scope: LexicalScope.fresh(`w4-eg-parityrun-${seq++}`),
      emission,
      capabilities: [ioCapability(new Gate())],
      config: {},
    });
    await flushEmission(emission);
    await disposeRunContext(st.runCtx);

    const sigmaProj = new SigmaProgressProjector(plan, capture, { symbols }).update("resolved");
    const sigmaGraph = toRenderGraph(plan, sigmaProj);

    const summarize = (g: ReturnType<typeof toRenderGraph>) =>
      g.nodes
        .filter((n) => n.kind === "step")
        .map((n) => ({
          span: n.span,
          symbol: n.symbol,
          state: n.state,
          output: String(n.output.value),
        }));

    expect(summarize(sigmaGraph)).toEqual(summarize(traceGraph));
    expect(sigmaGraph.edges.length).toBe(traceGraph.edges.length);
  });

  it("4. strips P18 parallel fan branch markers in resolveBodyFor during live & syncFromSigma projection (Bug #1)", async () => {
    const src = `(list (map (lambda (x) (io x)) '("a" "b")) (map (lambda (y) (io y)) '("c" "d")))`;
    const symbols = ["io"];
    const plan = await makePlan(src, symbols, vocabulary);

    const sigma = new SigmaStore();
    const regionId = `w4-eg-p18-${seq++}`;
    const capture = new SigmaExecutionCapture(sigma, regionId, { symbols });
    const emission = capture.emission({
      templateHash: regionId,
      ordinalPath: [0],
      regionEpoch: "e0",
    });
    const state = await execState(src, {
      scope: LexicalScope.fresh(`w4-eg-p18run-${seq++}`),
      emission,
      capabilities: [ioCapability(new Gate())],
      config: {},
    });
    await flushEmission(emission);
    await disposeRunContext(state.runCtx);

    const mints = await sigma.readMintsByCoordinate(regionId);
    expect(mints).toHaveLength(4);
    expect(mints.some((m) => m.record.id.ordinalPath.includes(-1))).toBe(true);

    const collectParOutputs = (proj: SigmaProgressProjector): string[] => {
      const rootBody = proj.root.bodies[0]!;
      const parFrames = rootBody.items.filter(
        (item): item is FrameInstanceLike => item.kind === "frame" && item.frame === "par",
      );
      expect(parFrames).toHaveLength(2);
      for (const pf of parFrames) expect(pf.bodies).toHaveLength(2);
      return parFrames
        .flatMap((pf) => pf.bodies.flatMap((b) => b.items))
        .filter((item) => item.kind === "step")
        .map((s) => String(proj.valuesOf(s).output))
        .toSorted();
    };

    const liveProj = new SigmaProgressProjector(plan, capture, { symbols }).update("resolved");
    expect(liveProj.counters.unplanned).toBe(0);
    expect(liveProj.counters.unplacedInvocations).toBe(0);
    expect(collectParOutputs(liveProj)).toEqual(["a!", "b!", "c!", "d!"]);
    const liveParFrames = toRenderGraph(plan, liveProj).nodes.filter(
      (n): n is RenderFrame => n.kind === "frame" && n.frame === "par",
    );
    expect(liveParFrames).toHaveLength(2);
    expect(liveParFrames.map((f) => f.progress)).toEqual([
      { resolved: 2, running: 0, rejected: 0, pending: 0, total: 2 },
      { resolved: 2, running: 0, rejected: 0, pending: 0, total: 2 },
    ]);

    const coldCapture = new SigmaExecutionCapture(sigma, regionId, { symbols });
    await coldCapture.syncFromSigma();
    const coldProj = new SigmaProgressProjector(plan, coldCapture, { symbols }).update("resolved");
    expect(coldProj.counters.unplanned).toBe(0);
    expect(coldProj.counters.unplacedInvocations).toBe(0);
    expect(collectParOutputs(coldProj)).toEqual(["a!", "b!", "c!", "d!"]);
    const coldParFrames = toRenderGraph(plan, coldProj).nodes.filter(
      (n): n is RenderFrame => n.kind === "frame" && n.frame === "par",
    );
    expect(coldParFrames.map((f) => f.progress)).toEqual([
      { resolved: 2, running: 0, rejected: 0, pending: 0, total: 2 },
      { resolved: 2, running: 0, rejected: 0, pending: 0, total: 2 },
    ]);
  });
});
