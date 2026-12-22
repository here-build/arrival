/**
 * Bytevector value-domain ops (R7RS Section 6.9): the non-mutating bytevector
 * primitives plus the two bridges to/from strings (`utf8->string` /
 * `string->utf8`). Polymorphic by design — `bytevector?` and the `asBytevector`
 * coercion accept boxed `SchemeBytevector` as well as raw binary (`Uint8Array`/
 * `ArrayBuffer`/`DataView`/Node `Buffer`) that legitimately flows unboxed through
 * the membrane from FFI. The mutating ops (`bytevector-u8-set!` /
 * `bytevector-copy!` / `bytevector-fill!`) are omitted under the purity
 * invariant and doored below.
 *
 * Each op declares a SCHEME-IDENTITY zod contract (no codec, no runtime
 * validation — "zod for TYPES purely") and an impl bound raw. The bytevector
 * args declare `z.bytevector` (the op's semantic domain); the raw-binary
 * polymorphism stays a runtime property of `asBytevector`, unaffected by the
 * types-only schema. `bytevector?` keeps `z.schemeValue` since it deliberately
 * classifies ANY value.
 */

import dedent from "dedent";
import { EnvCapability } from "../../common/capability.js";
import { rustStdlibImpl } from "../pack-helpers.js";

export default EnvCapability.define("scheme/bytevectors", {
  symbols: (symbol, z) => ({
    "bytevector?": symbol.native`bytevector?: #t iff the object is a bytevector (boxed or raw binary)`(
      {
        input: [z.schemeValue],
        output: [z.pipe(z.boolean)],
        effectful: false,
        type: dedent`
          {
            (x: unknown): x is Uint8Array;
            <T>(x: T): x is Extract<T, Uint8Array>;
          }
        `,
      },
      rustStdlibImpl("bytevector?"),
    ),

    "make-bytevector": symbol.native`make-bytevector: a bytevector of length k filled with byte`(
      { input: [z.schemeNumber, z.schemeNumber.optional()], output: [z.pipe(z.bytevector)], effectful: false },
      rustStdlibImpl("make-bytevector"),
    ),

    bytevector: symbol.native`bytevector: a bytevector built from the byte arguments`(
      // Wholly variadic + homogeneous (no distinct head, unlike for-each/string-map's
      // callable-then-rest split) — every argument is a byte, so the fix is a single
      // precise element schema, not an inputRest split. Each element flows through
      // toIndex(b) below, exactly like make-bytevector's byte/k args — z.schemeNumber
      // is that same op's own precedent for "this slot is a scheme number".
      { input: [], inputRest: z.schemeNumber, output: [z.pipe(z.bytevector)], effectful: false },
      rustStdlibImpl("bytevector"),
    ),

    "bytevector-length": symbol.native`bytevector-length: number of bytes in the bytevector`(
      { input: [z.bytevector], output: [z.pipe(z.number)], effectful: false },
      rustStdlibImpl("bytevector-length"),
    ),

    "bytevector-u8-ref": symbol.native`bytevector-u8-ref: the byte at index k`(
      { input: [z.bytevector, z.schemeNumber], output: [z.pipe(z.number)], effectful: false },
      rustStdlibImpl("bytevector-u8-ref"),
    ),

    // ── PURITY DOORS — bytevector mutators OMITTED by design (R7RS §6.9) ─────────
    // A bytevector is a frozen entity; an in-place write would falsify the
    // construction-site provenance it carries. The non-mutating bytevector-copy
    // below stays.
    "bytevector-u8-set!": symbol.notImplemented`bytevector-u8-set!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (bytevector-copy / a fresh bytevector)`,
    "bytevector-copy!": symbol.notImplemented`bytevector-copy!: every value is frozen by design — mutating its destination would falsify the provenance lineage it carries; construct a new value instead (bytevector-copy returns a fresh bytevector)`,
    "bytevector-fill!": symbol.notImplemented`bytevector-fill!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (make-bytevector with the fill / bytevector-copy)`,

    "bytevector-copy": symbol.native`bytevector-copy: a fresh copy of the bytevector (or slice)`(
      {
        input: [z.bytevector, z.schemeNumber.optional(), z.schemeNumber.optional()],
        output: [z.pipe(z.bytevector)],
        effectful: false,
      },
      rustStdlibImpl("bytevector-copy"),
    ),

    "bytevector-append": symbol.native`bytevector-append: concatenation of all bytevector arguments`(
      // Wholly variadic + homogeneous, same shape as bytevector above — every argument
      // IS a bytevector, so z.bytevector is the precise element schema. The raw-binary
      // FFI polymorphism asBytevector tolerates stays a runtime-only property,
      // unaffected by this types-only schema (see the module doc comment).
      { input: [], inputRest: z.bytevector, output: [z.pipe(z.bytevector)], effectful: false },
      rustStdlibImpl("bytevector-append"),
    ),

    "utf8->string": symbol.native`utf8->string: decode a bytevector slice as UTF-8`(
      {
        input: [z.bytevector, z.schemeNumber.optional(), z.schemeNumber.optional()],
        output: [z.pipe(z.string)],
        effectful: false,
      },
      rustStdlibImpl("utf8->string"),
    ),
    "string->utf8": symbol.native`string->utf8: encode a string slice as UTF-8 bytes`(
      {
        input: [z.string, z.schemeNumber.optional(), z.schemeNumber.optional()],
        output: [z.pipe(z.bytevector)],
        effectful: false,
      },
      rustStdlibImpl("string->utf8"),
    ),
  }),
});
