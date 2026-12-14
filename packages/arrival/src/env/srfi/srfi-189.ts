// SRFI-189 — Maybe & Either (tagged-list values). Scheme-bootstrap capability.
//
// DEPS: every body below reaches for `list`/`car`/`cdr`/`null?` (list construction/
// access), `pair?`/`eq?` (equality), and `error` (the exception-handling `error`
// procedure) — `deps: [equality, exceptions, lists]` below is the complete set,
// each a declared edge. `car`/`cdr` are the ONE exception: the resolver-synth
// `c[ad]+r` family needs no dep at all, bare or nested (`(car (cdr m))`).
//   - `equality` (r7rs/equality.ts, `pair?`/`eq?`) is a JS-native pack —
//     not a BASE_PACKS root; deps is enough.
//   - `lists` (r7rs/lists.ts, `list`) and `exceptions` (r7rs/exceptions.ts,
//     `error`) ARE BASE_PACKS members, positioned in base-packs.ts's C3 tail
//     block for exactly this kind of edge (a dependency must rank BELOW every
//     dependent naming it) — see base-packs.ts's own header.
//   - The `deps` ARRAY ORDER also matters: `c3Linearize` feeds a pack's declared
//     `deps` order in as a merge input beside the root array's own order, so
//     this array is `[equality, exceptions, lists]` to AGREE with base-packs.ts's
//     tail-block order (`exceptions` before `lists`).
//
// Faithfulness note: `error`'s scheme-level `error` procedure (not a bare JS throw)
// is used deliberately — `maybe-ref`/`either-ref`/`either-swap`'s failure path
// integrates with `with-exception-handler`'s handler-stack machinery (raise pops/
// dispatches the current handler; a JS-native throw would bypass that entirely) —
// see r7rs/exceptions.ts. A program that wraps `(with-exception-handler h (lambda
// () (maybe-ref (nothing))))` must see its handler invoked exactly as any other
// raise would; a real `deps` edge on `exceptions` is the honest way to keep that.
//
// FORGEABLE BY DESIGN: Maybe/Either are plain tagged lists, so `(just? '(just 5))` is #t —
// a hand-written list is indistinguishable from one built by `just`. Polyglot by observation:
// arrival is a full R7RS sandbox that behaves like what models expect Scheme to be, and
// models write and match these shapes as ordinary quoted lists (the convention in most Scheme
// dialects and in tagged-union idiom generally). There is no nominal sealing to defeat or
// rely on; nothing downstream treats a Just/Right as a capability or a trust marker.
//
// Contract choices:
//   - Maybe/Either VALUES themselves (the tagged lists `(just x)`/`(nothing)`/
//     `(left x)`/`(right x)` build and every predicate/accessor/combinator reads) are
//     `z.schemeValue` — scheme-zod.ts has no dedicated "tagged variant" vocabulary item (the
//     same "no dedicated vocabulary item" reasoning r7rs/exceptions.ts's own
//     `%current-handlers` stack slot documents), and a fixed-heads `z.list([z.symbol,
//     z.schemeValue])` would force a symbol-codec round-trip (JS `symbol` ↔ `ASymbol`) onto
//     a purely-internal tag no consumer ever needs decoded — `z.schemeValue`'s
//     representation-blind identity is the honest ceiling here, matching every other
//     "no vocabulary item" slot in this codebase.
//   - `maybe->list`/`either->list` are the one place a TIGHTER contract than `z.schemeValue`
//     is both correct and free: their body ALWAYS returns a genuine 0-or-1-element
//     proper scheme list (`(list …)` or `'()`) — `z.list(z.schemeValue)` (scheme-zod.ts's own
//     `AListAlike` codec) documents that honestly. Contract enforcement is VALIDATE-
//     ONLY (`define-bake.ts`'s `buildDefineProcedure`: `z.decode`'s result is discarded,
//     the original scheme value flows through unchanged) — `z.list`'s codec never
//     actually converts the returned value to a JS array at the call boundary, so this
//     tightening costs nothing but a spine-shape check.
//   - `list->maybe`'s `lst` input is `z.list(z.schemeValue)` for the same reason (the body's
//     own `null?`/`car` calls already assume a proper list; only the FIRST element is
//     read, so no fixed-length constraint, just "proper list").
//   - `maybe-ref`/`either-ref`'s optional `failure` procedure is `inputRest: z.lambda`
//     (0-or-1 in practice — the body only ever reads `(car failure)` once — but SRFI-
//     189's own signature is variadic-rest shaped, matching `error`'s own `inputRest`
//     convention in r7rs/exceptions.ts).
//   - Every `f`/callback slot (`maybe-bind`/`maybe-map`/`either-bind`/`either-map`) is
//     `z.lambda` — a real procedure value, contract-enforced: a non-callable `f`
//     rejects at the contract boundary, not with a raw scheme apply-error deep
//     inside the call.
import { EnvCapability } from "../../common/capability.js";
import equality from "../r7rs/equality.js";
import exceptions from "../r7rs/exceptions.js";
import lists from "../r7rs/lists.js";

export default EnvCapability.define("scheme/srfi-189", {
  // See the file header's DEPS note — deps order agrees with base-packs.ts's
  // tail-block order (exceptions before lists) so the two C3 merge inputs never
  // contradict.
  deps: [equality, exceptions, lists],
  symbols: (symbol, z) => ({
    // ── constructors ──────────────────────────────────────────────────────────
    just: symbol.define`just: SRFI-189 — wrap x as a Just (the present/success case of Maybe)`(
      { input: [z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda (x) (list 'just x))`,
    ),
    nothing: symbol.define`nothing: SRFI-189 — the absent Maybe (Nothing); a 0-argument constructor`(
      { input: [], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda () (list 'nothing))`,
    ),
    left: symbol.define`left: SRFI-189 — wrap x as a Left (conventionally the failure/error case of Either)`(
      { input: [z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda (x) (list 'left x))`,
    ),
    right: symbol.define`right: SRFI-189 — wrap x as a Right (conventionally the success case of Either)`(
      { input: [z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda (x) (list 'right x))`,
    ),

    // ── predicates ────────────────────────────────────────────────────────────
    "just?": symbol.define`just?: #t iff m is a Just`(
      { input: [z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
      `(lambda (m) (and (pair? m) (eq? (car m) 'just) (pair? (cdr m)) (null? (cdr (cdr m)))))`,
    ),
    "nothing?": symbol.define`nothing?: #t iff m is Nothing`(
      { input: [z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
      `(lambda (m) (and (pair? m) (eq? (car m) 'nothing) (null? (cdr m))))`,
    ),
    "maybe?": symbol.define`maybe?: #t iff m is a Just or Nothing`(
      { input: [z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
      `(lambda (m) (or (just? m) (nothing? m)))`,
    ),
    "left?": symbol.define`left?: #t iff e is a Left`(
      { input: [z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
      `(lambda (e) (and (pair? e) (eq? (car e) 'left) (pair? (cdr e)) (null? (cdr (cdr e)))))`,
    ),
    "right?": symbol.define`right?: #t iff e is a Right`(
      { input: [z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
      `(lambda (e) (and (pair? e) (eq? (car e) 'right) (pair? (cdr e)) (null? (cdr (cdr e)))))`,
    ),
    "either?": symbol.define`either?: #t iff e is a Left or Right`(
      { input: [z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
      `(lambda (e) (or (left? e) (right? e)))`,
    ),

    // ── Maybe accessors / combinators ────────────────────────────────────────
    "maybe-ref":
      symbol.define`maybe-ref: unwrap a Just (or apply optional success proc); on Nothing call optional failure thunk (default: error)`(
        { input: [z.schemeValue], inputRest: z.lambda({}), output: [z.pipe(z.schemeValue)], effectful: false },
        `(lambda (m . procs)
         (cond ((or (null? procs) (null? (cdr procs)))
                (cond ((just? m) (car (cdr m)))
                      ((not (nothing? m)) (error "maybe-ref: expected a Maybe" m))
                      ((pair? procs) ((car procs)))
                      (else (error "maybe-ref: Nothing"))))
               ((null? (cdr (cdr procs)))
                (cond ((just? m) ((car (cdr procs)) (car (cdr m))))
                      ((nothing? m) ((car procs)))
                      (else (error "maybe-ref: expected a Maybe" m))))
               (else (error "maybe-ref: expected 1 to 3 arguments"))))`,
      ),
    "maybe-ref/default": symbol.define`maybe-ref/default: unwrap a Just, or return default on Nothing`(
      { input: [z.schemeValue, z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda (m default)
         (cond ((just? m) (car (cdr m)))
               ((nothing? m) default)
               (else (error "maybe-ref/default: expected a Maybe" m))))`,
    ),
    "maybe-bind": symbol.define`maybe-bind: monadic bind — apply f to the wrapped value; Nothing short-circuits`(
      { input: [z.schemeValue, z.lambda({})], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda (m f)
         (cond ((just? m) (f (car (cdr m))))
               ((nothing? m) m)
               (else (error "maybe-bind: expected a Maybe" m))))`,
    ),
    "maybe-map": symbol.define`maybe-map: map f over the wrapped value, preserving Nothing`(
      { input: [z.lambda({}), z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda (f m)
         (cond ((just? m) (just (f (car (cdr m)))))
               ((nothing? m) m)
               (else (error "maybe-map: expected a Maybe" m))))`,
    ),
    "maybe->list": symbol.define`maybe->list: a Just becomes a 1-element list; Nothing becomes '()`(
      { input: [z.schemeValue], output: [z.pipe(z.list(z.schemeValue))], effectful: false },
      `(lambda (m)
         (cond ((just? m) (list (car (cdr m))))
               ((nothing? m) '())
               (else (error "maybe->list: expected a Maybe" m))))`,
    ),
    "list->maybe": symbol.define`list->maybe: the empty list becomes Nothing; else Just of the first element`(
      { input: [z.list(z.schemeValue)], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda (lst) (if (null? lst) (nothing) (just (car lst))))`,
    ),
    "maybe->either": symbol.define`maybe->either: a Just becomes Right; Nothing becomes Left of no-just`(
      { input: [z.schemeValue, z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda (m no-just)
         (cond ((just? m) (right (car (cdr m))))
               ((nothing? m) (left no-just))
               (else (error "maybe->either: expected a Maybe" m))))`,
    ),

    // ── Either accessors / combinators ───────────────────────────────────────
    "either-ref":
      symbol.define`either-ref: unwrap a Right (or apply optional success proc); on Left call optional failure procedure with the left value (default: error)`(
        { input: [z.schemeValue], inputRest: z.lambda({}), output: [z.pipe(z.schemeValue)], effectful: false },
        `(lambda (e . procs)
           (cond ((or (null? procs) (null? (cdr procs)))
                  (cond ((right? e) (car (cdr e)))
                        ((not (left? e)) (error "either-ref: expected an Either" e))
                        ((pair? procs) ((car procs) (car (cdr e))))
                        (else (error "either-ref: Left"))))
                 ((null? (cdr (cdr procs)))
                  (cond ((right? e) ((car (cdr procs)) (car (cdr e))))
                        ((left? e) ((car procs) (car (cdr e))))
                        (else (error "either-ref: expected an Either" e))))
                 (else (error "either-ref: expected 1 to 3 arguments"))))`,
      ),
    "either-ref/default": symbol.define`either-ref/default: unwrap a Right, or return default on Left`(
      { input: [z.schemeValue, z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda (e default)
         (cond ((right? e) (car (cdr e)))
               ((left? e) default)
               (else (error "either-ref/default: expected an Either" e))))`,
    ),
    "either-bind": symbol.define`either-bind: monadic bind — apply f to the Right value; Left short-circuits`(
      { input: [z.schemeValue, z.lambda({})], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda (e f)
         (cond ((right? e) (f (car (cdr e))))
               ((left? e) e)
               (else (error "either-bind: expected an Either" e))))`,
    ),
    "either-map": symbol.define`either-map: map f over a Right, preserving Left`(
      { input: [z.lambda({}), z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda (f e)
         (cond ((right? e) (right (f (car (cdr e)))))
               ((left? e) e)
               (else (error "either-map: expected an Either" e))))`,
    ),
    "either->list": symbol.define`either->list: a Right becomes a 1-element list; Left becomes '()`(
      { input: [z.schemeValue], output: [z.pipe(z.list(z.schemeValue))], effectful: false },
      `(lambda (e)
         (cond ((right? e) (list (car (cdr e))))
               ((left? e) '())
               (else (error "either->list: expected an Either" e))))`,
    ),
    "either-swap": symbol.define`either-swap: swap a Left and a Right (errors on a non-Either)`(
      { input: [z.schemeValue], output: [z.pipe(z.schemeValue)], effectful: false },
      `(lambda (e)
         (cond ((left? e) (right (car (cdr e))))
               ((right? e) (left (car (cdr e))))
               (else (error "either-swap: not an Either"))))`,
    ),
  }),
});
