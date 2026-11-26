import { EnvCapability, execState, LexicalScope } from "@here.build/arrival";
import type { PlainInv } from "@here.build/arrival/provenance";
import { describe, expect, it } from "vitest";

import { EvalTrace, traceToRegions } from "../../index.js";
import { staticRecursiveHeads } from "../../analysis/trace-to-forest.js";

const provCap = EnvCapability.define("audit/prov-forest", {
  symbols: (sym, z) => ({
    step: sym.rosetta`step: test`({ input: [z.string], output: [z.string] }, (s: string) => s),
  }),
});

describe("Wave 0 — arrival-provenance [bracket] & arrow tail recursion + [formals]", () => {
  it("positive: staticRecursiveHeads recognizes paren cond recursion", async () => {
    const trace = new EvalTrace();
    await execState(
      `
      (define (loop n)
        (cond ((<= n 0) 0)
              (else (loop (- n 1)))))
      (loop 2)
      `,
      { tap: trace, scope: LexicalScope.fresh("audit-forest-pos") },
    );
    const heads = staticRecursiveHeads(trace.invocationLog as unknown as PlainInv[]);
    expect(heads.has("loop")).toBe(true);
  });

  it("negative: staticRecursiveHeads handles [bracket cond] clauses and predParamOf handles (lambda [x] ...)", async () => {
    const trace = new EvalTrace();
    await execState(
      `
      (define (bloop n)
        (cond [(<= n 0) 0]
              [else (bloop (- n 1))]))
      (bloop 2)
      `,
      { tap: trace, scope: LexicalScope.fresh("audit-forest-neg") },
    );
    const heads = staticRecursiveHeads(trace.invocationLog as unknown as PlainInv[]);
    expect(heads.has("bloop")).toBe(true);

    const regTrace = new EvalTrace();
    regTrace.withAutoBindings();
    await execState(`(filter (lambda [x] (> (string-length x) 1)) (list (step "ok") (step "a")))`, {
      tap: regTrace,
      eagerStamps: true,
      capabilities: [provCap],
      scope: LexicalScope.fresh("audit-region-neg"),
    });
    const regions = traceToRegions(regTrace);
    expect(JSON.stringify(regions)).toContain("kept 1 of 2");
  });
});
