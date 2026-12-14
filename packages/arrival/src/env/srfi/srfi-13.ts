// SRFI-13 — string library completion. Sole definition site (base-packs via allSrfi).
//
// Completes the grain scheme/strings starts (case trio + R7RS string core):
// string-contains / string-contains?, predicates, slices, trim/pad, index/count,
// join/tokenize, plus SRFI-152 string-split (most-reached missing name).
// implement-or-door for the rest.
//
// Scope vs full SRFI-13:
//   • criteria = CHAR or 1-arg PREDICATE (no char-sets; SRFI-14 doored in srfi-stubs)
//   • no optional start/end (slice with substring first)
//   • remaining official exports doored here; R7RS mutators doored in scheme/strings
//
// deferred: z.list(z.string) — join/tokenize/split carry author-asserted type: over
// z.schemeValue until scheme-zod grows element-typed lists.
//
// Provenance: derived counts stamp withInputProvenance; join deep-unions via
// taintString(collapseProvenance); split/tokenize taint each piece from the source.

import invariant from "tiny-invariant";
import dedent from "dedent";
import { type } from "../../membrane/typecheck.js";
import { ACallable, applyCallback } from "../../values/primitives/ACallable.js";
import type { CallCtx } from "../../run/CallCtx.js";
import type { MaybePromise } from "../../types/utility.js";
import type { Impl } from "../../common/symbols/_bake.js";
import type * as Z from "../../common/scheme-zod/index.js";
import type { ZodOptional } from "zod";
import { EnvCapability } from "../../common/capability.js";
import {
  assertAllocatable,
  charValue,
  schemeBool,
  stringValue,
  toIndex,
  withInputProvenance,
} from "../../values/op-helpers.js";
import { collapseProvenance, taintString } from "../../provenance/provenance-collapse.js";
import { AString } from "../../values/primitives/AString.js";
import { AExact } from "../../values/primitives/AExact.js";
import { APair } from "../../values/primitives/APair.js";
import { nil } from "../../values/primitives/ANil.js";
import { ACharacter } from "../../values/primitives/ACharacter.js";
import { is_callable_value, is_false, is_promise } from "../../values/value-guards.js";
import type { ABool } from "../../values/primitives/ABool.js";
import { maybeThen, settleAll } from "../../utils/promises.js";
import { attachOffendingValue } from "../../errors.js";
import { to_array } from "../pack-helpers.js";

// ── implement-or-door inventory (official SRFI-13 names not live in this pack) ─
// R7RS peers (scheme/strings) cover string?/make-string/string/length/ref/append/
// list conversion/copy/map/for-each/upcase/downcase + mutator doors.
const PURITY =
  "every value is frozen by design — mutating a string after construction would falsify the provenance lineage it carries; construct a new string instead";
const SHARED =
  "shared-text substrings are not part of this sandbox — strings are independent values; use string-copy / substring / string-append / string-concatenate pure twins";
const START_END =
  "optional start/end parse helpers are omitted — arrival's SRFI-13 ops take whole strings; slice first with substring / string-copy";
const KMP = "low-level KMP search machinery is not shipped; use string-contains / string-index";
const CMP =
  "SRFI-13 comparison names without ? are not bound — use R7RS string=? / string<? / string-ci=? family (scheme/strings + equality)";
// SUBSET doors (string-every/any/fold/replace/titlecase, ...) cover small pure functions that
// could trivially be live. Which of them ship is polyglot by observation, not SRFI-13
// completeness: arrival is a full R7RS sandbox that behaves like what models expect Scheme to
// be, so a verb ships when models reach for it across dialects and doors with a redirect
// to the live primitives when they do not.
const SUBSET =
  "not in the shipped SRFI-13 pure subset (no char-sets, no start/end, agent grain); compose from string->list / filter / list->string / substring / string-append or the live SRFI-13 verbs";

const DOORS = {
  // purity — SRFI-13-only mutators (R7RS string-set!/fill!/copy! already in scheme/strings)
  "string-reverse!": `${PURITY}; use string-reverse`,
  "string-titlecase!": `${PURITY}; use string-titlecase once live, or pure case maps`,
  "string-upcase!": `${PURITY}; use string-upcase`,
  "string-downcase!": `${PURITY}; use string-downcase`,
  "string-map!": `${PURITY}; use string-map`,
  "string-xcopy!": `${PURITY}; use xsubstring / substring + string-append`,

  // shared storage
  "substring/shared": SHARED,
  "string-concatenate/shared": SHARED,
  "string-append/shared": SHARED,
  "string-concatenate-reverse/shared": SHARED,

  // start/end parse internals
  "string-parse-start+end": START_END,
  "string-parse-final-start+end": START_END,
  "let-string-start+end": START_END,
  "check-substring-spec": START_END,
  "substring-spec-ok?": START_END,

  // KMP internals
  "make-kmp-restart-vector": KMP,
  "kmp-step": KMP,
  "string-kmp-partial-search": KMP,

  // SRFI comparison names (R7RS uses string=? etc.)
  "string-compare": "multi-return / continuation-style compare is doored; use string=? / string<? / string-ci=?",
  "string-compare-ci": "multi-return / continuation-style ci-compare is doored; use string-ci=? / string-ci<?",
  "string<>": CMP,
  "string=": CMP,
  "string<": CMP,
  "string>": CMP,
  "string<=": CMP,
  "string>=": CMP,
  "string-ci<>": CMP,
  "string-ci=": CMP,
  "string-ci<": CMP,
  "string-ci>": CMP,
  "string-ci<=": CMP,
  "string-ci>=": CMP,
  "string-hash": "string hash keys not shipped; use an explicit key / dict path, not a hash of the text",
  "string-hash-ci": "string hash keys not shipped; use an explicit key / dict path",

  // pure not-yet-in-subset (compositional redirects where cheap)
  "string-every": SUBSET,
  "string-any": SUBSET,
  "string-tabulate": SUBSET,
  "reverse-list->string": `${SUBSET}; or (list->string (reverse chars))`,
  "string-index-right": SUBSET,
  "string-skip": SUBSET,
  "string-skip-right": SUBSET,
  "string-contains-ci": `${SUBSET}; or lowercase both sides then string-contains`,
  "string-prefix-length": SUBSET,
  "string-suffix-length": SUBSET,
  "string-prefix-length-ci": SUBSET,
  "string-suffix-length-ci": SUBSET,
  "string-prefix-ci?": `${SUBSET}; or string-prefix? after foldcase`,
  "string-suffix-ci?": `${SUBSET}; or string-suffix? after foldcase`,
  "string-titlecase": SUBSET,
  "string-concatenate": `${SUBSET}; or (apply string-append list-of-strings)`,
  "string-concatenate-reverse": `${SUBSET}; or concatenate of reverse`,
  "string-fold": SUBSET,
  "string-fold-right": SUBSET,
  "string-unfold": SUBSET,
  "string-unfold-right": SUBSET,
  "string-for-each-index": SUBSET,
  xsubstring: SUBSET,
  "string-replace": SUBSET,
  "string-filter":
    "build compositionally: (list->string (filter pred (string->list s))) using filter (SRFI-1), string->list and list->string (R7RS)",
  "string-delete":
    "build compositionally: (list->string (remove pred (string->list s))) using remove (SRFI-1), string->list and list->string (R7RS)",
} as const satisfies Record<string, string>;

// ── criterion machinery ──────────────────────────────────────────────────────
// SRFI-13 criteria: we honestly support a CHAR (equality) or a ONE-ARG PREDICATE
// (a scheme callable, invoked exactly the way srfi-1's `find` invokes its matcher —
// truthiness is R7RS: only `#f` is false, so `'()` and `0` count as a match — and an
// async membrane callback is awaited).
// SRFI-13 char-sets are NOT supported (no charset type here).

const isWhitespace = (c: string): boolean => /\s/u.test(c);

function validateCriterion(name: string, criterion: unknown): asserts criterion is ACallable {
  if (!(criterion instanceof ACharacter) && !is_callable_value(criterion)) {
    throw attachOffendingValue(
      new TypeError(`${name}: criterion must be a character or a one-argument procedure, got ${type(criterion)}`),
      criterion,
    );
  }
}

/** Per-character match flags for a criterion; a promise when the predicate is async. */
function criterionFlags(criterion: ACallable, chars: readonly string[], callCtx: CallCtx) {
  if (criterion instanceof ACharacter) {
    const ch = charValue(criterion);
    return chars.map((c) => c === ch);
  }
  // Seam-routed: the criterion predicate is a callable VALUE (membrane-boxed), not a bare fn.
  const results = chars.map((c) => applyCallback(criterion, [new ACharacter(c)], callCtx));
  // pred may be an async membrane callback → await before deciding (see string-map).
  // R7RS: only #f is false.
  return maybeThen(settleAll(results), (rs) => rs.map((v) => !is_false(v)));
}

/** Harvest image of the trim trio. Zod `z.lambda.optional()` prints as a required
 *  lambda (`schema-to-ts` paramList does not emit `?`; lambda is not a char). Same
 *  char|pred union as string-index/count; optional because the default is
 *  whitespace. A char's TS image is `string`. */
const TRIM_TYPE = dedent`
  {
    (s: string, criterion?: string | ((c: string) => unknown)): string;
  }
`;

/** Shared body of the trim trio — `side` picks which end(s) shed matching chars.
 * Typed by the trio's shared contract. A `function` (not an arrow): dispatch delivers
 * the live ctx via `this`, threaded into `criterionFlags` (a user predicate must
 * observe the run's real ctx) and into the result mint below. */
function trimImpl(
  name: string,
  side: "both" | "left" | "right",
): Impl<[typeof Z.string, ZodOptional<ReturnType<typeof Z.lambda>>], [typeof Z.string], undefined, "scheme"> {
  return function (str, criterion) {
    if (criterion !== undefined) {
      validateCriterion(name, criterion);
    }
    const chars = [...stringValue(str)];
    // Default criterion: whitespace (SRFI-13's char-set:whitespace, sans charsets).
    const flags = criterion === undefined ? chars.map(isWhitespace) : criterionFlags(criterion, chars, this);
    return maybeThen(flags, (f) => {
      let start = 0;
      let end = chars.length;
      if (side !== "right") while (start < end && f[start]) start++;
      if (side !== "left") while (end > start && f[end - 1]) end--;
      // A trim is a slice — same lineage rule as string-copy (the criterion shapes
      // the slice, but a char criterion is still a value input; include it).
      return withInputProvenance(
        this.runCtx,
        criterion === undefined ? [str] : [str, criterion],
        new AString(chars.slice(start, end).join("")),
      );
    });
  };
}

/** Shared body of take/drop and their -right twins — n out of range is an error (SRFI-13).
 * Typed by their shared contract; a `function` for the dispatch `this`, as `trimImpl`. */
function sliceImpl(
  name: string,
  pick: (chars: string[], k: number) => string[],
): Impl<[typeof Z.string, typeof Z.schemeNumber], [typeof Z.string], undefined, "scheme"> {
  return function (str, n) {
    const chars = [...stringValue(str)];
    const k = toIndex(n);
    invariant(
      Number.isInteger(k) && k >= 0 && k <= chars.length,
      `${name}: index ${k} out of range for a string of length ${chars.length}`,
    );
    // A slice — same lineage rule as string-copy (n shapes the slice, no meaning of its own).
    return withInputProvenance(this.runCtx, [str], new AString(pick(chars, k).join("")));
  };
}

/** The target length of a pad op — a non-negative integer, else a taught error
 *  (`(string-pad "abc" 2.5)` must not silently answer "abc"). */
function padLength(name: string, len: unknown): number {
  const k = toIndex(len);
  if (!Number.isInteger(k) || k < 0) {
    throw attachOffendingValue(new RangeError(`${name}: length must be a non-negative integer, got ${k}`), len);
  }
  return k;
}

/** A Scheme string (or host string) element, else a taught error — `stringValue`
 *  would silently stringify a number. */
function requireString(name: string, v: unknown, what: string): string {
  if (v instanceof AString || typeof v === "string") return stringValue(v);
  throw attachOffendingValue(new TypeError(`${name}: ${what} must be a string, got ${type(v)}`), v);
}

/** Resolves SRFI-13 optional `[start1 [end1 [start2 [end2]]]]` code-point bounds for substring search. */
function searchSubstringIndex(
  name: string,
  str: unknown,
  sub: unknown,
  rawStart1?: unknown,
  rawEnd1?: unknown,
  rawStart2?: unknown,
  rawEnd2?: unknown,
): number | false {
  const chars1 = [...stringValue(str)];
  const chars2 = [...stringValue(sub)];
  const start1 = rawStart1 === undefined ? 0 : toIndex(rawStart1);
  const end1 = rawEnd1 === undefined ? chars1.length : toIndex(rawEnd1);
  const start2 = rawStart2 === undefined ? 0 : toIndex(rawStart2);
  const end2 = rawEnd2 === undefined ? chars2.length : toIndex(rawEnd2);

  if (!Number.isInteger(start1) || !Number.isInteger(end1) || start1 < 0 || start1 > end1 || end1 > chars1.length) {
    throw attachOffendingValue(
      new RangeError(`${name}: bounds [${start1}, ${end1}] out of range for string of length ${chars1.length}`),
      rawStart1 !== undefined && (!Number.isInteger(start1) || start1 < 0 || start1 > chars1.length)
        ? rawStart1
        : rawEnd1,
    );
  }
  if (!Number.isInteger(start2) || !Number.isInteger(end2) || start2 < 0 || start2 > end2 || end2 > chars2.length) {
    throw attachOffendingValue(
      new RangeError(`${name}: pattern bounds [${start2}, ${end2}] out of range for string of length ${chars2.length}`),
      rawStart2 !== undefined && (!Number.isInteger(start2) || start2 < 0 || start2 > chars2.length)
        ? rawStart2
        : rawEnd2,
    );
  }

  const haystack = start1 === 0 && end1 === chars1.length ? stringValue(str) : chars1.slice(start1, end1).join("");
  const needle = start2 === 0 && end2 === chars2.length ? stringValue(sub) : chars2.slice(start2, end2).join("");
  const i = haystack.indexOf(needle);
  if (i === -1) return false;
  // `indexOf` counts UTF-16 units; string-length / string-ref / string-index count
  // code points — convert so the answer indexes the same way they do.
  return start1 + [...haystack.slice(0, i)].length;
}

export default EnvCapability.define("scheme/srfi-13", {
  symbols: (symbol, z) => ({
    "string-null?": symbol.native`string-null?: #t iff the string is empty (SRFI-13)`(
      { input: [z.string], output: [z.pipe(z.boolean)], effectful: false },
      function (str) {
        return withInputProvenance(this.runCtx, [str], schemeBool(stringValue(str).length === 0));
      },
    ),

    // SRFI-13 argument order: the AFFIX comes first — (string-prefix? prefix s).
    "string-prefix?": symbol.native`string-prefix?: #t iff s starts with prefix — (string-prefix? prefix s) (SRFI-13)`(
      { input: [z.string, z.string], output: [z.pipe(z.boolean)], effectful: false },
      function (prefix, str) {
        return withInputProvenance(
          this.runCtx,
          [prefix, str],
          schemeBool(stringValue(str).startsWith(stringValue(prefix))),
        );
      },
    ),

    "string-suffix?": symbol.native`string-suffix?: #t iff s ends with suffix — (string-suffix? suffix s) (SRFI-13)`(
      { input: [z.string, z.string], output: [z.pipe(z.boolean)], effectful: false },
      function (suffix, str) {
        return withInputProvenance(
          this.runCtx,
          [suffix, str],
          schemeBool(stringValue(str).endsWith(stringValue(suffix))),
        );
      },
    ),

    // Index-or-#f, like string-contains (#f is the ONLY false value — index 0 is truthy).
    "string-index":
      symbol.native`string-index: index of the first char matching a char or one-arg predicate, or #f (SRFI-13; no charsets)`(
        {
          input: [z.string, z.union([z.char, z.lambda({})])],
          output: [z.pipe(z.union([z.exact, z.boolean]))],
          effectful: false,
          type: dedent`
          {
            (s: string, criterion: string | ((c: string) => unknown)): number | false;
          }
        `,
        },
        function (str, criterion) {
          validateCriterion("string-index", criterion);
          const chars = [...stringValue(str)];
          if (criterion instanceof ACharacter) {
            const i = chars.indexOf(charValue(criterion));
            return withInputProvenance(this.runCtx, [str, criterion], i === -1 ? schemeBool(false) : new AExact(i));
          }
          const step = (idx: number): MaybePromise<ABool | AExact> => {
            while (idx < chars.length) {
              const i = idx;
              const res = applyCallback(criterion, [new ACharacter(chars[i])], this);
              if (is_promise(res)) {
                return res.then((v) =>
                  is_false(v) ? step(i + 1) : withInputProvenance(this.runCtx, [str, criterion], new AExact(i)),
                );
              }
              if (!is_false(res)) {
                return withInputProvenance(this.runCtx, [str, criterion], new AExact(i));
              }
              idx++;
            }
            return withInputProvenance(this.runCtx, [str, criterion], schemeBool(false));
          };
          return step(0);
        },
      ),

    "string-count":
      symbol.native`string-count: how many chars match a char or one-arg predicate (SRFI-13; no charsets)`(
        {
          input: [z.string, z.union([z.char, z.lambda({})])],
          output: [z.pipe(z.exact)],
          effectful: false,
          type: dedent`
          {
            (s: string, criterion: string | ((c: string) => unknown)): number;
          }
        `,
        },
        function (str, criterion) {
          validateCriterion("string-count", criterion);
          const chars = [...stringValue(str)];
          return maybeThen(criterionFlags(criterion, chars, this), (f) => {
            const n = f.reduce((acc, hit) => acc + (hit ? 1 : 0), 0);
            return withInputProvenance(this.runCtx, [str, criterion], new AExact(n));
          });
        },
      ),

    "string-take":
      symbol.native`string-take: the first n characters of the string; n out of range is an error (SRFI-13)`(
        {
          input: [z.string, z.schemeNumber],
          output: [z.pipe(z.string)],
          effectful: false,
          type: dedent`
          {
            (s: string, n: number): string;
          }
        `,
        },
        sliceImpl("string-take", (chars, k) => chars.slice(0, k)),
      ),

    "string-drop":
      symbol.native`string-drop: the string without its first n characters; n out of range is an error (SRFI-13)`(
        {
          input: [z.string, z.schemeNumber],
          output: [z.pipe(z.string)],
          effectful: false,
          type: dedent`
          {
            (s: string, n: number): string;
          }
        `,
        },
        sliceImpl("string-drop", (chars, k) => chars.slice(k)),
      ),

    "string-take-right":
      symbol.native`string-take-right: the last n characters of the string; n out of range is an error (SRFI-13)`(
        {
          input: [z.string, z.schemeNumber],
          output: [z.pipe(z.string)],
          effectful: false,
          type: dedent`
          {
            (s: string, n: number): string;
          }
        `,
        },
        sliceImpl("string-take-right", (chars, k) => chars.slice(chars.length - k)),
      ),

    "string-drop-right":
      symbol.native`string-drop-right: the string without its last n characters; n out of range is an error (SRFI-13)`(
        {
          input: [z.string, z.schemeNumber],
          output: [z.pipe(z.string)],
          effectful: false,
          type: dedent`
          {
            (s: string, n: number): string;
          }
        `,
        },
        sliceImpl("string-drop-right", (chars, k) => chars.slice(0, chars.length - k)),
      ),

    // Official SRFI-13: string-trim = LEFT only; string-trim-both = both ends.
    // string-trim-left is a non-index synonym of official left trim (compat).
    "string-trim":
      symbol.native`string-trim: the left end shed of whitespace, or of chars matching a char/one-arg predicate (SRFI-13; no charsets)`(
        { input: [z.string, z.lambda({}).optional()], output: [z.pipe(z.string)], effectful: false, type: TRIM_TYPE },
        trimImpl("string-trim", "left"),
      ),

    "string-trim-both":
      symbol.native`string-trim-both: both ends shed of whitespace, or of chars matching a char/one-arg predicate (SRFI-13; no charsets)`(
        { input: [z.string, z.lambda({}).optional()], output: [z.pipe(z.string)], effectful: false, type: TRIM_TYPE },
        trimImpl("string-trim-both", "both"),
      ),

    "string-trim-left": symbol.alias`string-trim`,

    "string-trim-right":
      symbol.native`string-trim-right: the right end shed of whitespace, or of chars matching a char/one-arg predicate (SRFI-13; no charsets)`(
        { input: [z.string, z.lambda({}).optional()], output: [z.pipe(z.string)], effectful: false, type: TRIM_TYPE },
        trimImpl("string-trim-right", "right"),
      ),

    // SRFI-13 pads to EXACTLY len: `string-pad` right-justifies (pads on the left,
    // TRUNCATES from the left when too long — keeps the string's tail);
    // `string-pad-right` left-justifies (pads/truncates on the right).
    "string-pad":
      symbol.native`string-pad: right-justified to exactly len — pads on the left with char (default space), truncates from the left when too long (SRFI-13)`(
        { input: [z.string, z.schemeNumber, z.char.optional()], output: [z.pipe(z.string)], effectful: false },
        function (str, len, char) {
          const chars = [...stringValue(str)];
          const k = padLength("string-pad", len);
          // O(1) cap check BEFORE `.repeat` allocates — see assertAllocatable.
          assertAllocatable(k, "string-pad");
          const fill = char === undefined ? " " : charValue(char);
          const text =
            chars.length >= k ? chars.slice(chars.length - k).join("") : fill.repeat(k - chars.length) + chars.join("");
          // Like make-string: a present fill char contributes lineage; the length shapes only.
          return withInputProvenance(this.runCtx, char === undefined ? [str] : [str, char], new AString(text));
        },
      ),

    "string-pad-right":
      symbol.native`string-pad-right: left-justified to exactly len — pads on the right with char (default space), truncates on the right when too long (SRFI-13)`(
        { input: [z.string, z.schemeNumber, z.char.optional()], output: [z.pipe(z.string)], effectful: false },
        function (str, len, char) {
          const chars = [...stringValue(str)];
          const k = padLength("string-pad-right", len);
          assertAllocatable(k, "string-pad-right");
          const fill = char === undefined ? " " : charValue(char);
          const text = chars.length >= k ? chars.slice(0, k).join("") : chars.join("") + fill.repeat(k - chars.length);
          return withInputProvenance(this.runCtx, char === undefined ? [str] : [str, char], new AString(text));
        },
      ),

    "string-reverse": symbol.native`string-reverse: a reversed copy of the string (SRFI-13)`(
      { input: [z.string], output: [z.pipe(z.string)], effectful: false },
      function (str) {
        return withInputProvenance(this.runCtx, [str], new AString([...stringValue(str)].toReversed().join("")));
      },
    ),

    // Substring search (SRFI-13). Index-or-#f: #f is the ONLY false value in Scheme,
    // so index 0 is truthy and `(if (string-contains h n) …)` reads naturally.
    // Supports optional SRFI-13 `[start1 [end1 [start2 [end2]]]]` code-point bounds.
    // `string-contains?` is the boolean-predicate twin. Both stamp the lineage of
    // the strings they searched.
    "string-contains":
      symbol.native`string-contains: index of the first occurrence of sub in str (optional start1 end1 start2 end2), or #f (SRFI-13)`(
        {
          input: [
            z.string,
            z.string,
            z.schemeNumber.optional(),
            z.schemeNumber.optional(),
            z.schemeNumber.optional(),
            z.schemeNumber.optional(),
          ],
          output: [z.pipe(z.union([z.exact, z.boolean]))],
          effectful: false,
        },
        function (str, sub, start1, end1, start2, end2) {
          const found = searchSubstringIndex("string-contains", str, sub, start1, end1, start2, end2);
          return withInputProvenance(
            this.runCtx,
            [str, sub],
            found === false ? schemeBool(false) : new AExact(found),
          );
        },
      ),

    "string-contains?":
      symbol.native`string-contains?: #t iff str contains sub (optional start1 end1 start2 end2) (SRFI-13)`(
        {
          input: [
            z.string,
            z.string,
            z.schemeNumber.optional(),
            z.schemeNumber.optional(),
            z.schemeNumber.optional(),
            z.schemeNumber.optional(),
          ],
          output: [z.pipe(z.boolean)],
          effectful: false,
        },
        function (str, sub, start1, end1, start2, end2) {
          const found = searchSubstringIndex("string-contains?", str, sub, start1, end1, start2, end2);
          return withInputProvenance(this.runCtx, [str, sub], schemeBool(found !== false));
        },
      ),

    "string-join":
      symbol.native`string-join: the list of strings folded to one with a delimiter (default single space) (SRFI-13)`(
        {
          input: [z.listAlike, z.string.optional()],
          output: [z.pipe(z.union([z.string, z.string]))],
          effectful: false,
          // scheme-zod has no element-typed list schema, so the list input is `z.schemeValue` (→ `unknown`)
          // and the output union images to the redundant `string | string`. Author-assert what the
          // impl proves by eye: it `to_array`s the input and typechecks each element is a string, and
          // folds to one string. `List<string>` (carriers.ts vocabulary) is the honest, informative image.
          type: "(list: List<string>, delimiter?: string) => string",
        },
        function (list, delimiter) {
          const parts = to_array("string-join")(list);
          const strs = parts.map((p, i) => requireString("string-join", p, `element ${i}`));
          const sep = delimiter === undefined ? " " : requireString("string-join", delimiter, "the delimiter");
          // Collapsing op: fold the list to one string, then re-stamp the DEEP union of
          // every element's lineage (+ the delimiter's) — see string-append.
          return taintString(strs.join(sep), collapseProvenance(list, delimiter));
        },
      ),

    // NOTE the inversion vs trim: tokenize's criterion selects TOKEN chars (what to
    // KEEP), trim's selects what to SHED. Default: maximal non-whitespace runs.
    "string-tokenize":
      symbol.native`string-tokenize: the list of maximal runs of token chars — default non-whitespace, or chars matching a char/one-arg predicate (SRFI-13; no charsets)`(
        {
          input: [z.string, z.lambda({}).optional()],
          output: [z.pipe(z.schemeValue)],
          effectful: false,
          // Output `z.schemeValue` images to `unknown`, but the impl `APair.fromArray`s the tokens — it
          // returns a proper list of token strings. Author-assert `List<string>`. criterion stays
          // `unknown` (a char OR a one-arg predicate — a char's `string` image would misread as "a
          // whole string"; the docstring teaches the domain). index/trim spell that slot as
          // `string | pred`; tokenize keeps unknown so a whole-string argument does not typecheck.
          type: "(str: string, criterion?: unknown) => List<string>",
        },
        function (str, criterion) {
          if (criterion !== undefined) {
            validateCriterion("string-tokenize", criterion);
          }
          const chars = [...stringValue(str)];
          const runCtx = this.runCtx;
          const flags =
            criterion === undefined ? chars.map((c) => !isWhitespace(c)) : criterionFlags(criterion, chars, this);
          return maybeThen(flags, (f) => {
            // Splitting op: each token is a fresh derived string — taint each with the
            // source's lineage so list elements stay grounded (cf. string-split below).
            const prov = collapseProvenance(str, criterion);
            // Empty-array start needs its element type spelled.
            const tokens: AString[] = [];
            let current = "";
            for (const [i, char] of chars.entries()) {
              if (f[i]) {
                current += char;
              } else if (current !== "") {
                tokens.push(taintString(current, prov));
                current = "";
              }
            }
            if (current !== "") tokens.push(taintString(current, prov));
            return APair.fromArray(runCtx, tokens);
          });
        },
      ),

    // SRFI-152 (NOT SRFI-13 — string-split is absent there); bound in this pack anyway
    // because it is the #1 symbol models reach for after seeing string-contains.
    //
    // DIALECT PRECEDENT: Gauche, Guile, and MIT/GNU Scheme all accept a single
    // CHARACTER delimiter here (`(string-split "a,b,c" #\,)`), not just a string —
    // it is the idiom a model trained on those dialects reaches for by reflex, and
    // an MCP-Atlas error-corpus autopsy found it as a 9x-rate, cascade-seeding class
    // (`invariant-type-mismatch:string-split:expected-string-got-character`). Rather
    // than teach the string-only form, complete the grain: accept a character
    // delimiter, coerced to the single-char string it denotes — string-only
    // behavior (including the empty-subject/empty-list rule below) is unchanged.
    "string-split":
      symbol.native`string-split: the list of the string's pieces around a literal delimiter — a string, or a single character (Gauche/Guile/MIT accept a char delimiter too); empty string yields '() (SRFI-152)`(
        {
          input: [z.string, z.union([z.string, z.char])],
          output: [z.pipe(z.schemeValue)],
          effectful: false,
          // Output `z.schemeValue` images to `unknown`, but the impl `APair.fromArray`s the pieces — a proper
          // list of strings (`List<string>`). The `string | char` delimiter images to the redundant
          // `string | string` (string and schemeChar both print `string`); the honest image is a
          // single `string` delimiter. Both recovered by the author assertion.
          type: "(str: string, delimiter: string) => List<string>",
        },
        function (str, delimiter) {
          invariant(
            delimiter instanceof AString || delimiter instanceof ACharacter,
            () => `string-split: delimiter must be a string or character, got ${type(delimiter)}`,
          );
          const s = stringValue(str);
          // SRFI-152 refinement over plain JS `.split`: an empty subject is NO fields.
          if (s === "") return nil;
          const delimiterStr = delimiter instanceof ACharacter ? charValue(delimiter) : stringValue(delimiter);
          const prov = collapseProvenance(str, delimiter);
          return APair.fromArray(
            this.runCtx,
            // Empty delimiter splits per CHARACTER (code point), not per UTF-16 unit.
            (delimiterStr === "" ? [...s] : s.split(delimiterStr)).map((piece) => taintString(piece, prov)),
          );
        },
      ),

    // Official SRFI-13 names not live above — purity / subset doors (see DOORS).
    // string-filter lives here so the pack owns the full index.
    ...Object.fromEntries(
      Object.entries(DOORS).map(([name, reason]) => {
        const door = symbol.notImplemented`${name}: ${reason}`;
        return [name, name === "let-string-start+end" ? door.asSyntax() : door];
      }),
    ),
  }),
});
