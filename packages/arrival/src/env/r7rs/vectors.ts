/**
 * Vector value-domain primitives (R7RS Section 6.8). A vector is exactly a
 * boxed `SchemeVector` so the container carries provenance and hosts algebra
 * instances. The mutating members of the family (`vector-set!`,
 * `vector-fill!`, `vector-copy!`) are OMITTED by the purity invariant (frozen
 * entities, doored in this pack); only the non-mutating constructors,
 * accessors, and the higher-order `vector-map` / `vector-for-each` (which await
 * async membrane callbacks before settling) live here.
 *
 * Each op declares a SCHEME-IDENTITY zod contract (no codec, no runtime
 * validation — "zod for types purely") and an impl bound raw. Vector args are
 * `z.vector()`, indices the `schemeNumber` tower, predicate/length returns the
 * JS-boolean/number scheme-zod codecs. The representation-blind boundaries —
 * element/list returns (`vector`'s elements, `vector-ref`/`vector->list`'s
 * returns) — are `z.schemeValue` (same runtime acceptance, precise static output
 * `SchemeValue`). The HOF callback is the types-only `z.custom` procedure; its
 * variadic vector rest (`vector-map`/`vector-for-each`) and `vector-append`'s
 * args are `inputRest`/`z.array` over `z.vector()` (see the sibling
 * `__tests__/vectors-contract-precision.test.ts` / `vectors.test-d.ts`).
 */

import dedent from "dedent";
import { withContractFields } from "../../common/symbols/_bake.js";
import { EnvCapability } from "../../common/capability.js";
import { rustStdlibImpl } from "../pack-helpers.js";

export default EnvCapability.define("scheme/vectors", {
  symbols: (symbol, z) => ({
    "make-vector": symbol.native`make-vector: a vector of length k, each slot fill`(
      {
        input: [z.schemeNumber, z.schemeValue.optional()],
        output: [z.pipe(z.vector())],
        effectful: false,
        // Harvest: fill T → readonly T[] (zod prints undeduped unknown[] | unknown[]).
        type: dedent`
          {
            <T>(k: number, fill?: T): readonly T[];
          }
        `,
      },
      rustStdlibImpl("make-vector"),
    ),

    vector: symbol.native`vector: a vector of the given objects`(
      {
        input: [],
        inputRest: z.schemeValue,
        output: [z.pipe(z.vector())],
        effectful: false,
        type: dedent`
          {
            <T>(...xs: T[]): readonly T[];
          }
        `,
      },
      rustStdlibImpl("vector"),
    ),

    "vector-append": symbol.native`vector-append: concatenation of the given vectors`(
      {
        input: [],
        inputRest: z.vector(),
        output: [z.pipe(z.vector())],
        effectful: false,
        // Homogeneous concat — vectors have no dotted-tail residue (unlike list append).
        type: dedent`
          {
            <T>(...vs: (readonly T[])[]): readonly T[];
          }
        `,
      },
      rustStdlibImpl("vector-append"),
    ),

    // The obj answers `(vector? x)` ITSELF via its own arrival/tagless-final/vector? — both a
    // boxed SchemeVector and a borrowed AJSArray return #t; everything else declares no such
    // method, so the guard's graceful default (#f) is the answer. No `instanceof AVector`
    // reach-around in the builtin (the Family-2 "reached around the box" dissolution).
    "vector?": withContractFields(symbol.taglessGuard`vector?: #t iff obj is a vector`, {
      // Dual guard: unknown → readonly unknown[]; Extract preserves element types.
      type: dedent`
          {
            (x: unknown): x is readonly unknown[];
            <T>(x: T): x is Extract<T, readonly any[]>;
          }
        `,
    }),

    "vector-length": symbol.native`vector-length: number of elements in vec`(
      {
        input: [z.vector()],
        output: [z.pipe(z.number)],
        effectful: false,
        // Monomorphic; override mainly kills unknown[] | unknown[] printer gap + readonly.
        type: dedent`
          {
            (v: readonly unknown[]): number;
          }
        `,
      },
      rustStdlibImpl("vector-length"),
    ),

    "vector-ref": symbol.native`vector-ref: the element of vec at index k`(
      {
        input: [z.vector(), z.schemeNumber],
        output: [z.pipe(z.schemeValue)],
        effectful: false,
        type: dedent`
          {
            <T>(v: readonly T[], k: number): T;
          }
        `,
      },
      rustStdlibImpl("vector-ref"),
    ),

    // ── PURITY DOORS — vector mutators OMITTED by design (R7RS §6.8) ─────────────
    // A vector is a frozen entity; an in-place write would falsify the construction-
    // site provenance it carries. The non-mutating vector-copy / vector-map below
    // construct fresh vectors instead.
    "vector-set!": symbol.notImplemented`vector-set!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (vector-map / vector-copy / a fresh vector)`,
    "vector-fill!": symbol.notImplemented`vector-fill!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (make-vector with the fill / vector-map)`,
    "vector-copy!": symbol.notImplemented`vector-copy!: every value is frozen by design — mutating its destination would falsify the provenance lineage it carries; construct a new value instead (vector-copy returns a fresh vector)`,

    "vector->list": symbol.native`vector->list: a list of vec's elements in [start, end)`(
      {
        input: [z.vector(), z.schemeNumber.optional(), z.schemeNumber.optional()],
        output: [z.pipe(z.schemeValue)],
        effectful: false,
        type: dedent`
          {
            <T>(v: readonly T[], start?: number, end?: number): List<T>;
          }
        `,
      },
      rustStdlibImpl("vector->list"),
    ),

    "list->vector": symbol.native`list->vector: a vector of the list's elements`(
      {
        input: [z.listAlike],
        output: [z.pipe(z.vector())],
        effectful: false,
        type: dedent`
          {
            <T>(xs: List<T>): readonly T[];
          }
        `,
      },
      rustStdlibImpl("list->vector"),
    ),

    "vector->string": symbol.native`vector->string: a string from vec's character elements in [start, end)`(
      {
        input: [z.vector(), z.schemeNumber.optional(), z.schemeNumber.optional()],
        output: [z.pipe(z.string)],
        effectful: false,
        // Char face is string in the carrier vocab (same as z.char / printType).
        type: dedent`
          {
            (v: readonly string[], start?: number, end?: number): string;
          }
        `,
      },
      rustStdlibImpl("vector->string"),
    ),

    "string->vector": symbol.native`string->vector: a vector of str's characters in [start, end)`(
      {
        input: [z.string, z.schemeNumber.optional(), z.schemeNumber.optional()],
        output: [z.pipe(z.vector())],
        effectful: false,
        type: dedent`
          {
            (s: string, start?: number, end?: number): readonly string[];
          }
        `,
      },
      rustStdlibImpl("string->vector"),
    ),

    "vector-copy": symbol.native`vector-copy: a fresh copy of vec over [start, end)`(
      {
        input: [z.vector(), z.schemeNumber.optional(), z.schemeNumber.optional()],
        output: [z.pipe(z.vector())],
        effectful: false,
        type: dedent`
          {
            <T>(v: readonly T[], start?: number, end?: number): readonly T[];
          }
        `,
      },
      rustStdlibImpl("vector-copy"),
    ),

    // (vector-set! / vector-fill! / vector-copy! are doored above, grouped with the
    // other vector mutators; the non-mutating vector-copy above returns a fresh copy.)

    "vector-map": symbol.native`vector-map: apply proc across the vectors, collecting results into a new vector`(
      {
        input: [z.lambda({ parallelizing: true })],
        inputRest: z.vector(),
        output: [z.pipe(z.vector())],
        effectful: false,
        type: dedent`
          {
            <T, B>(f: (x: T) => B, v: readonly T[]): readonly B[];
            <A, B, R>(f: (a: A, b: B) => R, a: readonly A[], b: readonly B[]): readonly R[];
            <A, B, C, R>(f: (a: A, b: B, c: C) => R, a: readonly A[], b: readonly B[], c: readonly C[]): readonly R[];
          }
        `,
      },
      rustStdlibImpl("vector-map"),
    ),

    "vector-for-each": symbol.native`vector-for-each: apply proc across the vectors for effect`(
      {
        input: [z.lambda({ parallelizing: true })],
        inputRest: z.vector(),
        output: [],
        effectful: false,
        type: dedent`
          {
            <T>(f: (x: T) => unknown, v: readonly T[]): void;
            <A, B>(f: (a: A, b: B) => unknown, a: readonly A[], b: readonly B[]): void;
            <A, B, C>(f: (a: A, b: B, c: C) => unknown, a: readonly A[], b: readonly B[], c: readonly C[]): void;
          }
        `,
      },
      rustStdlibImpl("vector-for-each"),
    ),
  }),
});
