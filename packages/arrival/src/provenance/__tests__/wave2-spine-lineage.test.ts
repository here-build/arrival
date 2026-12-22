import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import * as z from "../../common/scheme-zod/index.js";
import {
  assertCacheClassShape,
  assertResourcePathContractShape,
  contractMayCarryCallable,
  type SymbolProvenanceMeta,
} from "../../common/symbols/_bake.js";
import type { EnvWithInternals, ResolvingAmbient } from "../../env/AmbientRuntime.js";
import { inferenceEnv } from "../../env/inference-env.js";
import { CacheClassShapeError, TraceBudgetError } from "../../errors.js";
import { execState, execStateOverFrame, parse } from "../../eval/generator-exec.js";
import type { ClosureCallWindow, RecordCoordinate } from "../../eval/provenance-hooks.js";
import { toJS } from "../../membrane/rosetta.js";
import { makeCallCtx, type CallCtx } from "../../run/CallCtx.js";
import { ResourcePathShapeError } from "../../run/resource-paths.js";
import { RunContext, type RunEmission } from "../../run/RunContext.js";
import { ACharacter } from "../../values/primitives/ACharacter.js";
import { applyCallback, type ACallable } from "../../values/primitives/ACallable.js";
import { APair } from "../../values/primitives/APair.js";
import { AString } from "../../values/primitives/AString.js";
import type { SchemeValue } from "../../values/types.js";
import { gensym } from "../../values/values-repr.js";
import { applyCapability } from "../../__tests__/_fresh-env.js";
import { sStr } from "../../__tests__/_lineage-test-helpers.js";
import { eagerRunCtx } from "../../__tests__/_require-eager-oracle.js";
import { deepProvenance } from "../deep-provenance.js";
import { CLASSIFIED_SPECIAL_FORMS, classify, fullCone, type Classifier, type LineageNode } from "../lineage.js";
import { slotsOf } from "../lineage-auto-bindings.js";
import { headOf } from "../scope-id.js";
import { buildSlice, lastTopLevelForm } from "../slice.js";
import { PayloadStoreFake, ProvenanceStoreFake } from "../store/fakes.js";
import { EvalTrace } from "../trace.js";
import { buildWireframe } from "../wireframe/builder.js";
import { reachableNodesForDemand } from "../wireframe/loops.js";

class HandleBox {
  readonly label: string;
  constructor(label: string) {
    this.label = label;
  }
}

function makeWave2Cap() {
  return EnvCapability.define("test/wave2-sources", {
    symbols: (symbol, z) => ({
      "src-a": symbol.rosetta`src-a: source A`(
        { input: [], inputRest: z.dynamic, output: [z.string] },
        function (this: CallCtx) {
          return "val-a";
        },
      ),
      "src-b": symbol.rosetta`src-b: source B`(
        { input: [], inputRest: z.dynamic, output: [z.string] },
        function (this: CallCtx) {
          return "val-b";
        },
      ),
      "src-c": symbol.rosetta`src-c: source C`(
        { input: [], inputRest: z.dynamic, output: [z.string] },
        function (this: CallCtx) {
          return "val-c";
        },
      ),
      "fetch-item": symbol.rosetta`fetch-item: parameterized source`(
        { input: [z.string], output: [z.string] },
        function (this: CallCtx, s: string) {
          return `item:${s}`;
        },
      ),
      "fetch-dict": symbol.rosetta`fetch-dict: dict source`(
        { input: [], output: [z.record(z.string, z.string)] },
        function (this: CallCtx) {
          return { a: "from-rosetta", b: "other-rosetta" };
        },
      ),
      "fetch-list": symbol.rosetta`fetch-list: list source`(
        { input: [], output: [z.array(z.string)] },
        function (this: CallCtx) {
          return ["alpha", "beta"];
        },
      ),
      "rosetta-keep?": symbol.rosetta`rosetta-keep?: boolean predicate oracle`(
        { input: [z.string], output: [z.boolean] },
        function (this: CallCtx, s: string) {
          return s === "val-a";
        },
      ),
      "rosetta-combine": symbol.rosetta`rosetta-combine: binary combiner`(
        { input: [z.string, z.string], output: [z.string] },
        function (this: CallCtx, a: string, b: string) {
          return `${a}+${b}`;
        },
      ),
      "rosetta-cmp": symbol.rosetta`rosetta-cmp: comparator oracle`(
        { input: [z.string, z.string], output: [z.boolean], effectful: false },
        function (this: CallCtx, a: string, b: string) {
          return a > b;
        },
      ),
      "rosetta-id": symbol.rosetta`rosetta-id: unary oracle`(
        { input: [z.string], output: [z.string] },
        function (this: CallCtx, s: string) {
          return s;
        },
      ),
    }),
  });
}

describe("Wave 2.1 — trace.ts spine, field isolation, R2 length, HOFs, straggler #openCount & TraceBudgetError", () => {
  it("tolerates straggler exit after beginRun(), rejects active clear(), and handles gensym/ACharacter toolNameFor", async () => {
    const trace = new EvalTrace();
    const [pair] = await parse("(src-a)");
    const inv = trace.enter(pair as APair<SchemeValue, SchemeValue>, null);
    expect(() => trace.clear()).toThrow();
    trace.beginRun();
    trace.exit(inv, { value: new AString("late") });
    expect(() => trace.clear()).not.toThrow();

    const trace2 = new EvalTrace();
    const gHead = gensym("src-a");
    const invG = trace2.enter(new APair(gHead, new APair(new AString("x"), undefined as never)), null);
    trace2.markProvenancePoint(invG);
    trace2.exit(invG, { value: new AString("ok") });
    expect(trace2.toolNameFor(invG.id)).toBe("src-a");

    const invChar = trace2.enter(new APair(new ACharacter(" "), undefined as never), null);
    trace2.markProvenancePoint(invChar);
    trace2.exit(invChar, { value: new AString("ok") });
    expect(trace2.toolNameFor(invChar.id)).toBeUndefined();
  });

  it("treats TraceBudgetError as uncatchable in both (try ...) and (guard ...)", async () => {
    await expect(
      execState("(try (let loop ((n 0)) (loop (+ n 1))) (catch (e) 42))", {
        tap: new EvalTrace(20),
      }),
    ).rejects.toThrow(TraceBudgetError);

    await expect(
      execState("(guard (e (#t 42)) (let loop ((n 0)) (loop (+ n 1))))", {
        tap: new EvalTrace(20),
      }),
    ).rejects.toThrow(TraceBudgetError);
  });
});

describe("Wave 2.1 — Collection lowering EvalTap, multi-body evalTry, closureCall & applyCallback", () => {
  it("supports multi-expression try bodies and preserves shadowed catch identifiers", async () => {
    const seenMarks: number[] = [];
    const markCap = EnvCapability.define("test/w2-marks", {
      symbols: (symbol, z) => ({
        "mark!": symbol.native`mark!: record step`(
          { input: [z.number], output: [z.number] },
          function (this: CallCtx, n) {
            seenMarks.push(toJS(n) as number);
            return n;
          },
        ),
      }),
    });

    const r1 = await execState("(try (define x 10) (+ x 5) (catch (e) -1))", { capabilities: [markCap] });
    expect(toJS(r1.values[0])).toBe(15);

    seenMarks.length = 0;
    const r2 = await execState('(try (mark! 1) (error "boom") (mark! 2) (catch (e) \'caught))', {
      capabilities: [markCap],
    });
    expect(String(r2.values[0])).toBe("caught");
    expect(seenMarks).toEqual([1]);

    const r3 = await execState("(let ((catch +)) (try (catch 2 3) (finally 'ignored)))");
    expect(toJS(r3.values[0])).toBe(5);
  });
});

describe("Wave 2.1 — Membrane nested callable detection, dynamic unwrapping & cache/query shape gates", () => {
  it("contractMayCarryCallable descends into list, vector, dict, union, and optional schemas", () => {
    expect(contractMayCarryCallable(z.tuple([z.list(z.procedure())]))).toBe(true);
    expect(contractMayCarryCallable(z.tuple([z.list(z.dynamic)]))).toBe(true);
    expect(contractMayCarryCallable(z.tuple([z.vector(z.procedure())]))).toBe(true);
    expect(contractMayCarryCallable(z.tuple([z.dict({ fn: z.procedure() })]))).toBe(true);
    expect(contractMayCarryCallable(z.tuple([z.union([z.string, z.procedure()])]))).toBe(true);
    expect(contractMayCarryCallable(z.tuple([z.dynamic.optional()]))).toBe(true);
  });

  it("unwraps nested AOpaqueHandles and blocks bare Scheme callables inside nested dynamic slots without breaking sibling z.procedure()", async () => {
    const cap = EnvCapability.define("test/w2-nested-dyn", {
      symbols: (symbol, z) => ({
        "mk-box": symbol.rosetta`mk-box`(
          { input: [z.string], output: [z.instance(HandleBox)] },
          function (this: CallCtx, s: string) {
            return new HandleBox(s);
          },
        ),
        "dyn-list": symbol.rosetta`dyn-list`(
          { input: [z.list(z.dynamic)], output: [z.vector(z.string)] },
          function (this: CallCtx, items: readonly unknown[]) {
            return items.map((x) => (x instanceof HandleBox ? `box:${x.label}` : String(x)));
          },
        ),
        "dyn-dict": symbol.rosetta`dyn-dict`(
          { input: [z.dict({ fn: z.procedure(), item: z.dynamic })], output: [z.string] },
          async function (this: CallCtx, d: { fn: (s: string) => unknown; item: unknown }) {
            const label = d.item instanceof HandleBox ? d.item.label : String(d.item);
            return String(await d.fn(label));
          },
        ),
        "dyn-opt": symbol.rosetta`dyn-opt`(
          { input: [z.dynamic.optional()], output: [z.string] },
          function (this: CallCtx, v: unknown) {
            return v instanceof HandleBox ? `opt:${v.label}` : String(v ?? "none");
          },
        ),
      }),
    });

    const r1 = await execState('(dyn-list (list (mk-box "x")))', { capabilities: [cap] });
    expect(toJS(r1.values[0])).toEqual(["box:x"]);

    await expect(execState("(dyn-list (list (lambda (x) x)))", { capabilities: [cap] })).rejects.toThrow(
      /declare this parameter z\.procedure/,
    );

    const r2 = await execState('(dyn-dict {:fn (lambda (s) (string-append "hi:" s)) :item (mk-box "y")})', {
      capabilities: [cap],
    });
    expect(toJS(r2.values[0])).toBe("hi:y");

    await expect(
      execState("(dyn-dict {:fn (lambda (s) s) :item (lambda (x) x)})", { capabilities: [cap] }),
    ).rejects.toThrow(/declare this parameter z\.procedure/);

    const r3 = await execState('(dyn-opt (mk-box "z"))', { capabilities: [cap] });
    expect(toJS(r3.values[0])).toBe("opt:z");

    await expect(execState("(dyn-opt (lambda (x) x))", { capabilities: [cap] })).rejects.toThrow(
      /declare this parameter z\.procedure/,
    );
  });

  it("rejects z.instance and z.procedure (top-level and nested in z.list) in assertCacheClassShape and assertResourcePathContractShape", () => {
    const instTop = z.tuple([z.instance(HandleBox)]);
    const instNested = z.tuple([z.list(z.instance(HandleBox))]);
    const procTop = z.tuple([z.procedure()]);
    const procNested = z.tuple([z.list(z.procedure())]);
    const okOut = z.tuple([z.string]);

    for (const s of [instTop, instNested, procTop, procNested]) {
      expect(() => assertCacheClassShape("v", "view", s, okOut)).toThrow(CacheClassShapeError);
      expect(() => assertResourcePathContractShape("v", () => [], s, okOut)).toThrow(ResourcePathShapeError);
    }
  });
});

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

describe("Wave 2.1 — lineage.ts, lineage-auto-bindings.ts & wireframe/loops.ts count demand", () => {
  const C: Classifier = {
    metaOf: (op) =>
      ["src-a", "src-b", "src-c", "fetch-item", "fetch-list", "src-p", "src-t"].includes(op)
        ? SOURCE_META
        : ["map", "filter", "vector-map"].includes(op)
          ? FAN_META
          : undefined,
  };

  async function cone(code: string, bindings: Record<string, readonly number[]>): Promise<number[]> {
    const [ast] = await parse(code);
    return fullCone(classify(ast, C), bindings);
  }

  it("models let-bound closures, computed heads, multi-source fans, begin internal defines, shadowing, cond =>, case, quasiquote, try, guard, while", async () => {
    for (const form of ["case", "quasiquote", "try", "guard", "while"]) {
      expect(CLASSIFIED_SPECIAL_FORMS.has(form)).toBe(true);
    }

    const b = { "src-a": [1], "src-b": [2], "src-c": [3] };
    expect(await cone("(let ((f (lambda (x) (src-a x)))) (f 1))", b)).toEqual([1]);
    expect(await cone("((make-fn (src-a)) (src-b))", b)).toEqual([1, 2]);
    expect(await cone("((lambda (x) (+ x (src-a))) (src-b))", b)).toEqual([1, 2]);
    expect(await cone("((lambda (x) (src-a x)) (src-b))", b)).toEqual([1]);
    expect(await cone("(map f (src-a) (src-b))", b)).toEqual([1, 2]);
    expect(await cone("(begin (define x (src-a)) x)", b)).toEqual([1]);

    // Loop / letrec shadowing prevents outer source leakage
    expect(await cone("(let ((x (src-a))) (let loop ((x 0)) x))", b)).toEqual([]);
    expect(await cone("(let ((x (src-a))) (do ((x 0 (+ x 1))) ((= x 1) x)))", b)).toEqual([]);
    expect(await cone("(let ((f (src-a))) (letrec ((f (lambda (n) (if (= n 0) 0 (f (- n 1)))))) (f 1)))", b)).toEqual(
      [],
    );

    expect(await cone("(cond ((src-a) => (lambda (v) (src-b v))))", b)).toEqual([1, 2]);
    expect(await cone("(case (src-a) ((src-b) 1) ((2) => (lambda (v) (src-c v))) (else 0))", b)).toEqual([1, 3]);
    expect(await cone("`(a #(,(src-a)) {:k ,(src-b)} . ,(src-c))", b)).toEqual([1, 2, 3]);
    expect(await cone("`(src-a (src-b))", b)).toEqual([]);
    expect(await cone("(try (src-a) (catch (e) e) (finally (src-b)))", b)).toEqual([1, 2]);
    expect(await cone("(guard (e (#t e)) (src-a))", b)).toEqual([1]);

    const [whileAst] = await parse("(while (src-a) (src-b))");
    const whileNode: LineageNode = classify(whileAst, C);
    expect(whileNode.kind).toBe("binder");
    if (whileNode.kind === "binder") expect(whileNode.cycles).toBe(true);
    expect(fullCone(whileNode, b)).toEqual([1, 2]);
  });

  it("slotsOf includes fan introducing operator when fan.introduces is true", async () => {
    const [ast] = await parse("(map fetch-item xs)");
    const slots = slotsOf(classify(ast, C));
    expect(slots.has("fetch-item")).toBe(true);
    expect(slots.has("xs")).toBe(true);
  });

  it("reachableNodesForDemand under 'count' propagates across mux and non-length-preserving fan captures", async () => {
    const baseNames = new Set(["length", "car", ">"]);
    const isBaseName = (n: string): boolean => baseNames.has(n);
    const Cwf: Classifier = {
      metaOf: (op) =>
        ["src-p", "fetch-list", "src-b", "src-c", "src-t"].includes(op)
          ? SOURCE_META
          : op === "emit!"
            ? SINK_META
            : op === "map" || op === "filter"
              ? FAN_META
              : undefined,
    };

    const wf1 = buildWireframe(
      await parse("(emit! (length (if (src-p) (map f (fetch-list)) (src-b))) (car (filter g (src-c))))"),
      { classifier: Cwf, isBaseName },
    );
    const sink1 = wf1.main.nodes.findIndex((n) => n.kind === "sink");
    const count1 = reachableNodesForDemand(wf1.main, sink1, "count");
    const ops1 = [...count1]
      .map((i) => wf1.main.nodes[i])
      .filter((n) => n && "op" in n)
      .map((n) => (n as { op: string }).op);
    expect(ops1).toEqual(expect.arrayContaining(["emit!", "if", "src-p", "map", "fetch-list", "src-b"]));
    expect(ops1).not.toContain("filter");
    expect(ops1).not.toContain("src-c");

    const wf2 = buildWireframe(
      await parse("(let ((threshold (src-t))) (emit! (length (filter (lambda (x) (> x threshold)) (fetch-list)))))"),
      {
        classifier: Cwf,
        isBaseName,
      },
    );
    const sink2 = wf2.main.nodes.findIndex((n) => n.kind === "sink");
    const count2 = reachableNodesForDemand(wf2.main, sink2, "count");
    const ops2 = [...count2]
      .map((i) => wf2.main.nodes[i])
      .filter((n) => n && "op" in n)
      .map((n) => (n as { op: string }).op);
    expect(ops2).toEqual(expect.arrayContaining(["emit!", "filter", "fetch-list", "src-t"]));
  });
});

function to_list_elements(list: SchemeValue): SchemeValue[] {
  const out: SchemeValue[] = [];
  let cur: SchemeValue = list;
  while (cur instanceof APair) {
    out.push(cur.car);
    cur = cur.cdr;
  }
  return out;
}

function deepIds(v: unknown): number[] {
  return [...deepProvenance(v)].toSorted((a, b) => a - b);
}
