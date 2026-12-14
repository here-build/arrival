import { beforeAll, describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { ReplayDivergenceError } from "../../errors.js";
import { ensureInferenceEnvPopulated } from "../../eval/generator-exec.js";
import { type CallCtx } from "../../run/CallCtx.js";
import { burst, MemoryEffectLog, resumeExec, SigmaStore, type SigmaStoreSnapshot } from "../index.js";

describe("DX-R2 Fix 1 — Guard/ReplayDivergence, Caught-vs-Uncaught retryRaised, Deferred Sinks & Promise Snapshots", () => {
  beforeAll(async () => {
    await ensureInferenceEnvPopulated();
  }, 30_000);

  it("1. guard, try, and with-exception-handler do NOT catch ReplayDivergenceError, and message includes sourceName site", async () => {
    const sigma = new SigmaStore();
    const regionId = "dx-r2-uncatchable-divergence";

    const cap = EnvCapability.define("test/dx-r2-diverge", {
      symbols: (symbol, z) => ({
        "read-step": symbol.rosetta`read-step: source`(
          { input: [z.number], output: [z.number] },
          async function (this: CallCtx, n: number) {
            return n * 10;
          },
        ),
        "other-step": symbol.rosetta`other-step: alternate source`(
          { input: [z.number], output: [z.number] },
          async function (this: CallCtx, n: number) {
            return n * 100;
          },
        ),
      }),
    });

    await resumeExec({
      source: `(read-step 1)`,
      sourceName: "workflow.scm",
      sigma,
      regionId,
      capabilities: [cap],
    });

    // (guard ...) cannot suppress ReplayDivergenceError (args-mismatch)
    let guardErr: unknown;
    try {
      await resumeExec({
        source: `(guard (e (#t "caught")) (read-step 2))`,
        sourceName: "workflow.scm",
        sigma,
        regionId,
        capabilities: [cap],
      });
    } catch (error) {
      guardErr = error;
    }
    expect(guardErr).toBeInstanceOf(ReplayDivergenceError);
    expect((guardErr as ReplayDivergenceError).reason).toBe("args-mismatch");
    expect((guardErr as ReplayDivergenceError).message).toContain("workflow.scm:");

    // (try ... (catch ...)) cannot suppress ReplayDivergenceError
    let tryErr: unknown;
    try {
      await resumeExec({
        source: `(try (read-step 2) (catch (e) "caught"))`,
        sourceName: "try-flow.scm",
        sigma,
        regionId,
        capabilities: [cap],
      });
    } catch (error) {
      tryErr = error;
    }
    expect(tryErr).toBeInstanceOf(ReplayDivergenceError);
    expect((tryErr as ReplayDivergenceError).message).toContain("try-flow.scm:");

    // (with-exception-handler ...) cannot suppress ReplayDivergenceError (unexpected-crossing)
    const sigmaWeh = new SigmaStore();
    await resumeExec({
      source: `(with-exception-handler (lambda (e) "caught") (lambda () (read-step 1)))`,
      sourceName: "weh-flow.scm",
      sigma: sigmaWeh,
      regionId: "dx-r2-weh",
      capabilities: [cap],
    });
    let wehErr: unknown;
    try {
      await resumeExec({
        source: `(with-exception-handler (lambda (e) "caught") (lambda () (other-step 1)))`,
        sourceName: "weh-flow.scm",
        sigma: sigmaWeh,
        regionId: "dx-r2-weh",
        capabilities: [cap],
      });
    } catch (error) {
      wehErr = error;
    }
    expect(wehErr).toBeInstanceOf(ReplayDivergenceError);
    expect((wehErr as ReplayDivergenceError).reason).toBe("unexpected-crossing");
    expect((wehErr as ReplayDivergenceError).message).toContain("weh-flow.scm:");
  }, 60_000);

  it("2a. retryRaised: true in let* replays guard-caught rejections while retrying uncaught crashes across snapshots", async () => {
    const makeCap = (calls: string[], failThird: () => boolean) =>
      EnvCapability.define("test/dx-r2-caught-vs-uncaught-seq", {
        symbols: (symbol, z) => ({
          "step-op": symbol.rosetta`step-op: configurable source`(
            { input: [z.string], output: [z.string] },
            async function (this: CallCtx, tag: string) {
              calls.push(tag);
              if (tag === "guarded-fail") {
                throw new Error(`expected-fail:${tag}`);
              }
              if (tag === "uncaught-crash" && failThird()) {
                // Allow sibling branches (a's guard & b) to finish settling before this branch crashes.
                await new Promise((resolve) => {
                  setTimeout(resolve, 20);
                });
                throw new Error("transient-crash");
              }
              return `ok:${tag}`;
            },
          ),
        }),
      });

    const sigmaSeq = new SigmaStore();
    const regionSeq = "dx-r2-seq";
    const seqCalls1: string[] = [];
    let shouldCrashSeq = true;

    const seqSource = `
      (let* ((a (guard (e (#t "recovered-a")) (step-op "guarded-fail")))
             (b (step-op "ok-b"))
             (c (step-op "uncaught-crash")))
        (list a b c))
    `;

    await expect(
      resumeExec({
        source: seqSource,
        sigma: sigmaSeq,
        regionId: regionSeq,
        capabilities: [makeCap(seqCalls1, () => shouldCrashSeq)],
      }),
    ).rejects.toThrow(/transient-crash/);
    expect(seqCalls1).toEqual(["guarded-fail", "ok-b", "uncaught-crash"]);

    const snapJson = JSON.stringify(await sigmaSeq.exportSnapshot());
    const snap = JSON.parse(snapJson) as SigmaStoreSnapshot;
    const restoredSeq = await SigmaStore.fromSnapshot(snap);

    const seqCalls2: string[] = [];
    shouldCrashSeq = false;
    const seqRecovered = await resumeExec({
      source: seqSource,
      sigma: restoredSeq,
      regionId: regionSeq,
      capabilities: [makeCap(seqCalls2, () => shouldCrashSeq)],
      retryRaised: true,
    });
    expect(seqCalls2).toEqual(["uncaught-crash"]);
    expect(seqRecovered.replayedCount).toBe(2);
    expect(seqRecovered.liveCount).toBe(1);
    expect(seqRecovered.value).toEqual(["recovered-a", "ok:ok-b", "ok:uncaught-crash"]);
  }, 60_000);

  it("2b. retryRaised: true in parallel let replays guard-caught rejections while retrying uncaught crashes across snapshots", async () => {
    const makeCap = (calls: string[], failThird: () => boolean) =>
      EnvCapability.define("test/dx-r2-caught-vs-uncaught-par", {
        symbols: (symbol, z) => ({
          "step-op": symbol.rosetta`step-op: configurable source`(
            { input: [z.string], output: [z.string] },
            async function (this: CallCtx, tag: string) {
              calls.push(tag);
              if (tag === "guarded-fail") {
                throw new Error(`expected-fail:${tag}`);
              }
              if (tag === "uncaught-crash" && failThird()) {
                // Allow sibling branches (a's guard & b) to finish settling before this branch crashes.
                await new Promise((resolve) => {
                  setTimeout(resolve, 20);
                });
                throw new Error("transient-crash");
              }
              return `ok:${tag}`;
            },
          ),
        }),
      });

    const sigmaPar = new SigmaStore();
    const regionPar = "dx-r2-par";
    const parCalls1: string[] = [];
    let shouldCrashPar = true;

    const parSource = `
      (let ((a (guard (e (#t "recovered-par")) (step-op "guarded-fail")))
            (b (step-op "ok-b"))
            (c (step-op "uncaught-crash")))
        (list a b c))
    `;

    await expect(
      resumeExec({
        source: parSource,
        sigma: sigmaPar,
        regionId: regionPar,
        capabilities: [makeCap(parCalls1, () => shouldCrashPar)],
      }),
    ).rejects.toThrow(/transient-crash/);
    expect(parCalls1).toContain("guarded-fail");
    expect(parCalls1).toContain("uncaught-crash");

    const parSnapJson = JSON.stringify(await sigmaPar.exportSnapshot());
    const parSnap = JSON.parse(parSnapJson) as SigmaStoreSnapshot;
    const restoredPar = await SigmaStore.fromSnapshot(parSnap);

    const parCalls2: string[] = [];
    shouldCrashPar = false;
    const parRecovered = await resumeExec({
      source: parSource,
      sigma: restoredPar,
      regionId: regionPar,
      capabilities: [makeCap(parCalls2, () => shouldCrashPar)],
      retryRaised: true,
    });
    expect(parCalls2).toEqual(["uncaught-crash"]);
    expect(parRecovered.replayedCount).toBe(2);
    expect(parRecovered.liveCount).toBe(1);
    expect(parRecovered.value).toEqual(["recovered-par", "ok:ok-b", "ok:uncaught-crash"]);
  }, 60_000);

  it("2c. try/catch marks raise handled while missed guard clause stays retryable", async () => {
    const makeCap = (calls: string[], failThird: () => boolean) =>
      EnvCapability.define("test/dx-r2-caught-vs-uncaught-try", {
        symbols: (symbol, z) => ({
          "step-op": symbol.rosetta`step-op: configurable source`(
            { input: [z.string], output: [z.string] },
            async function (this: CallCtx, tag: string) {
              calls.push(tag);
              if (tag === "try-fail") {
                throw new Error(`expected-fail:${tag}`);
              }
              if (tag === "uncaught-crash" && failThird()) {
                // Allow sibling branches (a's guard & b) to finish settling before this branch crashes.
                await new Promise((resolve) => {
                  setTimeout(resolve, 20);
                });
                throw new Error("transient-crash");
              }
              return `ok:${tag}`;
            },
          ),
        }),
      });

    const sigmaTry = new SigmaStore();
    const regionTry = "dx-r2-try";
    const tryCalls1: string[] = [];
    let shouldCrashTry = true;

    const trySource = `
      (let* ((a (try (step-op "try-fail") (catch (e) "try-recovered")))
             (b (guard (e (#f "never")) (step-op "uncaught-crash"))))
        (list a b))
    `;
    await expect(
      resumeExec({
        source: trySource,
        sigma: sigmaTry,
        regionId: regionTry,
        capabilities: [makeCap(tryCalls1, () => shouldCrashTry)],
      }),
    ).rejects.toThrow(/transient-crash/);

    const tryCalls2: string[] = [];
    shouldCrashTry = false;
    const tryRecovered = await resumeExec({
      source: trySource,
      sigma: sigmaTry,
      regionId: regionTry,
      capabilities: [makeCap(tryCalls2, () => shouldCrashTry)],
      retryRaised: true,
    });
    expect(tryCalls2).toEqual(["uncaught-crash"]);
    expect(tryRecovered.replayedCount).toBe(1);
    expect(tryRecovered.liveCount).toBe(1);
    expect(tryRecovered.value).toEqual(["try-recovered", "ok:uncaught-crash"]);
  }, 60_000);

  it("3. deferred MemoryEffectLog sinks on an aborted run are re-enqueued on resumeExec and drained by burst()", async () => {
    const sigma = new SigmaStore();
    const regionId = "dx-r2-deferred-sinks";
    let sinkFires = 0;
    let shouldAbort = true;

    const cap = EnvCapability.define("test/dx-r2-sinks", {
      symbols: (symbol, z) => ({
        "emit-order!": symbol.rosetta`emit-order!: deferred sink with resource path`(
          {
            input: [z.string],
            output: [],
            effects: (id: string) => [["orders", id]],
          },
          async function (this: CallCtx, _id: string) {
            sinkFires += 1;
            return undefined;
          },
        ),
        "gate-step": symbol.rosetta`gate-step: crashing step`(
          { input: [z.string], output: [z.string] },
          async function (this: CallCtx, tag: string) {
            if (shouldAbort) throw new Error("abort-before-second-sink");
            return `done:${tag}`;
          },
        ),
      }),
    });

    const source = `
      (begin
        (emit-order! "ord-1")
        (let ((g (gate-step "mid")))
          (emit-order! "ord-2")
          g))
    `;

    // Run 1: enqueues ord-1 in effectLog1, aborts at gate-step before bursting
    const effectLog1 = new MemoryEffectLog();
    await expect(
      resumeExec({
        source,
        sigma,
        regionId,
        capabilities: [cap],
        effects: effectLog1,
      }),
    ).rejects.toThrow(/abort-before-second-sink/);
    expect(sinkFires).toBe(0);
    expect(effectLog1.entries.map((e) => e.decodedArgs)).toEqual([["ord-1"]]);

    // Run 2: resumeExec with retryRaised: true and fresh effectLog2 re-enqueues ord-1 on playback hit AND enqueues ord-2 live
    shouldAbort = false;
    const effectLog2 = new MemoryEffectLog();
    const resumed = await resumeExec({
      source,
      sigma,
      regionId,
      capabilities: [cap],
      effects: effectLog2,
      retryRaised: true,
    });
    expect(resumed.value).toBe("done:mid");
    expect(resumed.replayedCount).toBe(1);
    expect(resumed.liveCount).toBe(2);
    expect(sinkFires).toBe(0);

    expect(effectLog2.entries).toHaveLength(2);
    expect(effectLog2.entries[0]).toMatchObject({
      verbName: "emit-order!",
      decodedArgs: ["ord-1"],
      resourcePaths: [["orders", "ord-1"]],
    });
    expect(effectLog2.entries[1]).toMatchObject({
      verbName: "emit-order!",
      decodedArgs: ["ord-2"],
      resourcePaths: [["orders", "ord-2"]],
    });

    const drained: string[] = [];
    await burst(effectLog2, (entry) => {
      drained.push(String(entry.decodedArgs[0]));
    });
    expect(drained).toEqual(["ord-1", "ord-2"]);
  }, 60_000);

  it("4. source returning lazy Promise fields (AJSObject & ADict) stores resolved JSON values in SigmaStore without #<Promise>", async () => {
    const sigma = new SigmaStore();
    const regionId = "dx-r2-lazy-promises";

    const cap = EnvCapability.define("test/dx-r2-promises", {
      symbols: (symbol, z) => ({
        "fetch-lazy-obj": symbol.rosetta`fetch-lazy-obj: returns AJSObject with lazy Promise properties`(
          { input: [], output: [z.dynamic] },
          async function (this: CallCtx) {
            return {
              lazy: Promise.resolve("v"),
              nested: Promise.resolve({ note: Promise.resolve("n") }),
            };
          },
        ),
        "fetch-lazy-dict": symbol.rosetta`fetch-lazy-dict: returns ADict with lazy Promise fields`(
          { input: [], output: [z.dict({ lazy: z.custom<unknown>(), nested: z.custom<unknown>() })] },
          async function (this: CallCtx) {
            return {
              lazy: Promise.resolve("dict-v"),
              nested: Promise.resolve({ count: 3 }),
            };
          },
        ),
        "fetch-cyclic-lazy": symbol.rosetta`fetch-cyclic-lazy: returns cyclic object with lazy Promise`(
          { input: [], output: [z.dynamic] },
          async function (this: CallCtx) {
            const obj: Record<string, unknown> = { lazy: Promise.resolve("cyc") };
            obj.self = obj;
            return obj;
          },
        ),
        "fetch-reject-lazy": symbol.rosetta`fetch-reject-lazy: returns object whose lazy Promise rejects`(
          { input: [], output: [z.dynamic] },
          async function (this: CallCtx) {
            return {
              ok: Promise.resolve("fine"),
              bad: Promise.reject(new Error("lazy-field-boom")),
            };
          },
        ),
      }),
    });

    const res = await resumeExec({
      source: `(begin (fetch-lazy-obj) (fetch-lazy-dict) (fetch-cyclic-lazy) 'done)`,
      sigma,
      regionId,
      capabilities: [cap],
    });
    expect(res.value).toBe("done");

    const mints = await sigma.readMintsByCoordinate(regionId);
    expect(mints).toHaveLength(3);
    expect(mints[0]!.payload.value).toEqual({
      lazy: "v",
      nested: { note: "n" },
    });
    expect(mints[1]!.payload.value).toEqual({
      lazy: "dict-v",
      nested: { count: 3 },
    });
    const cyclicVal = mints[2]!.payload.value as Record<string, unknown>;
    expect(cyclicVal.lazy).toBe("cyc");
    expect(cyclicVal.self).toBe(cyclicVal);
    expect(JSON.stringify(mints[0]!.payload.value)).not.toContain("#<Promise>");
    expect(JSON.stringify(mints[1]!.payload.value)).not.toContain("#<Promise>");

    // Rejected lazy Promise field surfaces cleanly without swallowing an unhandled rejection
    await expect(
      resumeExec({
        source: `(fetch-reject-lazy)`,
        sigma,
        regionId: "dx-r2-lazy-reject",
        capabilities: [cap],
      }),
    ).rejects.toThrow(/lazy-field-boom/);
  }, 60_000);
});
