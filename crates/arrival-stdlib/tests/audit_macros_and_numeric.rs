//! Ported Bucket B tests from `packages/arrival/src/__tests__/`:
//!
//! 1. `numeric-one-number.test.ts` (ratio construction, overflow-throws, encode-edge exactness,
//!    box identity, division/integer doors, parsing exactness, transcendental silence, sort stability)
//! 2. `sort-lambda-comparator.test.ts` (`sort` with Scheme lambda comparators, vectors, stability,
//!    native comparator, no comparator)
//! 3. `wrap-operator-type-errors.test.ts` (arithmetic type-error provenance for `(* 0 "")`,
//!    `(- (* 0 "") (- (- 0 0) 0))`, `(+ 1 'foo)`, `(* "a" "b")`, and happy path `(* 6 7)`)
//! 4. `audit/core-reader-eval.audit.test.ts` (`syntax-rules` over `{...}`, `AKernelKeyword` shadowing,
//!    `cond => :keyword`, reader escapes `\a` & line continuation, `#e1e-7`, strict-mode string map,
//!    cyclic datum / deep 20k list / shared DAG printing, `Symbol` containing `)` in native proc)
//! 5. `audit/lexical-forms-macros.audit.test.ts` (Wave 0 purity/macro doors, `E-DEFINE-SYNTAX-PROCEDURAL`,
//!    `AKernelKeyword` shadowing, computed heads, all 12 stdlib `defineSyntax` hygiene, auxiliary
//!    keyword shadowing, `cond`/`case => :keyword` & doors, `E-COND-FLAT-CLAUSES`, `{...}`/`[...]`/`:keyword`
//!    macro containers, `restore_data_gensyms` 3-mode FSM, Racket bracketed `syntax-rules`,
//!    `define-syntax-rule`, `E-DICT-ELLIPSIS-UNSUPPORTED`, `E-DEFINE-SYNTAX-RULE-SHAPE`, deep mutual
//!    `letrec-syntax` + `bound-identifier=?`, static validation, `free_vars`, and wireframe parity)

#![forbid(unsafe_code)]

use arrival_core::{
    AExact, ArrivalError, ExtensionRegistry, NativeProcValue, ValueArena, ValueId,
    expand_program, read_datum, read_program,
};
use arrival_eval::{CapabilityNode, EnvStore, Evaluator, FrameId, StepOutcome, Vocabulary};
use arrival_semantic_model::{
    CapabilityManifest, CoreFormKind, DiagnosticCode, SchemeSemanticModel,
    SymbolContractManifest, WireframeNode, build_wireframe, free_vars,
};
use arrival_stdlib::{
    OVERRIDABLE_MACRO_PRELUDE, assemble_base_vocabulary, base_macro_prelude, base_roster_manifest,
    base_roster_nodes, overridable_capability, seed_env_frames,
};
use std::collections::BTreeSet;
use std::sync::Arc;

// ============================================================================
// Helpers
// ============================================================================

fn try_eval_with_opts(
    src: &str,
    strict: bool,
) -> Result<(String, ValueArena, ValueId), ArrivalError> {
    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let exts = ExtensionRegistry::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("assemble_base_vocabulary");
    let full = format!("{}\n{}", base_macro_prelude(), src);
    let raw = read_program(&full, &mut arena)?;
    let expanded = expand_program(&raw, &mut arena)?;
    let root = envs.alloc_frame(Some(FrameId(0)));
    let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), false)
        .with_strict(strict);
    eval.eval_forms_in_frame(&expanded.forms, root);
    let values = match eval.step_until_yield(None) {
        StepOutcome::Done(vs) => vs,
        StepOutcome::Err(err) => return Err(err),
        other => panic!("unexpected eval outcome for `{src}`: {other:?}"),
    };
    let last = *values.last().expect("at least one result value");
    let arena = eval.into_arena();
    let text = arena.format_datum(last);
    Ok((text, arena, last))
}

fn try_eval(src: &str) -> Result<(String, ValueArena, ValueId), ArrivalError> {
    try_eval_with_opts(src, false)
}

fn eval_str(src: &str) -> String {
    match try_eval(src) {
        Ok((text, _, _)) => text,
        Err(err) => panic!("expected Ok for `{src}`, got error: {}", err_full(&err)),
    }
}

fn eval_err(src: &str) -> ArrivalError {
    match try_eval(src) {
        Err(err) => err,
        Ok((text, _, _)) => panic!("expected error for `{src}`, got value: {text}"),
    }
}

fn eval_strict_err(src: &str) -> ArrivalError {
    match try_eval_with_opts(src, true) {
        Err(err) => err,
        Ok((text, _, _)) => panic!("expected strict error for `{src}`, got value: {text}"),
    }
}

fn eval_with_overridable_and_schema(src: &str) -> Result<(String, ValueArena, ValueId), ArrivalError> {
    let mut roots = vec![CapabilityNode::rust(overridable_capability())];
    roots.extend(base_roster_nodes());

    let mut arena = ValueArena::new();
    let vocab = Vocabulary::assemble(&roots, &mut arena, Arc::new(ExtensionRegistry::new()))
        .expect("assemble with overridable + schema");
    let full = format!(
        "{}\n{}\n{}",
        base_macro_prelude(),
        OVERRIDABLE_MACRO_PRELUDE,
        src
    );
    let raw = read_program(&full, &mut arena)?;
    let expanded = expand_program(&raw, &mut arena)?;
    let mut envs = EnvStore::new();
    let root = seed_env_frames(&mut envs, vocab.chain(), &arena);
    let turn = envs.alloc_frame(Some(root));
    let mut eval = Evaluator::with_state(
        arena,
        envs,
        Arc::clone(vocab.chain()),
        Arc::clone(vocab.extensions()),
        false,
    );
    eval.eval_forms_in_frame(&expanded.forms, turn);
    let values = match eval.step_until_yield(None) {
        StepOutcome::Done(vs) => vs,
        StepOutcome::Err(err) => return Err(err),
        other => panic!("unexpected eval outcome for `{src}`: {other:?}"),
    };
    let last = *values.last().expect("at least one result value");
    let arena = eval.into_arena();
    let text = arena.format_datum(last);
    Ok((text, arena, last))
}

fn err_full(err: &ArrivalError) -> String {
    match err.hint() {
        Some(h) => format!("[{}] {} ({h})", err.code(), err.message()),
        None => format!("[{}] {}", err.code(), err.message()),
    }
}

fn assert_door(src: &str, expected_code: &str, msg_needle: &str) {
    let err = eval_err(src);
    let full = err_full(&err);
    assert_eq!(
        err.code(),
        expected_code,
        "for `{src}`, expected code {expected_code}, got: {full}"
    );
    assert!(
        full.to_lowercase().contains(&msg_needle.to_lowercase()),
        "for `{src}`, expected message containing `{msg_needle}`, got: {full}"
    );
}

fn assert_purity_door_no_define_macro(src: &str) {
    let err = eval_err(src);
    let full = err_full(&err);
    let lower = full.to_lowercase();
    assert!(
        err.code() == "E-PROHIBITED-DYNAMICS"
            || err.code() == "E-CONTRACT-PURITY"
            || err.code().starts_with("E-DOOR")
            || lower.contains("purity")
            || lower.contains("omitted")
            || lower.contains("prohibited")
            || lower.contains("unhygienic")
            || lower.contains("host-only"),
        "for `{src}`, expected purity/sandbox door, got: {full}"
    );
    assert!(
        !lower.contains("define-macro"),
        "for `{src}`, error must never suggest define-macro, got: {full}"
    );
}

// ============================================================================
// 1. numeric-one-number.test.ts
// ============================================================================

#[test]
fn numeric_one_number_ratio_construction() {
    assert_eq!(eval_str("(/ 1 3)"), "1/3");
    assert_eq!(eval_str("(exact? (/ 1 3))"), "#t");
    assert_eq!(eval_str("(+ 1/3 1/3 1/3)"), "1");
    assert_eq!(eval_str("(numerator (/ 6 4))"), "3");
    assert_eq!(eval_str("(denominator (/ 6 4))"), "2");

    let (_, arena, id) = try_eval("(/ 1 3)").expect("(/ 1 3)");
    let ex = arena.as_exact(id).expect("exact rational");
    assert_eq!((ex.num(), ex.denom()), (1, 3));
    let divided = ex.exact_to_inexact().0;
    assert!((divided - (1.0_f64 / 3.0_f64)).abs() < 1e-15);
}

#[test]
fn numeric_one_number_overflow_throws() {
    for src in [
        "(+ 9007199254740991 1)",
        "(* 94906266 94906266)",
        "(* 94906266 94906266 94906266)",
    ] {
        let err = eval_err(src);
        let full = err_full(&err).to_lowercase();
        assert!(
            full.contains("exact overflow") || full.contains("overflow"),
            "for `{src}`, expected exact overflow error, got: {}",
            err_full(&err)
        );
    }

    // Over-safe source literal (2^53+1) is a read-time parse error.
    let mut arena = ValueArena::new();
    let parse_err = read_program("9007199254740993", &mut arena).expect_err("over-safe literal");
    assert!(
        parse_err.code().contains("PARSE") || parse_err.message().to_lowercase().contains("safe")
            || parse_err.message().to_lowercase().contains("overflow")
            || parse_err.message().to_lowercase().contains("range"),
        "expected parse overflow error for 9007199254740993, got: {}",
        err_full(&parse_err)
    );
}

#[test]
fn numeric_one_number_encode_edge_exactness() {
    for src in [
        "(exact? (floor 2.5))",
        "(exact? (quotient 7.0 2))",
        "(exact? (gcd 4.0 6))",
        "(exact? (abs -0.0))",
    ] {
        assert_eq!(eval_str(src), "#f", "expected #f for `{src}`");
    }
}

#[test]
fn numeric_one_number_box_identity() {
    assert_eq!(eval_str("(= 1 1.0)"), "#t");
    assert_eq!(eval_str("(eqv? 1 1.0)"), "#f");
    assert_eq!(eval_str("(equal? 1 1.0)"), "#f");
    assert_eq!(eval_str("(eqv? 0.0 -0.0)"), "#f");
    assert_eq!(eval_str("(eqv? +nan.0 +nan.0)"), "#t");
    // Exact -0 is unconstructible.
    assert_eq!(eval_str("(* -1 0)"), "0");
}

#[test]
fn numeric_one_number_division_and_integer_doors() {
    let div_zero = err_full(&eval_err("(/ 1 0)")).to_lowercase();
    assert!(
        div_zero.contains("division by zero"),
        "expected division by zero, got: {div_zero}"
    );

    let non_int = err_full(&eval_err("(quotient (/ 3 2) 1)")).to_lowercase();
    assert!(
        non_int.contains("integer"),
        "expected integer door for (quotient (/ 3 2) 1), got: {non_int}"
    );

    assert_eq!(eval_str("(/ 4 2)"), "2");
}

#[test]
fn numeric_one_number_parsing_exactness() {
    assert_eq!(eval_str(r#"(string->number "1e2")"#), "100.0");
    assert_eq!(eval_str(r#"(string->number "10/2")"#), "5");
    assert_eq!(eval_str(r#"(string->number "1/3")"#), "1/3");
}

#[test]
fn numeric_one_number_transcendental_silence_and_sort_stability() {
    assert_eq!(eval_str("(exact? (sqrt 2))"), "#f");
    assert_eq!(eval_str("(sort '(1 1.0 2 2.0) >)"), "(2 2.0 1 1.0)");
}

// ============================================================================
// 2. sort-lambda-comparator.test.ts
// ============================================================================

#[test]
fn sort_lambda_comparator_lists_vectors_and_stability() {
    assert_eq!(eval_str("(sort (list 3 1 2) (lambda (a b) (< a b)))"), "(1 2 3)");
    assert_eq!(eval_str("(sort (list 1 3 2) (lambda (a b) (> a b)))"), "(3 2 1)");
    assert_eq!(eval_str("(sort (vector 3 1 2) (lambda (a b) (> a b)))"), "#(3 2 1)");
    assert_eq!(
        eval_str("(sort '((1 a) (2 b) (1 c)) (lambda (x y) (< (car x) (car y))))"),
        "((1 a) (1 c) (2 b))"
    );
    assert_eq!(eval_str("(sort (list 3 1 2) <)"), "(1 2 3)");
    assert_eq!(eval_str("(sort (list 3 1 2))"), "(1 2 3)");
}

// ============================================================================
// 3. wrap-operator-type-errors.test.ts
// ============================================================================

#[test]
fn wrap_operator_type_error_provenance() {
    let e1 = err_full(&eval_err(r#"(* 0 "")"#)).to_lowercase();
    assert!(
        e1.contains('*') && (e1.contains("number") || e1.contains("numeric")) && e1.contains("string"),
        "for `(* 0 \"\")`, expected operator + arg types, got: {e1}"
    );

    // Original fuzz repro audit #42: must point at `*`, never "Unbound variable `-`".
    let e2 = err_full(&eval_err(r#"(- (* 0 "") (- (- 0 0) 0))"#)).to_lowercase();
    assert!(
        e2.contains('*') && !e2.contains("unbound variable"),
        "for fuzz #42 repro, expected `*` type error (not unbound `-`), got: {e2}"
    );

    let e3 = err_full(&eval_err("(+ 1 'foo)")).to_lowercase();
    assert!(
        e3.contains('+') && (e3.contains("number") || e3.contains("numeric") || e3.contains("symbol")),
        "for `(+ 1 'foo)`, expected `+` type error, got: {e3}"
    );

    let e4 = err_full(&eval_err(r#"(* "a" "b")"#)).to_lowercase();
    assert!(
        e4.contains('*') && (e4.contains("number") || e4.contains("numeric") || e4.contains("string")),
        "for `(* \"a\" \"b\")`, expected `*` type error, got: {e4}"
    );

    // Happy path.
    assert_eq!(eval_str("(* 6 7)"), "42");
}

// ============================================================================
// 4. audit/core-reader-eval.audit.test.ts
// ============================================================================

#[test]
fn audit_core_reader_eval_syntax_rules_and_shadowing() {
    // 1.1 positive: map over [...] vector with lambda
    assert_eq!(eval_str("(map (lambda (x) (+ x 1)) [1 2 3])"), "#(2 3 4)");

    // 1.2 positive & negative: syntax-rules over lists, [...] vectors, and {...} dicts
    assert_eq!(
        eval_str(
            "(define-syntax wrap-pair (syntax-rules () ((wrap-pair x) (list x [x])))) (wrap-pair 42)"
        ),
        "(42 #(42))"
    );
    assert_eq!(
        eval_str("(define-syntax make-box (syntax-rules () ((make-box x) {:v x}))) (:v (make-box 42))"),
        "42"
    );

    // 1.3 AKernelKeyword lexical shadowing & cond => :keyword
    assert_eq!(eval_str("(let ((list (lambda () 99))) (list))"), "99");
    assert_eq!(eval_str("(let ((lambda (lambda () 99))) (lambda))"), "99");
    assert_eq!(eval_str("(cond ((dict :a 7) => (lambda (d) (:a d))))"), "7");
    assert_eq!(eval_str("(cond ((dict :a 7) => :a))"), "7");
}

#[test]
fn audit_core_reader_eval_escapes_and_exact_scientific() {
    // 1.4 character & string escapes
    let (_, arena, id) = try_eval(r#"#\alarm"#).expect(r#"#\alarm"#);
    assert_eq!(arena.as_char(id), Some('\u{0007}'));

    let (_, arena, id) = try_eval(r#""a\nb""#).expect(r#""a\nb""#);
    assert_eq!(arena.as_string(id), Some("a\nb"));

    let (_, arena, id) = try_eval(r#""\a""#).expect(r#""\a""#);
    assert_eq!(arena.as_string(id), Some("\u{0007}"));

    let (_, arena, id) = try_eval("\"a\\\n   b\"").expect("line continuation");
    assert_eq!(arena.as_string(id), Some("ab"));

    // (exact 0.25) and #e1e-7
    let (_, arena, id) = try_eval("(exact 0.25)").expect("(exact 0.25)");
    let ex = arena.as_exact(id).expect("exact 1/4");
    assert_eq!((ex.num(), ex.denom()), (1, 4));

    let (_, arena, id) = try_eval("#e1e-7").expect("#e1e-7");
    let ex_sci = arena.as_exact(id).expect("exact 1/10000000");
    assert!((ex_sci.exact_to_inexact().0 - 1e-7).abs() < 1e-12);
}

#[test]
fn audit_core_reader_eval_strict_string_map_cycles_and_symbol_desc() {
    // 1.6 (map fn str) maps chars in default mode and rejects in strict mode with string-map hint.
    assert_eq!(eval_str(r#"(map (lambda (ch) (char-upcase ch)) "ab")"#), "\"AB\"");
    let strict_err = err_full(&eval_strict_err(r#"(map (lambda (ch) ch) "ab")"#)).to_lowercase();
    assert!(
        strict_err.contains("string-map"),
        "expected string-map portability hint in strict mode, got: {strict_err}"
    );

    // 1.6 deep 20k list formatting does not stack-overflow, cyclic datum prints #<cycle>, shared DAG prints cleanly.
    let mut arena = ValueArena::new();
    let mut head = arena.nil();
    for i in (1..=20_000_i64).rev() {
        let elem = arena.alloc_exact(AExact::from_int(i).unwrap());
        head = arena.cons(elem, head);
    }
    let formatted_len = arena.format_datum(head).len();
    assert!(formatted_len > 20_000);

    let cyc = read_datum("#0=(1 . #0#)", &mut arena).expect("cyclic datum");
    assert_eq!(arena.format_datum(cyc), "(1 . #<cycle>)");

    assert_eq!(eval_str("(let ((x '(1))) (cons x x))"), "((1) 1)");

    // 1.6 Symbol containing ')' formats without regex truncation.
    let sym = arena.intern_symbol("#:foo)bar");
    let proc_id = arena.alloc_native_proc(NativeProcValue {
        name: sym,
        proc_id: 0,
        min_arity: 0,
        max_arity: Some(0),
    });
    let proc_printed = arena.format_datum(proc_id);
    assert!(
        proc_printed.contains("foo)bar"),
        "expected untruncated `foo)bar` in native proc print, got: {proc_printed}"
    );
}

// ============================================================================
// 5. audit/lexical-forms-macros.audit.test.ts
// ============================================================================

#[test]
fn wave0_unhygienic_macros_and_procedural_define_syntax_doors() {
    for src in [
        "(defmacro m (x) x)",
        "(syntax-case 'x () (y y))",
        "(syntax-parse 'x (y y))",
        "(datum->syntax 'a 'b)",
        "(syntax->datum 'a)",
        "(define-for-syntax x 1)",
        "(begin-for-syntax 1)",
    ] {
        assert_purity_door_no_define_macro(src);
    }

    assert_door(
        "(define-syntax (m stx) stx)",
        "E-DEFINE-SYNTAX-PROCEDURAL",
        "syntax-rules",
    );
    let err = err_full(&eval_err("(define-syntax (m stx) stx)")).to_lowercase();
    assert!(!err.contains("define-macro"), "must not mention define-macro: {err}");
}

#[test]
fn wave0_kernel_keyword_shadowing_computed_heads_and_stdlib_hygiene() {
    // Alias kernel keyword as first-class value.
    assert_eq!(eval_str("(define fn lambda) ((fn (x) (+ x 1)) 41)"), "42");

    // Local bindings shadow lambda, if, define, begin, top-level cond, and hygiene of my-or.
    assert_eq!(
        eval_str(
            r#"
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
            "#
        ),
        "(99 6 30 42 42 7)"
    );

    // Computed macro head rejects.
    let err = err_full(&eval_err(
        r#"
        (define-syntax my-mac (syntax-rules () ((_ x) (+ x 1))))
        (define (id x) x)
        ((id my-mac) 1)
        "#,
    ))
    .to_lowercase();
    assert!(
        err.contains("callable") || err.contains("macro") || err.contains("syntax") || err.contains("apply"),
        "expected not-callable door for computed macro head, got: {err}"
    );

    // All 12 stdlib defineSyntax forms stay hygienic under hostile local shadowing.
    let (res, _, _) = eval_with_overridable_and_schema(
        r#"
        (list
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
            port))
        "#,
    )
    .expect("stdlib defineSyntax hygiene");
    assert_eq!(res, "(13 caught 7 (15 12) (9 8) 8080)");

    // Shadowing else / raise outside guard must NOT match guard's else branch or capture fallback raise.
    let reraise = err_full(&eval_err(
        r#"(let ((else #f) (raise (lambda _ 'hijacked))) (guard (e (else 'shadowed-else)) (error "re-raised")))"#,
    ));
    assert!(
        reraise.contains("re-raised"),
        "expected re-raised error, got: {reraise}"
    );
}

#[test]
fn wave0_auxiliary_keywords_cond_case_and_flat_clauses_door() {
    assert_eq!(
        eval_str(
            r#"
            (list
              (cond (#f 'no) (else 'yes))
              (case 'b ((a) 1) ((b) 2) (else 3))
              (try (/ 10 2) (catch (e) 'err)))
            "#
        ),
        "(yes 2 5)"
    );

    // R7RS §4.2.1 shadowing of else, =>, catch preserves syntax-rules hygiene.
    assert_eq!(
        eval_str(
            r#"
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
            "#
        ),
        "(ok good good other 5 hygienic-caught non-pos 77)"
    );

    let _ = eval_err("(let ((else #f)) (case 2 (else 'bad) ((2) 'good)))");
    let _ = eval_err("(let ((catch +)) (try (catch 2 3)))");

    // cond and case => accept applyable :keyword (including else => :a).
    assert_eq!(
        eval_str(
            r#"
            (list
              (cond ((dict :a 7) => :a))
              (case (dict :a 9) ((1) 'no) ((2) 'never) (else => :a))
              (case (dict :a 11) (else => :a))
              (cond (#f 'no) (:else 'yes))
              (case 2 ((1) 'one) (:else 'other)))
            "#
        ),
        "(7 9 11 yes other)"
    );

    // Strict mode rejects Clojure :else in cond.
    let _ = eval_strict_err("(cond (#f 'no) (:else 'yes))");

    // Non-applyable => targets and malformed clauses reject.
    for src in [
        "(cond (#t => 42))",
        "(cond (#t => {:a 1}))",
        "(define-syntax m (syntax-rules () ((_ x) x))) (cond (#t => m))",
        "(cond (#t =>))",
        "(cond (#t => (lambda (x) x) 'extra))",
        "(case {:a 1} (({:a 1}) 'hit))",
    ] {
        let _ = eval_err(src);
    }

    // Flat Clojure cond fails upfront with E-COND-FLAT-CLAUSES.
    assert_door(
        r#"(let ((x 5)) (cond (> x 0) "pos" (< x 0) "neg" :else "zero"))"#,
        "E-COND-FLAT-CLAUSES",
        "cond",
    );
}

#[test]
fn wave0_macro_containers_dict_patterns_and_restore_data_gensyms() {
    // :keyword in syntax-rules templates and patterns.
    assert_eq!(
        eval_str(
            r#"
            (define-syntax kw-all
              (syntax-rules ()
                ((kw-all :a x) [:a x {:b (+ x 1)} (:v {:v 9})])
                ((kw-all :a x :a y) (+ x y))))
            (list
              (kw-all :a 10)
              (kw-all :a 3 :a 4))
            "#
        ),
        "(#(:a 10 {:b 11} 9) 7)"
    );
    let _ = eval_err("(define-syntax only-a (syntax-rules () ((only-a :a x) x))) (only-a 999 1)");

    // ADict patterns & templates work order-independently and reject extra keys.
    assert_eq!(
        eval_str(
            r#"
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
            "#
        ),
        "(empty {:sum 30 :items #(10 20)} {:sum 3 :items #(1 2)} {:sum 7 :items #(3 4)} ({:k 1} {:k 2}))"
    );
    let _ = eval_err("(define-syntax just-a (syntax-rules () ((just-a {:a x}) x))) (just-a {:a 1 :b 2})");
    let _ = eval_err(
        "(define-syntax just-a (syntax-rules () ((just-a {:a x}) x))) (let ((k :b)) (just-a {:a 1,,k 2}))",
    );

    // Template vector/dict lowering stays hygienic and nested dict print is readable.
    assert_eq!(
        eval_str(
            r#"
            (define-syntax mk
              (syntax-rules ()
                ((mk x) (list [x (+ x 1)] {:v x}))))
            (let ((vector 999) (dict 999))
              (mk 5))
            "#
        ),
        "(#(5 6) {:v 5})"
    );
    let printed_nested = eval_str("{:a {:b [1 2]}}");
    assert!(printed_nested.contains("1 2"), "got: {printed_nested}");

    // restore_data_gensyms 3-mode FSM.
    assert_eq!(
        eval_str(
            r#"
            (define (add1 n) (+ n 1))
            (define-syntax quote-vec (syntax-rules () ((_) '[free-sym])))
            (define-syntax quote-dict (syntax-rules () ((_) '{:a free-sym})))
            (define-syntax code-quoted-vec (syntax-rules () ((_ x) ['free-sym x])))
            (define-syntax qq-vec (syntax-rules () ((_ x) `[free-sym ,,x])))
            (define-syntax qq-dict (syntax-rules () ((_ x) `{:a free-sym :b ,x})))
            (define-syntax qq-const-vec (syntax-rules () ((_ x) `#(free-sym ,(add1 x)))))
            (define-syntax unquote-under-quote (syntax-rules () ((_) '(unquote free-sym))))
            (define-syntax non-head-unquote (syntax-rules () ((_) '(a unquote b))))
            (define-syntax nested-qq (syntax-rules () ((_ x) ``(a ,,x ,b))))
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
                  (let ((tmp 999)) (vector-ref `#(a ,tmp) 1))))
              (map symbol->string (unquote-under-quote))
              (map symbol->string (non-head-unquote))
              (let ((x 7)) (equal? (nested-qq x) '(quasiquote (a (unquote 7) (unquote b)))))
              (quote-hygiene-keep)
              (symbol->string (outer-q)))
            "#
        ),
        "(#t #t (\"free-sym\" \"ok\") (\"free-sym\" 9) \"free-sym\" 8 ((\"free-sym\" 11) 999) (\"unquote\" \"free-sym\") (\"a\" \"unquote\" \"b\") #t (1 2) \"x\")"
    );
}

#[test]
fn wave0_racket_syntax_rules_dict_ellipsis_and_bound_identifier() {
    assert_eq!(
        eval_str(
            r#"
            (define-syntax r-pipe
              (syntax-rules [=>]
                [(r-pipe x => f) (f x)]))
            (define-syntax-rule (swap-vec a b) [b a])
            (list (r-pipe 21 => (lambda (n) (* n 2))) (swap-vec 1 2))
            "#
        ),
        "(42 #(2 1))"
    );

    let _ = eval_err(
        "(define-syntax only-vec (syntax-rules () ((only-vec [a b]) 'bracket))) (only-vec #(1 2))",
    );
    let _ = eval_err(
        "(define-syntax only-const (syntax-rules () ((only-const #(a b)) 'hash))) (only-const [1 2])",
    );
    let _ = eval_err("(define-syntax bad (syntax-rules #(a) ((bad x) x)))");

    assert_door(
        "(define-syntax d (syntax-rules () ((d x ...) {:k x ...})))",
        "E-DICT-ELLIPSIS-UNSUPPORTED",
        "dict",
    );
    assert_door(
        "(define-syntax d (syntax-rules () ((d k v ...) {k v ...})))",
        "E-DICT-ELLIPSIS-UNSUPPORTED",
        "dict",
    );
    assert_door(
        "(define-syntax-rule bad 42)",
        "E-DEFINE-SYNTAX-RULE-SHAPE",
        "define-syntax-rule",
    );

    // Deep mutual letrec-syntax (250 elements) & R7RS bound-identifier=? matching.
    let ones_250 = std::iter::repeat_n("1", 250).collect::<Vec<_>>().join(" ");
    let mutual_src = format!(
        r#"
        (letrec-syntax
            ((my-even?
              (syntax-rules ()
                ((my-even? ()) #t)
                ((my-even? (x . xs)) (my-odd? xs))))
             (my-odd?
              (syntax-rules ()
                ((my-odd? ()) #f)
                ((my-odd? (x . xs)) (my-even? xs)))))
          (my-even? '({ones_250})))
        "#
    );
    assert_eq!(eval_str(&mutual_src), "#t");

    assert_eq!(
        eval_str(
            r#"
            (let-syntax
                ((m (syntax-rules ()
                      ((m x)
                       (let-syntax
                           ((n (syntax-rules (k)
                                 ((n x) 'bound-identifier=?)
                                 ((n y) 'free-identifier=?))))
                         (n z))))))
              (m k))
            "#
        ),
        "bound-identifier=?"
    );
}

#[test]
fn wave0_static_validation_free_vars_and_wireframe_parity() {
    let manifest = base_roster_manifest();

    // Positive: [x y] formals and keyword alias.
    let ok_model = SchemeSemanticModel::new("(lambda [x y] (+ x y))", manifest.clone());
    assert!(
        ok_model.validate_program().is_empty(),
        "expected no diagnostics for (lambda [x y] (+ x y)), got: {:?}",
        ok_model.validate_program()
    );
    assert_eq!(
        eval_str("(define fn lambda) ((fn (x) (+ x 1)) 5)"),
        "6"
    );
    let alias_model =
        SchemeSemanticModel::new("(define fn lambda) ((fn (x) (+ x 1)) 5)", manifest.clone());
    assert!(
        alias_model.validate_program().is_empty(),
        "expected no diagnostics for keyword alias, got: {:?}",
        alias_model.validate_program()
    );

    // Negative cases must all emit diagnostics.
    for bad in [
        "(cond [(> 1 0) (unbound-in-bracket-cond)])",
        "[1 (unbound-in-vec)]",
        "{:a (unbound-in-dict)}",
        "(let ((define (lambda (a b) a))) (define unbound-shadowed-def 2))",
        "(define (cond x) x) (cond unbound-in-top-cond)",
        "(let-syntax ((id (syntax-rules () ((id x) x)))) (unbound-in-let-syntax))",
        "(define-macro (m x) x)",
    ] {
        let model = SchemeSemanticModel::new(bad, manifest.clone());
        let diags = model.validate_program();
        assert!(
            !diags.is_empty(),
            "expected static validation diagnostic for `{bad}`, got none"
        );
        if bad.contains("define-macro") {
            assert!(
                diags.iter().any(|d| d.code == DiagnosticCode::ProhibitedDynamics
                    || d.code == DiagnosticCode::BoundToDoor
                    || d.code == DiagnosticCode::UnboundSymbol),
                "unexpected diagnostic for define-macro: {diags:?}"
            );
        }
    }

    // free_vars handles [x y] formals.
    let lam_model = SchemeSemanticModel::new("(lambda [x y] (+ x y))", manifest);
    let fv = free_vars(&lam_model.program().forms[0], &BTreeSet::new());
    let expected_fv: BTreeSet<String> = ["+".to_owned()].into_iter().collect();
    assert_eq!(fv, expected_fv);

    // Wireframe emits zero orphan closure nodes for (cond ((dict :a 7) => ask)).
    let mut wf_manifest = CapabilityManifest::default();
    wf_manifest.symbols.insert(
        "ask".to_owned(),
        SymbolContractManifest::source_fn("ask", true),
    );
    let wf_model = SchemeSemanticModel::new("(cond ((dict :a 7) => ask))", wf_manifest.clone());
    let wf = build_wireframe(&wf_model.program().forms, &wf_manifest);
    let orphan_closures = wf
        .main
        .nodes
        .iter()
        .filter(|n| matches!(n, WireframeNode::Closure { .. }))
        .count();
    assert_eq!(orphan_closures, 0, "expected 0 orphan closures, got {orphan_closures}");

    // Shadowed `if` is not classified as a Mux (If).
    let shadowed_if = SchemeSemanticModel::new(
        r#"(let ((if (lambda (x) x))) (if (ask "hi")))"#,
        wf_manifest,
    );
    assert!(
        !matches!(shadowed_if.program().forms[0].kind, CoreFormKind::If { .. }),
        "shadowed `if` must not classify as If"
    );
}
