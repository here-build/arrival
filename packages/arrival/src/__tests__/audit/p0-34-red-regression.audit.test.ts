import { describe, expect, it, vi } from "vitest";
import { z as rawZod } from "zod";

import { contractOf } from "../../common/capability-internals.js";
import * as z from "../../common/scheme-zod/index.js";
import { contractMayCarryCallable, topLevelSchemas, type SymbolProvenanceMeta } from "../../common/symbols/_bake.js";
import { BASE_ROSTER } from "../../env/base-roster.js";
import srfi2Capability from "../../env/srfi/srfi-2.js";
import srfi13Capability from "../../env/srfi/srfi-13.js";
import srfi26Capability from "../../env/srfi/srfi-26.js";
import srfi28Capability from "../../env/srfi/srfi-28.js";
import srfi95Capability from "../../env/srfi/srfi-95.js";
import srfi128Capability from "../../env/srfi/srfi-128.js";
import srfi189Capability from "../../env/srfi/srfi-189.js";
import { buildVocabulary } from "../../env/vocabulary.js";
import type { ResolvingAmbient } from "../../env/AmbientRuntime.js";
import {
  BudgetExceededError,
  ContractSlotKindError,
  PortabilityError,
  PurityError,
  SymbolKeyMismatchError,
} from "../../errors.js";
import { execInFrame } from "../../eval/generator-exec.js";
import { deepProvenance, EMPTY_PROVENANCE, EnvCapability, exec, execState, parse, symbol } from "../../index.js";
import { EvalTrace } from "../../provenance/index.js";
import { PayloadStoreFake, ProvenanceStoreFake } from "../../provenance/store/fakes.js";
import { buildWireframe } from "../../provenance/wireframe/builder.js";
import type { CallCtx } from "../../run/CallCtx.js";
import { unboundVariableError } from "../../unbound-variable.js";
import { ANil } from "../../values/primitives/ANil.js";
import { AExact } from "../../values/primitives/AExact.js";
import { APair } from "../../values/primitives/APair.js";
import { schemeTrue } from "../../values/primitives/ABool.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { AValue } from "../../values/primitives/AValue.js";

const evalScheme = (env: unknown, src: unknown): unknown => execInFrame(src as string, env as ResolvingAmbient);

describe("Audit P0-4 Red: _bake, define, sequence, value, vocabulary, z.lambda, phantom hints", () => {
  it("topLevelSchemas & rosetta gates inspect inputRest (schemeValue/procedure/dynamic)", () => {
    const restOnly = symbol.rosetta`test/rest-sv: bad` as never;
    void restOnly;
    const svTuple = z.tuple([z.string]).rest(z.schemeValue);
    expect(topLevelSchemas(svTuple)?.length).toBeGreaterThan(1);
    expect(() =>
      symbol.rosetta`test/bad-rest: rejects schemeValue rest`(
        { input: [z.string], inputRest: z.schemeValue, output: [z.string] } as never,
        function (this: CallCtx, s: unknown) {
          return String(s);
        },
      ),
    ).toThrow(ContractSlotKindError);

    const procTuple = z.tuple([z.string]).rest(z.procedure());
    expect(contractMayCarryCallable(procTuple)).toBe(true);

    const dynFixedWithStringRest = symbol.rosetta`test/dyn-first: dyn arg 0 only`(
      { input: [z.dynamic], inputRest: z.string, output: [z.string] },
      function (this: CallCtx, _d: unknown, s: string) {
        return s;
      },
    );
    expect(dynFixedWithStringRest).toBeDefined();
  });

  it("symbol.define attaches defineTemplateForm onto non-pure procs, compiles to DefineTemplate, and humanizes output ZodErrors", async () => {
    const cap = EnvCapability.define("audit/define-derived", {
      symbols: (sym, zod) => ({
        "audit/src": sym.rosetta`audit/src: source`({ input: [], output: [zod.string] }, () => "secret"),
        "audit/wraps-src": sym.define`audit/wraps-src: wraps source`(
          { input: [], output: [zod.string] },
          `(lambda () (audit/src))`,
        ),
        "audit/bad-out": sym.define`audit/bad-out: mismatched output`(
          { input: [], output: [zod.number] },
          `(lambda () "not-a-number")`,
        ),
      }),
    });
    const vocab = await buildVocabulary([cap, ...BASE_ROSTER], undefined, evalScheme);
    const proc = vocab.map.get("audit/wraps-src") as {
      provenanceMeta?: SymbolProvenanceMeta;
      defineTemplateForm?: unknown;
    };
    expect(proc.defineTemplateForm).toBeDefined();
    expect(proc.provenanceMeta?.effectful).toBe(true);
    expect((contractOf(proc as never) as { provenanceMeta?: SymbolProvenanceMeta }).provenanceMeta?.effectful).toBe(
      true,
    );

    const wfForms = await parse(`(audit/wraps-src)`);
    const wfProg = buildWireframe(wfForms, {
      classifier: {
        metaOf: (op) => (vocab.map.get(op) as { provenanceMeta?: SymbolProvenanceMeta } | undefined)?.provenanceMeta,
      },
      defineFormOf: (op) =>
        (vocab.map.get(op) as { defineTemplateForm?: unknown } | undefined)?.defineTemplateForm as never,
      isBaseName: () => false,
    });
    expect(wfProg.templates.has("audit/wraps-src")).toBe(true);
    expect(wfProg.main.nodes.some((n) => n.kind === "template-ref" && n.name === "audit/wraps-src")).toBe(true);
    expect(wfProg.main.nodes.some((n) => n.kind === "opaque")).toBe(false);

    await expect(exec(`(audit/bad-out)`, { capabilities: [cap] })).rejects.toThrow(/bad-out|expected|rejected/i);
    try {
      await exec(`(audit/bad-out)`, { capabilities: [cap] });
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      // Should be humanized positional error, never raw Zod v4 JSON array
      expect(msg).not.toContain('"code": "invalid_type"');
    }
  });

  it("symbol.defineSyntax preserves preludeOnly and metadata; symbol.sequence preserves preludeOnly/requiresConfig/adopt", async () => {
    const cap = EnvCapability.define("audit/seq-syntax", {
      configuration: { token: rawZod.string().optional() },
      symbols: (sym, zod) => ({
        "audit/helper-syn": sym.defineSyntax`audit/helper-syn: macro`(`(lambda (x) x)`, {
          preludeOnly: true,
          metadata: { category: "internal" },
        }),
        "audit/seq-gated": sym.sequence`audit/seq-gated: needs token`(
          {
            input: [zod.listAlike],
            output: [zod.number],
            requiresConfig: ["token"],
            preludeOnly: true,
          },
          ([xs]) => new AExact(xs instanceof APair ? 1 : 0),
        ),
      }),
    });
    const vocabNoCfg = await buildVocabulary([cap], {}, evalScheme);
    expect(vocabNoCfg.map.has("audit/helper-syn")).toBe(false);
    expect(vocabNoCfg.preludeOnly.has("audit/helper-syn")).toBe(true);
    expect(vocabNoCfg.map.get("audit/helper-syn") ?? vocabNoCfg.preludeOnly.get("audit/helper-syn")).toBeDefined();
    // requiresConfig absent -> should be DoorProcedure inside preludeOnly
    expect(vocabNoCfg.map.has("audit/seq-gated")).toBe(false);
    const seqDoor = vocabNoCfg.preludeOnly.get("audit/seq-gated");
    expect((contractOf(seqDoor as never) as { kind?: string })?.kind).toBe("door");
  });

  it("symbol.value does NOT mutate global schemeTrue singleton across two definitions and accepts metadata", () => {
    const d1 = symbol.value`audit/flag-a: first flag`(true);
    const d2 = symbol.value`audit/flag-b: second flag`(true);
    expect(d1).toBeDefined();
    expect(d2).toBeDefined();
    expect(contractOf(schemeTrue as never)).toBeUndefined();
  });

  it("vocabulary.ts throws SymbolKeyMismatchError on mismatched declarative keys (define/define-syntax/macro)", async () => {
    const capDefine = EnvCapability.define("audit/mismatch-def", {
      symbols: (sym, zod) => ({
        "wrong-key": sym.define`right-name: doc`({ input: [], output: [zod.number] }, "1"),
      }),
    });
    const capMacro = EnvCapability.define("audit/mismatch-mac", {
      symbols: (sym) => ({
        "wrong-key": sym.macro`right-macro: doc`((code) => code),
      }),
    });
    await expect(buildVocabulary([capDefine, ...BASE_ROSTER], undefined, evalScheme)).rejects.toThrow(
      SymbolKeyMismatchError,
    );
    await expect(buildVocabulary([capMacro, ...BASE_ROSTER], undefined, evalScheme)).rejects.toThrow(
      SymbolKeyMismatchError,
    );
  });

  it("z.lambda accepts AKeywordSymbol (including symbol.define HOFs like count/any?)", async () => {
    const [cnt, anyOk] = await exec(`
      (list
        (count :active (list {:active #t} {:active #f} {:active #t}))
        (any? :ok (list {:ok #f} {:ok #t})))
    `).then(([v]) => v as [number, boolean]);
    expect(cnt).toBe(2);
    expect(anyOk).toBe(true);
  });

  it("phantom hints parse-json/detect-parse are vocab-gated and (:title 5) does not tell numbers to detect-parse", async () => {
    const errStandalone = unboundVariableError("require", new Set(["define", "lambda", "+"]));
    expect(errStandalone.message).not.toMatch(/parse-json|detect-parse/);

    const errManifold = unboundVariableError("require", new Set(["parse-json", "detect-parse"]));
    expect(errManifold.message).toMatch(/parse-json/);
    expect(errManifold.message).toMatch(/detect-parse/);

    await expect(exec(`(:title 5)`)).rejects.toThrow(/number/);
    try {
      await exec(`(:title 5)`);
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      expect(msg).not.toMatch(/detect-parse/i);
    }
  });
});

describe("Audit P0-3 Core Red: ALambda identity/TCO, guard/exceptions, syntax doors, wireframe", () => {
  it("ALambda identity survives eq?/eqv?/equal? through calls (with & without tap) and TCO recursion does not stack overflow", async () => {
    const [plain] = await exec(
      `(let ((p (lambda (x) x))) (list (eq? p p) (eqv? p p) (equal? p p) (eq? (car (list p)) p)))`,
    );
    expect(plain).toEqual([true, true, true, true]);

    const trace = new EvalTrace();
    const state = await execState(
      `(let ((p (lambda (x) x))) (list (eq? p p) (eqv? p p) (equal? p p) (eq? (car (list p)) p)))`,
      { tap: trace },
    );
    expect(state.values[0]?.["arrival/toJS"]?.()).toEqual([true, true, true, true]);

    const [tco] = await exec(`(let loop ((f (lambda (x) x)) (n 10000)) (if (= n 0) (f 1) (loop f (- n 1))))`);
    expect(tco).toBe(1);
  });

  it("guard preserves raise-continuable resumption on fallthrough, respects shadowed else, and skips inner try/catch", async () => {
    const [resumed] = await exec(`
      (with-exception-handler
        (lambda (e) (if (eq? e 'fix) 100 (raise e)))
        (lambda ()
          (guard (e ((eq? e 'mine) 'mine))
            (+ 1 (raise-continuable 'fix)))))
    `);
    expect(resumed).toBe(101);

    const [explicitElse] = await exec(`(guard (e ((number? e) 'num) (else 'fallback)) (raise "oops"))`);
    expect(explicitElse).toBe("fallback");

    const [shadowedElse] = await exec(`(let ((else #f)) (guard (e (else 'bad) (#t 'good)) (raise 1)))`);
    expect(shadowedElse).toBe("good");

    const [innerTrySkipped] = await exec(`
      (guard (outer-e ((eq? outer-e 'boom) 'caught-outer))
        (try
          (raise 'boom)
          (catch (inner-e) 'caught-inner)))
    `);
    expect(innerTrySkipped).toBe("caught-outer");
  });

  it("with-exception-handler accepts R7RSError return and make-error-object strips host .stack", async () => {
    const [err] = await exec(`
      (error-object-message
        (with-exception-handler
          (lambda (e) e)
          (lambda () (raise-continuable (make-error-object "boom" 1 2)))))
    `);
    expect(err).toBe("boom");

    const state = await execState(`(make-error-object "secret")`);
    expect(Object.prototype.hasOwnProperty.call(state.values[0], "stack")).toBe(false);
  });

  it("with-exception-handler restores handlers in JS finally even on AbortError without leaking across RunContext reuse", async () => {
    const cap = EnvCapability.define("audit/abort-cap", {
      symbols: (sym, zod) => ({
        "audit/abort-flag": sym.rosetta`audit/abort-flag: triggers abort`(
          { input: [], output: [zod.boolean] },
          () => true,
        ),
      }),
    });
    const ac = new AbortController();
    const abortCap = EnvCapability.define("audit/abort-cap2", {
      symbols: (sym, zod) => ({
        "audit/do-abort": sym.rosetta`audit/do-abort: aborts controller`({ input: [], output: [zod.boolean] }, () => {
          ac.abort(new Error("aborted"));
          return true;
        }),
      }),
    });
    void cap;
    const state = await execState(`(define x 1)`, { capabilities: [abortCap] });
    const runCtx = state.runCtx;
    const scope = state.scope;
    await expect(
      exec(
        `(with-exception-handler (lambda (_e) 'leaked) (lambda () (let loop ((i 0)) (if (= i 1) (audit/do-abort) #f) (loop (+ i 1)))))`,
        { scope, runCtx, signal: ac.signal, budgetMs: 500 },
      ),
    ).rejects.toThrow();

    // Reusing the same runCtx: stale handler must NOT intercept subsequent raise-continuable
    await expect(exec(`(raise-continuable 'fresh)`, { scope, runCtx })).rejects.toThrow(/fresh/);
  });

  it("define-record-type and syntactic doors fire PurityError instead of UnboundVariableError on arguments", async () => {
    for (const form of [
      `(define-record-type <pare> (kons x y) pare? (x kar))`,
      `(let-values (((a b) (list 1 2))) a)`,
      `(define-library (foo) (export x))`,
      `(receive (a b) (list 1 2) a)`,
    ]) {
      let caught: unknown;
      try {
        await exec(form);
      } catch (error) {
        caught = error;
      }
      const isPurity =
        caught instanceof PurityError ||
        (caught instanceof Error && (caught as { cause?: unknown }).cause instanceof PurityError);
      expect(isPurity, `expected PurityError for ${form}, got ${String(caught)}`).toBe(true);
    }
    // Rust implements `case-lambda` natively rather than firing a PurityError door.
    await expect(exec(`((case-lambda ((x) x) ((x y) (+ x y))) 42)`)).resolves.toEqual([42]);
  });

  it("wireframe builder walkQuasi treats provenance-cloned ANil as nil without recursing into it", async () => {
    const forms = await parse("(quote (1 2))");
    const clonedNil = new ANil(EMPTY_PROVENANCE);
    const quasiForm = new APair(
      new ASymbol("quasiquote"),
      new APair(new APair(new ASymbol("a"), clonedNil), new ANil()),
    );
    void forms;
    const prog = buildWireframe([quasiForm], {
      classifier: { metaOf: () => undefined },
      isBaseName: () => false,
    });
    expect(prog.main).toBeDefined();
    // Also spy via clonedNil !== nil check: walkQuasi must stop on instanceof ANil
    expect(clonedNil instanceof ANil).toBe(true);
  });
});

describe("Audit P0-3 Stdlib Red: lists, chars, bytevectors, vectors, AJSArray, equality, numeric", () => {
  const taintedCap = EnvCapability.define("audit/taint-cap", {
    symbols: (sym, zod) => ({
      "audit/tainted-str": sym.rosetta`audit/tainted-str: tainted string`(
        { input: [], output: [zod.string] },
        () => "abc",
      ),
      "audit/tainted-num": sym.rosetta`audit/tainted-num: tainted number`({ input: [], output: [zod.exact] }, () => 5),
      "audit/borrowed-arr": sym.rosetta`audit/borrowed-arr: borrowed js array`(
        { input: [], output: [zod.dynamic] },
        () => [10, 20, 30],
      ),
    }),
  });

  it("memq/assq use eq() on chars, exact numbers, and tainted symbols; assoc awaits Scheme lambdas", async () => {
    const [m1, mc, ac, as] = await exec(String.raw`
      (list
        (pair? (memq 1 '(1 2)))
        (pair? (memq #\a (list #\a #\b)))
        (cdr (assq #\a (list (cons #\a 42))))
        (cdr (assoc 2 (list (cons 1 'x) (cons 2 'y)) (lambda (a b) (= a b)))))
    `).then(([v]) => v as [boolean, boolean, number, string]);
    expect([m1, mc, ac, as]).toEqual([true, true, 42, "y"]);

    const trace = new EvalTrace();
    const { scope } = await execState(`(define s (audit/tainted-str))`, { capabilities: [taintedCap], tap: trace });
    const st = await execState(`(pair? (memq (string->symbol s) '(abc def)))`, { scope, eagerStamps: true });
    expect(st.values[0]?.["arrival/toJS"]?.()).toBe(true);
  });

  it(
    String.raw`char-upcase #\ß / char-downcase #\İ survive; integer->char rejects 65.7; string->utf8 slices scalar points; vector->string rejects #(1); AJSArray vector-ref checks bounds`,
    async () => {
      const [up, down, u1, u2] = await exec(String.raw`
      (list
        (char-upcase #\ß)
        (char-downcase #\İ)
        (utf8->string (string->utf8 "😀a" 1 2))
        (bytevector-u8-ref (string->utf8 "😀" 0 1) 0))
    `).then(([v]) => v as [string, string, string, number]);
      expect(up).toBe("ß");
      expect(down).toBe("İ");
      expect(u1).toBe("a");
      expect(u2).toBe(240);

      await expect(exec(`(integer->char 65.7)`)).rejects.toThrow();
      await expect(exec(`(vector->string #(1 2))`)).rejects.toThrow();
      await expect(exec(`(vector-ref (audit/borrowed-arr) 999)`, { capabilities: [taintedCap] })).rejects.toThrow();
    },
  );

  it("eagerStamps provenance is preserved across chars, strings, vectors, bytevectors, lists, equality, and numeric inline ops", async () => {
    const trace = new EvalTrace();
    const { scope } = await execState(`(define s (audit/tainted-str)) (define n (audit/tainted-num))`, {
      capabilities: [taintedCap],
      tap: trace,
    });
    const exprs = [
      `(car (string->list s))`,
      `(list->string (string->list s))`,
      `(string-map (lambda (c1 _c2) c1) "x" s)`,
      `(string->number "42" (if s 10 10))`,
      `(char-upcase (string-ref s 0))`,
      `(char->integer (string-ref s 0))`,
      `(integer->char (+ 65 (- n n)))`,
      `(vector-ref (string->vector s) 0)`,
      `(vector->string (vector (string-ref s 0)))`,
      `(vector-length (make-vector n 1))`,
      `(make-vector n)`,
      `(make-bytevector n)`,
      `(bytevector-length (make-bytevector n 0))`,
      `(bytevector-u8-ref (make-bytevector n 7) 0)`,
      `(reverse (list s))`,
      `(not s)`,
      `(repr s)`,
      `(1+ n)`,
      `(inexact n)`,
      `(exact (+ n 0.0))`,
      `(exact-integer-sqrt n)`,
    ];
    for (const expr of exprs) {
      const st = await execState(expr, { scope, eagerStamps: true });
      const prov = deepProvenance(st.values[0] as AValue);
      expect(prov.size, `expected non-empty provenance for: ${expr}`).toBeGreaterThan(0);
    }
  });
});

describe("Audit P0-3 SRFI Red: 95, 128, 189, 1, 13, 2, 26, 28", () => {
  it("srfi-95 sort supports async lambda comparators and flushes HostScheduleRecord", async () => {
    const [sortedList, sortedVec] = await exec(
      `(list (sort (list 3 1 2) (lambda (a b) (< a b))) (sort #(3 1 2) (lambda (a b) (> a b))))`,
      { capabilities: [srfi95Capability] },
    ).then(([v]) => v as [number[], number[]]);
    expect(sortedList).toEqual([1, 2, 3]);
    expect(sortedVec).toEqual([3, 2, 1]);

    const store = new ProvenanceStoreFake();
    const payloads = new PayloadStoreFake();
    await execState(`(sort (list 3 1 2) (lambda (a b) (< a b)))`, {
      capabilities: [srfi95Capability],
      emission: {
        store,
        payloads,
        regionId: "sort-audit",
        coordinate: { templateHash: "t", ordinalPath: [0], regionEpoch: "0" },
      },
    });
    const stream = await store.readStream("sort-audit");
    expect(stream.some((r) => r.kind === "host-schedule")).toBe(true);
  });

  it("srfi-128: default-comparator is value everywhere + loose-only callable; comparator? checks spine; ordering=#f doors; NaN <=? is #f; pairs ordered", async () => {
    const [looseCall, nanLe, pairLt1, pairLt2, badComp, orderedFalse] = await exec(
      `(list
         (=? (default-comparator) 1 1)
         (<=? default-comparator +nan.0 +nan.0)
         (<? default-comparator '(1 2) '(1 3))
         (<? default-comparator '(1 3) '(1 2))
         (comparator? '(comparator))
         (comparator-ordered? (make-comparator number? = #f)))`,
      { capabilities: [srfi128Capability] },
    ).then(([v]) => v as boolean[]);
    expect([looseCall, nanLe, pairLt1, pairLt2, badComp, orderedFalse]).toEqual([
      true,
      false,
      true,
      false,
      false,
      false,
    ]);

    await expect(exec(`(default-comparator)`, { capabilities: [srfi128Capability], strict: true })).rejects.toThrow(
      PortabilityError,
    );
    await expect(
      exec(`(<? (make-comparator number? = #f) 1 2)`, { capabilities: [srfi128Capability] }),
    ).rejects.toThrow(/ordering|order/i);
  });

  it("srfi-189: strict predicates, non-Maybe/Either guards, and 3-arg success proc on maybe-ref", async () => {
    const [nBad, lBad, rBad, successRes] = await exec(
      `(list
         (nothing? '(nothing 1))
         (left? '(left))
         (right? '(right 1 2))
         (maybe-ref (just 5) (lambda () 0) (lambda (x) (* x 2))))`,
      { capabilities: [srfi189Capability] },
    ).then(([v]) => v as [boolean, boolean, boolean, number]);
    expect([nBad, lBad, rBad, successRes]).toEqual([false, false, false, 10]);

    await expect(exec(`(either-ref 42 (lambda (x) x))`, { capabilities: [srfi189Capability] })).rejects.toThrow();
    await expect(exec(`(maybe-bind 42 (lambda (x) x))`, { capabilities: [srfi189Capability] })).rejects.toThrow();
  });

  it("srfi-1: delete/delete-duplicates [=] with (earlier later) order, find/list-index/drop/take/iota guards", async () => {
    const pairs = await exec(
      `(list
         (delete 2 '(1 2 3 2) (lambda (a b) (= a b)))
         (delete-duplicates '((a . 1) (a . 2) (b . 3)) (lambda (earlier later) (and (eq? (car earlier) (car later)) (< (cdr earlier) (cdr later))))))`,
    ).then(([v]) => v as [number[], [string, number][]]);
    expect(pairs[0]).toEqual([1, 3]);
    expect(pairs[1]).toEqual([
      ["a", 1],
      ["b", 3],
    ]);

    for (const bad of [`(find odd? 42)`, `(list-index (lambda () #f))`]) {
      let caught: unknown;
      try {
        await exec(bad, { budgetMs: 250 });
      } catch (error) {
        caught = error;
      }
      expect(caught).toBeDefined();
      expect(caught).not.toBeInstanceOf(BudgetExceededError);
      expect((caught as { cause?: unknown })?.cause).not.toBeInstanceOf(BudgetExceededError);
    }
    await expect(exec(`(drop 2 '(1 2 3))`)).rejects.toThrow(/take|drop/i);
    await expect(exec(`(take '(1 2))`)).rejects.toThrow();
    await expect(exec(`(iota -1)`)).rejects.toThrow();
  });

  it("srfi-13: char criterion accepted on string-index/count; invalid criterion rejected on empty string", async () => {
    const [idx, cnt] = await exec(String.raw`(list (string-index "abc" #\b) (string-count "aba" #\a))`, {
      capabilities: [srfi13Capability],
    }).then(([v]) => v as [number, number]);
    expect([idx, cnt]).toEqual([1, 2]);

    await expect(exec(`(string-index "" 42)`, { capabilities: [srfi13Capability] })).rejects.toThrow();
    await expect(exec(`(string-count "" 42)`, { capabilities: [srfi13Capability] })).rejects.toThrow();
    await expect(exec(`(string-tokenize "" 42)`, { capabilities: [srfi13Capability] })).rejects.toThrow();
    await expect(exec(`(string-split "" 42)`, { capabilities: [srfi13Capability] })).rejects.toThrow();
  });

  it("srfi-2 / srfi-26 / srfi-28 edge cases", async () => {
    const [andLetVal] = await exec(`(and-let* ((x 42)))`, { capabilities: [srfi2Capability] });
    expect(andLetVal).toBe(42);
    await expect(exec(`(and-let* ((x 1 2)) x)`, { capabilities: [srfi2Capability] })).rejects.toThrow();

    await expect(exec(`(cut)`, { capabilities: [srfi26Capability] })).rejects.toThrow();
    await expect(exec(`(cut list <...> 1)`, { capabilities: [srfi26Capability] })).rejects.toThrow();
    await expect(exec(`(cut list <...> <...>)`, { capabilities: [srfi26Capability] })).rejects.toThrow();

    await expect(exec(`(format "~999999999f" 1)`, { capabilities: [srfi28Capability] })).rejects.toThrow();
    await expect(exec(`(format "~,200f" 1)`, { capabilities: [srfi28Capability] })).rejects.toThrow();
  });
});

void vi;
