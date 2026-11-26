import { beforeAll, describe, expect, it } from "vitest";
import { encodeSchemeString } from "@here.build/arrival-syntax";
import { EnvCapability } from "../../common/capability.js";
import type { ResolvingAmbient } from "../../env/AmbientRuntime.js";
import { inferenceEnv } from "../../env/inference-env.js";
import { execStateOverFrame as execState, parse } from "../../eval/generator-exec.js";
import { notePotentialRosettaExit, type RecordCoordinate } from "../../eval/provenance-hooks.js";
import type { CallCtx } from "../../run/CallCtx.js";
import { ACharacter } from "../../values/primitives/ACharacter.js";
import { ADict } from "../../values/primitives/ADict.js";
import { nil } from "../../values/primitives/ANil.js";
import { APair } from "../../values/primitives/APair.js";
import { AString } from "../../values/primitives/AString.js";
import { AKeywordSymbol, ASymbol } from "../../values/primitives/ASymbol.js";
import { AVector } from "../../values/primitives/AVector.js";
import { structuralEqual } from "../../values/structural-equal.js";
import type { SchemeValue } from "../../values/types.js";
import { gensym } from "../../values/values-repr.js";
import { applyCapability, freshEnv } from "../../__tests__/_fresh-env.js";
import { headOf } from "../scope-id.js";
import { buildSlice, lastTopLevelForm, referencedSymbols, topLevelBindingNames, writeForm } from "../slice.js";
import { PayloadStoreFake, ProvenanceStoreFake } from "../store/fakes.js";
import { walkQuasi } from "../surface.js";
import { EvalTrace } from "../trace.js";
import { peelSnapshotValue, snapshotTrace } from "../trace-snapshot.js";

describe("Wave 1 — writeForm / writeDatum R7RS serialization & DAG handling", () => {
  let env: ResolvingAmbient;
  beforeAll(async () => {
    env = await freshEnv();
  });

  it("serializes shared acyclic DAG containers (APair, AVector, ADict) without false cyclic-datum errors", async () => {
    const innerPair = new APair(new ASymbol("x"), nil);
    const pairDag = new APair(innerPair, new APair(innerPair, nil));
    expect(writeForm(pairDag)).toBe("((x) (x))");

    const innerVec = new AVector([new ASymbol("v")]);
    const vecDag = new APair(innerVec, new APair(innerVec, nil));
    expect(writeForm(vecDag)).toBe("(#(v) #(v))");

    const [dictLit] = await parse("{:a 1}");
    const dictDag = new APair(dictLit, new APair(dictLit, nil));
    expect(writeForm(dictDag)).toBe("({:a 1} {:a 1})");
  });

  it("still throws /cyclic datum/ on real cycles", async () => {
    const { values } = await execState("'(a . #0=(b . #0#))", { env });
    expect(() => writeForm(values.at(-1))).toThrow(/cyclic datum/);
  });

  it(String.raw`round-trips control characters in AStrings via R7RS escapes (no \u or \f)`, async () => {
    const raw = "\u001B\0\f\n\t\u0007\b";
    const s = new AString(raw);
    const serialized = writeForm(s);
    expect(serialized).not.toContain(String.raw`\u`);
    expect(serialized).not.toContain(String.raw`\f`);
    const [reparsed] = await parse(serialized);
    expect(reparsed).toBeInstanceOf(AString);
    expect((reparsed as AString).valueOf()).toBe(raw);
  });

  it("round-trips bar-quoted symbols via formatBarSymbol", async () => {
    const [parsedList] = await parse("'(|foo bar| |a;b| || |123| |a)b|)");
    const printed = writeForm(parsedList);
    const [reparsed] = await parse(printed);
    const reparsedPair = reparsed as APair<SchemeValue, APair<SchemeValue, SchemeValue>>;
    const parsedPair = parsedList as APair<SchemeValue, APair<SchemeValue, SchemeValue>>;
    const [quoteSym, quotedDatum] = [reparsedPair.car, reparsedPair.cdr.car];
    expect(headOf(new APair(quoteSym, nil))).toBe("quote");
    expect(structuralEqual(quotedDatum, parsedPair.cdr.car)).toBe(true);
  });

  it("serializes gensyms as bar-quoted symbols so parse yields plain ASymbol (not AKeywordSymbol)", async () => {
    const g1 = gensym("tmp");
    const g2 = gensym();
    for (const g of [g1, g2]) {
      const serialized = writeForm(g);
      expect(serialized).toMatch(/^\|#:.*\|$/);
      const [reparsed] = await parse(serialized);
      expect(reparsed).toBeInstanceOf(ASymbol);
      expect(reparsed).not.toBeInstanceOf(AKeywordSymbol);
      const val = (reparsed as ASymbol).valueOf();
      expect(typeof val === "string" && val.startsWith("#:")).toBe(true);
    }

    const [hashKw] = await parse("#:limit");
    const [suffixBarKw] = await parse(":|24|");
    expect(hashKw).toBeInstanceOf(AKeywordSymbol);
    expect(suffixBarKw).toBeInstanceOf(AKeywordSymbol);
  });

  it("serializes unboxed JS non-finite numbers and -0 in R7RS notation", () => {
    expect(writeForm(Number.NaN)).toBe("+nan.0");
    expect(writeForm(Number.POSITIVE_INFINITY)).toBe("+inf.0");
    expect(writeForm(Number.NEGATIVE_INFINITY)).toBe("-inf.0");
    expect(writeForm(-0)).toBe("-0.0");
  });

  it("round-trips runtime ADict keys with spaces, empty key, leading/trailing colons", async () => {
    const { values } = await execState('(dict "a" 1 "foo bar" 2 "" 3 ":lead" 4 "trail:" 5)', { env });
    const rt = values.at(-1) as ADict;
    const printed = writeForm(rt);
    const { values: rerun } = await execState(printed, { env });
    expect(structuralEqual(rerun.at(-1), rt)).toBe(true);

    const inspectPrint = rt["arrival/print"]();
    expect(inspectPrint).toContain(encodeSchemeString("foo bar"));
    expect(inspectPrint).toContain(encodeSchemeString(""));
    expect(inspectPrint).toContain(encodeSchemeString(":lead"));
    expect(inspectPrint).toContain(encodeSchemeString("trail:"));
  });
});

describe("Wave 1 — surface.ts & scope-id.ts", () => {
  it("headOf excludes ACharacter.__name__ and reads hygiene gensym literal names", () => {
    expect(headOf(new APair(new ACharacter(" "), nil))).toBe("?");
    expect(headOf(new APair(gensym("cond"), nil))).toBe("cond");
  });

  it("walkQuasi handles unquote/quasiquote in non-dotted cdr, dotted unquote, and cdr cycles", async () => {
    const [nonDottedUnquote] = await parse("`(a unquote lit ,(src-a))");
    // (quasiquote body): body is (cdr.car)
    const body1 = (nonDottedUnquote as APair<SchemeValue, APair<SchemeValue, SchemeValue>>).cdr.car;
    const hits1Fixed: string[] = [];
    walkQuasi(body1, 1, (expr) => hits1Fixed.push(writeForm(expr)));
    expect(hits1Fixed).toEqual(["(src-a)"]);

    const [nonDottedQuasi] = await parse("`(a quasiquote ,(src-b))");
    const body2 = (nonDottedQuasi as APair<SchemeValue, APair<SchemeValue, SchemeValue>>).cdr.car;
    const hits2: string[] = [];
    walkQuasi(body2, 1, (expr) => hits2.push(writeForm(expr)));
    expect(hits2).toEqual(["(src-b)"]);

    const [dottedUnquote] = await parse("`(a . ,x)");
    const body3 = (dottedUnquote as APair<SchemeValue, APair<SchemeValue, SchemeValue>>).cdr.car;
    const hits3: string[] = [];
    walkQuasi(body3, 1, (expr) => hits3.push(writeForm(expr)));
    expect(hits3).toEqual(["x"]);

    // cdr cycle terminates
    const [cyclicQuasi] = await parse("`(a . #0=(b . #0#))");
    const cyclicBody = (cyclicQuasi as APair<SchemeValue, APair<SchemeValue, SchemeValue>>).cdr.car;
    const hits4: string[] = [];
    expect(() => walkQuasi(cyclicBody, 1, (expr) => hits4.push(writeForm(expr)))).not.toThrow();
    expect(hits4).toEqual([]);
  });
});

describe("Wave 1 — slice.ts referencedSymbols & buildSlice", () => {
  it("skips constant #(...) vectors, skips case datum lists, and separates walk/walkQuasi seen sets", async () => {
    const [constVecDef] = await parse("(define (f) #(src-a))");
    expect(referencedSymbols(constVecDef).has("src-a")).toBe(false);

    const [bracketVecDef] = await parse("(define (f) [src-a])");
    expect(referencedSymbols(bracketVecDef).has("src-a")).toBe(true);

    const [caseForm] = await parse("(case x ((src-a foo) bar) (else baz))");
    const caseRefs = referencedSymbols(caseForm);
    expect(caseRefs.has("x")).toBe(true);
    expect(caseRefs.has("bar")).toBe(true);
    expect(caseRefs.has("baz")).toBe(true);
    expect(caseRefs.has("src-a")).toBe(false);
    expect(caseRefs.has("foo")).toBe(false);

    const sharedCall = new APair(new ASymbol("f"), new APair(new ASymbol("y"), nil));
    const ast = new APair(
      new ASymbol("list"),
      new APair(new APair(new ASymbol("quasiquote"), new APair(sharedCall, nil)), new APair(sharedCall, nil)),
    );
    const sharedRefs = referencedSymbols(ast);
    expect(sharedRefs.has("f")).toBe(true);
    expect(sharedRefs.has("y")).toBe(true);
  });

  it("topLevelBindingNames & buildSlice retain define-syntax-rule and top-level begin defines", async () => {
    const [synForm] = await parse("(define-syntax-rule (double x) (+ x x))");
    expect(topLevelBindingNames(synForm)).toEqual(["double"]);

    const [beginForm] = await parse("(begin (define a 1) (define (b x) x))");
    expect(topLevelBindingNames(beginForm)).toEqual(["a", "b"]);

    const env = inferenceEnv.child("wave1-slice");
    await applyCapability(env, [
      EnvCapability.define("test/wave1-src", {
        symbols: (symbol, z) => ({
          "read-src": symbol.rosetta`read-src: test source`(
            { input: [z.number], output: [z.number] },
            function (this: CallCtx, n: number) {
              return n + 10;
            },
          ),
        }),
      }),
    ]);

    const trace1 = new EvalTrace();
    const src1 = `
      (define-syntax-rule (plus1 x) (+ x 1))
      (plus1 (read-src 1))
      `;
    await execState(src1, { env, tap: trace1 });
    const expandedOut = lastTopLevelForm(trace1);
    expect(writeForm(expandedOut)).toBe("(+ (read-src 1) 1)");
    const slice1 = buildSlice(trace1, expandedOut);
    expect(slice1.points).toHaveLength(1);

    const directTrace = new EvalTrace();
    const [synDefForm, synCallForm] = await parse(src1);
    const invDef = directTrace.enter(synDefForm as APair<SchemeValue, SchemeValue>, null);
    directTrace.exit(invDef, { value: undefined as unknown as SchemeValue });
    const invCall = directTrace.enter(synCallForm as APair<SchemeValue, SchemeValue>, null);
    directTrace.exit(invCall, { value: undefined as unknown as SchemeValue });
    const directSlice = buildSlice(directTrace, synCallForm);
    expect(directSlice.program).toContain("(define-syntax-rule (plus1 x)");

    const trace2 = new EvalTrace();
    const src2 = `
      (begin (define helper (read-src 2)))
      helper
      `;
    const forms2 = await parse(src2);
    await execState(src2, { env, tap: trace2 });
    const slice2 = buildSlice(trace2, forms2.at(-1));
    expect(slice2.program).toContain("(define helper");
    expect(slice2.points).toHaveLength(1);
  });

  it("buildSlice points and lastTopLevelForm follow chronological invocationLog order", async () => {
    const env = inferenceEnv.child("wave1-order");
    await applyCapability(env, [
      EnvCapability.define("test/wave1-order", {
        symbols: (symbol, z) => ({
          "src-o": symbol.rosetta`src-o: ordered source`(
            { input: [z.number], output: [z.number] },
            function (this: CallCtx, n: number) {
              return n;
            },
          ),
        }),
      }),
    ]);
    const trace = new EvalTrace();
    const [f1] = await parse("(define (use-o x) (src-o x))");
    const [f2] = await parse("(use-o 1)");
    const [f3] = await parse("(use-o 2)");
    await execState(f1, { env, tap: trace });
    trace.beginRun();
    await execState(f2, { env, tap: trace });
    trace.beginRun();
    await execState(f3, { env, tap: trace });
    trace.beginRun();
    await execState(f2, { env, tap: trace });

    expect(lastTopLevelForm(trace)).toBe(f2);
    const slice = buildSlice(trace, f2);
    expect(slice.points).toEqual([...slice.points].sort((a, b) => a - b));
  });
});

describe("Wave 1 — trace-snapshot.ts & provenance-hooks.ts", () => {
  it("handles raw Uint8Array, ArrayBuffer, DataView, define-syntax, and produces structuredClone-safe values in invocationLog order", async () => {
    const env = inferenceEnv.child("wave1-snap");
    await applyCapability(env, [
      EnvCapability.define("test/wave1-raw", {
        symbols: (symbol, z) => ({
          "raw-u8": symbol.rosetta`raw-u8`({ input: [], output: [z.dynamic] }, function (this: CallCtx) {
            return new Uint8Array([1, 2, 3]);
          }),
          "raw-ab": symbol.rosetta`raw-ab`({ input: [], output: [z.dynamic] }, function (this: CallCtx) {
            return new ArrayBuffer(4);
          }),
          "raw-dv": symbol.rosetta`raw-dv`({ input: [], output: [z.dynamic] }, function (this: CallCtx) {
            return new DataView(new ArrayBuffer(2));
          }),
        }),
      }),
    ]);

    const trace = new EvalTrace();
    await execState(
      `
      (define-syntax-rule (id-mac x) x)
      (raw-u8)
      (raw-ab)
      (raw-dv)
      (list 1 2)
      #(1 2)
      {:a 1 :b [2 3]}
      (lambda (x) x)
      `,
      { env, tap: trace },
    );

    const snap = snapshotTrace(trace);
    for (const inv of snap.invocations) {
      expect(() => structuredClone(inv.value)).not.toThrow();
    }

    expect(peelSnapshotValue(new Uint8Array([7]))).toBeInstanceOf(Uint8Array);
  });

  it("snapshotTrace preserves chronological invocationLog order on re-entered top-level forms", async () => {
    const env = inferenceEnv.child("wave1-snap-order");
    const trace = new EvalTrace();
    const [a] = await parse("(+ 1 2)");
    const [b] = await parse("(+ 3 4)");
    await execState(a, { env, tap: trace });
    trace.beginRun();
    await execState(b, { env, tap: trace });
    trace.beginRun();
    await execState(a, { env, tap: trace });

    const snap = snapshotTrace(trace);
    const rootNodes = snap.invocations.filter((i) => i.parent === null).map((i) => i.node);
    expect(rootNodes).toEqual([a, b, a]);
  });

  it("notePotentialRosettaExit settles async raw Uint8Array returns without unhandled rejection", async () => {
    const store = new ProvenanceStoreFake();
    const payloads = new PayloadStoreFake();
    const env = inferenceEnv.child("wave1-hooks");
    const [pair] = await parse("(bin-src)");
    const trace = new EvalTrace();
    const inv = trace.enter(pair as APair<SchemeValue, SchemeValue>, null);
    trace.markProvenancePoint(inv);
    const coord: RecordCoordinate = { templateHash: "th-bin", ordinalPath: [0], regionEpoch: "e0" };
    const { runCtx } = await execState("1", { env });
    // attach emission onto a fresh runCtx shape via execState
    const unhandled: unknown[] = [];
    const onUnhandled = (err: unknown): void => {
      unhandled.push(err);
    };
    process.on("unhandledRejection", onUnhandled);
    try {
      const ctx = { ...runCtx, emission: { store, payloads, regionId: "reg-bin", coordinate: coord }, silent: false };
      notePotentialRosettaExit(ctx as never, inv as never, Promise.resolve(new Uint8Array([9, 8]) as never));
      await new Promise((r) => setTimeout(r, 20));
      expect(unhandled).toHaveLength(0);
    } finally {
      process.off("unhandledRejection", onUnhandled);
    }
  });
});
