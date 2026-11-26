import { describe, expect, it } from "vitest";
import { type CallCtx, disposeRunContext, EnvCapability, execState, LexicalScope } from "@here.build/arrival";
import { flushEmission, parseProgram, SigmaStore } from "@here.build/arrival/provenance";

import { runViewFromSigma, type SigmaRunViewInput, type TemplateNode } from "../run-view.js";

let seq = 0;

function makeInspectCapability() {
  return EnvCapability.define("cli-run-view-test/ports", {
    symbols: (symbol, sz) => ({
      step: symbol.rosetta`step: recorded inspection test step`(
        { input: [sz.string], output: [sz.string], provenance: "source" },
        function (this: CallCtx, s: string) {
          return `S:${s}`;
        },
      ),
      failstep: symbol.rosetta`failstep: rejecting inspection test step`(
        { input: [sz.string], output: [sz.string], provenance: "source" },
        function (this: CallCtx, s: string) {
          throw new Error(`boom:${s}`);
        },
      ),
    }),
  });
}

async function runSigma(code: string): Promise<SigmaRunViewInput> {
  const sigma = new SigmaStore();
  const regionId = `cli-rv-${seq++}`;
  const parsed = await parseProgram(code);
  const emission = sigma.emissionFor(regionId, {
    templateHash: regionId,
    ordinalPath: [0],
    regionEpoch: "e0",
  });
  let failed = false;
  try {
    const state = await execState(code, {
      scope: LexicalScope.fresh(`cli-rv-scope-${seq++}`),
      emission,
      capabilities: [makeInspectCapability()],
      budgetMs: 30_000,
    });
    await disposeRunContext(state.runCtx);
  } catch {
    failed = true;
  }
  await flushEmission(emission);
  const mints = await sigma.readMintsByCoordinate(regionId);
  return { forms: parsed.forms, mints, ...(failed ? { failed: true } : {}) };
}

function byHead(nodes: TemplateNode[], head: string): TemplateNode[] {
  return nodes.filter((n) => n.head === head);
}

describe("runViewFromSigma — zero-trace template aggregation", () => {
  it("projects distinct source-ordered sites across sequential crossings", async () => {
    const nodes = runViewFromSigma(
      await runSigma(`(define a (step "one"))
(define b (step "two"))
(string-append a "+" b)`),
    );
    const stepNodes = byHead(nodes, "step");
    expect(stepNodes).toHaveLength(2);
    expect(stepNodes.every((n) => n.state === "done" && n.count === 1)).toBe(true);
    for (let i = 1; i < nodes.length; i += 1) {
      const prev = nodes[i - 1]!;
      const cur = nodes[i]!;
      expect(prev.line < cur.line || (prev.line === cur.line && prev.col <= cur.col)).toBe(true);
    }
  });

  it("map over 6 items aggregates the crossing call site with count 6 and state done", async () => {
    const nodes = runViewFromSigma(
      await runSigma(`(define xs (list "a" "b" "c" "d" "e" "f"))
(map (lambda (x) (step x)) xs)`),
    );
    const stepNodes = byHead(nodes, "step");
    expect(stepNodes).toHaveLength(1);
    expect(stepNodes[0]!.count).toBe(6);
    expect(stepNodes[0]!.state).toBe("done");
  });

  it("an error run marks the failing crossing template as error while keeping prior crossings done", async () => {
    const input = await runSigma(`(define ok (step "fine"))
(failstep ok)`);
    expect(input.failed).toBe(true);
    const nodes = runViewFromSigma(input);
    expect(byHead(nodes, "step")[0]?.state).toBe("done");
    expect(byHead(nodes, "failstep")[0]?.state).toBe("error");
  });
});
