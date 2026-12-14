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
import { classifierFromEnv } from "../../provenance/lineage-classifier-from-env.js";
import { buildWireframe } from "../../provenance/wireframe/builder.js";
import * as provSurface from "../../provenance/index.js";
import { unboundSlots } from "../../provenance/wireframe/validate.js";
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
import core from "../../env/core/core.js";
import lists from "../../env/r7rs/lists.js";
import strings from "../../env/r7rs/strings.js";
import vectors from "../../env/r7rs/vectors.js";
import srfi1 from "../../env/srfi/srfi-1.js";
import srfi95 from "../../env/srfi/srfi-95.js";
import { harvestContracts } from "../../__tests__/_symbols-harvest.js";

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

  it("gensym carries default-source outputOrigin ('all-source', effectful: false), auto-mints a stamp/record, and replays identically on playback", async () => {
    const gensymMeta = metaOfPack(core, "gensym");
    expect(gensymMeta.outputOrigin).toBe("all-source");
    expect(gensymMeta.effectful).toBe(false);
    expect(gensymMeta.sink).toBe(false);

    const sigma = new SigmaStore();
    const regionId = "law-gensym-playback";
    const code = `(let ((g (gensym "tag"))) (symbol->string g))`;

    const first = await resumeExec({ source: code, sigma, regionId });
    const firstStr = first.value as string;
    expect(firstStr).toContain("tag");

    const mints = await sigma.readMintsByCoordinate(regionId);
    const gensymMints = mints.filter((m) => m.record.op === "gensym");
    expect(gensymMints).toHaveLength(1);
    expect(gensymMints[0]!.payload.stampIds.length).toBeGreaterThan(0);

    // Second resumeExec over the same SigmaStore replays the recorded gensym payload verbatim.
    const replayed = await resumeExec({ source: code, sigma, regionId });
    expect(replayed.value).toBe(firstStr);
    // No duplicate gensym mint was emitted on replay.
    const mintsAfter = await sigma.readMintsByCoordinate(regionId);
    expect(mintsAfter.filter((m) => m.record.op === "gensym")).toHaveLength(1);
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
  it("native-source mixed ADict and mixed multi-slot tuple preserve caller provenance on piped fields/slots and stamp non-piped ones (live + playback)", async () => {
    const cap = EnvCapability.define("law/native-mixed-source", {
      symbols: (sym, sz) => ({
        "seed-num": sym.rosetta`seed-num: fresh number source`(
          { input: [], output: [sz.number] },
          function (this: CallCtx) {
            return 10;
          },
        ),
        "native-mixed-dict": sym.native`native-mixed-dict: mixed piped/fresh ADict`(
          {
            input: [sz.number],
            output: [sz.dict({ kept: sz.pipe(sz.number), fresh: sz.number })],
          },
          function (this: CallCtx, x) {
            return new ADict(
              [
                [new ASymbol("kept"), x],
                [new ASymbol("fresh"), new AExact(99)],
              ],
              EMPTY_PROVENANCE,
            );
          },
        ),
        "native-mixed-tuple": sym.native`native-mixed-tuple: mixed piped/fresh multi-slot tuple`(
          {
            input: [sz.number],
            output: [sz.pipe(sz.number), sz.number],
          },
          function (this: CallCtx, x): [AExact | AInexact, AExact] {
            return [x, new AExact(99)];
          },
        ),
        "capture-raw": sym.native`capture-raw: capture multi-value tuple in test without toJS`(
          { input: [sz.schemeValue], output: [sz.pipe(sz.number)], effectful: false },
          function (this: CallCtx, v) {
            capturedTuples.push(v as unknown as readonly AValue[]);
            return new AExact(0);
          },
        ),
      }),
    });
    const capturedTuples: (readonly AValue[])[] = [];

    const env = await freshEnv();
    await applyCapability(env, [cap]);

    const dictProc = env.get("native-mixed-dict") as ANativeProcedure;
    const tupleProc = env.get("native-mixed-tuple") as ANativeProcedure;
    const runCtx = new RunContext({ eagerStamps: true });
    const tagged = new AExact(10, 1, new Set([77]));

    const dictCall = invocationWithId(301);
    const liveDict = (await withDynamicCallSite(runCtx, dictCall.invocation, () =>
      dictProc[tf("apply")]([tagged], makeCallCtx(runCtx, dictCall.invocation)),
    )) as ADict;
    expect(dictCall.marked()).toBe(true);
    expect([...(liveDict.get("kept") as AValue).provenance]).toEqual([77]);
    expect([...(liveDict.get("fresh") as AValue).provenance]).toEqual([301]);

    const tupleCall = invocationWithId(302);
    const liveTuple = (await withDynamicCallSite(runCtx, tupleCall.invocation, () =>
      tupleProc[tf("apply")]([tagged], makeCallCtx(runCtx, tupleCall.invocation)),
    )) as unknown as readonly AValue[];
    expect(tupleCall.marked()).toBe(true);
    expect(liveTuple).toHaveLength(2);
    expect([...liveTuple[0]!.provenance]).toEqual([77]);
    expect([...liveTuple[1]!.provenance]).toEqual([302]);

    // Playback via SigmaStore / resumeExec preserves inputProvenance on piped fields/slots and stampIds on non-piped ones
    const dictSigma = new SigmaStore();
    const dictRegion = "law-native-mixed-dict-pb";
    const dictCode = `(native-mixed-dict (seed-num))`;
    const dictLive = await resumeExec({
      source: dictCode,
      sigma: dictSigma,
      regionId: dictRegion,
      capabilities: [cap],
    });
    const dictLiveOut = dictLive.boxed as ADict;
    const seedDictIds = [...(dictLiveOut.get("kept") as AValue).provenance];
    const freshDictIds = [...(dictLiveOut.get("fresh") as AValue).provenance];
    expect(seedDictIds.length).toBeGreaterThan(0);
    expect(freshDictIds.length).toBeGreaterThan(0);
    expect(seedDictIds).not.toEqual(freshDictIds);

    const dictPb = await resumeExec({ source: dictCode, sigma: dictSigma, regionId: dictRegion, capabilities: [cap] });
    expect(dictPb.switchedToLive).toBe(false);
    expect(dictPb.liveCount).toBe(0);
    expect(dictPb.replayedCount).toBe(2);
    const dictPbOut = dictPb.boxed as ADict;
    expect([...(dictPbOut.get("kept") as AValue).provenance]).toEqual(seedDictIds);
    expect([...(dictPbOut.get("fresh") as AValue).provenance]).toEqual(freshDictIds);

    const tupleSigma = new SigmaStore();
    const tupleRegion = "law-native-mixed-tuple-pb";
    const tupleCode = `(capture-raw (native-mixed-tuple (seed-num)))`;
    await resumeExec({
      source: tupleCode,
      sigma: tupleSigma,
      regionId: tupleRegion,
      capabilities: [cap],
    });
    const tupleLiveOut = capturedTuples[0]!;
    const seedTupleIds = [...tupleLiveOut[0]!.provenance];
    const freshTupleIds = [...tupleLiveOut[1]!.provenance];
    expect(seedTupleIds.length).toBeGreaterThan(0);
    expect(freshTupleIds.length).toBeGreaterThan(0);
    expect(seedTupleIds).not.toEqual(freshTupleIds);

    const tuplePb = await resumeExec({
      source: tupleCode,
      sigma: tupleSigma,
      regionId: tupleRegion,
      capabilities: [cap],
    });
    expect(tuplePb.switchedToLive).toBe(false);
    expect(tuplePb.liveCount).toBe(0);
    expect(tuplePb.replayedCount).toBe(2);
    const tuplePbOut = capturedTuples[1]!;
    expect([...tuplePbOut[0]!.provenance]).toEqual(seedTupleIds);
    expect([...tuplePbOut[1]!.provenance]).toEqual(freshTupleIds);
  });

  it("traced contour source (tap, no emission, eagerStamps: false) marks inv.isProvenancePoint and stamps with pointProvenance(inv.id)", async () => {
    const cap = EnvCapability.define("law/traced-contour-src", {
      symbols: (sym, sz) => ({
        "custom-native-src": sym.native`custom-native-src: non-piped native source`(
          { input: [sz.number], output: [sz.number] },
          function (this: CallCtx, x) {
            return x;
          },
        ),
      }),
    });

    const trace = new EvalTrace();
    const state = await execState(`(list (gensym 'tag) (custom-native-src 5))`, {
      capabilities: [cap],
      tap: trace,
      eagerStamps: false,
    });
    expect(state.runCtx.eagerStamps).toBe(false);
    expect(state.runCtx.emission).toBeUndefined();

    const points = [...trace.points()];
    const gensymPoint = points.find((p) => p.invocation.value instanceof ASymbol && p.invocation.value.is_gensym());
    const customPoint = points.find((p) => p.invocation.value instanceof AExact && p.invocation.value.valueOf() === 5);
    expect(gensymPoint).toBeDefined();
    expect(customPoint).toBeDefined();
    expect(gensymPoint!.invocation.isProvenancePoint).toBe(true);
    expect(customPoint!.invocation.isProvenancePoint).toBe(true);

    const resultPair = state.values.at(-1) as { car: AValue; cdr: { car: AValue } };
    expect([...resultPair.car.provenance]).toEqual([...pointProvenance(gensymPoint!.id)]);
    expect([...resultPair.cdr.car.provenance]).toEqual([...pointProvenance(customPoint!.id)]);
  });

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

  it("analyzeOutputProvenance and isPiped handle piped tuples, mixed tuples with z.pipe rest slot (live + playback), and all-piped unions", async () => {
    expect(z.analyzeOutputProvenance(z.pipe(z.tuple([z.string, z.number]))).origin).toBe("all-pipe");
    expect(z.analyzeOutputProvenance(z.tuple([z.pipe(z.tuple([z.string, z.number]))])).origin).toBe("all-pipe");

    const restSchema = z.tuple([z.string], z.pipe(z.number));
    expect(z.analyzeOutputProvenance(restSchema)).toEqual({
      origin: "mixed",
      slotPiped: [false],
      restPiped: true,
    });

    expect(z.isPiped(z.union([z.pipe(z.string), z.pipe(z.number)]))).toBe(true);
    expect(z.isPiped(z.union([z.pipe(z.string), z.number]))).toBe(false);

    // Live + playback on rosetta with mixed tuple + z.pipe rest slot
    const capturedRestTuples: (readonly AValue[])[] = [];
    const cap = EnvCapability.define("law/rosetta-rest-piped", {
      symbols: (sym, sz) => ({
        "seed-tag": sym.rosetta`seed-tag: fresh number source`(
          { input: [], output: [sz.number] },
          function (this: CallCtx) {
            return 7;
          },
        ),
        "mixed-rest-tuple": sym.rosetta`mixed-rest-tuple: non-piped head + piped rest`(
          {
            input: [sz.number],
            output: sz.tuple([sz.string], sz.pipe(sz.number)),
          },
          function (this: CallCtx, n: number): [string, ...number[]] {
            return ["fresh", n, n + 1];
          },
        ),
        "capture-rest-tuple": sym.native`capture-rest-tuple: capture multi-value tuple in test without toJS`(
          { input: [sz.schemeValue], output: [sz.pipe(sz.number)], effectful: false },
          function (this: CallCtx, v) {
            capturedRestTuples.push(v as unknown as readonly AValue[]);
            return new AExact(0);
          },
        ),
      }),
    });

    const env = await freshEnv();
    await applyCapability(env, [cap]);
    const proc = env.get("mixed-rest-tuple") as ARosettaProcedure;
    expect(proc.provenanceMeta?.outputOrigin).toBe("mixed");

    const runCtx = new RunContext({ eagerStamps: true });
    const { invocation, marked } = invocationWithId(444);
    const tagged = new AExact(7, 1, new Set([55]));
    const liveOut = (await withDynamicCallSite(runCtx, invocation, () =>
      proc[tf("apply")]([tagged], makeCallCtx(runCtx, invocation)),
    )) as unknown as readonly AValue[];
    expect(marked()).toBe(true);
    expect(liveOut).toHaveLength(3);
    expect([...liveOut[0]!.provenance]).toEqual([444]);
    expect([...liveOut[1]!.provenance]).toEqual([55]);
    expect([...liveOut[2]!.provenance]).toEqual([55]);

    const sigma = new SigmaStore();
    const regionId = "law-rosetta-rest-piped-pb";
    const code = `(capture-rest-tuple (mixed-rest-tuple (seed-tag)))`;
    await resumeExec({ source: code, sigma, regionId, capabilities: [cap] });
    const firstOut = capturedRestTuples[0]!;
    const freshHeadIds = [...firstOut[0]!.provenance];
    const pipedRestIds1 = [...firstOut[1]!.provenance];
    const pipedRestIds2 = [...firstOut[2]!.provenance];
    expect(freshHeadIds.length).toBeGreaterThan(0);
    expect(pipedRestIds1.length).toBeGreaterThan(0);
    expect(pipedRestIds1).toEqual(pipedRestIds2);
    expect(freshHeadIds).not.toEqual(pipedRestIds1);

    const replayed = await resumeExec({ source: code, sigma, regionId, capabilities: [cap] });
    expect(replayed.switchedToLive).toBe(false);
    expect(replayed.liveCount).toBe(0);
    expect(replayed.replayedCount).toBe(2);
    const replayedOut = capturedRestTuples[1]!;
    expect([...replayedOut[0]!.provenance]).toEqual(freshHeadIds);
    expect([...replayedOut[1]!.provenance]).toEqual(pipedRestIds1);
    expect([...replayedOut[2]!.provenance]).toEqual(pipedRestIds2);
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

  it("contour wrapContourImpl emits raised:true on throw, claims mintId in call order across async settlements, and distinguishes interned symbols from gensyms on playback", async () => {
    const lifecycle: { phase: string; op: string; idOrd: number }[] = [];
    const cap = EnvCapability.define("law/contour-order-raise-sym", {
      symbols: (sym, sz) => ({
        "fail-native": sym.native`fail-native: throws at contour`(
          { input: [sz.schemeValue], output: [sz.schemeValue] },
          function (this: CallCtx) {
            throw new Error("contour-boom");
          },
        ),
        "slow-fast-native": sym.native`slow-fast-native: second settles before first`(
          { input: [sz.schemeValue], output: [sz.schemeValue] },
          async function (this: CallCtx, ms) {
            const delay = Number(ms.valueOf());
            await new Promise((resolve) => setTimeout(resolve, delay));
            return ms;
          },
        ),
        "sym-native": sym.native`sym-native: interned vs gensym contour symbol`(
          { input: [sz.schemeValue], output: [sz.symbol], effectful: false },
          function (this: CallCtx, kind) {
            return String(kind.valueOf()) === "gensym"
              ? new ASymbol(Symbol("#:contour-g"))
              : new ASymbol("interned-sym");
          },
        ),
      }),
    });

    const store = new ProvenanceStoreFake();
    const payloads = new PayloadStoreFake();
    const regionId = "law-contour-raise";
    const emission: RunEmission = {
      store,
      payloads,
      regionId,
      coordinate: { templateHash: "th-contour", ordinalPath: [0], regionEpoch: "e0" },
      onCrossing: (ev) => {
        lifecycle.push({ phase: ev.phase, op: ev.op, idOrd: ev.id.ordinalPath.at(-1) ?? -1 });
      },
    };

    // 1. Throw emits raised:true mint + reject lifecycle event (no resolve)
    await expect(execState(`(fail-native 1)`, { capabilities: [cap], emission })).rejects.toThrow("contour-boom");
    expect(lifecycle).toEqual([
      { phase: "start", op: "fail-native", idOrd: 0 },
      { phase: "reject", op: "fail-native", idOrd: 0 },
    ]);
    const raiseMints = (await store.readStream(regionId)).filter((r) => r.kind === "mint");
    expect(raiseMints).toHaveLength(1);
    const raisePayload = await payloads.get(raiseMints[0]!.payloadHash);
    expect(raisePayload?.raised).toBe(true);
    expect(String(raisePayload?.value)).toContain("contour-boom");

    // 2. Async contour calls claim mintId in call-start order even when 2nd finishes first
    const storeAsync = new ProvenanceStoreFake();
    const payloadsAsync = new PayloadStoreFake();
    const asyncEvents: { phase: string; idOrd: number }[] = [];
    const env = await freshEnv();
    await applyCapability(env, [cap]);
    const asyncProc = env.get("slow-fast-native") as ANativeProcedure;
    const asyncRunCtx = new RunContext({
      eagerStamps: true,
      emission: {
        store: storeAsync,
        payloads: payloadsAsync,
        regionId: "law-contour-async-order",
        coordinate: { templateHash: "th-async", ordinalPath: [0], regionEpoch: "e0" },
        onCrossing: (ev) => {
          asyncEvents.push({ phase: ev.phase, idOrd: ev.id.ordinalPath.at(-1) ?? -1 });
        },
      },
    });
    const ctx1 = makeCallCtx(asyncRunCtx);
    const ctx2 = makeCallCtx(asyncRunCtx);
    const pSlow = Promise.resolve(asyncProc[tf("apply")]([new AExact(25)], ctx1));
    const pFast = Promise.resolve(asyncProc[tf("apply")]([new AExact(1)], ctx2));
    await Promise.all([pSlow, pFast]);
    const starts = asyncEvents.filter((e) => e.phase === "start").map((e) => e.idOrd);
    const resolves = asyncEvents.filter((e) => e.phase === "resolve").map((e) => e.idOrd);
    expect(starts).toEqual([0, 1]);
    expect(resolves).toEqual([1, 0]);

    // 3. output: [z.symbol] playback preserves interned symbol vs #: gensym
    const sigma = new SigmaStore();
    const symRegion = "law-contour-symbol-pb";
    const symCode = `(list (sym-native 'interned) (sym-native 'gensym))`;
    const liveSym = await resumeExec({ source: symCode, sigma, regionId: symRegion, capabilities: [cap] });
    const replaySym = await resumeExec({ source: symCode, sigma, regionId: symRegion, capabilities: [cap] });
    expect(replaySym.switchedToLive).toBe(false);
    expect(replaySym.replayedCount).toBe(2);
    const pairList = (res: Awaited<ReturnType<typeof resumeExec>>): [ASymbol, ASymbol] => {
      const car = (res.boxed as { car: ASymbol; cdr: { car: ASymbol } }).car;
      const cadr = (res.boxed as { car: ASymbol; cdr: { car: ASymbol } }).cdr.car;
      return [car, cadr];
    };
    const [liveInterned, liveGensym] = pairList(liveSym);
    const [pbInterned, pbGensym] = pairList(replaySym);
    expect(liveInterned.is_gensym()).toBe(false);
    expect(liveGensym.is_gensym()).toBe(true);
    expect(pbInterned.is_gensym()).toBe(false);
    expect(pbInterned.valueOf()).toBe("interned-sym");
    expect(pbGensym.is_gensym()).toBe(true);
  });

  it("unpiped multi-value symbol.native (outputOrigin: 'all-source') stamps both tuple elements on live and replays a 2-element [AValue, AValue] array", async () => {
    const captured: (readonly AValue[])[] = [];
    const cap = EnvCapability.define("law/native-multi-source", {
      symbols: (sym, sz) => ({
        "native-pair": sym.native`native-pair: unpiped 2-value contour source`(
          { input: [sz.schemeValue], output: [sz.schemeValue, z.schemeValue] },
          function (this: CallCtx, x) {
            return [x, new AExact(99)] as unknown as [SchemeValue, SchemeValue];
          },
        ),
        "capture-native-pair": sym.native`capture-native-pair: inspect multi-value array directly`(
          { input: [sz.schemeValue], output: [sz.pipe(sz.number)], effectful: false },
          function (this: CallCtx, v) {
            captured.push(v as unknown as readonly AValue[]);
            return new AExact(0);
          },
        ),
      }),
    });

    const sigma = new SigmaStore();
    const regionId = "law-native-multi-source";
    const callerTagged = new AExact(10, 1, new Set([777]));
    expect(captured).toHaveLength(0);

    // Direct live apply: both elements stamped with fresh pointProvenance (not caller's 777)
    const env = await freshEnv();
    await applyCapability(env, [cap]);
    const proc = env.get("native-pair") as ANativeProcedure;
    const runCtx = new RunContext({ eagerStamps: true });
    const { invocation } = invocationWithId(555);
    const directOut = (await withDynamicCallSite(runCtx, invocation, () =>
      proc[tf("apply")]([callerTagged], makeCallCtx(runCtx, invocation)),
    )) as unknown as readonly AValue[];
    expect(Array.isArray(directOut)).toBe(true);
    expect(directOut).toHaveLength(2);
    expect([...directOut[0]!.provenance].sort((a, b) => a - b)).toEqual([555, 777]);
    expect([...directOut[1]!.provenance]).toEqual([555]);

    // End-to-end record + playback via resumeExec
    const code = `(capture-native-pair (native-pair 10))`;
    await resumeExec({ source: code, sigma, regionId, capabilities: [cap] });
    const liveTuple = captured[0]!;
    expect(Array.isArray(liveTuple)).toBe(true);
    expect(liveTuple).toHaveLength(2);
    const liveIds0 = [...liveTuple[0]!.provenance];
    const liveIds1 = [...liveTuple[1]!.provenance];
    expect(liveIds0.length).toBeGreaterThan(0);
    expect(liveIds1).toEqual(liveIds0);

    const replayed = await resumeExec({ source: code, sigma, regionId, capabilities: [cap] });
    expect(replayed.switchedToLive).toBe(false);
    expect(replayed.replayedCount).toBe(1);
    const pbTuple = captured[1]!;
    expect(Array.isArray(pbTuple)).toBe(true);
    expect(pbTuple).toHaveLength(2);
    expect(Number(pbTuple[0]!.valueOf())).toBe(10);
    expect(Number(pbTuple[1]!.valueOf())).toBe(99);
    expect([...pbTuple[0]!.provenance]).toEqual(liveIds0);
    expect([...pbTuple[1]!.provenance]).toEqual(liveIds1);
  });

  it("capability symbol.define mints distinct non-colliding stampIds + matching #define spans under EvalTrace, exposes lineage helpers from provenance/index, and rejects un-awaited Promise opts on buildWireframe", async () => {
    expect(typeof provSurface.validateCallbackEffects).toBe("function");
    expect(typeof provSurface.isCallableEffectful).toBe("function");
    expect(typeof provSurface.isEffectfulExpr).toBe("function");
    expect(typeof provSurface.fullCone).toBe("function");
    expect(typeof provSurface.fieldCone).toBe("function");
    expect(typeof provSurface.countCone).toBe("function");

    const forms = await parse(`(+ 1 2)`);
    expect(() => buildWireframe(forms, Promise.resolve({}) as unknown as Parameters<typeof buildWireframe>[1])).toThrow(
      /await defaultWireframeBuildOptions/,
    );

    const cap = EnvCapability.define("law/define-distinct-stamps", {
      symbols: (sym, sz) => ({
        "fetch-a": sym.rosetta`fetch-a: source a`({ input: [sz.string], output: [sz.string] }, (s) => `a:${s}`),
        "norm-a": sym.rosetta`norm-a: pure source`(
          { input: [sz.string], output: [sz.string], effectful: false },
          (s) => `n:${s}`,
        ),
        "mk-rec": sym.rosetta`mk-rec: mixed dict`(
          {
            input: [sz.string, sz.number],
            output: [sz.dict({ code: sz.pipe(sz.string), qty: sz.number })],
            effectful: false,
          },
          (code, qty) => ({ code, qty }),
        ),
        "build-rec": sym.define`build-rec: define pipeline`(
          { input: [sz.string], output: [sz.dict({ code: sz.pipe(sz.string), qty: sz.number })] },
          `(lambda (k) (mk-rec (norm-a (fetch-a k)) 5))`,
        ),
      }),
    });

    const sigma = new SigmaStore();
    const regionId = "law-define-stamps";
    const trace = new EvalTrace();
    const res = await resumeExec({
      source: `(build-rec "x")`,
      sigma,
      regionId,
      capabilities: [cap],
      tap: trace,
    });
    const mints = await sigma.readMintsByCoordinate(regionId);
    expect(mints).toHaveLength(3);
    const stampSets = mints.map((m) => m.payload.stampIds[0]!);
    expect(new Set(stampSets).size).toBe(3);
    for (const m of mints) {
      expect(m.record.site).toContain("law/define-distinct-stamps#build-rec:");
    }
    const codeVal = (res.boxed as ADict).get("code") as AValue;
    const qtyVal = (res.boxed as ADict).get("qty") as AValue;
    expect([...codeVal.provenance]).not.toEqual([...qtyVal.provenance]);
  });
});
