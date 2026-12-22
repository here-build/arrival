import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import type { SymbolProvenanceMeta } from "../../common/symbols/_bake.js";
import { ContractPurityError } from "../../errors.js";
import { exec, parse } from "../../eval/generator-exec.js";
import type { CallCtx } from "../../run/CallCtx.js";
import { classify, countCone, fullCone, validateCallbackEffects, type Classifier } from "../lineage.js";
import { resumeExec } from "../replay.js";
import { foldRegionStream } from "../store/fold.js";
import { SigmaStore } from "../store/sigma.js";
import { buildWireframe } from "../wireframe/builder.js";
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

const PURE_SLOT_HOF_META: SymbolProvenanceMeta = {
  effectful: false,
  outputOrigin: "all-pipe",
  sink: false,
  callables: [{ kind: "positional", position: 1, parallelizing: false, outOfTime: false, effectful: false }],
  parallelizing: false,
  outOfTime: false,
};

const METAS: Record<string, SymbolProvenanceMeta> = {
  "score-item": SOURCE_META,
  "log!": SINK_META,
  map: FAN_META,
  filter: FAN_META,
  "pure-apply": PURE_SLOT_HOF_META,
};

const C: Classifier = { metaOf: (op) => METAS[op] };

describe("Fix 2 — Compound callback purity gate", () => {
  const bypassCases: readonly { readonly name: string; readonly code: string }[] = [
    { name: "if (then branch)", code: `(pure-apply xs (if #t (lambda (x) (log! x) x) (lambda (x) x)))` },
    { name: "if (else branch)", code: `(pure-apply xs (if #f (lambda (x) x) (lambda (x) (log! x) x)))` },
    { name: "let returning effectful lambda var", code: `(pure-apply xs (let ((f (lambda (x) (log! x) x))) f))` },
    {
      name: "let* chaining to effectful lambda var",
      code: `(pure-apply xs (let* ((f (lambda (x) (log! x) x)) (g f)) g))`,
    },
    {
      name: "letrec binding returned as tail",
      code: `(pure-apply xs (letrec ((f (lambda (x) (log! x) x))) f))`,
    },
    { name: "begin returning lambda", code: `(pure-apply xs (begin 1 (lambda (x) (log! x) x)))` },
    {
      name: "begin with nested define returned as tail",
      code: `(pure-apply xs (begin (define (helper x) (log! x) x) helper))`,
    },
    {
      name: "let with nested define returned as tail",
      code: `(pure-apply xs (let () (define (helper x) (log! x) x) helper))`,
    },
    {
      name: "cond clause returning effectful lambda",
      code: `(pure-apply xs (cond (#f (lambda (x) x)) (else (lambda (x) (log! x) x))))`,
    },
    {
      name: "case clause returning effectful lambda",
      code: `(pure-apply xs (case k ((1) (lambda (x) x)) (else (lambda (x) (log! x) x))))`,
    },
    {
      name: "when returning effectful lambda",
      code: `(pure-apply xs (when #t (lambda (x) (log! x) x)))`,
    },
    {
      name: "unless returning effectful lambda",
      code: `(pure-apply xs (unless #f (lambda (x) (log! x) x)))`,
    },
    {
      name: "and tail returning effectful lambda",
      code: `(pure-apply xs (and ok? (lambda (x) (log! x) x)))`,
    },
    {
      name: "or first arm returning effectful lambda",
      code: `(pure-apply xs (or (lambda (x) (log! x) x) (lambda (x) x)))`,
    },
    {
      name: "IIFE returning nested define",
      code: `(pure-apply xs ((lambda () (define (h x) (log! x) x) h)))`,
    },
    {
      name: "IIFE forwarding effectful arg",
      code: `(pure-apply xs ((lambda (g) g) (lambda (x) (log! x) x)))`,
    },
    {
      name: "top-level define bound to if returning effectful lambda",
      code: `(define f (if flag (lambda (x) (log! x) x) (lambda (x) x))) (pure-apply xs f)`,
    },
  ];

  it.each(bypassCases)("validateCallbackEffects rejects $name with ContractPurityError", async ({ code }) => {
    const forms = await parse(code);
    expect(() => validateCallbackEffects(forms, C)).toThrow(ContractPurityError);
  });

  it("validateCallbackEffects accepts pure compound callbacks without false positives", async () => {
    const purePrograms = [
      `(pure-apply xs (if flag (lambda (x) (+ x 1)) (lambda (x) (* x 2))))`,
      `(pure-apply xs (let ((f (lambda (x) (+ x 1)))) f))`,
      `(pure-apply xs (begin (define (helper x) (+ x 1)) helper))`,
      `(pure-apply xs (cond (flag (lambda (x) (+ x 1))) (else (lambda (x) x))))`,
      `(pure-apply xs (and ok? (lambda (x) (+ x 1))))`,
      `(pure-apply xs (or ok? (lambda (x) (+ x 1))))`,
      `(pure-apply xs ((lambda (g) g) (lambda (x) (+ x 1))))`,
    ];
    for (const code of purePrograms) {
      const forms = await parse(code);
      expect(() => validateCallbackEffects(forms, C)).not.toThrow();
    }
  });

  it("exec(..., { staticValidation: 'on' }) rejects direct and wrapped effectful callbacks before execution", async () => {
    let sideEffects = 0;
    const cap = EnvCapability.define("test/dx-r1-purity-gate", {
      symbols: (sym, sz) => ({
        "probe!": sym.native`probe!: side-effect counter`({ input: [], output: [] }, () => {
          sideEffects += 1;
        }),
        "log!": sym.native`log!: effectful sink`({ input: [sz.schemeValue], output: [] }, () => {
          sideEffects += 1;
        }),
        "pure-apply": sym.rosetta`pure-apply: requires pure callback`(
          {
            input: [sz.number, sz.procedure(sz.number, sz.number, { effectful: false })],
            output: [sz.pipe(sz.number)],
            effectful: false,
          },
          function (this: CallCtx, x: number, fn: (...args: unknown[]) => unknown) {
            return fn(x) as Promise<number>;
          },
        ),
      }),
    });

    await expect(
      exec(`(probe!) (pure-apply 5 (lambda (x) (log! x) x))`, { capabilities: [cap], staticValidation: "on" }),
    ).rejects.toThrow(ContractPurityError);

    await expect(
      exec(`(probe!) (pure-apply 5 (if #t (lambda (x) (log! x) x) (lambda (x) x)))`, {
        capabilities: [cap],
        staticValidation: "on",
      }),
    ).rejects.toThrow(ContractPurityError);

    await expect(
      exec(`(probe!) (pure-apply 5 (let ((f (lambda (x) (log! x) x))) f))`, {
        capabilities: [cap],
        staticValidation: "on",
      }),
    ).rejects.toThrow(ContractPurityError);

    await expect(
      exec(`(probe!) (pure-apply 5 (begin (define (h x) (log! x) x) h))`, {
        capabilities: [cap],
        staticValidation: "on",
      }),
    ).rejects.toThrow(ContractPurityError);

    expect(sideEffects).toBe(0);

    const [ok] = await exec(`(pure-apply 5 (if #t (lambda (x) (+ x 1)) (lambda (x) x)))`, {
      capabilities: [cap],
      staticValidation: "on",
    });
    expect(ok).toBe(6);
  });
});

describe("Fix 2 — Fan fullCone & countCone template traversal", () => {
  it("fullCone descends map template while countCone prunes length-preserving map template", async () => {
    const [ast] = await parse(`(map (lambda (x) (score-item x)) xs)`);
    const node = classify(ast, C);
    const bindings = { xs: [10], "score-item": [20] };
    expect(fullCone(node, bindings)).toEqual([10, 20]);
    expect(countCone(node, bindings)).toEqual([10]);
  });

  it("both fullCone and countCone descend non-length-preserving filter template", async () => {
    const [ast] = await parse(`(filter (lambda (x) (score-item x)) xs)`);
    const node = classify(ast, C);
    const bindings = { xs: [10], "score-item": [20] };
    expect(fullCone(node, bindings)).toEqual([10, 20]);
    expect(countCone(node, bindings)).toEqual([10, 20]);
  });
});

describe("Fix 2 — buildWireframe input guards", () => {
  it("throws explicit TypeError for Promise forms, raw string forms, and missing isBaseName", async () => {
    const validOpts = { classifier: C, isBaseName: (n: string) => n === "+" };

    await expect(async () =>
      buildWireframe(parse("(+ 1 2)") as unknown as Parameters<typeof buildWireframe>[0], validOpts),
    ).rejects.toThrow(TypeError);
    await expect(async () =>
      buildWireframe(parse("(+ 1 2)") as unknown as Parameters<typeof buildWireframe>[0], validOpts),
    ).rejects.toThrow(/await parse/);

    expect(() => buildWireframe("(+ 1 2)" as unknown as Parameters<typeof buildWireframe>[0], validOpts)).toThrow(
      TypeError,
    );
    expect(() => buildWireframe("(+ 1 2)" as unknown as Parameters<typeof buildWireframe>[0], validOpts)).toThrow(
      /expected parsed forms array/,
    );

    const parsed = await parse("(+ 1 2)");
    const missingBaseOpts = { classifier: C } as unknown as Parameters<typeof buildWireframe>[1];
    expect(() => buildWireframe(parsed, missingBaseOpts)).toThrow(TypeError);
    expect(() => buildWireframe(parsed, missingBaseOpts)).toThrow(/isBaseName/);
  });
});

describe("Fix 2 — (map named-fn xs) closure tracking under resumeExec", () => {
  it("emits per-iteration closure tracks and replays out-of-order completion deterministically", async () => {
    const calls: string[] = [];
    const cap = EnvCapability.define("test/dx-r1-fan-named-fn", {
      symbols: (sym, sz) => ({
        "fetch-step": sym.rosetta`fetch-step: async step source`(
          { input: [sz.string], output: [sz.string] },
          async function (this: CallCtx, id: string) {
            calls.push(id);
            // Force second item ("b") to settle before first item ("a")
            await new Promise((resolve) => setTimeout(resolve, id === "a" ? 25 : 1));
            return `done:${id}`;
          },
        ),
      }),
    });

    const source = `
      (define (worker id) (fetch-step id))
      (map worker '("a" "b"))
    `;
    const sigma = new SigmaStore();
    const regionId = "dx-r1-map-named-fn";

    const live = await resumeExec({ source, sigma, regionId, capabilities: [cap] });
    expect(live.value).toEqual(["done:a", "done:b"]);
    expect(calls).toEqual(["a", "b"]);

    const stream = await sigma.provenance.readStream(regionId);
    const fold = foldRegionStream(stream);
    expect(fold.started).toBe(2);
    expect(fold.completed).toBe(2);
    expect(fold.pending).toBe(0);

    const mints = await sigma.readMintsByCoordinate(regionId);
    expect(mints).toHaveLength(2);
    const paths = mints.map((m) => m.record.id.ordinalPath.slice(0, 3));
    expect(paths).toEqual([
      [0, 0, 0],
      [0, 0, 1],
    ]);

    const replayed = await resumeExec({ source, sigma, regionId, capabilities: [cap] });
    expect(replayed.switchedToLive).toBe(false);
    expect(replayed.replayedCount).toBe(2);
    expect(replayed.liveCount).toBe(0);
    expect(replayed.value).toEqual(["done:a", "done:b"]);
    expect(calls).toEqual(["a", "b"]);

    // Also verify lambda-RHS define form and unboundSlots cleanliness
    const lambdaRhsSource = `
      (define worker (lambda (id) (fetch-step id)))
      (map worker '("a" "b"))
    `;
    const wfClassifier: Classifier = {
      metaOf: (op) => {
        if (op === "fetch-step") return SOURCE_META;
        if (op === "map") return FAN_META;
        return undefined;
      },
    };
    const wfProg = buildWireframe(await parse(lambdaRhsSource), {
      classifier: wfClassifier,
      isBaseName: (n) => n === "list",
    });
    expect(unboundSlots(wfProg)).toEqual([]);
    expect(wfProg.closureSites?.size).toBe(1);
  });
});
