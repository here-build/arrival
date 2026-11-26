// arrival's polyglot-stubs pack — cross-dialect teaching stubs.
// Sibling spirit to srfi-stubs, different population:
//   srfi-stubs   — SRFI symbols the spec defines that arrival omits
//   r7rs/host    — R7RS §6.13/§6.14 host-interface doors
//   this file    — CL / Racket / Clojure names with no SRFI/R7RS lineage that
//                  models trained on the Lisp family still reach for
//
// Stubs make names typo-suggestible (unbound-variable.ts reads the live chain).
// Implementation packs hold pure implementable symbols (mapcar, str, get-in, …);
// this pack is only the remainder: IO, mutation, dialect-only macros, hash tables
// (dicts are native+immutable — see HASH_LIBRARY_REASON). One EnvCapability
// (no deps/FV weight to isolate by split); registered in BASE_PACKS, not allSrfi.
//
// Sections: CL · Clojure · Racket · SHARED (`<>` — SRFI-26 placeholder, not a dialect).

import { EnvCapability } from "../../common/capability.js";

// Mirrors srfi-stubs.ts's HASH_TABLE_REASON verbatim (same design omission —
// dicts are native & immutable — reached via a different dialect's name for the
// same concept: Racket's make-hash/make-hasheq/hash-ref, CL's gethash/getf).
// Shared across the Common Lisp and Racket sections below (not duplicated —
// see the header's dialect-sectioning judgment).
const HASH_LIBRARY_REASON =
  "hash tables are not implemented — dicts are native and immutable here: build with {:key value ...} or (dict :key value ...), read with (:key d) or (@ d :key), enumerate keys with (@keys d); for iteration fold over (@keys d), and rebuild a fresh dict instead of mutating one in place";

// Shared across the Common Lisp and Clojure IO doors below (print/println).
const IO_REASON =
  "output is omitted from arrival by design — ambient IO has no construction-site to root a value's lineage at, the same reason random/date are omitted (see srfi-stubs.ts); return the value instead of printing it, it flows to the caller directly";

export default EnvCapability.define("scheme/polyglot-stubs", {
  symbols: (symbol) => ({
    // ═══════════════════════════════════════════════════════════════════════════
    // SHARED — not any one dialect's idiom
    // ═══════════════════════════════════════════════════════════════════════════
    // `<>` — SRFI-26 cut placeholder / SQL not-equal. A bare reference is a
    // genuine misuse either way — see srfi-26.ts, which recognizes `<>` only as
    // a string-matched placeholder INSIDE cut/cute's macro expansion, never as a
    // standalone bound symbol.
    "<>": symbol.notImplemented`<>: <> is not a standalone bound symbol — it has two real readings and neither is a bare value: (1) SRFI-26's cut/cute placeholder token, valid ONLY inside a (cut ...) / (cute ...) form, e.g. (cut f <>) — referenced bare it means nothing; (2) SQL's not-equal operator — if that's what you meant, use (not (equal? a b)) or (not (= a b))`,

    // ═══════════════════════════════════════════════════════════════════════════
    // COMMON LISP
    // ═══════════════════════════════════════════════════════════════════════════
    "type-of": symbol.notImplemented`type-of: type-of is not implemented — this runtime has no single reflective type-of-object function (Common Lisp CLHS); use the granular type predicates instead: pair?, string?, number?, symbol?, boolean?, vector?, dict?, procedure?, null?`,
    gethash: symbol.notImplemented`gethash: ${HASH_LIBRARY_REASON}`,
    getf: symbol.notImplemented`getf: ${HASH_LIBRARY_REASON}`,
    setf: symbol.notImplemented`setf: setf is not implemented — this is a pure sandbox with no in-place mutation of bindings or structures; rebind with (define ...) or thread a new value through instead of mutating one in place`.asSyntax(),
    defun:
      symbol.notImplemented`defun: defun is not implemented — Common Lisp's function-definition form; use (define (name args ...) body ...) instead`.asSyntax(),
    loop: symbol.notImplemented`loop: loop is not implemented — Common Lisp's iteration macro has no single compositional equivalent here; use named let, map/filter/reduce, or the SRFI-1 iteration helpers (iota, unfold, fold-right) instead`.asSyntax(),
    nreverse: symbol.notImplemented`nreverse: nreverse is not implemented — it reverses a list destructively (in place); reverse (R7RS) is bound and returns a fresh reversed list instead`,
    // with-open-file — same design omission as r7rs/host.ts's port doors and its
    // §6.13.1 file-opener family (files arrive through TOOLS, not streams); this
    // spelling lives here because it is the CL macro, not an R7RS verb.
    "with-open-file":
      symbol.notImplemented`with-open-file: no file ports in this sandbox — files arrive through tools, not streams; call the filesystem tool bound in this environment (e.g. (filesystem/read_file :path "...")) and use the returned value directly`.asSyntax(),
    print: symbol.notImplemented`print: ${IO_REASON}`,

    // ═══════════════════════════════════════════════════════════════════════════
    // CLOJURE
    // ═══════════════════════════════════════════════════════════════════════════
    println: symbol.notImplemented`println: ${IO_REASON}`,
    defmacro:
      symbol.notImplemented`defmacro: unhygienic defmacro (Common Lisp / Clojure) is omitted from the Scheme sandbox — procedural and unhygienic transformers live on the host outside Scheme; inside Scheme use hygienic pattern macros (define-syntax name (syntax-rules () ((name x ...) template))) or (define-syntax-rule (name x ...) template)`.asSyntax(),

    // ═══════════════════════════════════════════════════════════════════════════
    // RACKET
    // ═══════════════════════════════════════════════════════════════════════════
    "make-hash": symbol.notImplemented`make-hash: ${HASH_LIBRARY_REASON}`,
    "make-hasheq": symbol.notImplemented`make-hasheq: ${HASH_LIBRARY_REASON}`,
    "hash-ref": symbol.notImplemented`hash-ref: ${HASH_LIBRARY_REASON}`,
    "for/list":
      symbol.notImplemented`for/list: for/list is not implemented — Racket's iteration-comprehension macro (binding clauses like ([x lst]) over a body) has no direct equivalent here; use (map (lambda (x) body) lst) instead`.asSyntax(),
    "for/fold":
      symbol.notImplemented`for/fold: for/fold is not implemented — Racket's accumulating-iteration macro has no direct equivalent here; use (reduce (lambda (x acc) body) initial lst) instead (see env/polyglot-clojure.ts's frequencies/group-by for worked examples)`.asSyntax(),
    "syntax-case":
      symbol.notImplemented`syntax-case: Racket/R6RS phase-1 syntax-case transformers are omitted from the Scheme sandbox — use hygienic pattern rules (define-syntax name (syntax-rules () ((name x ...) template))) or (define-syntax-rule (name x ...) template)`.asSyntax(),
    "syntax-parse":
      symbol.notImplemented`syntax-parse: Racket phase-1 syntax-parse transformers are omitted from the Scheme sandbox — use hygienic pattern rules (define-syntax name (syntax-rules () ((name x ...) template))) or (define-syntax-rule (name x ...) template)`.asSyntax(),
    "datum->syntax":
      symbol.notImplemented`datum->syntax: Racket/R6RS syntax-object coercion is omitted from the Scheme sandbox (hygienic macros use syntax-rules pattern variables without a syntax-object phase)`.asSyntax(),
    "syntax->datum":
      symbol.notImplemented`syntax->datum: Racket/R6RS syntax-object unboxing is omitted from the Scheme sandbox (syntax-rules matches S-expression patterns directly without a syntax-object phase)`.asSyntax(),
    "define-for-syntax":
      symbol.notImplemented`define-for-syntax: separate compile-time phase definitions are omitted from the Scheme sandbox — author procedural transformers on the host or use hygienic pattern rules via (define-syntax name (syntax-rules () ...))`.asSyntax(),
    "begin-for-syntax":
      symbol.notImplemented`begin-for-syntax: separate compile-time phase blocks are omitted from the Scheme sandbox — author procedural transformers on the host or use hygienic pattern rules via (define-syntax name (syntax-rules () ...))`.asSyntax(),
  }),
});
