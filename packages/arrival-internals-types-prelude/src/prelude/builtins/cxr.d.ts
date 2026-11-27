// ─────────────────────────────────────────────────────────────────────────────
// R7RS `c[ad]{2,4}r` pair accessors beyond `car`/`cdr`/`cadr`/`caddr`:
//   `caar`, `cdar`, `cddr`, `cdddr`, `cddddr`, `cadddr`.
//
// Scheme semantics: compositions of `car` and `cdr` synthesized by the
// kernel's resolver (`Resolver.ts:cxrUnfold`).
// ─────────────────────────────────────────────────────────────────────────────

declare function caar<T>(xs: List<List<T>>): T;
declare function cdar<T>(xs: List<List<T>>): List<T>;
declare function cddr<T>(xs: List<T>): List<T>;
declare function cdddr<T>(xs: List<T>): List<T>;
declare function cddddr<T>(xs: List<T>): List<T>;
declare function cadddr<T>(xs: List<T>): T;
