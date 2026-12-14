import { disposeRunContext, EnvCapability, execState, LexicalScope, parse } from "@here.build/arrival";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { buildPlan } from "../build-plan.js";
import { attachDataflow } from "../dataflow.js";
import type { Plan, Vocabulary } from "../plan.js";

describe("dx-r2 — designated symbol.define, pure-handler guard, and bare-callback par dataflow", () => {
  let cap: EnvCapability;
  let vocabulary: Vocabulary;
  let dispose: () => Promise<void>;

  beforeAll(async () => {
    cap = EnvCapability.define("test/dx-r2-dataflow-edges", {
      symbols: (sym, sz) => ({
        "raw/eff": sym.rosetta`raw/eff: underlying effectful source`(
          { input: [sz.number], output: [sz.number] },
          (n: number) => n + 1,
        ),
        "def/proc-eff": sym.define`def/proc-eff: capability symbol.define calling raw/eff`(
          { input: [sz.number], output: [sz.number] },
          `(lambda (x) (raw/eff x))`,
        ),
        "sink/log": sym.rosetta`sink/log: deferred sink`({ input: [sz.number], output: [] }, () => undefined),
        "def/val-pure": sym.define`def/val-pure: pure capability value-define`(
          sz.procedure(sz.number, sz.number, { effectful: false }),
          `(lambda (x) x)`,
        ),
        fetch: sym.rosetta`fetch: string source`(
          { input: [sz.string], output: [sz.string] },
          (u: string) => `fetched:${u}`,
        ),
      }),
    });

    const st = await execState("(begin)", {
      scope: LexicalScope.fresh("dx-r2-dataflow-vocab"),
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

  async function join(src: string, symbols: readonly string[]): Promise<Plan> {
    const forms = await parse(src);
    const input = { forms, symbols: new Set(symbols), vocabulary };
    return attachDataflow(buildPlan(input), input);
  }

  it("1. designated capability symbol.define at call site (let + sink/log) joins with complete status and proper edges", async () => {
    const plan = await join(`(let ((a (def/proc-eff 3))) (sink/log a))`, ["def/proc-eff", "sink/log"]);

    expect(plan.dataflow).toEqual({ status: "complete", missing: 0 });
    expect(plan.diagnostics.some((d) => d.includes("no plan item"))).toBe(false);
    expect(plan.diagnostics.some((d) => d.includes("has no interior"))).toBe(false);
    expect(
      plan.edges.some(
        (e) =>
          e.from.key.startsWith("def/proc-eff@") &&
          e.from.port === "out" &&
          e.to.key.startsWith("sink/log@") &&
          e.to.port === "in:arg0",
      ),
    ).toBe(true);

    // Non-sink call returning value flows to `<program>:out`.
    const retPlan = await join(`(let ((a (def/proc-eff 3))) a)`, ["def/proc-eff"]);
    expect(retPlan.dataflow).toEqual({ status: "complete", missing: 0 });
    expect(
      retPlan.edges.some(
        (e) => e.from.key.startsWith("def/proc-eff@") && e.from.port === "out" && e.to.key === "<program>",
      ),
    ).toBe(true);

    // Also when its inner dependency `raw/eff` is in `symbols` too, template-ref still stays a PlanStep.
    const nestedPlan = await join(`(let ((a (def/proc-eff (raw/eff 3)))) (sink/log a))`, [
      "def/proc-eff",
      "raw/eff",
      "sink/log",
    ]);
    expect(nestedPlan.dataflow).toEqual({ status: "complete", missing: 0 });
    expect(
      nestedPlan.edges.some(
        (e) =>
          e.from.key.startsWith("raw/eff@") &&
          e.from.port === "out" &&
          e.to.key.startsWith("def/proc-eff@") &&
          e.to.port === "in:arg0",
      ),
    ).toBe(true);
    expect(
      nestedPlan.edges.some(
        (e) =>
          e.from.key.startsWith("def/proc-eff@") &&
          e.from.port === "out" &&
          e.to.key.startsWith("sink/log@") &&
          e.to.port === "in:arg0",
      ),
    ).toBe(true);
  });

  it("2. designated capability symbol.define in (map def/proc-eff '(1 2 3)) joins with complete status and proper edges", async () => {
    const plan = await join(`(map def/proc-eff '(1 2 3))`, ["def/proc-eff"]);

    expect(plan.dataflow).toEqual({ status: "complete", missing: 0 });
    expect(plan.diagnostics.some((d) => d.includes("no plan item"))).toBe(false);
    expect(plan.diagnostics.some((d) => d.includes("has no param"))).toBe(false);
    expect(
      plan.edges.some(
        (e) =>
          e.from.key.startsWith("map@") &&
          e.from.port === "in:source0" &&
          e.to.key.endsWith("#arg0") &&
          e.to.port === "in:arg0",
      ),
    ).toBe(true);
    expect(
      plan.edges.some(
        (e) =>
          e.from.key.endsWith("#arg0") && e.from.port === "out" && e.to.key.startsWith("map@") && e.to.port === "out",
      ),
    ).toBe(true);
    expect(
      plan.edges.some((e) => e.from.key.startsWith("map@") && e.from.port === "out" && e.to.key === "<program>"),
    ).toBe(true);
  });

  it('3. pure-handler guard (guard (e (#t "recovered")) (fetch "bad")) elides pruned handler wires cleanly', async () => {
    const plan = await join(`(guard (e (#t "recovered")) (fetch "bad"))`, ["fetch"]);

    expect(plan.dataflow).toEqual({ status: "complete", missing: 0 });
    expect(plan.diagnostics.some((d) => d.includes("no plan item"))).toBe(false);
    expect(
      plan.edges.some(
        (e) =>
          e.from.key.startsWith("fetch@") &&
          e.from.port === "out" &&
          e.to.key.startsWith("guard@") &&
          e.to.port === "out",
      ),
    ).toBe(true);
    expect(
      plan.edges.some((e) => e.from.key.startsWith("guard@") && e.from.port === "out" && e.to.key === "<program>"),
    ).toBe(true);

    // Multi-clause pure handler also elides cleanly.
    const multiClause = await join(`(guard (e ((string? e) "s") (#t "other")) (fetch "bad"))`, ["fetch"]);
    expect(multiClause.dataflow).toEqual({ status: "complete", missing: 0 });
  });

  it("4. bare-callback par (map def/val-pure '(1 2 3)) produces complete status with zero spurious 'has no param' notes", async () => {
    const plan = await join(`(map def/val-pure '(1 2 3))`, ["def/val-pure"]);

    expect(plan.dataflow).toEqual({ status: "complete", missing: 0 });
    expect(plan.diagnostics.some((d) => d.includes("has no param"))).toBe(false);
    expect(
      plan.edges.some(
        (e) =>
          e.from.key.startsWith("map@") &&
          e.from.port === "in:source0" &&
          e.to.key.endsWith("#arg0") &&
          e.to.port === "in:arg0",
      ),
    ).toBe(true);
    expect(
      plan.edges.some(
        (e) =>
          e.from.key.endsWith("#arg0") && e.from.port === "out" && e.to.key.startsWith("map@") && e.to.port === "out",
      ),
    ).toBe(true);
  });

  it("5. valid operand-mismatch diagnostics remain intact when a frame genuinely lacks a param for an operand", async () => {
    const arityMismatch = await join(`(map (lambda (x) (fetch x)) (list (fetch "a")) (list (fetch "b")))`, ["fetch"]);
    expect(arityMismatch.diagnostics.some((d) => d.includes("has no param for operand 1"))).toBe(true);

    const callMismatch = await join(`(define (f) (fetch "a"))\n(f (fetch "b"))`, ["fetch"]);
    expect(callMismatch.diagnostics.some((d) => d.includes("has no param for operand 0"))).toBe(true);
  });
});
