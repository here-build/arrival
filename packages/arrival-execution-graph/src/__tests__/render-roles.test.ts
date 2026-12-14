import {
  disposeRunContext,
  EnvCapability,
  execState,
  LexicalScope,
  parse,
  type SymbolProvenanceMeta,
} from "@here.build/arrival";
import { describe, expect, it } from "vitest";

import { buildPlan } from "../build-plan.js";
import type { PlanFrame, PlanStep } from "../plan.js";
import { EXECUTION_GRAPH_ROLE_KEY, executionGraphCallbackRoles, resolveRenderCallbackRole } from "../render-roles.js";

const meta = (overrides: Partial<SymbolProvenanceMeta>): SymbolProvenanceMeta => ({
  effectful: false,
  outputOrigin: "all-pipe",
  sink: false,
  callables: [],
  parallelizing: false,
  outOfTime: false,
  ...overrides,
});

describe("resolveRenderCallbackRole", () => {
  it("reads explicit contract metadata overrides first", () => {
    const entry = {
      contract: { metadata: executionGraphCallbackRoles(["control", "effect"]) },
      provenanceMeta: meta({ parallelizing: true, outputOrigin: "all-pipe" }),
    };
    expect(entry.contract.metadata[EXECUTION_GRAPH_ROLE_KEY]).toEqual(["control", "effect"]);
    expect(resolveRenderCallbackRole("custom-fan", entry, 0)).toBe("control");
    expect(resolveRenderCallbackRole("custom-fan", entry, 1)).toBe("effect");
    expect(resolveRenderCallbackRole("custom-fan", entry, 2)).toBeUndefined();

    const malformed = {
      contract: { metadata: { [EXECUTION_GRAPH_ROLE_KEY]: ["not-a-role", 42, "control"] } },
    };
    expect(resolveRenderCallbackRole("custom-fan", malformed, 0)).toBeUndefined();
    expect(resolveRenderCallbackRole("custom-fan", malformed, 1)).toBeUndefined();
    expect(resolveRenderCallbackRole("custom-fan", malformed, 2)).toBe("control");
  });

  it("maps stdlib control and accumulator verbs when no metadata override is present", () => {
    for (const op of ["filter", "find", "sort", "take-while", "drop-while", "member", "assoc"]) {
      expect(resolveRenderCallbackRole(op, undefined, 0)).toBe("control");
      expect(resolveRenderCallbackRole(op, undefined, 1)).toBeUndefined();
    }
    for (const op of ["reduce", "reduce-right", "fold-right", "vector-fold", "vector-fold-right"]) {
      expect(resolveRenderCallbackRole(op, undefined, 0)).toBe("accumulator");
      expect(resolveRenderCallbackRole(op, undefined, 1)).toBeUndefined();
    }
  });

  it("derives effect and element-transformer from provenanceMeta", () => {
    expect(
      resolveRenderCallbackRole("for-each", { provenanceMeta: meta({ outputOrigin: "void", parallelizing: true }) }, 0),
    ).toBe("effect");
    expect(
      resolveRenderCallbackRole("map", { provenanceMeta: meta({ outputOrigin: "all-pipe", parallelizing: true }) }, 0),
    ).toBe("element-transformer");
    expect(
      resolveRenderCallbackRole("any", { provenanceMeta: meta({ outputOrigin: "all-source" }) }, 0),
    ).toBeUndefined();
  });

  it("buildPlan recognizes z.procedure(...) callback arguments on a symbol.rosetta HOF", async () => {
    const cap = EnvCapability.define("test/procedure-hof", {
      symbols: (sym, sz) => ({
        ask: sym.rosetta`ask: source`({ input: [sz.string], output: [sz.string] }, function (s: string) {
          return `a:${s}`;
        }),
        "proc-hof": sym.rosetta`proc-hof: parallelizing HOF with z.procedure slot`(
          { input: [sz.procedure(sz.string, sz.string, { parallelizing: true }), sz.string], output: [sz.string] },
          function (cb: (...args: unknown[]) => unknown, s: string) {
            return String(cb(s));
          },
        ),
      }),
    });

    const state = await execState("(begin)", { scope: LexicalScope.fresh("proc-hof"), capabilities: [cap] });
    const vocabulary = state.runCtx.vocabulary!;
    try {
      const planLam = buildPlan({
        forms: await parse(`(proc-hof (lambda (x) (ask x)) "v")`),
        symbols: new Set(["ask"]),
        vocabulary,
      });
      expect(planLam.root.children).toHaveLength(1);
      const frameLam = planLam.root.children[0] as PlanFrame;
      expect(frameLam.kind).toBe("frame");
      expect(frameLam.frame).toBe("par");
      expect(frameLam.role).toBe("element-transformer");
      expect(frameLam.children).toHaveLength(1);
      expect((frameLam.children[0] as PlanStep).symbol).toBe("ask");

      const planBare = buildPlan({
        forms: await parse(`(proc-hof ask "v")`),
        symbols: new Set(["ask"]),
        vocabulary,
      });
      expect(planBare.root.children).toHaveLength(1);
      const frameBare = planBare.root.children[0] as PlanFrame;
      expect(frameBare.kind).toBe("frame");
      expect(frameBare.frame).toBe("par");
      expect(frameBare.children).toHaveLength(1);
      const bareStep = frameBare.children[0] as PlanStep;
      expect(bareStep.symbol).toBe("ask");
      expect(bareStep.via).toBe("callback");

      // Non-procedure slot (index 1, sz.string) does not treat a bare symbol as a callback invocation
      const planNonCb = buildPlan({
        forms: await parse(`(proc-hof (lambda (x) x) ask)`),
        symbols: new Set(["ask"]),
        vocabulary,
      });
      expect(planNonCb.root.children).toEqual([]);
    } finally {
      await disposeRunContext(state.runCtx);
    }
  });

  it("buildPlan auto-expands capability symbol.define templates via vocabulary without manual defineFormOf prepending", async () => {
    const cap = EnvCapability.define("test/auto-expand-define", {
      symbols: (sym, sz) => ({
        "fetch-x": sym.rosetta`fetch-x: source`({ input: [sz.string], output: [sz.string] }, (s: string) => s),
        "norm-x": sym.rosetta`norm-x: pipe`(
          { input: [sz.string], output: [sz.pipe(sz.string)], effectful: false },
          (s: string) => s.trim(),
        ),
        "wrap-x": sym.define`wrap-x: compose fetch and norm`(
          { input: [sz.string], output: [sz.string] },
          `(lambda (raw) (norm-x (fetch-x raw)))`,
        ),
      }),
    });

    const state = await execState("(begin)", { scope: LexicalScope.fresh("auto-define"), capabilities: [cap] });
    try {
      const plan = buildPlan({
        forms: await parse(`(wrap-x "a")`),
        symbols: new Set(["fetch-x", "norm-x"]),
        vocabulary: state.runCtx.vocabulary!,
      });
      expect([...plan.byKey.values()].some((item) => item.kind === "step" && item.symbol === "fetch-x")).toBe(true);
      expect([...plan.byKey.values()].some((item) => item.kind === "step" && item.symbol === "norm-x")).toBe(true);
    } finally {
      await disposeRunContext(state.runCtx);
    }
  });
});
