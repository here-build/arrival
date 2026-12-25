import { describe, expect, it } from "vitest";

import { emitTypes, encodeSchemeIdent, schemeifyTsText } from "../index.js";

describe("arrival-types-bridge", () => {
  it("encodes and schemeifies identifiers losslessly", () => {
    expect(encodeSchemeIdent("string-append")).toBe("string$dash$append");
    expect(schemeifyTsText("string$dash$append")).toBe("string-append");
  });

  it("emitTypes produces mapped virtual TS", () => {
    const { ts, mappings } = emitTypes(`(define (f x) x)`);
    expect(ts).toMatch(/const f = \(x\) => x/);
    expect(mappings.length).toBeGreaterThan(0);
  });

  it("emits TDZ-safe parallel let when binding shadows an outer ref", () => {
    const { ts } = emitTypes(`(define x 1)\n(let ((x (+ x 1))) x)`);
    expect(ts).toMatch(/const __let_\d+ = \$plus\$\(x, 1\); \{ const x = __let_\d+;/);
  });

  it("emits special forms guard, try, do, and while", () => {
    expect(emitTypes(`(guard (e (#t 0)) (+ 1 2))`).ts).toMatch(/try \{.*\} catch \(e: unknown\)/);
    expect(emitTypes(`(try (+ 1 2) (catch (e) e))`).ts).toMatch(/try \{.*\} catch \(e: unknown\)/);
    expect(emitTypes(`(do ((i 0 (+ i 1))) ((= i 5) i))`).ts).toMatch(/while \(!\(/);
    expect(emitTypes(`(while (< i 5) (+ i 1))`).ts).toMatch(/while \(/);
  });

  it("emits dotted pairs and unquote-splicing", () => {
    expect(emitTypes(`'(a . b)`).ts).toContain(`["a", "b"]`);
    expect(emitTypes("`(1 ,@(list 2 3))").ts).toContain(`list(1, ...(list(2, 3)))`);
  });

  it("records tight spans on builtin heads and binders", () => {
    const src = `(define (foo bar) (   car bar))`;
    const { mappings } = emitTypes(src);
    const carIdx = src.indexOf("car");
    const fooIdx = src.indexOf("foo");
    const barIdx = src.indexOf("bar");
    expect(mappings.some((m) => m.schemeStart === carIdx && m.schemeLength === 3)).toBe(true);
    expect(mappings.some((m) => m.schemeStart === fooIdx && m.schemeLength === 3)).toBe(true);
    expect(mappings.some((m) => m.schemeStart === barIdx && m.schemeLength === 3)).toBe(true);
  });
});
