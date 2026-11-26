import { disposeRunContext, execState, LexicalScope, parse } from "@here.build/arrival";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { buildPlan } from "../../build-plan.js";
import { attachDataflow } from "../../dataflow.js";
import type { Vocabulary } from "../../plan.js";

let vocabulary: Vocabulary;
let dispose: () => Promise<void>;

const PRELUDE = `
(define (ask p) (string-append "A:" p))
(define (fetch u) {:a u})
`;

beforeAll(async () => {
  const state = await execState("(begin)", { scope: LexicalScope.fresh("audit-arrow-df") });
  if (!state.runCtx.vocabulary) throw new Error("no vocabulary");
  vocabulary = state.runCtx.vocabulary;
  dispose = () => disposeRunContext(state.runCtx);
});

afterAll(async () => dispose());

describe("Wave 0 — arrival-execution-graph arrow clauses (cond / case =>) & [formals]", () => {
  it("positive: ordinary cond clauses preserve complete dataflow into cond:out", async () => {
    const forms = await parse(`${PRELUDE}\n(cond ((ask "1") (fetch "y")) (else (fetch "n")))`);
    const plan = await attachDataflow(buildPlan({ forms, symbols: new Set(["ask", "fetch"]), vocabulary }), {
      forms,
      symbols: new Set(["ask", "fetch"]),
      vocabulary,
    });
    expect(plan.dataflow?.status).toBe("complete");
    expect(
      plan.edges.some((e) => e.from.key.startsWith("fetch@") && e.to.key.startsWith("cond@") && e.to.port === "out"),
    ).toBe(true);
  });

  it("negative: cond => and case => preserve branch output edges and :else default arms", async () => {
    const src = `${PRELUDE}\n(cond ((fetch "k") => :a) (:else (ask "zero")))`;
    const forms = await parse(src);
    const plan = await attachDataflow(buildPlan({ forms, symbols: new Set(["ask", "fetch"]), vocabulary }), {
      forms,
      symbols: new Set(["ask", "fetch"]),
      vocabulary,
    });
    expect(
      plan.edges.some((e) => e.from.key.startsWith("fetch@") && e.to.key.startsWith("cond@") && e.to.port === "out"),
    ).toBe(true);
    expect(plan.dataflow?.status).toBe("complete");

    const pureSelSrc = `${PRELUDE}\n(cond ((> 1 0) => ask) (:else (fetch "fallback")))`;
    const pureForms = await parse(pureSelSrc);
    const purePlan = await attachDataflow(
      buildPlan({ forms: pureForms, symbols: new Set(["ask", "fetch"]), vocabulary }),
      { forms: pureForms, symbols: new Set(["ask", "fetch"]), vocabulary },
    );
    expect(
      purePlan.edges.some((e) => e.from.key.startsWith("cond@") && e.to.key.startsWith("cond@") && e.to.port === "out"),
    ).toBe(true);
    expect(purePlan.dataflow?.status).toBe("complete");
  });
});
