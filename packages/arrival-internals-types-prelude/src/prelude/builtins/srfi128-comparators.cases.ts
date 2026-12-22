// ─────────────────────────────────────────────────────────────────────────────
// Bite cases for SRFI-128 comparators (srfi128-comparators.d.ts) — expect-type
// assertions over the ambient global functions and comparator values.
// Base vocab (`boolean`/`number`) is ambient from ../types.d.ts.
// ─────────────────────────────────────────────────────────────────────────────
import { expectTypeOf } from "vitest";

type Cmp = [
  "comparator",
  (x: unknown) => boolean,
  (a: unknown, b: unknown) => boolean,
  (a: unknown, b: unknown) => boolean,
];

type MaybeOrderedCmp = [
  "comparator",
  (x: unknown) => boolean,
  (a: unknown, b: unknown) => boolean,
  ((a: unknown, b: unknown) => boolean) | false,
];

// make-comparator with the three predicates → a comparator tuple
expectTypeOf(
  make$dash$comparator(
    (_x: unknown): boolean => true,
    (a: unknown, b: unknown): boolean => a === b,
    (_a: unknown, _b: unknown): boolean => true,
  ),
).toEqualTypeOf<MaybeOrderedCmp>();
// make-comparator with ordering = #f
expectTypeOf(
  make$dash$comparator(
    (_x: unknown): boolean => true,
    (a: unknown, b: unknown): boolean => a === b,
    false,
  ),
).toEqualTypeOf<MaybeOrderedCmp>();
// 4th hash arg accepted (ignored at runtime)
expectTypeOf(
  make$dash$comparator(
    (_x: unknown): boolean => true,
    (_a: unknown, _b: unknown): boolean => true,
    (_a: unknown, _b: unknown): boolean => true,
    (_x: unknown): number => 0,
  ),
).toEqualTypeOf<MaybeOrderedCmp>();

// default-comparator works BOTH as a comparator value AND (in loose compat) nullary call
expectTypeOf(default$dash$comparator()).toEqualTypeOf<Cmp>();
expectTypeOf(make$dash$default$dash$comparator()).toEqualTypeOf<Cmp>();
const _valCmp: Cmp = default$dash$comparator;
void _valCmp;

// comparator? & comparator-ordered? return boolean
expectTypeOf(comparator$qmark$(default$dash$comparator)).toEqualTypeOf<boolean>();
expectTypeOf(comparator$dash$ordered$qmark$(default$dash$comparator)).toEqualTypeOf<boolean>();

// extractors return the bundled predicates
expectTypeOf(comparator$dash$equality$dash$predicate(default$dash$comparator)).toEqualTypeOf<
  (a: unknown, b: unknown) => boolean
>();
expectTypeOf(comparator$dash$ordering$dash$predicate(default$dash$comparator())).toEqualTypeOf<
  ((a: unknown, b: unknown) => boolean) | false
>();

// relational chain ops over a comparator + values → boolean
expectTypeOf($eq$$qmark$(default$dash$comparator, 1, 1)).toEqualTypeOf<boolean>();
expectTypeOf($eq$$qmark$(default$dash$comparator(), 1, 1)).toEqualTypeOf<boolean>();
expectTypeOf($less$$qmark$(default$dash$comparator, 1, 2, 3)).toEqualTypeOf<boolean>();
expectTypeOf($greater$$eq$$qmark$(default$dash$comparator(), 3, 2)).toEqualTypeOf<boolean>();
expectTypeOf(comparator$dash$hashable$qmark$(default$dash$comparator)).toEqualTypeOf<boolean>();

// @ts-expect-error default-comparator is a comparator tuple, not a boolean value
const w: boolean = default$dash$comparator;
// @ts-expect-error =? requires a comparator first; a bare number is not a comparator tuple
$eq$$qmark$(5, 1, 1);
make$dash$comparator(
  // @ts-expect-error make-comparator's type-test must be a 1-arg predicate, not a number
  5,
  (_a: unknown, _b: unknown): boolean => true,
  (_a: unknown, _b: unknown): boolean => true,
);
// @ts-expect-error comparator-equality-predicate requires a comparator, not a list
comparator$dash$equality$dash$predicate([1, 2, 3]);
