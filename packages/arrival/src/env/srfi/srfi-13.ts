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

import dedent from "dedent";
import { EnvCapability } from "../../common/capability.js";
import { rustStdlibImpl } from "../pack-helpers.js";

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

/** Harvest image of the trim trio. Zod `z.lambda.optional()` prints as a required
 *  lambda (`schema-to-ts` paramList does not emit `?`; lambda is not a char). Same
 *  char|pred union as string-index/count; optional because the default is
 *  whitespace. A char's TS image is `string`. */
const TRIM_TYPE = dedent`
  {
    (s: string, criterion?: string | ((c: string) => unknown)): string;
  }
`;

export default EnvCapability.define("scheme/srfi-13", {
  symbols: (symbol, z) => ({
    "string-null?": symbol.native`string-null?: #t iff the string is empty (SRFI-13)`(
      { input: [z.string], output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string-null?"),
    ),

    // SRFI-13 argument order: the AFFIX comes first — (string-prefix? prefix s).
    "string-prefix?": symbol.native`string-prefix?: #t iff s starts with prefix — (string-prefix? prefix s) (SRFI-13)`(
      { input: [z.string, z.string], output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string-prefix?"),
    ),

    "string-suffix?": symbol.native`string-suffix?: #t iff s ends with suffix — (string-suffix? suffix s) (SRFI-13)`(
      { input: [z.string, z.string], output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("string-suffix?"),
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
        rustStdlibImpl("string-index"),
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
        rustStdlibImpl("string-count"),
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
        rustStdlibImpl("string-take"),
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
        rustStdlibImpl("string-drop"),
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
        rustStdlibImpl("string-take-right"),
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
        rustStdlibImpl("string-drop-right"),
      ),

    // Official SRFI-13: string-trim = LEFT only; string-trim-both = both ends.
    // string-trim-left is a non-index synonym of official left trim (compat).
    "string-trim":
      symbol.native`string-trim: the left end shed of whitespace, or of chars matching a char/one-arg predicate (SRFI-13; no charsets)`(
        { input: [z.string, z.lambda({}).optional()], output: [z.pipe(z.string)], effectful: false, type: TRIM_TYPE },
        rustStdlibImpl("string-trim"),
      ),

    "string-trim-both":
      symbol.native`string-trim-both: both ends shed of whitespace, or of chars matching a char/one-arg predicate (SRFI-13; no charsets)`(
        { input: [z.string, z.lambda({}).optional()], output: [z.pipe(z.string)], effectful: false, type: TRIM_TYPE },
        rustStdlibImpl("string-trim-both"),
      ),

    "string-trim-left": symbol.alias`string-trim`,

    "string-trim-right":
      symbol.native`string-trim-right: the right end shed of whitespace, or of chars matching a char/one-arg predicate (SRFI-13; no charsets)`(
        { input: [z.string, z.lambda({}).optional()], output: [z.pipe(z.string)], effectful: false, type: TRIM_TYPE },
        rustStdlibImpl("string-trim-right"),
      ),

    // SRFI-13 pads to EXACTLY len: `string-pad` right-justifies (pads on the left,
    // TRUNCATES from the left when too long — keeps the string's tail);
    // `string-pad-right` left-justifies (pads/truncates on the right).
    "string-pad":
      symbol.native`string-pad: right-justified to exactly len — pads on the left with char (default space), truncates from the left when too long (SRFI-13)`(
        { input: [z.string, z.schemeNumber, z.char.optional()], output: [z.pipe(z.string)], effectful: false },
        rustStdlibImpl("string-pad"),
      ),

    "string-pad-right":
      symbol.native`string-pad-right: left-justified to exactly len — pads on the right with char (default space), truncates on the right when too long (SRFI-13)`(
        { input: [z.string, z.schemeNumber, z.char.optional()], output: [z.pipe(z.string)], effectful: false },
        rustStdlibImpl("string-pad-right"),
      ),

    "string-reverse": symbol.native`string-reverse: a reversed copy of the string (SRFI-13)`(
      { input: [z.string], output: [z.pipe(z.string)], effectful: false },
      rustStdlibImpl("string-reverse"),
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
        rustStdlibImpl("string-contains"),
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
        rustStdlibImpl("string-contains?"),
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
        rustStdlibImpl("string-join"),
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
        rustStdlibImpl("string-tokenize"),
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
        rustStdlibImpl("string-split"),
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
