/**
 * String ops — the R7RS § 6.7 string cluster: constructors, accessors,
 * comparisons (case-sensitive and case-insensitive), append, list conversions,
 * copy/slice, case conversion, and the higher-order `string-map` /
 * `string-for-each`. (`number->string` lives in numeric.ts, not here.)
 *
 * Each op declares a SCHEME-IDENTITY zod contract (no codec, no runtime
 * validation — "zod for TYPES purely") and an impl that receives Scheme values
 * as-is (bound as a first-class ANativeProcedure — capability.ts). Native means
 * the schema choice cannot change runtime behavior.
 */

import dedent from "dedent";
import { EnvCapability } from "../../common/capability.js";
import { rustStdlibImpl } from "../pack-helpers.js";

export default EnvCapability.define("scheme/strings", {
  symbols: (symbol, z) => ({
    "make-string": symbol.native`make-string: a string of k copies of a fill character`(
      { input: [z.schemeNumber, z.char.optional()], output: [z.pipe(z.string)], effectful: false },
      rustStdlibImpl("make-string"),
    ),

    string: symbol.native`string: a string built from the character arguments`(
      { input: [], inputRest: z.char, output: [z.pipe(z.string)], effectful: false },
      rustStdlibImpl("string"),
    ),

    "string-length": symbol.native`string-length: number of characters in the string`(
      { input: [z.string], output: [z.pipe(z.exact)], effectful: false },
      rustStdlibImpl("string-length"),
    ),

    "string-ref": symbol.native`string-ref: the character at index k`(
      { input: [z.string, z.schemeNumber], output: [z.pipe(z.char)], effectful: false },
      rustStdlibImpl("string-ref"),
    ),

    // ── PURITY DOORS — string mutators OMITTED by design (R7RS §6.7) ─────────────
    // A string is a frozen entity; an in-place write would falsify the construction-
    // site provenance it carries. Doored here (errors-as-doors), co-located with the
    // pack that owns the string type.
    "string-set!": symbol.notImplemented`string-set!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (string-append / substring / a fresh string)`,
    "string-fill!": symbol.notImplemented`string-fill!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (make-string with the fill)`,

    "string=?": symbol.native`string=?: typed equivalence over strings`(
      { input: [], inputRest: z.string, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string=?"),
    ),

    "string<?": symbol.native`string<?: strictly-increasing string order`(
      { input: z.array(z.string), output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string<?"),
    ),
    "string>?": symbol.native`string>?: strictly-decreasing string order`(
      { input: z.array(z.string), output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string>?"),
    ),
    "string<=?": symbol.native`string<=?: non-decreasing string order`(
      { input: z.array(z.string), output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string<=?"),
    ),
    "string>=?": symbol.native`string>=?: non-increasing string order`(
      { input: z.array(z.string), output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string>=?"),
    ),

    "string-ci=?": symbol.native`string-ci=?: case-insensitive string equivalence`(
      { input: [], inputRest: z.string, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string-ci=?"),
    ),

    "string-ci<?": symbol.native`string-ci<?: case-insensitive strictly-increasing order`(
      { input: [], inputRest: z.string, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string-ci<?"),
    ),

    "string-ci>?": symbol.native`string-ci>?: case-insensitive strictly-decreasing order`(
      { input: [], inputRest: z.string, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string-ci>?"),
    ),

    "string-ci<=?": symbol.native`string-ci<=?: case-insensitive non-decreasing order`(
      { input: [], inputRest: z.string, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string-ci<=?"),
    ),

    "string-ci>=?": symbol.native`string-ci>=?: case-insensitive non-increasing order`(
      { input: [], inputRest: z.string, output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string-ci>=?"),
    ),

    "string-append": symbol.native`string-append: concatenation of all string arguments`(
      { input: [], inputRest: z.string, output: [z.pipe(z.union([z.string, z.string]))], effectful: false },
      rustStdlibImpl("string-append"),
    ),

    "string->list": symbol.native`string->list: list of the string's characters`(
      {
        input: [z.string, z.schemeNumber.optional(), z.schemeNumber.optional()],
        output: [z.pipe(z.union([z.pair, z.nil]))],
        effectful: false,
      },
      rustStdlibImpl("string->list"),
    ),

    "list->string": symbol.native`list->string: string built from a list of characters`(
      { input: [z.listAlike], output: [z.pipe(z.string)], effectful: false },
      rustStdlibImpl("list->string"),
    ),

    "string-copy": symbol.native`string-copy: a fresh copy of the string (or slice)`(
      {
        input: [z.string, z.schemeNumber.optional(), z.schemeNumber.optional()],
        output: [z.pipe(z.string)],
        effectful: false,
      },
      rustStdlibImpl("string-copy"),
    ),

    // string-copy! — the mutating sibling of string-copy above; OMITTED by design
    // (mutates its destination), doored here. The non-mutating string-copy stays.
    "string-copy!": symbol.notImplemented`string-copy!: every value is frozen by design — mutating its destination would falsify the provenance lineage it carries; construct a new value instead (string-copy returns a fresh string)`,

    "string-upcase": symbol.native`string-upcase: uppercase form of the string`(
      { input: [z.string], output: [z.pipe(z.string)], effectful: false },
      rustStdlibImpl("string-upcase"),
    ),

    "string-downcase": symbol.native`string-downcase: lowercase form of the string`(
      { input: [z.string], output: [z.pipe(z.string)], effectful: false },
      rustStdlibImpl("string-downcase"),
    ),

    "string-foldcase": symbol.native`string-foldcase: case-folded form of the string`(
      { input: [z.string], output: [z.pipe(z.string)], effectful: false },
      rustStdlibImpl("string-foldcase"),
    ),

    "string-map": symbol.native`string-map: map a procedure across the strings' characters`(
      {
        input: [z.lambda({ parallelizing: true })],
        inputRest: z.string,
        output: [z.pipe(z.string)],
        effectful: false,
        type: dedent`
          {
            (f: (c: string) => string, s: string): string;
            (f: (...chars: string[]) => string, ...strings: string[]): string;
          }
        `,
      },
      rustStdlibImpl("string-map"),
    ),

    "string-for-each": symbol.native`string-for-each: apply a procedure across the strings' characters`(
      {
        input: [z.lambda({ parallelizing: true })],
        inputRest: z.string,
        output: [],
        effectful: false,
        type: dedent`
          {
            (f: (c: string) => unknown, s: string): void;
            (f: (...chars: string[]) => unknown, ...strings: string[]): void;
          }
        `,
      },
      rustStdlibImpl("string-for-each"),
    ),

    substring: symbol.native`substring: the slice of the string between start and end`(
      { input: [z.string, z.schemeNumber, z.schemeNumber.optional()], output: [z.pipe(z.string)], effectful: false },
      rustStdlibImpl("substring"),
    ),

    "string->number":
      symbol.native`string->number: parse the string as a number, or #f; surrounding whitespace is shed`(
        { input: [z.string, z.number.optional()], output: [z.pipe(z.union([z.number, z.boolean]))], effectful: false },
        rustStdlibImpl("string->number"),
      ),
  }),
});
