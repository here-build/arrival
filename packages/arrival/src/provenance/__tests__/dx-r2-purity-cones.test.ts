import { describe, expect, it } from "vitest";
import { EnvCapability } from "../../common/capability.js";
import type { SymbolProvenanceMeta } from "../../common/symbols/_bake.js";
import { ContractPurityError } from "../../errors.js";
import { exec, parse } from "../../eval/generator-exec.js";
import type { CallCtx } from "../../run/CallCtx.js";
import { classify, countCone, fullCone, validateCallbackEffects, type Classifier } from "../lineage.js";
import { buildWireframe } from "../wireframe/builder.js";

const SOURCE_META: SymbolProvenanceMeta = {
  effectful: true,
  outputOrigin: "all-source",
  sink: false,
  callables: [],
  parallelizing: false,
  outOfTime: false,
};

const MIXED_META: SymbolProvenanceMeta = {
  effectful: true,
  outputOrigin: "mixed",
  sink: false,
  callables: [],
  parallelizing: false,
  outOfTime: false,
};

const SINK_META: SymbolProvenanceMeta = {
  effectful: true,
  outputOrigin: "void",
  sink: true,
  callables: [],
  parallelizing: false,
  outOfTime: false,
};

const FAN_META: SymbolProvenanceMeta = {
  effectful: false,
  outputOrigin: "all-pipe",
  sink: false,
  callables: [{ kind: "positional", position: 0, parallelizing: true, outOfTime: false, effectful: undefined }],
  parallelizing: true,
  outOfTime: false,
};

const PURE_SLOT_HOF_META: SymbolProvenanceMeta = {
  effectful: false,
  outputOrigin: "all-pipe",
  sink: false,
  callables: [{ kind: "positional", position: 1, parallelizing: false, outOfTime: false, effectful: false }],
  parallelizing: false,
  outOfTime: false,
};

const EFF_SLOT_HOF_META: SymbolProvenanceMeta = {
  effectful: true,
  outputOrigin: "void",
  sink: true,
  callables: [{ kind: "positional", position: 0, parallelizing: false, outOfTime: false, effectful: true }],
  parallelizing: false,
  outOfTime: false,
};

const METAS: Record<string, SymbolProvenanceMeta> = {
  "fetch-user": SOURCE_META,
  "score-item": MIXED_META,
  "eff/source": SOURCE_META,
  "eff/sink": SINK_META,
  "log!": SINK_META,
  map: FAN_META,
  filter: FAN_META,
  "pure-apply": PURE_SLOT_HOF_META,
  "eff/each": EFF_SLOT_HOF_META,
};

const C: Classifier = { metaOf: (op) => METAS[op] };

describe("R2 Fix 2 — Adversarial purity gate (bypasses + positive controls + inverse slots)", () => {
  const bypassCases: readonly { readonly name: string; readonly code: string }[] = [
    // Factory / combinator functions
    {
      name: "local factory (make-cb) returning effectful lambda",
      code: `(define (make-cb) (lambda (x) (eff/source x))) (pure-apply xs (make-cb))`,
    },
    {
      name: "local value-define factory (define make-cb (lambda () ...))",
      code: `(define make-cb (lambda () (lambda (x) (eff/sink x) x))) (pure-apply xs (make-cb))`,
    },
    {
      name: "local combinator (wrap bad)",
      code: `(define (wrap f) (lambda (x) (f x))) (pure-apply xs (wrap (lambda (x) (eff/source x))))`,
    },
    {
      name: "local combinator (compose pure bad)",
      code: `(define (compose f g) (lambda (x) (f (g x)))) (pure-apply xs (compose (lambda (x) (+ x 1)) (lambda (x) (eff/source x))))`,
    },
    {
      name: "local combinator (compose bad pure)",
      code: `(define (compose f g) (lambda (x) (f (g x)))) (pure-apply xs (compose (lambda (x) (eff/sink x) x) (lambda (x) (+ x 1))))`,
    },
    {
      name: "let-bound combinator (compose pure bad)",
      code: `(let ((compose (lambda (f g) (lambda (x) (f (g x)))))) (pure-apply xs (compose (lambda (x) (+ x 1)) eff/source)))`,
    },
    // Multi-level curried IIFEs
    {
      name: "2-level curried IIFE returning effectful lambda",
      code: `(pure-apply xs (((lambda (a) (lambda (b) (lambda (x) (eff/source (+ x a b))))) 1) 2))`,
    },
    {
      name: "3-level curried IIFE capturing effectful arg at level 1",
      code: `(pure-apply xs ((((lambda (f) (lambda (a) (lambda (b) (lambda (x) (f (+ x a b)))))) (lambda (z) (eff/sink z) z)) 1) 2))`,
    },
    // cond => / case => / 1-element cond
    {
      name: "cond => forwarding effectful test lambda into identity lambda",
      code: `(pure-apply xs (cond ((lambda (x) (eff/source x)) => (lambda (f) f))))`,
    },
    {
      name: "cond => lambda returning effectful lambda",
      code: `(pure-apply xs (cond (1 => (lambda (n) (lambda (x) (eff/source (+ x n)))))))`,
    },
    {
      name: "cond => with bare identity proc and effectful test",
      code: `(pure-apply xs (cond ((lambda (x) (eff/source x)) => identity)))`,
    },
    {
      name: "cond 1-element clause returning effectful test lambda",
      code: `(pure-apply xs (cond ((lambda (x) (eff/source x)))))`,
    },
    {
      name: "case => returning effectful lambda",
      code: `(pure-apply xs (case k ((1) => (lambda (v) (lambda (x) (eff/source (+ x v)))))))`,
    },
    {
      name: "case => forwarding effectful key into lambda",
      code: `(pure-apply xs (case (lambda (x) (eff/source x)) ((1) => (lambda (f) f))))`,
    },
    // do and guard returning callables
    {
      name: "do exit clause returning effectful lambda",
      code: `(pure-apply xs (do ((i 0 (+ i 1))) ((= i 1) (lambda (x) (eff/source (+ x i))))))`,
    },
    {
      name: "do binding holding effectful lambda returned in exit clause",
      code: `(pure-apply xs (do ((fn (lambda (x) (eff/source x)))) (#t fn)))`,
    },
    {
      name: "guard body returning effectful lambda",
      code: `(pure-apply xs (guard (e (else (lambda (x) x))) (lambda (x) (eff/source x))))`,
    },
    {
      name: "guard clause returning effectful lambda",
      code: `(pure-apply xs (guard (e (else (lambda (x) (eff/sink x) x))) (lambda (x) x)))`,
    },
    // Capability aliases and (apply ...)
    {
      name: "direct capability alias via define",
      code: `(define my-pure-apply pure-apply) (my-pure-apply xs (lambda (x) (eff/source x)))`,
    },
    {
      name: "transitive capability alias via let",
      code: `(define alias1 pure-apply) (let ((alias2 alias1)) (alias2 xs (lambda (x) (eff/sink x) x)))`,
    },
    {
      name: "apply over direct capability with (list ...)",
      code: `(apply pure-apply xs (list (lambda (x) (eff/source x))))`,
    },
    {
      name: "apply over aliased capability with mixed prefix + (list ...)",
      code: `(let ((pa pure-apply)) (apply pa xs (list (lambda (x) (eff/sink x) x))))`,
    },
    {
      name: "apply over capability with quoted list",
      code: `(apply pure-apply xs '((lambda (x) (eff/source x))))`,
    },
  ];

  it.each(bypassCases)("validateCallbackEffects rejects $name", async ({ code }) => {
    const forms = await parse(code);
    expect(() => validateCallbackEffects(forms, C)).toThrow(ContractPurityError);
  });

  it("produces zero false positives on pure factories, combinators, curried IIFEs, cond/case/do/guard, aliases, and apply", async () => {
    const purePrograms = [
      `(define (make-cb) (lambda (x) x)) (pure-apply xs (make-cb))`,
      `(define (compose f g) (lambda (x) (f (g x)))) (pure-apply xs (compose (lambda (x) (+ x 1)) (lambda (x) (* x 2))))`,
      `(define (fact n) (if (= n 0) 1 (* n (fact (- n 1))))) (pure-apply xs (lambda (x) (fact x)))`,
      `(pure-apply xs (((lambda (a) (lambda (b) (lambda (x) (+ x a b)))) 1) 2))`,
      `(pure-apply xs (cond (flag => (lambda (v) (lambda (x) (+ x v))))))`,
      `(pure-apply xs (cond ((lambda (x) (+ x 1)) => identity)))`,
      `(pure-apply xs (cond ((lambda (x) (eff/source x)) => procedure?)))`,
      `(pure-apply xs (cond ((lambda (x) (eff/source x)) => (lambda (_) (lambda (y) y)))))`,
      `(pure-apply xs (case k ((1) => (lambda (v) (lambda (x) (+ x v))))))`,
      `(pure-apply xs (do ((i 0 (+ i 1))) ((= i 1) (lambda (x) (+ x i)))))`,
      `(pure-apply xs (guard (e (else (lambda (x) (+ x 1)))) (lambda (x) (* x 2))))`,
      `(define my-pa pure-apply) (my-pa xs (lambda (x) (+ x 1)))`,
      `(apply pure-apply xs (list (lambda (x) (+ x 1))))`,
      // Shadowing a capability alias or capability clears the alias
      `(let ((pure-apply (lambda (a b) a))) (pure-apply xs (lambda (x) (eff/source x))))`,
      `(define my-pa pure-apply) (let ((my-pa (lambda (a b) a))) (my-pa xs (lambda (x) (eff/source x))))`,
    ];
    for (const code of purePrograms) {
      const forms = await parse(code);
      expect(() => validateCallbackEffects(forms, C)).not.toThrow();
    }
  });

  it("enforces inverse effectful: true slot (eff/each) cleanly with factories and aliases", async () => {
    const validInverse = [
      `(define (s) (lambda (x) (eff/sink x))) (eff/each (s) xs)`,
      `(define (wrap f) (lambda (x) (f x))) (eff/each (wrap eff/sink) xs)`,
      `(eff/each (((lambda (a) (lambda (b) (lambda (x) (eff/sink (+ x a b))))) 1) 2) xs)`,
      `(apply eff/each (list (lambda (x) (eff/sink x)) xs))`,
    ];
    for (const code of validInverse) {
      const forms = await parse(code);
      expect(() => validateCallbackEffects(forms, C)).not.toThrow();
    }

    const invalidInverse = [
      `(define (s) (lambda (x) (+ x 1))) (eff/each (s) xs)`,
      `(define (compose f g) (lambda (x) (f (g x)))) (eff/each (compose (lambda (x) (+ x 1)) (lambda (x) (* x 2))) xs)`,
      `(define each-alias eff/each) (each-alias (lambda (x) x) xs)`,
      `(apply eff/each (list (lambda (x) x) xs))`,
    ];
    for (const code of invalidInverse) {
      const forms = await parse(code);
      expect(() => validateCallbackEffects(forms, C)).toThrow(ContractPurityError);
    }
  });
});

describe("R2 Fix 2 — buildWireframe opts.defineFormOf guard", () => {
  it("throws explicit TypeError when opts.defineFormOf is provided as a non-function", async () => {
    const forms = await parse("(+ 1 2)");
    const badOpts = {
      classifier: C,
      isBaseName: (n: string) => n === "+",
      defineFormOf: "not-a-function",
    } as unknown as Parameters<typeof buildWireframe>[1];

    expect(() => buildWireframe(forms, badOpts)).toThrow(TypeError);
    expect(() => buildWireframe(forms, badOpts)).toThrow(/defineFormOf must be a function/);
  });
});

describe("R2 Fix 2 — Static cones for source captures & subst-bound fan closures", () => {
  it("preserves captured outer source cone in map fullCone while countCone prunes map template", async () => {
    const [ast] = await parse(`(let ((u (fetch-user "alice"))) (map (lambda (x) (score-item x (:score u))) xs))`);
    const node = classify(ast, C);
    const bindings = { xs: [1], "fetch-user": [2], "score-item": [3] };
    expect(fullCone(node, bindings)).toEqual([1, 2, 3]);
    expect(countCone(node, bindings)).toEqual([1]);
  });

  it("keeps captured outer source cone in both fullCone and countCone for non-length-preserving filter", async () => {
    const [ast] = await parse(`(let ((u (fetch-user "alice"))) (filter (lambda (x) (score-item x (:score u))) xs))`);
    const node = classify(ast, C);
    const bindings = { xs: [1], "fetch-user": [2], "score-item": [3] };
    expect(fullCone(node, bindings)).toEqual([1, 2, 3]);
    expect(countCone(node, bindings)).toEqual([1, 2, 3]);
  });

  it("recovers nested source inside pure pipe/field in map template for fullCone while countCone prunes it", async () => {
    const [ast] = await parse(`(map (lambda (x) (norm (:tag (fetch-user x)))) xs)`);
    const node = classify(ast, C);
    const bindings = { xs: [10], "fetch-user": [20] };
    expect(fullCone(node, bindings)).toEqual([10, 20]);
    expect(countCone(node, bindings)).toEqual([10]);
  });

  it("keeps all-source as a genesis barrier while mixed preserves provenance-bearing input children", async () => {
    const [srcAst] = await parse(`((lambda (x) (fetch-user x)) (eff/source 1))`);
    const srcNode = classify(srcAst, C);
    expect(fullCone(srcNode, { "fetch-user": [2], "eff/source": [4] })).toEqual([2]);

    const [mixedAst] = await parse(`((lambda (x) (score-item x)) (eff/source 1))`);
    const mixedNode = classify(mixedAst, C);
    expect(fullCone(mixedNode, { "score-item": [2], "eff/source": [4] })).toEqual([2, 4]);
  });

  it("extracts fan template for let-bound closure symbol (subst-bound fan closure)", async () => {
    const [ast] = await parse(`(let ((fn (lambda (x) (score-item x 1)))) (map fn xs))`);
    const node = classify(ast, C);
    const bindings = { xs: [10], "score-item": [20] };
    expect(fullCone(node, bindings)).toEqual([10, 20]);
    expect(countCone(node, bindings)).toEqual([10]);
  });
});
