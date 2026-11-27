// ─────────────────────────────────────────────────────────────────────────────
// Bite cases for `caar`, `cdar`, `cddr`, `cdddr`, `cddddr`, `cadddr` (cxr.d.ts).
// ─────────────────────────────────────────────────────────────────────────────
import { expectTypeOf } from "vitest";

expectTypeOf(caar([[1, 2], [3]])).toEqualTypeOf<number>();
expectTypeOf(cdar([[1, 2], [3]])).toEqualTypeOf<List<number>>();
expectTypeOf(cddr([1, 2, 3])).toEqualTypeOf<List<number>>();
expectTypeOf(cdddr(["a", "b", "c", "d"])).toEqualTypeOf<List<string>>();
expectTypeOf(cddddr([1, 2, 3, 4, 5])).toEqualTypeOf<List<number>>();
expectTypeOf(cadddr([1, 2, 3, 4])).toEqualTypeOf<number>();

// @ts-expect-error cddr requires a List<T>, not a bare number
cddr(42);
// @ts-expect-error cadddr of number list is number, not string
const _s: string = cadddr([1, 2, 3, 4]);
