// arrival's polyglot-racket pack — the Racket dialect pack (see
// polyglot.ts's header for the sibling-pack map).
//
// Two families:
//   THREADING — `~>`/`~>>` (Racket's thread-first/thread-last spellings), ALIASES
//   expanding to Clojure's `->`/`->>` (polyglot-clojure.ts): this pack DEPENDS
//   ON polyglot-clojure rather than re-implementing the expansion independently.
//   `->`/`->>` are referenced only as quasiquoted DATA inside `~>`/`~>>`'s own
//   macro bodies (`\`(-> ,x ,@forms)`), so the static bake FV walker does NOT
//   force this edge (quasiquote space is data except under unquote) — but the
//   RESULTING expansion is a runtime Unbound-variable trap unless `->`/`->>` are
//   actually bound, so the edge is declared anyway for honest standalone
//   composition. Consequence: base-packs.ts positions this pack BEFORE
//   polyglot-clojure in the C3 tail (dependents before dependencies).
//   DICT ACCESSOR FAMILY (Racket's dict library) — grain-completion: models
//   reach for `dict-ref` to read a field off a dict-shaped tool result and get
//   stranded (Unbound variable). `@`/`:key` already read ANYTHING member-shaped
//   (dict / membrane-foreign / array — origin-agnostic, see polyglot.ts's
//   header), but a model trained on Racket's dict library reaches for its
//   actual name. This family is that name, PLUS the value `@` doesn't have:
//   dict-ref/dict-keys/… are dict-SPECIFIC — they guard the dict shape (see
//   %dict-guard) so a wrong-shaped argument fails loudly (door: fact + why +
//   action) instead of silently reading nil through `@`'s origin-agnostic
//   fallback. `assoc-ref` (Guile/Emacs Lisp) rides with this family — an
//   accessor-name alias of `dict-ref`, not a second read convention.
//
// DICT DOOR: `d` is `z.schemeValue`, never `z.dict()`. The guard throws the
// teaching text; a dict contract would reject the bad shape before that text
// runs. Native contracts are type-only, so the throw is the validator.

import { EnvCapability } from "../../common/capability.js";
import { rustStdlibImpl } from "../pack-helpers.js";
import polyglotClojure from "./polyglot-clojure.js";
import polyglot from "./polyglot.js";
import equality from "../r7rs/equality.js";
import numeric from "../r7rs/numeric.js";
import vectors from "../r7rs/vectors.js";
import lists from "../r7rs/lists.js";
import exceptions from "../r7rs/exceptions.js";

export default EnvCapability.define("scheme/polyglot-racket", {
  deps: [polyglotClojure, polyglot, equality, numeric, exceptions, vectors, lists],
  symbols: (symbol, z) => ({
    // ═══════════════════════════════════════════════════════════════════════════
    // THREADING MACROS (Racket ~> ~>>) — aliases expanding to Clojure's -> ->>
    // ═══════════════════════════════════════════════════════════════════════════
    "~>": symbol.defineSyntax`~>: Racket's thread-first — an alias expanding to (-> …)`(
      `(lambda (x . forms) \`(-> ,x ,@forms))`,
      { macroAttribute: "expression", hygienic: ["->"] },
    ),
    "~>>": symbol.defineSyntax`~>>: Racket's thread-last — an alias expanding to (->> …)`(
      `(lambda (x . forms) \`(->> ,x ,@forms))`,
      { macroAttribute: "expression", hygienic: ["->>"] },
    ),
    "%check-syntax-rule":
      symbol.native`%check-syntax-rule: validate (define-syntax-rule (name arg ...) template) form shape`(
        { input: [z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
        rustStdlibImpl("%check-syntax-rule"),
      ),
    "define-syntax-rule":
      symbol.defineSyntax`define-syntax-rule: Racket shorthand for single-rule define-syntax + syntax-rules — (define-syntax-rule (name arg ...) template)`(
        `(lambda args
           (%check-syntax-rule args)
           (let ((pat (car args))
                 (tmpl (cadr args)))
             (let ((head (if (vector? pat) (vector-ref pat 0) (car pat))))
               \`(define ,head (syntax-rules () (,pat ,tmpl))))))`,
        { macroAttribute: "binder", hygienic: ["define", "syntax-rules"] },
      ),

    // ═══════════════════════════════════════════════════════════════════════════
    // RACKET — dict accessor family (Racket's dict library) — grain-completion
    // ═══════════════════════════════════════════════════════════════════════════
    "%dict-guard":
      symbol.native`%dict-guard: the dict? teaching guard shared by the dict-* family — returns d when dict-shaped, else throws the fact+why+action door (private helper)`(
        { input: [z.string, z.schemeValue], output: [z.pipe(z.dict())], effectful: false },
        rustStdlibImpl("%dict-guard"),
      ),
    // Stored nil is a hit (hasMember, not a nil check). Only the first default applies.
    "dict-ref":
      symbol.native`dict-ref: Racket — the value at key in d, or the optional default (nil when absent and no default); keys normalize like @/:key`(
        {
          input: [z.schemeValue, z.schemeValue],
          inputRest: z.schemeValue,
          output: [z.pipe(z.schemeValue)],
          effectful: false,
        },
        rustStdlibImpl("dict-ref"),
      ),
    "dict-has-key?": symbol.native`dict-has-key?: Racket — #t iff key resolves in d; a dict-guarded alias of @?`(
      { input: [z.schemeValue, z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
      rustStdlibImpl("dict-has-key?"),
    ),
    // A proper list of AString, in member order. @keys is a vector; map/filter need a list.
    "dict-keys": symbol.native`dict-keys: Racket — d's own keys as a proper scheme list, in member order`(
      { input: [z.schemeValue], output: [z.pipe(z.list(z.string))], effectful: false },
      rustStdlibImpl("dict-keys"),
    ),
    "dict-values": symbol.native`dict-values: Racket — the value at each of d's keys, in dict-keys order`(
      { input: [z.schemeValue], output: [z.pipe(z.list())], effectful: false },
      rustStdlibImpl("dict-values"),
    ),
    "dict-count": symbol.native`dict-count: Racket — the number of keys in d`(
      { input: [z.schemeValue], output: [z.pipe(z.exact)], effectful: false },
      rustStdlibImpl("dict-count"),
    ),
    "dict->alist":
      symbol.native`dict->alist: d's entries as an alist of (key . value) pairs, in dict-keys order — the inverse of alist->dict`(
        { input: [z.schemeValue], output: [z.pipe(z.list(z.pair))], effectful: false },
        rustStdlibImpl("dict->alist"),
      ),
    "alist->dict":
      symbol.native`alist->dict: build a dict from an alist of (key . value) pairs — the inverse of dict->alist; keys normalize like dict's own`(
        { input: [z.list(z.pair)], output: [z.pipe(z.dict())], effectful: false },
        rustStdlibImpl("alist->dict"),
      ),
    // Teaching doors. A native that returned a new dict would read as mutation.
    "dict-set":
      symbol.native`dict-set: a teaching DOOR — dicts are immutable here; build a NEW dict via assoc-in and bind it`(
        { input: [], inputRest: z.schemeValue, output: [z.pipe(z.schemeValue)], effectful: false },
        rustStdlibImpl("dict-set"),
      ),
    "dict-update":
      symbol.native`dict-update: a teaching DOOR — dicts are immutable here; build a NEW dict via update-in and bind it`(
        { input: [], inputRest: z.schemeValue, output: [z.pipe(z.schemeValue)], effectful: false },
        rustStdlibImpl("dict-update"),
      ),

    // assoc-ref binds dict-ref's own procedure. The door text therefore says dict-ref.
    "assoc-ref": symbol.alias`dict-ref`,
  }),
});
