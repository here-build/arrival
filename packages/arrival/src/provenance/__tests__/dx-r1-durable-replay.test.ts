import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { inferenceEnv } from "../../env/inference-env.js";
import { ensureInferenceEnvPopulated, execState } from "../../eval/generator-exec.js";
import { flushEmission } from "../../eval/provenance-hooks.js";
import { Resolver } from "../../eval/Resolver.js";
import { type CallCtx } from "../../run/CallCtx.js";
import { CONSTANT_CTX } from "../../run/RunContext.js";
import { ADict } from "../../values/primitives/ADict.js";
import { AValue } from "../../values/primitives/AValue.js";
import {
  buildWireframe,
  burst,
  EvalTrace,
  FrozenMints,
  MemoryEffectLog,
  parseProgram,
  recordIdKey,
  replayGraphEgress,
  resumeExec,
  SigmaStore,
  snapshotTrace,
  type SigmaStoreSnapshot,
} from "../index.js";
import { baseNamePredicate } from "../base-names.js";
import { classifierFromEnv } from "./_helpers/lineage-classifier-from-env.js";
import { expandProgram } from "../../eval/expand-program.js";
import { applyCapability, freshEnv } from "../../__tests__/_fresh-env.js";

describe("DX-R1 — Durable Replay, Rosetta Playback, SourceName & Provenance Exports", () => {
  it("1. replayed guarded rejection preserves provenance-point mark on resumeExec (trace.points() & snapshotTrace)", async () => {
    const sigma = new SigmaStore();
    const regionId = "dx-r1-guarded-reject";
    let failCalls = 0;
    const cap = EnvCapability.define("test/dx-r1-guard-reject", {
      symbols: (symbol, z) => ({
        "may-fail": symbol.rosetta`may-fail: rejecting source`(
          { input: [z.number], output: [z.number] },
          async function (this: CallCtx, n: number) {
            failCalls += 1;
            if (n === 2) throw new Error("transient-rejection");
            return n * 10;
          },
        ),
        "pause-gate": symbol.rosetta`pause-gate: pure pause trigger`(
          { input: [], output: [z.pipe(z.boolean)], effectful: false },
          function (this: CallCtx) {
            if (shouldPause) throw new Error("pause-mid-run");
            return true;
          },
        ),
      }),
    });

    let shouldPause = true;
    const code = `
      (let ((caught (guard (err (#t 'caught)) (may-fail 2))))
        (pause-gate)
        (list caught (may-fail 3)))
    `;

    const trace1 = new EvalTrace();
    await expect(resumeExec({ source: code, sigma, regionId, capabilities: [cap], tap: trace1 })).rejects.toThrow(
      /pause-mid-run/,
    );
    expect(failCalls).toBe(1);
    const livePoints = [...trace1.points()];
    expect(livePoints.some((p) => p.toolName === "may-fail" && p.invocation.state === "rejected")).toBe(true);

    // Replay guarded rejection under a fresh EvalTrace without invoking live may-fail(2)
    shouldPause = false;
    const trace2 = new EvalTrace();
    const resumed = await resumeExec({
      source: code,
      sigma,
      regionId,
      capabilities: [cap],
      tap: trace2,
      retryRaised: false,
    });
    expect(resumed.value).toEqual(["caught", 30]);
    expect(resumed.replayedCount).toBe(1);
    expect(resumed.liveCount).toBe(1);
    // Live may-fail was only called once more for (may-fail 3), NOT (may-fail 2)
    expect(failCalls).toBe(2);

    const replayPoints = [...trace2.points()];
    const rejectedPoint = replayPoints.find((p) => p.toolName === "may-fail" && p.invocation.state === "rejected");
    expect(rejectedPoint).toBeDefined();
    expect(rejectedPoint!.invocation.isProvenancePoint).toBe(true);

    const snap = snapshotTrace(trace2);
    const snapRejected = snap.invocations.find(
      (inv) => inv.isProvenancePoint && inv.state === "rejected" && inv.scope.startsWith("may-fail@"),
    );
    expect(snapRejected).toBeDefined();
  });

  it("2. retryRaised: true retries transient unguarded crashes while replaying completed crossings; default retryRaised: false replays stored error", async () => {
    const sigma = new SigmaStore();
    const regionId = "dx-r1-retry-raised";
    const calls: string[] = [];
    let failItem2 = true;

    const cap = EnvCapability.define("test/dx-r1-batch", {
      symbols: (symbol, z) => ({
        "process-item": symbol.rosetta`process-item: batch step`(
          { input: [z.number], output: [z.number] },
          async function (this: CallCtx, n: number) {
            calls.push(`item:${n}`);
            if (n === 2 && failItem2) {
              throw new Error("item-2-transient-down");
            }
            return n * 100;
          },
        ),
      }),
    });

    const source = `
      (let* ((a (process-item 1))
             (b (process-item 2))
             (c (process-item 3)))
        (list a b c))
    `;

    // Run 1: item 1 succeeds, item 2 crashes unguarded
    await expect(resumeExec({ source, sigma, regionId, capabilities: [cap] })).rejects.toThrow(/item-2-transient-down/);
    expect(calls).toEqual(["item:1", "item:2"]);

    // Run 2 with default retryRaised: false -> replays item 1 and replays stored error for item 2 WITHOUT calling impl
    calls.length = 0;
    failItem2 = false;
    await expect(resumeExec({ source, sigma, regionId, capabilities: [cap] })).rejects.toThrow(/item-2-transient-down/);
    expect(calls).toEqual([]);

    // Run 3 with retryRaised: true -> replays item 1 without calling impl, retries item 2 live and executes item 3 live
    const recovered = await resumeExec({
      source,
      sigma,
      regionId,
      capabilities: [cap],
      retryRaised: true,
    });
    expect(calls).toEqual(["item:2", "item:3"]);
    expect(recovered.replayedCount).toBe(1);
    expect(recovered.liveCount).toBe(2);
    expect(recovered.switchedToLive).toBe(true);
    expect(recovered.value).toEqual([100, 200, 300]);

    // Run 4 with default retryRaised: false -> 100% deterministic replay with zero live calls
    calls.length = 0;
    const replayedAll = await resumeExec({ source, sigma, regionId, capabilities: [cap] });
    expect(calls).toEqual([]);
    expect(replayedAll.replayedCount).toBe(3);
    expect(replayedAll.liveCount).toBe(0);
    expect(replayedAll.switchedToLive).toBe(false);
    expect(replayedAll.value).toEqual([100, 200, 300]);

    // Parallel map mid-batch crash: succeeded branches replay, raised branch retries under retryRaised: true
    const mapSigma = new SigmaStore();
    const mapRegion = "dx-r1-map-retry";
    const mapCalls: string[] = [];
    let failBranch2 = true;
    let settledOthers = 0;
    let releaseBranch2: (() => void) | undefined;
    const waitOthers = new Promise<void>((resolve) => {
      releaseBranch2 = resolve;
    });
    const mapCap = EnvCapability.define("test/dx-r1-map-batch", {
      symbols: (symbol, z) => ({
        "process-branch": symbol.rosetta`process-branch: batch branch`(
          { input: [z.number], output: [z.number] },
          async function (this: CallCtx, n: number) {
            mapCalls.push(`branch:${n}`);
            if (n === 2 && failBranch2) {
              await waitOthers;
              throw new Error("branch-2-down");
            }
            if (n === 1 || n === 3) {
              settledOthers += 1;
              if (settledOthers === 2) releaseBranch2?.();
            }
            return n * 10;
          },
        ),
      }),
    });
    const mapSource = `(map (lambda (x) (process-branch x)) (list 1 2 3))`;
    await expect(
      resumeExec({ source: mapSource, sigma: mapSigma, regionId: mapRegion, capabilities: [mapCap] }),
    ).rejects.toThrow(/branch-2-down/);
    expect(mapCalls).toContain("branch:1");
    expect(mapCalls).toContain("branch:2");

    mapCalls.length = 0;
    failBranch2 = false;
    const mapRecovered = await resumeExec({
      source: mapSource,
      sigma: mapSigma,
      regionId: mapRegion,
      capabilities: [mapCap],
      retryRaised: true,
    });
    expect(mapCalls).toEqual(["branch:2"]);
    expect(mapRecovered.replayedCount).toBe(2);
    expect(mapRecovered.liveCount).toBe(1);
    expect(mapRecovered.value).toEqual([10, 20, 30]);
  });

  it("3. sourceName preserves filename spans across resumeExec", async () => {
    const sigma = new SigmaStore();
    const regionId = "dx-r1-source-name";
    const cap = EnvCapability.define("test/dx-r1-sourcename", {
      symbols: (symbol, z) => ({
        "read-val": symbol.rosetta`read-val: source`(
          { input: [z.number], output: [z.number] },
          async function (this: CallCtx, n: number) {
            return n + 1;
          },
        ),
      }),
    });

    const trace = new EvalTrace();
    const res = await resumeExec({
      source: `(read-val 41)`,
      sourceName: "workflow.scm",
      sigma,
      regionId,
      capabilities: [cap],
      tap: trace,
    });
    expect(res.value).toBe(42);

    const mints = await sigma.readMintsByCoordinate(regionId);
    expect(mints).toHaveLength(1);
    expect(mints[0]!.record.site).toContain("workflow.scm:");
    expect(mints[0]!.record.rootSite).toContain("workflow.scm:");

    const point = [...trace.points()][0];
    expect(point?.invocation.node.location?.source).toBe("workflow.scm");
  });

  it("4. replayGraphEgress on mixed z.pipe z.dict preserves distinct piped vs fresh provenance on ADict fields", async () => {
    await ensureInferenceEnvPopulated();
    const sigma = new SigmaStore();
    const regionId = "dx-r1-mixed-dict";

    const cap = EnvCapability.define("test/dx-r1-mixed-dict", {
      symbols: (symbol, z) => ({
        "fetch-seed": symbol.rosetta`fetch-seed: initial string source`(
          { input: [], output: [z.string] },
          async function (this: CallCtx) {
            return "hello";
          },
        ),
        "enrich-dict": symbol.rosetta`enrich-dict: mixed dict source`(
          { input: [z.string], output: [z.dict({ piped: z.pipe(z.string), fresh: z.number })] },
          async function (this: CallCtx, s: string) {
            return { piped: s, fresh: s.length };
          },
        ),
      }),
    });

    const code = `(let ((seed (fetch-seed))) (enrich-dict seed))`;
    const env = await freshEnv();
    await applyCapability(env, [cap]);
    const wfOpts = {
      classifier: classifierFromEnv(env),
      isBaseName: baseNamePredicate(inferenceEnv),
    };
    const parsed = await parseProgram(code);
    const expanded = await expandProgram(parsed, new Resolver(env), CONSTANT_CTX);
    const program = buildWireframe(expanded.forms, wfOpts);

    const liveRes = await resumeExec({
      source: code,
      sigma,
      regionId,
      capabilities: [cap],
      wireframe: wfOpts,
    });
    expect(liveRes.boxed).toBeInstanceOf(ADict);
    const liveDict = liveRes.boxed as ADict;
    const livePipedProv = [...(liveDict.get("piped") as AValue).provenance].toSorted((a, b) => a - b);
    const liveFreshProv = [...(liveDict.get("fresh") as AValue).provenance].toSorted((a, b) => a - b);
    expect(livePipedProv.length).toBeGreaterThan(0);
    expect(liveFreshProv.length).toBeGreaterThan(0);
    expect(livePipedProv).not.toEqual(liveFreshProv);

    const records = await sigma.provenance.readStream(regionId);
    const frozen = await FrozenMints.fromRecords(records, sigma.payloads, [0]);
    const replayed = await replayGraphEgress({
      program,
      frozen,
      basePacks: [cap],
    });
    expect(replayed.value).toEqual({ piped: "hello", fresh: 5 });
    expect(replayed.boxed).toBeInstanceOf(ADict);
    const replayedDict = replayed.boxed as ADict;
    const replayedPipedProv = [...(replayedDict.get("piped") as AValue).provenance].toSorted((a, b) => a - b);
    const replayedFreshProv = [...(replayedDict.get("fresh") as AValue).provenance].toSorted((a, b) => a - b);
    expect(replayedPipedProv).toEqual(livePipedProv);
    expect(replayedFreshProv).toEqual(liveFreshProv);
  });

  it("5. SigmaStore exportSnapshot -> JSON round-trip -> fromSnapshot preserves records, payloads, checkpoints & argsIndex", async () => {
    const sigma = new SigmaStore();
    const regionId = "dx-r1-snapshot";
    const cap = EnvCapability.define("test/dx-r1-snap", {
      symbols: (symbol, z) => ({
        "cached-view": symbol.rosetta`cached-view: cacheable view`(
          { input: [z.number], output: [z.number], cacheClass: "view" },
          async function (this: CallCtx, n: number) {
            return n * 7;
          },
        ),
        "sink-effect!": symbol.rosetta`sink-effect!: sink effect`(
          { input: [z.string], output: [] },
          async function (this: CallCtx) {
            return undefined;
          },
        ),
      }),
    });

    const emission = sigma.emissionFor(regionId, { templateHash: "th-snap", ordinalPath: [0], regionEpoch: "e0" });
    const runCache = sigma.asRunCache("record", { now: () => 1000 });
    await execState(`(begin (cached-view 6) (sink-effect! "done"))`, {
      capabilities: [cap],
      emission,
      cache: runCache,
    });
    await flushEmission(emission);

    await sigma.putCheckpoint(
      regionId,
      { ordinalPath: [0, 0], demand: "value", stepIndex: 0 },
      { value: { step: 0, total: 42 }, stampIds: [1] },
    );

    const rawSnapshot: SigmaStoreSnapshot = await sigma.exportSnapshot();
    const wireText = JSON.stringify(rawSnapshot);
    const roundTripped = JSON.parse(wireText) as SigmaStoreSnapshot;
    const restored = await SigmaStore.fromSnapshot(roundTripped);

    // Coordinate records & payloads survive
    const origMints = await sigma.readMintsByCoordinate(regionId);
    const restoredMints = await restored.readMintsByCoordinate(regionId);
    expect(restoredMints).toEqual(origMints);

    // Checkpoints survive
    const ckpt = await restored.getCheckpoint(regionId, { ordinalPath: [0, 0], demand: "value", stepIndex: 0 });
    expect(ckpt?.payload).toEqual({ value: { step: 0, total: 42 }, stampIds: [1], retention: "standard" });

    // argsIndex (both value and effect tombstones) survives
    const restoredCache = restored.asRunCache("replay", { ttlMs: 5000, now: () => 2000 });
    const hitView = await restoredCache.get(`cached-view:[6]`);
    // Also verify readByArgsHash directly for any populated argsIndex keys
    expect(rawSnapshot.argsIndex.length).toBeGreaterThanOrEqual(2);
    for (const entry of rawSnapshot.argsIndex) {
      const hit = await restored.readByArgsHash(entry.argsHash, { maxAgeMs: 5000, now: 2000 });
      expect(hit?.kind).toBe(entry.kind);
      if (entry.kind === "value" && hit?.kind === "value") {
        expect(hit.value).toBe(42);
      }
    }
    void hitView;

    // Subsequent emission on restored store allocates strictly higher monotonic seq
    const nextSeq = await restored.provenance.allocateSeq(regionId);
    const maxOrigSeq = Math.max(...origMints.map((m) => m.record.seq));
    expect(nextSeq).toBeGreaterThan(maxOrigSeq);
  });

  it("6. exports MemoryEffectLog, burst, recordIdKey, and SigmaStoreSnapshot from @here.build/arrival/provenance", async () => {
    const log = new MemoryEffectLog();
    const fired: string[] = [];
    log.enqueue({ verbName: "notify!", decodedArgs: ["hi"] });
    await burst(log, (entry) => {
      fired.push(`${entry.verbName}:${String(entry.decodedArgs[0])}`);
    });
    expect(fired).toEqual(["notify!:hi"]);

    const keyA = recordIdKey({ templateHash: "t1", regionEpoch: "e0", ordinalPath: [0, 1] });
    const keyB = recordIdKey({ templateHash: "t1", regionEpoch: "e0", ordinalPath: [0, 2] });
    expect(keyA).not.toBe(keyB);
  });
});
