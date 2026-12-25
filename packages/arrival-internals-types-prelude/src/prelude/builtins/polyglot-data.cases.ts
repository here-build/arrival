// ─────────────────────────────────────────────────────────────────────────────
// Bite cases for `deep-merge`, `join-by`, `some->`, `some->>`, `case-lambda`
// (polyglot-data.d.ts).
// ─────────────────────────────────────────────────────────────────────────────
import { expectTypeOf } from "vitest";

// deep-merge merges two records preserving both shapes
expectTypeOf(deep$dash$merge({ a: 1 }, { b: "x" })).toEqualTypeOf<{ a: number } & { b: string }>();
// deep-merge variadic with nil/null skips
expectTypeOf(deep$dash$merge({ a: 1 }, null, { c: true })).toEqualTypeOf<Record<string, unknown>>();

// join-by merges matching rows by key
expectTypeOf(join$dash$by([{ id: "1", name: "Alice" }], [{ id: "1", role: "admin" }], "id")).toEqualTypeOf<
  List<{ id: string; name: string } & Partial<{ id: string; role: string }>>
>();

// some-> / some->> / case-lambda ambient declarations
expectTypeOf(some$dash$$greater$(1)).toEqualTypeOf<unknown>();
expectTypeOf(some$dash$$greater$$greater$(1)).toEqualTypeOf<unknown>();
expectTypeOf(case$dash$lambda()).toEqualTypeOf<(...args: unknown[]) => unknown>();

// @ts-expect-error deep-merge requires dicts (or null/undefined), not primitives
deep$dash$merge(42, { a: 1 });
// @ts-expect-error join-by key must be a string
join$dash$by([{ id: "1" }], [{ id: "1" }], 42);
