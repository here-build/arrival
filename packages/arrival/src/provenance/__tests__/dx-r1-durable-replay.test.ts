import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { execState } from "../../eval/generator-exec.js";
import { flushEmission } from "../../eval/provenance-hooks.js";
import { type CallCtx } from "../../run/CallCtx.js";
import {
  burst,
  EvalTrace,
  MemoryEffectLog,
  recordIdKey,
  resumeExec,
  SigmaStore,
  snapshotTrace,
  type SigmaStoreSnapshot,
} from "../index.js";

describe("DX-R1 — Durable Replay, Rosetta Playback, SourceName & Provenance Exports", () => {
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
