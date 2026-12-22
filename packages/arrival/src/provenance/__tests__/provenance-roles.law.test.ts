/**
 * LAW — Schema-first provenance model (`SymbolProvenanceMeta` derived from contract schemas + `effectful`).
 *
 * Replaces the retired 7-role enum (`ProvenanceRole`, `CallbackRole`, `withCallbackRoles`,
 * `declaresAccChain`, `ProvenanceRoleShapeError`, `transparent`, `loop`).
 *
 * Covers:
 *   (a) Default-source & `z.pipe(...)` on `rosetta` and `native` (including `gensym` auto-mint + playback);
 *   (b) Mixed / partial-genesis output (`z.dict({ kept: z.pipe(z.dynamic), fresh: z.number })` and
 *       multi-value tuple `[z.pipe(z.string), z.string]`);
 *   (c) `output: []` × `effectful` 2×2 matrix (deferred `sink` vs pure void `for-each` vs
 *       read-only `source` vs hybrid effect with return);
 *   (d) `z.lambda` / `z.procedure` options: `parallelizing: true`, `outOfTime: false`
 *       (`RegionEscapeError`) vs `outOfTime: true` (late call allowed, tracks recorded,
 *       `RunDisposedError` after `disposeRunContext`), `effectful` refine (`ContractPurityError`)
 *       & contagious propagation;
 *   (e) Capability `symbol.define` templates (`DefineTemplate` instead of `opaque`) &
 *       `ContractPurityError` drift check;
 *   (f) Classifier declaration-only purity, cyclic `binder{cycles:true}` termination, and
 *       prelude membership (`PreludeMembershipError`).
 */
import { describe, it, expect } from "vitest";
import { parse, execState } from "../../eval/generator-exec.js";
import {
  classify,
  fullCone,
  countCone,
  fieldCone,
  isEffectfulExpr,
  validateCallbackEffects,
  type Classifier,
} from "../../provenance/lineage.js";
import { classifierFromEnv } from "./_helpers/lineage-classifier-from-env.js";
import { buildWireframe } from "../../provenance/wireframe/builder.js";
import * as provSurface from "../../provenance/index.js";
import { unboundSlots } from "./_helpers/validate-wireframe.js";
import { classifyProgramPrelude, assertPreludeEligible } from "../../provenance/prelude.js";
import { defaultWireframeBuildOptions, resumeExec } from "../../provenance/replay.js";
import { SigmaStore } from "../../provenance/store/sigma.js";
import { foldRegionStream } from "../../provenance/store/fold.js";
import { PayloadStoreFake, ProvenanceStoreFake } from "../../provenance/store/fakes.js";
import * as z from "../../common/scheme-zod/index.js";
import * as symbol from "../../common/symbols/index.js";
import {
  PURE_PIPE_META,
  type RosettaSymbolDef,
  type SequenceSymbolDef,
  type SymbolProvenanceMeta,
  type TaglessGuardSymbolDef,
  type TaglessSymbolDef,
} from "../../common/symbols/_bake.js";
import { EnvCapability } from "../../common/capability.js";
import { ANativeProcedure, type NativeSymbolDef } from "../../values/primitives/ANativeProcedure.js";
import { ContractPurityError, PreludeMembershipError, RegionEscapeError, RunDisposedError } from "../../errors.js";
import { ResourcePathRoleConflictError } from "../../run/resource-paths.js";
import { applyCapability, freshEnv } from "../../__tests__/_fresh-env.js";
import { makeCallCtx, type CallCtx } from "../../run/CallCtx.js";
import { RunContext, type RunEmission } from "../../run/RunContext.js";
import { MemoryEffectLog } from "../../run/effect-log.js";
import { disposeRunContext } from "../../run/run-lifecycle.js";
import { withDynamicCallSite } from "../../eval/dynamic-call-site.js";
import { EvalTrace } from "../../provenance/trace.js";
import { type InvocationLike } from "../../membrane/rosetta.js";
import { ARosettaProcedure } from "../../values/primitives/ARosettaProcedure.js";
import { AString } from "../../values/primitives/AString.js";
import { AExact } from "../../values/primitives/AExact.js";
import type { AInexact } from "../../values/primitives/AInexact.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { ADict } from "../../values/primitives/ADict.js";
import { AValue, EMPTY_PROVENANCE, pointProvenance } from "../../values/primitives/AValue.js";
import { AVoid, theVoid } from "../../values/primitives/AVoid.js";
import { tf } from "../../values/tagless-final.js";
import type { SchemeValue } from "../../values/types.js";
const core = loadRustCapability("scheme/core");
const lists = loadRustCapability("scheme/lists");
const strings = loadRustCapability("scheme/strings");
const vectors = loadRustCapability("scheme/vectors");
const srfi1 = loadRustCapability("scheme/srfi-1");
const srfi95 = loadRustCapability("scheme/srfi-95");
import { harvestContracts } from "../../__tests__/_symbols-harvest.js";
import { loadRustCapability } from "../../env/rust-capability-loader.js";

function contractOf<T>(v: { contract: unknown }): T {
  return v.contract as T;
}

function metaOfPack(pack: { spec: { symbols?: unknown } }, name: string): SymbolProvenanceMeta {
  const d = harvestContracts(pack.spec.symbols)[name] as { provenanceMeta?: SymbolProvenanceMeta } | undefined;
  if (d?.provenanceMeta === undefined) throw new Error(`pack symbol ${name} missing provenanceMeta`);
  return d.provenanceMeta;
}

function invocationWithId(id: number): { invocation: InvocationLike; marked: () => boolean } {
  let didMark = false;
  const invocation: InvocationLike = {
    id,
    isProvenancePoint: false,
    markProvenancePoint() {
      didMark = true;
      this.isProvenancePoint = true;
    },
  };
  return { invocation, marked: () => didMark };
}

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

// ═══════════════════════════════════════════════════════════════════════════
// (a) Default-source & z.pipe(...) on rosetta and native + gensym playback
// ═══════════════════════════════════════════════════════════════════════════

describe("(a) Default-source & z.pipe(...) on rosetta and native (incl. gensym)", () => {
  it("derives SymbolProvenanceMeta directly from output schema and effectful across all symbol factories", () => {
    const defNative = contractOf<NativeSymbolDef>(
      symbol.native`a-default-native: `(
        { input: [z.schemeValue], output: [z.schemeValue] },
        function (this: CallCtx, v) {
          return v;
        },
      ),
    );
    expect(defNative.provenanceMeta).toEqual({
      effectful: true,
      outputOrigin: "all-source",
      sink: false,
      callables: [],
      parallelizing: false,
      outOfTime: false,
    });

    const pipeNative = contractOf<NativeSymbolDef>(
      symbol.native`a-pipe-native: `(
        { input: [z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
        function (this: CallCtx, v) {
          return v;
        },
      ),
    );
    expect(pipeNative.provenanceMeta).toEqual(PURE_PIPE_META);

    const defRosetta = contractOf<RosettaSymbolDef>(
      symbol.rosetta`a-default-rosetta: `({ input: [z.string], output: [z.string] }, function (this: CallCtx, s) {
        return s;
      }),
    );
    expect(defRosetta.provenanceMeta).toEqual({
      effectful: true,
      outputOrigin: "all-source",
      sink: false,
      callables: [],
      parallelizing: false,
      outOfTime: false,
    });

    const pipeRosetta = contractOf<RosettaSymbolDef>(
      symbol.rosetta`a-pipe-rosetta: `(
        { input: [z.string], output: [z.pipe(z.string)], effectful: false },
        function (this: CallCtx, s) {
          return s;
        },
      ),
    );
    expect(pipeRosetta.provenanceMeta).toEqual(PURE_PIPE_META);

    const pipeSeq = contractOf<SequenceSymbolDef>(
      symbol.sequence`a-pipe-seq: `(
        { input: [z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
        (args) => args[0],
      ),
    );
    expect(pipeSeq.provenanceMeta).toEqual(PURE_PIPE_META);

    expect(contractOf<TaglessSymbolDef>(symbol.tagless`a-tagless: `).provenanceMeta).toEqual(PURE_PIPE_META);
    expect(contractOf<TaglessGuardSymbolDef>(symbol.taglessGuard`a-guard: `).provenanceMeta).toEqual(PURE_PIPE_META);
  });

  it("runtime: default-source rosetta mints a fresh point, while z.pipe + effectful:false forwards input provenance", async () => {
    const cap = EnvCapability.define("law/default-vs-pipe", {
      symbols: (sym, sz) => ({
        "src-echo": sym.rosetta`src-echo: default source`(
          { input: [sz.string], output: [sz.string] },
          function (this: CallCtx, s: string) {
            return s;
          },
        ),
        "pipe-echo": sym.rosetta`pipe-echo: pure pipe`(
          { input: [sz.string], output: [sz.pipe(sz.string)], effectful: false },
          function (this: CallCtx, s: string) {
            return s;
          },
        ),
      }),
    });
    const env = await freshEnv();
    await applyCapability(env, [cap]);

    const srcProc = env.get("src-echo") as ARosettaProcedure;
    const pipeProc = env.get("pipe-echo") as ARosettaProcedure;
    const runCtx = new RunContext({ eagerStamps: true });
    const tagged = new AString("hello", new Set([99]));

    const srcCall = invocationWithId(101);
    const srcOut = (await withDynamicCallSite(runCtx, srcCall.invocation, () =>
      srcProc[tf("apply")]([tagged], makeCallCtx(runCtx, srcCall.invocation)),
    )) as AString;
    expect([...srcOut.provenance]).toEqual([101]);
    expect(srcCall.marked()).toBe(true);

    const pipeCall = invocationWithId(202);
    const pipeOut = (await withDynamicCallSite(runCtx, pipeCall.invocation, () =>
      pipeProc[tf("apply")]([tagged], makeCallCtx(runCtx, pipeCall.invocation)),
    )) as AString;
    expect([...pipeOut.provenance]).toEqual([99]);
    expect(pipeCall.marked()).toBe(false);
  });

});

// ═══════════════════════════════════════════════════════════════════════════
// (b) Mixed / partial-genesis output (dict field pipe & multi-value tuple)
// ═══════════════════════════════════════════════════════════════════════════

describe("(b) Mixed / partial-genesis output (`z.dict` field pipe & multi-value tuple)", () => {
  it("z.dict({ kept: z.pipe(z.dynamic), fresh: z.number }) yields outputOrigin:'mixed', and dict field pipe forwards input provenance on `kept` while minting on `fresh`", async () => {
    const cap = EnvCapability.define("law/mixed-dict", {
      symbols: (sym, sz) => ({
        "dyn-dict": sym.rosetta`dyn-dict: partial-genesis dict with dynamic kept`(
          {
            input: [sz.string],
            output: [sz.dict({ kept: sz.pipe(sz.dynamic), fresh: sz.number })],
          },
          function (this: CallCtx, s: string) {
            return { kept: (() => s) as unknown as SchemeValue, fresh: s.length };
          },
        ),
        "enrich-dict": sym.rosetta`enrich-dict: partial-genesis dict`(
          {
            input: [sz.string],
            output: [sz.dict({ kept: sz.pipe(sz.string), fresh: sz.number })],
          },
          function (this: CallCtx, s: string) {
            return { kept: s, fresh: s.length };
          },
        ),
      }),
    });
    const env = await freshEnv();
    await applyCapability(env, [cap]);

    const dynProc = env.get("dyn-dict") as ARosettaProcedure;
    expect(dynProc.provenanceMeta?.outputOrigin).toBe("mixed");

    const proc = env.get("enrich-dict") as ARosettaProcedure;
    expect(proc.provenanceMeta?.outputOrigin).toBe("mixed");

    const runCtx = new RunContext({ eagerStamps: true });
    const { invocation, marked } = invocationWithId(555);
    const input = new AString("abc", new Set([77]));
    const out = (await withDynamicCallSite(runCtx, invocation, () =>
      proc[tf("apply")]([input], makeCallCtx(runCtx, invocation)),
    )) as ADict;

    expect(marked()).toBe(true);
    expect(out).toBeInstanceOf(ADict);
    expect([...(out.get("kept") as AValue).provenance]).toEqual([77]);
    expect([...(out.get("fresh") as AValue).provenance]).toEqual([555]);

    const [ast] = await parse(`(enrich-dict x)`);
    expect(classify(ast, classifierFromEnv(env)).kind).toBe("source");
  });

  it("multi-value tuple [z.pipe(z.string), z.string] yields outputOrigin:'mixed', forwarding slot 0 and minting slot 1", async () => {
    const cap = EnvCapability.define("law/mixed-tuple", {
      symbols: (sym, sz) => ({
        "split-pair": sym.rosetta`split-pair: partial-genesis multi-return`(
          {
            input: [sz.string],
            output: [sz.pipe(sz.string), sz.string],
          },
          function (this: CallCtx, s: string): [string, string] {
            return [s, `${s}:fresh`];
          },
        ),
      }),
    });
    const env = await freshEnv();
    await applyCapability(env, [cap]);

    const proc = env.get("split-pair") as ARosettaProcedure;
    expect(proc.provenanceMeta?.outputOrigin).toBe("mixed");

    const runCtx = new RunContext({ eagerStamps: true });
    const { invocation, marked } = invocationWithId(666);
    const input = new AString("seed", new Set([88]));
    const out = (await withDynamicCallSite(runCtx, invocation, () =>
      proc[tf("apply")]([input], makeCallCtx(runCtx, invocation)),
    )) as unknown as readonly AValue[];

    expect(marked()).toBe(true);
    expect(out).toHaveLength(2);
    expect([...out[0]!.provenance]).toEqual([88]);
    expect([...out[1]!.provenance]).toEqual([666]);
  });
});

// ═══════════════════════════════════════════════════════════════════════════
// (c) output: [] × effectful 2×2 matrix
// ═══════════════════════════════════════════════════════════════════════════

describe("(c) `output: []` × `effectful` 2×2 matrix", () => {
  it("covers all 4 cells: deferred sink, pure void, read-only source, and hybrid effect-with-return", async () => {
    const calls: string[] = [];
    const cap = EnvCapability.define("law/matrix-2x2", {
      symbols: (sym, sz) => ({
        "deferred-sink!": sym.rosetta`deferred-sink!: void + effectful -> sink`(
          { input: [sz.string], output: [], effectful: true },
          function (this: CallCtx, s: string) {
            calls.push(`sink:${s}`);
          },
        ),
        "pure-void": sym.rosetta`pure-void: void + effectful:false -> NOT sink`(
          { input: [sz.string], output: [], effectful: false },
          function (this: CallCtx, s: string) {
            calls.push(`pure-void:${s}`);
          },
        ),
        "readonly-src": sym.rosetta`readonly-src: non-void + effectful:false -> source`(
          { input: [sz.string], output: [sz.string], effectful: false, queries: (s) => [["ro", s]] },
          function (this: CallCtx, s: string) {
            calls.push(`ro:${s}`);
            return `ro:${s}`;
          },
        ),
        "hybrid-src!": sym.rosetta`hybrid-src!: non-void + effectful:true -> hybrid source`(
          {
            input: [sz.string],
            output: [sz.string],
            effectful: true,
            queries: (s) => [["hyb", s]],
            effects: (s) => [["hyb", s]],
          },
          function (this: CallCtx, s: string) {
            calls.push(`hyb:${s}`);
            return `hyb:${s}`;
          },
        ),
      }),
    });

    const env = await freshEnv();
    await applyCapability(env, [cap]);
    const C = classifierFromEnv(env);

    // 1. void + effectful:true => sink:true, classifies as "sink"
    const sinkMeta = (env.get("deferred-sink!") as ARosettaProcedure).provenanceMeta;
    expect(sinkMeta).toMatchObject({ outputOrigin: "void", effectful: true, sink: true });
    expect(classify((await parse(`(deferred-sink! x)`))[0], C).kind).toBe("sink");

    // 2. void + effectful:false => sink:false (like for-each)
    const pureVoidMeta = (env.get("pure-void") as ARosettaProcedure).provenanceMeta;
    expect(pureVoidMeta).toMatchObject({ outputOrigin: "void", effectful: false, sink: false });
    expect(classify((await parse(`(pure-void x)`))[0], C).kind).toBe("pipe");
    expect(metaOfPack(lists, "for-each")).toMatchObject({
      outputOrigin: "void",
      effectful: false,
      sink: false,
    });
    expect(metaOfPack(vectors, "vector-for-each")).toMatchObject({
      outputOrigin: "void",
      effectful: false,
      sink: false,
    });
    expect(metaOfPack(strings, "string-for-each")).toMatchObject({
      outputOrigin: "void",
      effectful: false,
      sink: false,
    });

    // 3. non-void + effectful:false => read-only source (outputOrigin: "all-source", sink: false)
    const roMeta = (env.get("readonly-src") as ARosettaProcedure).provenanceMeta;
    expect(roMeta).toMatchObject({ outputOrigin: "all-source", effectful: false, sink: false });
    expect(classify((await parse(`(readonly-src x)`))[0], C).kind).toBe("source");

    // 4. non-void + effectful:true => hybrid effect with return (outputOrigin: "all-source", sink: false)
    const hybMeta = (env.get("hybrid-src!") as ARosettaProcedure).provenanceMeta;
    expect(hybMeta).toMatchObject({ outputOrigin: "all-source", effectful: true, sink: false });
    expect(classify((await parse(`(hybrid-src! x)`))[0], C).kind).toBe("source");

    // Effects-only with non-void return is refused by assertResourcePathRoles
    expect(() =>
      symbol.rosetta`bad-effects-only: `(
        { input: [z.string], output: [z.string], effects: (s: string) => [["e", s]] } as never,
        ((s: string) => s) as never,
      ),
    ).toThrow(ResourcePathRoleConflictError);

    // Under gather mode (RunContext with MemoryEffectLog), deferred sink skips body and records;
    // pure-void runs immediately!
    const effects = new MemoryEffectLog();
    const gatherRunCtx = new RunContext({ effects });
    await execState(`(begin (deferred-sink! "a") (pure-void "b"))`, {
      capabilities: [cap],
      runCtx: gatherRunCtx,
    });
    expect(calls).toEqual(["pure-void:b"]);
    expect(effects.entries).toHaveLength(1);
    expect(effects.entries[0]!.verbName).toBe("deferred-sink!");
  });
});

// ═══════════════════════════════════════════════════════════════════════════
// (d) z.lambda / z.procedure options: parallelizing, outOfTime, effectful refine
// ═══════════════════════════════════════════════════════════════════════════

describe("(d) `z.lambda` / `z.procedure` options: `parallelizing`, `outOfTime`, `effectful` refine", () => {
  it("parallelizing:true drives fan classification on map/filter/vector-map/string-map", async () => {
    expect(metaOfPack(lists, "map").parallelizing).toBe(true);
    expect(metaOfPack(srfi1, "filter").parallelizing).toBe(true);
    expect(metaOfPack(vectors, "vector-map").parallelizing).toBe(true);
    expect(metaOfPack(strings, "string-map").parallelizing).toBe(true);
    expect(metaOfPack(lists, "cons").parallelizing).toBe(false);

    const C: Classifier = { metaOf: (op) => (op === "map" ? FAN_META : op === "src" ? SOURCE_META : undefined) };
    const [ast] = await parse(`(map src xs)`);
    const node = classify(ast, C);
    expect(node.kind).toBe("fan");
    if (node.kind === "fan") {
      expect(node.introduces).toBe(true);
      expect(node.lengthPreserving).toBe(true);
    }
  });

  it("outOfTime:false throws RegionEscapeError on late call after host exit; outOfTime:true allows late call, records tracks, and throws RunDisposedError after disposeRunContext", async () => {
    let capturedSync: ((s: string) => Promise<string>) | undefined;
    let capturedLate: ((s: string) => Promise<string>) | undefined;

    const cap = EnvCapability.define("law/out-of-time", {
      symbols: (sym, sz) => ({
        "reg-bound": sym.rosetta`reg-bound: default outOfTime:false`(
          { input: [sz.procedure(sz.string, sz.string)], output: [] },
          function (cb: (...args: unknown[]) => unknown) {
            capturedSync = cb as (s: string) => Promise<string>;
          },
        ),
        "reg-late": sym.rosetta`reg-late: outOfTime:true`(
          { input: [sz.procedure(sz.string, sz.string, { outOfTime: true })], output: [] },
          function (cb: (...args: unknown[]) => unknown) {
            capturedLate = cb as (s: string) => Promise<string>;
          },
        ),
        "src-val": sym.rosetta`src-val: source inside callback`(
          { input: [sz.string], output: [sz.string] },
          function (s: string) {
            return `val:${s}`;
          },
        ),
      }),
    });

    // 1. outOfTime: false -> RegionEscapeError once host returns
    await execState(`(reg-bound (lambda (s) (src-val s)))`, { capabilities: [cap] });
    expect(typeof capturedSync).toBe("function");
    await expect(capturedSync!("x")).rejects.toThrow(RegionEscapeError);

    // 2. outOfTime: true -> allows late call after host returns, records tracks, and rejects after disposeRunContext
    const store = new ProvenanceStoreFake();
    const payloads = new PayloadStoreFake();
    const regionId = "law-out-of-time-tracks";
    const emission: RunEmission = {
      store,
      payloads,
      regionId,
      coordinate: { templateHash: "th-oot", ordinalPath: [0], regionEpoch: "e0" },
    };

    const state = await execState(`(reg-late (lambda (s) (src-val s)))`, {
      capabilities: [cap],
      emission,
      eagerStamps: true,
    });
    expect(typeof capturedLate).toBe("function");
    expect(await capturedLate!("after-exit")).toBe("val:after-exit");

    // Flush microtasks so detached track-open/track-close writes land
    await new Promise((r) => setTimeout(r, 10));
    const records = await store.readStream(regionId);
    const fold = foldRegionStream(records);
    expect(fold.started).toBeGreaterThanOrEqual(1);
    expect(fold.completed).toBeGreaterThanOrEqual(1);
    expect(fold.pending).toBe(0);
    expect(records.some((r) => r.kind === "track-open")).toBe(true);
    expect(records.some((r) => r.kind === "track-close")).toBe(true);

    // Explicit disposal seals the runCtx -> RunDisposedError
    await disposeRunContext(state.runCtx);
    await expect(capturedLate!("after-dispose")).rejects.toThrow(RunDisposedError);
  });

  it("z.lambda({ effectful: false | true }) enforces ContractPurityError and tracks contagious effectfulness", async () => {
    expect(metaOfPack(srfi95, "sort").callables[0]?.effectful).toBe(false);

    const C: Classifier = {
      metaOf: (op) => {
        if (op === "sort") {
          return {
            effectful: false,
            outputOrigin: "all-pipe",
            sink: false,
            callables: [{ kind: "positional", position: 1, parallelizing: false, outOfTime: false, effectful: false }],
            parallelizing: false,
            outOfTime: false,
          };
        }
        if (op === "require-eff!") {
          return {
            effectful: true,
            outputOrigin: "void",
            sink: true,
            callables: [{ kind: "positional", position: 0, parallelizing: false, outOfTime: false, effectful: true }],
            parallelizing: false,
            outOfTime: false,
          };
        }
        if (op === "log!") return SINK_META;
        if (op === "poly-map") {
          return {
            effectful: false,
            outputOrigin: "all-pipe",
            sink: false,
            callables: [
              { kind: "positional", position: 0, parallelizing: true, outOfTime: false, effectful: undefined },
            ],
            parallelizing: true,
            outOfTime: false,
          };
        }
        return undefined;
      },
    };

    // Pure callback to sort passes
    validateCallbackEffects(await parse(`(sort xs (lambda (a b) (< a b)))`), C);

    // Direct effectful callback to sort throws ContractPurityError
    await expect(async () =>
      validateCallbackEffects(await parse(`(sort xs (lambda (a b) (log! a) (< a b)))`), C),
    ).rejects.toThrow(ContractPurityError);

    // Contagious through let-bound closure to sort throws ContractPurityError
    await expect(async () =>
      validateCallbackEffects(await parse(`(let ((cmp (lambda (a b) (log! a) (< a b)))) (sort xs cmp))`), C),
    ).rejects.toThrow(ContractPurityError);

    // Pure callback to require-eff! (effectful: true) throws ContractPurityError
    await expect(async () =>
      validateCallbackEffects(await parse(`(require-eff! (lambda (x) (+ x 1)))`), C),
    ).rejects.toThrow(ContractPurityError);

    // Effectful callback to require-eff! passes
    validateCallbackEffects(await parse(`(require-eff! log!)`), C);

    // Contagious effectfulness: effect-polymorphic HOF is pure with pure callback, effectful with effectful callback
    expect(isEffectfulExpr((await parse(`(poly-map (lambda (x) (+ x 1)) xs)`))[0], C)).toBe(false);
    expect(isEffectfulExpr((await parse(`(poly-map (lambda (x) (log! x) x) xs)`))[0], C)).toBe(true);
  });
});

// ═══════════════════════════════════════════════════════════════════════════
// (e) Capability symbol.define templates (DefineTemplate) & ContractPurityError drift check
// ═══════════════════════════════════════════════════════════════════════════

describe("(e) Capability `symbol.define` templates (`DefineTemplate` instead of `opaque`) & `ContractPurityError` drift check", () => {
  it("port-reaching capability `symbol.define` compiles into a `DefineTemplate` + `template-ref` (never `opaque`)", async () => {
    const cap = EnvCapability.define("law/define-template", {
      deps: [strings],
      symbols: (sym, sz) => ({
        "fetch-x": sym.rosetta`fetch-x: source`({ input: [sz.string], output: [sz.string] }, function (s: string) {
          return `got:${s}`;
        }),
        "wrap-fetch": sym.define`wrap-fetch: capability define calling fetch-x`(
          { input: [sz.string], output: [sz.schemeValue] },
          `(lambda (s) (string-append "w:" (fetch-x s)))`,
        ),
      }),
    });

    const wfOpts = await defaultWireframeBuildOptions({ basePacks: [cap] });
    const forms = await parse(`(wrap-fetch "hello")`);
    const program = buildWireframe(forms, wfOpts);

    expect(unboundSlots(program)).toEqual([]);
    expect(program.templates.has("wrap-fetch")).toBe(true);
    const tpl = program.templates.get("wrap-fetch")!;
    expect(tpl.params).toEqual(["s"]);
    expect(tpl.graph.nodes.some((n) => n.kind === "source" && n.op === "fetch-x")).toBe(true);
    expect(program.main.nodes.some((n) => n.kind === "template-ref" && n.name === "wrap-fetch")).toBe(true);
    expect(program.main.nodes.some((n) => n.kind === "opaque")).toBe(false);
  });

  it("throws ContractPurityError at capability apply when `symbol.define` contradicts its body (effectful: false or z.pipe over port)", async () => {
    const badEffectfulCap = EnvCapability.define("law/define-bad-effectful", {
      symbols: (sym, sz) => ({
        "src-eff": sym.rosetta`src-eff: effectful source`(
          { input: [sz.string], output: [sz.string] },
          (s: string) => s,
        ),
        "lying-pure": sym.define`lying-pure: declares effectful:false but calls src-eff`(
          { input: [sz.string], output: [sz.schemeValue], effectful: false },
          `(lambda (s) (src-eff s))`,
        ),
      }),
    });
    await expect(applyCapability(await freshEnv(), [badEffectfulCap])).rejects.toThrow(ContractPurityError);

    const badTransitiveCap = EnvCapability.define("law/define-bad-transitive", {
      symbols: (sym, sz) => ({
        "src-eff": sym.rosetta`src-eff: effectful source`(
          { input: [sz.string], output: [sz.string] },
          (s: string) => s,
        ),
        "eff-helper": sym.define`eff-helper: calls src-eff`(
          { input: [sz.string], output: [sz.schemeValue] },
          `(lambda (s) (src-eff s))`,
        ),
        "lying-caller": sym.define`lying-caller: declares effectful:false but calls eff-helper`(
          { input: [sz.string], output: [sz.schemeValue], effectful: false },
          `(lambda (s) (eff-helper s))`,
        ),
      }),
    });
    await expect(applyCapability(await freshEnv(), [badTransitiveCap])).rejects.toThrow(ContractPurityError);

    const badPipeCap = EnvCapability.define("law/define-bad-pipe", {
      symbols: (sym, sz) => ({
        "src-ro": sym.rosetta`src-ro: read-only source`(
          { input: [sz.string], output: [sz.string], effectful: false },
          (s: string) => s,
        ),
        "lying-pipe": sym.define`lying-pipe: declares z.pipe over src-ro`(
          { input: [sz.string], output: [sz.pipe(sz.schemeValue)], effectful: false },
          `(lambda (s) (src-ro s))`,
        ),
      }),
    });
    await expect(applyCapability(await freshEnv(), [badPipeCap])).rejects.toThrow(ContractPurityError);

    // Consistent read-only source wrapper (`effectful: false`, non-piped output) succeeds
    const validRoCap = EnvCapability.define("law/define-ok-ro", {
      symbols: (sym, sz) => ({
        "src-ro": sym.rosetta`src-ro: read-only source`(
          { input: [sz.string], output: [sz.string], effectful: false },
          (s: string) => s,
        ),
        "ro-wrapper": sym.define`ro-wrapper: non-piped read-only wrapper`(
          { input: [sz.string], output: [sz.schemeValue], effectful: false },
          `(lambda (s) (src-ro s))`,
        ),
      }),
    });
    await expect(applyCapability(await freshEnv(), [validRoCap])).resolves.toBeUndefined();
  });
});

// ═══════════════════════════════════════════════════════════════════════════
// (f) Classifier defaults, cyclic binder termination (V4), and prelude membership (Q7)
// ═══════════════════════════════════════════════════════════════════════════

describe("Classifier defaults, cyclic binder termination, and prelude membership", () => {
  it("undeclared ops (metaOf -> undefined) classify identically to pure pipes, never opaque", async () => {
    const C: Classifier = { metaOf: (op) => (op === "declared-pipe" ? PURE_PIPE_META : undefined) };
    const [undeclaredAst] = await parse(`(totally-undeclared-op x)`);
    const [declaredPipeAst] = await parse(`(declared-pipe x)`);
    const undeclaredNode = classify(undeclaredAst, C);
    const declaredNode = classify(declaredPipeAst, C);
    expect(undeclaredNode.kind).not.toBe("opaque");
    expect(undeclaredNode.kind).toBe(declaredNode.kind);
  });

  it("named-let and `do` loops classify as `binder{cycles:true}` and cone traversals terminate", async () => {
    const C: Classifier = { metaOf: (op) => (op === "src" ? SOURCE_META : undefined) };

    const [namedLetAst] = await parse(`(let loop ((a v1)) a)`);
    const namedLet = classify(namedLetAst, C);
    expect(namedLet.kind).toBe("binder");
    if (namedLet.kind === "binder") {
      expect(namedLet.cycles).toBe(true);
      expect(namedLet.op).toBe("named-let");
    }

    const [doAst] = await parse(`(do ((i 0 (+ i 1))) ((= i 3) i))`);
    const doNode = classify(doAst, C);
    expect(doNode.kind).toBe("binder");
    if (doNode.kind === "binder") {
      expect(doNode.cycles).toBe(true);
      expect(doNode.op).toBe("do");
    }

    const [nestedAst] = await parse(
      `(let outer ((i 0))
         (if (> i 3)
             i
             (let inner ((j 0))
               (if (> j 3)
                   (outer (+ i 1))
                   (inner (+ j (src)))))))`,
    );
    const node = classify(nestedAst, C);
    expect(node.kind).toBe("binder");
    const bindings = { src: [1, 2, 3] };
    expect(fullCone(node, bindings)).toEqual([1, 2, 3]);
    expect(countCone(node, bindings)).toEqual([1, 2, 3]);
    expect(fieldCone(node, bindings, { field: "whatever" })).toEqual([1, 2, 3]);
  });

  it("loop wireframing builds interior templates before emission", async () => {
    const forms = await parse("(emit! (let loop ((i 0)) (if (> i 3) (fetch-item i) (loop (+ i 1)))))");
    const C: Classifier = {
      metaOf: (op) => (op === "emit!" ? SINK_META : op === "fetch-item" ? SOURCE_META : undefined),
    };
    const p = buildWireframe(forms, { classifier: C, isBaseName: (n) => ["+", ">"].includes(n) });
    const binder = p.main.nodes.find((n) => n.kind === "binder");
    expect(binder).toBeDefined();
    if (binder?.kind !== "binder") throw new Error("expected a binder node");
    expect(binder.interior.nodes.length).toBeGreaterThan(0);
    expect(binder.params).toEqual(["i"]);
  });

  it("prelude membership excludes port-reaching defines directly and transitively via PreludeMembershipError", async () => {
    const C: Classifier = { metaOf: (op) => (op === "fetch-thing" ? SOURCE_META : undefined) };
    const forms = await parse(
      `(define (helper) (fetch-thing "https://example.invalid"))
       (define (caller) (helper))
       (define (uninvolved) 42)`,
    );
    const membership = classifyProgramPrelude(forms, C);

    expect(membership.wireframe.has("helper")).toBe(true);
    expect(membership.pure.has("helper")).toBe(false);
    expect(membership.wireframe.has("caller")).toBe(true);
    expect(membership.pure.has("caller")).toBe(false);
    expect(membership.pure.has("uninvolved")).toBe(true);
    expect(membership.wireframe.has("uninvolved")).toBe(false);

    for (const name of ["helper", "caller"]) {
      expect(() => assertPreludeEligible(name, membership)).toThrow(PreludeMembershipError);
    }
    expect(() => assertPreludeEligible("uninvolved", membership)).not.toThrow();
  });
});

// ═══════════════════════════════════════════════════════════════════════════
// (g) Wave B regressions
// ═══════════════════════════════════════════════════════════════════════════

describe("(g) Wave B provenance & contract regressions", () => {
  it("void symbol.define ({ input: [z.number], output: [] }) returning normally (theVoid) does NOT throw ZodError", async () => {
    const cap = EnvCapability.define("law/void-define", {
      deps: [lists],
      symbols: (sym, sz) => ({
        "void-define": sym.define`void-define: pure void capability define`(
          { input: [sz.number], output: [], effectful: false },
          `(lambda (n) (for-each (lambda (x) x) (list n)))`,
        ),
      }),
    });

    const state = await execState(`(void-define 42)`, { capabilities: [cap] });
    expect(state.values.at(-1)).toBeInstanceOf(AVoid);
    expect(state.values.at(-1)).toBe(theVoid);
  });

  it("pure void (effectful: false, output: []) on symbol.rosetta does not emit crossing mint records or mark isProvenancePoint, and buildWireframe treats pure void as pure", async () => {
    const cap = EnvCapability.define("law/pure-void-rosetta", {
      symbols: (sym, sz) => ({
        "pure-void-op": sym.rosetta`pure-void-op: pure void rosetta`(
          { input: [sz.string], output: [], effectful: false },
          function (this: CallCtx, _s: string) {
            // returns undefined -> void
          },
        ),
      }),
    });

    const store = new ProvenanceStoreFake();
    const payloads = new PayloadStoreFake();
    const regionId = "law-pure-void-no-mint";
    const emission: RunEmission = {
      store,
      payloads,
      regionId,
      coordinate: { templateHash: "th-pv", ordinalPath: [0], regionEpoch: "e0" },
    };
    const trace = new EvalTrace();
    const state = await execState(`(pure-void-op "hello")`, {
      capabilities: [cap],
      emission,
      tap: trace,
    });
    expect(state.values.at(-1)).toBe(theVoid);
    expect([...trace.points()]).toEqual([]);

    const records = await store.readStream(regionId);
    expect(records.filter((r) => r.kind === "mint")).toEqual([]);

    const wfOpts = await defaultWireframeBuildOptions({ basePacks: [cap] });
    const forms = await parse(`(begin (pure-void-op "hello") (guard (e (else e)) (raise (error "boom"))) 42)`);
    const program = buildWireframe(forms, wfOpts);
    expect(program.main.nodes.some((n) => n.kind === "source")).toBe(false);
    expect(program.main.nodes.some((n) => n.kind === "sink")).toBe(false);
  });

  it("validateCallbackEffects enforces top-level defines, letrec mutual effectful lambdas, and rest/keyword CallableSlotMeta without false positives", async () => {
    const C: Classifier = {
      metaOf: (op) => {
        if (op === "sort") {
          return {
            effectful: false,
            outputOrigin: "all-pipe",
            sink: false,
            callables: [{ kind: "positional", position: 1, parallelizing: false, outOfTime: false, effectful: false }],
            parallelizing: false,
            outOfTime: false,
          };
        }
        if (op === "rest-pure") {
          return {
            effectful: false,
            outputOrigin: "all-pipe",
            sink: false,
            callables: [{ kind: "rest", startPosition: 1, parallelizing: false, outOfTime: false, effectful: false }],
            parallelizing: false,
            outOfTime: false,
          };
        }
        if (op === "kw-pure") {
          return {
            effectful: false,
            outputOrigin: "all-pipe",
            sink: false,
            callables: [{ kind: "keyword", key: "cmp", parallelizing: false, outOfTime: false, effectful: false }],
            parallelizing: false,
            outOfTime: false,
          };
        }
        if (op === "log!") return SINK_META;
        return undefined;
      },
    };

    // Top-level effectful define passed to sort -> ContractPurityError
    await expect(async () =>
      validateCallbackEffects(await parse(`(define (bad-cmp a b) (log! a) (< a b)) (sort xs bad-cmp)`), C),
    ).rejects.toThrow(ContractPurityError);

    // Top-level pure define passed to sort passes
    validateCallbackEffects(await parse(`(define (ok-cmp a b) (< a b)) (sort xs ok-cmp)`), C);

    // letrec mutual effectful lambdas -> ContractPurityError
    await expect(async () =>
      validateCallbackEffects(
        await parse(
          `(letrec ((a (lambda (x y) (b x y)))
                    (b (lambda (x y) (log! x) (< x y))))
             (sort xs a))`,
        ),
        C,
      ),
    ).rejects.toThrow(ContractPurityError);

    // letrec mutual pure lambdas pass
    validateCallbackEffects(
      await parse(
        `(letrec ((a (lambda (x y) (b x y)))
                  (b (lambda (x y) (< x y))))
           (sort xs a))`,
      ),
      C,
    );

    // Rest slot: pure callbacks and non-callable arguments pass without false positives; effectful rest arg rejects
    validateCallbackEffects(await parse(`(rest-pure 123 (lambda (x) (+ x 1)) 456 "non-callable")`), C);
    await expect(async () =>
      validateCallbackEffects(await parse(`(rest-pure 123 (lambda (x) (+ x 1)) (lambda (x) (log! x)))`), C),
    ).rejects.toThrow(ContractPurityError);

    // Keyword slot: non-matching keywords & values whose symbol spells `:cmp` don't shift stride; effectful :cmp rejects
    validateCallbackEffects(await parse(`(kw-pure :other :cmp log! :cmp (lambda (a b) (< a b)) :flag 42)`), C);
    await expect(async () =>
      validateCallbackEffects(await parse(`(kw-pure :cmp (lambda (a b) (log! a) (< a b)))`), C),
    ).rejects.toThrow(ContractPurityError);

    // Top-level (begin (define ...)) and block-internal (define ...) propagate effectfulness
    await expect(async () =>
      validateCallbackEffects(await parse(`(begin (define (bad-beg a b) (log! a) (< a b)) (sort xs bad-beg))`), C),
    ).rejects.toThrow(ContractPurityError);
    await expect(async () =>
      validateCallbackEffects(
        await parse(`((lambda (xs) (define (inner-bad a b) (log! a) (< a b)) (sort xs inner-bad)) xs)`),
        C,
      ),
    ).rejects.toThrow(ContractPurityError);
    validateCallbackEffects(await parse(`((lambda (xs) (define (inner-ok a b) (< a b)) (sort xs inner-ok)) xs)`), C);

    // Internal define inside a lambda passed as callback triggers ContractPurityError; isEffectfulExpr sees (begin (define ...))
    await expect(async () =>
      validateCallbackEffects(await parse(`(sort xs (lambda (a b) (define (cmp u v) (log! u) (< u v)) (cmp a b)))`), C),
    ).rejects.toThrow(ContractPurityError);
    const beginEff = (await parse(`(begin (define (f x) (log! x)) (f 1))`))[0]!;
    expect(isEffectfulExpr(beginEff, C)).toBe(true);

    // Parameter and `do` variable shadowing clears outer effectful callable bindings
    validateCallbackEffects(
      await parse(`(define (eff x y) (log! x) (< x y)) ((lambda (eff) (sort xs eff)) (lambda (a b) (< a b)))`),
      C,
    );
    validateCallbackEffects(
      await parse(`(define (eff x y) (log! x) (< x y)) (do ((eff (lambda (a b) (< a b)) eff)) (#t (sort xs eff)))`),
      C,
    );
  });

  it("multi-callable symbol.rosetta enforces per-slot outOfTime: scoped slot throws RegionEscapeError after return while outOfTime slot succeeds until disposeRunContext", async () => {
    let scopedCb: ((s: string) => Promise<string>) | undefined;
    let ootCb: ((s: string) => Promise<string>) | undefined;

    const cap = EnvCapability.define("law/multi-callable-oot", {
      symbols: (sym, sz) => ({
        "dual-cb": sym.rosetta`dual-cb: mixed scoped and outOfTime callbacks`(
          {
            input: [sz.procedure(sz.string, sz.string, { outOfTime: true }), sz.procedure(sz.string, sz.string)],
            output: [],
          },
          function (oot: (...args: unknown[]) => unknown, scoped: (...args: unknown[]) => unknown) {
            ootCb = oot as (s: string) => Promise<string>;
            scopedCb = scoped as (s: string) => Promise<string>;
          },
        ),
        "src-echo": sym.rosetta`src-echo: source inside callback`(
          { input: [sz.string], output: [sz.string] },
          function (s: string) {
            return `cb:${s}`;
          },
        ),
      }),
    });

    const state = await execState(`(let ((fn (lambda (s) (src-echo s)))) (dual-cb fn fn))`, {
      capabilities: [cap],
    });
    expect(typeof ootCb).toBe("function");
    expect(typeof scopedCb).toBe("function");

    await expect(scopedCb!("late")).rejects.toThrow(RegionEscapeError);
    expect(await ootCb!("late")).toBe("cb:late");

    await disposeRunContext(state.runCtx);
    await expect(ootCb!("disposed")).rejects.toThrow(RunDisposedError);
  });

});
