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
});

describe("Wave 1 — trace-snapshot.ts & provenance-hooks.ts", () => {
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
