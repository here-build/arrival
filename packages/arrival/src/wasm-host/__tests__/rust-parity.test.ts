import { describe, expect, it } from "vitest";
import { z } from "zod";
import { exec, execState } from "../../eval/generator-exec.js";
import { toJS } from "../../membrane/rosetta.js";
import { LexicalScope } from "../../eval/LexicalScope.js";
import { disposeRunContext } from "../../run/run-lifecycle.js";
import { EnvCapability } from "../../common/capability.js";
import { ArityMismatchError, ArrivalError, PurityError, UnboundVariableError } from "../../errors.js";
import { ABytevector } from "../../values/primitives/ABytevector.js";
import { ACharacter } from "../../values/primitives/ACharacter.js";
import { ADict } from "../../values/primitives/ADict.js";
import { AExact } from "../../values/primitives/AExact.js";
import { APair } from "../../values/primitives/APair.js";
import { AKeywordSymbol, ASymbol } from "../../values/primitives/ASymbol.js";
import { AVector } from "../../values/primitives/AVector.js";
import { RustExecSession } from "../session.js";
import { loadRustCapability } from "../../env/rust-capability-loader.js";

const overridableCapability = loadRustCapability("arrival/overridable");
const srfi151 = loadRustCapability("scheme/srfi-151");

interface ParityCase {
  readonly name: string;
  readonly code: string;
}

const PARITY_CASES: readonly ParityCase[] = [
  // R7RS exact rationals & arithmetic
  {
    name: "R7RS exact rationals sum to exact 1",
    code: "(+ (/ 1 3) (/ 2 3))",
  },
  {
    name: "R7RS exact rational arithmetic chain",
    code: "(list (* (/ 3 4) (/ 8 9)) (- (/ 5 6) (/ 1 3)) (numerator (/ 10 15)) (denominator (/ 10 15)))",
  },
  {
    name: "R7RS numeric predicates and floor/modulo",
    code: "(list (quotient 17 5) (remainder 17 5) (modulo -1 5) (gcd 24 36) (lcm 4 6))",
  },

  // Lists, pairs, cadr, append, reverse
  {
    name: "lists: cadr, caddr, append, reverse",
    code: "(let ((xs (append '(1 2) '(3 4 5)))) (list (car xs) (cadr xs) (caddr xs) (length xs) (reverse xs)))",
  },
  {
    name: "lists: map, filter, fold-left, assoc",
    code: "(list (map (lambda (x) (* x x)) '(1 2 3 4)) (filter even? '(1 2 3 4 5 6)) (assoc 'b '((a 1) (b 2) (c 3))))",
  },
  {
    name: "lists: quasiquote, unquote, unquote-splicing",
    code: "(let ((x 10) (ys '(20 30))) `(1 ,x ,@ys 40))",
  },

  // Strings & chars
  {
    name: "strings: append, length, substring, case conversion",
    code: '(let ((s (string-append "hello" " " "world"))) (list (string-length s) (substring s 6 11) (string-upcase "abc") (string-downcase "XYZ")))',
  },
  {
    name: "chars: conversion, predicates, ordering",
    code: String.raw`(list (char->integer #\A) (integer->char 97) (char-alphabetic? #\z) (char-numeric? #\7) (char<? #\a #\b) (list->string '(#\o #\k)))`,
  },

  // Vectors & bytevectors
  {
    name: "vectors: literal, make-vector, ref, length, conversion",
    code: "(let ((v #(10 20 30 40))) (list (vector-length v) (vector-ref v 2) (vector->list (list->vector '(5 6 7)))))",
  },
  {
    name: "bytevectors: literal, length, u8-ref, append, copy, utf8->string",
    code: "(let ((bv (bytevector-append #u8(104 105) #u8(33)))) (list (bytevector-length bv) (bytevector-u8-ref bv 0) (bytevector-u8-ref bv 2) (bytevector-length (bytevector-copy bv 1 3)) (utf8->string bv)))",
  },

  // Dicts & keyword accessors
  {
    name: "dicts: literal construction and :key accessor (present keys)",
    code: '(let ((d {:a 1 :b 2 :name "arrival"})) (list (:a d) (:b d) (:name d)))',
  },
  {
    name: "dicts: nested keyword lookup and map :key",
    code: '(let ((d {:user {:name "Ada" :scores (list 10 20 30)}})) (list (:name (:user d)) (map :v (list {:v 1} {:v 2} {:v 3}))))',
  },

  // SRFI-1
  {
    name: "SRFI-1: iota, partition, zip, delete-duplicates",
    code: "(list (iota 5 1 2) (partition even? '(1 2 3 4 5 6)) (zip '(a b c) '(1 2 3)) (delete-duplicates '(1 2 1 3 2 4 3)))",
  },
  {
    name: "SRFI-1: take, drop, append-map, every, any",
    code: "(list (take '(10 20 30 40 50) 3) (drop '(10 20 30 40 50) 3) (append-map (lambda (x) (list x (* x 10))) '(1 2 3)) (every even? '(2 4 6)) (any odd? '(2 4 7)))",
  },

  // SRFI-26
  {
    name: "SRFI-26: cut with positional and rest slots",
    code: "(list (map (cut * 2 <>) '(1 2 3 4)) ((cut list 'a <> 'c <>) 'b 'd) ((cut + 10 <...>) 1 2 3 4))",
  },

  // SRFI-28
  {
    name: "SRFI-28: format",
    code: '(list (format "hi ~a (~s)" "world" "ok") (format "~a + ~a = ~a" 2 3 (+ 2 3)))',
  },

  // SRFI-95
  {
    name: "SRFI-95: sort numbers and comparator on pairs",
    code: "(list (sort '(5 1 4 2 3) <) (sort '(5 1 4 2 3) >) (sort '((b 2) (a 1) (c 3)) (lambda (a b) (< (cadr a) (cadr b)))))",
  },

  // SRFI-235
  {
    name: "SRFI-235: compose",
    code: "(let ((f (compose (lambda (x) (* x 10)) (lambda (x) (+ x 1))))) (list (f 4) (map f '(0 1 2))))",
  },

  // Clojure threading, get-in, assoc-in, frequencies
  {
    name: "Clojure: -> and ->> threading macros",
    code: "(list (-> 5 (+ 3) (* 2) (- 1)) (->> '(1 2 3 4 5) (filter odd?) (map (lambda (x) (* x x))) (apply +)))",
  },
  {
    name: "Clojure: get-in on nested dicts",
    code: '(get-in {:a {:b {:c "found"}}} \'(:a :b :c))',
  },
  {
    name: "Clojure: assoc-in and update-in on dicts",
    code: "(let ((d (assoc-in {:a 1 :b 2} '(:c) 30))) (let ((d2 (update-in d '(:b) (lambda (x) (* x 10))))) (list (:a d2) (:b d2) (:c d2))))",
  },
  {
    name: "Clojure: frequencies",
    code: '(let ((freq (frequencies \'("a" "b" "a" "c" "b" "a")))) (list (dict-ref freq "a") (dict-ref freq "b") (dict-ref freq "c")))',
  },

  // Racket & Common Lisp polyglot helpers
  {
    name: "Racket: ~> / ~>> and dict-ref / dict-count",
    code: "(let ((d {:a 10 :b 20})) (list (~> 5 (+ 3) (* 2)) (~>> '(1 2 3) (map (lambda (x) (* x 10)))) (dict-ref d :a) (dict-count d)))",
  },
  {
    name: "Common Lisp: mapcar and remove-if",
    code: "(list (mapcar (lambda (x) (+ x 1)) '(1 2 3)) (mapcar + '(1 2 3) '(10 20 30)) (remove-if even? '(1 2 3 4 5)))",
  },

  // letrec & mutual recursion
  {
    name: "letrec mutual recursion (even/odd)",
    code: "(letrec ((is-even? (lambda (n) (if (= n 0) #t (is-odd? (- n 1))))) (is-odd? (lambda (n) (if (= n 0) #f (is-even? (- n 1)))))) (list (is-even? 10) (is-odd? 10) (is-even? 7) (is-odd? 7)))",
  },

  // 10,000-step TCO loop
  {
    name: "10,000-step tail-call optimized loop",
    code: "(let loop ((i 10000) (acc 0)) (if (= i 0) acc (loop (- i 1) (+ acc i))))",
  },

  // Closures & currying
  {
    name: "closures and higher-order currying",
    code: "(let ((make-adder (lambda (n) (lambda (x) (+ n x))))) (let ((add5 (make-adder 5))) (map add5 '(1 2 3 4))))",
  },
];

async function runBoth(code: string): Promise<{ ts: unknown[]; rust: unknown[] }> {
  const ts = [...(await exec(code))];
  const session = await RustExecSession.create();
  try {
    const rust = await session.exec(code);
    return { ts, rust };
  } finally {
    session.dispose();
  }
}

describe("TS exec() vs RustExecSession.exec() parity", () => {
  for (const tc of PARITY_CASES) {
    it(tc.name, async () => {
      const { ts, rust } = await runBoth(tc.code);
      expect(rust).toEqual(ts);
    });
  }

  it("SRFI-151: bitwise-and is doored in both TS and Rust", async () => {
    const tsErr = await exec("(bitwise-and 12 10)", { capabilities: [srfi151] }).then(
      () => null,
      (error: unknown) => error,
    );
    const session = await RustExecSession.create();
    try {
      const rustErr = await session.exec("(bitwise-and 12 10)").then(
        () => null,
        (error: unknown) => error,
      );
      expect(tsErr).toBeInstanceOf(Error);
      expect(rustErr).toBeInstanceOf(Error);
    } finally {
      session.dispose();
    }
  });

  it("try/catch handles thrown error with (catch (e) ...) syntax", async () => {
    const { ts, rust } = await runBoth(
      '(list (try (/ 10 2) (catch (e) "err")) (try (error "oops") (catch (e) (string-append "caught:" (error-object-message e)))))',
    );
    expect(rust).toEqual(ts);
  });

  it("dicts: missing :key accessor returns [] in both engines", async () => {
    const { ts, rust } = await runBoth("(:missing {:a 1})");
    expect(rust).toEqual(ts);
  });

  it("R7RS guard catches raised error and evaluates else clause", async () => {
    const { ts, rust } = await runBoth('(guard (ex (else (list "caught" (error-object-message ex)))) (error "boom"))');
    expect(rust).toEqual(ts);
  });

  it("define/overridable matches in both engines with kebab-case DoorCategoryWire", async () => {
    const code =
      '(define/overridable city (s/string) "Berlin") (define/overridable limit (s/number) 10) (list city limit)';
    const tsDefault = [...(await exec(code, { capabilities: [overridableCapability] }))];
    const rustSession = await RustExecSession.create({ capabilities: [overridableCapability] });
    try {
      const rustDefault = await rustSession.exec(code);
      // TS exec() yields one slot per top-level form (undefined for each define); Rust yields the final value(s).
      expect(tsDefault.at(-1)).toEqual(["Berlin", 10]);
      expect(rustDefault.at(-1)).toEqual(tsDefault.at(-1));
    } finally {
      rustSession.dispose();
    }
  });

  it("async TS EnvCapability.define matches in both engines", async () => {
    const mathCap = EnvCapability.define("parity/async-math", {
      symbols: (symbol, z) => ({
        "async-double": symbol.rosetta`async-double: doubles asynchronously`(
          {
            input: [z.number],
            output: [z.number],
          },
          async function (n: number) {
            await Promise.resolve();
            return n * 2;
          },
        ),
      }),
    });

    const code = "(map async-double '(1 2 3 4 5))";
    const ts = [...(await exec(code, { capabilities: [mathCap] }))];
    const session = await RustExecSession.create({ capabilities: [mathCap] });
    try {
      const rust = await session.exec(code);
      expect(rust).toEqual(ts);
    } finally {
      session.dispose();
    }
  });

  it("AJSObject === reference identity is preserved in both engines", async () => {
    const alpha = { id: "alpha", active: true, rank: 1 };
    const beta = { id: "beta", active: false, rank: 2 };
    const gamma = { id: "gamma", active: true, rank: 3 };

    const recordsCap = EnvCapability.define("parity/records", {
      symbols: (symbol, z) => ({
        "get-records": symbol.rosetta`get-records: returns live JS objects`(
          {
            input: [],
            output: [z.dynamic],
          },
          async function () {
            await Promise.resolve();
            return [alpha, beta, gamma];
          },
        ),
      }),
    });

    const code = "(filter (lambda (r) (:active r)) (vector->list (get-records)))";
    const [tsList] = (await exec(code, { capabilities: [recordsCap] })) as [unknown[]];
    const session = await RustExecSession.create({ capabilities: [recordsCap] });
    try {
      const [rustList] = (await session.exec(code)) as [unknown[]];
      expect(rustList).toEqual(tsList);
      expect(tsList[0]).toBe(alpha);
      expect(tsList[1]).toBe(gamma);
      expect(rustList[0]).toBe(alpha);
      expect(rustList[1]).toBe(gamma);
    } finally {
      session.dispose();
    }
  });

  it("exec() defaults to Rust/Wasm with per-form results", async () => {
    const prev = process.env.ARRIVAL_ENGINE;
    delete process.env.ARRIVAL_ENGINE;
    try {
      const res = await exec("(define x 10) (+ x 5)");
      expect(res).toEqual([undefined, 15]);
      expect(await exec("(+ (/ 1 3) (/ 2 3))")).toEqual([1]);
      expect(await exec("")).toEqual([]);

      await expect(exec("(nonexistent-rust-var)")).rejects.toBeInstanceOf(ArrivalError);
      await expect(exec("(nonexistent-rust-var)")).rejects.toBeInstanceOf(UnboundVariableError);
      await expect(exec("((lambda (a b) a) 1)")).rejects.toBeInstanceOf(ArityMismatchError);
      await expect(exec("(call/cc (lambda (k) (k 1)))")).rejects.toBeInstanceOf(PurityError);
    } finally {
      if (prev === undefined) {
        delete process.env.ARRIVAL_ENGINE;
      } else {
        process.env.ARRIVAL_ENGINE = prev;
      }
    }
  });

  it("persistent multi-turn execState over LexicalScope.fresh() runs on RustExecSession and disposes cleanly", async () => {
    const prev = process.env.ARRIVAL_ENGINE;
    process.env.ARRIVAL_ENGINE = "rust-state";
    try {
      const scope = LexicalScope.fresh("rust-parity-session");
      const first = await execState("(define x 10)", { scope });
      expect(first.scope).toBe(scope);
      expect(first.runCtx.vocabulary).toBeDefined();

      const second = await execState("(+ x 5)", { scope, runCtx: first.runCtx });
      expect(second.scope).toBe(scope);
      expect(second.runCtx).toBe(first.runCtx);
      expect(second.values).toHaveLength(1);
      const secondVal = second.values[0];
      expect(secondVal).toBeDefined();
      if (secondVal !== undefined) expect(toJS(secondVal, {})).toBe(15);

      await disposeRunContext(first.runCtx);
      // Disposing a RunContext winds down its run resources while preserving LexicalScope bindings across a fresh RunContext.
      const third = await execState("x", { scope });
      expect(third.runCtx).not.toBe(first.runCtx);
      const thirdVal = third.values[0];
      expect(thirdVal).toBeDefined();
      if (thirdVal !== undefined) expect(toJS(thirdVal, {})).toBe(10);
    } finally {
      if (prev === undefined) {
        delete process.env.ARRIVAL_ENGINE;
      } else {
        process.env.ARRIVAL_ENGINE = prev;
      }
    }
  });

  it("exec() and RustExecSession with custom EnvCapability.define (rosetta + flat config + Zod validation + auto-doors + aliases + lazy resources) match end-to-end", async () => {
    const prev = process.env.ARRIVAL_ENGINE;
    process.env.ARRIVAL_ENGINE = "rust-state";
    let resourceSpawns = 0;
    let resourceDisposed = 0;
    try {
      const cap = EnvCapability.define("parity/config-rosetta", {
        configuration: {
          prefix: z.string(),
          factor: z.number().default(2),
          secret: z.string().optional(),
        },
        resources: () => {
          resourceSpawns += 1;
          return {
            tag: "live-res",
            dispose() {
              resourceDisposed += 1;
            },
          };
        },
        symbols: (symbol, sz) => ({
          "fmt-scale": symbol.rosetta`fmt-scale: scales and labels`(
            { input: [sz.number], output: [sz.string] },
            function (n: number) {
              return `${this.configuration.prefix}:${this.resources.tag}:${n * this.configuration.factor}`;
            },
          ),
          "fmt-alias": symbol.alias`fmt-scale`,
          "gated-op": symbol.rosetta`gated-op: needs secret`(
            { input: [], output: [sz.string], requiresConfig: ["secret"] },
            function () {
              return String(this.configuration.secret);
            },
          ),
        }),
      });

      const res = await exec("(list (fmt-scale 7) (fmt-alias 3))", {
        capabilities: [cap],
        config: { prefix: "ok", factor: 3, unrelatedKey: true },
      });
      expect(res).toEqual([["ok:live-res:21", "ok:live-res:9"]]);
      expect(resourceSpawns).toBe(1);
      expect(resourceDisposed).toBe(1);

      // Missing required config key throws ZodError during config slicing.
      await expect(exec("(fmt-scale 1)", { capabilities: [cap], config: {} })).rejects.toThrow();

      // Missing requiresConfig key auto-doors.
      await expect(exec("(gated-op)", { capabilities: [cap], config: { prefix: "ok" } })).rejects.toThrow(/secret/);

      // Direct RustExecSession enforces the same config slicing, Zod validation, auto-doors, and disposal.
      const session = await RustExecSession.create({
        capabilities: [cap],
        config: { prefix: "direct", factor: 4 },
      });
      try {
        expect(await session.exec("(fmt-alias 5)")).toEqual(["direct:live-res:20"]);
      } finally {
        await session.disposeAsync();
      }
      expect(resourceSpawns).toBe(2);
      expect(resourceDisposed).toBe(2);
    } finally {
      if (prev === undefined) {
        delete process.env.ARRIVAL_ENGINE;
      } else {
        process.env.ARRIVAL_ENGINE = prev;
      }
    }
  });

  it("execState() on Rust returns exact boxed SchemeValue classes losslessly", async () => {
    const prev = process.env.ARRIVAL_ENGINE;
    delete process.env.ARRIVAL_ENGINE;
    try {
      const state = await execState(String.raw`(/ 1 3) '(1 . 2) #(1 2) 'foo :bar #\a #u8(1 255) {:k 1}`);
      try {
        expect(state.values).toHaveLength(8);
        const [rat, pair, vec, sym, kw, ch, bv, dict] = state.values;

        expect(rat).toBeInstanceOf(AExact);
        expect((rat as AExact).num).toBe(1);
        expect((rat as AExact).denom).toBe(3);

        expect(pair).toBeInstanceOf(APair);
        expect((pair as APair<AExact, AExact>).car).toBeInstanceOf(AExact);
        expect(((pair as APair<AExact, AExact>).car as AExact).num).toBe(1);
        expect((pair as APair<AExact, AExact>).cdr).toBeInstanceOf(AExact);
        expect(((pair as APair<AExact, AExact>).cdr as AExact).num).toBe(2);

        expect(vec).toBeInstanceOf(AVector);
        expect((vec as AVector).length).toBe(2);

        expect(sym).toBeInstanceOf(ASymbol);
        expect(sym).not.toBeInstanceOf(AKeywordSymbol);
        expect((sym as ASymbol).__name__).toBe("foo");

        expect(kw).toBeInstanceOf(AKeywordSymbol);
        expect((kw as ASymbol).__name__).toBe(":bar");

        expect(ch).toBeInstanceOf(ACharacter);
        expect((ch as ACharacter).__char__).toBe("a");

        expect(bv).toBeInstanceOf(ABytevector);
        expect([...(bv as ABytevector).__bytevector__]).toEqual([1, 255]);

        expect(dict).toBeInstanceOf(ADict);
        expect((dict as ADict).get("k")).toBeInstanceOf(AExact);
        expect(((dict as ADict).get("k") as AExact).num).toBe(1);
      } finally {
        await disposeRunContext(state.runCtx);
      }
    } finally {
      if (prev === undefined) {
        delete process.env.ARRIVAL_ENGINE;
      } else {
        process.env.ARRIVAL_ENGINE = prev;
      }
    }
  });
});
