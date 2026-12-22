// Attestation core-walk suite (return-walk stamp site). The registry (values/attestation.ts) is a
// WeakSet keyed by box identity; the bakeRosetta return walk deep-attests SOURCE
// rosetta returns (spine + leaves), the membrane wrappers inherit at the pluck
// site, and computation drops attestation for free (fresh boxes). The manifold's
// boundary/flow behavior is covered in the manifold's own attestation-flows suite;
// THIS suite pins the core mechanics those flows stand on.

import { describe, expect, it } from "vitest";

import * as z from "../common/scheme-zod/index.js";
import * as symbol from "../common/symbols/index.js";
import { attest, attestDeep, freshIfSingleton, isAttested } from "../values/attestation.js";
import { exec, execState, parseSync } from "../eval/generator-exec.js";
import { schemeFalse, schemeTrue } from "../values/primitives/ABool.js";
import { AJSArray } from "../membrane/AJSArray.js";
import { AJSObject } from "../membrane/AJSObject.js";
import { ANil, nil } from "../values/primitives/ANil.js";
import { APair } from "../values/primitives/APair.js";
import { ASymbol } from "../values/primitives/ASymbol.js";
import { AVector } from "../values/primitives/AVector.js";
import { theVoid } from "../values/primitives/AVoid.js";
import { tf } from "../values/tagless-final.js";
import { testCallCtx, type CallCtx } from "../run/CallCtx.js";
import { EnvCapability } from "../common/capability.js";
import { ABool } from "../values/primitives/ABool.js";
import { ADict } from "../values/primitives/ADict.js";
import { AExact } from "../values/primitives/AExact.js";
import { AString } from "../values/primitives/AString.js";

/** A SOURCE rosetta (default — not pure) returning a fixed JS value; its apply term
 *  called direct-JS (no evaluator ctx) exercises the bake step-4 walk.
 *  The impl returns raw JS; the membrane boxes it and `attestDeep`s. An AValue
 *  in the impl return is a WorldFlipError. */
const source = (impl: () => unknown) =>
  symbol.rosetta`t: test source`({ input: [], output: [z.dynamic] }, function (this: CallCtx) {
    return impl();
  });

function fire(proc: { ["arrival/tagless-final/apply"](args: any[], callCtx: any): any }, callCtx: any, ...args: any[]) {
  return proc["arrival/tagless-final/apply"](args, callCtx);
}

describe("attestation registry (attest / isAttested / freshIfSingleton)", () => {
  it("refuses the exempt singletons: nil, #void, interned symbols, #t/#f flyweights", async () => {
    expect(isAttested(attest(nil))).toBe(false);
    expect(isAttested(attest(theVoid))).toBe(false);
    expect(isAttested(attest(schemeTrue))).toBe(false);
    expect(isAttested(attest(schemeFalse))).toBe(false);
    // execState (COMPLEX tier): asserts box discipline directly (RULINGS.md R1).
    const [kw] = (await execState("(quote some-symbol)")).values;
    expect(kw).toBeInstanceOf(ASymbol);
    expect(isAttested(attest(kw))).toBe(false);
    expect(isAttested(attest("raw string"))).toBe(false);
    expect(isAttested(attest(undefined))).toBe(false);
  });

  it("freshIfSingleton clones ONLY the #t/#f flyweights; the clone attests, the singleton never does", async () => {
    const fresh = freshIfSingleton(schemeTrue);
    expect(fresh).not.toBe(schemeTrue);
    expect(isAttested(attest(fresh))).toBe(true);
    expect(isAttested(schemeTrue)).toBe(false);
    const [num] = await exec("42");
    expect(freshIfSingleton(num!)).toBe(num);
  });
});

describe("bakeRosetta return walk (stamp site 1)", () => {
  it("attests a scalar return; a boolean return is a fresh attested clone, never the flyweight", async () => {
    expect(
      isAttested(
        await fire(
          source(() => 42),
          testCallCtx(),
        ),
      ),
    ).toBe(true);
    expect(
      isAttested(
        await fire(
          source(() => "hi"),
          testCallCtx(),
        ),
      ),
    ).toBe(true);
    const bool = await fire(
      source(() => true),
      testCallCtx(),
    );
    expect(isAttested(bool)).toBe(true);
    expect(bool).not.toBe(schemeTrue);
    expect(isAttested(schemeTrue)).toBe(false); // no program-wide leak
  });

  it("a PURE rosetta's return is NOT machine-attested (a transform, not a source)", async () => {
    const pureDef = symbol.rosetta`p: pure transform`(
      { input: [], output: [z.pipe(z.number)], effectful: false },
      function (this: CallCtx) {
        return 42;
      },
    );
    expect(isAttested(await fire(pureDef, testCallCtx()))).toBe(false);
  });

  it("attests a dict return's wrapper; entries inherit through get, cache-stable", async () => {
    const def = source(() => ({ a: 1, nested: { x: 2 }, tags: [7, 8] }));
    const out = (await fire(def, testCallCtx())) as AJSObject;
    expect(out).toBeInstanceOf(AJSObject);
    expect(isAttested(out)).toBe(true);

    const a = out.get("a");
    expect(isAttested(a)).toBe(true);
    expect(out.get("a")).toBe(a);
    expect(isAttested(out.get("a"))).toBe(true);

    const nested = out.get("nested");
    expect(nested).toBeInstanceOf(AJSObject);
    expect(isAttested(nested)).toBe(true);
    expect(isAttested((nested as AJSObject).get("x"))).toBe(true);

    const tags = out.get("tags");
    expect(tags).toBeInstanceOf(AJSArray);
    expect(isAttested(tags)).toBe(true);
    expect(isAttested((tags as AJSArray)[tf("vector-ref")](0))).toBe(true);
  });

  it("a missing key plucks the SHARED nil — never attested", async () => {
    const def = source(() => ({ a: 1 }));
    const out = (await fire(def, testCallCtx())) as AJSObject;
    const missing = out.get("missing");
    expect(missing).toBeInstanceOf(ANil);
    expect(isAttested(missing)).toBe(false);
  });

  it("AJSArray materialization inherits: every materialized element box is attested", async () => {
    const def = source(() => [1, 2, 3]);
    const out = (await fire(def, testCallCtx())) as AJSArray;
    expect(out).toBeInstanceOf(AJSArray);
    expect(isAttested(out)).toBe(true);
    for (const el of out.__vector__) expect(isAttested(el)).toBe(true);
  });

  it("attests a pair spine + leaves (car/cdr on a source return are attested STORED boxes)", async () => {
    // World-flip rebaseline: a rosetta can no longer echo a boxed pair through
    // z.dynamic — the impl returns RAW JS and a coded slot (z.list) has the
    // membrane construct the pair spine, which the return walk then deep-attests.
    const listSource = symbol.rosetta`t-list: pair-spine source`(
      { input: [], output: [z.list(z.number)] },
      function (this: CallCtx) {
        return [1, 2, 3];
      },
    );
    const out = (await fire(listSource, testCallCtx())) as APair<any, any>;
    expect(out).toBeInstanceOf(APair);
    expect(isAttested(out)).toBe(true);
    expect(isAttested(out.car)).toBe(true);
    expect(isAttested(out.cdr)).toBe(true);
    expect(isAttested(out.cdr.car)).toBe(true);
  });

  it("attests a vector's stored elements", async () => {
    const vecSource = symbol.rosetta`t-vec: vector source`(
      { input: [], output: [z.vector(z.number)] },
      function (this: CallCtx) {
        return [1, 2];
      },
    );
    const out = (await fire(vecSource, testCallCtx())) as AVector;
    expect(out).toBeInstanceOf(AVector);
    expect(isAttested(out)).toBe(true);
    for (const el of out.__vector__) expect(isAttested(el)).toBe(true);
  });

  it("an unrelated freshly-evaluated value is NOT attested (computation/literals stay bare)", async () => {
    const [computed] = await exec("(+ 1 2)");
    expect(isAttested(computed)).toBe(false);
    const [literal] = await exec("41");
    expect(isAttested(literal)).toBe(false);
  });
});

describe("attestDeep", () => {
  it("walks a mixed spine and skips the exempt singletons", async () => {
    const [pair] = (await execState("'(1 #(2 3))")).values;
    attestDeep(pair);
    const p = pair as APair<any, APair<AVector, any>>;
    expect(isAttested(p)).toBe(true);
    expect(isAttested(p.car)).toBe(true);
    const inner = p.cdr.car as AVector;
    expect(isAttested(inner)).toBe(true);
    for (const el of inner.__vector__) expect(isAttested(el)).toBe(true);
    // the shared nil list-terminator never enters the registry
    expect(isAttested(nil)).toBe(false);
  });
});

describe("Wasm YieldHostCall attestation propagation & datum serialization", () => {
  it("propagates attested flag through s/* wrappers, source returns, and dict pluck", async () => {
    const seen: Record<string, boolean[]> = {};
    const cap = EnvCapability.define("test/attest-wasm-flows", {
      symbols: (sym, sz) => ({
        "s/number": sym.native`s/number: attest number`(
          { input: [sz.schemeValue], output: [sz.schemeValue] },
          (v) => {
            expect(v).toBeInstanceOf(AExact);
            return attest(freshIfSingleton(v));
          },
        ),
        "s/string": sym.native`s/string: attest string`(
          { input: [sz.schemeValue], output: [sz.schemeValue] },
          (v) => {
            expect(v).toBeInstanceOf(AString);
            return attest(freshIfSingleton(v));
          },
        ),
        "s/boolean": sym.native`s/boolean: attest boolean`(
          { input: [sz.schemeValue], output: [sz.schemeValue] },
          (v) => {
            expect(v).toBeInstanceOf(ABool);
            return attest(freshIfSingleton(v));
          },
        ),
        "s/object": sym.native`s/object: attest dict`(
          { input: [sz.schemeValue], output: [sz.schemeValue] },
          (v) => {
            expect(v).toBeInstanceOf(ADict);
            return attest(freshIfSingleton(v));
          },
        ),
        "t/get": sym.rosetta`t/get: source returning dict`(
          { input: [], output: [sz.dynamic] },
          function (this: CallCtx) {
            return { price: 37 };
          },
        ),
        "t/pay": sym.native`t/pay: kwargs sink`(
          {
            input: [],
            inputRest: sz.schemeValue,
            output: [sz.boolean],
            effectful: false,
          },
          (...args: unknown[]) => {
            const val = args[1];
            const ok = isAttested(val);
            seen.pay = [...(seen.pay ?? []), ok];
            return new ABool(ok);
          },
        ),
        "t/inner": sym.native`t/inner: kwargs sink`(
          {
            input: [],
            inputRest: sz.schemeValue,
            output: [sz.boolean],
            effectful: false,
          },
          (...args: unknown[]) => {
            const val = args[1];
            const ok = isAttested(val);
            seen.inner = [...(seen.inner ?? []), ok];
            return new ABool(ok);
          },
        ),
        "t/say": sym.native`t/say: kwargs sink`(
          {
            input: [],
            inputRest: sz.schemeValue,
            output: [sz.boolean],
            effectful: false,
          },
          (...args: unknown[]) => {
            const flags: boolean[] = [];
            for (let i = 1; i < args.length; i += 2) flags.push(isAttested(args[i]));
            seen.say = [...(seen.say ?? []), ...flags];
            return new ABool(flags.every(Boolean));
          },
        ),
      }),
    });

    const opts = { capabilities: [cap] };
    expect((await exec("(t/pay :amount (s/number 37))", opts)).at(-1)).toBe(true);
    expect((await exec("(t/inner :a (t/get))", opts)).at(-1)).toBe(true);
    expect((await exec("(t/pay :amount (:price (t/get)))", opts)).at(-1)).toBe(true);
    expect((await exec('(t/say :text (s/string "hi") :flag (s/boolean #t))', opts)).at(-1)).toBe(true);
    expect((await exec('(t/say :text (s/string "k") :meta (s/object {:a 1}))', opts)).at(-1)).toBe(true);
    expect((await exec("(t/pay :amount (+ 1 2))", opts)).at(-1)).toBe(false);
    expect(seen).toEqual({
      pay: [true, true, false],
      inner: [true],
      say: [true, true, true, true],
    });
  });

  it("datumToSchemeSource preserves character literal syntax (#\\l)", async () => {
    const [form] = parseSync('(string-index "hello" #\\l)');
    const [idx] = await exec(form!);
    expect(idx).toBe(2);
  });
});
