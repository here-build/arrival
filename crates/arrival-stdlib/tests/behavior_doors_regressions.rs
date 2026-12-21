//! Pure Doors and root Scheme regression tests ported from `packages/arrival/src/__tests__/`.
//!
//! Ported suites (11 active Scheme suites; `tier-honesty.law.test.ts` is pure JS replay/PayloadStoreFake):
//! - `doors/idiom-routing.law.test.ts` (live Scheme evaluation half)
//! - `doors/purity.law.test.ts` (all 29 purity doors + positive copy assertions)
//! - `doors/resource-caps.law.test.ts`
//! - `r7rs-numbers.test.ts`
//! - `r7rs-unicode.test.ts`
//! - `r7rs-identity.test.ts`
//! - `boolean-landmine-regression.test.ts`
//! - `comparison-divergence.test.ts` (loose/numeric/cross-type + strict-mode gap note)
//! - `not-callable-doors.test.ts`
//! - `projection-nil-tolerance.test.ts` (loose/pair/type-error/vector + strict-mode gap note)
//! - `vector-literal-immutable.test.ts`

use arrival_core::{
    ArrivalError, ExtensionRegistry, ValueArena, ValueId, expand_program, read_program,
};
use arrival_eval::{EnvStore, Evaluator, StepOutcome};
use arrival_stdlib::{assemble_base_vocabulary, base_macro_prelude};
use std::sync::Arc;

fn try_eval_with_opts(
    src: &str,
    max_steps: Option<u64>,
    strict: bool,
) -> Result<(String, ValueArena, ValueId), ArrivalError> {
    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let exts = ExtensionRegistry::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("assemble_base_vocabulary");
    let full = format!("{}\n{}", base_macro_prelude(), src);
    let raw = read_program(&full, &mut arena).map_err(ArrivalError::from)?;
    let expanded = expand_program(&raw, &mut arena).map_err(ArrivalError::from)?;
    let root = envs.alloc_frame(Some(arrival_eval::FrameId(0)));
    let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), false)
        .with_strict(strict);
    eval.eval_forms_in_frame(&expanded.forms, root);
    let values = match eval.step_until_yield(max_steps) {
        StepOutcome::Done(vs) => vs,
        StepOutcome::Err(err) => return Err(err),
        other => panic!("unexpected eval outcome for `{src}`: {other:?}"),
    };
    let last = *values.last().expect("at least one result value");
    let arena = eval.into_arena();
    let text = arena.format_datum(last);
    Ok((text, arena, last))
}

fn try_eval_with_steps(
    src: &str,
    max_steps: Option<u64>,
) -> Result<(String, ValueArena, ValueId), ArrivalError> {
    try_eval_with_opts(src, max_steps, false)
}

fn eval_strict_err(src: &str) -> ArrivalError {
    match try_eval_with_opts(src, None, true) {
        Ok((val, _, _)) => panic!("expected strict error for `{src}`, got ok: {val}"),
        Err(err) => err,
    }
}

fn try_eval(src: &str) -> Result<(String, ValueArena, ValueId), ArrivalError> {
    try_eval_with_steps(src, None)
}

fn eval_str(src: &str) -> String {
    match try_eval(src) {
        Ok((text, _, _)) => text,
        Err(err) => panic!("expected Ok for `{src}`, got error: {err}"),
    }
}

fn eval_text(src: &str) -> String {
    match try_eval(src) {
        Ok((text, arena, id)) => arena.as_string(id).map(str::to_owned).unwrap_or(text),
        Err(err) => panic!("expected Ok for `{src}`, got error: {err}"),
    }
}

fn eval_err(src: &str) -> ArrivalError {
    match try_eval(src) {
        Err(err) => err,
        Ok((text, _, _)) => panic!("expected error for `{src}`, got value: {text}"),
    }
}

fn err_full(err: &ArrivalError) -> String {
    match err.hint() {
        Some(h) => format!("[{}] {} ({h})", err.code(), err.message()),
        None => format!("[{}] {}", err.code(), err.message()),
    }
}

fn assert_err_contains_any(src: &str, needles: &[&str]) {
    let err = eval_err(src);
    let full = err_full(&err).to_lowercase();
    assert!(
        needles.iter().any(|n| full.contains(&n.to_lowercase())),
        "for `{src}`, expected error matching any of {needles:?}, got: {}",
        err_full(&err)
    );
}

fn assert_purity_door(src: &str, needles: &[&str]) {
    let err = eval_err(src);
    let code = err.code();
    let full = err_full(&err).to_lowercase();
    assert!(
        code == "E-PROHIBITED-DYNAMICS"
            || code == "E-CONTRACT-PURITY"
            || code.starts_with("E-DOOR")
            || code.starts_with("D-")
            || full.contains("omitted")
            || full.contains("frozen")
            || full.contains("purity")
            || full.contains("not available")
            || full.contains("by design"),
        "for `{src}`, expected purity door error, got: {}",
        err_full(&err)
    );
    assert!(
        needles.iter().any(|n| full.contains(&n.to_lowercase()))
            || full.contains("prohibited in arrival"),
        "for `{src}`, expected door message matching any of {needles:?}, got: {}",
        err_full(&err)
    );
}

// =============================================================================
// doors/idiom-routing.law.test.ts (live Scheme evaluation half)
// =============================================================================

#[test]
fn doors_idiom_routing_live() {
    assert_eq!(eval_str("(eq? #:query :query)"), "#t");

    let req_err = err_full(&eval_err("(require 'scheme/parse-json)"));
    assert!(
        !req_err.contains("parse-json") || req_err.contains("require"),
        "require error: {req_err}"
    );
    assert!(
        req_err.to_lowercase().contains("require"),
        "expected require in error, got: {req_err}"
    );

    assert_purity_door(
        "(with-input-from-file)",
        &["no file ports", "filesystem tool", "is not available"],
    );
    assert_err_contains_any(",59", &["quasiquote"]);
    assert_err_contains_any("(unquote 59)", &["unquote"]);
}

// =============================================================================
// doors/purity.law.test.ts (all 29 rows + positive copies)
// =============================================================================

#[test]
fn doors_purity_all_29_dynamics_multireturn_mutators() {
    let cases: [(&str, &str, &[&str]); 29] = [
        ("call/cc", "(call/cc (lambda (k) (k 1)))", &["omitted from arrival by design"]),
        (
            "call-with-current-continuation",
            "(call-with-current-continuation (lambda (k) (k 1)))",
            &["omitted from arrival by design"],
        ),
        (
            "dynamic-wind",
            "(dynamic-wind (lambda () 1) (lambda () 2) (lambda () 3))",
            &["omitted from arrival by design"],
        ),
        ("make-parameter", "(make-parameter 10)", &["omitted from arrival by design"]),
        ("parameterize", "(parameterize () 1)", &["omitted from arrival by design"]),
        ("delay", "(delay 1)", &["omitted from arrival by design"]),
        ("force", "(force 1)", &["omitted from arrival by design"]),
        ("make-promise", "(make-promise 1)", &["omitted from arrival by design"]),
        ("delay-force", "(delay-force (delay 1))", &["omitted from arrival by design"]),
        ("promise?", "(promise? 1)", &["omitted from arrival by design"]),
        ("values", "(values 1 2)", &["omitted from arrival by design"]),
        (
            "call-with-values",
            "(call-with-values (lambda () 1) list)",
            &["omitted from arrival by design"],
        ),
        ("let-values", "(let-values 1 2)", &["omitted from arrival by design"]),
        ("let*-values", "(let*-values 1 2)", &["omitted from arrival by design"]),
        ("define-values", "(define-values 1 2)", &["omitted from arrival by design"]),
        (
            "set!",
            "(let ((x 1)) (set! x 2))",
            &["violates value provenance", "mutates", "omitted"],
        ),
        (
            "set-car!",
            "(set-car! (list 1 2) 9)",
            &["frozen by design", "construct a new value"],
        ),
        (
            "set-cdr!",
            "(set-cdr! (list 1 2) 9)",
            &["frozen by design", "construct a new value"],
        ),
        (
            "append!",
            "(append! (list 1 2) (list 3))",
            &["frozen by design", "construct a new value"],
        ),
        (
            "list-set!",
            "(list-set! (list 1 2 3) 0 9)",
            &["frozen by design", "build the updated list"],
        ),
        (
            "vector-set!",
            "(vector-set! (vector 1 2 3) 0 9)",
            &["frozen by design", "construct a new value"],
        ),
        (
            "vector-fill!",
            "(vector-fill! (vector 1 2 3) 0)",
            &["frozen by design", "construct a new value"],
        ),
        (
            "vector-copy!",
            "(vector-copy! (vector 1 2 3) 0 (vector 4 5 6))",
            &["frozen by design", "construct a new value"],
        ),
        (
            "string-set!",
            r#"(string-set! (string #\a #\b) 0 #\z)"#,
            &["frozen by design", "construct a new value"],
        ),
        (
            "string-fill!",
            r#"(string-fill! (string #\a #\b) #\z)"#,
            &["frozen by design", "construct a new value"],
        ),
        (
            "string-copy!",
            r#"(string-copy! (string #\a #\b) 0 (string #\c #\d))"#,
            &["frozen by design", "construct a new value"],
        ),
        (
            "bytevector-u8-set!",
            "(bytevector-u8-set! (bytevector 1 2 3) 0 9)",
            &["frozen by design", "construct a new value"],
        ),
        (
            "bytevector-copy!",
            "(bytevector-copy! (bytevector 1 2 3) 0 (bytevector 4 5 6))",
            &["frozen by design", "construct a new value"],
        ),
        (
            "bytevector-fill!",
            "(bytevector-fill! (bytevector 1 2 3) 0)",
            &["frozen by design", "construct a new value"],
        ),
    ];
    for (_name, src, needles) in cases {
        assert_purity_door(src, needles);
    }
}

#[test]
fn doors_purity_non_mutating_copies_work() {
    assert_eq!(eval_str("(vector->list (vector-copy (vector 1 2 3)))"), "(1 2 3)");
    assert_eq!(eval_str("(bytevector-copy (bytevector 1 2 3))"), "#u8(1 2 3)");
}

// =============================================================================
// doors/resource-caps.law.test.ts
// =============================================================================

#[test]
fn doors_resource_caps_allocation_limits() {
    assert_err_contains_any(
        r#"(make-string 100000000 #\x)"#,
        &["allocation limit", "exceeds"],
    );
    assert_err_contains_any(
        "(make-vector 100000000 #f)",
        &["allocation limit", "exceeds"],
    );
}

#[test]
fn doors_resource_caps_parser_nesting_depth() {
    let deep = format!("{}1{}", "(".repeat(10_000), ")".repeat(10_000));
    let err = eval_err(&deep);
    let full = err_full(&err).to_lowercase();
    assert!(
        full.contains("nest") || full.contains("depth") || full.contains("too deep"),
        "expected parse depth error, got: {}",
        err_full(&err)
    );
    assert!(!full.contains("maximum call stack"));
}

#[test]
fn doors_resource_caps_step_budget() {
    let err = match try_eval_with_steps("(let loop () (loop))", Some(500)) {
        Err(e) => e,
        Ok((v, _, _)) => panic!("expected budget error, got {v}"),
    };
    assert_eq!(err.code(), "E-BUDGET-EXCEEDED");
}

// =============================================================================
// r7rs-numbers.test.ts
// =============================================================================

#[test]
fn r7rs_numbers_ratio_exactness() {
    assert_eq!(eval_str("(exact? (/ 1 3))"), "#t");
    assert_eq!(eval_str("(+ 1/3 1/3 1/3)"), "1");
    assert_eq!(eval_str("(exact? (+ 1/3 1/3 1/3))"), "#t");
    assert_eq!(eval_str("(numerator (/ 6 4))"), "3");
    assert_eq!(eval_str("(denominator (/ 6 4))"), "2");
}

#[test]
fn r7rs_numbers_overflow_and_parse_gates() {
    assert_err_contains_any("(expt 2 1000)", &["overflow"]);
    assert_err_contains_any("(* 94906266 94906266)", &["overflow"]);
    assert_err_contains_any("(+ 9007199254740992 1)", &["safe-integer", "overflow"]);
    assert_err_contains_any("999999999999999998", &["safe-integer", "overflow"]);
    assert_err_contains_any(
        "(< 999999999999999998 999999999999999999)",
        &["safe-integer", "overflow"],
    );
}

#[test]
fn r7rs_numbers_encode_edge_exactness_law() {
    assert_eq!(eval_str("(exact? (floor 2.5))"), "#f");
    assert_eq!(eval_str("(exact? (quotient 7.0 2))"), "#f");
    assert_eq!(eval_str("(exact? (gcd 4.0 6))"), "#f");
    assert_eq!(eval_str("(exact? (abs -0.0))"), "#f");
}

#[test]
fn r7rs_numbers_invariants_and_cross_exactness() {
    assert_eq!(eval_str("(exact? (expt 2 10))"), "#t");
    assert_eq!(eval_str("(expt 0 0)"), "1");
    assert_eq!(eval_str("(eqv? +inf.0 +inf.0)"), "#t");
    assert_eq!(eval_str("(inexact 1/2)"), "0.5");
    assert_eq!(eval_str("(exact? (expt 2 -1))"), "#t");
    assert_eq!(eval_str("(exact? (exact 1e-10))"), "#t");
    assert_eq!(eval_str("(= (exact 1e-10) 1/10000000000)"), "#t");
    let ns5 = eval_text("(number->string 5.0)");
    assert!(ns5 == "5.0" || ns5 == "5.", "got {ns5}");
    assert_eq!(eval_str("(exact->inexact 1/2)"), "0.5");
    assert_eq!(eval_str("(exact? (inexact->exact 0.5))"), "#t");
    assert_eq!(eval_str("(inexact->exact 0.5)"), "1/2");
    let _ = eval_err("(inexact->exact +inf.0)");
    let _ = eval_err("(inexact->exact +nan.0)");
    assert_eq!(eval_str("(inexact->exact -0.0)"), "0");
    assert_eq!(eval_str("(exact? (inexact->exact -0.0))"), "#t");
    assert_err_contains_any("(quotient (/ 3 2) 1)", &["quotient: not an integer", "not an integer", "expected exact integer"]);
    assert_err_contains_any("(/ 1 0)", &["division by zero"]);
    assert_eq!(eval_str("(sort (list 1 1.0 2 2.0) >)"), "(2 2.0 1 1.0)");
    assert_eq!(
        eval_str("(map exact? (sort (list 1 1.0 2 2.0) >))"),
        "(#t #f #t #f)"
    );
    assert_eq!(eval_str(r#"(string->number "10/2")"#), "5");
    assert_eq!(eval_str(r#"(exact? (string->number "10/2"))"#), "#t");

    assert_eq!(eval_str("(= 1 1.0)"), "#t");
    assert_eq!(eval_str("(eqv? 1 1.0)"), "#f");
    assert_eq!(eval_str("(equal? 1 1.0)"), "#f");
    assert_eq!(eval_str("(eqv? 0.0 -0.0)"), "#f");
}

// =============================================================================
// r7rs-unicode.test.ts
// =============================================================================

#[test]
fn r7rs_unicode_code_points_and_folding() {
    assert_eq!(eval_str(r#"(string-length "😀")"#), "1");
    assert_eq!(eval_str(r#"(char->integer #\A)"#), "65");
    assert_eq!(eval_str(r#"(char-foldcase #\A)"#), r#"#\a"#);
    assert_eq!(eval_str(r#"(char->integer #\😀)"#), "128512");
    assert_eq!(eval_str("(char->integer (integer->char 128512))"), "128512");
    assert_eq!(eval_str(r#"(char-foldcase #\ß)"#), r#"#\ß"#);
    assert_eq!(eval_str(r#"(char-alphabetic? #\漢)"#), "#t");
    assert_eq!(eval_str("(integer->char 7)"), r#"#\alarm"#);
}

// =============================================================================
// r7rs-identity.test.ts
// =============================================================================

#[test]
fn r7rs_identity_eq_eqv_strings_and_pairs() {
    assert_eq!(eval_str("(eq? 'foo 'foo)"), "#t");
    assert_eq!(eval_str("(eq? (list 1) (list 1))"), "#f");
    assert_eq!(eval_str("(eqv? (vector 1 2) (vector 1 2))"), "#f");
    assert_eq!(eval_str(r#"(string-length "😀")"#), "1");
    assert_eq!(
        eval_str(r#"(eq? (string-copy "abc") (string-copy "abc"))"#),
        "#f"
    );
    assert_eq!(
        eval_str(r#"(eqv? (string-copy "abc") (string-copy "abc"))"#),
        "#f"
    );
    assert_eq!(
        eval_str(r#"(eqv? (make-string 1 #\a) (make-string 1 #\a))"#),
        "#f"
    );
}

// =============================================================================
// boolean-landmine-regression.test.ts
// =============================================================================

#[test]
fn boolean_landmine_regression_all() {
    let sb = "(lambda (x) (if (> x 1) #t #f))";
    let even_sb = "(lambda (x) (if (even? x) #t #f))";
    let nil_pred = "(lambda (x) '())";

    assert_eq!(eval_str(&format!("(filter {sb} '(1 2 3))")), "(2 3)");
    assert_eq!(eval_str(&format!("(find {even_sb} '(1 2 3 4))")), "2");
    assert_eq!(eval_str("(find (lambda (x) #f) '(1 2 3))"), "#f");

    assert_eq!(eval_str(&format!("(filter {nil_pred} '(1 2 3))")), "(1 2 3)");
    assert_eq!(eval_str(&format!("(find {nil_pred} '(1 2 3))")), "1");
    assert_eq!(eval_str(&format!("(some {nil_pred} '(1 2 3))")), "#t");
    assert_eq!(eval_str(&format!("(take-while {nil_pred} '(1 2 3))")), "(1 2 3)");
    assert_eq!(eval_str(&format!("(drop-while {nil_pred} '(1 2 3))")), "()");

    assert_eq!(
        eval_str(&format!("(filter (complement {even_sb}) '(1 2 3 4))")),
        "(1 3)"
    );
    assert_eq!(eval_str("(filter (complement even?) '(1 2 3 4))"), "(1 3)");
    assert_eq!(
        eval_str(&format!("(if ((complement {even_sb}) 1) 'odd 'even)")),
        "odd"
    );

    assert_eq!(eval_str(&format!("(not ({even_sb} 1))")), "#t");
    assert_eq!(eval_str(&format!("(not ({even_sb} 2))")), "#f");
    assert_eq!(eval_str(&format!("(if ({even_sb} 1) 'yes 'no)")), "no");

    assert_eq!(eval_str("(member 2 '(1 2 3))"), "(2 3)");
    assert_eq!(eval_str("(assoc 'b '((a . 1) (b . 2)))"), "(b . 2)");
}

// =============================================================================
// comparison-divergence.test.ts
// =============================================================================

#[test]
fn comparison_divergence_numeric_and_loose() {
    assert_eq!(eval_str("(< 2 10)"), "#t");
    assert_eq!(eval_str("(< 10 2)"), "#f");
    assert_eq!(eval_str("(= 1 1.0)"), "#t");
    assert_eq!(eval_str("(<= 3 3)"), "#t");
    assert_eq!(eval_str("(> 5 4 3 2 1)"), "#t");
    assert_eq!(eval_str("(< 1 2 2 3)"), "#f");

    assert_eq!(eval_str(r#"(< "apple" "banana")"#), "#t");
    assert_eq!(eval_str(r#"(>= "z" "a")"#), "#t");
    assert_eq!(eval_str(r#"(< #\a #\b)"#), "#t");
    assert_eq!(eval_str("(< 'apple 'banana)"), "#t");

    assert_eq!(eval_str("(< (quote ()) 5)"), "#t");
    assert_eq!(eval_str("(< 5 (quote ()))"), "#f");
    assert_eq!(eval_str(r#"(< (quote ()) "a")"#), "#t");
    assert_eq!(eval_str("(<= (quote ()) (quote ()))"), "#t");
    assert_eq!(eval_str("(< (quote ()) (quote ()))"), "#f");
    assert_eq!(eval_str("(= (quote ()) (quote ()))"), "#t");
    assert_eq!(eval_str("(= (quote ()) 5)"), "#f");
    assert_eq!(eval_str("(= 5 (quote ()))"), "#f");

    for expr in [r#"(< "a" 5)"#, r#"(< 5 "a")"#, r#"(> #\a 5)"#, "(<= 'sym 3)", r#"(= "a" "a")"#] {
        let _ = eval_err(expr);
    }

    assert_eq!(
        eval_str("(equal? (sort (quote (3 () 1))) (quote (() 1 3)))"),
        "#t"
    );
}

#[test]
fn comparison_divergence_strict_mode() {
    for expr in [
        r#"(< "apple" "banana")"#,
        r#"(>= "z" "a")"#,
        r#"(< #\a #\b)"#,
        "(< 'apple 'banana)",
        "(< (quote ()) 5)",
        "(= (quote ()) (quote ()))",
        "(= (quote ()) 5)",
    ] {
        let err = eval_strict_err(expr);
        assert_eq!(err.code(), "E-TYPE-ERROR", "for `{expr}` got: {}", err_full(&err));
    }
    let (res, _, _) = try_eval_with_opts("(< 2 10)", None, true).expect("strict numeric <");
    assert_eq!(res, "#t");
    let (eq_res, _, _) = try_eval_with_opts("(= 1 1.0)", None, true).expect("strict numeric =");
    assert_eq!(eq_res, "#t");
}

// =============================================================================
// not-callable-doors.test.ts
// =============================================================================

#[test]
fn not_callable_doors_string_literal_and_computed_heads() {
    assert_err_contains_any(
        r#"("open-library/get_book_by_title" :title "Noa Noa")"#,
        &["is a string, not a function"],
    );
    assert_err_contains_any(
        r#"[("open-library/get_book_by_title" :title "Noa Noa")]"#,
        &["is a string, not a function"],
    );
    let foo_msg = err_full(&eval_err(r#"("foo" 1 2)"#));
    assert!(!foo_msg.starts_with("Cannot apply"));
    assert!(
        foo_msg.to_lowercase().contains("is a string, not a function"),
        "got: {foo_msg}"
    );

    assert_err_contains_any("(42 :x 1)", &["number", "not callable", "not a function"]);
    assert_err_contains_any("(((lambda () 1)))", &["extra parentheses", "not callable", "not a function"]);
    assert_err_contains_any("(((lambda () (dict :a 1))) :a)", &["dict"]);
    assert_err_contains_any("(((lambda () (vector 1 2 3))) 0)", &["vector"]);
}

// =============================================================================
// projection-nil-tolerance.test.ts
// =============================================================================

#[test]
fn projection_nil_tolerance_loose_and_type_errors() {
    assert_eq!(eval_str("(car '())"), "()");
    assert_eq!(eval_str("(cdr '())"), "()");
    assert_eq!(eval_str("(equal? (car '(7 8 9)) 7)"), "#t");
    assert_eq!(eval_str("(equal? (cdr '(7 8 9)) '(8 9))"), "#t");

    for expr in [r#""ab""#, "5", "#t", "#f", "(integer->char 65)", "'sym"] {
        let _ = eval_err(&format!("(car {expr})"));
        let _ = eval_err(&format!("(cdr {expr})"));
    }

    assert_eq!(eval_str("(equal? (car #(1 2 3)) 1)"), "#t");
    assert_eq!(eval_str("(equal? (cdr #(1 2 3)) #(2 3))"), "#t");
}

#[test]
fn projection_nil_tolerance_strict_mode() {
    for expr in [
        "(car '())",
        "(cdr '())",
        "(car #(1 2 3))",
        "(cdr #(1 2 3))",
    ] {
        let err = eval_strict_err(expr);
        assert_eq!(err.code(), "E-TYPE-ERROR", "for `{expr}` got: {}", err_full(&err));
    }
    let (car_ok, _, _) = try_eval_with_opts("(car '(7 8 9))", None, true).expect("strict car pair");
    assert_eq!(car_ok, "7");
    let (cdr_ok, _, _) = try_eval_with_opts("(cdr '(7 8 9))", None, true).expect("strict cdr pair");
    assert_eq!(cdr_ok, "(8 9)");
}

// =============================================================================
// vector-literal-immutable.test.ts
// =============================================================================

#[test]
fn vector_and_bytevector_immutable_regardless_of_origin() {
    assert_purity_door("(vector-set! #(1 2 3) 0 9)", &["omitted from arrival", "frozen"]);
    assert_purity_door(
        "(let ((v (vector 1 2 3))) (vector-set! v 0 9) v)",
        &["omitted from arrival", "frozen"],
    );
    assert_purity_door(
        "(let ((v (make-vector 2 0))) (vector-fill! v 7) v)",
        &["omitted from arrival", "frozen"],
    );
    assert_purity_door(
        "(let ((b (make-bytevector 2 0))) (bytevector-u8-set! b 0 5) b)",
        &["omitted from arrival", "frozen"],
    );
    assert_eq!(eval_str("(vector-ref #(7 8 9) 1)"), "8");
    assert_eq!(eval_str("(vector-ref (vector 7 8 9) 0)"), "7");
    assert_eq!(
        eval_str("(vector-ref (vector-map (lambda (x) (* x 2)) (vector 1 2 3)) 2)"),
        "6"
    );
}
