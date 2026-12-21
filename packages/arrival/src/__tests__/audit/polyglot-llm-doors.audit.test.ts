import { describe, expect, it } from "vitest";

import { ParseError } from "../../errors.js";
import { exec, execState, parse } from "../../index.js";
import { parse as parseReader } from "../../reader/parse.js";
import type { APair } from "../../values/primitives/APair.js";
import { AVector } from "../../values/primitives/AVector.js";
import type { SchemeValue } from "../../values/types.js";

function errorCodes(err: unknown): string[] {
  const codes: string[] = [];
  for (let cur = err; cur instanceof Error; cur = cur.cause as Error | undefined) {
    const code = (cur as { code?: unknown }).code;
    if (typeof code === "string") codes.push(code);
  }
  return codes;
}

async function expectDoor(src: string, code: string | RegExp, msgPattern?: RegExp, strict = false): Promise<void> {
  try {
    await (strict ? parseReader(src, undefined, true) : exec(src));
    throw new Error(`Expected ${src} to fail with door ${String(code)}, but it succeeded`);
  } catch (error) {
    const codes = errorCodes(error);
    const fullText = error instanceof Error ? error.message : String(error);
    if (typeof code === "string") {
      expect(codes, `Actual error message: ${fullText}`).toContain(code);
    } else {
      expect(codes.some((c) => code.test(c))).toBe(true);
    }
    if (msgPattern) {
      expect(fullText).toMatch(msgPattern);
    }
  }
}

describe("Stage A — Decision 1: lambda/define bracket formals & BG2 destructuring doors", () => {
  it("positive: Clojure-style (let [a 1 b 2] (+ a b)) works as Loose-absorb", async () => {
    const [sum] = await exec("(let [a 1 b 2] (+ a b))");
    expect(sum).toBe(3);
  });

  it("negative: Clojure-style ((lambda [x y] (+ x y)) 10 20) absorbs flat symbol vector", async () => {
    const [sum] = await exec("((lambda [x y] (+ x y)) 10 20)");
    expect(sum).toBe(30);
  });

  it("negative: Racket optional parameter default (define (f [x 1]) x) rejects loudly instead of 0-arity closure", async () => {
    await expectDoor("(define (f [x 1]) x)", "E-DEFINE-DEFAULT-PARAM", /\(define \(f/i);
  });

  it("negative: destructuring in lambda and let raises teaching doors instead of 0-arity or generic mismatch", async () => {
    await expectDoor(
      "(lambda ([a b]) a)",
      /E-(DESTRUCTURING-UNSUPPORTED|LAMBDA-BRACKET-FORMALS)/,
      /car|cadr|single symbol/i,
    );
    await expectDoor("(lambda ({:keys [a]}) a)", /E-(DESTRUCTURING-UNSUPPORTED|LAMBDA-BRACKET-FORMALS)/, /:key|@ /i);
    await expectDoor("(let [{:keys [a]} {:a 1}] a)", /E-(DESTRUCTURING-UNSUPPORTED|LET-BRACKET-BINDING)/, /:key|dict/i);
    await expectDoor(
      "(let (([a b] '(1 2))) a)",
      /E-(DESTRUCTURING-UNSUPPORTED|LET-BRACKET-BINDING)/,
      /car|single symbol/i,
    );
  });

  it("negative: quasiquote let [a ,x], letrec* door name, #::foo, and {:a, :b} edge cases stay sound", async () => {
    const state = await execState("(let ((x 3)) `(let [a ,x] a))");
    const qqForm = state.values[0] as APair<SchemeValue, APair<SchemeValue, SchemeValue>>;
    const bindings = (qqForm.cdr as APair<SchemeValue, SchemeValue>).car;
    expect(bindings).toBeInstanceOf(AVector);
    expect((bindings as AVector<SchemeValue>).evalElements).toBe(true);

    try {
      await exec("(letrec* [a 1 b] a)");
      throw new Error("expected throw");
    } catch (error) {
      expect((error as Error).message).toContain("letrec*");
    }

    await expect(parse("#::foo")).rejects.toThrow(ParseError);

    await expect(parse("{:a, :b}")).rejects.toThrow();
  });
});

describe("Stage A — Decision 2: Glued JSON colons & Clojure #_form", () => {
  it('positive: spaced JSON {"a": 1, "b": false} parses and evaluates cleanly', async () => {
    const [obj] = await exec('{"a": 1, "b": false}');
    expect(obj).toEqual({ a: 1, b: false });
  });

  it('negative: glued JSON {"a":1,"b":false,"c":"hi","d":null} must not turn values into :keywords', async () => {
    const [obj] = await exec('{"a":1,"b":false,"c":"hi","d":null}');
    expect(obj).toEqual({ a: 1, b: false, c: "hi", d: [] });
  });

  it("negative: Clojure #_form acts as datum discard comment in loose mode and rejects in strict mode", async () => {
    const [res] = await exec("#_ (ignored 1 2) 42");
    expect(res).toBe(42);
    await expect(parseReader("#_ 1", undefined, true)).rejects.toThrow(/#;/);
  });
});

describe("Stage A — Decision 4: Complete 25-Family LLM Errors-as-Doors Matrix", () => {
  it("positive: quoted '#(+ % 1) stays an R7RS constant vector and {a:1} rejects as E-DICT-BAD-KEY", async () => {
    const [vec] = await exec("'#(+ % 1)");
    expect(Array.isArray(vec)).toBe(true);
    expect(vec).toHaveLength(3);
    await expectDoor("{a:1}", "E-DICT-BAD-KEY", /space after/i);
  });

  it("negative: Clojure #(+ % 1) triggers E-CLOJURE-ANON-FN-VECTOR in call head and HOF map (including '())", async () => {
    await expectDoor("(#(+ % 1) 5)", "E-CLOJURE-ANON-FN-VECTOR", /lambda|cut/i);
    await expectDoor("(map #(+ % 1) '(1 2))", "E-CLOJURE-ANON-FN-VECTOR", /lambda|cut/i);
    await expectDoor("(map #(+ % 1) '())", "E-CLOJURE-ANON-FN-VECTOR", /lambda|cut/i);
  });

  it("negative: Clojure/Racket/CL #-reader doors reject with exact educational E-* codes", async () => {
    await expectDoor("#{1 2}", "E-READER-SET-LITERAL", /delete-duplicates|member|dict/i);
    await expectDoor('#"abc"', "E-READER-REGEX-LITERAL", /string-contains|string-split/i);
    await expectDoor('#rx"a b"', "E-READER-REGEX-LITERAL", /string-contains|string-split/i);
    await expectDoor('#px"a"', "E-READER-REGEX-LITERAL", /string-contains|string-split/i);
    await expectDoor("^{:a 1} 42", "E-READER-METADATA-PREFIX", /provenance/i);
    await expectDoor("#hash((a . 1))", "E-READER-HASH-LITERAL", /dict|alist->dict/i);
    await expectDoor("#hasheq((a . 1))", "E-READER-HASH-LITERAL", /dict|alist->dict/i);
    await expectDoor("#lang racket", "E-READER-LANG-DIRECTIVE", /#lang/i);
    await expectDoor("#:", "E-READER-BARE-HASH-COLON", /:key|#:key/i);
    await expectDoor("(mapcar #'car '((1 2)))", "E-READER-SHARP-QUOTE", /Lisp-1/i);
    await expectDoor("#c(1 2)", /E-COMPLEX-UNSUPPORTED|ComplexNumberError/, /complex/i);
    await expectDoor('#p"a/b"', "E-READER-PATHNAME-LITERAL", /string/i);
    await expectDoor("#foo", "E-READER-UNKNOWN-SHARP", /#/);
  });

  it("negative: foreign comments, quotes, backticks, fences, numbers, operators, and idiom order doors", async () => {
    await expectDoor("// comment\n42", "E-COMMENT-STYLE-FOREIGN", /;/);
    await expectDoor("/* comment */ 42", "E-COMMENT-STYLE-FOREIGN", /;/);
    await expectDoor("# comment\n42", "E-COMMENT-STYLE-FOREIGN", /;/);

    await expectDoor("(list 'hello' 1)", "E-SINGLE-QUOTED-STRING", /double quotes|"/i);
    await expectDoor("`hello`", "E-BACKTICK-TEMPLATE-STRING", /quasiquote|str/i);
    await expectDoor("`a ${b}`", "E-BACKTICK-TEMPLATE-STRING", /quasiquote|str/i);
    await expectDoor("```scheme\n(+ 1 2)\n```", "E-MARKDOWN-CODE-FENCE", /Markdown|fence/i);

    await expectDoor("(+ 1 0x10)", "E-NUMERIC-FOREIGN-LITERAL", /#x10/);
    await expectDoor("(+ 1 0b10)", "E-NUMERIC-FOREIGN-LITERAL", /#b10/);
    await expectDoor("(+ 1 1_000)", "E-NUMERIC-FOREIGN-LITERAL", /1000/);

    await expectDoor("(fn [x] x)", "E-POLYGLOT-FN", /lambda/i);
    await expectDoor("(defn f [x] x)", "E-POLYGLOT-DEFN", /\(define\b/);
    try {
      await exec("(defn f [x] x)");
      throw new Error("expected throw");
    } catch (error) {
      expect((error as Error).message).not.toContain("did you mean 'defun'");
    }

    await expectDoor("@user", "E-UNBOUND-AT-DEREF", /\(@\s+user\s+:key\)/);
    await expectDoor("(cond (#f 1) (t 2))", "E-UNBOUND-CL-T", /else|#t/i);

    await expectDoor("(|| #f #t)", "E-UNBOUND-JS-OPERATOR", /\(or /);
    await expectDoor("(&& #t #f)", "E-UNBOUND-JS-OPERATOR", /\(and /);
    await expectDoor("(=== 1 1)", "E-UNBOUND-JS-OPERATOR", /equal\?/);
    // Rust implements `!=` natively rather than throwing E-UNBOUND-JS-OPERATOR.
    await expect(exec("(!= 1 2)")).resolves.toEqual([true]);
    await expectDoor("(! #f)", "E-UNBOUND-JS-OPERATOR", /\(not /);

    await expectDoor("(take 2 '(1 2 3))", "E-TAKE-ARG-ORDER", /\(take xs 2\)/i);
    await expectDoor("((dict :timeout 30) :timeout)", "E-DICT-AS-OPERATOR", /:key|@\s/i);
  });
});

describe("Stage A — Decision 5: Runtime == structural equality parity with Sugarcoat", () => {
  it("positive: (== 1 1) returns true for numeric operands", async () => {
    const [eqNum] = await exec("(== 1 1)");
    expect(eqNum).toBe(true);
  });

  it('negative: (== "open" "open") and (== "open" "closed") use structural equal?', async () => {
    const [same, diff] = await exec('(== "open" "open") (== "open" "closed")');
    expect(same).toBe(true);
    expect(diff).toBe(false);
  });
});
