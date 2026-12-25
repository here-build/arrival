import { EnvCapability, execState, jsToScheme, LexicalScope } from "@here.build/arrival";
import { CONSTANT_CTX } from "@here.build/arrival/host-internals";
import { APair, AString, nil } from "@here.build/arrival/reflect-internals";
import { describe, expect, it } from "vitest";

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

  it("ignores #; and #_ datum comments in sourceStringLiterals and catches numeric/symbol/char literals in Gate 2 (PROV-05)", async () => {
    expect(sourceStringLiterals('#; "SRC:q" (evidence-read "q")').has("SRC:q")).toBe(false);
    expect(sourceStringLiterals('#_ (list "SRC:q") (evidence-read "q")').has("SRC:q")).toBe(false);
    expect(sourceStringLiterals(String.raw`"foo\"`).has('foo"')).toBe(true);

    const bagSemi = await runTraced(`#; "SRC:q" (evidence-read "q")`);
    expect(groundingVerdict(bagSemi).verdict).toBe("signable");

    const bagUnder = await runTraced(`#_ (list "SRC:q") (evidence-read "q")`);
    expect(groundingVerdict(bagUnder).verdict).toBe("signable");

    // PROV-05: Gate 2 catches source-typed symbol literals
    const bagSym = await runTraced(`(begin 'SRC:k (string->symbol (evidence-read "k")))`);
    const vSym = groundingVerdict(bagSym);
    expect(vSym.checks.grounding).toBe("pass");
    expect(vSym.checks.typedLiteral).toBe("fail");
    expect(vSym.verdict).toBe("unsigned");

    // PROV-05: Galois annihilation drops provenance on exact (* 0 x), failing Gate 1 immediately
    const bagNumAnnihilated = await runTraced(`(+ (* 0 (string-length (evidence-read "a"))) 9999999)`);
    const vNumAnnihilated = groundingVerdict(bagNumAnnihilated);
    expect(vNumAnnihilated.checks.grounding).toBe("fail");
    expect(vNumAnnihilated.verdict).toBe("unsigned");

    // PROV-05: Gate 2 also catches source-typed numeric literals when provenance survives Gate 1
    const bagNum = await runTraced(`(begin 12 (+ 7 (string-length (evidence-read "a"))))`);
    const vNum = groundingVerdict(bagNum);
    expect(vNum.checks.grounding).toBe("pass");
    expect(vNum.checks.typedLiteral).toBe("fail");
    expect(vNum.verdict).toBe("unsigned");

    // PROV-05: Gate 2 catches char literals
    const bagChar = await runTraced(String.raw`(begin #\S (string-ref (evidence-read "a") 0))`);
    const vChar = groundingVerdict(bagChar);
    expect(vChar.checks.grounding).toBe("pass");
    expect(vChar.checks.typedLiteral).toBe("fail");
    expect(vChar.verdict).toBe("unsigned");

    // V6: legitimately derived string findings remain signable
    const bagDerived = await runTraced(`(string-upcase (evidence-read "a"))`);
    const vDerived = groundingVerdict(bagDerived);
    expect(vDerived.checks.grounding).toBe("pass");
    expect(vDerived.checks.typedLiteral).toBe("pass");
    expect(vDerived.verdict).toBe("signable");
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
