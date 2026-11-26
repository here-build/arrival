/**
 * Wave 2 Law Suite — Structural Coordinates, Zero-Tap Live Emission, Completion-Schedule
 * Invariance, q16 Hack Retirement, and Unified Storage Σ Two-Policy Semantics
 * (`packages/arrival/docs/PLATONIC_UNIFICATION.md` Wave 2 + `execution.md §11`).
 */
import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { inferenceEnv } from "../../env/inference-env.js";
import { Resolver } from "../../eval/Resolver.js";
import { parseProgram } from "../../eval/exec-phases.js";
import { expandProgram } from "../../eval/expand-program.js";
import { ensureInferenceEnvPopulated, execStateOverFrame } from "../../eval/generator-exec.js";
import { flushEmission } from "../../eval/provenance-hooks.js";
import { toJS } from "../../membrane/rosetta.js";
import { baseNamePredicate } from "../../provenance/base-names.js";
import { classifierFromEnv } from "../../provenance/lineage-classifier-from-env.js";
import { FrozenMints, replayGraphEgress, replayProgramWithPlayback } from "../../provenance/replay.js";
import { compareOrdinalPaths } from "../../provenance/store/ids.js";
import type { MintRecord } from "../../provenance/store/records.js";
import { SigmaStore } from "../../provenance/store/sigma.js";
import { EvalTrace } from "../../provenance/trace.js";
import { buildWireframe } from "../../provenance/wireframe/builder.js";
import type { CallCtx } from "../../run/CallCtx.js";
import { burst, type EffectLog } from "../../run/effect-log.js";
import { runCacheKey, type RunCache } from "../../run/run-cache.js";
import { CONSTANT_CTX, type RunEmission } from "../../run/RunContext.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { AValue } from "../../values/primitives/AValue.js";
import { applyCapability, freshEnv } from "../_fresh-env.js";
import { CompletionScheduler, recordRun } from "../provenance/q16-harness.js";

type WireframeBuildOpts = Parameters<typeof buildWireframe>[1];

interface NormalizedMint {
  readonly ordinalPath: readonly number[];
  readonly op: string | undefined;
  readonly site: string | undefined;
  readonly siteId: string | undefined;
  readonly argsHash: string | undefined;
  readonly value: unknown;
  readonly raised: true | undefined;
}

async function normalizedMints(sigma: SigmaStore, regionId: string): Promise<readonly NormalizedMint[]> {
  const entries = await sigma.readMintsByCoordinate(regionId);
  return entries.map(({ record, payload }) => ({
    ordinalPath: record.id.ordinalPath,
    op: record.op,
    site: record.site,
    siteId: record.siteId,
    argsHash: record.argsHash,
    value: payload.value,
    raised: payload.raised,
  }));
}

async function prepareSigmaRun(opts: {
  readonly cap: EnvCapability;
  readonly code: string;
  readonly sigma: SigmaStore;
  readonly regionId: string;
  readonly tap?: EvalTrace;
  readonly silent?: boolean;
  readonly cache?: RunCache;
  readonly effects?: EffectLog;
}): Promise<{
  readonly egress: unknown;
  readonly boxed: unknown;
  readonly wireframeOpts: WireframeBuildOpts;
  readonly built: ReturnType<typeof buildWireframe>;
  readonly stream: Awaited<ReturnType<SigmaStore["provenance"]["readStream"]>>;
}> {
  await ensureInferenceEnvPopulated();
  const env = await freshEnv();
  await applyCapability(env, [opts.cap]);
  const wireframeOpts: WireframeBuildOpts = {
    classifier: classifierFromEnv(env),
    isBaseName: baseNamePredicate(inferenceEnv),
  };
  const parsed = await parseProgram(opts.code);
  const expanded = await expandProgram(parsed, new Resolver(env), CONSTANT_CTX);
  const built = buildWireframe(expanded.forms, wireframeOpts);
  const emission: RunEmission = opts.sigma.emissionFor(
    opts.regionId,
    { templateHash: "wave2-law", ordinalPath: [0], regionEpoch: "e0" },
    built.closureSites,
  );
  const state = await execStateOverFrame(opts.code, {
    env,
    program: expanded,
    emission,
    ...(opts.tap === undefined ? {} : { tap: opts.tap }),
    ...(opts.silent === undefined ? {} : { silent: opts.silent }),
    ...(opts.cache === undefined ? {} : { cache: opts.cache }),
    ...(opts.effects === undefined ? {} : { effects: opts.effects }),
  });
  await flushEmission(emission);
  const boxed = state.values.at(-1);
  const stream = await opts.sigma.provenance.readStream(opts.regionId);
  return { egress: boxed === undefined ? undefined : toJS(boxed), boxed, wireframeOpts, built, stream };
}

describe("Wave 2 — Zero-tap live emission, scheduling-invariant coordinates, q16 retirement & Σ store", () => {
  it("1. emits enriched MintRecords for source, sink, pipe(0), raising port, gensym, and respects silent: true without EvalTrace", async () => {
    const emitted: string[] = [];
    let fetchCount = 0;
    const cap = EnvCapability.define("test/wave2-zero-tap", {
      symbols: (symbol, z) => ({
        "fetch-item": symbol.rosetta`fetch-item: test source`(
          { input: [z.number], output: [z.number], provenance: "source" },
          async function (this: CallCtx, n: number) {
            fetchCount += 1;
            return n * 10 + fetchCount;
          },
        ),
        "emit!": symbol.rosetta`emit!: test sink`(
          { input: [z.string], output: [z.undefinedResult], provenance: "sink" },
          async function (this: CallCtx, msg: string) {
            emitted.push(msg);
            return undefined;
          },
        ),
        fmt: symbol.rosetta`fmt: pure forwarding pipe`(
          { input: [z.number], output: [z.string], provenance: "pipe" },
          async function (this: CallCtx, n: number) {
            return `val:${n}`;
          },
        ),
        "fail-port": symbol.rosetta`fail-port: raising source`(
          { input: [z.string], output: [z.number], provenance: "source" },
          async function (this: CallCtx, _tag: string) {
            throw new Error("boom");
          },
        ),
      }),
    });

    // (a) source + pipe + boxed stamp propagation under tap: undefined
    const sigmaA = new SigmaStore();
    const resA = await prepareSigmaRun({
      cap,
      code: `(let ((x (fetch-item 3))) (fmt x))`,
      sigma: sigmaA,
      regionId: "r-source-pipe",
    });
    expect(resA.egress).toBe("val:31");
    expect(resA.boxed).toBeInstanceOf(AValue);
    const forwardedStamps = [...(resA.boxed as AValue).provenance];
    expect(forwardedStamps.length).toBeGreaterThan(0);

    const mintsA = await sigmaA.readMintsByCoordinate("r-source-pipe");
    expect(mintsA).toHaveLength(1);
    const mFetch = mintsA[0]!;
    expect(mFetch.record.op).toBe("fetch-item");
    expect(mFetch.record.site).toBeDefined();
    expect(mFetch.record.siteId).toBeDefined();
    expect(mFetch.record.argsHash).toBe(runCacheKey("fetch-item", [3]));
    expect(mFetch.payload.value).toBe(31);
    expect(mFetch.payload.stampIds).toEqual(forwardedStamps);

    // (b) sink emits MintRecord with op/site/siteId/argsHash
    const sigmaSink = new SigmaStore();
    await prepareSigmaRun({
      cap,
      code: `(emit! "hello")`,
      sigma: sigmaSink,
      regionId: "r-sink",
    });
    expect(emitted).toEqual(["hello"]);
    const mintsSink = await sigmaSink.readMintsByCoordinate("r-sink");
    expect(mintsSink).toHaveLength(1);
    expect(mintsSink[0]!.record.op).toBe("emit!");
    expect(mintsSink[0]!.record.site).toBeDefined();
    expect(mintsSink[0]!.record.siteId).toBeDefined();
    expect(mintsSink[0]!.record.argsHash).toBe(runCacheKey("emit!", ["hello"]));

    // (c) host-raising port caught by guard emits raised: true MintRecord
    const sigmaFail = new SigmaStore();
    const resFail = await prepareSigmaRun({
      cap,
      code: `(guard (e (#t 'caught)) (fail-port "x"))`,
      sigma: sigmaFail,
      regionId: "r-fail",
    });
    expect(resFail.egress).toBe("caught");
    const mintsFail = await sigmaFail.readMintsByCoordinate("r-fail");
    expect(mintsFail).toHaveLength(1);
    expect(mintsFail[0]!.record.op).toBe("fail-port");
    expect(mintsFail[0]!.record.argsHash).toBe(runCacheKey("fail-port", ["x"]));
    expect(mintsFail[0]!.payload.raised).toBe(true);
    expect(String(mintsFail[0]!.payload.value)).toContain("boom");

    // (d) (gensym "g") emits MintRecord and attaches provenance stamp without EvalTrace
    const sigmaSym = new SigmaStore();
    const resSym = await prepareSigmaRun({
      cap,
      code: `(gensym "g")`,
      sigma: sigmaSym,
      regionId: "r-gensym",
    });
    expect(resSym.boxed).toBeInstanceOf(ASymbol);
    const symBoxed = resSym.boxed as ASymbol;
    expect(symBoxed.provenance.size).toBe(1);
    const mintsSym = await sigmaSym.readMintsByCoordinate("r-gensym");
    expect(mintsSym).toHaveLength(1);
    expect(mintsSym[0]!.record.op).toBe("gensym");
    expect(mintsSym[0]!.record.site).toBeDefined();
    expect(mintsSym[0]!.record.siteId).toBeDefined();
    expect(mintsSym[0]!.record.argsHash).toBe(runCacheKey("gensym", ["g"]));
    expect(mintsSym[0]!.payload.stampIds).toEqual([...symBoxed.provenance]);
    expect(mintsSym[0]!.payload.value).toBe(symBoxed.toString());

    // (e) silent: true suppresses all MintRecords and track records while executing normally
    const sigmaSilent = new SigmaStore();
    const resSilent = await prepareSigmaRun({
      cap,
      code: `(begin (emit! "quiet") (+ (fetch-item 4) 1))`,
      sigma: sigmaSilent,
      regionId: "r-silent",
      silent: true,
    });
    expect(resSilent.egress).toBe(43);
    expect(emitted).toEqual(["hello", "quiet"]);
    expect(resSilent.stream).toHaveLength(0);
  });

  it("2. maintains exact stream and egress parity between EvalTrace and tap: undefined on multi-crossing programs", async () => {
    const logs: string[] = [];
    const cap = EnvCapability.define("test/wave2-tap-parity", {
      symbols: (symbol, z) => ({
        "fetch-item": symbol.rosetta`fetch-item: deterministic source`(
          { input: [z.number], output: [z.number], provenance: "source" },
          async function (this: CallCtx, n: number) {
            return n * 100;
          },
        ),
        fmt: symbol.rosetta`fmt: pure pipe`(
          { input: [z.number], output: [z.string], provenance: "pipe" },
          async function (this: CallCtx, n: number) {
            return `#${n}`;
          },
        ),
        "emit!": symbol.rosetta`emit!: deterministic sink`(
          { input: [z.string], output: [z.undefinedResult], provenance: "sink" },
          async function (this: CallCtx, s: string) {
            logs.push(s);
            return undefined;
          },
        ),
      }),
    });

    const code = `
      (let* ((items (map (lambda (x) (fetch-item x)) (list 1 2 3)))
             (g (symbol->string (gensym "tag"))))
        (emit! (fmt (car items)))
        (list items g))
    `;

    const sigmaWithTap = new SigmaStore();
    const sigmaZeroTap = new SigmaStore();

    const withTap = await prepareSigmaRun({
      cap,
      code,
      sigma: sigmaWithTap,
      regionId: "tap-on",
      tap: new EvalTrace(),
    });
    const zeroTap = await prepareSigmaRun({
      cap,
      code,
      sigma: sigmaZeroTap,
      regionId: "tap-off",
    });

    // Same structural values (gensym string differs per call by design, compare structure cleanly)
    const withTapEgress = withTap.egress as [number[], string];
    const zeroTapEgress = zeroTap.egress as [number[], string];
    expect(zeroTapEgress[0]).toEqual(withTapEgress[0]);
    expect(typeof zeroTapEgress[1]).toBe("string");

    const mintsTap = await normalizedMints(sigmaWithTap, "tap-on");
    const mintsZero = await normalizedMints(sigmaZeroTap, "tap-off");
    expect(mintsZero).toHaveLength(mintsTap.length);
    for (let i = 0; i < mintsTap.length; i++) {
      const a = mintsTap[i]!;
      const b = mintsZero[i]!;
      expect(b.ordinalPath).toEqual(a.ordinalPath);
      expect(b.op).toBe(a.op);
      expect(b.site).toBe(a.site);
      expect(b.siteId).toBe(a.siteId);
      expect(b.argsHash).toBe(a.argsHash);
      if (a.op !== "gensym") {
        expect(b.value).toEqual(a.value);
      }
    }
    expect(logs).toEqual(["#100", "#100"]);
  });

  describe("3. guarantees scheduling-invariant structural coordinates and two-driver replay across CompletionScheduler", () => {
    const SCHEDULES: readonly [string, () => CompletionScheduler][] = [
      ["forward", () => CompletionScheduler.forward()],
      ["reverse", () => CompletionScheduler.reverse()],
      ...[1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map((seed): [string, () => CompletionScheduler] => [
        `seeded(${seed})`,
        () => CompletionScheduler.seeded(seed),
      ]),
    ];

    const CONCURRENT_SHAPES: readonly { readonly name: string; readonly code: string }[] = [
      {
        name: "concurrent-map-lambda",
        code: `(map (lambda (x) (+ (fetch-item x) 1)) (list 1 2 3 4))`,
      },
      {
        name: "nested-map",
        code: `(map (lambda (row) (map (lambda (x) (fetch-item x)) row)) (list (list 1 2) (list 3 4)))`,
      },
      {
        name: "closure-in-map",
        code: `(let ((h (lambda (k) (* (fetch-item k) 10)))) (map (lambda (x) (+ (h x) (fetch-item (+ x 10)))) (list 1 2 3)))`,
      },
      {
        name: "direct-port-map",
        code: `(map fetch-item (list 1 2 3 4))`,
      },
      {
        name: "async-reduce-in-map",
        code: `(map (lambda (xs) (reduce (lambda (x acc) (+ acc (fetch-item x))) 0 xs)) (list (list 1 2) (list 3 4)))`,
      },
    ];

    it.each(CONCURRENT_SHAPES)(
      "$name keeps identical sorted coordinates across forward/reverse/10-seeded schedules and replays via both drivers",
      async ({ code }) => {
        let baseline: readonly NormalizedMint[] | undefined;
        let baselineEgress: unknown;
        let forwardArrival: readonly (readonly number[])[] | undefined;
        let reverseArrival: readonly (readonly number[])[] | undefined;

        for (const [schedName, mkSched] of SCHEDULES) {
          const scheduler = mkSched();
          const cap = EnvCapability.define(`test/wave2-sched-${schedName}`, {
            symbols: (symbol, z) => ({
              "fetch-item": symbol.rosetta`fetch-item: scheduled async source`(
                { input: [z.number], output: [z.number], provenance: "source" },
                async function (this: CallCtx, n: number) {
                  await scheduler.admit("fetch-item");
                  return n * 100;
                },
              ),
            }),
          });
          const sigma = new SigmaStore();
          const regionId = `sched-${schedName}`;
          const run = await prepareSigmaRun({ cap, code, sigma, regionId });

          const rawArrival = run.stream
            .filter((r): r is MintRecord => r.kind === "mint" && r.op === "fetch-item")
            .map((r) => r.id.ordinalPath);
          if (schedName === "forward") forwardArrival = rawArrival;
          if (schedName === "reverse") reverseArrival = rawArrival;

          const sorted = await normalizedMints(sigma, regionId);
          if (baseline === undefined) {
            baseline = sorted;
            baselineEgress = run.egress;
          } else {
            expect(run.egress).toEqual(baselineEgress);
            expect(sorted).toEqual(baseline);
          }

          // Driver 1: Wireframe graph replay from SigmaStore
          const frozen = await FrozenMints.fromStore(sigma.provenance, sigma.payloads, regionId);
          const graphReplay = await replayGraphEgress({ program: run.built, frozen });
          expect(graphReplay.value).toEqual(run.egress);

          // Driver 2: Whole-program playback from SigmaStore.toPlayback
          const playback = await sigma.toPlayback(regionId);
          const progReplay = await replayProgramWithPlayback({
            source: code,
            playback,
            wireframe: run.wireframeOpts,
          });
          expect(progReplay.value).toEqual(run.egress);
        }

        // Prove reverse completion actually reordered stream arrival relative to forward completion
        expect(reverseArrival).not.toEqual(forwardArrival);
        // Check sorted paths are strictly ordered
        for (let i = 1; i < baseline!.length; i++) {
          expect(compareOrdinalPaths(baseline![i - 1]!.ordinalPath, baseline![i]!.ordinalPath)).toBeLessThan(0);
        }
      },
    );

    it("reproduces stateful completion-order-dependent values accurately under reverse & seeded schedules", async () => {
      const code = CONCURRENT_SHAPES[4]!.code;
      for (const scheduler of [CompletionScheduler.reverse(), CompletionScheduler.seeded(7)]) {
        let counter = 0;
        const cap = EnvCapability.define("test/wave2-stateful-sched", {
          symbols: (symbol, z) => ({
            "fetch-item": symbol.rosetta`fetch-item: stateful source`(
              { input: [z.number], output: [z.number], provenance: "source" },
              async function (this: CallCtx, n: number) {
                await scheduler.admit("fetch-item");
                counter += 1;
                return n * 10 + counter;
              },
            ),
          }),
        });
        const sigma = new SigmaStore();
        const regionId = "stateful-sched";
        const run = await prepareSigmaRun({ cap, code, sigma, regionId });

        const frozen = await FrozenMints.fromStore(sigma.provenance, sigma.payloads, regionId);
        expect((await replayGraphEgress({ program: run.built, frozen })).value).toEqual(run.egress);

        const playback = await sigma.toPlayback(regionId);
        expect(
          (await replayProgramWithPlayback({ source: code, playback, wireframe: run.wireframeOpts })).value,
        ).toEqual(run.egress);
      }
    });
  });

  it("4. retires q16: hack in recordRun and enforces site-precise FrozenMints without cross-site borrowing", async () => {
    // (a) q16-harness emits real enriched MintRecords without "q16:" templateHash prefix
    const q16Run = await recordRun(inferenceEnv, `(+ (fetch-item 1) (fetch-item 2))`, { "fetch-item": "num" });
    expect(q16Run.mints).toHaveLength(2);
    for (const m of q16Run.mints) {
      expect(m.record.id.templateHash.startsWith("q16:")).toBe(false);
      expect(m.record.op).toBe("fetch-item");
      expect(m.record.site).toBeDefined();
      expect(m.record.siteId).toBeDefined();
      expect(m.record.argsHash).toBeDefined();
    }

    // (b) Duplicate same-line calls where the first call's value is dropped in begin
    let nextVal = 0;
    const dupCap = EnvCapability.define("test/wave2-site-precision", {
      symbols: (symbol, z) => ({
        "fetch-item": symbol.rosetta`fetch-item: incrementing source`(
          { input: [z.number], output: [z.number], provenance: "source" },
          async function (this: CallCtx, _n: number) {
            nextVal += 1;
            return nextVal * 100;
          },
        ),
      }),
    });

    const singleLineCode = `(begin (fetch-item 1) (+ (fetch-item 2) 10))`;
    const sigmaLine = new SigmaStore();
    const lineRun = await prepareSigmaRun({
      cap: dupCap,
      code: singleLineCode,
      sigma: sigmaLine,
      regionId: "same-line-drop",
    });
    expect(lineRun.egress).toBe(210);

    const lineFrozen = await FrozenMints.fromStore(sigmaLine.provenance, sigmaLine.payloads, "same-line-drop");
    expect((await replayGraphEgress({ program: lineRun.built, frozen: lineFrozen })).value).toBe(210);
    expect(
      (
        await replayProgramWithPlayback({
          source: singleLineCode,
          playback: await sigmaLine.toPlayback("same-line-drop"),
          wireframe: lineRun.wireframeOpts,
        })
      ).value,
    ).toBe(210);

    // (c) Macro-duplicated calls sharing the outer macro span — distinct structural SITE_IDs prevent FIFO shift
    nextVal = 0;
    const macroCode = `
      (define-syntax pair-ops
        (syntax-rules ()
          ((_ x) (begin (fetch-item x) (+ (fetch-item (+ x 1)) 10)))))
      (pair-ops 1)
    `;
    const sigmaMacro = new SigmaStore();
    const macroRun = await prepareSigmaRun({
      cap: dupCap,
      code: macroCode,
      sigma: sigmaMacro,
      regionId: "macro-dup-drop",
    });
    expect(macroRun.egress).toBe(210);

    const macroMints = await sigmaMacro.readMintsByCoordinate("macro-dup-drop");
    expect(macroMints).toHaveLength(2);
    expect(macroMints[0]!.record.siteId).toBeDefined();
    expect(macroMints[1]!.record.siteId).toBeDefined();
    expect(macroMints[0]!.record.siteId).not.toBe(macroMints[1]!.record.siteId);

    const macroFrozen = await FrozenMints.fromStore(sigmaMacro.provenance, sigmaMacro.payloads, "macro-dup-drop");
    expect((await replayGraphEgress({ program: macroRun.built, frozen: macroFrozen })).value).toBe(210);
    expect(
      (
        await replayProgramWithPlayback({
          source: macroCode,
          playback: await sigmaMacro.toPlayback("macro-dup-drop"),
          wireframe: macroRun.wireframeOpts,
        })
      ).value,
    ).toBe(210);
  });

  it("5. unifies Σ with Policy 1 coordinate history, Policy 2 TTL RunCache, EffectLog+burst, and determinism oracle", async () => {
    let viewCounter = 0;
    let rawCounter = 100;
    const sideEffects: string[] = [];
    let nowMs = 1000;
    const now = (): number => nowMs;

    const cap = EnvCapability.define("test/wave2-sigma", {
      symbols: (symbol, z) => ({
        "fetch-view": symbol.rosetta`fetch-view: cacheClass view source`(
          { input: [z.number], output: [z.number], provenance: "source", cacheClass: "view" },
          async function (this: CallCtx, _k: number) {
            viewCounter += 1;
            return viewCounter;
          },
        ),
        "fetch-raw": symbol.rosetta`fetch-raw: undeclared source`(
          { input: [z.number], output: [z.number], provenance: "source" },
          async function (this: CallCtx, _k: number) {
            rawCounter += 1;
            return rawCounter;
          },
        ),
        "write-out!": symbol.rosetta`write-out!: side effect sink`(
          { input: [z.string], output: [z.undefinedResult], provenance: "sink" },
          async function (this: CallCtx, tag: string) {
            sideEffects.push(tag);
            return undefined;
          },
        ),
      }),
    });

    const sigma = new SigmaStore();
    const regionId = "sigma-main";
    const code = `(begin (write-out! "k1") (list (fetch-view 5) (fetch-raw 7)))`;

    // Record at t = 1000 with both provenance emission and RunCache record view
    const recorded = await prepareSigmaRun({
      cap,
      code,
      sigma,
      regionId,
      cache: sigma.asRunCache("record", { now }),
    });
    expect(recorded.egress).toEqual([1, 101]);
    expect(sideEffects).toEqual(["k1"]);

    // Policy 2 within TTL (now = 1500, ttlMs = 1000): view hits, undeclared re-fires, sink skips tombstone
    nowMs = 1500;
    const hitRun = await prepareSigmaRun({
      cap,
      code,
      sigma,
      regionId: "sigma-cache-hit",
      cache: sigma.asRunCache("replay", { ttlMs: 1000, now }),
    });
    expect(hitRun.egress).toEqual([1, 102]);
    expect(viewCounter).toBe(1);
    expect(rawCounter).toBe(102);
    expect(sideEffects).toEqual(["k1"]);

    // Policy 2 expired past TTL (now = 2500, ttlMs = 1000): view misses and re-fires live impl
    nowMs = 2500;
    const expiredRun = await prepareSigmaRun({
      cap,
      code,
      sigma,
      regionId: "sigma-cache-expired",
      cache: sigma.asRunCache("replay", { ttlMs: 1000, now }),
    });
    expect(expiredRun.egress).toEqual([2, 103]);
    expect(viewCounter).toBe(2);

    // Policy 1 on the EXACT SAME sigma remains timeless and reproduces the t = 1000 run deterministically
    const viewEntry = await sigma.readByCoordinate(regionId, { op: "fetch-view", occurrence: 0 });
    expect(viewEntry?.payload.value).toBe(1);
    const rawEntry = await sigma.readByCoordinate(regionId, { op: "fetch-raw", occurrence: 0 });
    expect(rawEntry?.payload.value).toBe(101);

    const viewCounterBeforeReplay = viewCounter;
    const rawCounterBeforeReplay = rawCounter;
    const replayed = await replayProgramWithPlayback({
      source: code,
      playback: await sigma.toPlayback(regionId),
      wireframe: recorded.wireframeOpts,
    });
    expect(replayed.value).toEqual([1, 101]);
    expect(viewCounter).toBe(viewCounterBeforeReplay);
    expect(rawCounter).toBe(rawCounterBeforeReplay);
    expect(sideEffects).toEqual(["k1"]);

    // Effect Manifest view + burst drain in program order
    const effectRegion = "sigma-effects";
    const effectCode = `(begin (write-out! "first") (write-out! "second") 42)`;
    const gathered = await prepareSigmaRun({
      cap,
      code: effectCode,
      sigma,
      regionId: effectRegion,
      effects: sigma.asEffectLog(effectRegion),
    });
    expect(gathered.egress).toBe(42);
    expect(sideEffects).toEqual(["k1"]); // deferred: did not run live

    const effectLog = sigma.asEffectLog(effectRegion);
    expect(effectLog.entries.map((e) => [e.verbName, e.decodedArgs])).toEqual([
      ["write-out!", ["first"]],
      ["write-out!", ["second"]],
    ]);
    await burst(effectLog, (entry) => {
      sideEffects.push(String(entry.decodedArgs[0]));
    });
    expect(sideEffects).toEqual(["k1", "first", "second"]);

    // Policy 2 sink tombstones do NOT expire with ttlMs (prevents re-firing committed sinks),
    // while evicted view payloads surface as stubs (cache misses that re-invoke live views).
    nowMs = 10_000;
    const tombstoneRun = await prepareSigmaRun({
      cap,
      code: `(begin (write-out! "k1") (fetch-view 5))`,
      sigma,
      regionId: "sigma-tombstone-nonexpiry",
      cache: sigma.asRunCache("replay", { ttlMs: 1000, now }),
    });
    expect(tombstoneRun.egress).toBe(3);
    expect(sideEffects).toEqual(["k1", "first", "second"]);

    const freshViewRun = await prepareSigmaRun({
      cap,
      code: `(fetch-view 99)`,
      sigma,
      regionId: "sigma-view-stub-record",
      cache: sigma.asRunCache("record", { now }),
    });
    expect(freshViewRun.egress).toBe(4);
    const viewKey99 = runCacheKey("fetch-view", [99]);
    const hit99 = await sigma.readByArgsHash(viewKey99, { maxAgeMs: 60_000, now: nowMs });
    expect(hit99?.kind).toBe("value");
    if (hit99?.kind === "value") {
      await sigma.payloads.evict(hit99.payloadHash);
      expect((await sigma.payloads.get(hit99.payloadHash)).tier).toBe("stub");
    }
    expect(await sigma.readByArgsHash(viewKey99, { maxAgeMs: 60_000, now: nowMs })).toBeUndefined();
    const afterStubEvict = await prepareSigmaRun({
      cap,
      code: `(fetch-view 99)`,
      sigma,
      regionId: "sigma-view-stub-miss",
      cache: sigma.asRunCache("replay", { ttlMs: 60_000, now }),
    });
    expect(afterStubEvict.egress).toBe(5);

    // Determinism oracle via findMintsByArgsHash on non-deterministic identical-input calls
    const oracleRegion = "sigma-oracle";
    const oracleRun = await prepareSigmaRun({
      cap,
      code: `(list (fetch-raw 7) (fetch-raw 7))`,
      sigma,
      regionId: oracleRegion,
    });
    expect(oracleRun.egress).toEqual([104, 105]);
    const sameInputMints = await sigma.findMintsByArgsHash(oracleRegion, runCacheKey("fetch-raw", [7]));
    expect(sameInputMints.map((m) => m.payload.value)).toEqual([104, 105]);
  });
});
