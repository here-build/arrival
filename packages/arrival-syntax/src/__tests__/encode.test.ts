import { describe, expect, it } from "vitest";
import { decodeSchemeString, encodeSchemeString, formatCharLiteral, formatSchemeNumber } from "../index.js";

describe("encodeSchemeString — canonical R7RS string escaping", () => {
  const roundTrips = [
    "",
    "hello world",
    'say "hi"',
    String.raw`back\slash`,
    "pipe|char",
    "\u0007\b\t\n\r",
    "\f\0\u001B\u007F\u0001\u001F",
    "a\r\nb",
    "Привет λ 🚀",
  ];

  it.each(roundTrips.map((s, idx) => [idx, JSON.stringify(s), s] as const))(
    "sample %i (%s) round-trips through decodeSchemeString without JSON-only escapes",
    (_idx, _label, original) => {
      const encoded = encodeSchemeString(original);
      expect(encoded.startsWith('"')).toBe(true);
      expect(encoded.endsWith('"')).toBe(true);
      expect(encoded).not.toContain(String.raw`\u`);
      expect(encoded).not.toContain(String.raw`\f`);
      const decoded = decodeSchemeString(encoded.slice(1, -1));
      expect(decoded).toEqual({ ok: true, value: original });
    },
  );

  it(String.raw`uses R7RS hex scalar escapes for \0, \f, \x1b, DEL, and other C0 control chars`, () => {
    expect(encodeSchemeString("\0")).toBe(String.raw`"\x0;"`);
    expect(encodeSchemeString("\f")).toBe(String.raw`"\xc;"`);
    expect(encodeSchemeString("\u001B")).toBe(String.raw`"\x1b;"`);
    expect(encodeSchemeString("\u007F")).toBe(String.raw`"\x7f;"`);
    expect(encodeSchemeString("\u0001\u001F")).toBe(String.raw`"\x1;\x1f;"`);
  });

  it(String.raw`uses canonical R7RS mnemonic escapes for \a, \b, \t, \n, \r`, () => {
    expect(encodeSchemeString("\u0007\b\t\n\r")).toBe(String.raw`"\a\b\t\n\r"`);
  });
});

describe("formatSchemeNumber — R7RS canonical numeric tokens", () => {
  it("formats signed zero, non-finites, and finite integers/floats", () => {
    expect(formatSchemeNumber(-0)).toBe("-0.0");
    expect(formatSchemeNumber(0)).toBe("0");
    expect(formatSchemeNumber(42)).toBe("42");
    expect(formatSchemeNumber(Number.NaN)).toBe("+nan.0");
    expect(formatSchemeNumber(Number.POSITIVE_INFINITY)).toBe("+inf.0");
    expect(formatSchemeNumber(Number.NEGATIVE_INFINITY)).toBe("-inf.0");
    expect(formatSchemeNumber(1.5e300)).toBe("1.5e+300");
  });
});

describe("formatCharLiteral — R7RS character tokens", () => {
  it("formats all 9 R7RS canonical named characters", () => {
    expect(formatCharLiteral("\u0007")).toBe(String.raw`#\alarm`);
    expect(formatCharLiteral("\b")).toBe(String.raw`#\backspace`);
    expect(formatCharLiteral("\u007F")).toBe(String.raw`#\delete`);
    expect(formatCharLiteral("\u001B")).toBe(String.raw`#\escape`);
    expect(formatCharLiteral("\n")).toBe(String.raw`#\newline`);
    expect(formatCharLiteral("\0")).toBe(String.raw`#\null`);
    expect(formatCharLiteral("\r")).toBe(String.raw`#\return`);
    expect(formatCharLiteral(" ")).toBe(String.raw`#\space`);
    expect(formatCharLiteral("\t")).toBe(String.raw`#\tab`);
  });

  it("formats printable ASCII, Unicode, and unnamed C0 control characters", () => {
    expect(formatCharLiteral("a")).toBe(String.raw`#\a`);
    expect(formatCharLiteral("λ")).toBe(String.raw`#\λ`);
    expect(formatCharLiteral("\u0001")).toBe(String.raw`#\x1`);
    expect(formatCharLiteral("\f")).toBe(String.raw`#\xc`);
  });
});
