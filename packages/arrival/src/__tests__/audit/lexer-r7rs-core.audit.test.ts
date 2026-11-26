import { describe, expect, it } from "vitest";

import { ParseError, Unterminated } from "../../errors.js";
import { exec, parse } from "../../index.js";
import { scan } from "../../oracle/scanner.js";
import { computeValidSymbols, type OracleEnvΣ } from "../../oracle/sigma.js";
import { Parser } from "../../reader/Parser.js";
import { tokenize } from "../../reader/tokenize.js";
import { ABytevector } from "../../values/primitives/ABytevector.js";
import { ACharacter } from "../../values/primitives/ACharacter.js";
import { AExact } from "../../values/primitives/AExact.js";
import { AInexact } from "../../values/primitives/AInexact.js";
import { APair } from "../../values/primitives/APair.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { EOF } from "../../values/primitives/EOF.js";
import type { SchemeValue } from "../../values/types.js";

function errorCodes(err: unknown): string[] {
  const codes: string[] = [];
  for (let cur = err; cur instanceof Error; cur = cur.cause as Error | undefined) {
    const code = (cur as { code?: unknown }).code;
    if (typeof code === "string") codes.push(code);
  }
  return codes;
}

const mockSigmaEnv: OracleEnvΣ = {
  boundSymbols: () => new Set(["+", "list"]),
  isCallable: () => true,
  signatureOf: () => null,
};

describe("Stage A — Core Lexer: CRLF, CR & multiline coordinates", () => {
  it("positive: LF-delimited tokens report accurate offsets and columns", async () => {
    const src = "(+ 1 2)\n(+ 3 4)";
    const forms = await parse(src);
    const second = forms[1] as APair<SchemeValue, SchemeValue>;
    expect(second.getLocation()?.offset).toBe(src.indexOf("(+ 3 4)"));
    expect(second.getLocation()?.line).toBe(2);
    expect(second.getLocation()?.col).toBe(0);
  });

  it(String.raw`negative: CRLF source offsets must match exact UTF-16 byte offsets without stripping \r`, async () => {
    const src = "(+ 1 2)\r\n(+ 3 4)";
    const forms = await parse(src);
    const second = forms[1] as APair<SchemeValue, SchemeValue>;
    expect(second.getLocation()?.offset).toBe(src.indexOf("(+ 3 4)"));
    expect(second.getLocation()?.line).toBe(2);
    expect(second.getLocation()?.col).toBe(0);
  });

  it("negative: standalone CR acts as R7RS line ending between symbols and comments", async () => {
    const syms = await parse("a\rb");
    expect(syms).toHaveLength(2);
    expect(syms.map(String)).toEqual(["a", "b"]);

    const afterComment = await parse(";comment\rfoo");
    expect(afterComment).toHaveLength(1);
    expect(String(afterComment[0])).toBe("foo");
  });

  it("negative: multiline #|...|# and strings must report start line and reset column on newline", () => {
    const blockToks = tokenize("#| a\nb |# foo", true);
    const fooAfterBlock = blockToks.find((t) => t.token === "foo");
    expect(fooAfterBlock?.line).toBe(1);
    expect(fooAfterBlock?.col).toBe(5);

    const strToks = tokenize('"a\nb" foo', true);
    const strTok = strToks.find((t) => t.token.startsWith('"'));
    const fooAfterStr = strToks.find((t) => t.token === "foo");
    expect(strTok?.line).toBe(0);
    expect(fooAfterStr?.line).toBe(1);
    expect(fooAfterStr?.col).toBe(3);
  });

  it("negative: tokenize retains trailing ; comment at EOF", () => {
    const toks = tokenize("1 ;eof", true).map((t) => t.token);
    expect(toks).toEqual(["1", " ", ";eof"]);
  });
});

describe("Stage A — Core Lexer: #-dispatch state hijack & boundary guards", () => {
  it("positive: exact #true, #false, #null, #void tokenize cleanly when delimited", async () => {
    const vals = await exec("(list #true #false #null #void)");
    expect(vals[0]).toEqual([true, false, [], undefined]);
  });

  it("negative: #nullable, #void?, and #!fold-case-foo must not split mid-identifier and must reject as unknown # forms", async () => {
    expect(tokenize("#nullable", true).map((t) => t.token)).toEqual(["#nullable"]);
    expect(tokenize("#void?", true).map((t) => t.token)).toEqual(["#void?"]);
    expect(tokenize("#!fold-case-foo", true).map((t) => t.token)).toEqual(["#!fold-case-foo"]);

    await expect(parse("#nullable")).rejects.toThrow(ParseError);
    await expect(parse("#void?")).rejects.toThrow(ParseError);
    await expect(parse("#!fold-case-foo")).rejects.toThrow(ParseError);
  });

  it("negative: unknown #-prefixed forms must never state-hijack across whitespace or parens", () => {
    const toks = tokenize("(#table blue)", true).map((t) => t.token);
    expect(toks).not.toContain("#table blue");
    expect(toks).toEqual(["(", "#table", " ", "blue", ")"]);
  });

  it("negative: malformed datum-label prefix #123 followed by space must not swallow across whitespace", () => {
    const toks = tokenize("#123 foo", true).map((t) => t.token);
    expect(toks).toEqual(["#123", " ", "foo"]);
  });
});

describe("Stage A — Core Lexer: R7RS delimiters, pipe symbols & ASymbol escaping", () => {
  it("positive: bar-quoted delimiter preservation |a;b| and polyglot keyword composition :|24|", async () => {
    const forms = await parse("|a;b| :|24|");
    expect(String(forms[0])).toBe("a;b");
    expect(String(forms[1])).toBe(":24");
  });

  it(
    String.raw`negative: quotes and semicolons act as R7RS delimiters in 1;comment, #\a;comment, and (1"x")`,
    async () => {
      const [num] = await parse("1;comment");
      expect(num).toBeInstanceOf(AExact);
      expect((num as AExact).valueOf()).toBe(1);

      const [ch] = await parse(String.raw`#\a;comment`);
      expect(ch).toBeInstanceOf(ACharacter);
      expect(String(ch)).toBe(String.raw`#\a`);

      const [pair] = await parse('(1"x")');
      expect(pair).toBeInstanceOf(APair);
      const listItems = await exec('(quote (1"x"))');
      expect(listItems[0]).toEqual([1, "x"]);
    },
  );

  it(String.raw`negative: pipe symbols handle spaces after escaped \|, mid-token bars, and \\ escapes`, async () => {
    const cases: Array<[string, string]> = [
      [String.raw`|with\| bar|`, "with| bar"],
      ["a|b c|d", "ab cd"],
      [":|foo bar|", ":foo bar"],
      [String.raw`|a\\|`, "a\\"],
      [String.raw`|a\\q|`, String.raw`a\q`],
    ];
    for (const [src, expected] of cases) {
      const forms = await parse(src);
      expect(forms).toHaveLength(1);
      expect(forms[0]).toBeInstanceOf(ASymbol);
      expect(String(forms[0])).toBe(expected);
    }
  });

  it("negative: out-of-range or surrogate hex scalar in pipe symbol throws ParseError cleanly", async () => {
    await expect(parse(String.raw`|\x110000;|`)).rejects.toThrow(ParseError);
    await expect(parse(String.raw`|\xd800;|`)).rejects.toThrow(ParseError);
  });

  it("negative: ASymbol.toString(true) round-trips braces, commas, and double-quotes", async () => {
    for (const raw of ["a{b", "a}b", "a,b", 'a"b', "a#b"]) {
      const sym = new ASymbol(raw);
      const printed = sym.toString(true);
      const parsed = await parse(printed);
      expect(parsed).toHaveLength(1);
      expect(parsed[0]).toBeInstanceOf(ASymbol);
      expect(String(parsed[0])).toBe(raw);
    }
  });
});

describe("Stage A — Core Reader: Strings, Characters, Block/Datum Comments & Fold-Case", () => {
  it(String.raw`positive: #\Newline case-folds character names cleanly`, async () => {
    const [nl] = await exec(String.raw`#\Newline`);
    expect(nl).toBe("\n");
  });

  it(String.raw`negative: R7RS string decoding fixes line continuation, escaped \\x41;, raw TAB, and \|`, async () => {
    const [joined] = await exec('"a\\\nb"');
    expect(joined).toBe("ab");

    const [litHex] = await exec(String.raw`"\\x41;"`);
    expect(litHex).toBe(String.raw`\x41;`);

    const [rawTab] = await exec('"a\tb"');
    expect(rawTab).toBe("a\tb");

    const [escapedBar] = await exec(String.raw`"a\|b"`);
    expect(escapedBar).toBe("a|b");

    await expect(parse(String.raw`"\x110000;"`)).rejects.toThrow(ParseError);
    await expect(parse(String.raw`"\xd800;"`)).rejects.toThrow(ParseError);
  });

  it(
    String.raw`negative: CL/Racket char aliases work and invalid #\... rejects with ParseError instead of ASymbol`,
    async () => {
      const [lf, pg, rb, vt] = await exec(String.raw`#\Linefeed #\Page #\Rubout #\Vtab`);
      expect([lf, pg, rb, vt]).toEqual(["\n", "\f", "\u007F", "\u000B"]);

      for (const bad of [String.raw`#\foo`, String.raw`#\u0041`, String.raw`#\x110000`, String.raw`#\xd800`, "#\\"]) {
        await expect(parse(bad)).rejects.toThrow(ParseError);
      }
    },
  );

  it("negative: unterminated #|...|# throws Unterminated (E-UNTERMINATED) and (1 #;) throws E-EXPECTING-DATUM", async () => {
    try {
      await parse("#| unclosed block comment");
      throw new Error("expected throw");
    } catch (error) {
      expect(error).toBeInstanceOf(Unterminated);
      expect(errorCodes(error)).toContain("E-UNTERMINATED");
    }

    for (const bad of ["(1 #;)", "[1 #;]", "(a .)"]) {
      try {
        await parse(bad);
        throw new Error(`expected throw for ${bad}`);
      } catch (error) {
        expect(error).toBeInstanceOf(ParseError);
        expect(errorCodes(error)).toContain("E-EXPECTING-DATUM");
      }
    }
  });

  it("negative: discarded #; datum does not leak #0= labels or fire container doors", async () => {
    await expect(parse("#; #0=(1 2) #0#")).rejects.toThrow(ParseError);
    await expect(parse("#; {a * b} 42")).resolves.toHaveLength(1);
  });

  it("negative: #!fold-case handles #!NO-FOLD-CASE, #tRue, #U8(1 2), full Unicode ß->ss, and Parser reset", async () => {
    const [eqSharpS] = await exec("#!fold-case (eq? 'Straße 'strasse)");
    expect(eqSharpS).toBe(true);

    const mixed = await parse("#!fold-case #tRue #U8(1 2) #!NO-FOLD-CASE Foo");
    expect(mixed[0]).not.toBeInstanceOf(ASymbol);
    expect(mixed[1]).toBeInstanceOf(ABytevector);
    expect(String(mixed[2])).toBe("Foo");

    const reusable = new Parser();
    reusable.parse("#!fold-case a");
    await reusable.read_object();
    reusable.parse("Foo");
    const next = await reusable.read_object();
    expect(await reusable.read_object()).toBeInstanceOf(EOF);
    expect(String(next)).toBe("Foo");
  });
});

describe("Stage A — Core Reader: Datum Labels (#n=/#n#) & Numeric Tower", () => {
  it("positive: valid cyclic datum label #0=(1 . #0#) constructs cyclic pair", async () => {
    const [pair] = await parse("#0=(1 . #0#)");
    expect(pair).toBeInstanceOf(APair);
    expect((pair as APair<SchemeValue, SchemeValue>).cdr).toBe(pair);
  });

  it("negative: invalid/abusive datum labels reject cleanly and settle inside bytevectors", async () => {
    await expect(parse("#0=#0#")).rejects.toThrow(ParseError);
    await expect(parse("#0=")).rejects.toThrow(ParseError);
    try {
      await parse("#9#");
      throw new Error("expected throw");
    } catch (error) {
      expect(error).toBeInstanceOf(ParseError);
      expect(errorCodes(error).length).toBeGreaterThan(0);
    }
    await expect(parse("(#0=(1) #0=(2) #0#)")).rejects.toThrow(ParseError);
    const [bv] = await parse("#u8(#0=1 #0#)");
    expect(bv).toBeInstanceOf(ABytevector);
    expect([...(bv as ABytevector).valueOf()]).toEqual([1, 1]);
  });

  it("negative: scientific #e1.5e-7, +1., #d3.14, +INF.0, #XZZZ, 1+nana0i, 1/0, and string->number radix", async () => {
    const [tinyExact] = await exec("#e1.5e-7");
    expect(tinyExact).toBeCloseTo(1.5e-7, 14);

    for (const numSrc of ["+1.", "-1.", "1.e5", "#d3.14", "+INF.0", "#i+inf.0"]) {
      const [v] = await parse(numSrc);
      expect(v instanceof AExact || v instanceof AInexact).toBe(true);
    }

    try {
      await parse("#XZZZ");
      throw new Error("expected throw");
    } catch (error) {
      expect(errorCodes(error)).toContain("E-NUMERIC-CONSTANT");
    }

    const [sym] = await parse("1+nana0i");
    expect(sym).toBeInstanceOf(ASymbol);

    await expect(parse("1/0")).rejects.toThrow(ParseError);
    const [badRadix] = await exec('(string->number "1.5" 16)');
    expect(badRadix).toBe(false);
  });
});

describe("Stage A — Oracle Layer S & Sigma Lexer Parity", () => {
  it("positive: oracle scan recognizes complete balanced list", () => {
    const res = scan("(a b)");
    expect(res.depth).toBe(0);
    expect(res.closeable).toBe(true);
  });

  it("negative: oracle scanner/sigma respect |...|, closing delimiter stack, dangling ', BG2a, and named-let", () => {
    expect(scan("(|a ( b|)").depth).toBe(0);
    expect(scan("[1 2").closeSuffix).toBe("]");
    expect(scan("'").closeable).toBe(false);

    const symsBg2 = computeValidSymbols("(let [alpha 1 beta 2] ", "argument", "application", mockSigmaEnv);
    expect(symsBg2?.has("alpha")).toBe(true);
    expect(symsBg2?.has("beta")).toBe(true);

    const symsNamedLet = computeValidSymbols("(let loop ((x 1)) ", "argument", "application", mockSigmaEnv);
    expect(symsNamedLet?.has("loop")).toBe(true);
    expect(symsNamedLet?.has("x")).toBe(true);
  });
});
