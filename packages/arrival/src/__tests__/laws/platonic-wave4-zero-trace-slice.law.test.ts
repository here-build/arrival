/**
 * Wave 4 Law Suite — Zero-Trace Runtime Architecture:
 * - `MintRecord.rootSite` attribution on dead vs live callers of shared helpers
 * - `buildSliceFromForms` P15 parity vs `buildSlice(trace, outputNode)`
 * - `RunEmission.onCrossing` (`start` -> `resolve` / `reject`, cached hits) with zero `EvalTrace`
 * - 5,000-step DO memory budget law (`EvalTrace(1000)` overflows, zero-tap `SigmaStore` keeps only 2 records)
 */
import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { TraceBudgetError } from "../../errors.js";
import { inferenceEnv } from "../../env/inference-env.js";
import { parseProgram } from "../../eval/exec-phases.js";
import { expandProgram } from "../../eval/expand-program.js";
import { ensureInferenceEnvPopulated, execStateOverFrame } from "../../eval/generator-exec.js";
import { Resolver } from "../../eval/Resolver.js";
import { toJS } from "../../membrane/rosetta.js";
import { baseNamePredicate } from "../../provenance/base-names.js";
import { classifierFromEnv } from "../../provenance/lineage-classifier-from-env.js";
import {
  buildSlice,
  buildSliceFromForms,
  buildWireframe,
  type CrossingLifecycleEvent,
  EvalTrace,
  flushEmission,
  replayProgramWithPlayback,
  scopeId,
  SigmaStore,
} from "../../provenance/index.js";
import type { CallCtx } from "../../run/CallCtx.js";
import { MemoryRunCache } from "../../run/run-cache.js";
import { CONSTANT_CTX, type RunEmission } from "../../run/RunContext.js";
import { applyCapability, freshEnv } from "../_fresh-env.js";

function makeTestCapability(counter: { calls: number }) {
  return EnvCapability.define("wave4-zero-trace-test/ports", {
    symbols: (symbol, sz) => ({
      port: symbol.rosetta`port: recorded zero-tap test port`(
        { input: [sz.string], output: [sz.string], provenance: "source", cacheClass: "view" },
        async function (this: CallCtx, s: string) {
          counter.calls += 1;
          return `p:${s}`;
        },
      ),
      boom: symbol.rosetta`boom: failing zero-tap test port`(
        { input: [sz.string], output: [sz.string], provenance: "source" },
        async function (this: CallCtx, s: string) {
          counter.calls += 1;
          throw new Error(`boom:${s}`);
        },
      ),
    }),
  });
}

async function setupEnv(cap: EnvCapability) {
  await ensureInferenceEnvPopulated();
  const env = await freshEnv();
  await applyCapability(env, [cap]);
  const wfOpts = {
    classifier: classifierFromEnv(env),
    isBaseName: baseNamePredicate(inferenceEnv),
  };
  return { env, wfOpts };
}

describe("Wave 4 — Zero-Trace RootSite, Static/Sigma Slicer & DO Budget Laws", () => {
  it("1. attributes MintRecord.rootSite separately for dead vs live callers of a shared helper", async () => {
    const code = `(define (shared x) (port x))
(define dead (shared "d"))
(shared "live")`;
    const counter = { calls: 0 };
    const { env, wfOpts } = await setupEnv(makeTestCapability(counter));
    const parsed = await parseProgram(code);
    const expanded = await expandProgram(parsed, new Resolver(env), CONSTANT_CTX);
    const built = buildWireframe(expanded.forms, wfOpts);

    const sigma = new SigmaStore();
    const regionId = "wave4-rootsite";
    const emission: RunEmission = sigma.emissionFor(
      regionId,
      { templateHash: "w4-rs", ordinalPath: [0], regionEpoch: "e0" },
      built.closureSites,
    );

    const state = await execStateOverFrame(code, { env, program: expanded, emission });
    await flushEmission(emission);
    expect(toJS(state.values.at(-1)!)).toBe("p:live");
    expect(counter.calls).toBe(2);

    const mints = await sigma.readMintsByCoordinate(regionId);
    expect(mints).toHaveLength(2);

    const deadFormSite = scopeId(expanded.forms[1]!);
    const liveFormSite = scopeId(expanded.forms[2]!);
    expect(deadFormSite).not.toBe(liveFormSite);

    const deadMint = mints.find((m) => m.payload.value === "p:d");
    const liveMint = mints.find((m) => m.payload.value === "p:live");
    expect(deadMint).toBeDefined();
    expect(liveMint).toBeDefined();

    // Both crossed inside `(shared x)` at the exact same inner `port` call site,
    // yet carry distinct top-level `rootSite` attributions.
    expect(deadMint!.record.site).toBe(liveMint!.record.site);
    expect(deadMint!.record.rootSite).toBe(deadFormSite);
    expect(liveMint!.record.rootSite).toBe(liveFormSite);
  });

  it("2. buildSliceFromForms matches buildSlice(trace, outputNode) (P15 parity)", async () => {
    const code = `(define unused-dead (port "dead"))
(define (wrap s) (string-append "[" (port s) "]"))
(define a (wrap "first"))
(define b (wrap "second"))
(string-append a ":" b)`;
    const oracleCounter = { calls: 0 };
    const oracleSetup = await setupEnv(makeTestCapability(oracleCounter));
    const parsedOracle = await parseProgram(code);
    const expandedOracle = await expandProgram(parsedOracle, new Resolver(oracleSetup.env), CONSTANT_CTX);
    const trace = new EvalTrace();
    await execStateOverFrame(code, { env: oracleSetup.env, program: expandedOracle, tap: trace });
    const oracleSlice = buildSlice(trace, expandedOracle.forms.at(-1)!);

    const sigmaCounter = { calls: 0 };
    const sigmaSetup = await setupEnv(makeTestCapability(sigmaCounter));
    const parsedSigma = await parseProgram(code);
    const expandedSigma = await expandProgram(parsedSigma, new Resolver(sigmaSetup.env), CONSTANT_CTX);
    const built = buildWireframe(expandedSigma.forms, sigmaSetup.wfOpts);
    const sigma = new SigmaStore();
    const emission = sigma.emissionFor(
      "wave4-slice-parity",
      { templateHash: "w4-slice", ordinalPath: [0], regionEpoch: "e0" },
      built.closureSites,
    );
    await execStateOverFrame(code, { env: sigmaSetup.env, program: expandedSigma, emission });
    await flushEmission(emission);
    const mints = await sigma.readMintsByCoordinate("wave4-slice-parity");

    const zeroTapSlice = buildSliceFromForms({
      forms: expandedSigma.forms,
      outputNode: expandedSigma.forms.at(-1)!,
      mints,
    });

    expect(zeroTapSlice.program).toBe(oracleSlice.program);
    expect(zeroTapSlice.program).not.toContain("unused-dead");
    expect(zeroTapSlice.scopeIds).toEqual(oracleSlice.scopeIds);
    expect(zeroTapSlice.points.length).toBe(oracleSlice.points.length);
    expect(zeroTapSlice.points).toHaveLength(2);
  });

  it("3. emits RunEmission.onCrossing start -> resolve (fresh & cached) and start -> reject without EvalTrace", async () => {
    const code = `(define r1 (port "alpha"))
(define r2 (port "alpha"))
(list r1 r2)`;
    const counter = { calls: 0 };
    const { env, wfOpts } = await setupEnv(makeTestCapability(counter));
    const cache = new MemoryRunCache("replay");
    const parsed = await parseProgram(code);
    const expanded = await expandProgram(parsed, new Resolver(env), CONSTANT_CTX);
    const built = buildWireframe(expanded.forms, wfOpts);
    const sigma = new SigmaStore();
    const events: CrossingLifecycleEvent[] = [];
    const emission = sigma.emissionFor(
      "wave4-lifecycle-ok",
      { templateHash: "w4-lc", ordinalPath: [0], regionEpoch: "e0" },
      {
        closureSites: built.closureSites,
        onCrossing: (event) => {
          events.push(event);
        },
      },
    );

    const state = await execStateOverFrame(code, { env, program: expanded, emission, cache });
    await flushEmission(emission);
    expect(toJS(state.values.at(-1)!)).toEqual(["p:alpha", "p:alpha"]);
    expect(counter.calls).toBe(1);

    const starts = events.filter((e) => e.phase === "start");
    const resolves = events.filter((e) => e.phase === "resolve");
    expect(starts).toHaveLength(2);
    expect(resolves).toHaveLength(2);
    expect(starts[0]!.op).toBe("port");
    expect(starts[0]!.args).toEqual(["alpha"]);
    expect(starts[0]!.site).toBeDefined();
    expect(starts[0]!.rootSite).toBeDefined();
    expect(resolves[0]!.value).toBe("p:alpha");
    expect(resolves[0]!.cached).toBeUndefined();
    expect(resolves[1]!.value).toBe("p:alpha");
    expect(resolves[1]!.cached).toBe(true);

    // Rejection lifecycle without EvalTrace
    const failCode = `(boom "kapow")`;
    const failSetup = await setupEnv(makeTestCapability(counter));
    const parsedFail = await parseProgram(failCode);
    const expandedFail = await expandProgram(parsedFail, new Resolver(failSetup.env), CONSTANT_CTX);
    const builtFail = buildWireframe(expandedFail.forms, failSetup.wfOpts);
    const failEvents: CrossingLifecycleEvent[] = [];
    const failEmission = sigma.emissionFor(
      "wave4-lifecycle-fail",
      { templateHash: "w4-lc-f", ordinalPath: [0], regionEpoch: "e0" },
      {
        closureSites: builtFail.closureSites,
        onCrossing: (event) => {
          failEvents.push(event);
        },
      },
    );

    await expect(
      execStateOverFrame(failCode, { env: failSetup.env, program: expandedFail, emission: failEmission }),
    ).rejects.toThrow(/boom:kapow/);
    await flushEmission(failEmission);
    expect(failEvents.map((e) => e.phase)).toEqual(["start", "reject"]);
    const rej = failEvents[1]!;
    expect(rej.phase).toBe("reject");
    if (rej.phase === "reject") {
      expect(String(rej.error)).toContain("boom:kapow");
    }
  });

  it("4. 5,000-step DO memory budget: EvalTrace(1000) overflows while zero-tap SigmaStore keeps 2 records, slices & replays", async () => {
    const code = `(define prefix (port "begin"))
(define total
  (let loop ((i 0) (acc 0))
    (if (= i 5000)
        acc
        (loop (+ i 1) (+ acc i)))))
(define suffix (port "end"))
(string-append prefix ":" (number->string total) ":" suffix)`;

    // Bounded EvalTrace(1000) blows up on the 5,000-step loop.
    const traceCounter = { calls: 0 };
    const traceSetup = await setupEnv(makeTestCapability(traceCounter));
    const parsedTrace = await parseProgram(code);
    const expandedTrace = await expandProgram(parsedTrace, new Resolver(traceSetup.env), CONSTANT_CTX);
    const boundedTrace = new EvalTrace(1000);
    await expect(
      execStateOverFrame(code, { env: traceSetup.env, program: expandedTrace, tap: boundedTrace, budgetMs: 30_000 }),
    ).rejects.toThrow(TraceBudgetError);

    // Zero-tap Sigma run finishes cleanly storing ONLY the 2 boundary mint records.
    const sigmaCounter = { calls: 0 };
    const sigmaSetup = await setupEnv(makeTestCapability(sigmaCounter));
    const parsedSigma = await parseProgram(code);
    const expandedSigma = await expandProgram(parsedSigma, new Resolver(sigmaSetup.env), CONSTANT_CTX);
    const built = buildWireframe(expandedSigma.forms, sigmaSetup.wfOpts);
    const sigma = new SigmaStore();
    const regionId = "wave4-do-budget";
    const emission = sigma.emissionFor(
      regionId,
      { templateHash: "w4-do", ordinalPath: [0], regionEpoch: "e0" },
      built.closureSites,
    );

    const state = await execStateOverFrame(code, {
      env: sigmaSetup.env,
      program: expandedSigma,
      emission,
      budgetMs: 30_000,
    });
    await flushEmission(emission);
    expect(toJS(state.values.at(-1)!)).toBe("p:begin:12497500:p:end");

    const mints = await sigma.readMintsByCoordinate(regionId);
    expect(mints).toHaveLength(2);
    expect(sigmaCounter.calls).toBe(2);

    const slice = buildSliceFromForms({
      forms: expandedSigma.forms,
      outputNode: expandedSigma.forms.at(-1)!,
      mints,
    });
    expect(slice.points).toHaveLength(2);
    expect(slice.program).toContain("5000");

    // Hermetic replay from frozen Σ playback never re-invokes the live port.
    const replayCounter = { calls: 0 };
    const replayCap = makeTestCapability(replayCounter);
    const playback = await sigma.toPlayback(regionId);
    const replayed = await replayProgramWithPlayback({
      source: code,
      playback,
      wireframe: sigmaSetup.wfOpts,
      basePacks: [replayCap],
    });
    expect(replayCounter.calls).toBe(0);
    expect(replayed.value).toBe("p:begin:12497500:p:end");
  });
});
