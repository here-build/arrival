// ─────────────────────────────────────────────────────────────────────────────
// Bite cases for the live SRFI-1-adjacent list family (srfi1-list.d.ts). expect-type
// assertions over the ambient global functions; inputs are WIDENED list literals (`[1,2,3]` →
// number[]) so the results are exact brands — positives pin with `.toEqualTypeOf<T>()`
// (an arg-rot OR a return→any rot both bite). Negatives use `// @ts-expect-error`:
// a swapped/wrong arg bites at the call (2345), a wrong-typed threaded result at the
// assignment (2322); if the signature rots to `any` the line stops erroring and the
// unused directive becomes the failure.
// Base vocab (`List`/`number`/`string`/`void`) is ambient from ../types.d.ts.
// ─────────────────────────────────────────────────────────────────────────────
import { expectTypeOf } from "vitest";

// take / drop — list-first, count-last (SRFI-1), element type preserved
expectTypeOf(take([1, 2, 3, 4], 2)).toEqualTypeOf<List<number>>();
expectTypeOf(drop(["a", "b", "c"], 1)).toEqualTypeOf<List<string>>();

// fold — Scheme callback (element, acc); B threads from seed through body
expectTypeOf(fold((x: number, acc: number): number => acc + x, 0, [1, 2, 3])).toEqualTypeOf<number>();
expectTypeOf(fold((_x: number, a: List<number>): List<number> => a, [], [1, 2, 3])).toEqualTypeOf<List<number>>();

// nth — index-first, element-or-undefined
expectTypeOf(nth(1, [10, 20, 30])).toEqualTypeOf<number | undefined>();

// for-each — void return; callback param bound to element type
expectTypeOf(for$dash$each((_x: number): void => undefined, [1, 2, 3])).toEqualTypeOf<void>();

// count — number result; pred param bound to element type
expectTypeOf(count((x: number): boolean => x > 1, [1, 2, 3])).toEqualTypeOf<number>();

// remove — inverse filter, element type preserved
expectTypeOf(remove((x: number): boolean => x > 1, [1, 2, 3])).toEqualTypeOf<List<number>>();

// unzip2 — splits list of 2-tuples into [List<A>, List<B>]
expectTypeOf(
  unzip2([
    [1, "a"],
    [2, "b"],
  ] as List<readonly [number, string]>),
).toEqualTypeOf<[List<number>, List<string>]>();

// @ts-expect-error take — args swapped (count where the list goes)
take(2, [1, 2, 3]);
// @ts-expect-error drop — wrong-typing the threaded result (string list cannot be number list)
const x: List<number> = drop(["a", "b"], 1);
// @ts-expect-error unzip2 — scalar list is not a list of 2-element lists
unzip2([1, 2, 3]);
// @ts-expect-error fold — callback acc type disagrees with the seed type (string acc vs number seed)
fold((x: number, acc: string): string => acc, 0, [1, 2, 3]);
// @ts-expect-error fold — element type mismatches the callback's x param (string x over number list)
fold((x: string, acc: number): number => acc, 0, [1, 2, 3]);
// @ts-expect-error nth — args swapped (list where the index goes)
nth([10, 20], 1);
// @ts-expect-error nth — wrong element type threaded out
const n: string | undefined = nth(1, [10, 20, 30]);
for$dash$each(
  (_x: string): void => undefined,
  // @ts-expect-error for-each — callback param type mismatches the element type
  [1, 2, 3],
);
// @ts-expect-error count — pred param type mismatches the element type
count((x: string): boolean => x.length > 0, [1, 2, 3]);
