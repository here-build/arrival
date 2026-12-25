import { describe, expect, it } from "vitest";
import { z } from "zod";
import { EnvCapability } from "../common/capability.js";
import { makeCallCtx } from "../run/CallCtx.js";
import { applyCallback, type ACallable } from "../values/primitives/ACallable.js";
import { exec, execState } from "../eval/generator-exec.js";
import { EvalTrace } from "../provenance/trace.js";
import { AExact } from "../values/primitives/AExact.js";
import { schemeTrue } from "../values/primitives/ABool.js";
import { APair } from "../values/primitives/APair.js";
import { ASymbol } from "../values/primitives/ASymbol.js";
import { AValue } from "../values/primitives/AValue.js";

class CustomBoxedThing {
  constructor(readonly label: string) {}
}

describe("0.13.1 wasm interop & EvalTrace regressions", () => {
  it("exposes top-level Wasm defines via state.scope.lookup after execState", async () => {
    const s = await execState("(define (compact x) (+ x 1))");
    const fn = s.scope.lookup("compact");
    expect(fn).toBeDefined();
    expect(fn).toBeInstanceOf(AValue);
    const out = await applyCallback(fn as ACallable, [new AExact(41)], makeCallCtx(s.runCtx));
    expect((out as AValue)["arrival/toJS"]()).toBe(42);
  });

  it("preserves APair and keyword ASymbol (with tagless-final/apply) for symbol.native inputRest: sz.schemeValue", async () => {
    let captured: unknown[] = [];
    const cap = EnvCapability.define("test/native-rest", {
      symbols: (symbol, sz) => ({
        capture: symbol.native`capture`(
          { input: [], inputRest: sz.schemeValue, output: [sz.boolean] },
          function (...args) {
            captured = args;
            return schemeTrue;
          },
        ),
      }),
    });

    const out = await exec("(capture (list 1) :identity :id)", { capabilities: [cap] });
    expect(out).toEqual([true]);
    expect(captured).toHaveLength(3);
    expect(captured[0]).toBeInstanceOf(APair);
    expect(captured[1]).toBeInstanceOf(ASymbol);
    expect(String(captured[1])).toBe(":identity");
    expect(typeof (captured[1] as unknown as Record<string, unknown>)["arrival/tagless-final/apply"]).toBe("function");
    expect(captured[2]).toBeInstanceOf(ASymbol);
    expect(String(captured[2])).toBe(":id");
  });

  it("boxes class instances as AJSObject for sz.box.pipe(z.instanceof(...)) and unions containing sz.box", async () => {
    const boxed = z.instanceof(CustomBoxedThing);
    const cap = EnvCapability.define("test/boxed-class", {
      symbols: (symbol, sz) => ({
        "make-thing": symbol.rosetta`make-thing`(
          { input: [sz.string], output: [sz.box.pipe(boxed)] },
          function (label) {
            return new CustomBoxedThing(label);
          },
        ),
        "read-direct": symbol.rosetta`read-direct`(
          { input: [sz.box.pipe(boxed)], output: [sz.string] },
          function (thing) {
            return thing.label;
          },
        ),
        "read-union": symbol.rosetta`read-union`(
          { input: [sz.union([sz.string, sz.box.pipe(boxed)])], output: [sz.string] },
          function (v) {
            return typeof v === "string" ? v : v.label;
          },
        ),
      }),
    });

    const out = await exec(`(define t (make-thing "ok")) (list (read-direct t) (read-union t) (read-union "raw"))`, {
      capabilities: [cap],
    });
    expect(out.at(-1)).toEqual(["ok", "ok", "raw"]);
  });

  it("decodes long lists like (iota 3000) without overflowing the call stack", async () => {
    const out = await exec("(length (iota 3000))");
    expect(out).toEqual([3000]);
  });

  it("retains boxed AValue (WeakRef-compatible) in EvalTrace.exitCrossing for primitive string returns", async () => {
    const cap = EnvCapability.define("test/trace-weakref", {
      symbols: (symbol, sz) => ({
        "fetch-str": symbol.rosetta`fetch-str`({ input: [], output: [sz.string] }, function () {
          return "hello-trace";
        }),
      }),
    });

    const trace = new EvalTrace();
    const out = await exec("(fetch-str)", { capabilities: [cap], tap: trace });
    expect(out).toEqual(["hello-trace"]);
    const point = [...trace.points()].find((p) => p.invocation.value !== undefined);
    expect(point).toBeDefined();
    expect(point!.invocation.value).toBeInstanceOf(AValue);
    expect(() => new WeakRef(point!.invocation.value as object)).not.toThrow();
  });

  it("groups raced parallel map crossings under per-iteration EvalTrace children in element order", async () => {
    let second = 0;
    let firstSameSettled!: () => void;
    const bReachedSame = new Promise<void>((resolve) => {
      firstSameSettled = resolve;
    });

    const cap = EnvCapability.define("test/raced-fanout", {
      symbols: (symbol, sz) => ({
        read_item: symbol.rosetta`read_item`({ input: [sz.string], output: [sz.string] }, async function (path) {
          if (path === "a") {
            await bReachedSame;
            return "a";
          }
          if (path === "same") {
            const val = String(++second);
            firstSameSettled();
            return val;
          }
          await new Promise<void>((r) => setTimeout(r, 0));
          return path;
        }),
      }),
    });

    const trace = new EvalTrace();
    const out = await exec(`(map (lambda (p) (let ((body (read_item p))) (read_item "same"))) '("a" "b"))`, {
      capabilities: [cap],
      tap: trace,
    });
    expect(out).toEqual([["2", "1"]]);

    const points = [...trace.points()];
    expect(points).toHaveLength(4);
    const fan = points[0]!.invocation.parent?.parent;
    expect(fan).toBeDefined();
    expect(fan!.children).toHaveLength(2);
    const iter0Values = fan!.children[0]!.children.map((c) => (c.value as AValue | undefined)?.["arrival/toJS"]());
    const iter1Values = fan!.children[1]!.children.map((c) => (c.value as AValue | undefined)?.["arrival/toJS"]());
    expect(iter0Values).toEqual(["a", "2"]);
    expect(iter1Values).toEqual(["b", "1"]);
  });
});
