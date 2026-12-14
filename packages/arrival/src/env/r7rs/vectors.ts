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
import { applyCallback } from "../../values/primitives/ACallable.js";
import { withContractFields } from "../../common/symbols/_bake.js";
import { AVector } from "../../values/primitives/AVector.js";
import { theVoid } from "../../values/primitives/AVoid.js";
import { AString } from "../../values/primitives/AString.js";
import { type SchemeValue } from "../../values/types.js";
import { ACharacter } from "../../values/primitives/ACharacter.js";
import { AExact } from "../../values/primitives/AExact.js";
import { APair } from "../../values/primitives/APair.js";
import { is_promise } from "../../values/value-guards.js";
import { maybeThen, promise_all, settleAll } from "../../utils/promises.js";
import type { MaybePromise } from "../../types/utility.js";
import invariant from "tiny-invariant";
import {
  assertAllocatable,
  asVector,
  charValue,
  stringValue,
  toIndex,
  withInputProvenance,
} from "../../values/op-helpers.js";
import { sliceRange, to_array } from "../pack-helpers.js";

import { type } from "../../membrane/typecheck.js";
import { EnvCapability } from "../../common/capability.js";
import { attachOffendingValue } from "../../errors.js";
import { tf } from "../../values/tagless-final.js";

const listToArray = to_array("list->vector");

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
      function (k, fill) {
        const len = toIndex(k);
        // O(1) cap check BEFORE Array.from materializes `len` slots — see
        // assertAllocatable. `Array.from({length})` on an oversized count hangs
        // for >10s.
        assertAllocatable(len, "make-vector");
        // Materialize the fill into every slot AT construction. The fill slot takes any
        // scheme value by design (z.schemeValue / SchemeValue) — a provided fill has crossed
        // the membrane (JS null→nil), and the no-fill case maps each slot to `theVoid`
        // (the membrane's own undefined→theVoid image) rather than a raw `undefined`,
        // which would leak an unboxed slot. Folding the slot into `Array.from`'s map
        // (vs a follow-up `arr.fill`) keeps it inside that single boundary.
        const slot: SchemeValue = fill === undefined ? theVoid : fill;
        const arr = Array.from({ length: len }, () => slot);
        // Boxed into SchemeVector so the container carries provenance and hosts
        // algebra instances. Elements (if AValues) still carry their own provenance.
        return withInputProvenance(this.runCtx, fill === undefined ? [k] : [k, fill], new AVector(arr));
      },
    ),

    vector: symbol.native`vector: a vector of the given objects`(
      // Elements are scheme values by design (any object may sit in a vector slot) — the
      // typed z.schemeValue replacement, matching make-vector's own fill-slot convention.
      // Same split as `bytevector` (`inputRest: z.schemeNumber`): empty fixed + rest of
      // ELEMENTS. `inputRest: z.vector()` is `vector-append` (rest of containers).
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
      function (...objs) {
        return withInputProvenance(this.runCtx, objs, new AVector([...objs]));
      },
    ),

    "vector-append": symbol.native`vector-append: concatenation of the given vectors`(
      // Args are vectors, not representation-blind values — z.vector(), matching every other
      // accessor in this file (vector-length/vector-copy/vector->string/…).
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
      // vector() decodes the scheme face to AVector | AJSArray (borrowed array), not AVector only.
      function (...vectors) {
        const arrays = vectors.map((v) => asVector(v, "vector-append"));
        return withInputProvenance(this.runCtx, vectors, new AVector(arrays.flat()));
      },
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
      function (vec) {
        return withInputProvenance(this.runCtx, [vec], new AExact(asVector(vec, "vector-length").length));
      },
    ),

    "vector-ref": symbol.native`vector-ref: the element of vec at index k`(
      // vec is a vector (z.vector()); the returned element is a scheme value,
      // representation-blind by design (z.schemeValue) — same precision as vector->list's
      // element output.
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
      // Dispatch to the operand's own arrival/tagless-final/vector-ref (a SchemeVector or a
      // borrowed AJSArray, both in z.vector()'s scheme face) — no asVector/instanceof
      // reach-around. Contracts are type-only, so a non-vector can still arrive at runtime:
      // it declares no such method → a clear throw (unlike the #f of vector?).
      function (vec, k) {
        const m = vec[tf("vector-ref")];
        if (typeof m !== "function") {
          throw attachOffendingValue(
            new TypeError(`vector-ref: arg 1 is not a vector (declares no arrival/tagless-final/vector-ref)`),
            vec,
          );
        }
        const idx = typeof k === "number" ? k : k.valueOf();
        return m.call(vec, idx, this.runCtx);
      },
    ),

    // ── PURITY DOORS — vector mutators OMITTED by design (R7RS §6.8) ─────────────
    // A vector is a frozen entity; an in-place write would falsify the construction-
    // site provenance it carries. The non-mutating vector-copy / vector-map below
    // construct fresh vectors instead.
    "vector-set!": symbol.notImplemented`vector-set!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (vector-map / vector-copy / a fresh vector)`,
    "vector-fill!": symbol.notImplemented`vector-fill!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (make-vector with the fill / vector-map)`,
    "vector-copy!": symbol.notImplemented`vector-copy!: every value is frozen by design — mutating its destination would falsify the provenance lineage it carries; construct a new value instead (vector-copy returns a fresh vector)`,

    "vector->list": symbol.native`vector->list: a list of vec's elements in [start, end)`(
      // A list of scheme values, representation-blind by design — z.schemeValue, matching
      // vector-ref's own element-output convention.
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
      function (vec, start, end) {
        const arr = asVector(vec, "vector->list");
        const { start: s, end: e } = sliceRange("vector->list", arr.length, start, end, "vector");
        const inputs = [vec, ...(start === undefined ? [] : [start]), ...(end === undefined ? [] : [end])];
        return withInputProvenance(this.runCtx, inputs, APair.fromArray(this.runCtx, arr.slice(s, e)));
      },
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
      function (list) {
        // to_array doors circular and improper lists (the hand-rolled walk looped into
        // "Invalid array length" on a cycle and silently dropped a dotted tail).
        return withInputProvenance(this.runCtx, [list], new AVector(listToArray(list)));
      },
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
      function (vec, start, end) {
        const arr = asVector(vec, "vector->string");
        const { start: s, end: e } = sliceRange("vector->string", arr.length, start, end, "vector");
        let result = "";
        const used: SchemeValue[] = [vec];
        for (let i = s; i < e; i++) {
          const ch = arr[i];
          if (!(ch instanceof ACharacter)) {
            throw attachOffendingValue(
              new TypeError(`vector->string: expected character element at index ${i}, got ${type(ch)}`),
              ch,
            );
          }
          result += charValue(ch);
          used.push(ch);
        }
        return withInputProvenance(this.runCtx, used, new AString(result));
      },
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
      function (str, start, end) {
        // Code points, not UTF-16 units — the same indexing string-length/string-ref use.
        const chars = [...stringValue(str)];
        const { start: s, end: e } = sliceRange("string->vector", chars.length, start, end, "string");
        const inputs = [str, ...(start === undefined ? [] : [start]), ...(end === undefined ? [] : [end])];
        const result: SchemeValue[] = [];
        for (let i = s; i < e; i++) {
          result.push(withInputProvenance(this.runCtx, inputs, new ACharacter(chars[i])));
        }
        return withInputProvenance(this.runCtx, inputs, new AVector(result));
      },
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
      function (vec, start, end) {
        const arr = asVector(vec, "vector-copy");
        const { start: s, end: e } = sliceRange("vector-copy", arr.length, start, end, "vector");
        return withInputProvenance(this.runCtx, [vec], new AVector(arr.slice(s, e)));
      },
    ),

    // (vector-set! / vector-fill! / vector-copy! are doored above, grouped with the
    // other vector mutators; the non-mutating vector-copy above returns a fresh copy.)

    "vector-map": symbol.native`vector-map: apply proc across the vectors, collecting results into a new vector`(
      // proc is the fixed HEAD (`input`); the spread vectors are the variadic TAIL
      // (`inputRest`) — mirrors apply/for-each/string-map's own head/rest split. The rest
      // is z.vector() (this file's own vector-identity schema), not representation-blind.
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
      function (proc, ...vectors) {
        invariant(vectors.length > 0, "vector-map: expected at least one vector argument");
        const arrays = vectors.map((v) => asVector(v, "vector-map"));
        const minLen = Math.min(...arrays.map((a) => a.length));
        const result: MaybePromise<SchemeValue>[] = [];
        for (let i = 0; i < minLen; i++) {
          const elements = arrays.map((a) => a[i]);
          // Seam-routed: `proc` is a callable VALUE now, not a bare fn. `this` IS the whole
          // CallCtx dispatch built — thread it, not just `this.runCtx`.
          result.push(applyCallback(proc, elements, this));
        }
        // proc may be an async membrane callback → its results are JS Promises. Mirror
        // the list `map` (r7rs/lists.ts): if any slot is a promise, await them all so the
        // returned vector holds SETTLED values (not "[object Promise]") and provenance
        // is preserved. (errors-as-doors note: silent leak defeats boxing goal-b.)
        return maybeThen(settleAll(result), (resolved) =>
          withInputProvenance(this.runCtx, vectors, new AVector(resolved)),
        );
      },
    ),

    "vector-for-each": symbol.native`vector-for-each: apply proc across the vectors for effect`(
      // Same head/rest migration as vector-map above (callable head, z.vector() rest).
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
      function (proc, ...vectors) {
        invariant(vectors.length > 0, "vector-for-each: expected at least one vector argument");
        const arrays = vectors.map((v) => asVector(v, "vector-for-each"));
        const minLen = Math.min(...arrays.map((a) => a.length));
        const pending: Promise<unknown>[] = [];
        for (let i = 0; i < minLen; i++) {
          const elements = arrays.map((a) => a[i]);
          // `this` IS the whole CallCtx dispatch built — thread it, not just `this.runCtx`.
          const ret = applyCallback(proc, elements, this);
          if (is_promise(ret)) pending.push(ret);
        }
        // Await any async side effects before returning, so for-each does not complete
        // while promises are still outstanding. R7RS "unspecified" is theVoid on the
        // scheme face (was a bare JS undefined).
        if (pending.length > 0) return promise_all(pending).then(() => theVoid);
        return theVoid;
      },
    ),
  }),
});
