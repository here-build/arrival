import { describe, expect, it } from "vitest";

import { contractOf } from "../../common/capability-internals.js";
import { defOf } from "../../common/scheme-zod/index.js";
import { deepProvenance, EnvCapability, exec, execState, symbol } from "../../index.js";
import { makeOracle } from "../../lsp-internals/index.js";
import { EvalTrace } from "../../provenance/index.js";
import { AValue } from "../../values/primitives/AValue.js";
import { loadRustCapability } from "../../env/rust-capability-loader.js";

const srfi128Capability = loadRustCapability("scheme/srfi-128");
const srfi189Capability = loadRustCapability("scheme/srfi-189");

describe("Audit 2.1: common/symbols/* contract preservation", () => {
  it("positive: symbol.native preserves doc and emit on contract", () => {
    const emit = (() => null) as never;
    const def = symbol.native`demo: sample doc`({ input: [], output: [], emit }, function (): void {
      return;
    });
    const contract = contractOf(def) as { doc?: string; emit?: unknown } | undefined;
    expect(contract?.doc).toBe("sample doc");
    expect(contract?.emit).toBe(emit);
  });

  it("negative: symbol.keyword should preserve authored doc via contractOf", () => {
    const def = symbol.keyword`lambda: create an anonymous procedure`;
    const contract = contractOf(def) as { doc?: string } | undefined;
    expect(contract?.doc).toBe("create an anonymous procedure");
  });

  it("negative: symbol.define should preserve emit, narrows, and refPolicy on contract", () => {
    const emit = (() => null) as never;
    const narrows = { witness: "string?" };
    const def = symbol.define`my-pred: doc`(
      {
        input: [],
        output: [],
        emit,
        narrows,
        refPolicy: "eta",
      },
      "#t",
    );
    expect(def.emit).toBe(emit);
    expect(def.narrows).toEqual(narrows);
    expect(def.refPolicy).toBe("eta");
  });

  it("negative: symbol.macro should split 'name: doc' instead of keeping ':' in symbol name", () => {
    const def = symbol.macro`my-mac: macro doc`((code) => code);
    expect(def.name).toBe("my-mac");
  });
});

describe("Audit 2.2: kwargs-rejection SYNTH_NAMES pollution", () => {
  const cap = EnvCapability.define("audit/kwargs", {
    symbols: (sym, zod) => ({
      "audit/connect": sym.rosetta`audit/connect: connect host`(
        { input: [], inputRest: { host: zod.string.optional() }, output: [zod.string] },
        (opts) => String((opts as { host?: string }).host ?? ""),
      ),
    }),
  });

  it("positive: close typo :hos suggests :host", async () => {
    await expect(exec(`(audit/connect :hos "localhost")`, { capabilities: [cap] })).rejects.toThrow(/:host/);
  });

  it("negative: unrelated unknown key :bar must NOT suggest :car on a tool without :car", async () => {
    try {
      await exec(`(audit/connect :bar "x")`, { capabilities: [cap] });
      // Tolerated far-unknown key drops :bar cleanly -> test passes once bug is fixed!
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      expect(msg).not.toMatch(/did you mean :car\?/);
    }
  });
});

describe("Audit 2.3: R7RS stdlib async comparator, memq, guard, provenance", () => {
  const testCap = EnvCapability.define("audit/stdlib-cap", {
    symbols: (sym, zod) => ({
      "audit/js-nums": sym.rosetta`audit/js-nums: borrowed js number array`(
        { input: [], output: [zod.dynamic] },
        () => [1, 2, 3],
      ),
      "audit/tainted": sym.rosetta`audit/tainted: tainted string`({ input: [], output: [zod.string] }, () => "abcdef"),
    }),
  });

  it("positive: member with native JS comparator = finds matching element", async () => {
    const [res] = await exec(`(member 2 (list 1 2 3) =)`);
    expect(res).toEqual([2, 3]);
  });

  it("negative: member with Scheme lambda comparator should await verdict instead of matching index 0", async () => {
    const [res] = await exec(`(member 2 (list 1 2 3) (lambda (a b) (= a b)))`);
    expect(res).toEqual([2, 3]);
  });

  it("positive: memv accepts borrowed AJSArray via 2-arg z.listAlike contract", async () => {
    const state = await execState(`(memv 2 (audit/js-nums))`, { capabilities: [testCap] });
    expect(state.runCtx.vocabulary?.get("memv")).toBeDefined();
    const c = contractOf(state.runCtx.vocabulary!.get("memv") as never) as { in?: unknown } | undefined;
    expect(defOf(c?.in)?.rest ?? undefined).toBeUndefined();
    const [res] = await exec(`(memv 2 (audit/js-nums))`, { capabilities: [testCap] });
    expect(res).toEqual([2, 3]);
  });

  it("negative: memq contract should declare fixed 2-arg input instead of variadic inputRest: z.pair", async () => {
    // Inspects TS-side runCtx.vocabulary directly.
    const prev = process.env.ARRIVAL_ENGINE;
    process.env.ARRIVAL_ENGINE = "ts";
    try {
      const { runCtx } = await execState(`(begin)`);
      const c = contractOf(runCtx.vocabulary!.get("memq") as never) as { in?: unknown } | undefined;
      expect(defOf(c?.in)?.rest ?? undefined).toBeUndefined();
    } finally {
      if (prev === undefined) delete process.env.ARRIVAL_ENGINE;
      else process.env.ARRIVAL_ENGINE = prev;
    }
  });

  it("positive: guard catches raised value when no outer exception handler interferes", async () => {
    const [res] = await exec(`(guard (ex ((number? ex) 'num)) (raise 1))`);
    expect(res).toBe("num");
  });

  it("negative: inner guard must intercept raise before an enclosing with-exception-handler", async () => {
    const [res] = await exec(
      `(with-exception-handler (lambda (_e) 'outer) (lambda () (guard (ex ((number? ex) 'inner)) (raise 1))))`,
    );
    expect(res).toBe("inner");
  });

  it("positive: string-copy preserves input provenance under eagerStamps", async () => {
    const trace = new EvalTrace();
    const { scope } = await execState(`(define s (audit/tainted))`, { capabilities: [testCap], tap: trace });
    const state = await execState(`(string-copy s 0 3)`, { scope, eagerStamps: true });
    expect(deepProvenance(state.values[0] as AValue).size).toBeGreaterThan(0);
  });

  it("negative: substring should also preserve input provenance under eagerStamps", async () => {
    const trace = new EvalTrace();
    const { scope } = await execState(`(define s (audit/tainted))`, { capabilities: [testCap], tap: trace });
    const state = await execState(`(substring s 0 3)`, { scope, eagerStamps: true });
    expect(deepProvenance(state.values[0] as AValue).size).toBeGreaterThan(0);
  });
});

describe("Audit 2.4: SRFI-128 & SRFI-189 bugs", () => {
  it("positive: (make-default-comparator) works with =?", async () => {
    const [res] = await exec(`(=? (make-default-comparator) 1 1)`, { capabilities: [srfi128Capability] });
    expect(res).toBe(true);
  });

  it("negative: default-comparator should be a comparator value usable directly in (=? default-comparator 1 1)", async () => {
    const [res] = await exec(`(=? default-comparator 1 1)`, { capabilities: [srfi128Capability] });
    expect(res).toBe(true);
  });

  it("positive: just? distinguishes (just 1) from (nothing)", async () => {
    const [t, f] = await exec(`(just? (just 1)) (just? (nothing))`, { capabilities: [srfi189Capability] });
    expect(t).toBe(true);
    expect(f).toBe(false);
  });

  it("negative: just? should return #f for malformed 1-element list '(just) without payload cdr", async () => {
    const [res] = await exec(`(just? '(just))`, { capabilities: [srfi189Capability] });
    expect(res).toBe(false);
  });
});

describe("Audit 2.5: Oracle bracket matching & quoted scope isolation", () => {
  const oracleEnv = {
    boundSymbols: () => new Set(["+"]),
    signatureOf: () => null,
    isCallable: (id: string) => id === "+",
  };

  it("positive: oracle accepts matching parens and tracks lexical let bindings", () => {
    const oracle = makeOracle(oracleEnv);
    expect(oracle.feasible("(+ 1 2)")).toBe(true);
    const state = oracle.analyze("(let ((real-sym 1)) (");
    expect([...(state.validSymbols() ?? [])]).toContain("real-sym");
  });

  it("negative: oracle should reject mismatched bracket pair '(]'", () => {
    const oracle = makeOracle();
    expect(oracle.feasible("(]")).toBe(false);
  });

  it("negative: quoted '(define fake-sym 1) should NOT pollute oracle validSymbols", () => {
    const oracle = makeOracle(oracleEnv);
    const state = oracle.analyze("'(define fake-sym 1) (");
    expect([...(state.validSymbols() ?? [])]).not.toContain("fake-sym");
  });
});
