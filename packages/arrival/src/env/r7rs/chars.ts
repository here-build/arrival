/**
 * Char ops — the R7RS § 6.6 character cluster: predicates, comparisons,
 * classification, case conversion, and char/integer conversions.
 *
 * Each op declares a zod contract and its impl works on the contract's SCHEME
 * face (`Impl<…,"scheme">`): predicates return the schemeTrue/schemeFalse
 * flyweights (a `z.boolean` output demands an ABool), digit-value's numeric arm
 * boxes to AExact/AInexact.
 */

import foldCase from "fold-case";
import dedent from "dedent";
import unicodeProperties from "unicode-properties";
import invariant from "tiny-invariant";

import { type Impl, withContractFields } from "../../common/symbols/_bake.js";
import type * as Z from "../../common/scheme-zod/index.js";
import { charValue, coerceNumeric, deriveOrd, mintVerdict, withInputProvenance } from "../../values/op-helpers.js";
import { AInexact } from "../../values/primitives/AInexact.js";
import { AExact } from "../../values/primitives/AExact.js";
import { ACharacter } from "../../values/primitives/ACharacter.js";
import { EnvCapability } from "../../common/capability.js";

/** Unicode simple case fold of one character. When the fold would expand to several
 *  characters (ß → "ss") there is no single-char result, so the input is its own fold —
 *  R7RS § 6.6, shared by char-foldcase and the char-ci family. `toLowerCase` is NOT a
 *  fold: it leaves final sigma ς apart from σ. */
function foldChar(c: string): string {
  const folded = foldCase(c);
  return [...folded].length === 1 ? folded : c;
}

/** Body of the four char-ci ordering predicates: `holds` must pass between every
 *  adjacent pair of folded characters. Typed by their shared contract. */
function ciOrder(holds: (a: string, b: string) => boolean): Impl<[], [typeof Z.boolean], typeof Z.char, "scheme"> {
  return function (...chars) {
    let verdict = true;
    for (let i = 0; i < chars.length - 1; i++) {
      if (!holds(foldChar(charValue(chars[i])), foldChar(charValue(chars[i + 1])))) {
        verdict = false;
        break;
      }
    }
    return mintVerdict(this.runCtx, chars, verdict);
  };
}

export default EnvCapability.define("scheme/chars", {
  symbols: (symbol, z) => ({
    // Char harvest image is string (single-char); no separate ambient Char carrier.
    "char?": withContractFields(symbol.taglessGuard`char?: #t iff obj is a character`, {
      type: dedent`
          {
            (x: unknown): x is string;
            <T>(x: T): x is Extract<T, string>;
          }
        `,
    }),

    "char=?": symbol.native`char=?: typed equivalence over characters`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      function (...chars) {
        if (chars.length < 2) return mintVerdict(this.runCtx, chars, true);
        const first = charValue(chars[0]);
        return mintVerdict(
          this.runCtx,
          chars,
          chars.slice(1).every((c) => charValue(c) === first),
        );
      },
    ),

    // char</>/<=/>= derive from SchemeCharacter's arrival/tagless-final/lte via the
    // shared deriveOrd chain.
    "char<?": symbol.native`char<?: strictly-increasing character order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      deriveOrd("<"),
    ),
    "char>?": symbol.native`char>?: strictly-decreasing character order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      deriveOrd(">"),
    ),
    "char<=?": symbol.native`char<=?: non-decreasing character order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      deriveOrd("<="),
    ),
    "char>=?": symbol.native`char>=?: non-increasing character order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      deriveOrd(">="),
    ),

    "char-ci=?": symbol.native`char-ci=?: case-insensitive character equivalence`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      function (...chars) {
        if (chars.length < 2) return mintVerdict(this.runCtx, chars, true);
        const first = foldChar(charValue(chars[0]));
        return mintVerdict(
          this.runCtx,
          chars,
          chars.slice(1).every((c) => foldChar(charValue(c)) === first),
        );
      },
    ),

    "char-ci<?": symbol.native`char-ci<?: case-insensitive strictly-increasing order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      ciOrder((a, b) => a < b),
    ),

    "char-ci>?": symbol.native`char-ci>?: case-insensitive strictly-decreasing order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      ciOrder((a, b) => a > b),
    ),

    "char-ci<=?": symbol.native`char-ci<=?: case-insensitive non-decreasing order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      ciOrder((a, b) => a <= b),
    ),

    "char-ci>=?": symbol.native`char-ci>=?: case-insensitive non-increasing order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      ciOrder((a, b) => a >= b),
    ),

    // R7RS § 6.6: each predicate returns #t iff the character's Unicode general
    // category falls in the expected set. A round-trip-case heuristic
    // (`lower !== upper`) misses every category-Lo script (CJK, Hangul, Hebrew,
    // Arabic, …) because Lo has no case mapping → lower === upper → predicate
    // returns #f. `unicodeProperties.getCategory(codepoint)` is the source of
    // truth.
    "char-alphabetic?": symbol.native`char-alphabetic?: #t iff the character is a letter`(
      { input: [z.char], output: [z.pipe(z.boolean)], effectful: false },
      function (char) {
        const cp = charValue(char).codePointAt(0)!;
        const cat = unicodeProperties.getCategory(cp);
        return mintVerdict(
          this.runCtx,
          [char],
          cat === "Lu" || cat === "Ll" || cat === "Lt" || cat === "Lm" || cat === "Lo",
        );
      },
    ),

    "char-numeric?": symbol.native`char-numeric?: #t iff the character is a numeric digit`(
      { input: [z.char], output: [z.pipe(z.boolean)], effectful: false },
      function (char) {
        const cp = charValue(char).codePointAt(0)!;
        // Number categories: Nd (decimal digit), Nl (letter number), No (other).
        const cat = unicodeProperties.getCategory(cp);
        return mintVerdict(this.runCtx, [char], cat === "Nd" || cat === "Nl" || cat === "No");
      },
    ),

    "char-whitespace?": symbol.native`char-whitespace?: #t iff the character is whitespace`(
      { input: [z.char], output: [z.pipe(z.boolean)], effectful: false },
      function (char) {
        return mintVerdict(this.runCtx, [char], /^\s$/.test(charValue(char)));
      },
    ),

    "char-upper-case?": symbol.native`char-upper-case?: #t iff the character is uppercase`(
      { input: [z.char], output: [z.pipe(z.boolean)], effectful: false },
      function (char) {
        const cp = charValue(char).codePointAt(0)!;
        return mintVerdict(this.runCtx, [char], unicodeProperties.getCategory(cp) === "Lu");
      },
    ),

    "char-lower-case?": symbol.native`char-lower-case?: #t iff the character is lowercase`(
      { input: [z.char], output: [z.pipe(z.boolean)], effectful: false },
      function (char) {
        const cp = charValue(char).codePointAt(0)!;
        return mintVerdict(this.runCtx, [char], unicodeProperties.getCategory(cp) === "Ll");
      },
    ),

    "digit-value": symbol.native`digit-value: numeric value of a digit character, or #f`(
      { input: [z.char], output: [z.pipe(z.union([z.number, z.boolean]))], effectful: false },
      function (char) {
        const c = charValue(char);
        const codePoint = c.codePointAt(0)!;
        if (!unicodeProperties.isDigit(codePoint)) return mintVerdict(this.runCtx, [char], false);
        const numericValue = unicodeProperties.getNumericValue(codePoint);
        if (numericValue === null) return mintVerdict(this.runCtx, [char], false);
        // The scheme face of the numeric arm: exact for integers (digits), inexact for the
        // rare fractional numeric values (vulgar-fraction No characters).
        return withInputProvenance(
          this.runCtx,
          [char],
          Number.isInteger(numericValue) ? new AExact(numericValue) : new AInexact(numericValue),
        );
      },
    ),

    "char-upcase": symbol.native`char-upcase: uppercase form of the character`(
      { input: [z.char], output: [z.pipe(z.char)], effectful: false },
      function (char) {
        const c = charValue(char);
        const up = c.toUpperCase();
        // Unicode 1:many uppercase (e.g. #\ß -> "SS") has no single-char result per R7RS §6.6.
        const out = [...up].length === 1 ? new ACharacter(up) : new ACharacter(c);
        return withInputProvenance(this.runCtx, [char], out);
      },
    ),

    "char-downcase": symbol.native`char-downcase: lowercase form of the character`(
      { input: [z.char], output: [z.pipe(z.char)], effectful: false },
      function (char) {
        const c = charValue(char);
        const low = c.toLowerCase();
        // Unicode 1:many lowercase (e.g. #\İ -> "i\u0307") has no single-char result per R7RS §6.6.
        const out = [...low].length === 1 ? new ACharacter(low) : new ACharacter(c);
        return withInputProvenance(this.runCtx, [char], out);
      },
    ),

    "char-foldcase": symbol.native`char-foldcase: case-folded form of the character`(
      { input: [z.char], output: [z.pipe(z.char)], effectful: false },
      function (char) {
        // R7RS § 6.6: char-foldcase returns a character (single Unicode scalar).
        const c = charValue(char);
        const folded = foldChar(c);
        return withInputProvenance(this.runCtx, [char], folded === c ? char : new ACharacter(folded));
      },
    ),

    // Character/integer conversion
    "char->integer": symbol.native`char->integer: Unicode scalar value of the character`(
      { input: [z.char], output: [z.pipe(z.exact)], effectful: false },
      function (char) {
        return withInputProvenance(this.runCtx, [char], new AExact(charValue(char).codePointAt(0)!));
      },
    ),

    // R7RS § 6.6: inverse of char->integer over Unicode scalar range.
    "integer->char": symbol.native`integer->char: character for a Unicode scalar value`(
      { input: [z.schemeNumber], output: [z.pipe(z.char)], effectful: false },
      function (n) {
        const num = coerceNumeric(n, this.runCtx);
        const code = num instanceof AExact ? (num.denom === 1 ? Number(num.num) : Number.NaN) : num.real;
        invariant(Number.isInteger(code), () => `integer->char: expected integer code point, got ${String(n)}`);
        invariant(code >= 0 && code <= 0x10_ff_ff, `integer->char: code point ${code} out of Unicode range`);
        invariant(
          code < 0xd8_00 || code > 0xdf_ff,
          `integer->char: surrogate code point ${code.toString(16)} is not a Unicode scalar`,
        );
        return withInputProvenance(this.runCtx, [n], new ACharacter(String.fromCodePoint(code)));
      },
    ),
  }),
});
