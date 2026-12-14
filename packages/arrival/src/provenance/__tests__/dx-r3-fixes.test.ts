import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { stdlibCapabilities } from "../../capabilities/index.js";
import { ContractPurityError } from "../../errors.js";
import { exec, execState, parse } from "../../eval/generator-exec.js";
import { parseProgram } from "../../eval/exec-phases.js";
import { disposeRunContext } from "../../run/run-lifecycle.js";
import { BASE_ROSTER } from "../../env/base-roster.js";
import {
  buildSliceFromForms,
  buildWireframe,
  countOpaqueNodes,
  defaultWireframeBuildOptions,
  flushEmission,
  SigmaStore,
  validateCallbackEffects,
} from "../index.js";
import { replayGraphEgress, FrozenMints } from "../replay.js";
import { deepProvenance, toJS } from "../../index.js";

describe("R3 Fix 1 — cond => and case => static purity enforcement", () => {
  it("rejects effectful receivers in cond => and case => inside pure HOFs and sort with 0 side effects", async () => {
    const effCalls: string[] = [];
    const cap = EnvCapability.define("test/dx-r3-cond-case-arrow", {
      deps: [...stdlibCapabilities],
      symbols: (sym, z) => ({
        "pure/map": sym.rosetta`pure/map: pure map`(
          {
            input: [z.procedure(z.number, z.number, { parallelizing: true, effectful: false }), z.list(z.number)],
            output: [z.pipe(z.list(z.number))],
            effectful: false,
          },
          async (fn, xs) => {
            const out: number[] = [];
            for (const x of xs) out.push(Number(await fn(x)));
            return out;
          },
        ),
        "eff/log": sym.rosetta`eff/log: effectful log`({ input: [z.string], output: [] }, (msg: string) => {
          effCalls.push(msg);
        }),
        "eff/fetch": sym.rosetta`eff/fetch: effectful fetch`({ input: [z.number], output: [z.number] }, (n: number) => {
          effCalls.push(`fetch:${n}`);
          return n + 10;
        }),
      }),
    });

    const wfOpts = await defaultWireframeBuildOptions({ basePacks: [cap] });
    const badPrograms = [
      `(pure/map (lambda (x) (cond ((and (> x 0) x) => (lambda (v) (eff/log (number->string v)) v)) (else x))) (list 1 2))`,
      `(pure/map (lambda (x) (let ((h (lambda (v) (eff/log (number->string v)) v))) (cond ((and (> x 0) x) => h) (else x)))) (list 1 2))`,
      `(pure/map (lambda (x) (cond ((and (> x 0) x) => eff/fetch) (else x))) (list 1 2))`,
      `(pure/map (lambda (x) (case x ((1) => (lambda (v) (eff/log (number->string v)) v)) (else x))) (list 1 2))`,
      `(pure/map (lambda (x) (guard (e (#t => (lambda (v) (eff/log "g") 0))) (cond (#t => (lambda (v) (eff/log "b") x))))) (list 1 2))`,
      `(sort '(2 1) (lambda (a b) (cond ((< a b) => (lambda (t) (eff/log "cmp") t)) (else #f))))`,
    ];

    for (const src of badPrograms) {
      effCalls.length = 0;
      const forms = await parse(src);
      expect(() => validateCallbackEffects(forms, wfOpts.classifier)).toThrow(ContractPurityError);
      await expect(exec(src, { capabilities: [cap], staticValidation: "on" })).rejects.toThrow(ContractPurityError);
      expect(effCalls).toEqual([]);
    }
  });

  it("allows pure cond => and pure case datums matching effectful names", async () => {
    const cap = EnvCapability.define("test/dx-r3-cond-case-pure", {
      deps: [...stdlibCapabilities],
      symbols: (sym, z) => ({
        "pure/map": sym.rosetta`pure/map: pure map`(
          {
            input: [z.procedure(z.number, z.number, { parallelizing: true, effectful: false }), z.list(z.number)],
            output: [z.pipe(z.list(z.number))],
            effectful: false,
          },
          async (fn, xs) => {
            const out: number[] = [];
            for (const x of xs) out.push(Number(await fn(x)));
            return out;
          },
        ),
        "eff/log": sym.rosetta`eff/log: effectful log`({ input: [z.string], output: [] }, () => {}),
      }),
    });

    const wfOpts = await defaultWireframeBuildOptions({ basePacks: [cap] });
    const pureCondSrc = `(pure/map (lambda (x) (cond ((and (> x 0) x) => (lambda (v) (+ v 10))) (else 0))) (list 1 2))`;
    const forms = await parse(pureCondSrc);
    expect(() => validateCallbackEffects(forms, wfOpts.classifier)).not.toThrow();
    const out = await exec(pureCondSrc, { capabilities: [cap], staticValidation: "on" });
    expect(out.at(-1)).toEqual([11, 12]);

    const pureCaseDatumSrc = `(pure/map (lambda (x) (case 'eff/log ((eff/log) (+ x 1)) (else 0))) (list 1 2))`;
    const caseForms = await parse(pureCaseDatumSrc);
    expect(() => validateCallbackEffects(caseForms, wfOpts.classifier)).not.toThrow();
    const caseOut = await exec(pureCaseDatumSrc, { capabilities: [cap], staticValidation: "on" });
    expect(caseOut.at(-1)).toEqual([2, 3]);
  });
});

describe("R3 Fix 2 — replayGraphEgress nested template-ref inside fan without RunContextBusyError", () => {
  it("replays a map capturing a port-reaching symbol.define without RunContextBusyError", async () => {
    const cap = EnvCapability.define("test/dx-r3-map-template-ref", {
      deps: [...stdlibCapabilities],
      symbols: (sym, sz) => ({
        "fetch-items": sym.rosetta`fetch-items: list source`(
          { input: [sz.string], output: [sz.list(sz.string)] },
          async () => ["a", "b"],
        ),
        "fetch-factor": sym.rosetta`fetch-factor: scalar source`(
          { input: [sz.string], output: [sz.number] },
          async () => 5,
        ),
        "scaled-factor": sym.define`scaled-factor: cap define template-ref`(
          { input: [sz.string], output: [sz.number] },
          `(lambda (env) (* 2 (fetch-factor env)))`,
        ),
        "score-it": sym.rosetta`score-it: pair item and factor`(
          { input: [sz.string, sz.number], output: [sz.dynamic] },
          async (id: string, factor: number) => ({ id, factor }),
        ),
      }),
    });

    const source = `
(define items (fetch-items "prod"))
(define f (scaled-factor "prod"))
(map (lambda (it) (score-it it f)) items)
`;
    const prog = await parseProgram(source, { source: "map-template.scm" });
    const wfOpts = await defaultWireframeBuildOptions({ basePacks: [cap] });
    const wf = buildWireframe(prog.forms, wfOpts);

    const sigma = new SigmaStore();
    const regionId = "dx-r3-map-template";
    const emission = sigma.emissionFor(
      regionId,
      { templateHash: "t1", ordinalPath: [0], regionEpoch: "e0" },
      wf.closureSites,
    );
    const st = await execState(source, { program: prog, capabilities: [cap], emission, eagerStamps: true });
    await flushEmission(emission);
    await disposeRunContext(st.runCtx);

    const mints = await sigma.readMintsByCoordinate(regionId);
    const frozen = new FrozenMints();
    for (const { record, payload, track } of mints) {
      if (record.op === undefined) continue;
      frozen.push(record.op, payload, track, record.site, record.siteId);
    }
    frozen.declareProgram(wf);

    const replayed = await replayGraphEgress({ program: wf, frozen, basePacks: [cap, ...BASE_ROSTER] });
    expect(toJS(replayed.boxed)).toEqual([
      { id: "a", factor: 10 },
      { id: "b", factor: 10 },
    ]);
    expect(deepProvenance(replayed.boxed).size).toBe(3);
  });
});

describe("R3 Fix 4 — WireLocalityError on dict/vector projections, defineFormOf return guard, slice normalization & exports", () => {
  it("projects port-reaching define out of {:fn ...} dict and [...] vector literals without WireLocalityError", async () => {
    const cap = EnvCapability.define("test/dx-r3-polyglot-proj", {
      deps: [...stdlibCapabilities],
      symbols: (sym, sz) => ({
        "read-fact": sym.rosetta`read-fact: read fact`(
          { input: [sz.string], output: [sz.string] },
          async (id: string) => `fact:${id}`,
        ),
      }),
    });

    const wfOpts = await defaultWireframeBuildOptions({ basePacks: [cap] });
    const dictSrc = `
(define (verify-item id) (read-fact id))
(let ((handlers {:fn verify-item :unused "ok"}))
  ((:fn handlers) "a"))
`;
    const dictProg = await parseProgram(dictSrc, { source: "dict-proj.scm" });
    const dictWf = buildWireframe(dictProg.forms, wfOpts);
    expect(dictWf.templates.has("verify-item")).toBe(true);
    expect((await exec(dictSrc, { capabilities: [cap] })).at(-1)).toBe("fact:a");

    const vecSrc = `
(define (verify-item id) (read-fact id))
(let ((handlers [verify-item "other"]))
  ((vector-ref handlers 0) "b"))
`;
    const vecProg = await parseProgram(vecSrc, { source: "vec-proj.scm" });
    const vecWf = buildWireframe(vecProg.forms, wfOpts);
    expect(vecWf.templates.has("verify-item")).toBe(true);
    expect((await exec(vecSrc, { capabilities: [cap] })).at(-1)).toBe("fact:b");
  });

  it("throws explicit TypeError when opts.defineFormOf returns a non-define value (including null)", async () => {
    const cap = EnvCapability.define("test/dx-r3-define-form-of", {
      deps: [...stdlibCapabilities],
      symbols: (sym, sz) => ({
        "raw/op": sym.rosetta`raw/op: op`({ input: [sz.string], output: [sz.string] }, (s: string) => s),
        "def/op": sym.define`def/op: template op`(
          { input: [sz.string], output: [sz.string] },
          `(lambda (x) (raw/op x))`,
        ),
      }),
    });
    const wfOpts = await defaultWireframeBuildOptions({ basePacks: [cap] });
    const forms = await parse(`(def/op "x")`);
    const nonDefinePair = (await parse(`(+ 1 2)`))[0];

    for (const badReturn of [null, "bad-string", 123, {}, nonDefinePair]) {
      expect(() =>
        buildWireframe(forms, {
          ...wfOpts,
          defineFormOf: () => badReturn as unknown as ReturnType<NonNullable<typeof wfOpts.defineFormOf>>,
        }),
      ).toThrow(TypeError);
    }
  });

  it("normalizes sourceName in buildSliceFromForms across mismatched or omitted reparse source names", async () => {
    const cap = EnvCapability.define("test/dx-r3-slice-norm", {
      deps: [...stdlibCapabilities],
      symbols: (sym, sz) => ({
        "fetch-a": sym.rosetta`fetch-a: source`({ input: [sz.string], output: [sz.string] }, (s: string) => `A:${s}`),
      }),
    });
    const source = `(define dead (fetch-a "dead"))
(define live (fetch-a "live"))
live`;
    const runProg = await parseProgram(source, { source: "original.scm" });
    const wfOpts = await defaultWireframeBuildOptions({ basePacks: [cap] });
    const wf = buildWireframe(runProg.forms, wfOpts);
    const sigma = new SigmaStore();
    const emission = sigma.emissionFor(
      "r",
      { templateHash: "h1", ordinalPath: [0], regionEpoch: "e0" },
      wf.closureSites,
    );
    const st = await execState(source, { program: runProg, capabilities: [cap], emission, eagerStamps: true });
    await flushEmission(emission);
    await disposeRunContext(st.runCtx);
    const mints = await sigma.readMintsByCoordinate("r");

    const sameSlice = buildSliceFromForms({ forms: runProg.forms, outputNode: runProg.forms.at(-1), mints });
    const renamedProg = await parseProgram(source, { source: "renamed.scm" });
    const renamedSlice = buildSliceFromForms({ forms: renamedProg.forms, outputNode: renamedProg.forms.at(-1), mints });
    const sourcelessProg = await parseProgram(source);
    const sourcelessSlice = buildSliceFromForms({
      forms: sourcelessProg.forms,
      outputNode: sourcelessProg.forms.at(-1),
      mints,
    });

    expect(sameSlice.points).toHaveLength(1);
    expect(renamedSlice.points).toEqual(sameSlice.points);
    expect(sourcelessSlice.points).toEqual(sameSlice.points);
  });

  it("exports countOpaqueNodes from @here.build/arrival/provenance", () => {
    expect(typeof countOpaqueNodes).toBe("function");
    expect(countOpaqueNodes({ kind: "opaque", op: "x", children: [] })).toBe(1);
  });
});
