import { describe, expect, it } from "vitest";

import { emitTypes } from "../../type-emit/emit.js";

describe("Audit 5: arrival-types-bridge drift from arrival runtime grammar & stdlib", () => {
  it("positive: canonical list, dict, let, and @ accessor emit valid TypeScript", () => {
    const { ts, droppedForms } = emitTypes(
      `(list 1 2 3)\n(dict :a 1 :b 2)\n(let ((a 1) (b 2)) (+ a b))\n(@ user :name)`,
    );
    expect(droppedForms).toEqual([]);
    expect(ts).toContain("list(1, 2, 3)");
    expect(ts).toContain("const a = 1");
    expect(ts).toContain('["name"]');
  });

  it("negative: [...] vector literal [1 2 3] must NOT lower as numeric call 1(2, 3)", () => {
    const { ts } = emitTypes(`[1 2 3]`);
    expect(ts).not.toMatch(/\b1\(2,\s*3\)/);
  });

  it("negative: {...} dict literal {:a 1 :b 2} must preserve both keys instead of lowering to (1)['a']", () => {
    const { ts } = emitTypes(`{:a 1 :b 2}`);
    expect(ts).toContain("b");
    expect(ts).not.toContain('(1)["a"]');
  });

  it("negative: Clojure-style (let [a 1 b 2] (+ a b)) must emit bindings for a and b", () => {
    const { ts } = emitTypes(`(let [a 1 b 2] (+ a b))`);
    expect(ts).toContain("const a = 1");
    expect(ts).toContain("const b = 2");
  });

  it("negative: (get-in user '(:a :b)) uses runtime object-first order, not keys-first", () => {
    const { ts } = emitTypes(`(define user (dict :a (dict :b 1)))\n(get-in user '(:a :b))`);
    expect(ts).toContain('(user)["a"]["b"]');
  });

  it("negative: quasiquote `(1 ,(+ 1 2)) should lower without emitting unbound quasiquote(...)", () => {
    const { ts } = emitTypes("`(1 ,(+ 1 2))");
    expect(ts).not.toContain("quasiquote(");
  });

  it("negative: emits #(1 2 3) without splitting '#', preserves #true/#false/#null/#void, {name: 'Ada'}, :else, and R7RS string escapes", () => {
    const vecTs = emitTypes("#(1 2 3)").ts;
    expect(vecTs).not.toContain("$hash$");

    const litTs = emitTypes("(list #true #false #null #void)").ts;
    expect(litTs).not.toContain("$hash$");

    const dictTs = emitTypes('{name: "Ada"}').ts;
    expect(dictTs).not.toContain("name$colon$");

    const condTs = emitTypes("(cond (#f 1) (:else 2))").ts;
    expect(condTs).not.toContain('":else"');

    const strTs = emitTypes(String.raw`"\x03BB;" "\a"`).ts;
    expect(strTs).toContain("λ");
    expect(strTs).toContain(String.raw`\u0007`);
  });
});
