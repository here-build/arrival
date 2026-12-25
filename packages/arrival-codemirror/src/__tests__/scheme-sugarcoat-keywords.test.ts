// DEFINITION_KEYWORDS — the set the sugarcoat StreamLanguage tags t.definitionKeyword (syntax
// highlighting). define/overridable is a define-shaped binding form (bindingsAt in
// arrival-lsp's scheme-service.ts already treats it exactly like `define` for scope
// analysis), so it should highlight the same way, not read as a plain variableName call.
import { describe, expect, it } from "vitest";
import { CONTROL_KEYWORDS, DEFINITION_KEYWORDS, schemeSugarcoat } from "../scheme-sugarcoat.js";

describe("DEFINITION_KEYWORDS", () => {
  it("includes define/overridable and letrec* alongside the other define-family forms", () => {
    expect(DEFINITION_KEYWORDS.has("define/overridable")).toBe(true);
    expect(DEFINITION_KEYWORDS.has("letrec*")).toBe(true);
    expect(CONTROL_KEYWORDS.has("guard")).toBe(true);
    expect(CONTROL_KEYWORDS.has("try")).toBe(true);
    expect(CONTROL_KEYWORDS.has("while")).toBe(true);
  });

  it("still includes the existing define-family forms (no regression)", () => {
    for (const kw of [
      "define",
      "define-values",
      "define-syntax",
      "define-macro",
      "defmacro",
      "define-class",
      "define-record-type",
    ]) {
      expect(DEFINITION_KEYWORDS.has(kw)).toBe(true);
    }
  });

  it("highlights bound names in (define foo 1) and (define (bar x) x) as sugarcoatDefName", () => {
    const tokensOf = (src: string): Array<{ text: string; name: string }> => {
      const tree = schemeSugarcoat().language.parser.parse(src);
      const out: Array<{ text: string; name: string }> = [];
      tree.iterate({
        enter(node) {
          if (node.name !== "Document") {
            out.push({ text: src.slice(node.from, node.to), name: node.name });
          }
        },
      });
      return out;
    };
    const valTokens = tokensOf("(define foo 1)");
    expect(valTokens.some((t) => t.text === "foo" && t.name === "sugarcoatDefName")).toBe(true);
    const fnTokens = tokensOf("(define (bar x) (+ x 1))");
    expect(fnTokens.some((t) => t.text === "bar" && t.name === "sugarcoatDefName")).toBe(true);
    expect(fnTokens.some((t) => t.text === "x" && t.name === "sugarcoatDefName")).toBe(false);
  });
});
