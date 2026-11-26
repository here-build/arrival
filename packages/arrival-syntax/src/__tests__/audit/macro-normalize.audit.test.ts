import { describe, expect, it } from "vitest";

import { normalizePolyglotScheme } from "../../normalize.js";
import { parseSexprs } from "../../parse.js";

describe("Wave 0 — arrival-syntax normalizePolyglotScheme macro preservation", () => {
  it("positive: lowers [1 2] and {:a 1} in ordinary expression position", () => {
    const lowered = normalizePolyglotScheme(parseSexprs(`[1 {:a 2}]`));
    expect(lowered).toHaveLength(1);
    const root = lowered[0] as { list: Array<{ atom?: string; list?: unknown[] }> };
    expect(root.list[0]?.atom).toBe("vector");
    expect(root.list[2]?.list?.[0]).toEqual({ atom: "dict" });
  });

  it("negative: preserves [...] and {...} verbatim inside define-syntax / syntax-rules / define-syntax-rule", () => {
    const lowered = normalizePolyglotScheme(
      parseSexprs(`
        (define-syntax mk
          (syntax-rules [=>]
            [(mk [a b] {:v x}) {:pair [b a] :val x}]
            [(mk x => f) (f [x])]))
        (define-syntax-rule (pair-up [a b]) {:first a :second b})
      `),
    );
    const serialized = JSON.stringify(lowered);
    expect(serialized).not.toContain('"atom":"vector"');
    expect(serialized).not.toContain('"atom":"dict"');
  });
});
