import { EnvCapability, execState, LexicalScope, parse } from "@here.build/arrival";
import { describe, expect, it } from "vitest";

import {
  flowBackwardCone,
  flowForwardCone,
  regionBoundaries,
  traceToChain,
  traceToFlowGraph,
  traceToLineage,
  traceToStatechart,
} from "../analysis.js";
import { STRUCTURAL_FORMS } from "../analysis/trace-to-forest.js";
import { decisionInputProducers } from "../analysis/trace-to-regions.js";
import { EvalTrace, TraceRegionFold, traceToForest, traceToRegions, type Invocation, type Region } from "../index.js";

let seq = 0;

function gate(): { promise: Promise<void>; open: () => void } {
  let open!: () => void;
  const promise = new Promise<void>((res) => (open = res));
  return { promise, open };
}

function makeCap() {
  return EnvCapability.define("test/wave3-analysis", {
    symbols: (symbol, z) => ({
      "step-a": symbol.rosetta`step-a`({ input: [z.dynamic], output: [z.dynamic] }, (x: unknown) => `A:${String(x)}`),
      "step-b": symbol.rosetta`step-b`({ input: [z.dynamic], output: [z.dynamic] }, (x: unknown) => `B:${String(x)}`),
      "step-c": symbol.rosetta`step-c`({ input: [z.dynamic], output: [z.dynamic] }, (x: unknown) => `C:${String(x)}`),
      "step#a": symbol.rosetta`step#a`({ input: [z.string], output: [z.string] }, (x: string) => `#A:${x}`),
      "step#b": symbol.rosetta`step#b`({ input: [z.string], output: [z.string] }, (x: string) => `#B:${x}`),
      "infer-bool": symbol.rosetta`infer-bool`({ input: [z.string], output: [z.boolean] }, (s: string) => s === "yes"),
      "infer-rec": symbol.rosetta`infer-rec`({ input: [z.string], output: [z.dynamic] }, (tag: string) => ({
        keep: tag.startsWith("keep"),
        score: tag.startsWith("keep") ? 0.9 : 0.1,
        tag,
        name: `nm:${tag}`,
        idea: "alpha",
      })),
      "pair-up": symbol.rosetta`pair-up`(
        { input: [z.dynamic, z.dynamic], output: [z.dynamic] },
        (a: unknown, b: unknown) => ({ a, b }),
      ),
      "prompt-greeting": symbol.rosetta`prompt-greeting`(
        { input: [z.dynamic, z.string], output: [z.string] },
        function (greeting: unknown, flag: string) {
          const inv = (this as { invocation?: { currentInvocation?: Invocation } })?.invocation?.currentInvocation;
          if (inv) inv.metadata = { kind: "prompt", inputs: { greeting, flag } };
          return `${String(greeting)}:${flag}`;
        },
      ),
      "prompt-idea": symbol.rosetta`prompt-idea`(
        { input: [z.dynamic, z.string], output: [z.string] },
        function (text: unknown, tag: string) {
          const inv = (this as { invocation?: { currentInvocation?: Invocation } })?.invocation?.currentInvocation;
          if (inv) inv.metadata = { kind: "prompt", inputs: { text, tag } };
          return `${String(text)}:${tag}`;
        },
      ),
    }),
  });
}

async function runAnalysis(code: string, cap = makeCap(), autoBindings = false) {
  const scope = LexicalScope.fresh(`wave3-analysis-${seq++}`);
  const trace = new EvalTrace();
  if (autoBindings) trace.withAutoBindings();
  await execState(code, { scope, tap: trace, eagerStamps: true, capabilities: [cap] });
  return { scope, trace };
}

function allRegions(roots: readonly Region[]): Region[] {
  const out: Region[] = [];
  for (const r of roots) {
    out.push(r);
    if (r.kind === "fanout") {
      for (const iter of r.iterations) out.push(...allRegions(iter));
    }
  }
  return out;
}

describe("Wave 3.2 — unified form vocabularies and STRUCTURAL_FORMS", () => {
  it("includes letrec*, cond, case, when, unless, do, while, try, guard in STRUCTURAL_FORMS", () => {
    for (const form of ["letrec*", "cond", "case", "when", "unless", "do", "while", "try", "guard"]) {
      expect(STRUCTURAL_FORMS.has(form)).toBe(true);
    }
  });

  it("classifies vector-map, reduce, mapcat, flat-map, flatmap consistently across forest and regions", async () => {
    const { trace: vecTrace } = await runAnalysis(`(vector-map (lambda (x) (step-a x)) #("1" "2"))`);
    const vecForest = traceToForest(vecTrace);
    expect(vecForest[0]?.type).toBe("unfold");
    expect(vecForest[0]?.id.startsWith("vector-map@")).toBe(true);
    const vecRegions = traceToRegions(vecTrace);
    expect(vecRegions.roots.some((r) => r.kind === "fanout" && r.stages[0]?.label === "vector-map")).toBe(true);

    const { trace: redTrace } = await runAnalysis(`(reduce (lambda (el acc) (step-a el)) "0" (list "1" "2"))`);
    const redForest = traceToForest(redTrace);
    expect(redForest[0]?.type).toBe("fold");
    expect(redForest[0]?.id.startsWith("reduce@")).toBe(true);
    const redRegions = traceToRegions(redTrace);
    expect(redRegions.roots.some((r) => r.kind === "fanout" && r.stages[0]?.label === "reduce")).toBe(true);
    expect(TraceRegionFold.fromTrace(redTrace)).toEqual(redRegions);

    const { trace: fmapTrace } = await runAnalysis(`
      (define (flat-map f xs) (apply append (map f xs)))
      (define (mapcat f xs) (apply append (map f xs)))
      (define (flatmap f xs) (apply append (map f xs)))
      (list (flat-map (lambda (x) (list (step-a x))) (list "1"))
            (mapcat (lambda (x) (list (step-b x))) (list "2"))
            (flatmap (lambda (x) (list (step-c x))) (list "3")))
    `);
    const fmapForest = traceToForest(fmapTrace);
    const typesByHead = new Map(fmapForest.map((b) => [b.id.split("@")[0], b.type]));
    expect(typesByHead.get("flat-map")).toBe("unfold");
    expect(typesByHead.get("mapcat")).toBe("unfold");
    expect(typesByHead.get("flatmap")).toBe("unfold");
  });
});

describe("Wave 3.2 — trace-to-forest, region-boundaries, flow-graph, statechart", () => {
  it("does not let the first fanout call site steal a shared helper leaf from another call site", async () => {
    const { trace } = await runAnalysis(`
      (define (h x) (step-a x))
      (list (map (lambda (a) (h a)) (list "1"))
            (map (lambda (b) (h b)) (list "2")))
    `);
    const forest = traceToForest(trace);
    const stepAtRoot = forest.find((b) => b.id.startsWith("step-a@"));
    expect(stepAtRoot).toBeDefined();
    expect(stepAtRoot?.type).toBe("leaf");
  });

  it("keeps nested points (step-b (step-a 'x')) flat as leaves without turning step-b into a region", async () => {
    const { trace } = await runAnalysis(`(step-b (step-a "x"))`);
    const forest = traceToForest(trace);
    expect(forest).toHaveLength(2);
    for (const box of forest) {
      expect(box.type).toBe("leaf");
      expect(box.children).toHaveLength(0);
    }
    expect(regionBoundaries(trace)).toEqual([]);
    const fg = traceToFlowGraph(trace);
    expect(fg.nodes.every((n) => n.kind === "leaf")).toBe(true);
  });

  it("populates distinctShapes and boundaryPorts accurately on traceToForest", async () => {
    const { trace: uniformTrace } = await runAnalysis(`(map (lambda (x) (step-a x)) (list "a" "b"))`);
    const uniformMap = traceToForest(uniformTrace).find((b) => b.id.startsWith("map@"));
    expect(uniformMap?.distinctShapes).toBe(1);

    const { trace: branchTrace } = await runAnalysis(`
      (map (lambda (x) (if (equal? x "a") (step-a x) (step-b x))) (list "a" "b"))
    `);
    const branchMap = traceToForest(branchTrace).find((b) => b.id.startsWith("map@"));
    expect(branchMap?.distinctShapes).toBeGreaterThanOrEqual(2);

    const { trace: portTrace } = await runAnalysis(`
      (let ((seed (step-a "s")))
        (map (lambda (x) (step-b seed)) (list "1" "2")))
    `);
    const portMap = traceToForest(portTrace).find((b) => b.id.startsWith("map@"));
    expect(portMap?.boundaryPorts).toBeGreaterThanOrEqual(1);
  });

  it("keeps flow-graph edges whose symbol names contain '#', rounds fractional count > 1 up, and traverses cones on region nodes", async () => {
    const { trace: hashTrace } = await runAnalysis(`(step#b (step#a "x"))`);
    const hashFg = traceToFlowGraph(hashTrace);
    expect(hashFg.edges).toHaveLength(1);
    expect(hashFg.edges[0]?.from.startsWith("step#a@")).toBe(true);
    expect(hashFg.edges[0]?.to.startsWith("step#b@")).toBe(true);

    const { trace: fracTrace } = await runAnalysis(`
      (define (helper) (step-b "x"))
      (let loop ((i 0))
        (if (= i 3)
            (step-a "done")
            (begin
              (when (= i 0) (helper) (helper))
              (when (= i 1) (helper) (helper))
              (when (= i 2) (helper))
              (loop (+ i 1)))))
    `);
    const fracFg = traceToFlowGraph(fracTrace);
    const stepBNode = fracFg.nodes.find((n) => n.label === "step-b");
    expect(stepBNode?.count).toBe(2);

    const { trace: coneTrace } = await runAnalysis(`
      (let* ((seed (step-a "0"))
             (mapped (map (lambda (x) (step-b seed)) (list "1" "2"))))
        (step-c (car mapped)))
    `);
    const coneFg = traceToFlowGraph(coneTrace);
    const mapNode = coneFg.nodes.find((n) => n.label === "map" && n.kind === "region");
    const stepANode = coneFg.nodes.find((n) => n.label === "step-a");
    const stepCNode = coneFg.nodes.find((n) => n.label === "step-c");
    expect(mapNode).toBeDefined();
    expect(flowForwardCone(coneFg, mapNode!.id).has(stepCNode!.id)).toBe(true);
    expect(flowBackwardCone(coneFg, mapNode!.id).has(stepANode!.id)).toBe(true);
  });

  it("projects @dotprompt: internal sites to userCallSite across all 6 analysis modules", async () => {
    const scope = LexicalScope.fresh(`wave3-dotprompt-${seq++}`);
    const trace = new EvalTrace();
    const cap = makeCap();
    const promptForms = await parse(`(define (run-prompt q) (step-a q))`, "dotprompt:test.prompt");
    await execState(promptForms[0]!, { scope, tap: trace, eagerStamps: true, capabilities: [cap] });
    await execState(`(map (lambda (s) (step-b (run-prompt s))) (list "x" "y"))`, {
      scope,
      tap: trace,
      eagerStamps: true,
      capabilities: [cap],
    });

    const regions = traceToRegions(trace);
    const fan = regions.roots.find((r) => r.kind === "fanout");
    expect(
      fan && fan.kind === "fanout"
        ? fan.iterations[0]?.some((r) => r.kind === "leaf" && r.label === "run-prompt")
        : false,
    ).toBe(true);
    expect(JSON.stringify(regions)).not.toContain("@dotprompt:");

    const chain = traceToChain(trace);
    expect(chain.nodes.some((n) => n.label.startsWith("run-prompt@"))).toBe(true);
    expect(JSON.stringify(chain)).not.toContain("@dotprompt:");

    const chart = traceToStatechart(trace);
    expect(chart.nodes.some((n) => n.label === "run-prompt")).toBe(true);

    const forest = traceToForest(trace);
    expect(JSON.stringify(forest)).not.toContain("@dotprompt:");
    expect(forest.some((b) => b.children.some((c) => c.id.startsWith("run-prompt@")))).toBe(true);

    const boundaries = regionBoundaries(trace);
    expect(JSON.stringify(boundaries)).not.toContain("@dotprompt:");

    const fg = traceToFlowGraph(trace);
    expect(JSON.stringify(fg)).not.toContain("@dotprompt:");
    expect(fg.nodes.some((n) => n.label === "run-prompt")).toBe(true);
    expect(fg.edges.some((e) => e.from.startsWith("run-prompt@") && e.to.startsWith("step-b@"))).toBe(true);
  });
});

describe("Wave 3.2 — trace-to-regions and TraceRegionFold", () => {
  it("computes Hasse transitive reduction in topological order when consumer id < nested producer id", async () => {
    const { trace } = await runAnalysis(`
      (let ((a (step-a "x")))
        (step-c (list a (step-b a))))
    `);
    const regions = traceToRegions(trace);
    const leaves = regions.roots.filter((r): r is Extract<Region, { kind: "leaf" }> => r.kind === "leaf");
    const a = leaves.find((l) => l.label === "step-a")!;
    const b = leaves.find((l) => l.label === "step-b")!;
    const c = leaves.find((l) => l.label === "step-c")!;
    const dataEdges = regions.edges.filter((e) => e.kind === "data" && e.to !== -1);
    expect(dataEdges).toHaveLength(2);
    expect(dataEdges).toEqual(
      expect.arrayContaining([
        { from: a.id, to: b.id, kind: "data" },
        { from: b.id, to: c.id, kind: "data" },
      ]),
    );
    expect(TraceRegionFold.fromTrace(trace)).toEqual(regions);
  });

  it("handles mutual-alias cycles in resolveRaw and peels boxed AValue literals (#f and numbers)", async () => {
    const { trace: cycTrace } = await runAnalysis(`
      (let ((b #f))
        (let* ((a b) (b a))
          (if a (step-a "t") (step-a "f"))))
    `);
    expect(traceToRegions(cycTrace).roots.length).toBeGreaterThan(0);

    const [letrecNode] = await parse(`(letrec ((a b) (b a)) (if a 1 2))`);
    const ifNode = (letrecNode as { cdr: { cdr: { car: unknown } } }).cdr.cdr.car;
    expect(letrecNode).toBeDefined();
    expect(ifNode).toBeDefined();
    const synthParent = {
      id: 1,
      node: letrecNode as never,
      scope: "letrec@1:0",
      parent: null,
      children: [],
      provenance: new Set<number>(),
      isProvenancePoint: false,
      value: undefined,
      metadata: undefined,
      state: "resolved" as const,
    };
    const synthDecision = {
      id: 2,
      node: ifNode as never,
      scope: "if@1:22",
      parent: synthParent,
      children: [],
      provenance: new Set<number>(),
      isProvenancePoint: false,
      value: undefined,
      metadata: undefined,
      state: "resolved" as const,
    };
    expect(decisionInputProducers(synthDecision, () => undefined)).toEqual([]);

    const { trace: litTrace } = await runAnalysis(`
      (map (lambda (tag)
             (let ((thresh 0.5)
                   (flag #f)
                   (v (infer-rec tag)))
               (if flag
                   (step-a "unreachable")
                   (if (> (:score v) thresh) (step-b "hi") (step-c "lo")))))
           (list "keep" "drop"))
    `);
    const regions = traceToRegions(litTrace);
    const ifDec = allRegions(regions.roots).find(
      (r): r is Extract<Region, { kind: "decision" }> => r.kind === "decision" && r.label === "if",
    );
    expect(ifDec).toBeDefined();
    expect(ifDec?.condition).toContain("(0.5)");
    expect(ifDec?.condition).not.toContain("({…})");
    expect(TraceRegionFold.fromTrace(litTrace)).toEqual(regions);
  });

  it("preserves live dynamic cond, case, bracket let*, and inverted unless polarity", async () => {
    const { trace: condTrace } = await runAnalysis(`
      (map (lambda (tag)
             (let ((r (infer-rec tag)))
               (cond [(> (:score r) 0.5) (step-a "hi")]
                     [else (step-b "lo")])))
           (list "keep" "drop"))
    `);
    const condRegions = traceToRegions(condTrace);
    expect(allRegions(condRegions.roots).some((r) => r.kind === "decision" && r.label === "cond")).toBe(true);
    expect(TraceRegionFold.fromTrace(condTrace)).toEqual(condRegions);

    const { trace: caseTrace } = await runAnalysis(`
      (map (lambda (tag)
             (let ((r (infer-rec tag)))
               (case (:keep r)
                 ((#t) (step-a "hi"))
                 (else (step-b "lo")))))
           (list "keep" "drop"))
    `);
    const caseRegions = traceToRegions(caseTrace);
    expect(allRegions(caseRegions.roots).some((r) => r.kind === "decision" && r.label === "case")).toBe(true);
    expect(TraceRegionFold.fromTrace(caseTrace)).toEqual(caseRegions);

    const { trace: bracketTrace } = await runAnalysis(`
      (map (lambda (tag)
             (let* [r (infer-rec tag) sc (:score r)]
               (if (> sc 0.5) (step-a "hi") (step-b "lo"))))
           (list "keep" "drop"))
    `);
    const bracketRegions = traceToRegions(bracketTrace);
    expect(allRegions(bracketRegions.roots).some((r) => r.kind === "decision" && r.label === "if")).toBe(true);
    expect(TraceRegionFold.fromTrace(bracketTrace)).toEqual(bracketRegions);

    const { trace: unlessTrace } = await runAnalysis(`
      (map (lambda (tag)
             (let ((r (infer-rec tag)))
               (unless (:keep r) (step-a "dropped"))))
           (list "keep" "drop"))
    `);
    const unlessRegions = traceToRegions(unlessTrace);
    const unlessDec = allRegions(unlessRegions.roots).find(
      (r): r is Extract<Region, { kind: "decision" }> => r.kind === "decision" && r.label === "unless",
    );
    expect(unlessDec).toBeDefined();
    expect(unlessDec?.condition).toMatch(/^not /);
    expect(TraceRegionFold.fromTrace(unlessTrace)).toEqual(unlessRegions);
  });

  it("handles [...] vector args in filter without counting vector as element or colliding region ids", async () => {
    const { trace } = await runAnalysis(`
      (filter (lambda (r) (if (:keep r) #t #f)) [(infer-rec "keep") (infer-rec "drop")])
    `);
    const regions = traceToRegions(trace);
    const filterDec = allRegions(regions.roots).find(
      (r): r is Extract<Region, { kind: "decision" }> => r.kind === "decision" && r.label === "filter",
    );
    expect(filterDec?.condition).toBe("kept 1 of 2");
    const ids = allRegions(regions.roots).map((r) => r.id);
    expect(new Set(ids).size).toBe(ids.length);
    expect(TraceRegionFold.fromTrace(trace)).toEqual(regions);
  });

  it("avoids false .prompt field edges from reverse substring matching (h.includes(n))", async () => {
    const { trace: t1 } = await runAnalysis(`
      (let ((p (step-a "world")))
        (prompt-greeting p "o"))
    `);
    const r1 = traceToRegions(t1);
    const fields1 = r1.edges.filter((e) => e.field !== undefined).map((e) => e.field);
    expect(fields1).toEqual(["greeting"]);

    const { trace: t2 } = await runAnalysis(`
      (let ((p (infer-rec "k")))
        (prompt-idea (:idea p) "a"))
    `);
    const r2 = traceToRegions(t2);
    const fields2 = r2.edges.filter((e) => e.field !== undefined).map((e) => e.field);
    expect(fields2).toEqual(["text"]);
  });

  it("maintains TraceRegionFold parity across literal-then-dynamic branch, fresh=0 settle, branching recursion, and ADict/Uint8Array returns", async () => {
    // 1. Dynamic branch after literal 0th iteration
    const cap = makeCap();
    const scope = LexicalScope.fresh(`wave3-fold-dyn-${seq++}`);
    const trace = new EvalTrace();
    const fold = new TraceRegionFold(trace);
    await execState(`(define (decide flag) (if flag (step-a "t") (step-b "f"))) (decide #f)`, {
      scope,
      tap: trace,
      eagerStamps: true,
      capabilities: [cap],
    });
    fold.applyDelta();
    expect(fold.current()).toEqual(traceToRegions(trace));

    await execState(`(decide (infer-bool "yes"))`, {
      scope,
      tap: trace,
      eagerStamps: true,
      capabilities: [cap],
    });
    fold.applyDelta();
    const regionsAfterDyn = traceToRegions(trace);
    expect(allRegions(regionsAfterDyn.roots).some((r) => r.kind === "decision" && r.label === "if")).toBe(true);
    expect(fold.current()).toEqual(regionsAfterDyn);

    // 2. Async settlement with fresh.length === 0
    const entered = gate();
    const finish = gate();
    const asyncCap = EnvCapability.define("test/wave3-async", {
      symbols: (symbol, z) => ({
        "async-flag": symbol.rosetta`async-flag`({ input: [z.string], output: [z.boolean] }, async (s: string) => {
          entered.open();
          await finish.promise;
          return s === "yes";
        }),
        "leaf-x": symbol.rosetta`leaf-x`({ input: [z.string], output: [z.string] }, (s: string) => s),
      }),
    });
    const aScope = LexicalScope.fresh(`wave3-fold-settle-${seq++}`);
    const aTrace = new EvalTrace();
    const aFold = new TraceRegionFold(aTrace);
    const runP = execState(
      `
      (define (pick f) (if f (leaf-x "t") (leaf-x "f")))
      (pick #f)
      (pick (async-flag "yes"))
      `,
      { scope: aScope, tap: aTrace, eagerStamps: true, capabilities: [asyncCap] },
    );
    await entered.promise;
    aFold.applyDelta();
    expect(aFold.current()).toEqual(traceToRegions(aTrace));
    finish.open();
    await runP;
    aFold.applyDelta();
    expect(aFold.current()).toEqual(traceToRegions(aTrace));

    // 3. Branching recursion parity
    const { trace: branchRecTrace } = await runAnalysis(`
      (define (fib n)
        (if (< n 2)
            (step-a n)
            (list (fib (- n 1)) (fib (- n 2)))))
      (fib 3)
    `);
    expect(TraceRegionFold.fromTrace(branchRecTrace)).toEqual(traceToRegions(branchRecTrace));

    // 4. Non-plain ADict / Uint8Array parity
    const { trace: rawValTrace } = await runAnalysis(`
      (let ((d {:k (step-a "v")})
            (bv #u8(1 2 3)))
        (list (if (step-b "yes") d bv)
              (if (step-b "") bv d)))
    `);
    expect(TraceRegionFold.fromTrace(rawValTrace)).toEqual(traceToRegions(rawValTrace));
  });
});

describe("Wave 3.2 — carrier-fields and trace-to-lineage", () => {
  it("traverses binder/transparent/sink, respects lambda parameter shadowing, and handles bracket let*", async () => {
    const { trace: shadowTrace } = await runAnalysis(
      `
      (let* ((a (infer-rec "k"))
             (n (:name a)))
        ((lambda (n) (step-a n)) (infer-rec "other")))
      `,
      makeCap(),
      true,
    );
    const chart = traceToStatechart(shadowTrace);
    expect(chart.edges.some((e) => (e.fields?.length ?? 0) > 0)).toBe(false);

    const { trace: bracketTrace } = await runAnalysis(
      `
      (let* [a (infer-rec "k") n (:name a)]
        (step-a n))
      `,
      makeCap(),
      true,
    );
    const bracketChart = traceToStatechart(bracketTrace);
    expect(bracketChart.edges.some((e) => e.fields?.includes("name"))).toBe(true);

    const { trace: binderTrace } = await runAnalysis(
      `
      (let ((a (infer-rec "k")))
        (step-a (let loop ((i 0)) (if (= i 0) (:name a) (loop 0)))))
      `,
      makeCap(),
      true,
    );
    const binderChart = traceToStatechart(binderTrace);
    expect(binderChart.edges.some((e) => e.fields?.includes("name"))).toBe(true);
  });

  it("grounds let-bound plucks and inline source producers in traceToLineage", async () => {
    const { trace: letLineageTrace } = await runAnalysis(
      `
      (let* ((a (infer-rec "k"))
             (n (:name a)))
        (step-a n))
      `,
      makeCap(),
      true,
    );
    const lg1 = traceToLineage(letLineageTrace);
    expect(lg1.wires).toHaveLength(1);
    expect(lg1.wires[0]?.skeleton.kind).toBe("field");
    expect(Object.values(lg1.wires[0]?.bindings ?? {}).flat().length).toBeGreaterThan(0);

    const { trace: inlineLineageTrace } = await runAnalysis(`(step-a (:name (infer-rec "k")))`, makeCap(), true);
    const lg2 = traceToLineage(inlineLineageTrace);
    expect(lg2.wires).toHaveLength(1);
    expect(lg2.wires[0]?.bindings["infer-rec"]?.length).toBeGreaterThan(0);
  });
});
