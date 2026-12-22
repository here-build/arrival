/**
 * List ops — the R7RS § 6.4 pairs-and-lists cluster: constructors, accessors,
 * mutators (doored), copy, and the search functions (memq/memv/assq/assv/
 * member/assoc). The c[ad]+r accessor family is intentionally NOT declared here
 * — those are served by a resolver, not this pack.
 *
 * Each op declares a SCHEME-IDENTITY zod contract (no codec, no runtime
 * validation — "zod for types purely") and an impl that receives Scheme values
 * as-is (bound as a first-class ANativeProcedure — capability.ts). List args are
 * typed `Pair | Nil` (the proper-list domain; the defensive improper-list
 * passthrough is robustness, not the declared domain), indices are the
 * `schemeNumber` tower, the searched object and copied/returned cells are
 * representation-blind (`z.schemeValue`), and the optional user comparator is the
 * types-only `z.custom` binary predicate.
 */
//
// This pack carries zero `symbol.define`/`symbol.defineSyntax` — every symbol is
// `symbol.native` or `symbol.sequence` (`map`), contract-authored per-define, plus
// the four `symbol.notImplemented` purity doors (`set-car!`/`set-cdr!`/`append!`/
// `list-set!`). Nothing here is FV-walked, so no `deps` edge is ever required OF
// this pack — it is instead a `deps` TARGET: `scheme/srfi-235` declares
// `deps: […, lists]`, so `base-packs.ts` positions `lists`/`polyglot` last in
// `BASE_PACKS` — the C3 linearization needs `lists` already resolved before
// `srfi-235` loads onto it.

import dedent from "dedent";
import type { RunContext } from "../../run/RunContext.js";
import { assertNotClojureAnonFnVector, type ACallable } from "../../values/primitives/ACallable.js";
import type { MaybePromise } from "../../types/utility.js";
import { APair } from "../../values/primitives/APair.js";
import { attachOffendingValue } from "../../errors.js";
import { asReceiver, exactly, freshBinding, provesArray, rustStdlibImpl, to_array } from "../pack-helpers.js";
import { ANil } from "../../values/primitives/ANil.js";
import { EnvCapability } from "../../common/capability.js";
import { call_function } from "../../eval/call-function.js";
import { maybeThen, settleAll } from "../../utils/promises.js";
import { tf } from "../../values/tagless-final.js";
import type { SchemeValue } from "../../values/types.js";
// TYPE-ONLY import of the compiler-facing Contract.emit surface (emit-rule.ts
// imports nothing back from this tree).
import type { EmitRule } from "../../emit/emit-rule.js";
import {
  ArrayLit,
  Arrow,
  Bin,
  Call,
  Index,
  Lit,
  Member,
  Method,
  Ref,
  Spread,
  type BinOp,
  type R,
} from "../../emit/residual-lite.js";

const listToArray = to_array("list->array");

// Multi-list `map` is a ZIP: corresponding elements, truncate to shortest.
function multiListMap(fn: ACallable, lists: readonly SchemeValue[], runCtx: RunContext): MaybePromise<SchemeValue> {
  if (lists.some((list) => list instanceof ANil)) return lists.find((list) => list instanceof ANil) as ANil;
  const arrays = lists.map((l) => listToArray(l));
  const len = Math.min(...arrays.map((a) => a.length));
  const results: MaybePromise<SchemeValue>[] = [];
  for (let i = 0; i < len; i++) {
    results.push(
      call_function(
        fn,
        arrays.map((a) => a[i]),
        { runCtx },
      ),
    );
  }
  return maybeThen(settleAll(results), (resolved) => APair.fromArray(runCtx, resolved));
}

// ════════════════════════════════════════════════════════════════════════════
// Contract.emit — cons / map / apply / length / list-ref
// Residual selection keys on ARGUMENT facts or arity (Law A), never result types
// or source syntax. Residual-lite constructors from emit/.
//
// Law A is not uniform:
//   cons — three-way gate on the TAIL's fact (provesArray / provesScalar / unknown)
//   map / apply — fact-blind; branch on ARITY (map) or lowered operator residual
//     tag (apply fold of +/*). Generic apply spreads the final list.
//   length / list-ref — provesArray: proven → direct property/index; unknown → shim.
// ════════════════════════════════════════════════════════════════════════════

// ── cons — representation collapse, three-way tail gate ────────────────────────────
// Lists/pairs/vectors lower to arrays, but list-tail and dotted-tail need DIFFERENT
// array literals: list tail → `[x, ...xs]` (spread); scalar tail → `[x, xs]` (no
// spread). Spreading a non-array throws ("not iterable") or char-explodes a string —
// the `(cons 'key value)` alist shape. Tail fact (`ctx.argFacts[1]`, Law A):
//   provesArray  → spread
//   provesScalar → 2-element literal
//   unknown      → runtime `cons` shim (Array.isArray at runtime)
// Unconditional spread on unknown reintroduces that crash.
/** Disjoint complement of provesArray: a scalar fact rules OUT array-shape. A mixed
 *  union (`string | number[]`) claims neither (∀-walk) and falls to the shim. */
const provesScalar = (f: { stringy?: true; numeric?: true; boolean?: true } | undefined): boolean =>
  f?.stringy === true || f?.numeric === true || f?.boolean === true;

const consEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [x, xs] = exactly(ctx, "cons", args, 2);
    const tail = ctx.argFacts[1];
    if (provesArray(tail)) return ArrayLit([x!, Spread(xs!)]);
    if (provesScalar(tail)) return ArrayLit([x!, xs!]);
    return Call(ctx.runtime("cons"), [x!, xs!]);
  },
};

// ── map — arity bridge, always sync-shaped (Law W) ──────────────────────────────────
// Single-list → Array.prototype.map; multi-list → index-zip arrow off lists[0].length.
// Async f is ASYNC-IFY's problem at the consuming edge, not this rule's.
const mapEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    if (args.length < 2)
      ctx.door(
        `\`map\` wants a function and at least one list, got ${args.length} argument${args.length === 1 ? "" : "s"}`,
      );
    const [f, ...lists] = args;
    if (lists.length === 1) return Method(lists[0]!, "map", [f!]);
    const el = freshBinding(ctx, "item");
    const idx = freshBinding(ctx, "i");
    const rest = lists.slice(1).map((l) => Index(l, Ref(idx)));
    return Method(lists[0]!, "map", [Arrow([el, idx], Call(f!, [Ref(el), ...rest]))]);
  },
};

// ── apply — fold / arity bridge ─────────────────────────────────────────────────────
// `(apply + xs)` → reduce with identity, recognized STRUCTURALLY on the already-
// lowered operator residual (`RuntimeRef("+")`). Law A forbids syntax/result peeks,
// not residual-plane recognition of the value in hand.
// Generic `(apply f a b xs)` → `f(a, b, ...xs)` (spread, not f.apply).
const FOLD_OPS: Readonly<Record<string, { readonly op: BinOp; readonly identity: number }>> = {
  "+": { op: "+", identity: 0 },
  "*": { op: "*", identity: 1 },
};

const applyEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    if (args.length < 2) ctx.door("`apply` wants a function and a trailing argument list");
    const f = args[0]!;
    const last = args.at(-1)!;
    if (args.length === 2 && f.t === "RuntimeRef") {
      const fold = FOLD_OPS[f.symbol];
      if (fold !== undefined) {
        const acc = freshBinding(ctx, "acc");
        const item = freshBinding(ctx, "item");
        return Method(last, "reduce", [Arrow([acc, item], Bin(fold.op, Ref(acc), Ref(item))), Lit(fold.identity)]);
      }
    }
    return Call(f, [...args.slice(1, -1), Spread(last)]);
  },
};

// ── length / list-ref — same provesArray gate as cons ───────────────────────────────
// Proven → direct `.length` / `[k]`; unknown → runtime shim (wider carrier domain).
// OOB (list-ref only, intentional): proven-array `xs[k]` OOB → JS undefined; interpreter
// spine walk throws. Fast path optimizes the value-producing case — same stance as
// quotient/modulo not replicating divide-by-zero throws.
const lengthEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [xs] = exactly(ctx, "length", args, 1);
    return provesArray(ctx.argFacts[0]) ? Member(xs!, "length") : Call(ctx.runtime("length"), [xs!]);
  },
};

const listRefEmitRule: EmitRule<R> = {
  call: (args, ctx) => {
    const [xs, k] = exactly(ctx, "list-ref", args, 2);
    return provesArray(ctx.argFacts[0]) ? Index(xs!, k!) : Call(ctx.runtime("list-ref"), [xs!, k!]);
  },
};

export default EnvCapability.define("scheme/lists", {
  symbols: (symbol, z) => ({
    // R7RS 6.10 — one list: operand's own tf(map); several: zip (multiListMap).
    map: symbol.sequence`map: fn over one list (its own term map — box discipline) or a zip over several`(
      // HEAD = fn; TAIL = sequences answering tf(map) (Pair/Nil/Vector) → z.schemeValue,
      // not pair|nil. Output z.schemeValue (SchemeValue | Promise, no raw-primitive leak).
      {
        input: z.tuple([z.lambda({ parallelizing: true })], z.schemeValue),
        output: [z.pipe(z.schemeValue)],
        effectful: false,
        type: dedent`
          {
            <T, B>(f: (x: T) => B, xs: List<T>): List<B>;
            <T, B>(f: (x: T) => B, xs: readonly T[]): readonly B[];
            <A, B, R>(f: (a: A, b: B) => R, as: List<A>, bs: List<B>): List<R>;
            <A, B, R>(f: (a: A, b: B) => R, as: readonly A[], bs: readonly B[]): readonly R[];
            <A, B, C, R>(f: (a: A, b: B, c: C) => R, as: List<A>, bs: List<B>, cs: List<C>): List<R>;
            <A, B, C, R>(f: (a: A, b: B, c: C) => R, as: readonly A[], bs: readonly B[], cs: readonly C[]): readonly R[];
          }
        `,
        emit: mapEmitRule,
      },
      (args, runCtx) => {
        const [fn, ...lists] = args;
        assertNotClojureAnonFnVector(fn);
        if (lists.length === 1) {
          const seq = lists[0];
          const m = asReceiver(seq)?.[tf("map")];
          if (m === undefined) {
            // Same taught error as requireTerm (whose untyped return would need a cast).
            throw attachOffendingValue(
              new TypeError(`map: the ${typeof seq} operand does not support map (no ${tf("map")}).`),
              seq,
            );
          }
          return m.call(seq, fn, runCtx);
        }
        return multiListMap(fn, lists, runCtx);
      },
    ),
    // R7RS 6.4 — for-each: map for side effects, unspecified result.
    "for-each": symbol.native`for-each: apply fn to corresponding elements of one or more lists, for side effects`(
      // fn = fixed HEAD; lists = variadic TAIL (list-only, not map's z.schemeValue).
      // Output UNSPECIFIED → empty output tuple (void).
      {
        input: [z.lambda({ parallelizing: true })],
        inputRest: z.listAlike,
        output: [],
        effectful: false,
        type: dedent`
          {
            <T>(f: (x: T) => unknown, xs: List<T>): void;
            <A, B>(f: (a: A, b: B) => unknown, as: List<A>, bs: List<B>): void;
            <A, B, C>(f: (a: A, b: B, c: C) => unknown, as: List<A>, bs: List<B>, cs: List<C>): void;
          }
        `,
      },
      rustStdlibImpl("for-each"),
    ),
    // R7RS 6.4
    cons: symbol.native`cons: a pair (car . cdr) — the fundamental list constructor`(
      {
        input: [z.schemeValue, z.schemeValue],
        output: [z.pipe(z.pair)],
        effectful: false,
        type: dedent`
          {
            <H, T>(h: H, t: List<T>): List<H | T>;
            <H, T>(h: H, t: T): Tuple<H, T>;
          }
        `,
        emit: consEmitRule,
      },
      rustStdlibImpl("cons"),
    ),

    // R7RS 6.4 — constructor; stamps provenance on the produced head only.
    list: symbol.native`list: a proper list of its arguments`(
      {
        input: z.array(z.schemeValue),
        output: [z.pipe(z.schemeValue)],
        effectful: false,
        type: dedent`
          {
            <T>(...xs: T[]): List<T>;
          }
        `,
      },
      rustStdlibImpl("list"),
    ),

    // ── PURITY DOORS — pair/list mutators omitted (R7RS §6.4) ──────────────────
    // Values are frozen; a write would falsify construction-site provenance.
    "set-car!": symbol.notImplemented`set-car!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (cons / list)`,
    "set-cdr!": symbol.notImplemented`set-cdr!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (cons / list)`,
    "append!": symbol.notImplemented`append!: every value is frozen by design — mutating it after construction would falsify the provenance lineage it carries; construct a new value instead (append, which builds a fresh list)`,

    // R7RS 6.4 — settled AExact/AInexact (z.schemeNumber), never a speculative carrier.
    length: symbol.native`length: the number of elements in a proper list (or any .length carrier)`(
      {
        input: [z.schemeValue],
        output: [z.pipe(z.schemeNumber)],
        effectful: false,
        type: dedent`
          {
            (xs: List<unknown> | readonly unknown[] | string): number;
          }
        `,
        emit: lengthEmitRule,
      },
      rustStdlibImpl("length"),
    ),

    apply: symbol.native`apply: call fn with the leading args prepended to the final list argument`(
      // R7RS §6.10: (apply proc arg₁ … argₙ arg-list). HEAD = callable; TAIL = leading
      // args + final list to splice.
      {
        input: [z.lambda({})],
        inputRest: z.schemeValue,
        output: [z.pipe(z.schemeValue)],
        effectful: false,
        type: dedent`
          {
            <R>(proc: () => R, args: List<never>): R;
            <A, R>(proc: (a: A) => R, args: List<A>): R;
            <A, B, R>(proc: (a: A, b: B) => R, a: A, args: List<B>): R;
            <A, R>(proc: (...args: A[]) => R, ...argsThenList: [...A[], List<A>]): R;
          }
        `,
        emit: applyEmitRule,
      },
      rustStdlibImpl("apply"),
    ),

    "make-list": symbol.native`make-list: build a list of k copies of fill (default #f)`(
      // Constructor always yields proper list → pair|nil, not open schemeValue.
      {
        input: [z.schemeNumber, z.schemeValue.optional()],
        output: [z.pipe(z.union([z.pair, z.nil]))],
        effectful: false,
        type: dedent`
          {
            <T>(k: number, fill?: T): List<T>;
          }
        `,
      },
      rustStdlibImpl("make-list"),
    ),

    "list-tail": symbol.native`list-tail: the sublist obtained by dropping the first k elements`(
      // z.schemeValue: walked-to position may be an improper list's dangling tail.
      {
        input: [z.listAlike, z.schemeNumber],
        output: [z.pipe(z.schemeValue)],
        effectful: false,
        type: dedent`
          {
            <T>(xs: List<T>, k: number): List<T>;
          }
        `,
      },
      rustStdlibImpl("list-tail"),
    ),

    "list-ref": symbol.native`list-ref: the element at index k`(
      {
        input: [z.listAlike, z.schemeNumber],
        output: [z.pipe(z.schemeValue)],
        effectful: false,
        type: dedent`
          {
            <T>(xs: List<T>, k: number): T;
          }
        `,
        emit: listRefEmitRule,
      },
      rustStdlibImpl("list-ref"),
    ),

    // Purity door — in-place spine write falsifies construction-site provenance.
    "list-set!": symbol.notImplemented`list-set!: every value is frozen by design — mutating a list in place would falsify the provenance lineage its spine carries; build the updated list instead (e.g. (append (list-head lst k) (list obj) (list-tail lst (+ k 1))))`,

    "list-copy": symbol.native`list-copy: a fresh copy of the list spine (R7RS freshness)`(
      // z.schemeValue: tolerates improper list (dangling tail returned as-is).
      {
        input: [z.listAlike],
        output: [z.pipe(z.schemeValue)],
        effectful: false,
        type: dedent`
          {
            <T>(xs: List<T>): List<T>;
          }
        `,
      },
      rustStdlibImpl("list-copy"),
    ),

    // R7RS 6.4 search — match arm ∪ z.booleanFalse (no-match sentinel), never match alone.
    memq: symbol.native`memq: first sublist whose car is eq? to obj, else #f`(
      {
        input: [z.schemeValue, z.listAlike],
        output: [z.pipe(z.union([z.pair, z.booleanFalse]))],
        effectful: false,
        type: dedent`
          {
            <T>(obj: T, list: List<T>): List<T> | false;
          }
        `,
      },
      rustStdlibImpl("memq"),
    ),

    memv: symbol.native`memv: first sublist whose car is eqv? to obj, else #f`(
      {
        input: [z.schemeValue, z.listAlike],
        output: [z.pipe(z.union([z.schemeValue, z.booleanFalse]))],
        effectful: false,
        type: dedent`
          {
            <T>(obj: T, list: List<T>): List<T> | false;
          }
        `,
      },
      rustStdlibImpl("memv"),
    ),

    assq: symbol.native`assq: first alist entry whose car is eq? to obj, else #f`(
      {
        input: [z.schemeValue, z.listAlike],
        output: [z.pipe(z.union([z.schemeValue, z.booleanFalse]))],
        effectful: false,
        type: dedent`
          {
            <K, V>(obj: K, alist: List<[K, V]>): [K, V] | false;
          }
        `,
      },
      rustStdlibImpl("assq"),
    ),

    assv: symbol.native`assv: first alist entry whose car is eqv? to obj, else #f`(
      {
        input: [z.schemeValue, z.listAlike],
        output: [z.pipe(z.union([z.schemeValue, z.booleanFalse]))],
        effectful: false,
        type: dedent`
          {
            <K, V>(obj: K, alist: List<[K, V]>): [K, V] | false;
          }
        `,
      },
      rustStdlibImpl("assv"),
    ),

    // equal?-grade search. compare returns unknown (boxed SchemeBool) → is_false, not raw boolean.
    member: symbol.native`member: first sublist whose car is equal? to obj (or per compare), else #f`(
      {
        input: [z.schemeValue, z.listAlike, z.lambda({}).optional()],
        output: [z.pipe(z.union([z.schemeValue, z.booleanFalse]))],
        effectful: false,
        type: dedent`
          {
            <T>(obj: T, list: List<T>): List<T> | false;
            <T>(obj: T, list: List<T>, compare: (a: T, b: T) => unknown): List<T> | false;
          }
        `,
      },
      rustStdlibImpl("member"),
    ),

    // R7RS §6.4 structural-equality member of the assq/assv/assoc trio.
    assoc: symbol.native`assoc: first alist entry whose car is equal? to obj (or per compare), else #f`(
      {
        input: [z.schemeValue, z.listAlike, z.lambda({}).optional()],
        output: [z.pipe(z.union([z.schemeValue, z.booleanFalse]))],
        effectful: false,
        type: dedent`
          {
            <K, V>(obj: K, alist: List<[K, V]>): [K, V] | false;
            <K, V>(obj: K, alist: List<[K, V]>, compare: (a: K, b: K) => unknown): [K, V] | false;
          }
        `,
      },
      rustStdlibImpl("assoc"),
    ),

    append: symbol.native`append: a fresh list splicing all argument lists (R7RS, last arg may be improper)`(
      {
        input: z.array(z.schemeValue),
        output: [z.pipe(z.schemeValue)],
        effectful: false,
        type: dedent`
          {
            <T>(...lists: List<T>[]): List<T>;
            <T, U>(...lists: [...List<T>[], U]): List<T> | U;
          }
        `,
      },
      rustStdlibImpl("append"),
    ),

    reverse: symbol.native`reverse: the list reversed`(
      // pair|nil only — no raw-array branch.
      {
        input: [z.listAlike],
        output: [z.pipe(z.schemeValue)],
        effectful: false,
        type: dedent`
          {
            <T>(xs: List<T>): List<T>;
          }
        `,
      },
      rustStdlibImpl("reverse"),
    ),
    // `nth` (index-first, array|pair) is Clojure — scheme/polyglot-clojure, not R7RS.
    // R7RS indexed access is `list-ref` (list first).
  }),
});
