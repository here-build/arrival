/**
 * Char ops — the R7RS § 6.6 character cluster: predicates, comparisons,
 * classification, case conversion, and char/integer conversions.
 *
 * Each op declares a zod contract and its impl works on the contract's SCHEME
 * face (`Impl<…,"scheme">`): predicates return the schemeTrue/schemeFalse
 * flyweights (a `z.boolean` output demands an ABool), digit-value's numeric arm
 * boxes to AExact/AInexact.
 */

import dedent from "dedent";

import { withContractFields } from "../../common/symbols/_bake.js";
import { EnvCapability } from "../../common/capability.js";
import { rustStdlibImpl } from "../pack-helpers.js";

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
      rustStdlibImpl("char=?"),
    ),

    "char<?": symbol.native`char<?: strictly-increasing character order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char<?"),
    ),
    "char>?": symbol.native`char>?: strictly-decreasing character order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char>?"),
    ),
    "char<=?": symbol.native`char<=?: non-decreasing character order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char<=?"),
    ),
    "char>=?": symbol.native`char>=?: non-increasing character order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char>=?"),
    ),

    "char-ci=?": symbol.native`char-ci=?: case-insensitive character equivalence`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char-ci=?"),
    ),

    "char-ci<?": symbol.native`char-ci<?: case-insensitive strictly-increasing order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char-ci<?"),
    ),

    "char-ci>?": symbol.native`char-ci>?: case-insensitive strictly-decreasing order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char-ci>?"),
    ),

    "char-ci<=?": symbol.native`char-ci<=?: case-insensitive non-decreasing order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char-ci<=?"),
    ),

    "char-ci>=?": symbol.native`char-ci>=?: case-insensitive non-increasing order`(
      { input: [], inputRest: z.char, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char-ci>=?"),
    ),

    "char-alphabetic?": symbol.native`char-alphabetic?: #t iff the character is a letter`(
      { input: [z.char], output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char-alphabetic?"),
    ),

    "char-numeric?": symbol.native`char-numeric?: #t iff the character is a numeric digit`(
      { input: [z.char], output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char-numeric?"),
    ),

    "char-whitespace?": symbol.native`char-whitespace?: #t iff the character is whitespace`(
      { input: [z.char], output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char-whitespace?"),
    ),

    "char-upper-case?": symbol.native`char-upper-case?: #t iff the character is uppercase`(
      { input: [z.char], output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char-upper-case?"),
    ),

    "char-lower-case?": symbol.native`char-lower-case?: #t iff the character is lowercase`(
      { input: [z.char], output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("char-lower-case?"),
    ),

    "digit-value": symbol.native`digit-value: numeric value of a digit character, or #f`(
      { input: [z.char], output: [z.pipe(z.union([z.number, z.boolean]))], effectful: false },
      rustStdlibImpl("digit-value"),
    ),

    "char-upcase": symbol.native`char-upcase: uppercase form of the character`(
      { input: [z.char], output: [z.pipe(z.char)], effectful: false },
      rustStdlibImpl("char-upcase"),
    ),

    "char-downcase": symbol.native`char-downcase: lowercase form of the character`(
      { input: [z.char], output: [z.pipe(z.char)], effectful: false },
      rustStdlibImpl("char-downcase"),
    ),

    "char-foldcase": symbol.native`char-foldcase: case-folded form of the character`(
      { input: [z.char], output: [z.pipe(z.char)], effectful: false },
      rustStdlibImpl("char-foldcase"),
    ),

    // Character/integer conversion
    "char->integer": symbol.native`char->integer: Unicode scalar value of the character`(
      { input: [z.char], output: [z.pipe(z.exact)], effectful: false },
      rustStdlibImpl("char->integer"),
    ),

    // R7RS § 6.6: inverse of char->integer over Unicode scalar range.
    "integer->char": symbol.native`integer->char: character for a Unicode scalar value`(
      { input: [z.schemeNumber], output: [z.pipe(z.char)], effectful: false },
      rustStdlibImpl("integer->char"),
    ),
  }),
});
