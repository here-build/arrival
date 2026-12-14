import { disposeRunContext, EnvCapability, execState, LexicalScope } from "@here.build/arrival";
import { stdlibCapabilities } from "@here.build/arrival/capabilities";
import {
  buildWireframe,
  defaultWireframeBuildOptions,
  flushEmission,
  parseProgram,
  SigmaStore,
} from "@here.build/arrival/provenance";
import { describe, expect, it } from "vitest";

import { buildPlan } from "../build-plan.js";
import { attachDataflow } from "../dataflow.js";
import { loadVocabulary } from "../vocabulary.js";
import { SigmaExecutionCapture, SigmaProgressProjector } from "../sigma-progress.js";

describe("R3 Fix 3 — SigmaProgressProjector bare-callback par, caught guard, and settle()", () => {
  it("maps bare callback inside par(map) with zero unplanned steps and resolves caught guard frames", async () => {
    const cap = EnvCapability.define("test/dx-r3-sigma-progress", {
      deps: [...stdlibCapabilities],
      symbols: (sym, z) => ({
        "plugin/fetch": sym.rosetta`plugin/fetch: source or raise`(
          { input: [z.string], output: [z.string] },
          async (item: string) => {
            if (item === "bad") throw new Error("boom:bad");
            return `ok:${item}`;
          },
        ),
        "plugin/combine": sym.rosetta`plugin/combine: combine`(
          { input: [z.list(z.string), z.string], output: [z.string] },
          async (items: readonly string[], fallback: string) => `${items.join(",")}|${fallback}`,
        ),
      }),
    });

    const source = `
(define mapped (map plugin/fetch (list "a" "b")))
(define recovered (guard (err (#t "fallback-safe")) (plugin/fetch "bad")))
(plugin/combine mapped recovered)
`.trim();
    const symbols = ["plugin/fetch", "plugin/combine"];
    const vocab = await loadVocabulary([cap]);
    const prog = await parseProgram(source, { source: "pipeline.scm" });
    const plan = await attachDataflow(buildPlan({ forms: prog.forms, symbols, vocabulary: vocab }), {
      forms: prog.forms,
      symbols: new Set(symbols),
      vocabulary: vocab,
    });
    const wfOpts = await defaultWireframeBuildOptions({ basePacks: [cap] });
    const wf = buildWireframe(prog.forms, wfOpts);

    // 1. Live capture projector settles cleanly when calling settle("resolved") directly after syncFromSigma
    const sigma = new SigmaStore();
    const capture = new SigmaExecutionCapture(sigma, "r3-prog", { rootCoord: [0], symbols });
    const emission = capture.emission({ templateHash: "v1", ordinalPath: [0], regionEpoch: "e0" }, wf.closureSites);
    const proj = new SigmaProgressProjector(plan, capture, { symbols });

    const st = await execState(source, {
      program: prog,
      scope: LexicalScope.fresh("r3-prog"),
      capabilities: [cap],
      emission,
      eagerStamps: true,
    });
    await flushEmission(emission);
    await disposeRunContext(st.runCtx);

    // Hydrate on a SECOND cold capture where live onCrossing never fired — test settle() calling update()!
    const coldCapture = new SigmaExecutionCapture(sigma, "r3-prog", { rootCoord: [0], symbols });
    await coldCapture.syncFromSigma([0]);
    const coldProj = new SigmaProgressProjector(plan, coldCapture, { symbols });
    // Now test a projector constructed BEFORE syncFromSigma, then calling settle("resolved") directly:
    const lazyCapture = new SigmaExecutionCapture(sigma, "r3-prog", { rootCoord: [0], symbols });
    const lazyProj = new SigmaProgressProjector(plan, lazyCapture, { symbols });
    expect(lazyProj.counters.invocations).toBe(0);
    await lazyCapture.syncFromSigma([0]);
    lazyProj.settle("resolved");

    for (const p of [proj.settle("resolved"), coldProj.settle("resolved"), lazyProj]) {
      expect(p.counters.unplanned).toBe(0);
      expect(p.counters.invocations).toBe(4);
      expect(p.stateOf(p.root)).toBe("resolved");

      const topItems = p.root.bodies[0]!.items;
      const parFrame = topItems.find((it) => it.kind === "frame" && it.frame === "par");
      expect(parFrame).toBeDefined();
      if (parFrame && parFrame.kind === "frame") {
        expect(parFrame.bodies).toHaveLength(2);
        expect(p.stateOf(parFrame)).toBe("resolved");
      }

      const guardFrame = topItems.find((it) => it.kind === "frame" && it.frame === "seq");
      expect(guardFrame).toBeDefined();
      if (guardFrame && guardFrame.kind === "frame") {
        expect(p.stateOf(guardFrame)).toBe("resolved");
        const fetchStep = guardFrame.bodies[0]!.items.find((it) => it.kind === "step");
        expect(fetchStep).toBeDefined();
        if (fetchStep) expect(p.stateOf(fetchStep)).toBe("rejected");
      }
    }
  });
});
