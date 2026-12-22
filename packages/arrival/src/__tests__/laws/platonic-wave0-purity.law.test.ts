/**
 * LAW (PLATONIC_UNIFICATION.md Wave 0) — Closes the 4 foundational purity holes:
 *   1. `define` single-assignment within a frame/turn (`RedefinitionError`, Ruling 1a)
 *      + sealed session turn frames + same-turn shadow-splitting + mutual recursion.
 *   2. Fiber-local exception handler stack (`CallCtx.exceptionHandlers`, Ruling 3)
 *      preventing concurrent `map` fiber corruption in both resolution orders.
 *   3. Provenance Non-Interference Law via `.origin` identity (Ruling 2b) across all 7
 *      composite `AValue`s while keeping distinct allocations `#f` (`r7rs-identity.test.ts`).
 *   4. Unrecorded external channels closed: `gensym` declared with `outputOrigin: "all-source"` (cut
 *      in `buildWireframe`) and `AJSObject` raw reads memoized per `.origin`.
 */
import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import { RedefinitionError } from "../../errors.js";
import { exec, execOverFrame, execState, parse } from "../../eval/generator-exec.js";
import { LexicalScope } from "../../eval/LexicalScope.js";
import { inferenceEnv } from "../../env/inference-env.js";
import { toJS } from "../../membrane/rosetta.js";
import { AJSArray } from "../../membrane/AJSArray.js";
import { AJSObject } from "../../membrane/AJSObject.js";
import { classifierFromEnv } from "../../provenance/__tests__/_helpers/lineage-classifier-from-env.js";
import { EvalTrace } from "../../provenance/trace.js";
import { buildWireframe } from "../../provenance/wireframe/builder.js";
import { eq, eqv } from "../../values/structural-equal.js";
import { ABytevector } from "../../values/primitives/ABytevector.js";
import { ADict } from "../../values/primitives/ADict.js";
import { AExact } from "../../values/primitives/AExact.js";
import { APair } from "../../values/primitives/APair.js";
import { AString } from "../../values/primitives/AString.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { AVector } from "../../values/primitives/AVector.js";
import type { ANativeProcedure } from "../../values/primitives/ANativeProcedure.js";
import type { AValue } from "../../values/primitives/AValue.js";

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

describe("Wave 0.1 — define single-assignment + sealed session turns (Ruling 1a)", () => {
  it.each([
    ["top-level value define", "(define x 1) (define x 2)"],
    ["top-level function define", "(define (f) 1) (define (f) 2) (f)"],
    ["internal lambda define", "((lambda () (define a 1) (define a 2) a))"],
  ])("duplicate %s in one turn throws RedefinitionError (E-REDEFINE)", async (_label, code) => {
    await expect(exec(code)).rejects.toMatchObject({
      name: "RedefinitionError",
      code: "E-REDEFINE",
    });
  });

  it("session turn isolation: Turn 2 shadowing never mutates closures defined in Turn 1, while keeping scope handle identity", async () => {
    const scope = LexicalScope.fresh("wave0-session");
    const first = await execState("(define x 1) (define (f) x)", { scope });
    expect(first.scope).toBe(scope);
    expect(scope.env.sealed).toBe(true);

    const both = (await exec("(define x 2) (list (f) x)", { scope })).at(-1);
    expect(both).toEqual([1, 2]);
  });

  it("same-turn shadow-split: shadowing an ancestor binding mid-turn never alters earlier closures in that turn", async () => {
    const scope = LexicalScope.fresh("wave0-shadow-split");
    await execState("(define x 1)", { scope });

    const vals = (await exec("(define (g) x) (define a (g)) (define x 2) (list a (g) x)", { scope })).at(-1);
    expect(vals).toEqual([1, 1, 2]);

    const [beginVals] = await exec("(begin (define (h) x) (define b (h)) (define x 3) (list b (h) x))", { scope });
    expect(beginVals).toEqual([2, 2, 3]);
  });

  it("aborted/failed partial turn never pollutes the session scope", async () => {
    const scope = LexicalScope.fresh("wave0-atomic-turn");
    await expect(exec("(define leaked 10) (define leaked 20)", { scope })).rejects.toThrow(RedefinitionError);
    await expect(exec("leaked", { scope })).rejects.toThrow(/Unbound variable/);
  });

  it("mutual recursion of distinct new defines in the same turn works cleanly", async () => {
    const res = (
      await exec(`
        (define (even? n) (if (= n 0) #t (odd? (- n 1))))
        (define (odd? n) (if (= n 0) #f (even? (- n 1))))
        (list (even? 6) (odd? 5))
      `)
    ).at(-1);
    expect(res).toEqual([true, true]);
  });

  it("hygienic macro expanding (define tmp v) succeeds once while duplicate define inside expansion throws RedefinitionError", async () => {
    const res = await exec(`
      (define-syntax h (syntax-rules () ((_ v) (begin (define tmp v) tmp))))
      (define tmp 'mine)
      (list (h 4) tmp)
    `);
    expect(res.at(-1)).toEqual([4, "mine"]);

    await expect(
      exec(`
        (define-syntax dup-h (syntax-rules () ((_ a b) (begin (define tmp a) (define tmp b) tmp))))
        (define tmp 'mine)
        (dup-h 1 2)
      `),
    ).rejects.toThrow(RedefinitionError);
  });
});

describe("Wave 0.2 — fiber-local exception handler stack (Ruling 3)", () => {
  it.each([
    {
      name: "with-exception-handler + raise-continuable (A first)",
      order: ["A", "B"] as const,
      expected: ["handled-by-A:A", "handled-by-B:B"],
      program: `
        (map
          (lambda (tag)
            (with-exception-handler
              (lambda (e) (string-append "handled-by-" tag ":" e))
              (lambda () (raise-continuable (wait-id tag)))))
          '("A" "B"))
      `,
    },
    {
      name: "with-exception-handler + raise-continuable (B first)",
      order: ["B", "A"] as const,
      expected: ["handled-by-A:A", "handled-by-B:B"],
      program: `
        (map
          (lambda (tag)
            (with-exception-handler
              (lambda (e) (string-append "handled-by-" tag ":" e))
              (lambda () (raise-continuable (wait-id tag)))))
          '("A" "B"))
      `,
    },
    {
      name: "guard + raise (A first)",
      order: ["A", "B"] as const,
      expected: ["guard-A:A", "guard-B:B"],
      program: `
        (map
          (lambda (tag)
            (guard (e ((string? e) (string-append "guard-" tag ":" e)))
              (raise (wait-id tag))))
          '("A" "B"))
      `,
    },
    {
      name: "guard + raise (B first)",
      order: ["B", "A"] as const,
      expected: ["guard-A:A", "guard-B:B"],
      program: `
        (map
          (lambda (tag)
            (guard (e ((string? e) (string-append "guard-" tag ":" e)))
              (raise (wait-id tag))))
          '("A" "B"))
      `,
    },
  ])("concurrent map fibers keep independent handlers: $name", async ({ order, expected, program }) => {
    const gates: Record<string, ReturnType<typeof deferred<string>>> = {
      A: deferred<string>(),
      B: deferred<string>(),
    };
    const bothEntered = deferred<void>();
    const entered = new Set<string>();

    const portCap = EnvCapability.define("wave0/async-deferred-port", {
      symbols: (symbol, z) => ({
        "wait-id": symbol.rosetta`wait-id: deterministic deferred gate`(
          { input: [z.string], output: [z.string] },
          function (id) {
            entered.add(id);
            if (entered.size === 2) bothEntered.resolve();
            return gates[id]!.promise;
          },
        ),
      }),
    });

    const prevEngine = process.env.ARRIVAL_ENGINE;
    process.env.ARRIVAL_ENGINE = "ts";
    try {
      const runPromise = exec(program, { capabilities: [portCap] });
      await bothEntered.promise;
      gates[order[0]]!.resolve(order[0]);
      await Promise.resolve();
      await Promise.resolve();
      gates[order[1]]!.resolve(order[1]);

      const [result] = await runPromise;
      expect(result).toEqual(expected);
    } finally {
      if (prevEngine === undefined) delete process.env.ARRIVAL_ENGINE;
      else process.env.ARRIVAL_ENGINE = prevEngine;
    }
  });

  it("outer with-exception-handler survives async iterations inside reduce", async () => {
    const portCap = EnvCapability.define("wave0/reduce-async", {
      symbols: (symbol, z) => ({
        "async-echo": symbol.rosetta`async-echo: async passthrough`(
          { input: [z.number], output: [z.number] },
          async function (n) {
            return await Promise.resolve(n);
          },
        ),
      }),
    });

    const [res] = await exec(
      `
      (with-exception-handler
        (lambda (e) (+ e 100))
        (lambda ()
          (reduce
            (lambda (item acc)
              (+ acc (raise-continuable (async-echo item))))
            0
            '(1 2 3))))
      `,
      { capabilities: [portCap] },
    );
    expect(res).toBe(306);
  });
});

describe("Wave 0.3 — provenance non-interference law via .origin (Ruling 2b)", () => {
  const srcCap = EnvCapability.define("wave0/src", {
    symbols: (symbol, z) => ({
      s: symbol.rosetta`s: source number`({ input: [z.number], output: [z.number] }, function (n) {
        return n;
      }),
    }),
  });

  it("eval(P, unarmed), eval(P, EvalTrace), and eval(P, eagerStamps) agree on (eq? (cdr x) (cdr x)), memq, assq", async () => {
    const program = `
      (define x (list (s 1) (s 2) (s 3)))
      (define p (cdr x))
      (list
        (eq? (cdr x) (cdr x))
        (eqv? (cdr x) (cdr x))
        (pair? (memq p (list (list (s 9)) p)))
        (pair? (assq p (list (cons (cdr x) 'ok))))
        (eq? (list 1) (list 1)))
    `;
    const unarmed = (await exec(program, { capabilities: [srcCap] })).at(-1);
    const trace = new EvalTrace();
    const tracedState = await execState(program, { capabilities: [srcCap], tap: trace });
    const eager = (await exec(program, { capabilities: [srcCap], eagerStamps: true })).at(-1);

    expect(unarmed).toEqual([true, true, true, true, false]);
    expect(tracedState.values.at(-1)?.["arrival/toJS"]?.()).toEqual([true, true, true, true, false]);
    expect(eager).toEqual([true, true, true, true, false]);
  });

  it.each([
    ["APair", () => new APair(new AExact(1), new AExact(2))],
    ["AVector", () => new AVector([new AExact(1)])],
    ["AString", () => new AString("abc")],
    ["ADict", () => new ADict([[new ASymbol(":a"), new AExact(1)]])],
    ["ABytevector", () => new ABytevector([1, 2])],
    ["AJSObject", () => new AJSObject({ a: 1 })],
    ["AJSArray", () => new AJSArray([1, 2])],
  ] as readonly [string, () => AValue][])(
    "%s preserves eq?/eqv? identity across withProvenance clones while keeping fresh allocations distinct",
    (_name, make) => {
      const a = make();
      const cloned = a.withProvenance(new Set([42]));
      const fresh = make();
      expect(eq(a, cloned)).toBe(true);
      expect(eqv(a, cloned)).toBe(true);
      expect(eq(a, fresh)).toBe(false);
    },
  );
});

describe("Wave 0.4 — closed unrecorded external channels (gensym & AJSObject getter memoization)", () => {
  it("gensym carries provenanceMeta (all-source, effectful: false) and buildWireframe cuts (gensym) as a source node", async () => {
    await execOverFrame("1", { env: inferenceEnv.child("w0-gensym-seed") });
    const boundGensym = inferenceEnv.get("gensym") as ANativeProcedure;
    expect(boundGensym.provenanceMeta?.outputOrigin).toBe("all-source");
    expect(boundGensym.provenanceMeta?.effectful).toBe(false);

    const forms = await parse("(list (gensym) 1)");
    const wf = buildWireframe(forms, {
      classifier: classifierFromEnv(inferenceEnv),
      isBaseName: (name) => name !== "gensym" && inferenceEnv.get(name, { throwError: false }) !== undefined,
    });
    expect(wf.main.nodes.some((n) => n.kind === "source" && n.op === "gensym")).toBe(true);
  });

  it("AJSObject invokes getters at most once (including falsy & undefined) across withProvenance clones, and does not cache throws", async () => {
    let ticks = 0;
    let zeroTicks = 0;
    let falseTicks = 0;
    let emptyTicks = 0;
    let undefTicks = 0;
    let throwTicks = 0;

    const obj = new AJSObject({
      get tick() {
        ticks++;
        return ticks;
      },
      get zero() {
        zeroTicks++;
        return 0;
      },
      get nope() {
        falseTicks++;
        return false;
      },
      get empty() {
        emptyTicks++;
        return "";
      },
      get undef() {
        undefTicks++;
        return undefined;
      },
      get boom() {
        throwTicks++;
        throw new Error("getter-boom");
      },
    });

    const cloned = obj.withProvenance(new Set([7]));
    const first = obj.get("tick") as AExact;
    const second = cloned.get("tick") as AExact;
    expect(ticks).toBe(1);
    expect(first.valueOf()).toBe(1);
    expect(second.valueOf()).toBe(1);
    expect([...second.provenance]).toEqual([7]);

    expect(toJS(await obj.get("zero"))).toBe(0);
    expect(toJS(await cloned.get("zero"))).toBe(0);
    expect(zeroTicks).toBe(1);

    expect(toJS(await obj.get("nope"))).toBe(false);
    expect(toJS(await cloned.get("nope"))).toBe(false);
    expect(falseTicks).toBe(1);

    expect(toJS(await obj.get("empty"))).toBe("");
    expect(toJS(await cloned.get("empty"))).toBe("");
    expect(emptyTicks).toBe(1);

    expect(toJS(await obj.get("undef"))).toBeUndefined();
    expect(toJS(await cloned.get("undef"))).toBeUndefined();
    expect(undefTicks).toBe(1);

    expect(() => obj.get("boom")).toThrow("getter-boom");
    expect(() => cloned.get("boom")).toThrow("getter-boom");
    expect(throwTicks).toBe(2);
  });
});
