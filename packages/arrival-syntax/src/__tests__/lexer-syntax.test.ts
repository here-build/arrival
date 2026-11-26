import { describe, expect, it } from "vitest";

import {
  ArrivalSyntaxError,
  balanceSchemePrefix,
  decodeBarSymbol,
  decodeComposedSymbol,
  decodeSchemeString,
  formatBarSymbol,
  lexScheme,
  LineIndex,
  normalizePolyglotScheme,
  parseSexprs,
  parseSyntax,
  TokenKind,
  trailingAtomRange,
} from "../index.js";

describe("arrival-syntax LineIndex & lossless partition", () => {
  it(String.raw`tracks LF, CRLF, and standalone CR line coordinates without stripping \r`, () => {
    const crlf = "(+ 1 2)\r\n(+ 3 4)";
    const li = new LineIndex(crlf);
    const secondOffset = crlf.indexOf("(+ 3 4)");
    expect(li.offsetToLineCol(secondOffset)).toEqual({ line: 1, col: 0 });
    expect(li.offsetToLine1Col0(secondOffset)).toEqual({ line: 2, col: 0 });

    const standaloneCr = "(+ 1)\r(+ 2)";
    const crIndex = new LineIndex(standaloneCr);
    expect(crIndex.offsetToLineCol(standaloneCr.indexOf("(+ 2)"))).toEqual({ line: 1, col: 0 });
  });

  it("partitions every input byte-for-byte with attachTrivia and tolerant: true", () => {
    const corpus = [
      "",
      "1 ;eof",
      "(+ 1 2)\r\n#| outer #| inner |# end |# 'x `y ,@zs",
      '{"a":1,"b":false,"c":"hi","d":null}',
      String.raw`|with\| bar| a|b c|d :|24| |a\\|`,
      String.raw`#\😀 #\" #\; #\( #\space #\x41`,
      "#nullable #void? #!fold-case-foo (#table blue) #123 foo #::bar",
      "#| unclosed #| nested",
      '"unclosed string \\',
      "|unclosed bar",
      "#\\",
      "```scheme\n(+ 1 2)",
    ];
    for (const src of corpus) {
      const res = lexScheme(src, { attachTrivia: true, tolerant: true });
      const rebuilt = res.tokens.map((t) => t.raw).join("");
      expect(rebuilt).toBe(src);
      let cursor = 0;
      for (const tok of res.tokens) {
        expect(tok.span[0]).toBe(cursor);
        cursor = tok.span[1];
      }
      expect(cursor).toBe(src.length);
    }
  });
});

describe("arrival-syntax R7RS decoders", () => {
  it(String.raw`decodes R7RS strings, line continuations, tabs, \a, \|, and hex scalars`, () => {
    expect(decodeSchemeString(String.raw`\a\b\t\n\r\"\\\|`)).toEqual({
      ok: true,
      value: '\u0007\b\t\n\r"\\|',
    });
    expect(decodeSchemeString("a\\\n  b")).toEqual({ ok: true, value: "ab" });
    expect(decodeSchemeString("a\tb")).toEqual({ ok: true, value: "a\tb" });
    expect(decodeSchemeString(String.raw`\x03BB;`)).toEqual({ ok: true, value: "λ" });
    expect(decodeSchemeString("a\r\nb")).toEqual({ ok: true, value: "a\nb" });

    expect(decodeSchemeString(String.raw`\x110000;`).ok).toBe(false);
    expect(decodeSchemeString(String.raw`\xd800;`).ok).toBe(false);
    expect(decodeSchemeString(String.raw`\u0041`).ok).toBe(false);
  });

  it("decodes composed bar symbols and preserves escaped slashes", () => {
    expect(decodeBarSymbol(String.raw`a\\`)).toEqual({ ok: true, value: "a\\" });
    expect(decodeBarSymbol(String.raw`a\\q`)).toEqual({ ok: true, value: String.raw`a\q` });
    expect(decodeComposedSymbol(String.raw`with\|bar`).ok).toBe(false);
    expect(decodeComposedSymbol(String.raw`|with\|bar|`)).toEqual({ ok: true, value: "with|bar" });
    expect(decodeComposedSymbol(String.raw`|with\| bar|`)).toEqual({ ok: true, value: "with| bar" });
    expect(decodeComposedSymbol("a|b c|d")).toEqual({ ok: true, value: "ab cd" });
    expect(decodeComposedSymbol(":|24|")).toEqual({ ok: true, value: ":24" });
    expect(decodeComposedSymbol("||")).toEqual({ ok: true, value: "" });
    expect(decodeComposedSymbol(String.raw`|\x110000;|`).ok).toBe(false);

    for (const sym of ["a{b", "a}b", "a,b", 'a"b', "a#b", ""]) {
      const printed = formatBarSymbol(sym);
      const parsed = parseSexprs(printed);
      expect(parsed).toHaveLength(1);
      const atom = (parsed[0] as { atom: string }).atom;
      expect(decodeComposedSymbol(atom)).toEqual({ ok: true, value: sym });
    }
  });
});

describe("arrival-syntax lexer boundaries, JSON colons & parseSyntax", () => {
  it("prevents # state-hijack and preserves unknown # tokens without mid-ident split", () => {
    const nullable = lexScheme("#nullable", { attachTrivia: true }).tokens;
    expect(nullable.map((t) => t.raw)).toEqual(["#nullable"]);
    expect(nullable[0]?.kind).toBe(TokenKind.Invalid);
    expect(nullable[0]?.errorCode).toBe("E-READER-UNKNOWN-SHARP");

    const foldBad = lexScheme("#!fold-case-foo", { attachTrivia: true }).tokens;
    expect(foldBad.map((t) => t.raw)).toEqual(["#!fold-case-foo"]);

    const table = lexScheme("(#table blue)", { attachTrivia: true }).tokens;
    expect(table.map((t) => t.raw)).toEqual(["(", "#table", " ", "blue", ")"]);

    const badLabel = lexScheme("#123 foo", { attachTrivia: true }).tokens;
    expect(badLabel.map((t) => t.raw)).toEqual(["#123", " ", "foo"]);
  });

  it("splits glued JSON colon after string inside {...} while leaving {a:1} intact", () => {
    const jsonForms = parseSexprs('{"a":1,"b":false,"c":"hi","d":null}');
    expect(jsonForms).toHaveLength(1);
    const list = (jsonForms[0] as { open?: string; list: Array<{ atom?: string; str?: boolean }> }).list;
    expect(list.map((n) => (n.str ? `"${n.atom}"` : n.atom))).toEqual([
      '"a"',
      "1",
      '"b"',
      "false",
      '"c"',
      '"hi"',
      '"d"',
      "null",
    ]);

    const badDict = lexScheme("{a:1}").tokens;
    expect(badDict.map((t) => t.raw)).toEqual(["{", "a:1", "}"]);
  });

  it("handles strict #_ discard diagnostic, balanced prefixes, and trailingAtomRange", () => {
    const strictRes = parseSyntax("#_ 1 2", { strict: true });
    expect(strictRes.forms).toHaveLength(1);
    expect(strictRes.diagnostics.some((d) => d.code === "E-STRICT-CLOJURE-DISCARD")).toBe(true);

    expect(() => parseSexprs(balanceSchemePrefix("{:a 1"))).not.toThrow();
    expect(() => parseSexprs(balanceSchemePrefix('"abc\\'))).not.toThrow();
    expect(() => parseSexprs(balanceSchemePrefix("(+ 1 #| open"))).not.toThrow();

    expect(trailingAtomRange("[1,foo")).toEqual([3, 6]);
    expect(trailingAtomRange("`(foo")).toEqual([2, 5]);
    expect(() => parseSexprs("(+ 1 2]")).toThrow(ArrivalSyntaxError);
  });

  it("normalizes polyglot forms while preserving case datum lists and vector #(...)", () => {
    const lowered = normalizePolyglotScheme(
      parseSexprs('(let [a 1 b 2] (+ a b)) (cond [(> x 0) 1] [else 2]) (case x [(let a) "hit"]) #(1 2)'),
    );
    expect((lowered[0] as { list: Array<{ list?: unknown[] }> }).list[1]?.list).toHaveLength(2);
    const caseForm = lowered[2] as { list: Array<{ list?: Array<{ list?: Array<{ atom?: string }> }> }> };
    // First element of case clause (`(let a)`) stays intact as `(let a)`.
    const clause = caseForm.list[2]!;
    expect(clause.list?.[0]?.list?.map((n) => n.atom)).toEqual(["let", "a"]);
    // Constant vector preserves `open: "#("`.
    expect((lowered[3] as { open?: string }).open).toBe("#(");
  });
});
