import { disposeRunContext, execState, LexicalScope, parse } from "@here.build/arrival";
import { flushEmission, SigmaStore } from "@here.build/arrival/provenance";
import { beforeAll, describe, expect, it } from "vitest";

import { buildPlan } from "../build-plan.js";
import { attachDataflow } from "../dataflow.js";
import type { Plan, Vocabulary } from "../plan.js";
import { toRenderGraph } from "../render-graph.js";
import { SigmaExecutionCapture, SigmaProgressProjector } from "../sigma-progress.js";
import type { RenderFrame, RenderGraph } from "../types.js";
import { Gate, ioCapability, until } from "./program-harness.js";

const SYMBOLS = ["io"];
let seq = 0;

let vocabulary: Vocabulary;
beforeAll(async () => {
  const st = await execState("(begin)", {
    scope: LexicalScope.fresh("v"),
    capabilities: [ioCapability(new Gate())],
    config: {},
  });
  vocabulary = new Map(st.runCtx.vocabulary!);
  await disposeRunContext(st.runCtx);
});

async function planOf(src: string): Promise<Plan> {
  const forms = await parse(src);
  const symbols = new Set(SYMBOLS);
  return attachDataflow(buildPlan({ forms, symbols, vocabulary }), { forms, symbols, vocabulary });
}

function startSigma(src: string, gate: Gate) {
  const sigma = new SigmaStore();
  const regionId = `render-states-${seq++}`;
  const capture = new SigmaExecutionCapture(sigma, regionId, { symbols: SYMBOLS });
  const emission = capture.emission({
    templateHash: regionId,
    ordinalPath: [0],
    regionEpoch: "e0",
  });
  const done = execState(src, {
    scope: LexicalScope.fresh(`rs-run-${seq++}`),
    emission,
    capabilities: [ioCapability(gate)],
    config: {},
  }).then(
    async (state) => {
      await flushEmission(emission);
      await disposeRunContext(state.runCtx);
      return {};
    },
    (error: unknown) => ({ error }),
  );
  return { capture, done };
}

/** `${symbol} ${first arg source}` → skippedBecause, for every skipped step. */
const skips = (g: RenderGraph) =>
  Object.fromEntries(
    g.nodes.flatMap((n) =>
      n.kind === "step" && n.state === "skipped" ? [[`${n.symbol} ${n.input[0]?.source}`, n.skippedBecause]] : [],
    ),
  );

describe("skippedBecause", () => {
  it("not-taken: everything inside an arm control flow decided against", async () => {
    // The first test is the cond's selector; the second runs inside its own (untaken) arm.
    const src = `(cond ((equal? (io "n") "x") (io "one"))
      ((equal? (io "m") "y") (io "two"))
      (else (io "three")))`;
    const plan = await planOf(src);
    const { capture, done } = startSigma(src, new Gate());
    await done;
    const g = toRenderGraph(plan, new SigmaProgressProjector(plan, capture, { symbols: SYMBOLS }).update("resolved"));
    // Untaken arms stay lanes: their contents are skipped with them.
    expect(skips(g)).toEqual({ 'io "one"': "not-taken", 'io "two"': "not-taken" });
    const arms = g.nodes.filter((n) => n.kind === "frame" && n.frame === "arm" && n.state === "skipped");
    expect(arms.map((a) => (a as RenderFrame).skippedBecause)).toEqual(["not-taken", "not-taken"]);
  });

  it("not-reached: what the run never got to before it ended", async () => {
    const src = `(io "a")\n(io "b")`;
    const plan = await planOf(src);
    const gate = new Gate();
    gate.hold = true;
    const { capture, done } = startSigma(src, gate);
    const p = new SigmaProgressProjector(plan, capture, { symbols: SYMBOLS });
    await until(() => gate.held.length === 1);
    const g = toRenderGraph(plan, p.settle("cancelled").update());
    expect(skips(g)).toEqual({ 'io "b"': "not-reached" });
    gate.releaseAll();
    await done;
  });
});

describe("hosted steps inside a track", () => {
  it("follow the painted track, not the whole fan (a macro inside a map callback)", async () => {
    const src = `(map (lambda (s) (-> s (io) (io))) (list "a" "b"))`;
    const plan = await planOf(src);
    const gate = new Gate();
    gate.hold = true;
    const { capture, done } = startSigma(src, gate);
    const p = new SigmaProgressProjector(plan, capture, { symbols: SYMBOLS });
    // Finish track #0 (io "a" then io "a!") while track #1 stays parked.
    await until(() => gate.held.some((h) => h.arg === "a"));
    gate.release("a");
    await until(() => gate.held.some((h) => h.arg === "a!"));
    gate.release("a!");
    await until(() => !gate.held.some((h) => h.arg === "a!"));
    await new Promise((res) => setTimeout(res, 0));
    p.update("running");
    const par = (g: RenderGraph) => g.nodes.find((n) => n.kind === "frame" && n.frame === "par") as RenderFrame;
    const states = par(toRenderGraph(plan, p)).instances!.map((i) => i.state);
    const doneIdx = states.indexOf("resolved");
    const live = states.findIndex((s) => s !== "resolved");
    expect(doneIdx, states.join(" ")).not.toBe(-1);
    expect(live).not.toBe(-1);
    const statesIn = (track: number) =>
      toRenderGraph(plan, p, { selection: new Map([[par(toRenderGraph(plan)).id, track]]) })
        .nodes.filter((n) => n.kind === "step")
        .map((n) => n.state);
    expect(
      statesIn(doneIdx).every((s) => s === "resolved"),
      statesIn(doneIdx).join(","),
    ).toBe(true);
    expect(statesIn(live).includes("resolved")).toBe(false);
    gate.releaseAll();
    await done;
  });
});
