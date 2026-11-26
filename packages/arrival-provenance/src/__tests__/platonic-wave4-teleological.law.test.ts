/**
 * Wave 4 Law Suite — Teleological Provenance, `ResultHandle.fromSigma`, `buildUneval` & `groundingVerdictFromSigma`:
 * - P15 parity of `ResultHandle.fromSigma` vs `EvalTrace` `ResultHandle` across `whyOf`, `whereOf`,
 *   `howOf`, `dagOf`, `blastOf`, `groundedOf`, `attestOf`, and `arrivalReflectCapability` Scheme verbs
 * - Lazy single-flight, `AbortSignal` isolation, and zero live port re-invocations during queries
 * - Unified `buildUneval` in `(Wireframe, Σ)` mode (`eagerStamps: false` + `ReplayScopeError` playback fallback)
 * - `groundingVerdictFromSigma` P15 parity (`signable`, `unsigned`, typed laundering, `scoped`, `attestation`)
 * - 5,000-step DO memory budget law (`ResultHandle.fromSigma` from 2 Σ records)
 */
import { describe, expect, it } from "vitest";
import { type CallCtx, deepProvenance, EnvCapability, exec, execState, LexicalScope, toJS } from "@here.build/arrival";
import { EvalTrace, flushEmission, parseProgram, SigmaStore } from "@here.build/arrival/provenance";
import { buildUneval, lastTopLevelForm } from "../analysis.js";
import {
  arrivalReflectCapability,
  attestOf,
  blastOf,
  dagOf,
  groundedOf,
  howOf,
  ResultHandle,
  whereOf,
  whyOf,
} from "../reflect.js";
import { groundingVerdict, groundingVerdictFromSigma } from "../verdict.js";

let seq = 0;

function makeCapability(counter: { calls: number }) {
  return EnvCapability.define("wave4-teleological/ports", {
    symbols: (symbol, sz) => ({
      "evidence-read": symbol.rosetta`evidence-read: deterministic Rosetta-IN source`(
        { input: [sz.string], output: [sz.string], provenance: "source" },
        function (this: CallCtx, q: string) {
          counter.calls += 1;
          return `SRC:${q}`;
        },
      ),
      "check-flag": symbol.rosetta`check-flag: deterministic boolean predicate source`(
        { input: [sz.string], output: [sz.boolean], provenance: "source" },
        function (this: CallCtx, flag: string) {
          counter.calls += 1;
          return flag === "yes";
        },
      ),
      "fetch-rec": symbol.rosetta`fetch-rec: deterministic record source`(
        { input: [sz.string], output: [sz.dynamic], provenance: "source" },
        function (this: CallCtx, tag: string) {
          counter.calls += 1;
          return { label: `L:${tag}`, extra: 99 };
        },
      ),
    }),
  });
}

async function runBoth(source: string, options?: { readonly silent?: boolean; readonly eagerStamps?: boolean }) {
  const oracleCounter = { calls: 0 };
  const oracleCap = makeCapability(oracleCounter);
  const oracleScope = LexicalScope.fresh(`wave4-oracle-${seq++}`);
  const trace = new EvalTrace();
  const oracleState = await execState(source, {
    scope: oracleScope,
    tap: trace,
    capabilities: [oracleCap],
    budgetMs: 30_000,
    ...(options?.silent === undefined ? {} : { silent: options.silent }),
    ...(options?.eagerStamps === undefined ? {} : { eagerStamps: options.eagerStamps }),
  });
  const oracleOut = lastTopLevelForm(trace);
  const oracleHandle = new ResultHandle(oracleState.values.at(-1), async () => ({
    trace,
    outputNode: oracleOut,
  }));

  const sigmaCounter = { calls: 0 };
  const sigmaCap = makeCapability(sigmaCounter);
  const sigmaScope = LexicalScope.fresh(`wave4-sigma-${seq++}`);
  const sigma = new SigmaStore();
  const regionId = `wave4-region-${seq++}`;
  const emission = sigma.emissionFor(regionId, {
    templateHash: regionId,
    ordinalPath: [0],
    regionEpoch: "e0",
  });
  const sigmaState = await execState(source, {
    scope: sigmaScope,
    emission,
    capabilities: [sigmaCap],
    budgetMs: 30_000,
    ...(options?.silent === undefined ? {} : { silent: options.silent }),
    ...(options?.eagerStamps === undefined ? {} : { eagerStamps: options.eagerStamps }),
  });
  await flushEmission(emission);
  const parsed = await parseProgram(source);
  const sigmaHandle = ResultHandle.fromSigma({
    value: sigmaState.values.at(-1),
    sigma,
    regionId,
    source,
    forms: parsed.forms,
    basePacks: [sigmaCap],
    ...(options?.eagerStamps === undefined ? {} : { eagerStamps: options.eagerStamps }),
  });

  return {
    trace,
    oracleOut,
    oracleHandle,
    oracleState,
    oracleScope,
    oracleCap,
    sigma,
    regionId,
    sigmaHandle,
    sigmaState,
    sigmaScope,
    sigmaCap,
    sigmaCounter,
    forms: parsed.forms,
  };
}

describe("Wave 4 — ResultHandle.fromSigma, Teleological Verbs, buildUneval & Verdict Laws", () => {
  it.each([
    {
      label: "1a. sequential chain with dead define",
      source: `(define unused-dead (evidence-read "dead"))
(define a (evidence-read "alpha"))
(define b (evidence-read "beta"))
(string-append a "|" b)`,
      expectedWhereCount: 2,
      expectedWhyCount: 2,
      excludedSiteSubstr: undefined,
    },
    {
      label: "1b. conditional branch omits untaken arm",
      source: `(define flag (check-flag "yes"))
(if flag (evidence-read "taken") (evidence-read "skipped"))`,
      expectedWhereCount: 2,
      expectedWhyCount: 2,
      excludedSiteSubstr: "2:34",
    },
    {
      label: "1c. map fan-out with :field projection",
      source: `(define items (list "k1" "k2"))
(map (lambda (x) (:label (fetch-rec x))) items)`,
      expectedWhereCount: 1,
      expectedWhyCount: 2,
      excludedSiteSubstr: undefined,
    },
  ])("1. P15 parity ($label)", async ({ source, expectedWhereCount, expectedWhyCount, excludedSiteSubstr }) => {
    const run = await runBoth(source);
    const view = await run.sigmaHandle.teleological();
    expect(view.kind).toBe("wireframe");

    const sigmaWhere = await whereOf(run.sigmaHandle);
    expect(sigmaWhere).toEqual(await whereOf(run.oracleHandle));
    expect(sigmaWhere).toHaveLength(expectedWhereCount);
    if (excludedSiteSubstr !== undefined) {
      expect(sigmaWhere.some((s) => s.includes(excludedSiteSubstr))).toBe(false);
    }

    const sigmaWhy = await whyOf(run.sigmaHandle);
    expect(sigmaWhy).toHaveLength(expectedWhyCount);
    expect(sigmaWhy.length).toBe((await whyOf(run.oracleHandle)).length);

    expect(await howOf(run.sigmaHandle)).toBe(await howOf(run.oracleHandle));
    expect(await dagOf(run.sigmaHandle)).toBe(await dagOf(run.oracleHandle));
    expect(await blastOf(run.sigmaHandle, sigmaWhere[0]!)).toEqual(await blastOf(run.oracleHandle, sigmaWhere[0]!));
    expect(await groundedOf(run.sigmaHandle)).toBe(await groundedOf(run.oracleHandle));
    expect(await attestOf(run.sigmaHandle)).toBe(await attestOf(run.oracleHandle));
  });

  it("1d. arrivalReflectCapability Scheme verbs execute on ResultHandle.fromSigma", async () => {
    const source = `(define a (evidence-read "one"))
(define b (evidence-read "two"))
(string-append a "+" b)`;
    const run = await runBoth(source);
    const jsValue = toJS(run.sigmaState.values.at(-1)!);
    const wireSafeHandle = ResultHandle.fromSigma({
      value: jsValue,
      sigma: run.sigma,
      regionId: run.regionId,
      source,
      forms: run.forms,
      basePacks: [run.sigmaCap],
    });

    const handleCap = EnvCapability.define("wave4-teleological/handle-box", {
      symbols: (sym, sz) => ({
        "wave4/handle": sym.rosetta`wave4/handle: returns boxed ResultHandle`(
          { input: [], output: [sz.instance(ResultHandle)] },
          function (this: CallCtx) {
            return wireSafeHandle;
          },
        ),
      }),
    });

    const [rv] = await exec(`(result-value (wave4/handle))`, {
      capabilities: [arrivalReflectCapability, handleCap],
    });
    expect(rv).toBe("SRC:one+SRC:two");

    const [whyScheme] = await exec(`(why (wave4/handle))`, {
      capabilities: [arrivalReflectCapability, handleCap],
    });
    expect(Array.isArray(whyScheme)).toBe(true);
    expect((whyScheme as number[]).length).toBe(2);

    const [whereScheme] = await exec(`(where (wave4/handle))`, {
      capabilities: [arrivalReflectCapability, handleCap],
    });
    const sites = whereScheme as string[];
    expect(sites).toHaveLength(2);

    const [howScheme] = await exec(`(how (wave4/handle))`, {
      capabilities: [arrivalReflectCapability, handleCap],
    });
    expect(typeof howScheme).toBe("string");

    const [dagScheme] = await exec(`(dag (wave4/handle))`, {
      capabilities: [arrivalReflectCapability, handleCap],
    });
    expect(typeof dagScheme).toBe("string");

    const [blastScheme] = await exec(`(blast (wave4/handle) ${JSON.stringify(sites[0]!)})`, {
      capabilities: [arrivalReflectCapability, handleCap],
    });
    expect(Array.isArray(blastScheme)).toBe(true);

    const [groundedScheme] = await exec(`(grounded? (wave4/handle))`, {
      capabilities: [arrivalReflectCapability, handleCap],
    });
    expect(typeof groundedScheme).toBe("string");

    const [attestScheme] = await exec(`(attest (wave4/handle))`, {
      capabilities: [arrivalReflectCapability, handleCap],
    });
    expect(typeof attestScheme).toBe("string");
  });

  it("2. lazy single-flight & AbortSignal isolation incur zero live port re-invocations", async () => {
    const source = `(define a (evidence-read "p1"))
(define b (evidence-read "p2"))
(string-append a ":" b)`;
    const run = await runBoth(source);
    const callsAfterRun = run.sigmaCounter.calls;
    expect(callsAfterRun).toBe(2);

    const aborted = new AbortController();
    aborted.abort(new Error("caller aborted"));
    await expect(whyOf(run.sigmaHandle, aborted.signal)).rejects.toThrow(/aborted/);

    const [whyRes, whereRes, howRes, dagRes, groundedRes, attestRes] = await Promise.all([
      whyOf(run.sigmaHandle),
      whereOf(run.sigmaHandle),
      howOf(run.sigmaHandle),
      dagOf(run.sigmaHandle),
      groundedOf(run.sigmaHandle),
      attestOf(run.sigmaHandle),
    ]);
    const blastRes = await blastOf(run.sigmaHandle, whereRes[0]!);
    const oracleBlastRes = await blastOf(run.oracleHandle, whereRes[0]!);

    expect(whyRes).toHaveLength(2);
    expect(whereRes).toHaveLength(2);
    expect(typeof howRes).toBe("string");
    expect(typeof dagRes).toBe("string");
    expect(blastRes).toEqual(oracleBlastRes);
    expect(typeof groundedRes).toBe("string");
    expect(typeof attestRes).toBe("string");
    expect(run.sigmaCounter.calls).toBe(callsAfterRun);
  });

  it("3. unified buildUneval in (Wireframe, Σ) mode with eagerStamps: false matches legacy EvalTrace", async () => {
    const source = `(define dead-noise (evidence-read "noise"))
(define a (string-upcase (evidence-read "keep-a")))
(define b (string-upcase (evidence-read "keep-b")))
(list a b)`;
    const run = await runBoth(source, { eagerStamps: false });
    expect(deepProvenance(run.sigmaState.values.at(-1)).size).toBe(0);

    const oracleUneval = buildUneval({
      scope: run.oracleScope,
      result: run.oracleState.values.at(-1),
      trace: run.trace,
      source,
      forms: run.forms,
    });

    const sigmaUneval = buildUneval({
      scope: run.sigmaScope,
      result: run.sigmaState.values.at(-1),
      sigma: run.sigma,
      regionId: run.regionId,
      source,
      forms: run.forms,
      basePacks: [run.sigmaCap],
      eagerStamps: false,
    });

    const oracleMain = await oracleUneval.uneval("result");
    const sigmaMain = await sigmaUneval.uneval("result");
    expect(sigmaMain.program).toBe(oracleMain.program);
    expect(sigmaMain.program).not.toContain("dead-noise");
    expect(sigmaMain.scopeIds).toEqual(oracleMain.scopeIds);
    expect(sigmaMain.points.length).toBe(oracleMain.points.length);

    const oracleSub = await oracleUneval.uneval("(car result)");
    const sigmaSub = await sigmaUneval.uneval("(car result)");
    expect(sigmaSub.program).toBe(oracleSub.program);
    expect(sigmaSub.scopeIds).toEqual(oracleSub.scopeIds);

    // Miss #2: port-crossing loop triggers ReplayScopeError -> replayProgramWithPlayback fallback with 0 live re-calls
    const loopSource = `(define unused (evidence-read "dead-in-loop"))
(define out
  (let loop ((i 0) (acc ""))
    (if (= i 2)
        (string-upcase acc)
        (loop (+ i 1) (string-append acc (evidence-read (number->string i)))))))
out`;
    const loopRun = await runBoth(loopSource, { eagerStamps: false });
    const callsBeforeUneval = loopRun.sigmaCounter.calls;
    expect(callsBeforeUneval).toBe(3);
    expect(deepProvenance(loopRun.sigmaState.values.at(-1)).size).toBe(0);

    const loopUneval = buildUneval({
      scope: loopRun.sigmaScope,
      result: loopRun.sigmaState.values.at(-1),
      sigma: loopRun.sigma,
      regionId: loopRun.regionId,
      source: loopSource,
      forms: loopRun.forms,
      basePacks: [loopRun.sigmaCap],
      eagerStamps: false,
    });
    const loopSlice = await loopUneval.uneval("result");
    expect(loopSlice.points).toHaveLength(2);
    expect(loopSlice.program).not.toContain("dead-in-loop");
    expect(loopRun.sigmaCounter.calls).toBe(callsBeforeUneval);
  });

  it.each([
    {
      label: "signable",
      source: `(define x (evidence-read "ok"))
x`,
      expectedVerdict: "signable" as const,
      expectedChecks: { grounding: "pass" as const, typedLiteral: "pass" as const },
      hasReverseChain: true,
      resultOverride: undefined as unknown,
      focusLimit: undefined as number | undefined,
      attestation: undefined as "required" | undefined,
    },
    {
      label: "unsigned hollow literal",
      source: `(define unused (evidence-read "ignored"))
"literal-only"`,
      expectedVerdict: "unsigned" as const,
      expectedChecks: undefined,
      hasReverseChain: undefined,
      resultOverride: undefined,
      focusLimit: undefined,
      attestation: undefined,
    },
    {
      label: "unsigned forged value",
      source: `(define x (evidence-read "ok"))
x`,
      expectedVerdict: "unsigned" as const,
      expectedChecks: { grounding: "fail" as const },
      hasReverseChain: undefined,
      resultOverride: "forged-answer",
      focusLimit: undefined,
      attestation: undefined,
    },
    {
      label: "unsigned typed-literal laundering",
      source: `(define _ignored "SRC:ok")
(evidence-read "ok")`,
      expectedVerdict: "unsigned" as const,
      expectedChecks: { grounding: "pass" as const, typedLiteral: "fail" as const },
      hasReverseChain: false,
      resultOverride: undefined,
      focusLimit: undefined,
      attestation: undefined,
    },
    {
      label: "scoped via focusLimit",
      source: `(list (evidence-read "l1") (evidence-read "l2"))`,
      expectedVerdict: "scoped" as const,
      expectedChecks: undefined,
      hasReverseChain: undefined,
      resultOverride: undefined,
      focusLimit: 1,
      attestation: undefined,
    },
    {
      label: "unsigned under attestation required",
      source: `(string-append (evidence-read "a") "!")`,
      expectedVerdict: "unsigned" as const,
      expectedChecks: undefined,
      hasReverseChain: true,
      resultOverride: undefined,
      focusLimit: undefined,
      attestation: "required" as const,
    },
  ])(
    "4. groundingVerdictFromSigma P15 parity ($label)",
    async ({ source, expectedVerdict, expectedChecks, hasReverseChain, resultOverride, focusLimit, attestation }) => {
      const run = await runBoth(source);
      const oracleResult = resultOverride === undefined ? run.oracleState.values.at(-1) : resultOverride;
      const sigmaResult = resultOverride === undefined ? run.sigmaState.values.at(-1) : resultOverride;
      const commonOpts = {
        ...(focusLimit === undefined ? {} : { focusLimit }),
        ...(attestation === undefined ? {} : { attestation }),
      };

      const oracleV = groundingVerdict({
        result: oracleResult,
        trace: run.trace,
        source,
        forms: run.forms,
        ...commonOpts,
      });
      const sigmaV = await groundingVerdictFromSigma({
        result: sigmaResult,
        sigma: run.sigma,
        regionId: run.regionId,
        source,
        forms: run.forms,
        ...commonOpts,
      });

      expect(sigmaV.verdict).toBe(expectedVerdict);
      expect(sigmaV.verdict).toBe(oracleV.verdict);
      expect(sigmaV.checks).toEqual(oracleV.checks);
      if (expectedChecks !== undefined) {
        expect(sigmaV.checks).toMatchObject(expectedChecks);
      }
      if (hasReverseChain === true) {
        expect(sigmaV.reverseChain).toBeDefined();
        expect(sigmaV.reverseChain!.program).toBe(oracleV.reverseChain!.program);
        expect(sigmaV.reverseChain!.scopeIds).toEqual(oracleV.reverseChain!.scopeIds);
        expect(sigmaV.reverseChain!.points.length).toBe(oracleV.reverseChain!.points.length);
      } else if (hasReverseChain === false) {
        expect(sigmaV.reverseChain).toBeUndefined();
      }
    },
  );

  it("5. 5,000-step DO memory budget: ResultHandle.fromSigma succeeds from 2 Σ records with 0 re-calls", async () => {
    const source = `(define head (evidence-read "start"))
(define sum
  (let loop ((i 0) (acc 0))
    (if (= i 5000)
        acc
        (loop (+ i 1) (+ acc i)))))
(define tail (evidence-read "finish"))
(string-append head ":" (number->string sum) ":" tail)`;

    // Zero-tap SigmaStore keeps only 2 crossing records and answers all teleological verbs.
    const counter = { calls: 0 };
    const cap = makeCapability(counter);
    const sigma = new SigmaStore();
    const regionId = `wave4-budget-ok-${seq++}`;
    const emission = sigma.emissionFor(regionId, {
      templateHash: regionId,
      ordinalPath: [0],
      regionEpoch: "e0",
    });
    const state = await execState(source, {
      scope: LexicalScope.fresh(`wave4-budget-sigma-${seq++}`),
      emission,
      capabilities: [cap],
      budgetMs: 30_000,
    });
    await flushEmission(emission);
    expect(toJS(state.values.at(-1)!)).toBe("SRC:start:12497500:SRC:finish");

    const mints = await sigma.readMintsByCoordinate(regionId);
    expect(mints).toHaveLength(2);
    expect(counter.calls).toBe(2);

    const parsed = await parseProgram(source);
    const handle = ResultHandle.fromSigma({
      value: state.values.at(-1),
      sigma,
      regionId,
      source,
      forms: parsed.forms,
      basePacks: [cap],
    });

    const sites = await whereOf(handle);
    expect(sites).toHaveLength(2);
    expect(await whyOf(handle)).toHaveLength(2);
    expect(typeof (await dagOf(handle))).toBe("string");
    expect(typeof (await groundedOf(handle))).toBe("string");
    expect(typeof (await attestOf(handle))).toBe("string");
    expect(counter.calls).toBe(2);
  });
});
