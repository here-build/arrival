// ─────────────────────────────────────────────────────────────────────────────
// `sort` — stable sequence sort with an optional comparator.
//
// Scheme semantics: (sort seq [less?]) → a new sorted list or vector with the
//   same elements. The comparator, if supplied, may be a SRFI-95 boolean less?
//   predicate (`<`, `(a, b) => boolean`) or a numeric ordering function (`=> number`).
//   With no comparator, elements sort by their default total order.
// ─────────────────────────────────────────────────────────────────────────────

declare function sort<T>(xs: List<T>, cmp?: (a: T, b: T) => boolean | number): List<T>;
declare function sort<T>(xs: readonly T[], cmp?: (a: T, b: T) => boolean | number): readonly T[];
