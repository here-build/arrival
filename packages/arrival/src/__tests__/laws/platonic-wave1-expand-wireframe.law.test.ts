/**
 * LAW (PLATONIC_UNIFICATION.md Wave 1) — Pre-execution hygienic macro expansion,
 * structural SITE_IDs, dead let-frame pruning, wire AST caching, `field` projection nodes,
 * and pure-loop lens collapsing:
 *   1. Pre-execution expansion: macros expand once before execution (not per loop iteration).
 *   2. Macro-exposed ports: `WireframeProgram` sees ports inside `define-syntax`/`let-syntax`
 *      /`letrec-syntax` via shared `ExpandedProgram`, with full replay parity.
 *   3. Hygiene, `guard` preservation, and deterministic `[SITE_ID]` (bare & module-prefixed).
 *   4. `unevalWire` dead `let`/`let*`/`letrec` pruning (while keeping pinned `guard` frames).
 *   5. Span-independent wire evaluation via `hermeticApply`.
 *   6. `field` projection nodes (`WirePathStep`), cone pruning, dropped sink preservation,
 *      `replayGraphEgress` + `walkGraphReplay` parity, and I5 `map` collapse.
 *   7. Pure `named-let` / `do` / `while` collapsing into wire lenses (with replay parity),
 *      while port-bearing loops keep `binder` nodes.
 */
import { beforeAll, describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { BASE_ROSTER } from "../../env/base-roster.js";
import { inferenceEnv } from "../../env/inference-env.js";
import { parseProgram } from "../../eval/exec-phases.js";
import { expandProgram, isExpandedProgram } from "../../eval/expand-program.js";
import { ensureInferenceEnvPopulated, exec, execState } from "../../eval/generator-exec.js";
import { Resolver } from "../../eval/Resolver.js";
import { baseNamePredicate } from "../../provenance/base-names.js";
import { hermeticApply } from "../../provenance/gamma.js";
import type { SymbolProvenanceMeta } from "../../common/symbols/_bake.js";
import type { Classifier } from "../../provenance/lineage.js";
import { collapseProvenance } from "../../provenance/provenance-collapse.js";
import { ReplayScopeError } from "../../errors.js";
import { replayGraphEgress, replayProgramWithPlayback } from "../../provenance/replay.js";
import { walkGraphReplay } from "../../provenance/replay-walk.js";
import { siteIdOf } from "../../provenance/scope-id.js";
import { buildWireframe, type WireframeBuildOptions } from "../../provenance/wireframe/builder.js";
import type { EmittedWire, WireframeProgram } from "../../provenance/wireframe/types.js";
import { unboundSlots } from "../../provenance/__tests__/_helpers/validate-wireframe.js";
import { CONSTANT_CTX } from "../../run/RunContext.js";
import { AExact } from "../../values/primitives/AExact.js";
import { APair } from "../../values/primitives/APair.js";
import type { SchemeValue } from "../../values/types.js";
import { freezeMints, playbackOf, recordRun, replayedCone } from "../provenance/q16-harness.js";
import { prospectiveSourceCone, runEagerCone, SourceRegistry } from "../provenance/w1-harness.js";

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
  "fetch-item": SOURCE_META,
  "src-a": SOURCE_META,
  "src-b": SOURCE_META,
  "emit!": SINK_META,
  map: FAN_META,
  filter: FAN_META,
};

const CLASSIFIER: Classifier = { metaOf: (op) => METAS[op] };

function wfOpts(extraBase: readonly string[] = []): WireframeBuildOptions {
  const baseCheck = baseNamePredicate(inferenceEnv);
  const extra = new Set(extraBase);
  return {
    classifier: CLASSIFIER,
    isBaseName: (name) => baseCheck(name) || extra.has(name),
  };
}

beforeAll(async () => {
  await ensureInferenceEnvPopulated();
});

async function buildExpandedWf(
  code: string,
  extraBase: readonly string[] = [],
): Promise<{ expandedForms: readonly SchemeValue[]; program: WireframeProgram }> {
  const parsed = await parseProgram(code);
  const expanded = await expandProgram(parsed, new Resolver(inferenceEnv), CONSTANT_CTX);
  const program = buildWireframe(expanded.forms, wfOpts(extraBase));
  return { expandedForms: expanded.forms, program };
}

describe("Wave 1.1 — single pre-execution macro expansion", () => {
  it("JS Macro expands once per call site even inside multi-iteration named-let and do loops", async () => {
    let expandCount = 0;
    const cap = EnvCapability.define("test/wave1-once-macro", {
      symbols: (symbol) => ({
        "once-macro": symbol.macro`once-macro: counts invocations during expansion`((code) => {
          expandCount += 1;
          return (code as APair<SchemeValue, SchemeValue>).car;
        }),
      }),
    });

    const namedLetResult = await exec(
      `(let loop ((i 0) (acc 0)) (if (= i 5) acc (loop (+ i 1) (once-macro (+ acc i)))))`,
      {
        capabilities: [cap, ...BASE_ROSTER],
      },
    );
    expect(Number(namedLetResult.at(-1))).toBe(10);
    expect(expandCount).toBe(1);

    expandCount = 0;
    const doResult = await exec(`(do ((i 0 (+ i 1)) (acc 0 (once-macro (+ acc i)))) ((= i 4) acc))`, {
      capabilities: [cap, ...BASE_ROSTER],
    });
    expect(Number(doResult.at(-1))).toBe(6);
    expect(expandCount).toBe(1);
  });

  it("syntax-rules quoted pair inside a loop produces eq?-identical pre-expanded pairs", async () => {
    const code = `
      (define-syntax emit-marker (syntax-rules () ((_) '(wave1-marker))))
      (let loop ((i 0) (prev #f))
        (let ((cur (emit-marker)))
          (if (= i 0)
            (loop 1 cur)
            (if (< i 4)
              (and (eq? prev cur) (loop (+ i 1) cur))
              (eq? prev cur)))))
    `;
    const parsed = await parseProgram(code);
    const expanded = await expandProgram(parsed, new Resolver(inferenceEnv), CONSTANT_CTX);
    expect(isExpandedProgram(expanded)).toBe(true);
    const res = await exec(code, { program: expanded });
    expect(res.at(-1)).toBe(true);
  });
});

describe("Wave 1.2 — macro-exposed ports in WireframeProgram & replay agreement", () => {
  it("exposes ports generated by define-syntax and let-syntax and agrees across live and replay", async () => {
    const code = `
      (define-syntax read-offset
        (syntax-rules ()
          ((_ k) (+ (fetch-item k) 10))))
      (let-syntax ((add-b (syntax-rules () ((_ v) (+ v (src-a 2))))))
        (add-b (read-offset 1)))
    `;
    const { program } = await buildExpandedWf(code);
    const sources = program.main.nodes
      .filter((n) => n.kind === "source")
      .map((n) => n.op)
      .sort();
    expect(sources).toEqual(["fetch-item", "src-a"]);
    expect(unboundSlots(program)).toEqual([]);

    const run = await recordRun(inferenceEnv, code, { "fetch-item": "num", "src-a": "num" });
    const replayWhole = await replayProgramWithPlayback({
      source: code,
      playback: playbackOf(run),
      wireframe: wfOpts(),
    });
    const replayGraph = await replayGraphEgress({ program, frozen: freezeMints(run.mints) });
    expect(replayWhole.value).toBe(run.egress);
    expect(replayGraph.value).toBe(run.egress);
  });

  it("exposes ports generated by letrec-syntax mutually recursive syntax bindings", async () => {
    const code = `
      (letrec-syntax
        ((outer (syntax-rules () ((_ x) (inner (+ x 1)))))
         (inner (syntax-rules () ((_ y) (+ y (src-b 5))))))
        (outer 3))
    `;
    const { program } = await buildExpandedWf(code);
    expect(program.main.nodes.some((n) => n.kind === "source" && n.op === "src-b")).toBe(true);
    expect(unboundSlots(program)).toEqual([]);

    const run = await recordRun(inferenceEnv, code, { "src-b": "num" });
    const replayed = await replayGraphEgress({ program, frozen: freezeMints(run.mints) });
    expect(replayed.value).toBe(run.egress);
  });
});

describe("Wave 1.3 — hygiene, guard preservation & deterministic SITE_ID", () => {
  it("preserves hygiene across local shadows and nested macro-generating macros", async () => {
    const code = `
      (define x 100)
      (define-syntax make-adder
        (syntax-rules ()
          ((_ mac-name offset)
           (define-syntax mac-name
             (syntax-rules ()
               ((_ v)
                (let ((tmp (+ v offset x)))
                  tmp)))))))
      (make-adder add-ref 7)
      (let ((x 999) (tmp 555))
        (list (add-ref 3) x tmp))
    `;
    const results = await exec(code);
    expect(results.at(-1)).toEqual([110, 999, 555]);
  });

  it("preserves guard nodes inside macro expansions for buildWireframe and execution", async () => {
    const code = `
      (define-syntax with-fallback
        (syntax-rules ()
          ((_ fallback expr)
           (guard (e (#t fallback)) expr))))
      (with-fallback (src-b 9) (src-a 1))
    `;
    const { program } = await buildExpandedWf(code);
    expect(program.main.nodes.some((n) => n.kind === "guard")).toBe(true);
    expect(program.main.nodes.some((n) => n.kind === "source" && n.op === "src-a")).toBe(true);
    expect(program.main.nodes.some((n) => n.kind === "source" && n.op === "src-b")).toBe(true);
    expect(unboundSlots(program)).toEqual([]);

    const state = await execState(`
      (define-syntax safe-div
        (syntax-rules ()
          ((_ a b fallback)
           (guard (e (#t fallback)) (/ a b)))))
      (safe-div 10 0 42)
    `);
    expect(Number(state.values.at(-1))).toBe(42);
  });

  it("stamps deterministic SITE_IDs across independent expandProgram calls and respects sitePrefix", async () => {
    const code = `(define x '(a (b c))) x`;
    const exp1 = await expandProgram(await parseProgram(code), new Resolver(inferenceEnv), CONSTANT_CTX);
    const exp2 = await expandProgram(await parseProgram(code), new Resolver(inferenceEnv), CONSTANT_CTX);
    const modExp = await expandProgram(await parseProgram(code), new Resolver(inferenceEnv), CONSTANT_CTX, {
      sitePrefix: "mod:foo.scm",
    });

    const id1 = siteIdOf(exp1.forms[0]);
    const id2 = siteIdOf(exp2.forms[0]);
    const modId = siteIdOf(modExp.forms[0]);
    expect(id1).toBe("f0");
    expect(id2).toBe(id1);
    expect(modId).toBe("mod:foo.scm:f0");

    const st = await execState(code, { program: modExp });
    const quotedPairId = siteIdOf(st.values.at(-1));
    expect(quotedPairId).toBeDefined();
    expect(quotedPairId?.startsWith("mod:foo.scm:f0")).toBe(true);
  });
});

describe("Wave 1.4 — dead let/let*/letrec frame pruning in unevalWire", () => {
  it("prunes unused let*, let, and letrec bindings from wire paramRefs and emitted source", async () => {
    for (const code of [
      `(let* ((a (src-a 1)) (b (src-b 2))) (+ a 1))`,
      `(let ((a (src-a 1)) (b (src-b 2))) (+ a 1))`,
      `(letrec ((a (src-a 1)) (b (src-b 2))) (+ a 1))`,
    ]) {
      const { program } = await buildExpandedWf(code);
      const egressWire = program.main.wires.find((w) => w.consumer.node === program.main.egress);
      expect(egressWire, code).toBeDefined();
      expect(egressWire!.params, code).toHaveLength(1);
      expect(egressWire!.paramRefs, code).toHaveLength(1);
      const liveNode = program.main.nodes[(egressWire!.paramRefs[0] as { kind: "node"; node: number }).node];
      expect(liveNode.kind, code).toBe("source");
      expect((liveNode as { op: string }).op, code).toBe("src-a");
      expect(egressWire!.source, code).toContain("(a in0)");
      expect(egressWire!.source, code).not.toContain("(b ");
    }
  });

  it("retains pinned guard condition frames even when clauses reference a source", async () => {
    const { program } = await buildExpandedWf(`(guard (e (#t (src-b 9))) (src-a 1))`);
    const arm0 = program.main.wires.find((w) => w.consumer.slot === "arm0");
    expect(arm0).toBeDefined();
    expect(arm0!.paramRefs.some((r) => r.kind === "node" && r.slot === "condition")).toBe(true);
  });
});

describe("Wave 1.5 — span-independent wire lens application via hermeticApply", () => {
  const sampleWire = (expr = "(lambda (a b) (+ a b))", params: readonly string[] = ["a", "b"]): EmittedWire => ({
    source: expr,
    params,
    paramRefs: params.map((name) => ({ kind: "slot", name })),
    span: "wave1-cache",
  });

  it("evaluates structurally identical lenses identically across distinct spans without cross-call contamination", async () => {
    const wire = sampleWire();
    const val1 = await hermeticApply({
      wire,
      ingress: { a: new AExact(3), b: new AExact(4) },
      basePacks: [],
      prelude: "",
    });
    const val2 = await hermeticApply({
      wire: { ...wire, span: "different-span-same-lens" },
      ingress: { a: new AExact(10), b: new AExact(20) },
      basePacks: [],
      prelude: "",
    });
    const val3 = await hermeticApply({
      wire: sampleWire("(lambda (a b) (* a b))", ["a", "b"]),
      ingress: { a: new AExact(3), b: new AExact(4) },
      basePacks: [],
      prelude: "",
    });
    expect(Number(val1)).toBe(7);
    expect(Number(val2)).toBe(30);
    expect(Number(val3)).toBe(12);
  });
});

describe("Wave 1.6 — field projection nodes (WirePathStep), cone pruning, replay & I5", () => {
  const fieldProjectionCases: readonly {
    code: string;
    sources: Record<string, "num">;
    expectedCone: string[];
    expectedStepKind: string;
  }[] = [
    {
      code: `(car (cons (fetch-item 0) (src-a 1)))`,
      sources: { "fetch-item": "num", "src-a": "num" },
      expectedCone: ["fetch-item"],
      expectedStepKind: "car",
    },
    {
      code: `(cdr (cons (src-a 1) (fetch-item 2)))`,
      sources: { "fetch-item": "num", "src-a": "num" },
      expectedCone: ["fetch-item"],
      expectedStepKind: "cdr",
    },
    {
      code: `(cadr (list (src-a 1) (fetch-item 2) (src-b 3)))`,
      sources: { "fetch-item": "num", "src-a": "num", "src-b": "num" },
      expectedCone: ["fetch-item"],
      expectedStepKind: "car",
    },
    {
      code: `(list-ref (list (src-a 1) (fetch-item 2) (src-b 3)) 1)`,
      sources: { "fetch-item": "num", "src-a": "num", "src-b": "num" },
      expectedCone: ["fetch-item"],
      expectedStepKind: "index",
    },
    {
      code: `(vector-ref (vector (src-a 1) (fetch-item 2)) 1)`,
      sources: { "fetch-item": "num", "src-a": "num" },
      expectedCone: ["fetch-item"],
      expectedStepKind: "index",
    },
    {
      code: `(vector-ref [(src-a 1) (fetch-item 2)] 1)`,
      sources: { "fetch-item": "num", "src-a": "num" },
      expectedCone: ["fetch-item"],
      expectedStepKind: "index",
    },
    {
      code: `(:keep (dict :drop (src-a 1) :keep (fetch-item 2)))`,
      sources: { "fetch-item": "num", "src-a": "num" },
      expectedCone: ["fetch-item"],
      expectedStepKind: "key",
    },
    {
      code: `(dict-ref {:drop (src-a 1) :keep (fetch-item 2)} 'keep)`,
      sources: { "fetch-item": "num", "src-a": "num" },
      expectedCone: ["fetch-item"],
      expectedStepKind: "key",
    },
    {
      code: `(@ {:drop (src-a 1) :keep (fetch-item 2)} :keep)`,
      sources: { "fetch-item": "num", "src-a": "num" },
      expectedCone: ["fetch-item"],
      expectedStepKind: "key",
    },
    {
      code: `(let* ((p (cons (fetch-item 1) (src-a 2)))) (car p))`,
      sources: { "fetch-item": "num", "src-a": "num" },
      expectedCone: ["fetch-item"],
      expectedStepKind: "car",
    },
  ];

  it.each(fieldProjectionCases)("emits $expectedStepKind field node and prunes sibling sources: $code", async (c) => {
    const { program } = await buildExpandedWf(c.code);
    const fieldNode = program.main.nodes.find((n) => n.kind === "field");
    expect(fieldNode).toBeDefined();
    expect(fieldNode!.step.kind).toBe(c.expectedStepKind);
    expect(unboundSlots(program)).toEqual([]);

    const registry = new SourceRegistry();
    const eager = await runEagerCone(inferenceEnv, c.code, c.sources, registry);
    const cone = prospectiveSourceCone(program);
    expect([...cone].sort()).toEqual([...eager].sort());
    expect([...cone].sort()).toEqual(c.expectedCone);

    const run = await recordRun(inferenceEnv, c.code, c.sources);
    const replayed = await replayGraphEgress({ program, frozen: freezeMints(run.mints) });
    expect(replayed.value).toEqual(run.egress);
    expect([...replayedCone(replayed.boxed)].sort()).toEqual([...run.eagerCone].sort());

    const gen = walkGraphReplay({ program, frozen: freezeMints(run.mints) });
    let stepRes = await gen.next();
    while (!stepRes.done) stepRes = await gen.next();
    expect(stepRes.value.value).toEqual(run.egress);
    expect([...collapseProvenance(stepRes.value.boxed)].sort()).toEqual([...run.eagerCone].sort());
  });

  it("preserves discarded inline sinks while pruning discarded sibling sources", async () => {
    const code = `(car (cons (fetch-item 0) (begin (emit! 1) (src-a 2))))`;
    const { program } = await buildExpandedWf(code);
    expect(program.main.nodes.some((n) => n.kind === "sink" && n.op === "emit!")).toBe(true);
    expect(program.main.nodes.some((n) => n.kind === "field")).toBe(true);
    expect([...prospectiveSourceCone(program)]).toEqual(["fetch-item"]);
  });

  it("omits field nodes on pure constant projections and preserves I5 exterior collapse on map", async () => {
    const pureCons = await buildExpandedWf(`(car (cons 1 2))`);
    expect(pureCons.program.main.nodes.some((n) => n.kind === "field")).toBe(false);

    const pureDict = await buildExpandedWf(`(:a {:a 1 :b 2})`);
    expect(pureDict.program.main.nodes.some((n) => n.kind === "field")).toBe(false);

    const mapProj = await buildExpandedWf(`(car (map (lambda (s) (fetch-item s)) (list 1 2)))`);
    expect(mapProj.program.main.nodes.map((n) => n.kind)).toEqual(["fan", "port"]);
  });
});

describe("Wave 1.7 — pure-loop collapsing into wire lenses (named-let, do, while)", () => {
  it("collapses pure named-let, do, and while (including port initializers) into replayable wire lenses", async () => {
    const pureLoops = [
      `(+ (let loop ((i 0) (acc (src-a 1))) (if (< i 4) (loop (+ i 1) (+ acc 2)) acc)) 10)`,
      `(+ (do ((i 0 (+ i 1)) (acc (fetch-item 1) (+ acc i))) ((= i 4) acc)) 5)`,
      `(let ((i 0)) (while (< 3 i) i))`,
    ];

    for (const code of pureLoops) {
      const { program } = await buildExpandedWf(code);
      expect(
        program.main.nodes.some((n) => n.kind === "binder"),
        code,
      ).toBe(false);
      expect(unboundSlots(program)).toEqual([]);
    }

    for (const [code, sources] of [
      [`(+ (let loop ((i 0) (acc (src-a 1))) (if (< i 4) (loop (+ i 1) (+ acc 2)) acc)) 10)`, { "src-a": "num" }],
      [`(+ (do ((i 0 (+ i 1)) (acc (fetch-item 1) (+ acc i))) ((= i 4) acc)) 5)`, { "fetch-item": "num" }],
    ] as const) {
      const { program } = await buildExpandedWf(code);
      const run = await recordRun(inferenceEnv, code, sources);
      const graphReplay = await replayGraphEgress({ program, frozen: freezeMints(run.mints) });
      const playbackReplay = await replayProgramWithPlayback({
        source: code,
        playback: playbackOf(run),
        wireframe: wfOpts(),
      });
      expect(graphReplay.value).toBe(run.egress);
      expect(playbackReplay.value).toBe(run.egress);
    }
  });

  it("retains binder nodes whenever named-let, do, or while interior crosses a port", async () => {
    const portLoops = [
      `(let loop ((i 0) (acc 0)) (if (< i 3) (loop (+ i 1) (fetch-item acc)) acc))`,
      `(do ((i 0 (+ i 1)) (acc 0 (src-a acc))) ((= i 3) acc))`,
      `(let ((i 0)) (while (< i 2) (emit! i)))`,
    ];

    for (const code of portLoops) {
      const { program } = await buildExpandedWf(code);
      expect(
        program.main.nodes.some((n) => n.kind === "binder"),
        code,
      ).toBe(true);
      expect(unboundSlots(program)).toEqual([]);
    }

    const { program: loopProg } = await buildExpandedWf(portLoops[0]);
    const run = await recordRun(inferenceEnv, portLoops[0], { "fetch-item": "num" });
    await expect(replayGraphEgress({ program: loopProg, frozen: freezeMints(run.mints) })).rejects.toThrow(
      ReplayScopeError,
    );
  });
});
