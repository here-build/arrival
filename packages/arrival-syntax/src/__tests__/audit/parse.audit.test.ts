import { describe, expect, it } from "vitest";

import { parseSexprs } from "../../index.js";

describe("Audit 4: arrival-syntax R7RS lexical gaps vs arrival reader", () => {
  it("positive: strips ; line comments and parses a single form", () => {
    const forms = parseSexprs("; line comment\n(+ 1 2)");
    expect(forms).toHaveLength(1);
  });

  it("negative: should skip #| ... |# block comments", () => {
    const forms = parseSexprs("#| block comment |# (+ 1 2)");
    expect(forms).toHaveLength(1);
  });

  it("negative: should skip #; datum comments", () => {
    const forms = parseSexprs("#; (ignored 1 2)\n(+ 1 2)");
    expect(forms).toHaveLength(1);
  });

  it("negative: should parse |bar quoted| symbols as a single atom", () => {
    const forms = parseSexprs("|hello world|");
    expect(forms).toHaveLength(1);
  });

  it("negative: should parse #(1 2) vector literals as a single form, not '#' + list", () => {
    const forms = parseSexprs("#(1 2)");
    expect(forms).toHaveLength(1);
  });

  it("negative: should reject mismatched delimiters (+ 1 2]", () => {
    expect(() => parseSexprs("(+ 1 2]")).toThrow();
  });

  it("negative: splits comma separators [1, 2] and [1 , 2] cleanly without gluing or bogus unquote", () => {
    const glued = parseSexprs("[1, 2]");
    expect(glued).toHaveLength(1);
    expect((glued[0] as { list: Array<{ atom?: string }> }).list.map((n) => n.atom)).toEqual(["1", "2"]);

    const spaced = parseSexprs("[1 , 2]");
    expect(spaced).toHaveLength(1);
    expect((spaced[0] as { list: Array<{ atom?: string }> }).list.map((n) => n.atom)).toEqual(["1", "2"]);
  });

  it(String.raw`negative: preserves astral surrogate pair #\😀 as single character atom`, () => {
    const forms = parseSexprs(String.raw`#\😀`);
    expect(forms).toHaveLength(1);
    expect((forms[0] as { atom?: string }).atom).toBe(String.raw`#\😀`);
  });

  it("negative: parses #u8(1 2) bytevector literal as single form and skips Clojure #_ datum discard", () => {
    expect(parseSexprs("#u8(1 2)")).toHaveLength(1);
    expect(parseSexprs("#_ (ignored 1 2) (+ 1 2)")).toHaveLength(1);
  });

  it("negative: must not normalize #::foo into keyword ::foo and tracks exact CRLF spans", () => {
    const [sym] = parseSexprs("#::foo");
    expect((sym as { atom?: string }).atom).not.toBe("::foo");

    const src = "(+ 1 2)\r\n(+ 3 4)";
    const forms = parseSexprs(src);
    const second = forms[1] as { span?: readonly [number, number] };
    expect(src.slice(second.span![0], second.span![1])).toBe("(+ 3 4)");
  });
});
