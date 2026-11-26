import { EnvCapability, exec, execState, jsToScheme, LexicalScope, parse } from "@here.build/arrival";
import { CONSTANT_CTX } from "@here.build/arrival/host-internals";
import { APair, AString, nil } from "@here.build/arrival/reflect-internals";
import { describe, expect, it } from "vitest";

import { buildUneval, lastTopLevelForm, traceToStatechart } from "../analysis.js";
import { collapseMDL } from "../analysis/mdl-collapse.js";
import {
  TRACE_PROTOCOL_VERSION,
  TraceArtifactVersionError,
  loadTraceArtifact,
  serializeTrace,
} from "../analysis/trace-artifact.js";
import type { CandidateBox, Decision } from "../analysis/trace-to-forest.js";
import * as entry from "../index.js";
import { EvalTrace } from "../index.js";
import { groundingVerdict, sourceStringLiterals, verdictLeafValues } from "../verdict.js";

let seq = 0;

const testCap = EnvCapability.define("test/wave3-prov", {
  symbols: (symbol, z) => ({
    "evidence-read": symbol.rosetta`evidence-read: deterministic Rosetta-IN string`(
      { input: [z.string], output: [z.string] },
      (q: string) => `SRC:${q}`,
    ),
    "step-a": symbol.rosetta`step-a: stage A`({ input: [z.string], output: [z.string] }, (x: string) => `A:${x}`),
    "step-b": symbol.rosetta`step-b: stage B`({ input: [z.string], output: [z.string] }, (x: string) => `B:${x}`),
    "step-c": symbol.rosetta`step-c: stage C`({ input: [z.string], output: [z.string] }, (x: string) => `C:${x}`),
    step: symbol.rosetta`step: iterative transition`(
      { input: [z.string], output: [z.string] },
      (x: string) => `S(${x})`,
    ),
  }),
});

async function runTraced(source: string) {
  const scope = LexicalScope.fresh(`wave3-test-${seq++}`);
  const trace = new EvalTrace();
  const state = await execState(source, { scope, tap: trace, capabilities: [testCap] });
  const result = state.values.at(-1);
  if (result === undefined) throw new Error("fixture ran zero forms");
  return { scope: state.scope, result, trace, source };
}

async function reExecValue(program: string): Promise<unknown> {
  const scope = LexicalScope.fresh(`wave3-reexec-${seq++}`);
  const values = await exec(program, { scope, capabilities: [testCap] });
  const last = values.at(-1);
  if (last === undefined) throw new Error("re-exec ran zero forms");
  return last;
}

describe("Wave 3.1 — verdict.ts", () => {
  it("descends borrowed AJSArray in verdictLeafValues and enforces hollow/focus/typedLiteral gates", async () => {
    const arr = jsToScheme(CONSTANT_CTX, ["a", "b"]);
    expect(verdictLeafValues(arr)).toHaveLength(2);

    const dynCap = EnvCapability.define("test/wave3-arr", {
      symbols: (symbol, z) => ({
        "arr-hollow-str": symbol.rosetta`arr-hollow-str`({ input: [], output: [z.dynamic] }, () => ["ok", ""]),
        "arr-hollow-bool": symbol.rosetta`arr-hollow-bool`({ input: [], output: [z.dynamic] }, () => ["ok", false]),
        "arr-two": symbol.rosetta`arr-two`({ input: [], output: [z.dynamic] }, () => ["SRC:a", "SRC:b"]),
        "arr-typed": symbol.rosetta`arr-typed`({ input: [], output: [z.dynamic] }, () => ["typed-match"]),
        "arr-empty": symbol.rosetta`arr-empty`({ input: [], output: [z.dynamic] }, () => []),
      }),
    });

    const runArr = async (src: string) => {
      const scope = LexicalScope.fresh(`wave3-arr-${seq++}`);
      const trace = new EvalTrace();
      const { values } = await execState(src, { scope, tap: trace, capabilities: [dynCap, testCap] });
      return { result: values.at(-1), trace, source: src };
    };

    const vStr = groundingVerdict(await runArr(`(arr-hollow-str)`));
    expect(vStr.verdict).toBe("unsigned");
    expect(vStr.checks.grounding).toBe("fail");

    const vBool = groundingVerdict(await runArr(`(arr-hollow-bool)`));
    expect(vBool.verdict).toBe("unsigned");
    expect(vBool.checks.grounding).toBe("fail");

    const vScoped = groundingVerdict({ ...(await runArr(`(arr-two)`)), focusLimit: 1 });
    expect(vScoped.leaves).toHaveLength(2);
    expect(vScoped.verdict).toBe("scoped");

    const vTyped = groundingVerdict(await runArr(`(begin "typed-match" (arr-typed))`));
    expect(vTyped.verdict).toBe("unsigned");
    expect(vTyped.checks.typedLiteral).toBe("fail");

    // Top-level empty array still yields 0 leaves ("nothing to sign")
    const vTopEmpty = groundingVerdict(await runArr(`(arr-empty)`));
    expect(vTopEmpty.verdict).toBe("unsigned");
    expect(vTopEmpty.leaves).toHaveLength(0);

    // Nested empty array becomes a hollow leaf rather than silently vanishing
    const vNestedEmpty = groundingVerdict(await runArr(`(list (evidence-read "a") (arr-empty))`));
    expect(vNestedEmpty.leaves).toHaveLength(2);
    expect(vNestedEmpty.verdict).toBe("unsigned");
    expect(vNestedEmpty.checks.grounding).toBe("fail");

    // Cyclic JS array wrapped in AJSArray terminates without infinite recursion
    const cyclic: unknown[] = ["x"];
    cyclic.push(cyclic);
    const cyclicLeaves = verdictLeafValues(jsToScheme(CONSTANT_CTX, cyclic));
    expect(cyclicLeaves).toHaveLength(1);
    expect(String(cyclicLeaves[0])).toBe("x");
  });

  it("treats nested empty #() and {} as hollow leaves while keeping top-level empty unsigned", async () => {
    const vecTop = groundingVerdict(await runTraced(`#()`));
    expect(vecTop.verdict).toBe("unsigned");
    expect(vecTop.leaves).toHaveLength(0);

    const dictTop = groundingVerdict(await runTraced(`{}`));
    expect(dictTop.verdict).toBe("unsigned");
    expect(dictTop.leaves).toHaveLength(0);

    const vecNested = groundingVerdict(await runTraced(`(list (evidence-read "a") #())`));
    expect(vecNested.leaves).toHaveLength(2);
    expect(vecNested.verdict).toBe("unsigned");
    expect(vecNested.checks.grounding).toBe("fail");

    const dictNested = groundingVerdict(await runTraced(`(list (evidence-read "a") {})`));
    expect(dictNested.leaves).toHaveLength(2);
    expect(dictNested.verdict).toBe("unsigned");
    expect(dictNested.checks.grounding).toBe("fail");
  });

  it("collects all leaves across shared DAG sub-structures (seen rollback)", async () => {
    const bag = await runTraced(`(evidence-read "a")`);
    const shared = new APair(bag.result, nil);
    const root = new APair(shared, new APair(shared, nil));
    expect(verdictLeafValues(root)).toHaveLength(2);

    const dagRes = await runTraced(`(let ((s (vector (evidence-read "a")))) (list s s))`);
    expect(verdictLeafValues(dagRes.result)).toHaveLength(2);
  });

  it("rejects forged or cleared provenance IDs in Gate 1 against trace provenance points", async () => {
    const bag = await runTraced(`(evidence-read "k")`);
    const forged = new AString("forged", new Set([999_999]));
    const vForged = groundingVerdict({ ...bag, result: forged });
    expect(vForged.verdict).toBe("unsigned");
    expect(vForged.checks.grounding).toBe("fail");
    expect(vForged.leaves[0]!.origin).toBe("input");
    expect(vForged.leaves[0]!.reads).toEqual([]);

    bag.trace.clear();
    const vCleared = groundingVerdict(bag);
    expect(vCleared.verdict).toBe("unsigned");
    expect(vCleared.checks.grounding).toBe("fail");
  });

  it("ignores #; and #_ datum comments in sourceStringLiterals while keeping Gate 2 AString-only", async () => {
    expect(sourceStringLiterals('#; "SRC:q" (evidence-read "q")').has("SRC:q")).toBe(false);
    expect(sourceStringLiterals('#_ (list "SRC:q") (evidence-read "q")').has("SRC:q")).toBe(false);
    expect(sourceStringLiterals(String.raw`"foo\"`).has('foo"')).toBe(true);

    const bagSemi = await runTraced(`#; "SRC:q" (evidence-read "q")`);
    expect(groundingVerdict(bagSemi).verdict).toBe("signable");

    const bagUnder = await runTraced(`#_ (list "SRC:q") (evidence-read "q")`);
    expect(groundingVerdict(bagUnder).verdict).toBe("signable");

    // Gate 2 remains AString-only: grounded symbol is not caught by typedLiteral
    const bagSym = await runTraced(`(begin 'SRC:k (string->symbol (evidence-read "k")))`);
    const vSym = groundingVerdict(bagSym);
    expect(vSym.checks.grounding).toBe("pass");
    expect(vSym.checks.typedLiteral).toBe("pass");
    expect(vSym.verdict).toBe("signable");
  });

  it("avoids [object Object] in displayLeaf and builds complete reverseChain on re-parsed forms and bare symbols", async () => {
    const bag = await runTraced(`(list (evidence-read "k"))`);
    const rawObj = groundingVerdict({ ...bag, result: { a: 1 } });
    expect(rawObj.leaves[0]!.display).not.toContain("[object Object]");
    expect(rawObj.report).not.toContain("[object Object]");

    const pendingPromise = Promise.resolve(1);
    const rawPromise = groundingVerdict({ ...bag, result: pendingPromise });
    expect(rawPromise.leaves[0]!.display).not.toContain("[object Object]");

    // Re-parsed forms should still match inline trace points in reverseChain
    const reparsedForms = await parse(bag.source);
    const vReparsed = groundingVerdict({ ...bag, forms: reparsedForms });
    expect(vReparsed.verdict).toBe("signable");
    expect(vReparsed.reverseChain).toBeDefined();
    const chainPoints = new Set(vReparsed.reverseChain!.points);
    expect(vReparsed.leaves.every((l) => l.reads.every((id) => chainPoints.has(id)))).toBe(true);

    // Bare trailing symbol without forms passed should slice only keep, not drop
    const bagBare = await runTraced(`(define keep (evidence-read "k")) (define drop (evidence-read "d")) keep`);
    const vBare = groundingVerdict(bagBare);
    expect(vBare.verdict).toBe("signable");
    expect(vBare.reverseChain).toBeDefined();
    expect(vBare.reverseChain!.program).toMatch(/keep/);
    expect(vBare.reverseChain!.program).not.toMatch(/drop/);
    expect(vBare.reverseChain!.points).toEqual(vBare.leaves[0]!.reads);
  });
});

describe("Wave 3.1 — analysis/uneval.ts (buildUneval)", () => {
  it("isolates scope and trace while keeping provenance intact on selector evaluation", async () => {
    const bag = await runTraced(`(define x (evidence-read "k")) x`);
    const forms = await parse(bag.source);
    const beforeLen = bag.trace.invocationLog.length;
    const beforeForm = lastTopLevelForm(bag.trace);

    const container = buildUneval({ ...bag, forms });
    const res = await container.uneval(`(string-append result "!")`);
    expect(res.value).toBe("SRC:k!");
    expect(res.provenance.length).toBeGreaterThan(0);
    expect(bag.trace.invocationLog.length).toBe(beforeLen);
    expect(lastTopLevelForm(bag.trace)).toBe(beforeForm);
    await expect(execState(`result`, { scope: bag.scope })).rejects.toThrow(/Unbound/i);
  });

  it("handles multi-form selectors, trailing comments, selector-only helper defines, result shadowing, deep provenance, and bare symbol outputs", async () => {
    // 1. Multi-form selector
    const bagMulti = await runTraced(`(define keep (evidence-read "k")) (list keep)`);
    const multiContainer = buildUneval({ ...bagMulti, forms: [] });
    const multiRes = await multiContainer.uneval(`(define prefix "P:") (string-append prefix (car result))`);
    expect(multiRes.value).toBe("P:SRC:k");
    expect(await reExecValue(multiRes.program)).toBe("P:SRC:k");

    // 2. Trailing semicolon comment in selector
    const commentRes = await multiContainer.uneval(`(car result) ; trailing comment`);
    expect(commentRes.value).toBe("SRC:k");
    expect(await reExecValue(commentRes.program)).toBe("SRC:k");

    // 3. Selector-only helper define retention
    const bagHelper = await runTraced(`
      (define (wrap s) (string-append "[" s "]"))
      (define unused (evidence-read "u"))
      (define keep (evidence-read "k"))
      (list keep)
    `);
    const helperContainer = buildUneval({ ...bagHelper, forms: [] });
    const helperRes = await helperContainer.uneval(`(wrap (car result))`);
    expect(helperRes.value).toBe("[SRC:k]");
    expect(helperRes.program).toMatch(/\(define \(wrap s\)/);
    expect(helperRes.program).toMatch(/\(define keep/);
    expect(helperRes.program).not.toMatch(/unused/);
    expect(await reExecValue(helperRes.program)).toBe("[SRC:k]");

    // 4. Shadowed unrelated top-level `result` is pruned
    const bagShadow = await runTraced(`
      (define result (evidence-read "unrelated"))
      (define keep (evidence-read "k"))
      (list keep)
    `);
    const shadowRes = await buildUneval({ ...bagShadow, forms: [] }).uneval(`(car result)`);
    expect(shadowRes.value).toBe("SRC:k");
    expect(shadowRes.program).not.toMatch(/unrelated/);

    // 5. Deep provenance on container selector result
    const deepRes = await multiContainer.uneval(`(list (car result))`);
    expect(deepRes.provenance.length).toBeGreaterThan(0);
    const pts = new Set(deepRes.points);
    expect(deepRes.provenance.every((id) => pts.has(id))).toBe(true);

    // 6. Bare symbol output with forms: [] uses opts.source
    const bagBare = await runTraced(`
      (define keep (evidence-read "k"))
      (define drop (evidence-read "d"))
      keep
    `);
    const bareRes = await buildUneval({ ...bagBare, forms: [] }).uneval(`result`);
    expect(bareRes.value).toBe("SRC:k");
    expect(bareRes.program).toMatch(/keep/);
    expect(bareRes.program).not.toMatch(/drop/);
    expect(await reExecValue(bareRes.program)).toBe("SRC:k");
  });
});

describe("Wave 3.1 — analysis/statechart.ts", () => {
  it("computes Lamport layers in true DAG topological order on nested calls (all forward edges)", async () => {
    const { trace } = await runTraced(`(step-c (step-b (step-a "x")))`);
    const chart = traceToStatechart(trace);
    const byLabel = new Map(chart.nodes.map((n) => [n.label, n]));
    expect(byLabel.get("step-a")?.layer).toBe(0);
    expect(byLabel.get("step-b")?.layer).toBe(1);
    expect(byLabel.get("step-c")?.layer).toBe(2);
    expect(chart.layerCount).toBe(3);
    expect(chart.edges.every((e) => e.kind === "forward")).toBe(true);
    expect(chart.edges).toEqual(
      expect.arrayContaining([
        expect.objectContaining({ from: byLabel.get("step-a")!.id, to: byLabel.get("step-b")!.id, kind: "forward" }),
        expect.objectContaining({ from: byLabel.get("step-b")!.id, to: byLabel.get("step-c")!.id, kind: "forward" }),
      ]),
    );
  });

  it("preserves cross-iteration self-loopback edges on a single AST cell", async () => {
    const { trace } = await runTraced(`
      (let loop ((i 0) (x (step "init")))
        (if (= i 2) x (loop (+ i 1) (step x))))
    `);
    const chart = traceToStatechart(trace);
    const loopSteps = chart.nodes.filter((n) => n.label === "step" && n.count === 2);
    expect(loopSteps).toHaveLength(1);
    const cellId = loopSteps[0]!.id;
    expect(chart.edges).toContainEqual({ from: cellId, to: cellId, kind: "loopback" });
  });
});

function bruteForceMdl(forest: CandidateBox[]): { bestBits: number; decisions: Map<string, Decision> } {
  const boxes: CandidateBox[] = [];
  const collect = (b: CandidateBox): void => {
    boxes.push(b);
    for (const ch of b.children) collect(ch);
  };
  for (const r of forest) collect(r);

  const count = boxes.length;
  const refBits = (count > 0 ? Math.log2(count) : 0) || 1;
  const univ = (n: number) => (n <= 1 ? 0 : Math.log2(n)) + Math.log2(2.865);
  const log2 = (k: number) => (k <= 1 ? 0 : Math.log2(k));
  const ref = (b: CandidateBox) => refBits + univ(b.n) + (b.boundaryPorts ?? 0) * refBits;

  let bestBits = Number.POSITIVE_INFINITY;
  let bestAssign = new Map<string, Decision>();
  const evalTree = (b: CandidateBox, mult: number, assign: Map<string, Decision>): number => {
    if (assign.get(b.id) === "collapsed") {
      let cost = b.localBits + mult * ref(b) + mult * b.n * log2(b.distinctShapes ?? 1);
      for (const ch of b.children) cost += evalTree(ch, 1, assign);
      return cost;
    }
    const nextMult = mult * b.n;
    let cost = nextMult * b.localBits;
    for (const ch of b.children) cost += evalTree(ch, nextMult, assign);
    return cost;
  };

  for (let mask = 0; mask < 1 << boxes.length; mask++) {
    const assign = new Map<string, Decision>();
    let ok = true;
    for (let i = 0; i < boxes.length; i++) {
      const d: Decision = (mask & (1 << i)) === 0 ? "expanded" : "collapsed";
      if (boxes[i]!.force && boxes[i]!.force !== d) {
        ok = false;
        break;
      }
      assign.set(boxes[i]!.id, d);
    }
    if (!ok) continue;
    let total = 0;
    for (const r of forest) total += evalTree(r, 1, assign);
    if (total < bestBits) {
      bestBits = total;
      bestAssign = assign;
    }
  }
  return { bestBits, decisions: bestAssign };
}

describe("Wave 3.1 — analysis/mdl-collapse.ts", () => {
  it("includes shapeSelector in totalBits when distinctShapes > 1", () => {
    const single: CandidateBox = { id: "x", type: "unfold", n: 10, localBits: 20, distinctShapes: 4, children: [] };
    const { decisions, totalBits } = collapseMDL([single]);
    expect(decisions.get("x")).toBe("collapsed");
    const expectedRefCost = 1 + Math.log2(10) + Math.log2(2.865);
    const expectedShapeSelector = 10 * Math.log2(4);
    expect(totalBits).toBeCloseTo(20 + expectedRefCost + expectedShapeSelector, 6);
  });

  it("solves multi-level DP globally optimally and matches brute force", () => {
    const loopOnceInner: CandidateBox[] = [
      {
        id: "loop",
        type: "loop",
        n: 50,
        localBits: 6,
        children: [{ id: "inner", type: "unfold", n: 1, localBits: 20, children: [] }],
      },
    ];
    const r1 = collapseMDL(loopOnceInner);
    expect(r1.decisions.get("loop")).toBe("collapsed");
    expect(r1.decisions.get("inner")).toBe("expanded");

    const threeLevel: CandidateBox[] = [
      {
        id: "A",
        type: "loop",
        n: 10,
        localBits: 5,
        children: [
          {
            id: "B",
            type: "unfold",
            n: 5,
            localBits: 1,
            distinctShapes: 256,
            children: [{ id: "C", type: "unfold", n: 1, localBits: 50, children: [] }],
          },
        ],
      },
    ];
    const r3 = collapseMDL(threeLevel);
    const bf3 = bruteForceMdl(threeLevel);
    expect(r3.decisions.get("A")).toBe("collapsed");
    expect(r3.decisions.get("B")).toBe("expanded");
    expect(r3.decisions.get("C")).toBe("collapsed");
    expect(r3.totalBits).toBeCloseTo(bf3.bestBits, 6);
    expect(r3.totalBits).toBeLessThanOrEqual(r3.rawBits + 1e-9);

    const trees: CandidateBox[][] = [
      loopOnceInner,
      threeLevel,
      [
        {
          id: "outer",
          type: "loop",
          n: 4,
          localBits: 1,
          distinctShapes: 64,
          children: [
            {
              id: "mid",
              type: "unfold",
              n: 3,
              localBits: 8,
              distinctShapes: 2,
              children: [{ id: "leaf", type: "unfold", n: 2, localBits: 30, children: [] }],
            },
          ],
        },
      ],
    ];
    for (const f of trees) {
      const res = collapseMDL(f);
      const bf = bruteForceMdl(f);
      expect(res.totalBits).toBeCloseTo(bf.bestBits, 6);
      expect(res.totalBits).toBeLessThanOrEqual(res.rawBits + 1e-9);
    }
  });
});

describe("Wave 3.1 — analysis/trace-artifact.ts and package exports", () => {
  it("exports TraceArtifactVersionError from the package entry", () => {
    expect((entry as { TraceArtifactVersionError?: unknown }).TraceArtifactVersionError).toBe(
      TraceArtifactVersionError,
    );
  });

  it("deep-clones serialized artifacts so mutations cannot leak across artifacts", async () => {
    const sharedPayload = { nested: [1, 2] };
    const metaCap = EnvCapability.define("test/wave3-artifact-meta", {
      symbols: (symbol, z) => ({
        "meta-read": symbol.rosetta`meta-read: returns shared payload`(
          { input: [], output: [z.dynamic] },
          () => sharedPayload,
        ),
      }),
    });
    const scope = LexicalScope.fresh(`wave3-artifact-${seq++}`);
    const trace = new EvalTrace();
    await execState(`(filter (lambda (x) (not (null? x))) (map (lambda (s) (meta-read)) (list "a" "b")))`, {
      scope,
      tap: trace,
      capabilities: [metaCap],
    });
    const a1 = serializeTrace(trace);
    const a2 = serializeTrace(trace);
    expect(a1).toEqual(a2);

    const fanout = a1.graph.roots.find((r) => r.kind === "fanout");
    expect(fanout).toBeDefined();
    if (fanout && fanout.kind === "fanout") {
      fanout.stages.push({ label: "mutated", id: 999 });
      fanout.inputs.push({ producer: "mutated@1:1" });
      fanout.outputs.push({ producer: "mutated@1:1" });
      const firstLeaf = fanout.iterations[0]?.[0];
      if (firstLeaf && firstLeaf.kind === "leaf") {
        (firstLeaf.value as { nested: number[] }).nested.push(999);
      }
    }
    const dec = a1.graph.roots.find((r) => r.kind === "decision");
    if (dec && dec.kind === "decision" && dec.verdicts && dec.verdicts[0]) {
      dec.verdicts[0].origins.push(999_999);
    }
    a1.graph.edges.push({ from: 1, to: 2, kind: "data" });
    a1.graph.warnings.push("mutated warning");

    const a2Fanout = a2.graph.roots.find((r) => r.kind === "fanout");
    expect(a2Fanout && a2Fanout.kind === "fanout" ? a2Fanout.stages.some((s) => s.label === "mutated") : true).toBe(
      false,
    );
    const a2Leaf = a2Fanout && a2Fanout.kind === "fanout" ? a2Fanout.iterations[0]?.[0] : undefined;
    expect(a2Leaf && a2Leaf.kind === "leaf" ? (a2Leaf.value as { nested: number[] }).nested : []).toEqual([1, 2]);
    const a2Dec = a2.graph.roots.find((r) => r.kind === "decision");
    if (a2Dec && a2Dec.kind === "decision" && a2Dec.verdicts && a2Dec.verdicts[0]) {
      expect(a2Dec.verdicts[0].origins).not.toContain(999_999);
    }
    expect(a2.graph.warnings).not.toContain("mutated warning");
    expect(a2.graph.edges.length).toBeLessThan(a1.graph.edges.length);
  });

  it("rejects non-integer, zero, negative, NaN, non-number, and future versions in loadTraceArtifact", () => {
    const emptyGraph = serializeTrace(new EvalTrace()).graph;

    expect(() => loadTraceArtifact({ version: TRACE_PROTOCOL_VERSION + 1, graph: emptyGraph })).toThrow(
      `Trace artifact version ${TRACE_PROTOCOL_VERSION + 1} is newer than this visualizer supports (${TRACE_PROTOCOL_VERSION}). Update the visualizer.`,
    );

    for (const bad of [0, -1, Number.NaN, 1.5, "1" as unknown as number]) {
      expect(() => loadTraceArtifact({ version: bad, graph: emptyGraph })).toThrow(TraceArtifactVersionError);
    }
  });
});
