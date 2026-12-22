/**
 * Wave 5 Law Suite — P18 Automatic Parallelism, Coordinate Partial Order, Scoped Crash-Stop
 * Cancellation, Partial-Order `EffectLog` / `burst`, Symmetric Concurrent CQS Doors & `ReadGuard`
 * (`packages/arrival/docs/PLATONIC_UNIFICATION.md` Wave 5).
 */
import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { inferenceEnv } from "../../env/inference-env.js";
import { Resolver } from "../../eval/Resolver.js";
import { parseProgram } from "../../eval/exec-phases.js";
import { expandProgram } from "../../eval/expand-program.js";
import { ensureInferenceEnvPopulated, execState, execStateOverFrame } from "../../eval/generator-exec.js";
import { flushEmission } from "../../eval/provenance-hooks.js";
import {
  BurstDrainError,
  MemoryEffectLog,
  MemoryReadTracker,
  MemoryResourcePathLog,
  ReadYourDeferredWriteError,
  ResourcePathConflictError,
  burst,
  serializeResourcePath,
  writeSetOfResourcePaths,
} from "../../host-internals/index.js";
import { toJS } from "../../membrane/rosetta.js";
import { baseNamePredicate } from "../../provenance/base-names.js";
import { classifierFromEnv } from "../../provenance/__tests__/_helpers/lineage-classifier-from-env.js";
import { buildWireframe } from "../../provenance/wireframe/builder.js";
import { compareOrdinalPaths } from "../../provenance/store/ids.js";
import {
  FrozenMints,
  SigmaStore,
  coordinatePrecedes,
  coordinatesAreConcurrent,
  replayGraphEgress,
  replayProgramWithPlayback,
  resumeExec,
} from "../../provenance/index.js";
import { runCacheKey } from "../../run/run-cache.js";
import type { CallCtx } from "../../run/CallCtx.js";
import { CONSTANT_CTX, type RunEmission } from "../../run/RunContext.js";
import { CompletionScheduler } from "../provenance/q16-harness.js";
import { applyCapability, freshEnv } from "../_fresh-env.js";

type WireframeBuildOpts = Parameters<typeof buildWireframe>[1];

interface NormalizedMint {
  readonly ordinalPath: readonly number[];
  readonly op: string | undefined;
  readonly site: string | undefined;
  readonly siteId: string | undefined;
  readonly argsHash: string | undefined;
  readonly value: unknown;
}

async function runWithSigma(opts: {
  readonly cap: EnvCapability;
  readonly code: string;
  readonly sigma: SigmaStore;
  readonly regionId: string;
}) {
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
    { templateHash: "wave5-p18", ordinalPath: [0], regionEpoch: "e0" },
    built.closureSites,
  );
  const state = await execStateOverFrame(opts.code, {
    env,
    program: expanded,
    emission,
  });
  await flushEmission(emission);
  const boxed = state.values.at(-1);
  const stream = await opts.sigma.provenance.readStream(opts.regionId);
  return {
    egress: boxed === undefined ? undefined : toJS(boxed),
    wireframeOpts,
    built,
    stream,
  };
}

async function sortedNormalizedMints(sigma: SigmaStore, regionId: string): Promise<readonly NormalizedMint[]> {
  const entries = await sigma.readMintsByCoordinate(regionId);
  return entries.map(({ record, payload }) => ({
    ordinalPath: record.id.ordinalPath,
    op: record.op,
    site: record.site,
    siteId: record.siteId,
    argsHash: record.argsHash,
    value: payload.value,
  }));
}

let capSeq = 0;

function makeRendezvousCap(parties: number, log: string[]) {
  let entered = 0;
  const waiters: (() => void)[] = [];
  return EnvCapability.define(`test/wave5-barrier-${parties}-${++capSeq}`, {
    symbols: (symbol, z) => ({
      barrier: symbol.rosetta`barrier: waits until all concurrent parties enter`(
        { input: [z.string], output: [z.string] },
        async function (this: CallCtx, label: string) {
          log.push(`${label}-enter`);
          entered += 1;
          if (entered < parties) {
            await new Promise<void>((resolve) => {
              waiters.push(resolve);
            });
          } else {
            const release = waiters.splice(0);
            for (const done of release) done();
          }
          log.push(`${label}-exit`);
          return label;
        },
      ),
      step: symbol.rosetta`step: yields one microtask and records entry/exit order`(
        { input: [z.string], output: [z.string] },
        async function (this: CallCtx, label: string) {
          log.push(`${label}-start`);
          await Promise.resolve();
          log.push(`${label}-end`);
          return label;
        },
      ),
    }),
  });
}

describe("Wave 5 — P18 Automatic Parallelism & Partial-Order Enforcement", () => {
  it("1. runs args, let, named-let, vectors, and dicts in true concurrency while keeping let* and letrec* strictly sequential", async () => {
    // Exercises TS P18 parallel evaluation (not yet in single-threaded Wasm).
    const prev = process.env.ARRIVAL_ENGINE;
    process.env.ARRIVAL_ENGINE = "ts";
    try {
    const parallelShapes: readonly {
      readonly name: string;
      readonly code: string;
      readonly parties: number;
      readonly expected: unknown;
    }[] = [
      { name: "function-args", code: `(list (barrier "a") (barrier "b"))`, parties: 2, expected: ["a", "b"] },
      {
        name: "three-way-args",
        code: `(list (barrier "a") (barrier "b") (barrier "c"))`,
        parties: 3,
        expected: ["a", "b", "c"],
      },
      {
        name: "let-bindings",
        code: `(let ((a (barrier "a")) (b (barrier "b"))) (list a b))`,
        parties: 2,
        expected: ["a", "b"],
      },
      {
        name: "named-let-inits",
        code: `(let loop ((a (barrier "a")) (b (barrier "b"))) (list a b))`,
        parties: 2,
        expected: ["a", "b"],
      },
      { name: "vector-literal", code: `[(barrier "a") (barrier "b")]`, parties: 2, expected: ["a", "b"] },
      { name: "dict-literal", code: `{:a (barrier "a") :b (barrier "b")}`, parties: 2, expected: { a: "a", b: "b" } },
    ];

    for (const shape of parallelShapes) {
      const log: string[] = [];
      const state = await execState(shape.code, {
        capabilities: [makeRendezvousCap(shape.parties, log)],
        budgetMs: 2000,
      });
      expect(toJS(state.values.at(-1)!), shape.name).toEqual(shape.expected);
    }

    for (const [formName, code] of [
      ["let*", `(let* ((a (step "a")) (b (step "b"))) (list a b))`],
      ["letrec*", `(letrec* ((a (step "a")) (b (step "b"))) (list a b))`],
    ] as const) {
      const seqLog: string[] = [];
      const seqState = await execState(code, {
        capabilities: [makeRendezvousCap(1, seqLog)],
      });
      expect(toJS(seqState.values.at(-1)!), formName).toEqual(["a", "b"]);
      expect(seqLog, formName).toEqual(["a-start", "a-end", "b-start", "b-end"]);
    }
    } finally {
      if (prev === undefined) delete process.env.ARRIVAL_ENGINE;
      else process.env.ARRIVAL_ENGINE = prev;
    }
  });

  it("2. keeps nested P18 coordinates invariant across 12 CompletionSchedules, validates precedes/concurrent, and supports replay & resumeExec", async () => {
    const VALUES: Readonly<Record<string, number>> = {
      pre: 1,
      a: 10,
      b: 20,
      c: 30,
      post: 40,
    };
    const code = `
      (let* ((pre (fetch "pre"))
             (mid (+ (fetch "a") (let ((x (fetch "b")) (y (fetch "c"))) (+ x y))))
             (post (fetch "post")))
        (+ pre mid post))
    `;

    const schedules: readonly [string, () => CompletionScheduler][] = [
      ["forward", () => CompletionScheduler.forward()],
      ["reverse", () => CompletionScheduler.reverse()],
      ...[1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map((s): [string, () => CompletionScheduler] => [
        `seeded-${s}`,
        () => CompletionScheduler.seeded(s),
      ]),
    ];

    let baseline: readonly NormalizedMint[] | undefined;
    let forwardArrival: readonly string[] = [];
    let reverseArrival: readonly string[] = [];

    for (const [name, mkScheduler] of schedules) {
      const scheduler = mkScheduler();
      const cap = EnvCapability.define(`test/wave5-sched-${name}`, {
        symbols: (symbol, z) => ({
          fetch: symbol.rosetta`fetch: scheduled source`(
            { input: [z.string], output: [z.number] },
            async function (this: CallCtx, tag: string) {
              await scheduler.admit(tag);
              return VALUES[tag]!;
            },
          ),
        }),
      });
      const sigma = new SigmaStore();
      const regionId = `p18-${name}`;
      const run = await runWithSigma({ cap, code, sigma, regionId });
      expect(run.egress).toBe(101);

      const arrivalOrder = run.stream
        .filter((r): r is Extract<typeof r, { kind: "mint" }> => r.kind === "mint")
        .map((r) => r.argsHash ?? "");
      if (name === "forward") forwardArrival = arrivalOrder;
      if (name === "reverse") reverseArrival = arrivalOrder;

      const sorted = await sortedNormalizedMints(sigma, regionId);
      for (let i = 1; i < sorted.length; i++) {
        expect(compareOrdinalPaths(sorted[i - 1]!.ordinalPath, sorted[i]!.ordinalPath)).toBeLessThan(0);
      }
      if (baseline === undefined) {
        baseline = sorted;
      } else {
        expect(sorted).toEqual(baseline);
      }

      const frozen = await FrozenMints.fromStore(sigma.provenance, sigma.payloads, regionId);
      const graphReplay = await replayGraphEgress({ program: run.built, frozen });
      expect(graphReplay.value).toBe(101);

      const playback = await sigma.toPlayback(regionId);
      const progReplay = await replayProgramWithPlayback({
        source: code,
        playback,
        wireframe: run.wireframeOpts,
      });
      expect(progReplay.value).toBe(101);
    }

    expect(reverseArrival).not.toEqual(forwardArrival);
    expect(baseline).toHaveLength(5);

    const byArg = (tag: string) => baseline!.find((m) => m.argsHash === runCacheKey("fetch", [tag]))!.ordinalPath;
    const cPre = byArg("pre");
    const cA = byArg("a");
    const cB = byArg("b");
    const cC = byArg("c");
    const cPost = byArg("post");

    expect(coordinatePrecedes(cPre, cA)).toBe(true);
    expect(coordinatePrecedes(cPre, cB)).toBe(true);
    expect(coordinatePrecedes(cPre, cC)).toBe(true);
    expect(coordinatePrecedes(cA, cPost)).toBe(true);
    expect(coordinatePrecedes(cB, cPost)).toBe(true);
    expect(coordinatePrecedes(cC, cPost)).toBe(true);
    expect(coordinatesAreConcurrent(cA, cB)).toBe(true);
    expect(coordinatesAreConcurrent(cA, cC)).toBe(true);
    expect(coordinatesAreConcurrent(cB, cC)).toBe(true);

    // Partial parallel pause + resumeExec replay -> live
    const sigmaResume = new SigmaStore();
    const resumeRegion = "p18-resume";
    const resumeCode = `(list (fetch-tag "ok-left") (fetch-tag "pause-right"))`;
    const ctrl = new AbortController();
    const run1Log: string[] = [];
    let leftSettledResolve!: () => void;
    const leftSettled = new Promise<void>((resolve) => {
      leftSettledResolve = resolve;
    });
    const cap1 = EnvCapability.define("test/wave5-resume-1", {
      symbols: (symbol, z) => ({
        "fetch-tag": symbol.rosetta`fetch-tag: pauses on pause-right after ok-left completes`(
          { input: [z.string], output: [z.string] },
          async function (this: CallCtx, tag: string) {
            run1Log.push(tag);
            if (tag === "ok-left") {
              await Promise.resolve();
              leftSettledResolve();
              return `val:${tag}`;
            }
            await leftSettled;
            await Promise.resolve();
            ctrl.abort(new Error("pause-right"));
            return await new Promise<string>(() => {});
          },
        ),
      }),
    });

    await expect(
      resumeExec({
        source: resumeCode,
        sigma: sigmaResume,
        regionId: resumeRegion,
        capabilities: [cap1],
        signal: ctrl.signal,
      }),
    ).rejects.toThrow(/pause-right/);
    expect(run1Log).toEqual(["ok-left", "pause-right"]);

    const run2Log: string[] = [];
    const cap2 = EnvCapability.define("test/wave5-resume-2", {
      symbols: (symbol, z) => ({
        "fetch-tag": symbol.rosetta`fetch-tag: resumes live only on unrecorded branches`(
          { input: [z.string], output: [z.string] },
          async function (this: CallCtx, tag: string) {
            run2Log.push(tag);
            return `val:${tag}`;
          },
        ),
      }),
    });
    const resumed = await resumeExec({
      source: resumeCode,
      sigma: sigmaResume,
      regionId: resumeRegion,
      capabilities: [cap2],
    });
    expect(resumed.value).toEqual(["val:ok-left", "val:pause-right"]);
    expect(resumed.replayedCount).toBe(1);
    expect(resumed.liveCount).toBe(1);
    expect(run2Log).toEqual(["pause-right"]);
  });

  it("3. enforces scoped crash-stop cancellation past inner try/catch, preserves finally, and isolates concurrent exception handlers", async () => {
    // Exercises TS P18 scoped crash-stop cancellation & concurrent fiber handlers.
    const prev = process.env.ARRIVAL_ENGINE;
    process.env.ARRIVAL_ENGINE = "ts";
    try {
    let branch0ReadyResolve!: () => void;
    const branch0Ready = new Promise<void>((resolve) => {
      branch0ReadyResolve = resolve;
    });
    let finallyDoneResolve!: () => void;
    const finallyDone = new Promise<void>((resolve) => {
      finallyDoneResolve = resolve;
    });
    let finallyRan = false;
    let catchRan = false;

    const cancelCap = EnvCapability.define("test/wave5-cancel", {
      symbols: (symbol, z) => ({
        hang: symbol.rosetta`hang: waits until cancelled by sibling abort`(
          { input: [], output: [z.number] },
          async function (this: CallCtx) {
            branch0ReadyResolve();
            return await new Promise<number>(() => {});
          },
        ),
        "mark-catch!": symbol.rosetta`mark-catch!: records catch execution`(
          { input: [], output: [] },
          function (this: CallCtx) {
            catchRan = true;
            return undefined;
          },
        ),
        "mark-finally!": symbol.rosetta`mark-finally!: records finally execution`(
          { input: [], output: [] },
          function (this: CallCtx) {
            finallyRan = true;
            finallyDoneResolve();
            return undefined;
          },
        ),
        boom: symbol.rosetta`boom: fails after sibling enters hang`(
          { input: [], output: [z.number] },
          async function (this: CallCtx) {
            await branch0Ready;
            throw new Error("sibling-boom");
          },
        ),
      }),
    });

    const cancelCode = `
      (define (guarded)
        (try
          (hang)
          (catch (e)
            (mark-catch!)
            999)
          (finally
            (mark-finally!))))
      (+ (guarded) (boom))
    `;
    await expect(execState(cancelCode, { capabilities: [cancelCap] })).rejects.toThrow(/sibling-boom/);
    await finallyDone;
    expect(catchRan).toBe(false);
    expect(finallyRan).toBe(true);

    // Fiber-local guard/raise isolation across parallel branches over await
    const overlapWaiters: (() => void)[] = [];
    const yieldCap = EnvCapability.define("test/wave5-fiber-exc", {
      symbols: (symbol, z) => ({
        "yield-turn": symbol.rosetta`yield-turn: awaits peer entry so sibling handlers overlap`(
          { input: [z.string], output: [z.string] },
          async function (this: CallCtx, label: string) {
            await new Promise<void>((resolve) => {
              overlapWaiters.push(resolve);
              if (overlapWaiters.length === 2) {
                for (const done of overlapWaiters.splice(0)) done();
              }
            });
            return label;
          },
        ),
      }),
    });

    const excCode = `
      (list
        (guard (e ((eq? e 'err-a) 'caught-a))
          (yield-turn "a")
          (raise 'err-a))
        (guard (e ((eq? e 'err-b) 'caught-b))
          (yield-turn "b")
          (raise 'err-b)))
    `;
    const excState = await execState(excCode, { capabilities: [yieldCap] });
    expect(toJS(excState.values.at(-1)!)).toEqual(["caught-a", "caught-b"]);
    } finally {
      if (prev === undefined) delete process.env.ARRIVAL_ENGINE;
      else process.env.ARRIVAL_ENGINE = prev;
    }
  });

  it("4. packs disjoint concurrent sinks into single waves, orders conflicts by coordinate, preserves causal waves, and reports BurstDrainError", async () => {
    const makeEffectsCap = () => {
      let releaseGate!: () => void;
      const gate = new Promise<void>((resolve) => {
        releaseGate = resolve;
      });
      return EnvCapability.define(`test/wave5-eff-${++capSeq}`, {
        symbols: (symbol, z) => ({
          "emit-path!": symbol.rosetta`emit-path!: deferred sink with resource path segments`(
            {
              input: [z.string],
              output: [],
              effects: (p: string) => [p.split("/")],
            },
            async function (this: CallCtx, _p: string) {
              return undefined;
            },
          ),
          "hold-branch": symbol.rosetta`hold-branch: parks until sibling releases gate`(
            { input: [], output: [z.boolean] },
            async function (this: CallCtx) {
              await gate;
              return true;
            },
          ),
          "release-branch": symbol.rosetta`release-branch: opens gate after sibling finishes`(
            { input: [], output: [z.boolean] },
            function (this: CallCtx) {
              releaseGate();
              return true;
            },
          ),
        }),
      });
    };

    // (a) Disjoint concurrent sinks -> 1 wave & true concurrent burst
    const disjointLog = new MemoryEffectLog();
    await execState(`(list (emit-path! "a") (emit-path! "b"))`, {
      capabilities: [makeEffectsCap()],
      effects: disjointLog,
    });
    expect(disjointLog.entries).toHaveLength(2);
    expect(coordinatesAreConcurrent(disjointLog.entries[0]!.coordinate!, disjointLog.entries[1]!.coordinate!)).toBe(
      true,
    );

    let burstEntered = 0;
    const burstWaiters: (() => void)[] = [];
    const executedDisjoint: string[] = [];
    await burst(
      disjointLog,
      async (entry) => {
        burstEntered += 1;
        if (burstEntered < 2) {
          await new Promise<void>((resolve) => {
            burstWaiters.push(resolve);
          });
        } else {
          for (const done of burstWaiters.splice(0)) done();
        }
        executedDisjoint.push(String(entry.decodedArgs[0]));
      },
      { concurrent: true },
    );
    expect(executedDisjoint.toSorted()).toEqual(["a", "b"]);

    // (b) Overlapping concurrent sinks where Branch 1 arrives BEFORE Branch 0 -> 2 waves ordered [Branch 0, Branch 1]
    const conflictLog = new MemoryEffectLog();
    await execState(
      `(list (begin (hold-branch) (emit-path! "root")) (begin (emit-path! "root/child") (release-branch)))`,
      {
        capabilities: [makeEffectsCap()],
        effects: conflictLog,
      },
    );
    expect(conflictLog.entries[0]!.decodedArgs).toEqual(["root/child"]);
    expect(conflictLog.entries[1]!.decodedArgs).toEqual(["root"]);
    const conflictEvents: string[] = [];
    await burst(
      conflictLog,
      async (entry) => {
        const name = String(entry.decodedArgs[0]);
        conflictEvents.push(`start:${name}`);
        await Promise.resolve();
        conflictEvents.push(`end:${name}`);
      },
      { concurrent: true },
    );
    expect(conflictEvents).toEqual(["start:root", "end:root", "start:root/child", "end:root/child"]);

    // (c) Sequential disjoint sinks -> 2 waves (causal coordinatePrecedes)
    const seqEffLog = new MemoryEffectLog();
    await execState(`(begin (emit-path! "x") (emit-path! "y"))`, {
      capabilities: [makeEffectsCap()],
      effects: seqEffLog,
    });
    expect(coordinatePrecedes(seqEffLog.entries[0]!.coordinate!, seqEffLog.entries[1]!.coordinate!)).toBe(true);
    const seqEvents: string[] = [];
    await burst(
      seqEffLog,
      async (entry) => {
        const name = String(entry.decodedArgs[0]);
        seqEvents.push(`start:${name}`);
        await Promise.resolve();
        seqEvents.push(`end:${name}`);
      },
      { concurrent: true },
    );
    expect(seqEvents).toEqual(["start:x", "end:x", "start:y", "end:y"]);

    // (d) BurstDrainError on wave 0 failure reports earliest-coordinate rejection & unstarted later wave
    const failLog = new MemoryEffectLog();
    await execState(`(begin (list (emit-path! "w0-a") (emit-path! "w0-b")) (emit-path! "w1-after"))`, {
      capabilities: [makeEffectsCap()],
      effects: failLog,
    });
    let caughtDrain: unknown;
    try {
      await burst(
        failLog,
        (entry) => {
          if (entry.decodedArgs[0] === "w0-a" || entry.decodedArgs[0] === "w0-b") {
            throw new Error(`fail:${String(entry.decodedArgs[0])}`);
          }
        },
        { concurrent: true },
      );
    } catch (error) {
      caughtDrain = error;
    }
    expect(caughtDrain).toBeInstanceOf(BurstDrainError);
    if (caughtDrain instanceof BurstDrainError) {
      expect(caughtDrain.failure.entry.decodedArgs[0]).toBe("w0-a");
      expect(caughtDrain.failure.remaining.map((e) => e.decodedArgs[0])).toEqual(["w1-after"]);
    }
  });

  it("5. enforces symmetric concurrent CQS doors (E||Q, Q||E) and coordinate-aware ReadGuard", async () => {
    const makeCqsCap = (tracker?: MemoryReadTracker) => {
      let releaseGate!: () => void;
      const gate = new Promise<void>((resolve) => {
        releaseGate = resolve;
      });
      return EnvCapability.define(`test/wave5-cqs-${++capSeq}`, {
        symbols: (symbol, z) => ({
          "q-path": symbol.rosetta`q-path: query with resource path`(
            { input: [z.string], output: [z.string], queries: (k: string) => [["res", k]] },
            function (this: CallCtx, k: string) {
              return `q:${k}`;
            },
          ),
          "e-path": symbol.rosetta`e-path: sink effect with resource path`(
            {
              input: [z.string],
              output: [],
              effects: (k: string) => [["res", k]],
            },
            function (this: CallCtx, _k: string) {
              return undefined;
            },
          ),
          "hold-branch": symbol.rosetta`hold-branch: awaits sibling gate`(
            { input: [], output: [z.boolean] },
            async function (this: CallCtx) {
              await gate;
              return true;
            },
          ),
          "release-branch": symbol.rosetta`release-branch: opens sibling gate`(
            { input: [], output: [z.boolean] },
            function (this: CallCtx) {
              releaseGate();
              return true;
            },
          ),
          "read-cell": symbol.rosetta`read-cell: records read coordinate`(
            { input: [z.string], output: [z.string] },
            function (this: CallCtx, key: string) {
              tracker?.record(serializeResourcePath(["cell", key]), this.crossingCoordinate);
              return `r:${key}`;
            },
          ),
          "write-cell!": symbol.rosetta`write-cell!: deferred sink writing cell path`(
            {
              input: [z.string],
              output: [],
              effects: (k: string) => [["cell", k]],
            },
            async function (this: CallCtx, _key: string) {
              return undefined;
            },
          ),
        }),
      });
    };

    // Q || E (Q arrives first, E arrives second -> findConcurrentQueryConflict rejects)
    await expect(
      execState(`(list (begin (q-path "same") (release-branch)) (begin (hold-branch) (e-path "same")))`, {
        capabilities: [makeCqsCap()],
        resourcePaths: new MemoryResourcePathLog(),
      }),
    ).rejects.toBeInstanceOf(ResourcePathConflictError);

    // E || Q (E arrives first, Q arrives second -> findInterveningDoor rejects)
    await expect(
      execState(`(list (begin (hold-branch) (q-path "same")) (begin (e-path "same") (release-branch)))`, {
        capabilities: [makeCqsCap()],
        resourcePaths: new MemoryResourcePathLog(),
      }),
    ).rejects.toBeInstanceOf(ResourcePathConflictError);

    // Q || Q on overlapping path is allowed; E || Q on disjoint paths is allowed
    const qqState = await execState(`(list (q-path "same") (q-path "same"))`, {
      capabilities: [makeCqsCap()],
      resourcePaths: new MemoryResourcePathLog(),
    });
    expect(toJS(qqState.values.at(-1)!)).toEqual(["q:same", "q:same"]);

    const eqDisjoint = await execState(`(list (e-path "k1") (q-path "k2"))`, {
      capabilities: [makeCqsCap()],
      resourcePaths: new MemoryResourcePathLog(),
    });
    expect(toJS(eqDisjoint.values.at(-1)!)).toEqual([undefined, "q:k2"]);

    // Causal Q -> (E || Q_disjoint) -> Q throws ResourcePathConflictError
    await expect(
      execState(`(begin (q-path "same") (list (e-path "same") (q-path "other")) (q-path "same"))`, {
        capabilities: [makeCqsCap()],
        resourcePaths: new MemoryResourcePathLog(),
      }),
    ).rejects.toBeInstanceOf(ResourcePathConflictError);

    // Coordinate-aware ReadGuard: read || deferred-write throws even when read arrived first in wall-clock time
    const concTracker = new MemoryReadTracker();
    const concEffects = new MemoryEffectLog();
    await expect(
      execState(`(list (begin (hold-branch) (write-cell! "x")) (begin (read-cell "x") (release-branch)))`, {
        capabilities: [makeCqsCap(concTracker)],
        effects: concEffects,
        reads: { tracker: concTracker, writeSetOf: writeSetOfResourcePaths },
      }),
    ).rejects.toBeInstanceOf(ReadYourDeferredWriteError);

    // Causal read before deferred write succeeds
    const seqTracker = new MemoryReadTracker();
    const seqEffects = new MemoryEffectLog();
    const seqState = await execState(`(begin (read-cell "x") (write-cell! "x") 'ok)`, {
      capabilities: [makeCqsCap(seqTracker)],
      effects: seqEffects,
      reads: { tracker: seqTracker, writeSetOf: writeSetOfResourcePaths },
    });
    expect(toJS(seqState.values.at(-1)!)).toBe("ok");
  });
});
