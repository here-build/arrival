import { describe, expect, it } from "vitest";
import { type CallCtx, disposeRunContext, EnvCapability, execState, LexicalScope } from "@here.build/arrival";
import { flushEmission, parseProgram, SigmaStore } from "@here.build/arrival/provenance";

import { formDetailFromSigma, renderFormDetail, type FormDetail } from "../form-detail.js";
import { runViewFromSigma, type SigmaRunViewInput } from "../run-view.js";
import { stripAnsi } from "./ansi-strip.js";

let seq = 0;

function makeInspectCapability() {
  return EnvCapability.define("cli-form-detail-test/ports", {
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
  const regionId = `cli-fd-${seq++}`;
  const parsed = await parseProgram(code);
  const emission = sigma.emissionFor(regionId, {
    templateHash: regionId,
    ordinalPath: [0],
    regionEpoch: "e0",
  });
  let failed = false;
  try {
    const state = await execState(code, {
      scope: LexicalScope.fresh(`cli-fd-scope-${seq++}`),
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

describe("formDetailFromSigma — aggregate, callers, depth & errors", () => {
  it("caps sampled invocations at 6 with moreSamples remainder and tracks rootSite callers", async () => {
    const input = await runSigma(`(define xs (list "1" "2" "3" "4" "5" "6" "7" "8"))
(map (lambda (x) (step x)) xs)`);
    const nodes = runViewFromSigma(input);
    const stepScope = nodes.find((n) => n.head === "step")!.scope;
    const d = formDetailFromSigma(input, stepScope);

    expect(d.found).toBe(true);
    expect(d.head).toBe("step");
    expect(d.count).toBe(8);
    expect(d.states.resolved).toBe(8);
    expect(d.samples.length).toBeLessThanOrEqual(6);
    expect(d.moreSamples).toBe(8 - d.samples.length);
    expect(d.samples[0]!.value).toBe('"S:1"');
    expect(d.callers).toHaveLength(1);
    expect(d.callers[0]![1]).toBe(8);
  });

  it("attributes multiple rootSite callers across shared helper invocations", async () => {
    const input = await runSigma(`(define (wrap x) (step x))
(define first (wrap "a"))
(define second (wrap "b"))
(string-append first ":" second)`);
    const stepScope = runViewFromSigma(input).find((n) => n.head === "step")!.scope;
    const d = formDetailFromSigma(input, stepScope);

    expect(d.found).toBe(true);
    expect(d.count).toBe(2);
    expect(d.callers).toHaveLength(2);
    expect(d.callers.map(([, c]) => c)).toEqual([1, 1]);
  });

  it("strips P18 parallel fan branch segments when computing invocation depth (Bug #3)", async () => {
    const input = await runSigma(`(list (step "a") (step "b"))`);
    expect(input.mints.some((m) => m.record.id.ordinalPath.includes(-1))).toBe(true);
    expect(input.mints.some((m) => m.track.includes(-1))).toBe(true);

    const stepNodes = runViewFromSigma(input).filter((n) => n.head === "step");
    expect(stepNodes).toHaveLength(2);
    for (const node of stepNodes) {
      const d = formDetailFromSigma(input, node.scope);
      expect(d.depthMin).toBe(0);
      expect(d.depthMax).toBe(0);
    }
  });

  it("a rejected crossing carries its error message in samples", async () => {
    const input = await runSigma(`(failstep "bad")`);
    const failScope = runViewFromSigma(input).find((n) => n.head === "failstep")!.scope;
    const d = formDetailFromSigma(input, failScope);
    expect(d.found).toBe(true);
    expect(d.states.rejected).toBe(1);
    expect(d.samples[0]!.state).toBe("rejected");
    expect(d.samples[0]!.value ?? "").toMatch(/boom:bad/);
  });

  it("an unknown scope is not found (and teaches, not throws)", async () => {
    const input = await runSigma(`(step "ok")`);
    const d = formDetailFromSigma(input, "bogus@9:9");
    expect(d.found).toBe(false);
    const lines = renderFormDetail(d).map(stripAnsi);
    expect(lines[0]).toContain("no form bogus@9:9");
  });
});

describe("renderFormDetail", () => {
  it("all-pruned samples collapse to a compact depth-ladder line (no wall of «elided»)", () => {
    const pruned: FormDetail = {
      scope: "if@1:16",
      head: "if",
      found: true,
      count: 177,
      states: { resolved: 177 },
      depthMin: 0,
      depthMax: 10,
      tailCount: 0,
      cachedCount: 0,
      callers: [
        ["fib@1:33", 88],
        ["fib@1:47", 88],
        ["(root)", 1],
      ],
      samples: Array.from({ length: 6 }, (_, i) => ({
        depth: i,
        state: "resolved" as const,
        value: null,
        tail: false,
        cached: undefined,
      })),
      moreSamples: 171,
    };
    const lines = renderFormDetail(pruned).map(stripAnsi);
    expect(lines.join("\n")).toContain("×177");
    expect(lines.join("\n")).toContain("called from:");
    expect(lines.some((l) => l.includes("values pruned"))).toBe(true);
    expect(lines.filter((l) => l.includes("«elided»"))).toHaveLength(0);
  });

  it("retained values render per-row", async () => {
    const input = await runSigma(`(step "42")`);
    const scope = runViewFromSigma(input).find((n) => n.head === "step")!.scope;
    const lines = renderFormDetail(formDetailFromSigma(input, scope)).map(stripAnsi);
    expect(lines.some((l) => l.includes("samples:"))).toBe(true);
    expect(lines.some((l) => l.includes("S:42"))).toBe(true);
  });

  it("with a file and a colored mode, head and caller locations become OSC 8 hyperlinks", async () => {
    const input = await runSigma(`(define (wrap x) (step x))
(wrap "v1")
(wrap "v2")`);
    const scope = runViewFromSigma(input).find((n) => n.head === "step")!.scope;
    const d = formDetailFromSigma(input, scope);
    const lines = renderFormDetail(d, "truecolor", "/abs/fib.scm");

    expect(lines.join("\n")).toContain("file:///abs/fib.scm:1");
    expect(lines.map(stripAnsi).join("\n")).toContain("step");
    const callerLines = lines.filter((l) => l.includes("wrap@2:0") || l.includes("wrap@3:0"));
    expect(callerLines.length).toBe(2);
    expect(callerLines.every((l) => l.includes("file:///abs/fib.scm:"))).toBe(true);
  });

  it('`mode: "none"` stays byte-identical even when a file is given — no OSC 8 leaks', async () => {
    const input = await runSigma(`(step "plain")`);
    const scope = runViewFromSigma(input).find((n) => n.head === "step")!.scope;
    const d = formDetailFromSigma(input, scope);
    const plain = renderFormDetail(d, "none");
    const withFile = renderFormDetail(d, "none", "/abs/fib.scm");
    expect(withFile).toEqual(plain);
  });
});
