import { execState } from "@here.build/arrival";
import { BASE_ROSTER } from "@here.build/arrival/lsp-internals";
import { parseSexprs } from "@here.build/arrival-types-bridge/front";
import { describe, expect, it } from "vitest";

import { balancePrefix } from "../../balance.js";
import { assembleHostPrelude, isFunctionTailSignature } from "../../host-prelude.js";
import { createSchemeLanguageService } from "../../language-service.js";
import { narrowByType } from "../../typed-scanner.js";

describe("Audit 7: arrival-lsp drift, kwargs completions, mangling & signature heuristics", () => {
  it("positive: basic map over list and simple string? narrowing compile with 0 diagnostics", () => {
    const ls = createSchemeLanguageService();
    expect(ls.getSemanticDiagnostics(`(map (lambda (x) (+ x 1)) (list 1 2 3))`)).toEqual([]);
    const withUnion = createSchemeLanguageService({
      host: assembleHostPrelude([["mixed", "() => string | number"]]),
    });
    expect(withUnion.getSemanticDiagnostics(`(define v (mixed))\n(if (string? v) (string-length v) (+ v 1))`)).toEqual(
      [],
    );
  });

  it("negative: (sort (list 3 1 2) <) should produce 0 diagnostics (SRFI-95 boolean comparator)", () => {
    const ls = createSchemeLanguageService();
    expect(ls.getSemanticDiagnostics(`(sort (list 3 1 2) <)`)).toEqual([]);
  });

  it('negative: (@? (dict :name "Ada") :name) should produce 0 diagnostics', () => {
    const ls = createSchemeLanguageService();
    expect(ls.getSemanticDiagnostics(`(@? (dict :name "Ada") :name)`)).toEqual([]);
  });

  it("negative: runtime BASE_ROSTER builtins eqv? and cddr should resolve with 0 diagnostics", () => {
    const ls = createSchemeLanguageService();
    expect(ls.getSemanticDiagnostics(`(eqv? 1 1)\n(cddr (list 1 2 3))`)).toEqual([]);
  });

  it("negative: every builtin completion offered by LSP must actually be bound in runtime BASE_ROSTER", async () => {
    // Inspects TS-side runCtx.vocabulary directly.
    const prev = process.env.ARRIVAL_ENGINE;
    process.env.ARRIVAL_ENGINE = "ts";
    try {
      const ls = createSchemeLanguageService();
      const { runCtx } = await execState("(begin)", { capabilities: BASE_ROSTER });
      const bound = new Set(runCtx.vocabulary ? Array.from(runCtx.vocabulary.entries(), ([k]) => k) : undefined);
      const offered = ls
        .getCompletionsAtPosition("(", 1)
        .filter((e) => e.kind === "method")
        .map((e) => e.name);
      const phantoms = offered.filter((name) => !bound.has(name) && !/^c[ad]+r$/.test(name));
      expect(phantoms).toEqual([]);
    } finally {
      if (prev === undefined) delete process.env.ARRIVAL_ENGINE;
      else process.env.ARRIVAL_ENGINE = prev;
    }
  });

  it("negative: compound (not (string? v)) narrowing should narrow the else branch", () => {
    const ls = createSchemeLanguageService({
      host: assembleHostPrelude([["mixed", "() => string | number"]]),
    });
    const diags = ls.getSemanticDiagnostics(`(define v (mixed))\n(if (not (string? v)) (+ v 1) (string-length v))`);
    expect(diags).toEqual([]);
  });

  it("negative: kwargs value-slot completion (ask :model ) should preserve matching string candidates", () => {
    const ls = createSchemeLanguageService({
      host: assembleHostPrelude([["ask", '(opts: { model: "gpt-4" | "claude"; prompt?: string }) => string']], {
        kwargsMembers: ["ask"],
      }),
    });
    const prefix = `(ask :model `;
    const valid = ls.getTypeValidCandidates(prefix, prefix.length, ['"gpt-4"', '"claude"', "42"]);
    expect(valid).toEqual(['"gpt-4"', '"claude"']);
  });

  it("negative: local let binding with hyphen must not leak $dash$ mangling in completions", () => {
    const ls = createSchemeLanguageService();
    const src = `(let ((my-local 1)) my-l)`;
    const names = ls.getCompletionsAtPosition(src, src.length - 1).map((e) => e.name);
    expect(names).toContain("my-local");
    expect(names).not.toContain("my$dash$local");
  });

  it("negative: overloaded stdlib function 'list' should have callable: true in completions", () => {
    const ls = createSchemeLanguageService();
    const entry = ls.getCompletionContext("(li", 3).entries.find((e) => e.name === "list");
    expect(entry?.callable).toBe(true);
  });

  it("negative: isFunctionTailSignature should recognize higher-order return types", () => {
    expect(isFunctionTailSignature("(x: number): (y: number) => string")).toBe(true);
  });

  it("negative: balancePrefix closes unclosed {...}, trailing backslash string, and #| comment into parseable Scheme", () => {
    expect(() => parseSexprs(balancePrefix("{:a 1"))).not.toThrow();
    expect(() => parseSexprs(balancePrefix('"abc\\'))).not.toThrow();
    expect(() => parseSexprs(balancePrefix("(+ 1 #| open"))).not.toThrow();
  });

  it("negative: typed-scanner trailingAtom splits commas and backticks so slotPrefix stops at ',' and '`'", () => {
    const seenOffsets: number[] = [];
    const seenSchemes: string[] = [];
    const scanner = narrowByType(
      {
        analyze: () => ({
          midToken: true,
          position: "argument",
          formKind: "application",
          closeable: false,
          validSymbols: () => new Set(["foo"]),
        }),
        feasible: () => true,
      },
      {
        getTypeValidCandidates: (scheme, offset, cands) => {
          seenSchemes.push(scheme);
          seenOffsets.push(offset);
          return [...cands];
        },
        getSlotIsArray: () => false,
        getSlotAcceptsBareWord: () => false,
        getSlotElementType: () => ({ isStringy: false, enum: null }),
      },
    );
    scanner.analyze("[1,foo");
    scanner.analyze("`(foo");
    expect(seenSchemes[0]).not.toMatch(/,foo$/);
    expect(seenOffsets[0]).toBe("[1,".length);
    expect(seenOffsets[1]).toBe("`(".length);
  });
});
