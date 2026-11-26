import { CompletionContext } from "@codemirror/autocomplete";
import { HighlightStyle, ensureSyntaxTree, syntaxHighlighting } from "@codemirror/language";
import { EditorSelection, EditorState, type StateCommand, type Transaction } from "@codemirror/state";
import { highlightTree, tags } from "@lezer/highlight";
import { describe, expect, it } from "vitest";

import { schemeCompletionSource, type SchemeIdeBackend } from "../../ide.js";
import { schemeSugarcoat } from "../../scheme-sugarcoat.js";
import { barfForward, schemeIndentAt, schemeStructural } from "../../structural.js";

function stateOf(marked: string): EditorState {
  const cursor = marked.indexOf("|");
  const doc = marked.slice(0, cursor) + marked.slice(cursor + 1);
  return EditorState.create({
    doc,
    selection: EditorSelection.cursor(cursor),
    extensions: [schemeStructural()],
  });
}

function run(state: EditorState, cmd: StateCommand): EditorState | null {
  let next: EditorState | null = null;
  const ok = cmd({ state, dispatch: (tr: Transaction) => (next = tr.state) });
  return ok ? next : null;
}

const emptyBackend: SchemeIdeBackend = {
  getSemanticDiagnostics: () => [],
  getQuickInfoAtPosition: () => null,
  getCompletionsAtPosition: () => [],
  getDefinitionAtPosition: () => [],
  getSemanticClassifications: () => [],
};

describe("Audit 9: arrival-codemirror structural & completion defects", () => {
  it("positive: barfForward works on (a b c) and completions include define", async () => {
    const next = run(stateOf("(a| b c)"), barfForward);
    expect(next?.doc.toString()).toBe("(a b) c");

    const state = EditorState.create({ doc: "def" });
    const res = await schemeCompletionSource(emptyBackend)(new CompletionContext(state, 3, true));
    const labels = new Set(res?.options.map((o) => o.label));
    expect(labels.has("define")).toBe(true);
  });

  it(
    String.raw`negative: structural commands should keep working when document contains a char literal like #\a`,
    () => {
      const next = run(stateOf(`${String.raw`(define ch #\a)`}\n(a| b c)`), barfForward);
      expect(next?.doc.toString()).toBe(`${String.raw`(define ch #\a)`}\n(a b) c`);
    },
  );

  it("negative: barfForward should support single-element {...} dict delimiters too", () => {
    const next = run(stateOf("{:a|}"), barfForward);
    expect(next?.doc.toString()).toBe("{}:a");
    expect(run(stateOf("{:a| 1}"), barfForward)?.doc.toString()).toBe("{:a} 1");
  });

  it("negative: autocomplete FORM_COMPLETIONS must not suggest banned/doored forms call/cc or set!", async () => {
    const state = EditorState.create({ doc: "ca" });
    const res = await schemeCompletionSource(emptyBackend)(new CompletionContext(state, 2, true));
    const labels = new Set(res?.options.map((o) => o.label));
    expect(labels.has("call/cc")).toBe(false);
    expect(labels.has("set!")).toBe(false);
  });

  it(
    String.raw`negative: schemeSugarcoat does not bleed string highlighting past #\", supports nested #|...|#, and indents inside {:a 1`,
    () => {
      const style = HighlightStyle.define([
        { tag: tags.string, class: "tok-str" },
        { tag: tags.comment, class: "tok-cmt" },
        { tag: tags.definitionKeyword, class: "tok-def" },
      ]);
      const charDoc = String.raw`(list #\" (define x 1))`;
      const s1 = EditorState.create({ doc: charDoc, extensions: [schemeSugarcoat(), syntaxHighlighting(style)] });
      const t1 = ensureSyntaxTree(s1, charDoc.length, 500)!;
      const classesAtDefine: string[] = [];
      highlightTree(t1, style, (from, to, cls) => {
        const defIdx = charDoc.indexOf("define");
        if (from <= defIdx && defIdx < to) classesAtDefine.push(cls);
      });
      expect(classesAtDefine).not.toContain("tok-str");

      const blockDoc = "#| outer #| inner |# still comment |# x";
      const s2 = EditorState.create({ doc: blockDoc, extensions: [schemeSugarcoat(), syntaxHighlighting(style)] });
      const t2 = ensureSyntaxTree(s2, blockDoc.length, 500)!;
      const classesAtStill: string[] = [];
      highlightTree(t2, style, (from, to, cls) => {
        const idx = blockDoc.indexOf("still");
        if (from <= idx && idx < to) classesAtStill.push(cls);
      });
      expect(classesAtStill).toContain("tok-cmt");

      expect(schemeIndentAt("{:a 1\n")).toBe(2);
    },
  );
});
