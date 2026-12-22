import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { port, type Resource } from "../../common/resources.js";
import * as symbol from "../../common/symbols/index.js";
import * as z from "../../common/scheme-zod/index.js";
import { BASE_ROSTER } from "../../env/base-roster.js";
import { parse } from "../../eval/generator-exec.js";
import { AExact } from "../../values/primitives/AExact.js";
import { nil } from "../../values/primitives/ANil.js";
import { APair } from "../../values/primitives/APair.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { gensym } from "../../values/values-repr.js";
import { applyWireInEnv, hermeticApply } from "../gamma.js";
import { hermeticEnv } from "../hermetic-env.js";
import type { SymbolProvenanceMeta } from "../../common/symbols/_bake.js";
import type { Classifier } from "../lineage.js";
import { buildPreludeSource, classifyProgramPrelude } from "../prelude.js";
import { FrozenMints, replayGraphEgress } from "../replay.js";
import { buildWireframe } from "../wireframe/builder.js";
import { freeVars } from "../wireframe/free-vars.js";
import { hashGraph } from "../wireframe/hash.js";
import type { Wire, WireframeGraph, WireframeProgram } from "../wireframe/types.js";
import { unboundSlots } from "./_helpers/validate-wireframe.js";

const SOURCE_META: SymbolProvenanceMeta = {
  effectful: true,
  outputOrigin: "all-source",
  sink: false,
  callables: [],
  parallelizing: false,
  outOfTime: false,
};
const SINK_META: SymbolProvenanceMeta = {
  effectful: true,
  outputOrigin: "void",
  sink: true,
  callables: [],
  parallelizing: false,
  outOfTime: false,
};
const FAN_META: SymbolProvenanceMeta = {
  effectful: false,
  outputOrigin: "all-pipe",
  sink: false,
  callables: [{ kind: "positional", position: 0, parallelizing: true, outOfTime: false, effectful: undefined }],
  parallelizing: true,
  outOfTime: false,
};

const METAS: Record<string, SymbolProvenanceMeta> = {
  "src-a": SOURCE_META,
  "src-b": SOURCE_META,
  check: SOURCE_META,
  "emit!": SINK_META,
  map: FAN_META,
  filter: FAN_META,
};

const C: Classifier = { metaOf: (op) => METAS[op] };

const BASE = new Set([
  "+",
  "-",
  "*",
  "=",
  ">=",
  "<",
  ">",
  "positive?",
  "not",
  "car",
  "cdr",
  "cons",
  "list",
  "length",
  "vector-length",
  "string-length",
  "equal?",
]);
const isBaseName = (n: string): boolean => BASE.has(n);

async function wf(code: string): Promise<WireframeProgram> {
  const forms = await parse(code);
  return buildWireframe(forms, { classifier: C, isBaseName });
}

const wireTo = (g: WireframeGraph, slot: string): Wire | undefined => g.wires.find((w) => w.consumer.slot === slot);

describe("Wave 2.2 Group 1 — uneval.ts inN capture, lexical shadowing & bar symbols", () => {
  it("avoids capturing frame binding names like in0 when minting cut parameters", async () => {
    const p = await wf("(let ((in0 42)) (+ in0 (src-a)))");
    const out = wireTo(p.main, "out")!;
    expect(out.params).not.toContain("in0");
    expect(out.params).toHaveLength(1);
    const paramName = out.params[0]!;
    const replayed = await hermeticApply({
      wire: out,
      ingress: { [paramName]: new AExact(10) },
      basePacks: [],
      prelude: p.prelude.source,
    });
    expect(replayed).toBe(52);
  });

  it("treats lexically shadowed base and material names as slot params/captures", async () => {
    const p1 = await wf("(map (lambda (list) (list 1)) xs)");
    expect(unboundSlots(p1, { declaredIngress: new Set(["xs"]) })).toEqual([]);
    const fan1 = p1.main.nodes.find((n) => n.kind === "fan");
    if (fan1?.kind !== "fan" || !fan1.template) throw new Error("expected fan template");
    const out1 = wireTo(fan1.template, "out")!;
    expect(out1.params).toContain("list");

    const p2 = await wf("(define (fetch x) (src-a x)) (map (lambda (fetch) (+ fetch 1)) xs)");
    expect(unboundSlots(p2, { declaredIngress: new Set(["xs"]) })).toEqual([]);
    const fan2 = p2.main.nodes.find((n) => n.kind === "fan");
    if (fan2?.kind !== "fan" || !fan2.template) throw new Error("expected fan template");
    expect(wireTo(fan2.template, "out")!.params).toContain("fetch");

    const p3 = await wf("(let ((list (src-a))) (map (lambda (x) (list x)) xs))");
    expect(unboundSlots(p3, { declaredIngress: new Set(["xs"]) })).toEqual([]);
    const fan3 = p3.main.nodes.find((n) => n.kind === "fan");
    if (fan3?.kind !== "fan") throw new Error("expected fan");
    expect(fan3.captures).toContain("list");
  });

  it("re-serializes bar-quoted binding and wire parameter names cleanly", async () => {
    const p = await wf("(let ((|a b| 1)) (+ |a b| (src-a)))");
    const out = wireTo(p.main, "out")!;
    const paramName = out.params[0]!;
    expect(await parse(out.source)).toHaveLength(1);
    const val = await hermeticApply({
      wire: out,
      ingress: { [paramName]: new AExact(5) },
      basePacks: [],
      prelude: p.prelude.source,
    });
    expect(val).toBe(6);
  });
});

describe("Wave 2.2 Group 2 — Interned ASymbol isolation in GraphBuilder.cuts", () => {
  it("keeps distinct per-occurrence cuts in [...] and {...} and bracket let without rewriting quoted/shadowed symbols", async () => {
    const pVec = await wf("(list [src-a src-a] 'src-a (let ((src-a 1)) src-a))");
    expect(unboundSlots(pVec)).toEqual([]);
    const closuresVec = pVec.main.nodes.filter((n) => n.kind === "closure");
    expect(closuresVec).toHaveLength(2);
    const outVec = wireTo(pVec.main, "out")!;
    expect(outVec.source).toContain("(quote src-a)");
    expect(outVec.source).toContain("(let ((src-a 1)) src-a)");

    const pDict = await wf("(list {:a src-a :b src-a} 'src-a)");
    expect(unboundSlots(pDict)).toEqual([]);
    const closuresDict = pDict.main.nodes.filter((n) => n.kind === "closure");
    expect(closuresDict).toHaveLength(2);
    expect(wireTo(pDict.main, "out")!.source).toContain("(quote src-a)");

    const pBracketLet = await wf("(let [f src-a] (list f 'src-a))");
    expect(unboundSlots(pBracketLet)).toEqual([]);
    const outBracket = wireTo(pBracketLet.main, "out")!;
    expect(outBracket.source).toContain("(quote src-a)");
    expect(outBracket.source).not.toContain("(f src-a)");
  });
});

describe("Wave 2.2 Group 3 — Top-level define redefinitions", () => {
  it("never smuggles an earlier port-reaching define into prelude when redefined pure later", async () => {
    const code = "(define x (src-a)) (define x 42) (+ x 1)";
    const forms = await parse(code);
    const membership = classifyProgramPrelude(forms, C);
    expect(membership.wireframe.has("x")).toBe(true);
    expect(membership.pure.has("x")).toBe(false);
    expect(buildPreludeSource(forms, membership)).not.toContain("src-a");

    const p = await wf(code);
    expect(p.prelude.source).not.toContain("src-a");
    expect(p.main.nodes.some((n) => n.kind === "source" && n.op === "src-a")).toBe(true);
    expect(unboundSlots(p)).toEqual([]);
  });

  it("handles (define f 1) followed by (define (f y) (src-b y)) cleanly", async () => {
    const p = await wf("(define f 1) (define (f y) (src-b y)) (f 2)");
    expect(p.templates.get("f")?.params).toEqual(["y"]);
    expect(p.main.nodes.some((n) => n.kind === "template-ref" && n.name === "f")).toBe(true);
    expect(unboundSlots(p)).toEqual([]);
  });

  it("handles (define (f y) (src-b y)) followed by (define f 1) cleanly", async () => {
    const p = await wf("(define (f y) (src-b y)) (define f 1) (+ f 2)");
    expect(unboundSlots(p)).toEqual([]);
    expect(p.prelude.source).not.toContain("src-b");
  });
});

describe("Wave 2.2 Group 4 — 3+ operand and/or lazy mux", () => {
  it("chains lazy muxes for 3+ operand and/or and does not demand short-circuited arms", async () => {
    const pAnd = await wf("(and #t #f (src-a 1))");
    expect(unboundSlots(pAnd)).toEqual([]);
    expect(pAnd.main.nodes.filter((n) => n.kind === "mux").length).toBeGreaterThanOrEqual(2);
    const frozen = new FrozenMints();
    const res = await replayGraphEgress({ program: pAnd, frozen });
    expect(res.value).toBe(false);
    expect(frozen.sentinels.size).toBe(0);

    const pOr = await wf("(or #f #t (src-a 1))");
    expect(unboundSlots(pOr)).toEqual([]);
    expect(pOr.main.nodes.filter((n) => n.kind === "mux").length).toBeGreaterThanOrEqual(2);
    const frozenOr = new FrozenMints();
    const resOr = await replayGraphEgress({ program: pOr, frozen: frozenOr });
    expect(resOr.value).toBe(true);
    expect(frozenOr.sentinels.size).toBe(0);

    const pAnd4 = await wf("(and #t #f #t (src-a 1))");
    expect(unboundSlots(pAnd4)).toEqual([]);
    expect(pAnd4.main.nodes.filter((n) => n.kind === "mux").length).toBeGreaterThanOrEqual(3);
  });
});

describe("Wave 2.2 Group 5 — guard => passes clause.test to receiver", () => {
  it("applies the => receiver in guard to the test value, not the condition variable", async () => {
    const p = await wf("(guard (e ((+ e 10) => (lambda (v) (* v 2)))) (src-a))");
    expect(unboundSlots(p)).toEqual([]);
    const guardIdx = p.main.nodes.findIndex((n) => n.kind === "guard");
    expect(guardIdx).toBeGreaterThanOrEqual(0);
    const arm0 = p.main.wires.find((w) => w.consumer.node === guardIdx && w.consumer.slot === "arm0");
    expect(arm0?.source).toContain("(+ e 10)");
  });
});

describe("Wave 2.2 Group 6 — internal (define (g y) ...) in let bodies", () => {
  it("cuts internal function defines in top-level and nested let bodies as closures", async () => {
    for (const code of [
      "(let ((x (src-a))) (define (g y) (src-b (+ x y))) (g 1))",
      "(+ 1 (let ((x (src-a))) (define (g y) (src-b (+ x y))) (g 1)))",
    ]) {
      const p = await wf(code);
      expect(unboundSlots(p)).toEqual([]);
      for (const w of p.main.wires) {
        expect(w.source).not.toContain("src-b");
      }
      expect(p.main.nodes.some((n) => n.kind === "closure" && n.template !== undefined)).toBe(true);
    }
  });
});

describe("Wave 2.2 Group 7 — 2-pass defineCaptures, lexical pendingCaptures, validate & hash", () => {
  it("computes transitive defineCaptures for forward calls and self-recursion", async () => {
    const pFwd = await wf("(define v (src-a)) (define (f x) (g x)) (define (g x) (+ v (src-b x))) (f 1)");
    expect(unboundSlots(pFwd)).toEqual([]);
    expect(pFwd.templates.get("f")?.captures).toContain("v");
    expect(pFwd.templates.get("g")?.captures).toContain("v");
    const refF = pFwd.main.nodes.findIndex((n) => n.kind === "template-ref" && n.name === "f");
    expect(pFwd.main.wires.some((w) => w.consumer.node === refF && w.consumer.slot === "capture:v")).toBe(true);

    const pRec = await wf("(define v (src-a)) (define (rec n) (if (= n 0) (+ v (src-b n)) (rec (- n 1)))) (rec 1)");
    expect(unboundSlots(pRec)).toEqual([]);
    expect(pRec.templates.get("rec")?.captures).toContain("v");
    const refRec = pRec.main.nodes.findIndex((n) => n.kind === "template-ref" && n.name === "rec");
    expect(pRec.main.wires.some((w) => w.consumer.node === refRec && w.consumer.slot === "capture:v")).toBe(true);
  });

  it("wires pendingCaptures for define refs in top-level lexical scope even inside local shadowing", async () => {
    const p1 = await wf("(define v (src-a)) (define (f x) (+ v (src-b x))) (let ((v 999)) (f 1))");
    expect(unboundSlots(p1)).toEqual([]);
    const capW1 = p1.main.wires.find((w) => w.consumer.slot === "capture:v")!;
    expect(capW1.source).toBe("(lambda (in0) (let* ((v in0)) v))");

    const p2 = await wf("(define v (src-a)) (define (f x) (+ v (src-b x))) (let ((v 999)) (map f (list 1)))");
    expect(unboundSlots(p2)).toEqual([]);
    const capW2 = p2.main.wires.find((w) => w.consumer.slot === "capture:v")!;
    expect(capW2.source).toBe("(lambda (in0) (let* ((v in0)) v))");
  });

  it("validate reports closure{ref:define} capture drift and missing/invalid guard selectors", () => {
    const baseProgram: WireframeProgram = {
      prelude: { names: new Set(), source: "" },
      membership: { pure: new Set(), wireframe: new Set(["f"]), reasons: new Map() },
      templates: new Map([
        [
          "f",
          {
            params: ["x"],
            captures: ["v"],
            graph: {
              nodes: [
                { kind: "source", op: "src-a", span: "s0" },
                { kind: "port", direction: "out", span: "p0" },
              ],
              wires: [
                {
                  source: "(lambda (v in0) (+ v in0))",
                  params: ["v", "in0"],
                  paramRefs: [
                    { kind: "slot", name: "v" },
                    { kind: "node", name: "in0", node: 0 },
                  ],
                  span: "w0",
                  consumer: { node: 1, slot: "out" },
                },
              ],
              egress: 1,
            },
          },
        ],
      ]),
      main: {
        nodes: [
          { kind: "closure", span: "c0", params: ["x"], captures: [], ref: { kind: "define", name: "f" } },
          {
            kind: "guard",
            op: "guard",
            span: "g0",
            var: "e",
            clauses: 2,
            hasFinally: false,
          },
          { kind: "port", direction: "out", span: "p1" },
        ],
        wires: [
          {
            source: "(lambda () 1)",
            params: [],
            paramRefs: [],
            span: "gb",
            consumer: { node: 1, slot: "body" },
          },
          {
            source: "(lambda () 2)",
            params: [],
            paramRefs: [],
            span: "ga0",
            consumer: { node: 1, slot: "arm0" },
          },
          {
            source: "(lambda () 3)",
            params: [],
            paramRefs: [],
            span: "ga1",
            consumer: { node: 1, slot: "arm1" },
          },
          {
            source: "(lambda (in0) in0)",
            params: ["in0"],
            paramRefs: [{ kind: "node", name: "in0", node: 0 }],
            span: "mo",
            consumer: { node: 2, slot: "out" },
          },
        ],
        egress: 2,
      },
    };
    const findings = unboundSlots(baseProgram);
    expect(findings.some((f) => f.name === "capture:v")).toBe(true);
    expect(findings.some((f) => f.name === "selector0")).toBe(true);
  });

  it("hashGraph distinguishes closure{ref:port} nodes with different roles", () => {
    const gSource: WireframeGraph = {
      nodes: [
        { kind: "closure", span: "s1", params: [], captures: [], ref: { kind: "port", op: "x", role: "source" } },
        { kind: "port", direction: "out", span: "s2" },
      ],
      wires: [
        {
          source: "(lambda (in0) in0)",
          params: ["in0"],
          paramRefs: [{ kind: "node", name: "in0", node: 0 }],
          span: "s3",
          consumer: { node: 1, slot: "out" },
        },
      ],
      egress: 1,
    };
    const gSink: WireframeGraph = {
      ...gSource,
      nodes: [
        { kind: "closure", span: "s1", params: [], captures: [], ref: { kind: "port", op: "x", role: "sink" } },
        { kind: "port", direction: "out", span: "s2" },
      ],
    };
    expect(hashGraph(gSource)).not.toBe(hashGraph(gSink));
  });
});

describe("Wave 2.2 Group 8 — while, => recur, named-let/do binders, factTagOf, pruneRootFrame, dropped/sink", () => {
  it("models while as a binder with interior test/body ports and captures", async () => {
    const p = await wf("(let ((limit (src-a))) (while (check limit) (emit! (src-b))))");
    expect(unboundSlots(p)).toEqual([]);
    const binder = p.main.nodes.find((n) => n.kind === "binder");
    expect(binder).toBeDefined();
    if (binder?.kind !== "binder") return;
    expect(binder.op).toBe("while");
    expect(binder.cycles).toBe(true);
    expect(binder.captures).toContain("limit");
    expect(binder.interior.nodes.some((n) => n.kind === "source" && n.op === "check")).toBe(true);
    expect(binder.interior.nodes.some((n) => n.kind === "source" && n.op === "src-b")).toBe(true);
    expect(binder.interior.nodes.some((n) => n.kind === "sink" && n.op === "emit!")).toBe(true);
    expect(p.main.nodes.some((n) => n.kind === "source" && n.op === "check")).toBe(false);
  });

  it("models cond => recur and case => recur inside named-let", async () => {
    const pCond = await wf("(let loop ((x 3)) (cond ((positive? x) => loop) (else (src-a 0))))");
    expect(unboundSlots(pCond)).toEqual([]);
    const bCond = pCond.main.nodes.find((n) => n.kind === "binder");
    if (bCond?.kind !== "binder") throw new Error("expected binder");
    expect(bCond.interior.nodes.some((n) => n.kind === "recur")).toBe(true);

    const pCase = await wf("(let loop ((x 1)) (case x ((1 2) => loop) (else (src-a 0))))");
    expect(unboundSlots(pCase)).toEqual([]);
    const bCase = pCase.main.nodes.find((n) => n.kind === "binder");
    if (bCase?.kind !== "binder") throw new Error("expected binder");
    expect(bCase.interior.nodes.some((n) => n.kind === "recur")).toBe(true);
  });

  it("clears outer loop binding inside named-let and wires do exit test to recur", async () => {
    const pNL = await wf("(let ((loop (src-a))) (let loop ((n 3)) (if (= n 0) (src-b) (loop (- n 1)))))");
    expect(unboundSlots(pNL)).toEqual([]);
    const bNL = pNL.main.nodes.find((n) => n.kind === "binder");
    if (bNL?.kind !== "binder") throw new Error("expected binder");
    expect(bNL.interior.nodes.some((n) => n.kind === "recur")).toBe(true);

    const pDo = await wf("(let ((limit (src-a))) (do ((i 0 (+ i 1))) ((>= i limit) (src-b i))))");
    expect(unboundSlots(pDo)).toEqual([]);
    const bDo = pDo.main.nodes.find((n) => n.kind === "binder");
    if (bDo?.kind !== "binder") throw new Error("expected binder");
    expect(bDo.captures).toContain("limit");
    const testWire = bDo.interior.wires.find((w) => w.consumer.slot === "test");
    expect(testWire).toBeDefined();

    await expect(wf("(do ((x)) (#t 1))")).resolves.toBeDefined();
    await expect(wf("(let ((x)) 1)")).resolves.toBeDefined();
  });

  it("guards factTagOf on pure prelude length and prunes shadowed rootFrame entries", async () => {
    const pLen = await wf("(define (length x) (car x)) (length (map f xs))");
    expect(wireTo(pLen.main, "out")?.fact).toBeUndefined();

    const pPrune = await wf("(define plan (src-a)) (let ((plan 42)) (+ plan 1))");
    expect(unboundSlots(pPrune)).toEqual([]);
    const out = wireTo(pPrune.main, "out")!;
    expect(out.paramRefs).toEqual([]);
  });

  it("keeps dropped non-tail forms out of value wires and leaves terminal sinks egress-null across let/begin", async () => {
    for (const sinkTail of ["(let ((x (src-a))) (emit! x))", "(begin (src-a) (emit! 1))"]) {
      const p = await wf(sinkTail);
      expect(p.main.egress).toBeNull();
    }

    for (const seqVal of ["(+ 1 (begin (emit! (src-a)) (src-b)))", "(+ 1 (let ((x 1)) (emit! (src-a)) (src-b)))"]) {
      const p = await wf(seqVal);
      const out = wireTo(p.main, "out")!;
      const sinkIdx = p.main.nodes.findIndex((n) => n.kind === "sink");
      expect(sinkIdx).toBeGreaterThanOrEqual(0);
      expect(out.paramRefs.some((r) => r.kind === "node" && r.node === sinkIdx)).toBe(false);
    }
  });
});

describe("Wave 2.2 Group 9 — free-vars.ts & quasiquote cdr parity", () => {
  it("binds let-syntax/letrec-syntax names, survives cdr cycles and shared DAGs, and honors hygiene gensyms and while", async () => {
    const [ls] = await parse("(let-syntax ((m (syntax-rules () ((_ a) (+ a 1))))) (m x))");
    expect([...freeVars(ls)]).toEqual(["x"]);

    const [lrs] = await parse("(letrec-syntax ((m (syntax-rules () ((_ a) (+ a 1))))) (m y))");
    expect([...freeVars(lrs)]).toEqual(["y"]);

    const [head] = await parse("#0=(a . #0#)");
    expect([...freeVars(head)]).toEqual(["a"]);

    const [shared] = await parse("(+ x 1)");
    const dag = new APair(
      new ASymbol("list"),
      new APair(
        new APair(new ASymbol("lambda"), new APair(new APair(new ASymbol("x"), nil), new APair(shared, nil))),
        new APair(shared, nil),
      ),
    );
    expect([...freeVars(dag)]).toContain("x");

    const hygLet = new APair(
      gensym("let"),
      new APair(
        new APair(new APair(new ASymbol("z"), new APair(new AExact(1), nil)), nil),
        new APair(new ASymbol("z"), nil),
      ),
    );
    expect([...freeVars(hygLet)]).toEqual([]);

    const [wForm] = await parse("(while (cond-fn y) (body-fn z))");
    expect([...freeVars(wForm)]).toEqual(["cond-fn", "y", "body-fn", "z"]);
  });

  it("handles nested quasiquote literal symbol and dotted unquote tail in freeVars and buildWireframe", async () => {
    const q1 = "`(a quasiquote (b ,(src-a)))";
    const [ast1] = await parse(q1);
    expect(freeVars(ast1)).toContain("src-a");
    const p1 = await wf(q1);
    expect(p1.main.nodes.some((n) => n.kind === "source" && n.op === "src-a")).toBe(true);

    const q2 = "`(a . ,(src-a))";
    const [ast2] = await parse(q2);
    expect(freeVars(ast2)).toContain("src-a");
    const p2 = await wf(q2);
    expect(p2.main.nodes.some((n) => n.kind === "source" && n.op === "src-a")).toBe(true);
  });
});

describe("Wave 2.2 Group 10 — hermetic-env.ts & gamma.ts isolation, preludes & disposal", () => {
  it("preserves capability .spec.prelude, isolates ingress from prelude closures, binds only wire.params, disposes RunContext, and makes release idempotent", async () => {
    const capPrelude = EnvCapability.define("test/w2-cap-prelude", {
      prelude: "(define cap-val 100)",
      symbols: () => ({}),
    });

    const prelude = "(define (helper n) (+ n 1)) (define (f x) (helper x))";
    const base = await hermeticEnv([...BASE_ROSTER, capPrelude], prelude);
    try {
      const wire = {
        source: "(lambda (helper) (list (f cap-val) helper))",
        params: ["helper"],
        paramRefs: [{ kind: "slot" as const, name: "helper" }],
        span: "w2-iso",
      };
      const boxed = await applyWireInEnv(base, wire, {
        helper: new AExact(99),
        inc: new AExact(999),
      });
      expect(boxed.toString()).toBe("(101 99)");

      // Prelude binding on base remains uncorrupted and cap-val stays bound
      const after = await applyWireInEnv(
        base,
        { source: "(lambda () (list (helper 1) cap-val))", params: [], paramRefs: [], span: "w2-after" },
        {},
      );
      expect(after.toString()).toBe("(2 100)");

      // Lease release idempotency: releasing twice yields distinct concurrent runs when leased twice
      const l1 = await base.lease();
      l1.release();
      l1.release();
      const l2 = await base.lease();
      const l3 = await base.lease();
      expect(l2.env.runCtx).not.toBe(l3.env.runCtx);
      l2.release();
      l3.release();
    } finally {
      await base.dispose();
    }

    // Dispose RunContext in hermeticApply on both success and failure
    const counts = { acquired: 0, disposed: 0 };
    const spyRes: Resource<{ ok: number }> = {
      kind: "test/w2-hermetic-dispose",
      async acquire() {
        counts.acquired += 1;
        return port({ ok: 1 }, () => {
          counts.disposed += 1;
        });
      },
    };
    const resCap = new EnvCapability("test/w2-res-cap", {
      prelude: "(define cap-num 7)",
      resources: { r: spyRes },
      symbols: {
        "res/val": symbol.rosetta`res/val: touch run resource`(
          { input: [], output: [z.number] },
          async function (this: { resources?: unknown }) {
            const bag = this.resources as { r: { get(): Promise<{ ok: number }> } };
            return (await bag.r.get()).ok;
          },
        ),
      },
    });

    const okVal = await hermeticApply({
      wire: {
        source: "(lambda (helper) (list (f cap-num) helper (res/val)))",
        params: ["helper"],
        paramRefs: [{ kind: "slot", name: "helper" }],
        span: "w2-ok",
      },
      ingress: { helper: new AExact(5), "+": new AExact(999) },
      basePacks: [resCap],
      prelude,
    });
    expect(okVal).toEqual([8, 5, 1]);
    expect(counts).toEqual({ acquired: 1, disposed: 1 });

    await expect(
      hermeticApply({
        wire: {
          source: '(lambda () (begin (res/val) (error "boom")))',
          params: [],
          paramRefs: [],
          span: "w2-err",
        },
        ingress: {},
        basePacks: [resCap],
        prelude: "",
      }),
    ).rejects.toThrow();
    expect(counts).toEqual({ acquired: 2, disposed: 2 });
  });
});
