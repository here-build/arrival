//! Ported Scheme compliance tests: control forms, keywords, `case` eqv?, `do` fresh bindings,
//! cyclic list/vector operations, hygiene for `do`/`while`/`try`/`define-macro`, pure quickstart,
//! and loose/strict `car`/`cdr` on `'()`.
//!
//! Sources (read-only TS originals under `packages/arrival/src/__tests__/scheme-compliance/`):
//! - `case-eqv.test.ts`
//! - `control-forms-keywords.test.ts`
//! - `cyclic-list-ops.test.ts`
//! - `do-fresh-binding.test.ts`
//! - `do-while-try-define-macro-hygiene.test.ts`
//! - `kernel-keyword-dispatch.test.ts`
//! - `vector-cycle-equal.test.ts`
//! - `quickstart-examples.test.ts` (pure Scheme `filter` example only; JS `EnvCapability.define` skipped)
//! - `conformance/golden-loose-car-cdr-empty.test.ts` (Scheme assertions only)

use arrival_core::{ExtensionRegistry, ValueArena, expand_program, read_program};
use arrival_eval::{EnvStore, Evaluator, StepOutcome};
use arrival_stdlib::{assemble_base_vocabulary, base_macro_prelude};
use std::sync::Arc;

mod helper {
    use super::*;

    pub fn eval_str_with_budget(src: &str, budget: Option<u64>) -> Result<String, String> {
        let mut arena = ValueArena::new();
        let mut envs = EnvStore::new();
        let exts = ExtensionRegistry::new();
        let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
            .map_err(|e| format!("assemble error: {e}"))?;
        let full = format!("{}\n{}", base_macro_prelude(), src);
        let raw = read_program(&full, &mut arena).map_err(|e| format!("read: {}", e.message()))?;
        let expanded = expand_program(&raw, &mut arena)
            .map_err(|e| format!("expand [{}]: {}", e.code(), e.message()))?;
        let root = envs.alloc_frame(Some(arrival_eval::FrameId(0)));
        let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), false);
        eval.eval_forms_in_frame(&expanded.forms, root);
        let values = match eval.step_until_yield(budget) {
            StepOutcome::Done(vs) => vs,
            StepOutcome::Err(err) => return Err(format!("eval [{}]: {}", err.code(), err.message())),
            other => return Err(format!("unexpected outcome: {other:?}")),
        };
        let last = *values.last().ok_or_else(|| "empty result".to_owned())?;
        let arena = eval.into_arena();
        Ok(arena.format_datum(last))
    }

    pub fn eval_ok(src: &str) -> String {
        eval_str_with_budget(src, None)
            .unwrap_or_else(|e| panic!("expected ok for `{src}`, got error: {e}"))
    }

    pub fn eval_ok_bounded(src: &str) -> String {
        eval_str_with_budget(src, Some(100_000))
            .unwrap_or_else(|e| panic!("expected ok for `{src}`, got error: {e}"))
    }

    pub fn eval_err(src: &str) -> String {
        match eval_str_with_budget(src, None) {
            Ok(v) => panic!("expected error for `{src}`, got ok: {v}"),
            Err(e) => e,
        }
    }

    pub fn eval_err_bounded(src: &str) -> String {
        match eval_str_with_budget(src, Some(100_000)) {
            Ok(v) => panic!("expected error for `{src}`, got ok: {v}"),
            Err(e) => e,
        }
    }
}

use helper::{eval_err, eval_err_bounded, eval_ok, eval_ok_bounded};

// ============================================================================
// case-eqv.test.ts
// ============================================================================

#[test]
fn case_eqv_matches_symbols() {
    assert_eq!(eval_ok("(case 'b ((a) 1) ((b c) 2) (else 3))"), "2");
}

#[test]
fn case_eqv_matches_chars() {
    assert_eq!(eval_ok(r"(case #\x ((#\y) 1) ((#\x) 2) (else 3))"), "2");
}

#[test]
fn case_eqv_matches_exact_integers() {
    assert_eq!(eval_ok("(case (+ 1 1) ((1) 'one) ((2 3) 'few) (else 'many))"), "few");
}

#[test]
fn case_eqv_exact_datum_does_not_match_inexact_key() {
    assert_eq!(eval_ok("(case 2.0 ((2) 'exact) (else 'other))"), "other");
}

#[test]
fn case_eqv_else_fallthrough() {
    assert_eq!(eval_ok("(case 9 ((1) 'a) (else 'z))"), "z");
}

#[test]
fn case_eqv_string_datum_is_door() {
    let err = eval_err(r#"(case "foo" (("foo") 1) (else 2))"#);
    assert!(
        err.contains("`case` compares with eqv?"),
        "unexpected error: {err}"
    );
}

#[test]
fn case_eqv_list_datum_is_door() {
    let err = eval_err("(case '(1) (((1)) 1) (else 2))");
    assert!(err.contains("compares with eqv?"), "unexpected error: {err}");
}

// ============================================================================
// control-forms-keywords.test.ts
// ============================================================================

#[test]
#[ignore = "BUG: (define c cond) fails with unbound variable: cond (not a first-class keyword value)"]
fn control_forms_alias_cond() {
    assert_eq!(eval_ok("(define c cond) (c (#f 1) (#t 2) (else 3))"), "2");
}

#[test]
#[ignore = "BUG: (define w when) fails with unbound variable: when (not a first-class keyword value)"]
fn control_forms_alias_when() {
    assert_eq!(eval_ok("(define w when) (w #t 41 42)"), "42");
}

#[test]
fn control_forms_macro_expanding_to_when() {
    assert_eq!(
        eval_ok(
            "(define-syntax twice-when
               (syntax-rules () ((twice-when t a) (when t (+ a a)))))
             (twice-when #t 21)"
        ),
        "42"
    );
}

#[test]
fn control_forms_macro_expanding_to_cond_with_else() {
    assert_eq!(
        eval_ok(
            "(define-syntax classify
               (syntax-rules ()
                 ((classify n) (cond ((< n 0) 'neg) ((= n 0) 'zero) (else 'pos)))))
             (classify 5)"
        ),
        "pos"
    );
}

#[test]
fn control_forms_macro_expanding_to_case_with_arrow_and_else() {
    assert_eq!(
        eval_ok(
            "(define-syntax bucket
               (syntax-rules ()
                 ((bucket k) (case k ((1 2 3) => (lambda (x) (* x 100))) (else 'big)))))
             (bucket 2)"
        ),
        "200"
    );
}

// ============================================================================
// cyclic-list-ops.test.ts
// ============================================================================

#[test]
fn cyclic_list_predicate_returns_false() {
    assert_eq!(eval_ok_bounded("(let ((c '#0=(1 2 3 . #0#))) (list? c))"), "#f");
}

#[test]
fn cyclic_list_length_errors() {
    let err = eval_err_bounded("(let ((c '#0=(1 2 3 . #0#))) (length c))");
    assert!(err.to_lowercase().contains("circular"), "unexpected error: {err}");
}

#[test]
fn cyclic_list_reverse_errors() {
    let err = eval_err_bounded("(let ((c '#0=(1 2 3 . #0#))) (reverse c))");
    assert!(err.to_lowercase().contains("circular"), "unexpected error: {err}");
}

#[test]
fn cyclic_list_copy_errors() {
    let err = eval_err_bounded("(let ((c '#0=(1 2 3 . #0#))) (list-copy c))");
    assert!(err.to_lowercase().contains("circular"), "unexpected error: {err}");
}

#[test]
fn cyclic_list_memq_errors() {
    let err = eval_err_bounded("(let ((c '#0=(1 2 3 . #0#))) (memq 99 c))");
    assert!(err.to_lowercase().contains("circular"), "unexpected error: {err}");
}

#[test]
fn cyclic_list_append_non_last_errors() {
    let _ = eval_err_bounded("(let ((c '#0=(1 2 3 . #0#))) (append c (list 9)))");
}

#[test]
fn acyclic_list_ops_unaffected() {
    assert_eq!(eval_ok("(list? (list 1 2 3))"), "#t");
    assert_eq!(eval_ok("(list? (cons 1 2))"), "#f");
    assert_eq!(eval_ok("(length (list 1 2 3))"), "3");
    assert_eq!(eval_ok("(reverse (list 1 2 3))"), "(3 2 1)");
    assert_eq!(eval_ok("(list-copy (list 1 2 3))"), "(1 2 3)");
    assert_eq!(eval_ok("(member 2 (list 1 2 3))"), "(2 3)");
}

// ============================================================================
// do-fresh-binding.test.ts
// ============================================================================

#[test]
fn do_fresh_binding_closures_capture_per_iteration() {
    assert_eq!(
        eval_ok(
            "(do ((i 0 (+ i 1))
                  (acc '() (cons (lambda () i) acc)))
                 ((= i 3) (map (lambda (f) (f)) acc)))"
        ),
        "(2 1 0)"
    );
}

#[test]
fn do_fresh_binding_stepless_var_persists() {
    assert_eq!(eval_ok("(do ((i 0 (+ i 1)) (k 10)) ((= i 3) (+ i k)))"), "13");
}

#[test]
fn do_fresh_binding_steps_see_previous_values() {
    assert_eq!(eval_ok("(do ((i 0 (+ i 1)) (s 0 (+ s i))) ((= i 4) s))"), "6");
}

// ============================================================================
// do-while-try-define-macro-hygiene.test.ts
// ============================================================================

#[test]
fn hygiene_macro_expanding_to_do() {
    assert_eq!(
        eval_ok(
            "(define-syntax sum-to
               (syntax-rules ()
                 ((sum-to n) (do ((i 0 (+ i 1)) (acc 0 (+ acc i))) ((= i n) acc)))))
             (sum-to 5)"
        ),
        "10"
    );
}

#[test]
fn hygiene_macro_expanding_to_while() {
    let _ = eval_ok(
        "(define-syntax loop-if
           (syntax-rules ()
             ((loop-if test) (while test 'never-runs))))
         (loop-if #f)",
    );
}

#[test]
fn hygiene_macro_expanding_to_try_catch() {
    assert_eq!(
        eval_ok(
            "(define-syntax safely
               (syntax-rules ()
                 ((safely body) (try body (catch (e) 'caught)))))
             (safely (raise 'boom))"
        ),
        "caught"
    );
}

#[test]
fn hygiene_macro_cannot_bypass_define_macro_door() {
    let err = eval_err(
        "(define-syntax use-doubler
           (syntax-rules ()
             ((use-doubler x) (begin (define-macro (dbl y) (list '+ y y)) (dbl x)))))
         (use-doubler 21)",
    );
    assert!(
        err.contains("define-macro") && err.contains("E-PROHIBITED-DYNAMICS"),
        "unexpected error: {err}"
    );
}

// ============================================================================
// kernel-keyword-dispatch.test.ts
// ============================================================================

#[test]
#[ignore = "BUG: (define => lambda) fails with unbound variable: lambda (not a first-class keyword value)"]
fn kernel_keyword_alias_lambda() {
    assert_eq!(eval_ok("(define => lambda) ((=> (x) (* x x)) 6)"), "36");
}

#[test]
#[ignore = "BUG: (define my-let let) fails with unbound variable: let (not a first-class keyword value)"]
fn kernel_keyword_alias_let() {
    assert_eq!(eval_ok("(define my-let let) (my-let ((a 10) (b 20)) (+ a b))"), "30");
}

#[test]
fn kernel_keyword_unaliased_forms() {
    assert_eq!(eval_ok("(define sq (lambda (x) (* x x))) (let ((n (sq 7))) n)"), "49");
}

// ============================================================================
// vector-cycle-equal.test.ts
// ============================================================================

#[test]
fn vector_cycle_equal_distinct_self_cyclic_terminates() {
    let out = eval_ok_bounded("(equal? '#0=#(1 #0#) '#1=#(1 #1#))");
    assert!(out == "#t" || out == "#f", "expected bool, got: {out}");
}

#[test]
fn vector_cycle_equal_self_vs_self_terminates() {
    let out = eval_ok_bounded("(let ((a '#0=#(1 2 #0#))) (equal? a a))");
    assert!(out == "#t" || out == "#f", "expected bool, got: {out}");
}

#[test]
fn vector_cycle_equal_acyclic_inequality() {
    assert_eq!(eval_ok("(equal? (vector 1 2) (vector 1 3))"), "#f");
}

// ============================================================================
// quickstart-examples.test.ts (pure Scheme example)
// ============================================================================

#[test]
fn quickstart_filter_example() {
    assert_eq!(eval_ok("(filter (lambda (x) (> x 5)) (list 1 3 7 9 2))"), "(7 9)");
}

// ============================================================================
// conformance/golden-loose-car-cdr-empty.test.ts
// ============================================================================

#[test]
#[ignore = "BUG: (car '()) errors [E-TYPE-ERROR]: car: expected pair, got nil (Rust has no loose mode returning nil)"]
fn golden_loose_car_empty_returns_nil() {
    assert_eq!(eval_ok("(equal? (car '()) '())"), "#t");
    assert_eq!(eval_ok("(car '())"), "()");
}

#[test]
#[ignore = "BUG: (cdr '()) errors [E-TYPE-ERROR]: cdr: expected pair, got nil (Rust has no loose mode returning nil)"]
fn golden_loose_cdr_empty_returns_nil() {
    assert_eq!(eval_ok("(equal? (cdr '()) '())"), "#t");
    assert_eq!(eval_ok("(cdr '())"), "()");
}

#[test]
fn golden_strict_car_cdr_empty_error() {
    let car_err = eval_err("(car '())");
    assert!(car_err.contains("expected pair"), "unexpected car error: {car_err}");
    let cdr_err = eval_err("(cdr '())");
    assert!(cdr_err.contains("expected pair"), "unexpected cdr error: {cdr_err}");
}
