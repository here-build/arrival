/**
 * Restored differential suite for `@values` and `@entries` on the Rust/Wasm engine.
 *
 * Oracle: `@keys` + per-key `@` read — every receiver kind (`ADict`, borrowed JS object,
 * borrowed JS array) must produce the exact same values and `(key . value)` dotted-pair
 * entries in the exact same order.
 */
import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { exec } from "../../eval/generator-exec.js";

function capWith(value: unknown): EnvCapability {
  return EnvCapability.define("test/values-entries-fixture", {
    symbols: (symbol, z) => ({
      "get-obj": symbol.rosetta`get-obj: return fixture receiver`(
        { input: [], output: [z.dynamic] },
        () => value,
      ),
    }),
  });
}

async function runWith(src: string, cap?: EnvCapability): Promise<unknown> {
  const [val] = await exec(src, cap ? { capabilities: [cap] } : {});
  return val;
}

const RECEIVERS: Array<{ label: string; bindExpr: string; cap?: () => EnvCapability }> = [
  {
    label: "a {…} dict literal (built via `dict`)",
    bindExpr: `(dict "a" 1 "b" 2 "c" 3)`,
  },
  {
    label: "a borrowed JS object (AJSObject)",
    bindExpr: `(get-obj)`,
    cap: () => capWith({ x: 10, y: 20, z: 30 }),
  },
  {
    label: "a borrowed JS array (AJSArray)",
    bindExpr: `(get-obj)`,
    cap: () => capWith([100, 200, 300]),
  },
];

describe("@values — own member values, as a vector, in @keys order", () => {
  for (const { label, bindExpr, cap } of RECEIVERS) {
    it(`${label}: @values matches the @keys+@ oracle, in order`, async () => {
      const c = cap?.();
      const [keys, oracleValues, actual] = (await runWith(
        `(let* ((obj ${bindExpr})
                (ks (@keys obj))
                (oracle (list->vector (map (lambda (k) (@ obj k)) (vector->list ks))))
                (actual (@values obj)))
           (list (vector->list ks) (vector->list oracle) (vector->list actual)))`,
        c,
      )) as [string[], unknown[], unknown[]];

      expect(keys.length).toBeGreaterThan(0);
      expect(actual).toEqual(oracleValues);
    });
  }

  it("the result is a vector, never a pair", async () => {
    const res = await runWith(
      `(let ((obj (dict "a" 1)))
         (list (vector? (@values obj)) (pair? (@values obj))))`,
    );
    expect(res).toEqual([true, false]);
  });

  it('nested read composes: (@ (car (@values obj)) "somekey") reaches into a nested record', async () => {
    const v = await runWith(
      `(@ (car (@values (get-obj))) "somekey")`,
      capWith({ a: { somekey: 42 } }),
    );
    expect(v).toBe(42);
  });
});

describe("@entries — own members as (key . value) dotted pairs, in a vector", () => {
  for (const { label, bindExpr, cap } of RECEIVERS) {
    it(`${label}: entry count and each (car . cdr) match the @keys+@ oracle`, async () => {
      const c = cap?.();
      const res = (await runWith(
        `(let* ((obj ${bindExpr})
                (ks (@keys obj))
                (es (@entries obj)))
           (list
             (= (vector-length es) (vector-length ks))
             (equal? (map car (vector->list es)) (vector->list ks))
             (equal? (map cdr (vector->list es))
                     (map (lambda (k) (@ obj k)) (vector->list ks)))))`,
        c,
      )) as [boolean, boolean, boolean];

      expect(res).toEqual([true, true, true]);
    });
  }

  it("(cdr (car (@entries ...))) is the raw value (dotted pair, not a 2-list)", async () => {
    const res = await runWith(
      `(let ((obj (dict "a" 1)))
         (list
           (equal? (cdr (car (@entries obj))) 1)
           (equal? (cdr (car (@entries obj))) (list 1))
           (pair? (cdr (car (@entries obj))))
           (vector? (@entries obj))
           (pair? (@entries obj))
           (pair? (vector-ref (@entries obj) 0))
           (cdr (assoc "a" (vector->list (@entries obj))))))`,
    );
    expect(res).toEqual([true, false, false, true, false, true, 1]);
  });
});

describe("@values / @entries — term-less receiver ⇒ empty vector", () => {
  const TERMLESS: [string, string][] = [
    ["a number", "42"],
    ["a string", '"hello"'],
    ["a lambda", "(lambda (x) x)"],
    ["nil", "'()"],
  ];

  it.each(TERMLESS)("%s: @keys, @values, and @entries are all empty vectors", async (_label, lit) => {
    const res = await runWith(
      `(let ((obj ${lit}))
         (list
           (vector-length (@keys obj))
           (vector-length (@values obj))
           (vector-length (@entries obj))))`,
    );
    expect(res).toEqual([0, 0, 0]);
  });
});
