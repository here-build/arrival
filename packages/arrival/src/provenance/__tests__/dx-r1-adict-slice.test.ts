import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { execState, parse } from "../../eval/generator-exec.js";
import { parseProgram } from "../../eval/exec-phases.js";
import { CONSTANT_CTX } from "../../run/RunContext.js";
import type { CallCtx } from "../../run/CallCtx.js";
import { ADict } from "../../values/primitives/ADict.js";
import { APair } from "../../values/primitives/APair.js";
import { AString } from "../../values/primitives/AString.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { AValue } from "../../values/primitives/AValue.js";
import { AVector } from "../../values/primitives/AVector.js";
import { tf } from "../../values/tagless-final.js";
import type { SchemeValue } from "../../values/types.js";
import { deepProvenance } from "../deep-provenance.js";
import { buildSlice } from "../slice.js";
import { flushEmission } from "../store/emit.js";
import { SigmaStore } from "../store/sigma.js";
import { EvalTrace } from "../trace.js";

function sortedIds(v: unknown): number[] {
  return [...deepProvenance(v)].toSorted((a, b) => a - b);
}

function ownIds(v: unknown): number[] {
  return v instanceof AValue ? [...v.provenance].toSorted((a, b) => a - b) : [];
}

function pairElements(v: unknown): SchemeValue[] {
  const out: SchemeValue[] = [];
  let cur: unknown = v;
  while (cur instanceof APair) {
    out.push(cur.car);
    cur = cur.cdr;
  }
  return out;
}

describe("Fix 1: ADict Deep Provenance & BuildSlice", () => {
  it("deep-stamps nested z.dict containing nested z.dict, z.list, and z.vector returned by symbol.rosetta", async () => {
    const cap = EnvCapability.define("dx-r1/nested-dict", {
      symbols: (symbol, z) => ({
        "fetch-profile": symbol.rosetta`fetch-profile: returns nested dict with dict, list, and vector`(
          {
            input: [],
            output: [
              z.dict({
                customer: z.dict({
                  name: z.string,
                  tier: z.string,
                }),
                tags: z.list(z.string),
                scores: z.vector(z.number),
                active: z.boolean,
              }),
            ],
          },
          function (this: CallCtx) {
            return {
              customer: { name: "Ada", tier: "gold" },
              tags: ["vip", "early"],
              scores: [10, 20, 30],
              active: true,
            };
          },
        ),
      }),
    });

    const trace = new EvalTrace();
    const { values } = await execState("(fetch-profile)", {
      capabilities: [cap],
      tap: trace,
      eagerStamps: true,
    });

    const points = [...trace.points()];
    expect(points).toHaveLength(1);
    const pointId = points[0].id;

    const root = values[0];
    expect(root).toBeInstanceOf(ADict);
    const dict = root as ADict;

    expect(ownIds(dict)).toEqual([pointId]);
    expect(sortedIds(dict)).toEqual([pointId]);

    const customer = dict.get("customer");
    expect(customer).toBeInstanceOf(ADict);
    expect(ownIds(customer)).toEqual([pointId]);
    expect(ownIds((customer as ADict).get("name"))).toEqual([pointId]);
    expect(ownIds((customer as ADict).get("tier"))).toEqual([pointId]);
    expect(sortedIds(customer)).toEqual([pointId]);

    const tags = dict.get("tags");
    expect(tags).toBeInstanceOf(APair);
    expect(ownIds(tags)).toEqual([pointId]);
    const tagElems = pairElements(tags);
    expect(tagElems).toHaveLength(2);
    for (const el of tagElems) {
      expect(ownIds(el)).toEqual([pointId]);
    }

    const scores = dict.get("scores");
    expect(scores).toBeInstanceOf(AVector);
    expect(ownIds(scores)).toEqual([pointId]);
    for (const el of (scores as AVector).__vector__) {
      expect(ownIds(el)).toEqual([pointId]);
    }

    const active = dict.get("active");
    expect(ownIds(active)).toEqual([pointId]);
  });

  it("handles additive union, literal stripping, cycles, and shallow container get inheritance on ADict", async () => {
    const [lit] = await parse("{:a 1}");
    expect(ADict.isDictLiteral(lit)).toBe(true);
    const litDict = lit as ADict;

    const deepStamped = litDict["arrival/withProvenanceDeep"](CONSTANT_CTX, new Set([7]));
    expect(ADict.isDictLiteral(deepStamped)).toBe(false);
    expect(deepStamped.literalForms).toBeUndefined();
    expect(deepStamped.location).toBeUndefined();
    expect(deepStamped.origin).toBe(litDict);
    expect(deepStamped[tf("lower")]()).toBeNull();
    expect(ownIds(deepStamped)).toEqual([7]);
    expect(ownIds(deepStamped.get("a"))).toEqual([7]);

    // Additive union: leaf's existing provenance survives alongside crossing stamp.
    const inner = new ADict([[new ASymbol(":leaf"), new AString("x", new Set([3]))]]);
    const outer = new ADict([[new ASymbol(":inner"), inner]], new Set([5]));
    const crossed = outer["arrival/withProvenanceDeep"](CONSTANT_CTX, new Set([9]));
    expect(ownIds(crossed)).toEqual([5, 9]);
    const crossedInner = crossed.get("inner") as ADict;
    expect(ownIds(crossedInner)).toEqual([5, 9]);
    expect(ownIds(crossedInner.get("leaf"))).toEqual([3, 5, 9]);

    // Shallowly stamped outer ADict propagates provenance via get() to non-Promise entries.
    const shallow = new ADict([[new ASymbol(":k"), new AString("v", new Set([2]))]], new Set([8]));
    expect(ownIds(shallow.get("k"))).toEqual([2, 8]);

    // Cycle safety in arrival/withProvenanceDeep.
    const cyclicArr: SchemeValue[] = [];
    const cyclicVec = new AVector(cyclicArr);
    const cyclicDict = new ADict([[new ASymbol(":self"), cyclicVec]]);
    cyclicArr.push(cyclicDict);
    const stampedCycle = cyclicDict["arrival/withProvenanceDeep"](CONSTANT_CTX, new Set([11]));
    expect(ownIds(stampedCycle)).toEqual([11]);
    expect(ownIds(stampedCycle.get("self"))).toEqual([11]);
  });

  it("zero-trace execState with SigmaStore + eagerStamps: true preserves source provenance across (:key d), (@ d :key), string-append, and if without cross-tainting (dict ...)", async () => {
    const cap = EnvCapability.define("dx-r1/zero-trace-sigma", {
      symbols: (symbol, z) => ({
        "fetch-customer": symbol.rosetta`fetch-customer: returns nested customer dict`(
          {
            input: [],
            output: [
              z.dict({
                name: z.string,
                tier: z.string,
                meta: z.dict({ region: z.string }),
              }),
            ],
          },
          function (this: CallCtx) {
            return { name: "Grace", tier: "gold", meta: { region: "us-east" } };
          },
        ),
        "src-a": symbol.rosetta`src-a: source A`({ input: [], output: [z.string] }, function (this: CallCtx) {
          return "alpha";
        }),
        "src-b": symbol.rosetta`src-b: source B`({ input: [], output: [z.string] }, function (this: CallCtx) {
          return "beta";
        }),
        "mix-pipe": symbol.rosetta`mix-pipe: mixed dict with piped and fresh fields`(
          {
            input: [z.string],
            output: [z.dict({ kept: z.pipe(z.string), fresh: z.string })],
          },
          function (this: CallCtx, s: string) {
            return { kept: s, fresh: "minted" };
          },
        ),
      }),
    });

    const sigma = new SigmaStore();
    const regionId = "dx-r1-zero-trace";
    const emission = sigma.emissionFor(regionId, {
      templateHash: "th-dx-r1",
      ordinalPath: [0],
      regionEpoch: "e0",
    });

    const code = `
      (let* ((cust (fetch-customer))
             (by-kw (:name cust))
             (by-at (@ cust :tier))
             (nested-region (:region (:meta cust)))
             (summary (string-append by-kw ":" by-at ":" nested-region))
             (chosen (if (equal? by-at "gold") by-kw "standard"))
             (isolated (dict :a (src-a) :b (src-b)))
             (mixed (mix-pipe (src-a))))
        (list by-kw by-at nested-region summary chosen (:a isolated) (:b isolated) (:kept mixed) (:fresh mixed)))
    `;

    // Explicitly NO EvalTrace tap — zero-trace SigmaStore + eagerStamps: true.
    const state = await execState(code, {
      capabilities: [cap],
      emission,
      eagerStamps: true,
    });
    await flushEmission(emission);

    const mints = await sigma.readMintsByCoordinate(regionId);
    const byOp = new Map<string, number[][]>();
    for (const m of mints) {
      if (!m.record.op) continue;
      const list = byOp.get(m.record.op) ?? [];
      list.push([...m.payload.stampIds]);
      byOp.set(m.record.op, list);
    }

    const custIds = byOp.get("fetch-customer")?.[0] ?? [];
    const srcA0Ids = byOp.get("src-a")?.[0] ?? [];
    const srcA1Ids = byOp.get("src-a")?.[1] ?? [];
    const srcBIds = byOp.get("src-b")?.[0] ?? [];
    const mixIds = byOp.get("mix-pipe")?.[0] ?? [];

    expect(custIds).toHaveLength(1);
    expect(srcA0Ids).toHaveLength(1);
    expect(srcA1Ids).toHaveLength(1);
    expect(srcBIds).toHaveLength(1);
    expect(mixIds).toHaveLength(1);

    const [byKw, byAt, nestedRegion, summary, chosen, isoA, isoB, mixedKept, mixedFresh] = pairElements(
      state.values.at(-1),
    );

    expect(ownIds(byKw)).toEqual(custIds);
    expect(ownIds(byAt)).toEqual(custIds);
    expect(ownIds(nestedRegion)).toEqual(custIds);
    expect(ownIds(summary)).toEqual(custIds);
    expect(ownIds(chosen)).toEqual(custIds);

    // Per-field isolation on (dict :a (src-a) :b (src-b)) and mixed z.pipe dict.
    expect(ownIds(isoA)).toEqual(srcA0Ids);
    expect(ownIds(isoB)).toEqual(srcBIds);
    expect(ownIds(mixedKept)).toEqual(srcA1Ids);
    expect(ownIds(mixedFresh)).toEqual(mixIds);
  });

  it("buildSlice(trace, outputNode) retains inline source points for {...} and [...] reader literals in final position", async () => {
    const cap = EnvCapability.define("dx-r1/slice-literals", {
      symbols: (symbol, z) => ({
        "fetch-cust": symbol.rosetta`fetch-cust: returns customer dict`(
          { input: [], output: [z.dict({ name: z.string })] },
          function (this: CallCtx) {
            return { name: "Linus" };
          },
        ),
        assess: symbol.rosetta`assess: scores customer name`(
          { input: [z.string], output: [z.string] },
          function (this: CallCtx, name: string) {
            return `low:${name}`;
          },
        ),
        "src-a": symbol.rosetta`src-a: source A`({ input: [], output: [z.string] }, function (this: CallCtx) {
          return "A";
        }),
        "src-b": symbol.rosetta`src-b: source B`({ input: [], output: [z.string] }, function (this: CallCtx) {
          return "B";
        }),
      }),
    });

    // Case 1: `{:customer (@ cust :name) :risk (assess (@ cust :name))}` as final expression.
    const dictCode = `(define cust (fetch-cust))\n{:customer (@ cust :name) :risk (assess (@ cust :name))}`;
    const dictProgram = await parseProgram(dictCode);
    const dictOutputNode = dictProgram.forms.at(-1);
    expect(ADict.isDictLiteral(dictOutputNode)).toBe(true);

    const dictTrace = new EvalTrace();
    await execState(dictCode, {
      program: dictProgram,
      capabilities: [cap],
      tap: dictTrace,
      eagerStamps: true,
    });

    const dictTracePointIds = [...dictTrace.points()].map((p) => p.id).toSorted((a, b) => a - b);
    expect(dictTracePointIds).toHaveLength(2); // fetch-cust + assess
    const dictSlice = buildSlice(dictTrace, dictOutputNode);
    expect(dictSlice.program).toContain("(define cust (fetch-cust))");
    expect([...dictSlice.points].toSorted((a, b) => a - b)).toEqual(dictTracePointIds);

    // Case 2: `[(src-a) (src-b)]` as final expression (no defines at all).
    const vecCode = `[(src-a) (src-b)]`;
    const vecProgram = await parseProgram(vecCode);
    const vecOutputNode = vecProgram.forms.at(-1);
    expect(vecOutputNode).toBeInstanceOf(AVector);

    const vecTrace = new EvalTrace();
    await execState(vecCode, {
      program: vecProgram,
      capabilities: [cap],
      tap: vecTrace,
      eagerStamps: true,
    });

    const vecTracePointIds = [...vecTrace.points()].map((p) => p.id).toSorted((a, b) => a - b);
    expect(vecTracePointIds).toHaveLength(2); // src-a + src-b
    const vecSlice = buildSlice(vecTrace, vecOutputNode);
    expect([...vecSlice.points].toSorted((a, b) => a - b)).toEqual(vecTracePointIds);
  });
});
