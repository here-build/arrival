/**
 * Zero-Trace Execution Graph UI Suite — Reactive `<ExecutionGraph mode="actual" sigma={capture} />`
 * rendering running state while held and resolved state without an `EvalTrace` prop.
 */
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { configure } from "mobx";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it } from "vitest";
import { disposeRunContext, execState, LexicalScope } from "@here.build/arrival";
import { flushEmission, SigmaStore } from "@here.build/arrival/provenance";

import type { ElkEngine, ElkNode } from "../elk-engine.js";
import { ExecutionGraph } from "../ExecutionGraph.js";
import type { Vocabulary } from "../plan.js";
import type { RunOutcome } from "../progress.js";
import { SigmaExecutionCapture } from "../sigma-progress.js";
import { Gate, ioCapability, until } from "./program-harness.js";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let seq = 0;

function stubEngine(): ElkEngine {
  return {
    layout: async (g: ElkNode) => g,
  };
}

beforeAll(() => configure({ enforceActions: "observed" }));
afterAll(() => configure({ enforceActions: "never" }));

describe("Wave 4 UI — Reactive <ExecutionGraph mode='actual' sigma={capture} />", () => {
  let vocabulary: Vocabulary;
  let container: HTMLDivElement;
  let root: Root;

  beforeAll(async () => {
    const st = await execState("(begin)", {
      scope: LexicalScope.fresh("w4-eg-ui-vocab"),
      capabilities: [ioCapability(new Gate())],
      config: {},
    });
    vocabulary = new Map(st.runCtx.vocabulary);
    await disposeRunContext(st.runCtx);
  });

  beforeEach(() => {
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => root.unmount());
    container.remove();
  });

  it("renders running state while held and reacts to resolved without a trace prop", async () => {
    const src = `(define a (io "ui-live"))
(io a)`;
    const symbols = ["io"];
    const gate = new Gate();
    gate.hold = true;

    const sigma = new SigmaStore();
    const regionId = `w4-eg-ui-${seq++}`;
    const capture = new SigmaExecutionCapture(sigma, regionId, { symbols });
    const engine = stubEngine();
    let outcome: RunOutcome = "running";

    const renderGraph = () =>
      act(() => {
        root.render(
          <ExecutionGraph
            program={src}
            symbols={symbols}
            vocabulary={vocabulary}
            mode="actual"
            sigma={capture}
            outcome={outcome}
            engine={engine}
          />,
        );
      });

    renderGraph();

    const emission = capture.emission({
      templateHash: regionId,
      ordinalPath: [0],
      regionEpoch: "e0",
    });
    const runDone = execState(src, {
      scope: LexicalScope.fresh(`w4-eg-uirun-${seq++}`),
      emission,
      capabilities: [ioCapability(gate)],
      config: {},
    }).then(async (state) => {
      await flushEmission(emission);
      await disposeRunContext(state.runCtx);
    });

    const waitAct = async (pred: () => boolean, ms = 4000) => {
      const t0 = Date.now();
      while (!pred()) {
        if (Date.now() - t0 > ms) throw new Error("waitAct: timed out");
        await act(async () => {
          await new Promise((r) => setTimeout(r, 15));
        });
      }
    };

    await until(() => gate.held.length === 1);
    await waitAct(() => container.querySelectorAll('.eg-step[data-state="running"]').length === 1);
    expect(container.querySelectorAll('.eg-step[data-state="running"]')).toHaveLength(1);

    gate.releaseAll();
    await runDone;
    outcome = "resolved";
    renderGraph();

    await waitAct(() => container.querySelectorAll('.eg-step[data-state="resolved"]').length === 2);
    expect(container.querySelectorAll('.eg-step[data-state="resolved"]')).toHaveLength(2);
  });
});
