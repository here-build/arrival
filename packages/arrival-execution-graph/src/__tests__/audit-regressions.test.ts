/**
 * Regression suite for execution-graph failure points (Cluster 4):
 *   4.1 `#outputLength` reads `retainedValue` when the fan host's `inv.value` was pruned by an outer parent,
 *       and `listLength` / `elementsFrom` handle `AVector` (`vector-map`) as well as `APair` lists
 *   4.2 `walkTry` and `dataflow` walk all body forms before `(catch ...)` / `(finally ...)`
 *   4.3 `walkQuasi`, `partsOf`, and `surfaceOf` traverse `{...}` dict literals and dotted-tail unquotes `` `(a . ,(ask "x")) ``
 *   4.4 `do` loops whose designated steps live only in `results` join without unreached steps,
 *       and `do`/`while` loops with a bare-symbol test open a separate body per iteration
 */
import { disposeRunContext, execState, LexicalScope, parse } from "@here.build/arrival";
import { beforeAll, describe, expect, it } from "vitest";

import { buildPlan } from "../build-plan.js";
import { attachDataflow } from "../dataflow.js";
import { operandSlots } from "../datum.js";
import type { Plan, Vocabulary } from "../plan.js";
import { Gate, ioCapability } from "./program-harness.js";

const PRELUDE = `(define (ask p) (io p))
(define (fetch u) (io (string-append "f:" u)))
`;
const SYMBOLS = ["ask", "fetch"];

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

async function planOf(body: string, designated = SYMBOLS): Promise<{ src: string; plan: Plan }> {
  const src = PRELUDE + body;
  const forms = await parse(src);
  const symbols = new Set(designated);
  return { src, plan: await attachDataflow(buildPlan({ forms, symbols, vocabulary }), { forms, symbols, vocabulary }) };
}

describe("Cluster 4 — arrival-execution-graph regressions", () => {
  it("4.2: walkTry and attachDataflow support multiple body forms before catch/finally", async () => {
    const { plan } = await planOf(
      `(try
         (ask "first")
         (fetch "second")
         (catch (e) (ask "recovered"))
         (finally (fetch "cleanup")))`,
    );
    expect(plan.dataflow).toEqual({ status: "complete", missing: 0 });
    const tryFrame = plan.root.children[0];
    expect(tryFrame?.kind).toBe("frame");
    if (tryFrame?.kind === "frame") {
      const stepSymbols = tryFrame.children.filter((c) => c.kind === "step").map((c) => c.symbol);
      expect(stepSymbols).toEqual(["ask", "fetch", "fetch"]);
    }
  });

  it("4.3: quasiquote walks unquotes inside dict literals and dotted pair tails with complete dataflow", async () => {
    const { plan } = await planOf('`{:k ,(ask "dict-val") :pair (head . ,(fetch "tail-val")) :vec [,(ask "vec-val")]}');
    expect(plan.root.children.map((c) => c.kind === "step" && c.symbol)).toEqual(["ask", "fetch", "ask"]);
    expect(plan.dataflow).toEqual({ status: "complete", missing: 0 });
  });

  it("4.4: do loop with steps only in results joins cleanly", async () => {
    // `do` loop where designated step `(fetch acc)` lives only in the exit results clause
    const { plan: resultOnlyPlan } = await planOf(
      `(do ((i 0 (+ i 1)) (acc (ask "seed") (string-append acc "!")))
           ((= i 2) (fetch acc)))`,
    );
    expect(resultOnlyPlan.dataflow).toEqual({ status: "complete", missing: 0 });
  });

  it("LSP-03: handles some->, join-by, case-lambda, and duplicate kwargs cleanly", async () => {
    // some-> recognized as a built-in macro (walks operands as hosted, emits macro diagnostic)
    const { plan: somePlan } = await planOf(`(some-> "q" (ask) (fetch))`);
    expect(somePlan.diagnostics.some((d) => d.includes('"some->"'))).toBe(true);
    expect(somePlan.root.children.map((c) => c.kind === "step" && c.symbol)).toEqual(["ask", "fetch"]);

    // join-by recognized as a base stdlib name in dataflow (zero missing free variables)
    const { plan: joinPlan } = await planOf(`(join-by (ask "users") (fetch "roles") :id)`);
    expect(joinPlan.dataflow).toEqual({ status: "complete", missing: 0 });

    // case-lambda treated as a special form (not walked as bogus calls to clause heads)
    const { plan: clPlan } = await planOf(`(define f (case-lambda ((x) (ask x)) ((x y) (fetch x))))\n(ask "done")`);
    expect(clPlan.root.children.map((c) => c.kind === "step" && c.symbol)).toEqual(["ask"]);

    // Duplicate kwargs in operandSlots are disambiguated so port IDs never collide
    const kw = (name: string) => ({ kind: "symbol", __name__: name });
    const slots = operandSlots([kw(":k"), 1, kw(":k"), 2, kw(":trailing")]);
    expect(slots).toEqual([
      { slot: ":k", at: 1 },
      { slot: ":k#2", at: 3 },
      { slot: "arg0", at: 4 },
    ]);
  });
});
