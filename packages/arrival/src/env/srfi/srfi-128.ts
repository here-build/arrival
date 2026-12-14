// SRFI-128 — comparators (no hash). Scheme-bootstrap capability.
//
// `default-comparator` is bound as a comparator value `(list 'comparator ...)` per SRFI-128
// AND carries a non-enumerable own `[tf("apply")]` gated by `strictGate` so legacy 0-arg
// `(default-comparator)` calls keep working in loose mode while strict mode enforces SRFI-128.
import { EnvCapability } from "../../common/capability.js";
import { ArityMismatchError, strictGate } from "../../errors.js";
import type { CallCtx } from "../../run/CallCtx.js";
import { tf } from "../../values/tagless-final.js";
import type { SchemeValue } from "../../values/types.js";
import equality from "../r7rs/equality.js";
import numeric from "../r7rs/numeric.js";
import chars from "../r7rs/chars.js";
import exceptions from "../r7rs/exceptions.js";
import strings from "../r7rs/strings.js";
import vectors from "../r7rs/vectors.js";
import lists from "../r7rs/lists.js";

export default EnvCapability.define("scheme/srfi-128", {
  deps: [equality, numeric, chars, exceptions, strings, vectors, lists],
  symbols: (symbol, z) => {
    const orderingSlot = z.union([z.lambda({ effectful: false }), z.booleanFalse]);
    const comparatorSchema = z.list([
      z.symbol,
      z.lambda({ effectful: false }),
      z.lambda({ effectful: false }),
      orderingSlot,
    ]);
    return {
      "%wrap-default-comparator":
        symbol.native`%wrap-default-comparator: attach loose-only 0-arg callable compatibility onto default-comparator`(
          { input: [comparatorSchema], output: [z.pipe(comparatorSchema)], effectful: false },
          function (comp) {
            Object.defineProperty(comp, tf("apply"), {
              value: (args: readonly SchemeValue[], callCtx: CallCtx) => {
                strictGate(callCtx.runCtx, {
                  op: "default-comparator",
                  rule: "`default-comparator` (SRFI-128) is a comparator value, not a 0-arg thunk",
                  alternative: "pass `default-comparator` directly (or call `(make-default-comparator)`)",
                });
                if (args.length > 0) {
                  throw new ArityMismatchError("default-comparator", [], false, args.length);
                }
                return comp;
              },
              enumerable: false,
              configurable: true,
            });
            return comp;
          },
        ),

      "make-comparator":
        symbol.define`make-comparator: bundle (type-test equality ordering) into a comparator — a 4th hash arg is accepted for SRFI-128 source-compat but IGNORED (arrival has no value-hash)`(
          {
            input: [z.lambda({ effectful: false }), z.lambda({ effectful: false }), orderingSlot],
            inputRest: z.schemeValue,
            output: [z.pipe(comparatorSchema)],
            effectful: false,
          },
          `(lambda (type-test equality ordering . hash)
             (list 'comparator type-test equality ordering))`,
        ),

      "comparator?": symbol.define`comparator?: #t iff obj is a well-formed comparator built by make-comparator`(
        { input: [z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
        `(lambda (x)
           (and (pair? x)
                (eq? (car x) 'comparator)
                (pair? (cdr x))
                (procedure? (car (cdr x)))
                (pair? (cdr (cdr x)))
                (procedure? (car (cdr (cdr x))))
                (pair? (cdr (cdr (cdr x))))
                (or (not (car (cdr (cdr (cdr x)))))
                    (procedure? (car (cdr (cdr (cdr x))))))
                (null? (cdr (cdr (cdr (cdr x)))))))`,
      ),

      "comparator-ordered?": symbol.define`comparator-ordered?: #t iff comparator c provides an ordering predicate`(
        { input: [comparatorSchema], output: [z.pipe(z.boolean)], effectful: false },
        `(lambda (c) (if (cadddr c) #t #f))`,
      ),

      "comparator-type-test-predicate":
        symbol.define`comparator-type-test-predicate: the type-test procedure c was built with`(
          { input: [comparatorSchema], output: [z.pipe(z.lambda({}))], effectful: false },
          `(lambda (c) (cadr c))`,
        ),

      "comparator-equality-predicate":
        symbol.define`comparator-equality-predicate: the equality procedure c was built with`(
          { input: [comparatorSchema], output: [z.pipe(z.lambda({}))], effectful: false },
          `(lambda (c) (caddr c))`,
        ),

      "comparator-ordering-predicate":
        symbol.define`comparator-ordering-predicate: the ordering (less-than) procedure c was built with`(
          { input: [comparatorSchema], output: [z.pipe(orderingSlot)], effectful: false },
          `(lambda (c) (cadddr c))`,
        ),

      "comparator-test-type": symbol.define`comparator-test-type: invoke comparator c's type-test predicate on obj`(
        { input: [comparatorSchema, z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
        `(lambda (c obj) (if ((cadr c) obj) #t #f))`,
      ),

      "comparator-check-type":
        symbol.define`comparator-check-type: return #t if obj satisfies comparator c's type test, else raise an error`(
          { input: [comparatorSchema, z.schemeValue], output: [z.pipe(z.booleanTrue)], effectful: false },
          `(lambda (c obj)
             (if ((cadr c) obj)
                 #t
                 (error "comparator-check-type: object failed comparator type test" obj)))`,
        ),

      "comparator-hashable?":
        symbol.define`comparator-hashable?: always #f — arrival has no value-hash, so the hash slot is decorative`(
          { input: [comparatorSchema], output: [z.pipe(z.booleanFalse)], effectful: false },
          `(lambda (c) #f)`,
        ),

      "%require-ordering":
        symbol.define`%require-ordering: extract ordering predicate or error when comparator has ordering = #f`(
          { input: [comparatorSchema], output: [z.pipe(z.lambda({}))], effectful: false },
          `(lambda (c)
             (let ((lt (cadddr c)))
               (if lt
                   lt
                   (error "comparator has no ordering predicate" c))))`,
        ),

      "%chain-rel":
        symbol.define`%chain-rel: rel holds for every adjacent pair in (a b . rest) — the shared chain-comparison engine behind =?/<?/>?/<=?/>=?`(
          {
            input: [z.lambda({}), z.schemeValue, z.schemeValue, z.list()],
            output: [z.pipe(z.boolean)],
            effectful: false,
          },
          `(lambda (rel a b rest)
             (if (rel a b)
                 (if (null? rest) #t (%chain-rel rel b (car rest) (cdr rest)))
                 #f))`,
        ),

      "=?": symbol.define`=?: c's equality predicate holds for every adjacent pair in (a b . rest)`(
        {
          input: [comparatorSchema, z.schemeValue, z.schemeValue],
          inputRest: z.schemeValue,
          output: [z.pipe(z.boolean)],
          effectful: false,
        },
        `(lambda (c a b . rest) (%chain-rel (comparator-equality-predicate c) a b rest))`,
      ),

      "<?": symbol.define`<?: c's ordering predicate holds for every adjacent pair in (a b . rest)`(
        {
          input: [comparatorSchema, z.schemeValue, z.schemeValue],
          inputRest: z.schemeValue,
          output: [z.pipe(z.boolean)],
          effectful: false,
        },
        `(lambda (c a b . rest) (%chain-rel (%require-ordering c) a b rest))`,
      ),

      ">?": symbol.define`>?: c's ordering predicate holds, reversed, for every adjacent pair in (a b . rest)`(
        {
          input: [comparatorSchema, z.schemeValue, z.schemeValue],
          inputRest: z.schemeValue,
          output: [z.pipe(z.boolean)],
          effectful: false,
        },
        `(lambda (c a b . rest)
           (let ((lt (%require-ordering c)))
             (%chain-rel (lambda (x y) (lt y x)) a b rest)))`,
      ),

      "<=?": symbol.define`<=?: c's ordering predicate or equality holds for every adjacent pair in (a b . rest)`(
        {
          input: [comparatorSchema, z.schemeValue, z.schemeValue],
          inputRest: z.schemeValue,
          output: [z.pipe(z.boolean)],
          effectful: false,
        },
        `(lambda (c a b . rest)
           (let ((lt (%require-ordering c))
                 (eq (comparator-equality-predicate c)))
             (%chain-rel (lambda (x y) (or (lt x y) (eq x y))) a b rest)))`,
      ),

      ">=?":
        symbol.define`>=?: c's reverse ordering predicate or equality holds for every adjacent pair in (a b . rest)`(
          {
            input: [comparatorSchema, z.schemeValue, z.schemeValue],
            inputRest: z.schemeValue,
            output: [z.pipe(z.boolean)],
            effectful: false,
          },
          `(lambda (c a b . rest)
           (let ((lt (%require-ordering c))
                 (eq (comparator-equality-predicate c)))
             (%chain-rel (lambda (x y) (or (lt y x) (eq x y))) a b rest)))`,
        ),

      "%type-rank":
        symbol.define`%type-rank: a type's position in the default total order (boolean < number < char < string < symbol < null < pair < vector < other)`(
          { input: [z.schemeValue], output: [z.pipe(z.exact)], effectful: false },
          `(lambda (x)
             (cond ((boolean? x) 0) ((number? x) 1) ((char? x) 2) ((string? x) 3)
                   ((symbol? x) 4) ((null? x) 5) ((pair? x) 6) ((vector? x) 7) (else 8)))`,
        ),

      "%default-equal":
        symbol.define`%default-equal: default-comparator equality predicate (= for numbers so NaN != NaN, recursive over pairs/vectors)`(
          { input: [z.schemeValue, z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
          `(lambda (a b)
             (cond
               ((and (number? a) (number? b)) (= a b))
               ((and (pair? a) (pair? b))
                (and (%default-equal (car a) (car b))
                     (%default-equal (cdr a) (cdr b))))
               ((and (vector? a) (vector? b))
                (let ((len (vector-length a)))
                  (and (= len (vector-length b))
                       (let loop ((i 0))
                         (or (= i len)
                             (and (%default-equal (vector-ref a i) (vector-ref b i))
                                  (loop (+ i 1))))))))
               (else (equal? a b))))`,
        ),

      "%default-less":
        symbol.define`%default-less: the default-comparator's total order — by type rank, then within-type order including pairs and vectors`(
          { input: [z.schemeValue, z.schemeValue], output: [z.pipe(z.boolean)], effectful: false },
          `(lambda (a b)
             (let ((ra (%type-rank a)) (rb (%type-rank b)))
               (if (not (= ra rb))
                   (< ra rb)
                   (cond ((number? a) (< a b))
                         ((char? a) (char<? a b))
                         ((string? a) (string<? a b))
                         ((symbol? a) (string<? (symbol->string a) (symbol->string b)))
                         ((boolean? a) (and (not a) b))
                         ((pair? a)
                          (cond ((%default-less (car a) (car b)) #t)
                                ((%default-less (car b) (car a)) #f)
                                (else (%default-less (cdr a) (cdr b)))))
                         ((vector? a)
                          (let ((la (vector-length a)) (lb (vector-length b)))
                            (if (not (= la lb))
                                (< la lb)
                                (let loop ((i 0))
                                  (if (= i la)
                                      #f
                                      (let ((va (vector-ref a i)) (vb (vector-ref b i)))
                                        (cond ((%default-less va vb) #t)
                                              ((%default-less vb va) #f)
                                              (else (loop (+ i 1))))))))))
                         (else #f)))))`,
        ),

      "make-default-comparator":
        symbol.define`make-default-comparator: a comparator over the total order %default-less imposes across all types`(
          { input: [], output: [z.pipe(comparatorSchema)], effectful: false },
          `(lambda () (make-comparator (lambda (x) #t) %default-equal %default-less))`,
        ),

      "default-comparator": symbol.define`default-comparator: the shared default total-order comparator value`(
        comparatorSchema,
        `(%wrap-default-comparator (make-default-comparator))`,
      ),
    };
  },
});
