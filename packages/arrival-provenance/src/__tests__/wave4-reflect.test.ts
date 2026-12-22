import {
  EnvCapability,
  LexicalScope,
  type SymbolDeclaration,
  exec,
  execState,
  symbol,
  toJS,
  z,
} from "@here.build/arrival";
import { contractOf } from "@here.build/arrival/lsp-internals";
import { APair, AString, nil, theVoid } from "@here.build/arrival/reflect-internals";
import { signatureOf } from "@here.build/arrival/type-layer";
import { parseSyntax } from "@here.build/arrival-syntax";
import { describe, expect, it, vi } from "vitest";

import { lastTopLevelForm } from "../analysis.js";
import { EvalTrace, traceToRegions } from "../index.js";
import { resumeExec, SigmaStore } from "@here.build/arrival/provenance";
import { arrivalReflectCapability } from "../reflect/capability.js";
import {
  REFLECT_VERBS,
  attestOf,
  blastOf,
  circuitOf,
  dagOf,
  groundedOf,
  howOf,
  parseFieldPathArg,
  whereOf,
  whyOf,
} from "../reflect/handle-provenance.js";
import { ResultHandle, is_result_handle, type AttestedField, type AttestedLeaf } from "../reflect/result-handle.js";
import { WireUnsafeError, assertWireSafe, isWireSafe } from "../reflect/wire-safe.js";

let seq = 0;

const evidenceCap = EnvCapability.define("test/wave4-evidence", {
  symbols: (sym, schema) => ({
    "evidence-read": sym.rosetta`evidence-read: deterministic source`(
      { input: [schema.string], output: [schema.string] },
      (q: string) => `SRC:${q}`,
    ),
  }),
});

async function runTraced(source: string): Promise<{
  trace: EvalTrace;
  outputNode: unknown;
  boxed: unknown;
  peeled: unknown;
}> {
  const scope = LexicalScope.fresh(`wave4-reflect-${seq++}`);
  const trace = new EvalTrace();
  const { values } = await execState(source, {
    scope,
    tap: trace,
    capabilities: [evidenceCap],
  });
  const boxed = values.at(-1);
  if (boxed === undefined) throw new Error("expected non-empty program");
  return {
    trace,
    outputNode: lastTopLevelForm(trace),
    boxed,
    peeled: toJS(boxed),
  };
}

function makeHandleCapability(handle: ResultHandle): EnvCapability<Record<string, never>, Record<string, never>> {
  return EnvCapability.define(`test/wave4-handle-${seq++}`, {
    symbols: (sym, schema) => ({
      "audit/handle": sym.rosetta`audit/handle: fixture handle`(
        { input: [], output: [schema.pipe(schema.instance(ResultHandle))], effectful: false },
        () => handle,
      ),
    }),
  });
}

describe("Wave 4 — 1. Polyglot :at & positional <path> decoding", () => {
  it("forwards :at and positional paths across circuit, grounded?, and attest", async () => {
    const circuitSpy = vi.fn((path?: readonly (string | number)[]) =>
      path ? `(circuit-field ${JSON.stringify(path)})` : "(circuit-root)",
    );
    const fieldSpy = vi.fn(
      async (path: readonly (string | number)[]): Promise<AttestedField> => ({
        at: path,
        verdict: { kind: "content-attested" },
        cone: `(cone ${JSON.stringify(path)})`,
      }),
    );
    const attestAllSpy = vi.fn(
      async (): Promise<readonly AttestedLeaf[]> => [
        { path: 0, at: ["root"], display: '"ok"', verdict: { kind: "content-attested" } },
      ],
    );

    const handle = new ResultHandle({ a: ["ok"] }, undefined, {
      circuitProvider: circuitSpy,
      attestFieldProvider: fieldSpy,
      attestProvider: attestAllSpy,
    });
    const handleCap = makeHandleCapability(handle);
    const run = async (expr: string, signal?: AbortSignal) => {
      const [out] = await exec(expr, { capabilities: [arrivalReflectCapability, handleCap], signal });
      return String(out);
    };

    expect(await run(`(circuit (audit/handle))`)).toBe("(circuit-root)");
    expect(circuitSpy).toHaveBeenLastCalledWith(undefined);

    const abortedCtrl = new AbortController();
    abortedCtrl.abort(new Error("circuit-aborted"));
    await expect(run(`(circuit (audit/handle) :at "ok")`, abortedCtrl.signal)).rejects.toThrow();

    const validCalls: Array<[string, readonly (string | number)[]]> = [
      [`(circuit (audit/handle) :at "ok")`, ["ok"]],
      [`(circuit (audit/handle) #:at "ok")`, ["ok"]],
      [`(circuit (audit/handle) :at :ok)`, ["ok"]],
      [`(circuit (audit/handle) :at 0)`, [0]],
      [`(circuit (audit/handle) :at '())`, []],
      [`(circuit (audit/handle) :at (list "a" 0))`, ["a", 0]],
      [`(circuit (audit/handle) :at '(:a 0))`, ["a", 0]],
      [`(circuit (audit/handle) :at ["a" 0])`, ["a", 0]],
      [`(circuit (audit/handle) :at #("a" 0))`, ["a", 0]],
      [`(circuit (audit/handle) "ok")`, ["ok"]],
      [`(circuit (audit/handle) :ok)`, ["ok"]],
      [`(circuit (audit/handle) 'ok)`, ["ok"]],
      [`(circuit (audit/handle) 0)`, [0]],
      [`(circuit (audit/handle) '())`, []],
      [`(circuit (audit/handle) (list "a" 0))`, ["a", 0]],
      [`(circuit (audit/handle) (list :ok))`, ["ok"]],
    ];

    for (const [expr, expectedPath] of validCalls) {
      circuitSpy.mockClear();
      await run(expr);
      expect(circuitSpy).toHaveBeenCalledTimes(1);
      expect(circuitSpy).toHaveBeenCalledWith(expectedPath);
    }

    for (const verb of ["grounded?", "attest"] as const) {
      for (const expr of [
        `(${verb} (audit/handle) :at (list "a" 0))`,
        `(${verb} (audit/handle) :ok)`,
        `(${verb} (audit/handle) (list "a" 0))`,
      ]) {
        fieldSpy.mockClear();
        const sexpr = await run(expr);
        expect(fieldSpy).toHaveBeenCalledTimes(1);
        expect(sexpr).toContain("content-attested");
      }
    }

    const badCalls = [
      `(circuit (audit/handle) :at)`,
      `(circuit (audit/handle) :foo "ok")`,
      `(circuit (audit/handle) "a" "b")`,
      `(circuit (audit/handle) :at "a" "b")`,
      `(circuit (audit/handle) -1)`,
      `(circuit (audit/handle) 1.5)`,
      `(circuit (audit/handle) +inf.0)`,
      `(circuit (audit/handle) +nan.0)`,
      `(circuit (audit/handle) 1/2)`,
      `(circuit (audit/handle) #t)`,
      `(circuit (audit/handle) (cons "a" "b"))`,
    ];
    for (const expr of badCalls) {
      await expect(run(expr)).rejects.toThrow();
    }
  });

  it("parseFieldPathArg accepts JSON + Scheme forms and rejects malformed paths", () => {
    expect(parseFieldPathArg(undefined)).toBeUndefined();
    expect(parseFieldPathArg(`"score"`)).toEqual(["score"]);
    expect(parseFieldPathArg(`0`)).toEqual([0]);
    expect(parseFieldPathArg(`["scores", 0]`)).toEqual(["scores", 0]);
    expect(parseFieldPathArg(`[]`)).toEqual([]);

    expect(parseFieldPathArg(`:score`)).toEqual(["score"]);
    expect(parseFieldPathArg(`#:score`)).toEqual(["score"]);
    expect(parseFieldPathArg(`()`)).toEqual([]);
    expect(parseFieldPathArg(`("scores" 0)`)).toEqual(["scores", 0]);
    expect(parseFieldPathArg(`(:scores 0)`)).toEqual(["scores", 0]);
    expect(parseFieldPathArg(`(scores 0)`)).toEqual(["scores", 0]);
    expect(parseFieldPathArg(`#("scores" 0)`)).toEqual(["scores", 0]);
    expect(parseFieldPathArg(`["scores" 0]`)).toEqual(["scores", 0]);

    for (const bad of [
      `-1`,
      `1.5`,
      `[-1]`,
      `[1.5]`,
      `(-1)`,
      `(1.5)`,
      `Infinity`,
      `-Infinity`,
      `NaN`,
      `+inf.0`,
      `+nan.0`,
      `true`,
      `null`,
      `{}`,
      `not-json-garbage`,
      `("a" . "b")`,
    ]) {
      expect(() => parseFieldPathArg(bad)).toThrow(TypeError);
    }
  });
});

describe("Wave 4 — 2. Real Scheme lists, strict arity, signatureOf, dag docstring", () => {
  it("why/where/blast return real Scheme proper lists, not vectors, including empty lists", async () => {
    const pureRun = await runTraced(`42`);
    const pureHandle = new ResultHandle(pureRun.peeled, async () => ({
      trace: pureRun.trace,
      outputNode: pureRun.outputNode,
    }));

    const pipeRun = await runTraced(`(define a (evidence-read "x")) (define b (evidence-read a)) b`);
    const pipeHandle = new ResultHandle(pipeRun.peeled, async () => ({
      trace: pipeRun.trace,
      outputNode: pipeRun.outputNode,
    }));
    const [firstWhere] = await whereOf(pipeHandle);
    expect(firstWhere).toBeDefined();

    const pureCap = EnvCapability.define("test/wave4-pure-h", {
      symbols: (sym, schema) => ({
        "audit/pure": sym.rosetta`audit/pure: box`(
          { input: [], output: [schema.instance(ResultHandle)] },
          () => pureHandle,
        ),
        "audit/pipe": sym.rosetta`audit/pipe: box`(
          { input: [], output: [schema.instance(ResultHandle)] },
          () => pipeHandle,
        ),
      }),
    });

    const [flags] = await exec(
      `(list
        (list? (why (audit/pure)))
        (vector? (why (audit/pure)))
        (list? (why (audit/pipe)))
        (vector? (why (audit/pipe)))
        (list? (where (audit/pipe)))
        (vector? (where (audit/pipe)))
        (list? (blast (audit/pipe) ${JSON.stringify(firstWhere)}))
        (vector? (blast (audit/pipe) ${JSON.stringify(firstWhere)})))`,
      { capabilities: [arrivalReflectCapability, pureCap] },
    );
    expect(flags).toEqual([true, false, true, false, true, false, true, false]);
  });

  it("enforces strict fixed arity on unary verbs & blast, and rejects missing node in REFLECT_VERBS.blast", async () => {
    const run = await runTraced(`(evidence-read "k")`);
    const handle = new ResultHandle(run.peeled, async () => ({
      trace: run.trace,
      outputNode: run.outputNode,
    }));
    const handleCap = makeHandleCapability(handle);

    for (const expr of [
      `(why (audit/handle) 1)`,
      `(where (audit/handle) 1)`,
      `(how (audit/handle) 1)`,
      `(dag (audit/handle) 1)`,
      `(result-value (audit/handle) 1)`,
      `(blast (audit/handle))`,
      `(blast (audit/handle) 42)`,
      `(blast (audit/handle) "a" "b")`,
    ]) {
      await expect(exec(expr, { capabilities: [arrivalReflectCapability, handleCap] })).rejects.toThrow();
    }

    const blastVerb = REFLECT_VERBS.find((v) => v.name === "blast");
    expect(blastVerb).toBeDefined();
    await expect(Promise.resolve().then(() => blastVerb!.fn(handle, undefined))).rejects.toThrow(TypeError);
  });

  it("harvests valid TS signatures via signatureOf and removes stale partial-trace claim on timeout from dag docs", () => {
    const symbolsSpec = arrivalReflectCapability.spec.symbols as
      | ((s: typeof symbol, schema: typeof z) => Record<string, SymbolDeclaration>)
      | Record<string, SymbolDeclaration>
      | undefined;
    const defs = typeof symbolsSpec === "function" ? symbolsSpec(symbol, z) : (symbolsSpec ?? {});
    for (const [name, def] of Object.entries(defs)) {
      const entity = contractOf(def);
      expect(entity, `missing contract for ${name}`).toBeDefined();
      const sig = signatureOf(entity!);
      expect(sig).toContain("=> Promise<");
      expect(sig).not.toMatch(/:\s*(list|sexpr)\b/);
    }

    const dagDef = defs["dag"]!;
    const dagEntity = contractOf(dagDef);
    const dagDoc = dagEntity !== undefined && "doc" in dagEntity ? dagEntity.doc : undefined;
    expect(dagDoc).not.toMatch(/__timeout__|partial trace/i);
    const dagVerb = REFLECT_VERBS.find((v) => v.name === "dag");
    expect(dagVerb?.description).not.toMatch(/__timeout__|partial trace/i);
  });
});

describe("Wave 4 — 3. (result-value h) isolation & wire-safe.ts hardening", () => {
  it("(result-value h) has provenance 'pipe', never mints a provenance point, and detaches R9 egress proxies", async () => {
    const childScope = LexicalScope.fresh(`wave4-child-${seq++}`);
    const childTrace = new EvalTrace();
    const { values: childValues } = await execState(`(list (evidence-read "secret") "unverified")`, {
      scope: childScope,
      tap: childTrace,
      capabilities: [evidenceCap],
    });
    const childBox = childValues.at(-1)!;
    const childPeeled = toJS(childBox);

    expect(isWireSafe(childPeeled)).toBe(false);
    expect(() => assertWireSafe(childPeeled, "child.out")).toThrow(WireUnsafeError);
    expect(() => assertWireSafe(childPeeled, "child.out")).toThrow(/egress proxy/i);

    const handle = new ResultHandle(childPeeled);
    expect(isWireSafe(handle.value)).toBe(true);

    const outerScope = LexicalScope.fresh(`wave4-outer-${seq++}`);
    const outerTrace = new EvalTrace();
    const handleCap = makeHandleCapability(handle);
    const { values: outerValues } = await execState(`(result-value (audit/handle))`, {
      scope: outerScope,
      tap: outerTrace,
      capabilities: [arrivalReflectCapability, handleCap],
    });
    const rvBox = outerValues.at(-1) as { provenance?: ReadonlySet<number> } | undefined;
    expect(outerTrace.invocationLog.some((inv) => inv.isProvenancePoint)).toBe(false);
    expect(rvBox?.provenance?.size ?? 0).toBe(0);
    expect(rvBox).not.toBe(childBox);
    // Child provenance point ids (e.g. from evidence-read in child) must not leak into outer run.
    const childPointIds = childTrace.invocationLog.filter((i) => i.isProvenancePoint).map((i) => i.id);
    expect(childPointIds.length).toBeGreaterThan(0);
    for (const id of childPointIds) {
      expect(rvBox?.provenance?.has(id)).toBe(false);
    }

    // Even a ResultHandle forced with a wire-unsafe value throws WireUnsafeError (never WorldFlipError).
    for (const badVal of [new AString("raw"), { fn: () => 1 }, { sym: Symbol("leak") }]) {
      const badHandle = new ResultHandle(badVal);
      const badCap = makeHandleCapability(badHandle);
      let caught: unknown;
      try {
        await exec(`(result-value (audit/handle))`, { capabilities: [arrivalReflectCapability, badCap] });
      } catch (error) {
        caught = error;
      }
      expect(caught).toBeInstanceOf(Error);
      const cause = (caught as { cause?: unknown }).cause ?? caught;
      expect(cause).toBeInstanceOf(WireUnsafeError);
    }
  });

  it("isWireSafe / assertWireSafe reject bigint, cycles, array expandos, Symbol keys, handles, while allowing shared DAGs", () => {
    const sharedLeaf = { x: 1 };
    expect(isWireSafe([sharedLeaf, sharedLeaf])).toBe(true);
    expect(() => assertWireSafe([sharedLeaf, sharedLeaf], "root")).not.toThrow();

    const cycArr: unknown[] = [];
    cycArr.push(cycArr);
    const cycObj: Record<string, unknown> = {};
    cycObj.self = cycObj;

    const expandoFn = Object.assign([1], { fn: () => {} });
    const expandoStr = Object.assign([1], { extra: 1 });
    const expandoNonEnum = [1];
    Object.defineProperty(expandoNonEnum, "hidden", { value: 2, enumerable: false });

    const arrWithSym = Object.assign([1], { [Symbol("k")]: 1 });
    const objWithSym = { [Symbol("k")]: 1 };
    const u8WithSym = Object.assign(new Uint8Array([1, 2]), { [Symbol("k")]: 1 });
    const u8WithExpando = Object.assign(new Uint8Array([1, 2]), { extra: 1 });

    const unsafeValues = [
      1n,
      { a: 1n },
      cycArr,
      cycObj,
      expandoFn,
      expandoStr,
      expandoNonEnum,
      arrWithSym,
      objWithSym,
      u8WithSym,
      u8WithExpando,
      new ResultHandle(1),
    ];

    for (const bad of unsafeValues) {
      expect(isWireSafe(bad)).toBe(false);
      expect(() => assertWireSafe(bad, "root")).toThrow(WireUnsafeError);
    }

    const nestedFn = () => "closure";
    try {
      assertWireSafe({ a: [1, nestedFn] }, "root");
      expect.fail("expected WireUnsafeError");
    } catch (error) {
      expect(error).toBeInstanceOf(WireUnsafeError);
      const werr = error as WireUnsafeError;
      expect(werr.where).toBe("root.a[1]");
      expect(werr.value).toBe(nestedFn);
      expect(werr.message).toMatch(/closure\/function/);
    }
  });
});

describe("Wave 4 — 4. ResultHandle sealing, single-flight, and AbortSignal", () => {
  it("uses an unforgeable private brand and freezes handle + capabilities while preserving Object.hasOwn", () => {
    const forged = { [Symbol.for("arrival.ResultHandle")]: true };
    expect(is_result_handle(forged)).toBe(false);

    const h = new ResultHandle(123, async () => ({ trace: new EvalTrace(), outputNode: null }), {
      boxedValue: undefined,
    });
    expect(is_result_handle(h)).toBe(true);
    expect(Object.isFrozen(h)).toBe(true);
    expect(Object.keys(h)).not.toContain("build");
    expect(h.capabilities).toBeDefined();
    expect(Object.isFrozen(h.capabilities)).toBe(true);
    expect(Object.hasOwn(h.capabilities!, "boxedValue")).toBe(true);
  });

  it("single-flights teleological() and attested() across concurrent callers", async () => {
    const buildSpy = vi.fn(async () => ({ trace: new EvalTrace(), outputNode: null }));
    const attestSpy = vi.fn(
      async (): Promise<readonly AttestedLeaf[]> => [
        { path: 0, at: [], display: "1", verdict: { kind: "content-attested" } },
      ],
    );
    const h = new ResultHandle(1, buildSpy, { attestProvider: attestSpy });

    const [t1, t2] = await Promise.all([h.teleological(), h.teleological()]);
    expect(buildSpy).toHaveBeenCalledTimes(1);
    expect(t1).toBe(t2);

    const [a1, a2] = await Promise.all([h.attested(), h.attested()]);
    expect(attestSpy).toHaveBeenCalledTimes(1);
    expect(a1).toBe(a2);
  });

  it("isolates concurrent aborts, propagates AbortSignal, never poisons on abort, and retries cleanly", async () => {
    let buildCalls = 0;
    const seenSignals: AbortSignal[] = [];
    const build = (signal?: AbortSignal) => {
      buildCalls++;
      if (signal) seenSignals.push(signal);
      return new Promise<{ trace: EvalTrace; outputNode: null }>((resolve, reject) => {
        if (signal?.aborted) {
          reject(signal.reason);
          return;
        }
        const timer = setTimeout(() => resolve({ trace: new EvalTrace(), outputNode: null }), 30);
        signal?.addEventListener(
          "abort",
          () => {
            clearTimeout(timer);
            reject(signal.reason);
          },
          { once: true },
        );
      });
    };

    const h = new ResultHandle(1, build);
    const c1 = new AbortController();
    const pA = h.teleological(c1.signal);
    const pB = h.teleological();
    const stopErr = new Error("user-stop");
    c1.abort(stopErr);

    await expect(pA).rejects.toBe(stopErr);
    await expect(pB).resolves.toMatchObject({ outputNode: null });
    expect(buildCalls).toBe(1);
    expect(seenSignals[0]?.aborted).toBe(false);

    // Sole-waiter abort with non-/abort/i string reason cancels underlying build without poisoning handle.
    let releaseFirst!: () => void;
    let attempt = 0;
    const seenSoleSignals: AbortSignal[] = [];
    const h2 = new ResultHandle(1, (sig?: AbortSignal) => {
      attempt++;
      if (sig) seenSoleSignals.push(sig);
      if (attempt === 1) {
        return new Promise((_resolve, reject) => {
          releaseFirst = () => reject(sig?.reason ?? "aborted");
          sig?.addEventListener("abort", () => releaseFirst(), { once: true });
        });
      }
      return Promise.resolve({ trace: new EvalTrace(), outputNode: null });
    });

    const c2 = new AbortController();
    const first = h2.teleological(c2.signal);
    c2.abort("stop-now");
    await expect(first).rejects.toBe("stop-now");
    expect(seenSoleSignals[0]?.aborted).toBe(true);

    // Handle is NOT poisoned after sole-waiter abort — retry with a fresh signal succeeds.
    await expect(h2.teleological(new AbortController().signal)).resolves.toMatchObject({ outputNode: null });
    expect(attempt).toBe(2);
  });

  it("propagates signal to providers and rethrows cancellation from groundedOf / attestOf", async () => {
    const circuitSpy = vi.fn((_path?: readonly (string | number)[], _signal?: AbortSignal) => "(circuit)");
    const attestSpy = vi.fn(
      async (_signal?: AbortSignal): Promise<readonly AttestedLeaf[]> => [
        { path: 0, at: [], display: "1", verdict: { kind: "content-attested" } },
      ],
    );
    const fieldSpy = vi.fn(
      async (path: readonly (string | number)[], _signal?: AbortSignal): Promise<AttestedField> => ({
        at: path,
        verdict: { kind: "content-attested" },
      }),
    );

    const hLive = new ResultHandle(1, undefined, {
      circuitProvider: circuitSpy,
      attestProvider: attestSpy,
      attestFieldProvider: fieldSpy,
    });
    const liveCtrl = new AbortController();
    await circuitOf(hLive, liveCtrl.signal, ["x"]);
    expect(circuitSpy).toHaveBeenCalledWith(["x"]);
    await groundedOf(hLive, liveCtrl.signal);
    expect(attestSpy).toHaveBeenCalledTimes(1);
    expect(attestSpy.mock.calls[0]?.[0]).toBeInstanceOf(AbortSignal);
    await attestOf(hLive, liveCtrl.signal, ["x"]);
    expect(fieldSpy).toHaveBeenCalledWith(["x"], liveCtrl.signal);

    const aborted = new AbortController();
    const cancelReason = new Error("user-cancelled-operation");
    aborted.abort(cancelReason);

    circuitSpy.mockClear();
    await expect(circuitOf(hLive, aborted.signal, ["x"])).rejects.toBe(cancelReason);
    expect(circuitSpy).not.toHaveBeenCalled();

    const hFallback = new ResultHandle("v", async () => ({ trace: new EvalTrace(), outputNode: null }));
    await expect(groundedOf(hFallback, aborted.signal)).rejects.toBe(cancelReason);
    await expect(attestOf(hFallback, aborted.signal)).rejects.toBe(cancelReason);
    await expect(groundedOf(hLive, aborted.signal)).rejects.toBe(cancelReason);
    await expect(attestOf(hLive, aborted.signal)).rejects.toBe(cancelReason);
    await expect(groundedOf(hLive, aborted.signal, ["x"])).rejects.toBe(cancelReason);
    await expect(attestOf(hLive, aborted.signal, ["x"])).rejects.toBe(cancelReason);
  });
});

describe("Wave 4 — 5. howOf, whereOf, blastOf, groundedOf(:at), and S-expr formatting", () => {
  it("howOf includes terminal expression with and without define so re-execution reproduces output", async () => {
    const singleSource = `(evidence-read "who")`;
    const singleSigma = new SigmaStore();
    const singleRegion = `wave4-how-single-${seq++}`;
    const single = await resumeExec({
      source: singleSource,
      sigma: singleSigma,
      regionId: singleRegion,
      capabilities: [evidenceCap],
    });
    const singleHandle = ResultHandle.fromSigma({
      value: single.value,
      sigma: singleSigma,
      regionId: singleRegion,
      source: singleSource,
      basePacks: [evidenceCap],
      capabilities: { boxedValue: single.boxed },
    });
    const singleHow = await howOf(singleHandle);
    expect(singleHow).toContain(`(evidence-read "who")`);
    const [singleRe] = await exec(singleHow, { capabilities: [evidenceCap] });
    expect(singleRe).toBe("SRC:who");

    const multiSource = `(define x (evidence-read "a")) (string-append x "!")`;
    const multiSigma = new SigmaStore();
    const multiRegion = `wave4-how-multi-${seq++}`;
    const multi = await resumeExec({
      source: multiSource,
      sigma: multiSigma,
      regionId: multiRegion,
      capabilities: [evidenceCap],
    });
    const multiHandle = ResultHandle.fromSigma({
      value: multi.value,
      sigma: multiSigma,
      regionId: multiRegion,
      source: multiSource,
      basePacks: [evidenceCap],
      capabilities: { boxedValue: multi.boxed },
    });
    const multiHow = await howOf(multiHandle);
    expect(multiHow).toContain(`(define x (evidence-read "a"))`);
    expect(multiHow).toContain(`(string-append x "!")`);
    const multiRe = await exec(multiHow, { capabilities: [evidenceCap] });
    expect(multiRe.at(-1)).toBe("SRC:a!");
  });

  it("Gate 2 in leafRows catches typed-literal laundering even without any define", async () => {
    const laundered = await runTraced(`(if (string? (evidence-read "a")) "LAUNDERED" "NO")`);
    const h = new ResultHandle(
      laundered.peeled,
      async () => ({
        trace: laundered.trace,
        outputNode: laundered.outputNode,
      }),
      { boxedValue: laundered.boxed },
    );
    const g = await groundedOf(h);
    expect(g).toContain('(advisory :from "trace-based-grounding" :verdict unsigned');
  });

  it("whereOf aligns with dagOf / blastOf, and blastOf works on region nodes", async () => {
    const singleSource = `(evidence-read "who")`;
    const singleSigma = new SigmaStore();
    const singleRegion = `wave4-where-single-${seq++}`;
    const single = await resumeExec({
      source: singleSource,
      sigma: singleSigma,
      regionId: singleRegion,
      capabilities: [evidenceCap],
    });
    const singleH = ResultHandle.fromSigma({
      value: single.value,
      sigma: singleSigma,
      regionId: singleRegion,
      source: singleSource,
      basePacks: [evidenceCap],
      capabilities: { boxedValue: single.boxed },
    });
    expect(await whereOf(singleH)).toEqual(["evidence-read@1:0"]);

    const pipeSource = `(define a (evidence-read "x")) (define b (evidence-read a)) b`;
    const pipeSigma = new SigmaStore();
    const pipeRegion = `wave4-where-pipe-${seq++}`;
    const pipe = await resumeExec({
      source: pipeSource,
      sigma: pipeSigma,
      regionId: pipeRegion,
      capabilities: [evidenceCap],
    });
    const pipeH = ResultHandle.fromSigma({
      value: pipe.value,
      sigma: pipeSigma,
      regionId: pipeRegion,
      source: pipeSource,
      basePacks: [evidenceCap],
      capabilities: { boxedValue: pipe.boxed },
    });
    const locs = await whereOf(pipeH);
    expect(locs.length).toBeGreaterThanOrEqual(2);
    expect(locs[0]).toMatch(/^evidence-read@/);
    const cone = await blastOf(pipeH, locs[0]!);
    expect(cone).toContain(locs[1]!);

    // Region node blast: unfold (map) node in flow graph (kind "region") producing into downstream evidence-read.
    const containerSource = `(define xs (map (lambda (k) (evidence-read k)) (list "a" "b"))) (evidence-read (car xs))`;
    const containerSigma = new SigmaStore();
    const containerRegion = `wave4-where-region-${seq++}`;
    const containerRun = await resumeExec({
      source: containerSource,
      sigma: containerSigma,
      regionId: containerRegion,
      capabilities: [evidenceCap],
    });
    const containerH = ResultHandle.fromSigma({
      value: containerRun.value,
      sigma: containerSigma,
      regionId: containerRegion,
      source: containerSource,
      basePacks: [evidenceCap],
      capabilities: { boxedValue: containerRun.boxed },
    });
    const containerDag = await dagOf(containerH);
    const containerMatch = /\(node "([^"]+)"[^)]*:box (?:unfold|fold|dnf|loop|region)\b/.exec(containerDag);
    expect(containerMatch, `expected a region-kind container node in dag:\n${containerDag}`).not.toBeNull();
    const containerBlast = await blastOf(containerH, containerMatch![1]!);
    expect(containerBlast.some((id) => id.startsWith("evidence-read@1:"))).toBe(true);
  });

  it("groundedOf(:at) renders :frontier and :crossed-fans without :cone while attestOf includes :cone", async () => {
    const h = new ResultHandle({ a: [1] }, undefined, {
      attestFieldProvider: async (path): Promise<AttestedField> => ({
        at: path,
        verdict: { kind: "not-attestable", reason: "crossed-fan" },
        cone: "(fan-cone)",
        frontier: ["tail", 0],
        crossedFans: [12, 34],
      }),
    });
    const g = await groundedOf(h, undefined, ["a"]);
    expect(g).toContain(':frontier ("tail" 0)');
    expect(g).toContain(":crossed-fans (12 34)");
    expect(g).not.toContain(":cone");

    const a = await attestOf(h, undefined, ["a"]);
    expect(a).toContain(":cone (fan-cone)");
    expect(a).toContain(':frontier ("tail" 0)');
    expect(a).toContain(":crossed-fans (12 34)");
  });

  it("renders plain JS dicts, null-proto objects, [], nil, #void, and control-char strings as valid R7RS S-exprs", async () => {
    const nullProto = Object.assign(Object.create(null) as Record<string, unknown>, { k: 1 });
    const run = await runTraced(`(evidence-read "x")`);
    const make = (val: unknown) =>
      new ResultHandle(val, async () => ({ trace: run.trace, outputNode: run.outputNode }), { boxedValue: val });

    const cases: unknown[] = [{ a: 1 }, nullProto, [], new APair(nil, theVoid), 'ctrl\u0000\f\nquote"'];

    for (const c of cases) {
      const g = await groundedOf(make(c));
      const a = await attestOf(make(c));
      for (const sexpr of [g, a]) {
        expect(sexpr).not.toContain("[object ");
        expect(sexpr).not.toContain('"()"');
        expect(sexpr).not.toContain(String.raw`\u0000`);
        expect(sexpr).not.toContain(String.raw`\f`);
        const parsed = parseSyntax(sexpr, { tolerant: false, rejectInvalidTokens: true });
        expect(parsed.diagnostics).toEqual([]);
        expect(parsed.forms).toHaveLength(1);
      }
    }
  });

  it("whyOf/whereOf support optional :at FieldPath (JS and Scheme verbs), dagOf/blastOf connect capability symbol.define edges, and traceToRegions retains rejected fan iterations", async () => {
    const cap = EnvCapability.define("test/wave4-define-edges", {
      symbols: (sym, schema) => ({
        "fetch-k": sym.rosetta`fetch-k: source k`({ input: [schema.string], output: [schema.string] }, (s: string) =>
          s.toUpperCase(),
        ),
        "norm-k": sym.rosetta`norm-k: source transform`(
          { input: [schema.string], output: [schema.string], effectful: false },
          (s: string) => `K:${s}`,
        ),
        "pair-rec": sym.rosetta`pair-rec: mixed dict`(
          {
            input: [schema.string, schema.number],
            output: [schema.dict({ code: schema.pipe(schema.string), total: schema.number })],
            effectful: false,
          },
          (code: string, total: number) => ({ code, total }),
        ),
        "build-rec": sym.define`build-rec: define helper`(
          { input: [schema.string], output: [schema.dict({ code: schema.pipe(schema.string), total: schema.number })] },
          `(lambda (raw) (pair-rec (norm-k (fetch-k raw)) 99))`,
        ),
      }),
    });

    const sigma = new SigmaStore();
    const regionId = "test-wave4-define-edges";
    const source = `(build-rec "x")`;
    const run = await resumeExec({ source, sigma, regionId, capabilities: [cap] });
    const h = ResultHandle.fromSigma({
      value: run.value,
      sigma,
      regionId,
      source,
      basePacks: [cap],
      capabilities: { boxedValue: run.boxed },
    });
    const coldH = ResultHandle.fromSigma({ value: run.value, sigma, regionId, source, basePacks: [cap] });
    expect(await whyOf(coldH, undefined, ["code"])).toHaveLength(1);

    const dag = await dagOf(h);
    expect(dag).toContain("(-> ");
    const normMatch = /\(node "(norm-k@test\/wave4-define-edges#build-rec:[^"]+)"/.exec(dag);
    expect(normMatch).not.toBeNull();
    const normBlast = await blastOf(h, normMatch![1]!);
    expect(normBlast.some((id) => id.startsWith("pair-rec@"))).toBe(true);

    const whyCode = await whyOf(h, undefined, ["code"]);
    const whyTotal = await whyOf(h, undefined, ["total"]);
    expect(whyCode).toHaveLength(1);
    expect(whyTotal).toHaveLength(1);
    expect(whyCode).not.toEqual(whyTotal);

    const whereCode = await whereOf(h, undefined, ["code"]);
    const whereTotal = await whereOf(h, undefined, ["total"]);
    expect(whereCode[0]).toMatch(/^norm-k@/);
    expect(whereTotal[0]).toMatch(/^pair-rec@/);

    const hCap = makeHandleCapability(h);
    const [schemeWhereCode, schemeWhyCode] = await exec(
      `(where (audit/handle) :at :code)\n(why (audit/handle) :at :code)`,
      { capabilities: [arrivalReflectCapability, hCap] },
    );
    expect(schemeWhereCode).toEqual(whereCode);
    expect(schemeWhyCode).toEqual(whyCode);

    // Rejected crossing inside parallel map (caught by guard) stays visible in SigmaStore with P18 fan track coordinates
    const errCap = EnvCapability.define("test/wave4-fan-reject", {
      symbols: (sym, schema) => ({
        "read-one": sym.rosetta`read-one: throws on b`(
          { input: [schema.string], output: [schema.number] },
          async (k: string) => {
            if (k === "b") throw new Error("boom-b");
            return 1;
          },
        ),
      }),
    });
    const fanSigma = new SigmaStore();
    const fanRegion = "test-wave4-fan-reject";
    await resumeExec({
      source: `(map (lambda (k) (guard (e (else -1)) (read-one k))) '("a" "b" "c"))`,
      sigma: fanSigma,
      regionId: fanRegion,
      capabilities: [errCap],
    });
    const fanMints = await fanSigma.readMintsByCoordinate(fanRegion);
    expect(fanMints).toHaveLength(3);
    expect(fanMints.filter((m) => m.payload.raised === true)).toHaveLength(1);
    const fanTracks = new Set(fanMints.map((m) => m.record.id.ordinalPath.join(".")));
    expect(fanTracks.size).toBe(3);
  });
});
