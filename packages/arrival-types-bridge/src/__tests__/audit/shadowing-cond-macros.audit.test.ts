import { describe, expect, it } from "vitest";

import { desugar } from "../../front/desugar.js";
import { parseSexprs } from "../../front/index.js";
import { emitTypes } from "../../type-emit/emit.js";

describe("Wave 0 — arrival-types-bridge lexical shadowing, cond/case => & define-syntax", () => {
  it("positive: emitTypes translates ordinary (dict :a 1) and unshadowed cond", () => {
    const { ts } = emitTypes(`(dict :a 1)\n(cond (#t 1) (else 2))`);
    expect(ts).toContain("a: 1");
  });

  it("negative: emitTypes and desugar respect shadowed dict/cond, letrec bindings, cond => and define-syntax", () => {
    // 1. Locally shadowed `dict` must emit a call dict(42), NOT an empty object {}!
    const shadowedDict = emitTypes(`(let ((dict (lambda (x) x))) (dict 42))`);
    expect(shadowedDict.ts).toContain("dict(42)");

    // 2. Top-level `(define (cond x) (+ x 1))` must NOT be mangled by desugar into `undefined`!
    const topCondDesugared = JSON.stringify(desugar(parseSexprs(`(define (cond x) (+ x 1)) (cond 5)`)));
    expect(topCondDesugared).not.toContain('"atom":"undefined"');

    // 3. `letrec` / `letrec*` bindings must enter scope without unbound variable or drop!
    const letrecTs = emitTypes(
      `(letrec ((even? (lambda (n) (if (= n 0) #t (odd? (- n 1))))) (odd? (lambda (n) (if (= n 0) #f (even? (- n 1)))))) (even? 4))`,
    );
    expect(letrecTs.ts).not.toContain("even? is not defined");
    expect(letrecTs.ts).toContain("even$qmark$");

    // 4. `cond => :a`, `case => :a` and `define-syntax` must emit valid TS without treating `(dict :a 7)` or `(1)` as callable!
    const condArrowTs = emitTypes(`(cond ((dict :a 7) => :a) (else 0))`);
    expect(condArrowTs.ts).not.toContain("$equal$$gt$");

    const synTs = emitTypes(`(define-syntax m (syntax-rules () ((m x) (+ x 1))))`);
    expect(synTs.ts).not.toContain("define$dash$syntax(");
  });
});
