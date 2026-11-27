// ─────────────────────────────────────────────────────────────────────────────
// runtime type-tag predicate family:
//   `boolean?`, `number?`, `string?`, `symbol?`, `pair?`, `list?`, `real?`.
//
// Scheme semantics: each `(<type>? obj)` returns #t iff obj is of that type.
//   (number? x)   → #t iff x is a number (raw, bigint, or boxed Scheme exact/inexact)
//   (string? x)   → #t iff x is a string (raw or SchemeString)
//   (boolean? x)  → #t iff x is a boolean (raw or SchemeBool)
//   (symbol? x)   → #t iff x is a SchemeSymbol
//   (pair? x)     → #t iff x is a cons pair
//   (list? x)     → #t iff x is a proper list
//   (real? x)     → #t iff x is a real number (finite, non-NaN)
//
// ★ Granularity via TS type-GUARDS (rule 4): where the guard TARGET is expressible
// in PRE vocab, these narrow `unknown` so a guarded branch types precisely:
//   string?  → x is string        number? → x is number      boolean? → x is boolean
//   pair?    → x is NonEmptyList<unknown> (the dotted-pair brand)
//   list?    → x is List<unknown> (proper list)
// The rest (`symbol?`, `real?`) stay plain `(v: unknown): boolean`.
// ─────────────────────────────────────────────────────────────────────────────

declare function string$qmark$(v: unknown): v is string;
declare function number$qmark$(v: unknown): v is number;
declare function boolean$qmark$(v: unknown): v is boolean;
declare function list$qmark$(v: unknown): v is List<unknown>;
declare function pair$qmark$(v: unknown): v is NonEmptyList<unknown>;
declare function symbol$qmark$(v: unknown): boolean;
declare function real$qmark$(v: unknown): boolean;
