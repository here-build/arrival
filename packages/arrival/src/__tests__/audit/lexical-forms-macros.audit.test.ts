import { describe, expect, it } from "vitest";

import { overridableCapability, schemaCapability } from "../../capabilities/index.js";
import { ResolvingAmbient } from "../../env/AmbientRuntime.js";
import { NotCallableError, PurityError, SpecialFormShapeError, UnboundVariableError } from "../../errors.js";
import { execExprOverFrame } from "../../eval/generator-exec.js";
import { EnvCapability, exec, execState, parse } from "../../index.js";
import { EvalTrace, buildWireframe, classify, type Classifier } from "../../provenance/index.js";
import type { SymbolProvenanceMeta } from "../../common/symbols/_bake.js";
import { freeVars } from "../../provenance/wireframe/free-vars.js";
import { StaticValidationError } from "../../static-validation/validate-program.js";
import { printValue } from "../../values/print.js";
import { APair } from "../../values/primitives/APair.js";
import { ASymbol } from "../../values/primitives/ASymbol.js";
import { CONSTANT_CTX } from "../../run/RunContext.js";

function errorCodes(err: unknown): string[] {
  const codes: string[] = [];
  for (let cur = err; cur instanceof Error; cur = cur.cause as Error | undefined) {
    const code = (cur as { code?: unknown }).code;
    if (typeof code === "string") codes.push(code);
  }
  return codes;
}

async function expectDoor(src: string, code: string | RegExp, msgPattern?: RegExp): Promise<Error> {
  try {
    await exec(src);
    throw new Error(`Expected \`${src}\` to fail with ${String(code)}, but it succeeded`);
  } catch (error) {
    expect(error).toBeInstanceOf(Error);
    const err = error as Error;
    const codes = errorCodes(err);
    if (typeof code === "string") {
      expect(codes, `Actual message: ${err.message}`).toContain(code);
    } else {
      expect(
        codes.some((c) => code.test(c)),
        `Actual codes=${JSON.stringify(codes)} msg=${err.message}`,
      ).toBe(true);
    }
    if (msgPattern) expect(err.message).toMatch(msgPattern);
    return err;
  }
}

async function expectPurityDoor(src: string): Promise<Error> {
  try {
    await exec(src);
    throw new Error(`Expected \`${src}\` to throw PurityError, but it succeeded`);
  } catch (error) {
    expect(error).toBeInstanceOf(PurityError);
    return error as Error;
  }
}

describe("Wave 0 — Sandbox Boundary: unhygienic macros host-only, never in Scheme", () => {
  it("positive: host EnvCapability can define an unhygienic procedural macro via symbol.defineSyntax", async () => {
    const hostCap = EnvCapability.define("audit/host-macro", {
      symbols: (sym) => ({
        "host-anaphoric-if": sym.defineSyntax`host-anaphoric-if: binds 'it unhygienically for test`(
          "(lambda (test then else-arm) `(let ((it ,test)) (if it ,then ,else-arm)))",
        ),
        "host-vec-macro": sym.defineSyntax`host-vec-macro: returns quasiquoted [1 ,,x]`("(lambda (x) `[1 ,,x])"),
      }),
    });

    const [anaphoric, vecVal] = await exec(`(list (host-anaphoric-if (+ 20 22) it 0) (host-vec-macro (+ 3 4)))`, {
      capabilities: [hostCap],
    }).then((rs) => rs.at(-1) as [number, unknown]);

    expect(anaphoric).toBe(42);
    expect(vecVal).toEqual([1, 7]);
  });

  it("negative: host Macro quasiquoted {:a ,,x} evaluates inner forms and stamps spans for EvalTap", async () => {
    const hostCap = EnvCapability.define("audit/host-span-macro", {
      symbols: (sym) => ({
        "host-wrap": sym.defineSyntax`host-wrap: builds {:v (+ x 1)}`("(lambda (x) `{:v (+ ,x 1)})"),
      }),
    });
    const trace = new EvalTrace();
    const { values } = await execState(`(host-wrap (+ 40 1))`, { capabilities: [hostCap], tap: trace });
    expect(values.at(-1)?.["arrival/toJS"]?.()).toEqual({ v: 42 });
    const plusInvocations = trace.invocationLog.filter(
      (i) => i.node instanceof APair && i.node.car instanceof ASymbol && i.node.car.literal() === "+",
    );
    expect(plusInvocations.length).toBeGreaterThanOrEqual(2);
    expect(plusInvocations.every((i) => i.node instanceof APair && i.node.location !== undefined)).toBe(true);
  });

  it("negative: define-macro in Scheme throws PurityError door (no define-macro allowed or recommended)", async () => {
    const err = await expectPurityDoor(`(define-macro (m x) x)`);
    expect(err.message).toMatch(/define-syntax|syntax-rules/i);
    expect(err.message).not.toMatch(/use\s+`?\(define-macro/i);

    // Even in a minimal bare frame without stdlib packs, define-macro is not a kernel form.
    const bare = ResolvingAmbient.root("audit-bare-no-defmacro");
    const form = APair.fromArray(
      CONSTANT_CTX,
      [
        new ASymbol("define-macro"),
        APair.fromArray(CONSTANT_CTX, [new ASymbol("m"), new ASymbol("x")], false),
        new ASymbol("x"),
      ],
      false,
    );
    await expect(execExprOverFrame(form, { env: bare })).rejects.toThrow(UnboundVariableError);
  });

  it("negative: defmacro / syntax-case / syntax-parse / datum->syntax / syntax->datum throw PurityError and never suggest define-macro", async () => {
    const forms = [
      `(defmacro m (x) x)`,
      `(syntax-case 'x () (y y))`,
      `(syntax-parse 'x (y y))`,
      `(datum->syntax 'a 'b)`,
      `(syntax->datum 'a)`,
      `(define-for-syntax x 1)`,
      `(begin-for-syntax 1)`,
    ];
    for (const src of forms) {
      const err = await expectPurityDoor(src);
      expect(err.message).not.toMatch(/define-macro/i);
    }
  });

  it("negative: Racket procedural (define-syntax (m stx) stx) throws E-DEFINE-SYNTAX-PROCEDURAL without binding Lambda or mentioning define-macro", async () => {
    const err = await expectDoor(
      `(define-syntax (m stx) stx)`,
      "E-DEFINE-SYNTAX-PROCEDURAL",
      /syntax-rules|define-syntax-rule/i,
    );
    expect(err.message).not.toMatch(/define-macro/i);
  });
});

describe("Wave 0 — AKernelKeyword lexical shadowing, computed heads & 12 stdlib defineSyntax hygiene", () => {
  it("positive: (define => lambda) aliases kernel keyword as first-class value", async () => {
    const rs = await exec(`(define fn lambda) ((fn (x) (+ x 1)) 41)`);
    expect(rs.at(-1)).toBe(42);
  });

  it("negative: local bindings shadow lambda, if, define, begin, let, and top-level (define (cond x) ...)", async () => {
    const [lam, ifRes, defRes, begRes, topCond, myOrRes] = await exec(`
      (define (cond x) (+ x 1))
      (define-syntax my-or
        (syntax-rules ()
          ((my-or) #f)
          ((my-or e) e)
          ((my-or e1 e2 ...)
           (let ((temp e1))
             (if temp temp (my-or e2 ...))))))
      (list
        (let ((lambda (lambda () 99))) (lambda))
        (let ((if (lambda (a b c) (+ a b c)))) (if 1 2 3))
        (let ((define (lambda (a b) (+ a b)))) (define 10 20))
        (let ((begin (lambda (a b) (* a b)))) (begin 6 7))
        (cond 41)
        (let ((let (lambda _ 999)) (if (lambda _ 999))) (my-or #f 7)))
    `).then((rs) => rs.at(-1) as unknown[]);

    expect(lam).toBe(99);
    expect(ifRes).toBe(6);
    expect(defRes).toBe(30);
    expect(begRes).toBe(42);
    expect(topCond).toBe(42);
    expect(myOrRes).toBe(7);
  });

  it("negative: computed macro head ((id my-mac) 1) rejects with NotCallableError", async () => {
    const src = `
      (define-syntax my-mac (syntax-rules () ((_ x) (+ x 1))))
      (define (id x) x)
      ((id my-mac) 1)
    `;
    await expect(exec(src)).rejects.toThrow(NotCallableError);
  });

  it("negative: all 12 stdlib symbol.defineSyntax forms stay hygienic under hostile local shadowing", async () => {
    const [syntaxRes, guardOk, andLetRes, cutRes, threadRes, ovrRes] = await exec(
      `
      (let ((define 999) (let 999) (letrec 999))
        ((lambda ()
           (define-syntax plus1 (syntax-rules () ((_ x) (+ x 1))))
           (let-syntax ((twice (syntax-rules () ((_ x) (+ (plus1 x) (plus1 x))))))
             (letrec-syntax ((addn (syntax-rules ()
                                     ((_ 0 acc) acc)
                                     ((_ n acc) (+ n acc)))))
               (addn 3 (twice 4)))))))
      (let ((try 999) (begin 999) (catch 999) (cond 999) (else #f) (raise (lambda _ 'hijacked)))
        (guard (e ((error-object? e) 'caught))
          (error "boom")))
      (let ((begin 999) (let 999) (if 999))
        (and-let* ((and-let* 999) (a 2) (b (+ a 3))) (+ a b)))
      (let ((lambda 999) (apply 999) (let 999))
        (list ((cut + <> 10) 5) ((cute * <> 3) 4)))
      (let ((-> 999) (->> 999))
        (list (~> 1 (+ 2) (* 3)) (~>> 1 (- 5) (* 2))))
      (let ((define 999) (quote 999) (overridable/resolve 999))
        (define/overridable port (s/integer) 8080)
        port)
      `,
      { capabilities: [overridableCapability, schemaCapability] },
    );

    expect(syntaxRes).toBe(13);
    expect(guardOk).toBe("caught");
    expect(andLetRes).toBe(7);
    expect(cutRes).toEqual([15, 12]);
    expect(threadRes).toEqual([9, 8]);
    expect(ovrRes).toBe(8080);

    // Shadowing `else` or `raise` outside `guard` must NOT match guard's else branch or capture its fallback raise!
    await expect(
      exec(`(let ((else #f) (raise (lambda _ 'hijacked))) (guard (e (else 'shadowed-else)) (error "re-raised")))`),
    ).rejects.toThrow(/re-raised/);
  });
});

describe("Wave 0 — Auxiliary keywords shadowing, => applyability & Clojure cond/case doors", () => {
  it("positive: standard cond/case/try aux keywords work normally", async () => {
    const rs = await exec(`
      (list
        (cond (#f 'no) (else 'yes))
        (case 'b ((a) 1) ((b) 2) (else 3))
        (try (/ 10 2) (catch (e) 'err)))
    `);
    expect(rs.at(-1)).toEqual(["yes", 2, 5]);
  });

  it("negative: R7RS §4.2.1 shadowing of else, =>, catch preserves syntax-rules hygiene", async () => {
    const rs = await exec(`
      (define-syntax classify
        (syntax-rules ()
          ((classify x)
           (cond
             ((> x 0) 'pos)
             (else 'non-pos)))))
      (define-syntax classify-case
        (syntax-rules ()
          ((classify-case n)
           (case n
             ((1) 'one)
             (else 'other)))))
      (define-syntax pipe-arrow
        (syntax-rules ()
          ((pipe-arrow d)
           (cond (d => :a)))))
      (define-syntax try-safe
        (syntax-rules ()
          ((try-safe body)
           (try body (catch (e) 'hygienic-caught)))))
      (list
        (let ((=> #f)) (cond (#t => 'ok)))
        (let ((=> #f)) (case 2 ((2) => 'good)))
        (let ((else #f)) (cond (else 'bad) (#t 'good)))
        (let ((else #f)) (classify-case 99))
        (let ((catch +)) (try (catch 2 3) (finally 'ignored)))
        (let ((catch +)) (try-safe (/ 1 0)))
        (let ((else #f)) (classify -5))
        (let ((=> #f)) (pipe-arrow {:a 77})))
    `);
    expect(rs.at(-1)).toEqual(["ok", "good", "good", "other", 5, "hygienic-caught", "non-pos", 77]);
    await expect(exec(`(let ((else #f)) (case 2 (else 'bad) ((2) 'good)))`)).rejects.toThrow(SpecialFormShapeError);
    await expect(exec(`(let ((catch +)) (try (catch 2 3)))`)).rejects.toThrow(SpecialFormShapeError);
  });

  it("negative: cond and case => accept applyable :keyword (including else => :a) and reject non-applyable values", async () => {
    const [condKw, caseKw, caseElseKw, colonCond, colonCase] = await exec(`
      (list
        (cond ((dict :a 7) => :a))
        (case (dict :a 9) ((1) 'no) ((2) 'never) (else => :a))
        (case (dict :a 11) (else => :a))
        (cond (#f 'no) (:else 'yes))
        (case 2 ((1) 'one) (:else 'other)))
    `).then((rs) => rs.at(-1) as unknown[]);

    expect(condKw).toBe(7);
    expect(caseKw).toBe(9);
    expect(caseElseKw).toBe(11);
    expect(colonCond).toBe("yes");
    expect(colonCase).toBe("other");

    await expect(exec(`(cond (#f 'no) (:else 'yes))`, { strict: true })).rejects.toThrow();

    await expect(exec(`(cond (#t => 42))`)).rejects.toThrow(NotCallableError);
    await expect(exec(`(cond (#t => {:a 1}))`)).rejects.toThrow(NotCallableError);
    await expect(exec(`(define-syntax m (syntax-rules () ((_ x) x))) (cond (#t => m))`)).rejects.toThrow(
      NotCallableError,
    );
    await expect(exec(`(cond (#t =>))`)).rejects.toThrow(SpecialFormShapeError);
    await expect(exec(`(cond (#t => (lambda (x) x) 'extra))`)).rejects.toThrow(SpecialFormShapeError);
    await expect(exec(`(case {:a 1} (({:a 1}) 'hit))`)).rejects.toThrow(SpecialFormShapeError);
  });

  it("negative: flat Clojure cond fails upfront with E-COND-FLAT-CLAUSES instead of silently returning 0", async () => {
    await expectDoor(`(let ((x 5)) (cond (> x 0) "pos" (< x 0) "neg" :else "zero"))`, "E-COND-FLAT-CLAUSES", /cond/i);
  });
});

describe("Wave 0 — Macro containers ({...}, [...], :keyword), restore_data_gensyms, quasiquote & letrec-syntax", () => {
  it("negative: :keyword in syntax-rules templates and patterns does not become Symbol(#::kw) or pattern var", async () => {
    const rs = await exec(`
      (define-syntax kw-all
        (syntax-rules ()
          ((kw-all :a x) [:a x {:b (+ x 1)} (:v {:v 9})])
          ((kw-all :a x :a y) (+ x y))))
      (list
        (kw-all :a 10)
        (kw-all :a 3 :a 4))
    `);
    expect(rs.at(-1)).toEqual([[":a", 10, { b: 11 }, 9], 7]);
    // Also pattern (:a x) must NOT match (m 999 1)!
    await expect(exec(`(define-syntax only-a (syntax-rules () ((only-a :a x) x))) (only-a 999 1)`)).rejects.toThrow();
  });

  it("negative: ADict patterns & templates work order-independently and reject partial/unquote-mismatching dicts", async () => {
    const rs = await exec(`
      (define-syntax pick-ab
        (syntax-rules ()
          ((pick-ab {}) 'empty)
          ((pick-ab {:a x :b y}) {:sum (+ x y) :items [x y]})
          ((pick-ab {:k k} ...) (list {:k k} ...))))
      (list
        (pick-ab {})
        (pick-ab {:b 20 :a 10})
        (pick-ab {"a" 1 :b 2})
        (pick-ab {a: 3 b: 4})
        (pick-ab {:k 1} {:k 2}))
    `);
    expect(rs.at(-1)).toEqual([
      "empty",
      { sum: 30, items: [10, 20] },
      { sum: 3, items: [1, 2] },
      { sum: 7, items: [3, 4] },
      [{ k: 1 }, { k: 2 }],
    ]);

    // Extra static key or extra unquote-key entry must NOT match {:a x}
    await expect(
      exec(`(define-syntax just-a (syntax-rules () ((just-a {:a x}) x))) (just-a {:a 1 :b 2})`),
    ).rejects.toThrow();
    await expect(
      exec(`(define-syntax just-a (syntax-rules () ((just-a {:a x}) x))) (let ((k :b)) (just-a {:a 1,,k 2}))`),
    ).rejects.toThrow();
  });

  it("negative: template vector/dict lowering and nested ADict printValue stay hygienic and readable", async () => {
    const vecDictRes = await exec(`
      (define-syntax mk
        (syntax-rules ()
          ((mk x) (list [x (+ x 1)] {:v x}))))
      (let ((vector 999) (dict 999))
        (mk 5))
    `).then((rs) => rs.at(-1));
    expect(vecDictRes).toEqual([[5, 6], { v: 5 }]);

    const state = await execState(`{:a {:b [1 2]}}`);
    const printed = printValue(state.values[0]);
    expect(printed).not.toContain("[object Object]");
    expect(printed).toContain("1 2");
  });

  it("negative: restore_data_gensyms 3-mode FSM handles vectors, dicts, quasiquote, nested syntax-rules & outer->inner quotes", async () => {
    const rs = await exec(`
      (define (add1 n) (+ n 1))
      (define-syntax quote-vec (syntax-rules () ((_) '[free-sym])))
      (define-syntax quote-dict (syntax-rules () ((_) '{:a free-sym})))
      (define-syntax code-quoted-vec (syntax-rules () ((_ x) ['free-sym x])))
      (define-syntax qq-vec (syntax-rules () ((_ x) \`[free-sym ,,x])))
      (define-syntax qq-dict (syntax-rules () ((_ x) \`{:a free-sym :b ,x})))
      (define-syntax qq-const-vec (syntax-rules () ((_ x) \`#(free-sym ,(add1 x)))))
      (define-syntax unquote-under-quote (syntax-rules () ((_) '(unquote free-sym))))
      (define-syntax non-head-unquote (syntax-rules () ((_) '(a unquote b))))
      (define-syntax nested-qq (syntax-rules () ((_ x) \`\`(a ,,x ,b))))
      (define-syntax quote-hygiene-keep (syntax-rules () ((_) (let ((quote 1) (x 2)) (list quote x)))))
      (define-syntax inner-q (syntax-rules () ((_ y) 'y)))
      (define-syntax outer-q (syntax-rules () ((_) (let ((x 1)) (inner-q x)))))
      (list
        (equal? (quote-vec) '#(free-sym))
        (equal? (quote-dict) '{:a free-sym})
        (map symbol->string (vector->list (code-quoted-vec 'ok)))
        (let ((xs '(2 3)))
          (map (lambda (v) (if (symbol? v) (symbol->string v) v)) (vector->list (qq-vec 9))))
        (symbol->string (:a (qq-dict 8)))
        (:b (qq-dict 8))
        (let ((add1 (lambda _ 999)) (tmp 10))
          (list
            (map (lambda (v) (if (symbol? v) (symbol->string v) v)) (vector->list (qq-const-vec tmp)))
            (let ((tmp 999)) (vector-ref \`#(a ,tmp) 1))))
        (map symbol->string (unquote-under-quote))
        (map symbol->string (non-head-unquote))
        (let ((x 7)) (equal? (nested-qq x) '(quasiquote (a (unquote 7) (unquote b)))))
        (quote-hygiene-keep)
        (symbol->string (outer-q)))
    `);
    expect(rs.at(-1)).toEqual([
      true,
      true,
      ["free-sym", "ok"],
      ["free-sym", 9],
      "free-sym",
      8,
      [["free-sym", 11], 999],
      ["unquote", "free-sym"],
      ["a", "unquote", "b"],
      true,
      [1, 2],
      "x",
    ]);
  });

  it("negative: Racket bracketed syntax-rules, define-syntax-rule, BG5 strictness & {k v ...} door", async () => {
    const rs = await exec(`
      (define-syntax r-pipe
        (syntax-rules [=>]
          [(r-pipe x => f) (f x)]))
      (define-syntax-rule (swap-vec a b) [b a])
      (list (r-pipe 21 => (lambda (n) (* n 2))) (swap-vec 1 2))
    `);
    expect(rs.at(-1)).toEqual([42, [2, 1]]);

    await expect(
      exec(`(define-syntax only-vec (syntax-rules () ((only-vec [a b]) 'bracket))) (only-vec #(1 2))`),
    ).rejects.toThrow();
    await expect(
      exec(`(define-syntax only-const (syntax-rules () ((only-const #(a b)) 'hash))) (only-const [1 2])`),
    ).rejects.toThrow();
    await expect(exec(`(define-syntax bad (syntax-rules #(a) ((bad x) x)))`)).rejects.toThrow();

    await expectDoor(
      `(define-syntax d (syntax-rules () ((d x ...) {:k x ...})))`,
      "E-DICT-ELLIPSIS-UNSUPPORTED",
      /dict/i,
    );
    await expectDoor(
      `(define-syntax d (syntax-rules () ((d k v ...) {k v ...})))`,
      "E-DICT-ELLIPSIS-UNSUPPORTED",
      /dict/i,
    );
    await expectDoor(`(define-syntax-rule bad 42)`, "E-DEFINE-SYNTAX-RULE-SHAPE", /define-syntax-rule/i);
  });

  it("negative: deep mutual letrec-syntax runs cleanly & R7RS bound-identifier=? matches nested literals", async () => {
    const [even250, boundId] = await exec(`
      (letrec-syntax
          ((my-even?
            (syntax-rules ()
              ((my-even? ()) #t)
              ((my-even? (x . xs)) (my-odd? xs))))
           (my-odd?
            (syntax-rules ()
              ((my-odd? ()) #f)
              ((my-odd? (x . xs)) (my-even? xs)))))
        (my-even? '${`(${Array.from({ length: 250 }, () => "1").join(" ")})`}))
      (let-syntax
          ((m (syntax-rules ()
                ((m x)
                 (let-syntax
                     ((n (syntax-rules (k)
                           ((n x) 'bound-identifier=?)
                           ((n y) 'free-identifier=?))))
                   (n z))))))
        (m k))
    `);
    expect(even250).toBe(true);
    expect(boundId).toBe("bound-identifier=?");
  });
});

describe("Wave 0 — Static validation, wireframe & freeVars parity", () => {
  it("negative: staticValidation handles [x y] formals, keyword aliases, [cond] clauses, containers & shadowed define", async () => {
    await expect(exec(`(lambda [x y] (+ x y))`, { staticValidation: "on" })).resolves.toBeDefined();
    const aliasRes = await exec(`(define fn lambda) ((fn (x) (+ x 1)) 5)`, { staticValidation: "on" });
    expect(aliasRes.at(-1)).toBe(6);

    await expect(exec(`(cond [(> 1 0) (unbound-in-bracket-cond)])`, { staticValidation: "on" })).rejects.toThrow(
      StaticValidationError,
    );
    await expect(exec(`[1 (unbound-in-vec)]`, { staticValidation: "on" })).rejects.toThrow(StaticValidationError);
    await expect(exec(`{:a (unbound-in-dict)}`, { staticValidation: "on" })).rejects.toThrow(StaticValidationError);
    await expect(
      exec(`(let ((define (lambda (a b) a))) (define unbound-shadowed-def 2))`, { staticValidation: "on" }),
    ).rejects.toThrow(StaticValidationError);
    await expect(exec(`(define (cond x) x) (cond unbound-in-top-cond)`, { staticValidation: "on" })).rejects.toThrow(
      StaticValidationError,
    );
    await expect(
      exec(`(let-syntax ((id (syntax-rules () ((id x) x)))) (unbound-in-let-syntax))`, { staticValidation: "on" }),
    ).rejects.toThrow(StaticValidationError);
    await expect(exec(`(define-macro (m x) x)`, { staticValidation: "on" })).rejects.toThrow(StaticValidationError);
  });

  it("negative: freeVars & wireframe handle [x y] formals and emit zero orphan closure nodes for cond => ask", async () => {
    const [lamForm] = await parse(`(lambda [x y] (+ x y))`);
    expect(freeVars(lamForm)).toEqual(new Set(["+"]));

    const METAS: Record<string, SymbolProvenanceMeta> = {
      ask: {
        effectful: true,
        outputOrigin: "all-source",
        sink: false,
        callables: [],
        parallelizing: false,
        outOfTime: false,
      },
    };
    const classifier: Classifier = { metaOf: (op) => METAS[op] };
    const base = new Set(["dict"]);
    const forms = await parse(`(cond ((dict :a 7) => ask))`);
    const wf = buildWireframe(forms, { classifier, isBaseName: (n) => base.has(n) });
    const orphanClosures = wf.main.nodes.filter((n) => n.kind === "closure");
    expect(orphanClosures).toHaveLength(0);

    const [linForm] = await parse(`(let ((if (lambda (x) x))) (if (ask "hi")))`);
    const node = classify(linForm, classifier);
    expect(node.kind).not.toBe("mux");
  });
});
