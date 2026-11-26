import { disposeRunContext, execState, LexicalScope, parse } from "@here.build/arrival";
import { overridableCapability } from "@here.build/arrival/capabilities/overridable";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { buildPlan } from "../../build-plan.js";
import type { Vocabulary } from "../../plan.js";

let vocabulary: Vocabulary;
let dispose: () => Promise<void>;

beforeAll(async () => {
  const state = await execState("(begin)", {
    scope: LexicalScope.fresh("audit-eg"),
    capabilities: [overridableCapability],
  });
  if (!state.runCtx.vocabulary) throw new Error("no vocabulary");
  vocabulary = state.runCtx.vocabulary;
  dispose = () => disposeRunContext(state.runCtx);
});

afterAll(async () => dispose());

describe("Audit 11: arrival-execution-graph define/overridable support", () => {
  it("positive: buildPlan designates ask inside plain define without macro diagnostics", async () => {
    const src = `(define (ask p) p)\n(define x (ask "hi"))`;
    const forms = await parse(src);
    const plan = buildPlan({ forms, symbols: new Set(["ask"]), vocabulary });
    expect(plan.diagnostics).toEqual([]);
    expect(plan.root.children.some((i) => i.kind === "step" && i.symbol === "ask")).toBe(true);
  });

  it("negative: buildPlan should recognize (define/overridable x (s/string) ...) without flagging it as unknown macro", async () => {
    const src = `(define (ask p) p)\n(define/overridable x (s/string) (ask "hi"))`;
    const forms = await parse(src);
    const plan = buildPlan({ forms, symbols: new Set(["ask"]), vocabulary });
    expect(plan.diagnostics).toEqual([]);
  });
});
