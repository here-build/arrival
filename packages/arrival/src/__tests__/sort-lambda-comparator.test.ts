// S1 — `sort` with Scheme lambda comparators runs an async-aware stable merge sort
// (values/op-helpers.ts `sortValues`) instead of synchronously forcing promises or
// throwing an interim door. Both ascending (`<`) and descending (`>`) comparators and
// both lists and vectors sort cleanly while respecting R7RS stability.
import { describe, expect, it } from "vitest";
import { execStateOverFrame as execState } from "../eval/generator-exec.js";
import { inferenceEnv } from "../env/inference-env.js";
import { toJS } from "../membrane/rosetta.js";

const run = (code: string) => execState(code, { env: inferenceEnv.child("sort-lambda-comparator") });

describe("S1 — sort with lambda comparators", () => {
  it("sorts lists ascending and descending with Scheme lambda comparators", async () => {
    const asc = await run("(sort (list 3 1 2) (lambda (a b) (< a b)))");
    expect(toJS(asc.values[0], {})).toEqual([1, 2, 3]);

    const desc = await run("(sort (list 1 3 2) (lambda (a b) (> a b)))");
    expect(toJS(desc.values[0], {})).toEqual([3, 2, 1]);
  });

  it("sorts vectors with Scheme lambda comparators and preserves stability", async () => {
    const vec = await run("(sort (vector 3 1 2) (lambda (a b) (> a b)))");
    expect(toJS(vec.values[0], {})).toEqual([3, 2, 1]);

    const stable = await run("(sort '((1 a) (2 b) (1 c)) (lambda (x y) (< (car x) (car y))))");
    expect(toJS(stable.values[0], {})).toEqual([
      [1, "a"],
      [1, "c"],
      [2, "b"],
    ]);
  });

  it("a native comparator sorts correctly", async () => {
    const { values } = await run("(sort (list 3 1 2) <)");
    expect(toJS(values[0], {})).toEqual([1, 2, 3]);
  });

  it("no comparator at all still sorts by the elements' own total order", async () => {
    const { values } = await run("(sort (list 3 1 2))");
    expect(toJS(values[0], {})).toEqual([1, 2, 3]);
  });
});
