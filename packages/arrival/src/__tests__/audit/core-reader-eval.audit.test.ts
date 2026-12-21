import { describe, expect, it } from "vitest";

import { PortabilityError, isHostRuntimeBug } from "../../errors.js";
import * as arrivalPkg from "../../index.js";
import { EnvCapability, exec, execState, LexicalScope, parse } from "../../index.js";
import { accessMember, NOT_FOUND } from "../../membrane/interop-access.js";
import { typeErrorMessage } from "../../membrane/typecheck.js";
import { CONSTANT_CTX } from "../../run/RunContext.js";
import { printValue } from "../../values/print.js";
import { AExact } from "../../values/primitives/AExact.js";
import { ANativeProcedure } from "../../values/primitives/ANativeProcedure.js";
import { nil } from "../../values/primitives/ANil.js";
import { __tieKnot, APair } from "../../values/primitives/APair.js";
import { AString } from "../../values/primitives/AString.js";
import { AValue } from "../../values/primitives/AValue.js";
import { tf } from "../../values/tagless-final.js";

describe("Audit 1.1: AString tagless map contract vs ACallable", () => {
  it("positive: tagless map works on AVector with a Scheme lambda", async () => {
    const [res] = await exec(`(map (lambda (x) (+ x 1)) [1 2 3])`);
    expect(res).toEqual([2, 3, 4]);
  });

  it("negative: AString[tf('map')] rejects ACallable passed per AValue contract", async () => {
    // Passes a live TS ALambda directly to AString[tf("map")].
    const prev = process.env.ARRIVAL_ENGINE;
    process.env.ARRIVAL_ENGINE = "ts";
    try {
      const state = await execState(`(lambda (ch) ch)`);
      const fn = state.values[0];
      const str: AValue = new AString("ab");
      // AValue.ts declares ["arrival/tagless-final/map"](fn: unknown, runCtx: RunContext)
      // expecting ACallable, whereas AString passes fn directly to Array.prototype.map.
      const mapped = await str[tf("map")]?.(fn, CONSTANT_CTX);
      expect(mapped).toBeInstanceOf(AString);
      expect((mapped as AString).valueOf()).toBe("ab");
    } finally {
      if (prev === undefined) delete process.env.ARRIVAL_ENGINE;
      else process.env.ARRIVAL_ENGINE = prev;
    }
  });
});

describe("Audit 1.2: syntax-rules over {...} dict literals", () => {
  it("positive: syntax-rules substitutes pattern variables inside lists and [...] vectors", async () => {
    const vals = await exec(`
      (define-syntax wrap-pair
        (syntax-rules ()
          ((wrap-pair x) (list x [x]))))
      (wrap-pair 42)
    `);
    expect(vals.at(-1)).toEqual([42, [42]]);
  });

  it("negative: syntax-rules should substitute pattern variables inside {...} dict templates", async () => {
    const vals = await exec(`
      (define-syntax make-box
        (syntax-rules ()
          ((make-box x) {:v x})))
      (:v (make-box 42))
    `);
    expect(vals.at(-1)).toBe(42);
  });
});

describe("Audit 1.3: AKernelKeyword lexical shadowing & cond => keyword", () => {
  it("positive: local binding shadows ordinary builtin procedure name", async () => {
    const [res] = await exec(`(let ((list (lambda () 99))) (list))`);
    expect(res).toBe(99);
  });

  it("negative: local binding should shadow kernel special-form keyword like lambda", async () => {
    const [res] = await exec(`(let ((lambda (lambda () 99))) (lambda))`);
    expect(res).toBe(99);
  });

  it("positive: cond => invokes a lambda procedure on the test value", async () => {
    const [res] = await exec(`(cond ((dict :a 7) => (lambda (d) (:a d))))`);
    expect(res).toBe(7);
  });

  it("negative: cond => should accept an applyable :keyword accessor", async () => {
    const [res] = await exec(`(cond ((dict :a 7) => :a))`);
    expect(res).toBe(7);
  });
});

describe("Audit 1.4: Reader character/string escapes & numeric exact coercion", () => {
  it(String.raw`positive: #\alarm evaluates to BEL (U+0007) and \n parses in strings`, async () => {
    const [alarm, str] = await exec(String.raw`#\alarm "a\nb"`);
    expect(alarm).toBe("\u0007");
    expect(str).toBe("a\nb");
  });

  it(String.raw`negative: R7RS string escapes \a and line continuation \<newline> should parse`, async () => {
    const [bell, joined] = await exec(
      String.raw`"\a" "a\
   b"`,
    );
    expect(bell).toBe("\u0007");
    expect(joined).toBe("ab");
  });

  it("positive: (exact 0.25) converts terminating decimal float cleanly", async () => {
    const [val] = await exec(`(exact 0.25)`);
    expect(val).toBe(0.25);
  });

  it("negative: #e1e-7 scientific notation should coerce via inexact->exact without overflow", async () => {
    const [val] = await exec(`#e1e-7`);
    expect(val).toBeCloseTo(1e-7, 12);
  });

  it("positive: typeErrorMessage uses 'a' before consonant noun", () => {
    expect(typeErrorMessage("f", "number", ["string"])).toContain("a string");
  });

  it("negative: typeErrorMessage should use 'an' before vowel-initial noun like array", () => {
    expect(typeErrorMessage("f", "number", ["array"])).toContain("an array");
  });
});

describe("Audit 1.5: Parse sanity + RunContext isolation smoke", () => {
  it("positive: valid capability run preserves provenance on plain string return", async () => {
    const cap = EnvCapability.define("audit/cap", {
      symbols: (sym, zod) => ({
        "audit/src": sym.rosetta`audit/src: test`({ input: [], output: [zod.string] }, () => "abcdef"),
      }),
    });
    const scope = LexicalScope.fresh("audit-1");
    const forms = await parse(`(audit/src)`);
    expect(forms).toHaveLength(1);
    const state = await execState(`(audit/src)`, { capabilities: [cap], scope });
    expect(state.values[0]).toBeInstanceOf(AString);
  });
});

describe("Audit 1.6: P0-2 tails (AString strictGate/graft, mark_cycles O(N), Symbol.description, parseSync, host errors)", () => {
  it("positive: AString.freeze makes __string__ non-writable and non-configurable", () => {
    const s = new AString("frozen");
    s.freeze();
    const desc = Object.getOwnPropertyDescriptor(s, "__string__");
    expect(desc?.value).toBe("frozen");
    expect(desc?.writable).toBe(false);
    expect(desc?.configurable).toBe(false);
  });

  it("negative: (map fn str) maps characters in default mode and strictGates in strict mode", async () => {
    const [res] = await exec(`(map (lambda (ch) (char-upcase ch)) "ab")`);
    expect(res).toBe("AB");
    await expect(exec(`(map (lambda (ch) ch) "ab")`, { strict: true })).rejects.toThrow(PortabilityError);
    await expect(exec(`(map (lambda (ch) ch) "ab")`, { strict: true })).rejects.toThrow(/string-map/);
  });

  it("negative: AString.prototype does not graft String.prototype methods", () => {
    expect("charCodeAt" in AString.prototype).toBe(false);
    expect(accessMember(new AString("abc"), "charCodeAt")).toBe(NOT_FOUND);
  });

  it("negative: APair.mark_cycles handles deep 20k lists linearly while preserving cycle vs shared-DAG printing", async () => {
    let head: APair<AExact, APair<any, any> | typeof nil> = new APair(new AExact(20_000), nil);
    for (let i = 19_999; i >= 1; i--) {
      head = new APair(new AExact(i), head);
    }
    head.mark_cycles();
    expect(head.have_cycles()).toBe(false);

    const cyc = new APair(new AExact(1), nil);
    __tieKnot(cyc, "cdr", cyc);
    expect(cyc.toString()).toBe("#0=(1 . #0#)");

    const [dag] = await execState(`(let ((x '(1))) (cons x x))`).then((s) => s.values);
    expect(printValue(dag)).toBe("((1) 1)");
  });

  it("negative: parseSync is exported and matches async parse", async () => {
    const syncFn = (arrivalPkg as { parseSync?: (src: string) => unknown[] }).parseSync;
    expect(typeof syncFn).toBe("function");
    const syncForms = syncFn!("(+ 1 2) [3 4]");
    const asyncForms = await parse("(+ 1 2) [3 4]");
    expect(syncForms.map((f) => printValue(f))).toEqual(asyncForms.map((f) => printValue(f)));
  });

  it("negative: Symbol.description handles symbol names containing ')' without regex truncation", () => {
    const proc = new ANativeProcedure({
      name: Symbol("#:foo)bar"),
      arity: { min: 0, max: 0 },
      impl: () => nil,
    });
    expect(printValue(proc)).toBe("#<procedure:foo)bar>");
  });

  it("negative: typeErrorMessage handles empty expectation string without matching vowel and uses 'an' for exact", () => {
    expect(typeErrorMessage("f", "number", [""])).toBe("Expecting a  got number in expression `f`");
    expect(typeErrorMessage("f", "number", ["exact"])).toContain("an exact");
  });

  it("negative: isHostRuntimeBug matches SpiderMonkey and JSC property-access TypeErrors", () => {
    expect(isHostRuntimeBug(new TypeError('can\'t access property "x" of null'))).toBe(true);
    expect(isHostRuntimeBug(new TypeError("undefined is not an object (evaluating 'x.y')"))).toBe(true);
  });
});
