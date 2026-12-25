// ─────────────────────────────────────────────────────────────────────────────
// Polyglot data combinators and forms bound in BASE_ROSTER:
//   `deep-merge`, `join-by`, `some->`, `some->>`, `case-lambda`.
//
// Runtime: `crates/arrival-stdlib/src/polyglot.rs` (`deep-merge`, `join-by`,
// `some->`, `some->>`) and `crates/arrival-eval/src/trampoline.rs` (`case-lambda`).
// ─────────────────────────────────────────────────────────────────────────────

// Recursive dict merge (left-to-right, nil skipped; nested dicts merge recursively).
declare function deep$dash$merge<A extends Record<string, unknown>, B extends Record<string, unknown>>(
  a: A,
  b: B,
): A & B;
declare function deep$dash$merge(
  ...dicts: (Record<string, unknown> | null | undefined)[]
): Record<string, unknown>;

// Left-join two collections of dicts by a shared key name or keyword.
declare function join$dash$by<
  A extends Record<string, unknown>,
  B extends Record<string, unknown>,
>(baseRows: List<A>, extraRows: List<B>, key: string): List<A & Partial<B>>;

// Short-circuiting nil/false-aware threading macros (`some->`, `some->>`).
declare function some$dash$$greater$<T>(init: T, ...forms: unknown[]): unknown;
declare function some$dash$$greater$$greater$<T>(init: T, ...forms: unknown[]): unknown;

// Multi-arity lambda core form (`case-lambda`).
declare function case$dash$lambda(...clauses: unknown[]): (...args: unknown[]) => unknown;
