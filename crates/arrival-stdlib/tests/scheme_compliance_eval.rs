//! Ported Scheme compliance tests: evaluator, tail-call optimization (R7RS §3.5),
//! and lambda arity door.
//!
//! Sources (read-only TS originals under `packages/arrival/src/__tests__/scheme-compliance/`):
//! - `evaluator.spec.ts` (pure Scheme subset; JS-only generator/promise/host-Macro tests skipped)
//! - `tail-call.test.ts` (all 22 pure-Scheme/native-counter cases; JS-tap balance test skipped)
//! - `lambda-arity-door.test.ts` (all 7 cases)

use arrival_core::{
    AExact, ExtensionRegistry, ReadOptions, ValueArena, expand_program, read_program,
    read_program_with_options,
};
use arrival_eval::{
    CapabilityNode, EnvStore, Evaluator, NativeOutcome, RustCapability, StepOutcome, Vocabulary,
};
use arrival_stdlib::{
    assemble_base_vocabulary, base_macro_prelude, base_roster_nodes, seed_env_frames,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

mod helper {
    use super::*;

    pub fn eval_str(src: &str) -> Result<String, String> {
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
        let values = match eval.step_until_yield(None) {
            StepOutcome::Done(vs) => vs,
            StepOutcome::Err(err) => return Err(format!("eval [{}]: {}", err.code(), err.message())),
            other => return Err(format!("unexpected outcome: {other:?}")),
        };
        let last = *values.last().ok_or_else(|| "empty result".to_owned())?;
        let arena = eval.into_arena();
        Ok(arena.format_datum(last))
    }

    pub fn eval_deep_ok(src: &str) -> String {
        let mut arena = ValueArena::new();
        let mut envs = EnvStore::new();
        let exts = ExtensionRegistry::new();
        let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
            .expect("assemble error");
        let full = format!("{}\n{}", base_macro_prelude(), src);
        let opts = ReadOptions {
            max_nesting_depth: 20_000,
            ..ReadOptions::default()
        };
        let raw = read_program_with_options(&full, &mut arena, &opts).expect("read deep");
        let expanded = expand_program(&raw, &mut arena).expect("expand deep");
        let root = envs.alloc_frame(Some(arrival_eval::FrameId(0)));
        let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), false);
        eval.eval_forms_in_frame(&expanded.forms, root);
        let values = match eval.step_until_yield(None) {
            StepOutcome::Done(vs) => vs,
            StepOutcome::Err(err) => {
                panic!("deep eval failed [{}]: {}", err.code(), err.message())
            }
            other => panic!("unexpected outcome: {other:?}"),
        };
        let last = *values.last().expect("empty result");
        eval.into_arena().format_datum(last)
    }

    pub fn eval_ok(src: &str) -> String {
        eval_str(src).unwrap_or_else(|e| panic!("expected ok for `{src}`, got error: {e}"))
    }

    pub fn eval_err(src: &str) -> String {
        match eval_str(src) {
            Ok(v) => panic!("expected error for `{src}`, got ok: {v}"),
            Err(e) => e,
        }
    }

    /// Evaluate `src` with a zero-arg native counter procedure named `counter_name`.
    /// Each call increments the atomic counter and returns the new count as an exact integer.
    pub fn eval_with_counter(src: &str, counter_name: &'static str) -> (Result<String, String>, usize) {
        let count = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&count);
        let cap = RustCapability::define("test/eval-counter").native_pure(
            counter_name,
            0,
            Some(0),
            Arc::new(move |ctx, _args| {
                let next = c.fetch_add(1, Ordering::SeqCst) + 1;
                Ok(NativeOutcome::Value(arrival_eval::StampedValue::unstamped(
                    ctx.arena
                        .alloc_exact(AExact::from_int(next as i64).expect("exact int")),
                )))
            }),
        )
        .build();
        let mut roots = vec![CapabilityNode::rust(cap)];
        roots.extend(base_roster_nodes());

        let mut arena = ValueArena::new();
        let exts = Arc::new(ExtensionRegistry::new());
        let vocab = Vocabulary::assemble(&roots, &mut arena, Arc::clone(&exts))
            .expect("assemble with counter");
        let chain = vocab.chain().as_ref().clone();
        let mut envs = EnvStore::new();
        seed_env_frames(&mut envs, &chain, &arena);

        let full = format!("{}\n{}", base_macro_prelude(), src);
        let raw = match read_program(&full, &mut arena) {
            Ok(r) => r,
            Err(e) => return (Err(format!("read: {}", e.message())), count.load(Ordering::SeqCst)),
        };
        let expanded = match expand_program(&raw, &mut arena) {
            Ok(x) => x,
            Err(e) => {
                return (
                    Err(format!("expand [{}]: {}", e.code(), e.message())),
                    count.load(Ordering::SeqCst),
                );
            }
        };
        let root = envs.alloc_frame(Some(arrival_eval::FrameId(0)));
        let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), exts, false);
        eval.eval_forms_in_frame(&expanded.forms, root);
        let res = match eval.step_until_yield(None) {
            StepOutcome::Done(vs) => {
                let last = *vs.last().expect("at least one value");
                let arena = eval.into_arena();
                Ok(arena.format_datum(last))
            }
            StepOutcome::Err(err) => Err(format!("eval [{}]: {}", err.code(), err.message())),
            other => Err(format!("unexpected outcome: {other:?}")),
        };
        (res, count.load(Ordering::SeqCst))
    }
}

use helper::{eval_err, eval_ok, eval_with_counter};

// ============================================================================
// evaluator.spec.ts
// ============================================================================

#[test]
fn evaluator_atoms_self_evaluate() {
    assert_eq!(eval_ok("42"), "42");
    assert_eq!(eval_ok("\"hello\""), "\"hello\"");
    assert_eq!(eval_ok("'()"), "()");
}

#[test]
fn evaluator_symbol_lookup() {
    assert_eq!(eval_ok("(define x 10) (define y 20) x"), "10");
    assert_eq!(eval_ok("(define x 10) (define y 20) y"), "20");
}

#[test]
fn evaluator_simple_and_nested_calls() {
    assert_eq!(eval_ok("(+ 1 2 3)"), "6");
    assert_eq!(eval_ok("(+ (* 2 3) (* 4 5))"), "26");
}

#[test]
fn evaluator_quote() {
    assert_eq!(eval_ok("(quote (1 2 3))"), "(1 2 3)");
    assert_eq!(eval_ok("(quote x)"), "x");
}

#[test]
fn evaluator_quasiquote() {
    assert_eq!(eval_ok("`(1 2 3)"), "(1 2 3)");
    assert_eq!(eval_ok("(define x 10) `(1 ,x 3)"), "(1 10 3)");
    assert_eq!(eval_ok("`(1 ,@(list 2 3) 4)"), "(1 2 3 4)");
}

#[test]
fn evaluator_if() {
    // Only #f is false in Scheme; '() is truthy.
    assert_eq!(eval_ok("(if '() 1 2)"), "1");
    assert_eq!(eval_ok("(if #f 1)"), "#<void>");
    assert_eq!(eval_ok("(if (< 1 2) (if (> 3 2) 100 200) 300)"), "100");
}

#[test]
fn evaluator_begin() {
    assert_eq!(eval_ok("(begin)"), "#<void>");
    let (res, count) = eval_with_counter("(begin (inc!) (inc!) (inc!))", "inc!");
    assert_eq!(res.expect("begin inc!"), "3");
    assert_eq!(count, 3);
}

#[test]
fn evaluator_define() {
    assert_eq!(eval_ok("(define x 42) x"), "42");
    assert_eq!(eval_ok("(define x (+ 1 2)) x"), "3");
    assert_eq!(eval_ok("(define (add a b) (+ a b)) (add 3 4)"), "7");
}

#[test]
fn evaluator_lambda_closure_and_rest() {
    assert_eq!(eval_ok("(define a 10) ((lambda (x) (+ a x)) 5)"), "15");
    assert_eq!(eval_ok("((lambda args args) 1 2 3)"), "(1 2 3)");
}

#[test]
fn evaluator_let_parallel_binding() {
    assert_eq!(eval_ok("(define x 100) (let ((x 1) (y x)) y)"), "100");
}

#[test]
fn evaluator_and() {
    assert_eq!(eval_ok("(and)"), "#t");
    let (res, count) = eval_with_counter("(and #f (side-effect))", "side-effect");
    assert_eq!(res.expect("and short-circuit"), "#f");
    assert_eq!(count, 0);
    assert_eq!(eval_ok("(and 1 2 3)"), "3");
}

#[test]
fn evaluator_or() {
    assert_eq!(eval_ok("(or)"), "#f");
    let (res, count) = eval_with_counter("(or 1 (side-effect))", "side-effect");
    assert_eq!(res.expect("or short-circuit"), "1");
    assert_eq!(count, 0);
    assert_eq!(eval_ok("(or #f #f 0)"), "0");
}

#[test]
fn evaluator_cond() {
    assert_eq!(eval_ok("(cond ((> 1 2) 'no) (else 'yes))"), "yes");
    assert_eq!(eval_ok("(cond (5))"), "5");
    assert_eq!(eval_ok("(define (double x) (* x 2)) (cond ((+ 1 2) => double))"), "6");
}

#[test]
fn evaluator_case_when_unless() {
    assert_eq!(eval_ok("(case 5 ((1) 'one) ((2) 'two) (else 'other))"), "other");
    assert_eq!(eval_ok("(when #t 1 2 3)"), "3");
    assert_eq!(eval_ok("(when #f 1 2 3)"), "#<void>");
    assert_eq!(eval_ok("(unless #f 1 2 3)"), "3");
    assert_eq!(eval_ok("(unless #t 1 2 3)"), "#<void>");
}

#[test]
fn evaluator_do() {
    assert_eq!(eval_ok("(do ((i 0 (+ i 1))) ((>= i 5) i))"), "5");
    let (res, count) = eval_with_counter("(do ((i 0 (+ i 1))) ((>= i 3)) (inc!))", "inc!");
    assert!(res.is_ok(), "do body failed: {res:?}");
    assert_eq!(count, 3);
}

#[test]
fn evaluator_define_macro_rejected() {
    let _ = eval_err("(define-macro (m x) x)");
}

#[test]
fn evaluator_delay_omitted() {
    let _ = eval_err("(delay (+ 1 2))");
}

#[test]
fn evaluator_deep_nested_plus_10k() {
    let mut expr = String::from("(+ 1 0)");
    for _ in 0..10_000 {
        expr = format!("(+ 1 {expr})");
    }
    assert_eq!(helper::eval_deep_ok(&expr), "10001");
}

#[test]
fn evaluator_deep_nested_if_10k() {
    let mut expr = String::from("42");
    for _ in 0..10_000 {
        expr = format!("(if #t {expr} 0)");
    }
    assert_eq!(helper::eval_deep_ok(&expr), "42");
}

#[test]
fn evaluator_tail_recursion_10k() {
    assert_eq!(
        eval_ok("(define (loop n) (if (= n 0) 'done (loop (- n 1)))) (loop 10000)"),
        "done"
    );
}

// ============================================================================
// tail-call.test.ts (R7RS §3.5)
// ============================================================================

const TCO_DEPTH: usize = 50_000;

#[test]
fn tco_self_recursion_if_else_arm() {
    let src = format!("(define (loop n) (if (= n 0) 'done (loop (- n 1)))) (loop {TCO_DEPTH})");
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_named_let() {
    let src = format!("(let loop ((i 0)) (if (= i {TCO_DEPTH}) 'done (loop (+ i 1))))");
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_mutual_tail_recursion() {
    let src = format!(
        "(define (even? n) (if (= n 0) #t (odd? (- n 1))))
         (define (odd? n) (if (= n 0) #f (even? (- n 1))))
         (even? {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "#t");
}

#[test]
fn tco_cond_else_arm() {
    let src = format!(
        "(define (loop n) (cond ((= n 0) 'done) (else (loop (- n 1))))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_cond_non_else_arm() {
    let src = format!(
        "(define (loop n) (cond ((> n 0) (loop (- n 1))) (else 'done))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_case_arm() {
    let src = format!(
        "(define (loop n) (case n ((0) 'done) (else (loop (- n 1))))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_cond_arrow_arm() {
    let src = format!(
        "(define (loop n) (cond ((> n 0) => (lambda (_) (loop (- n 1)))) (else 'done))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_case_arrow_arm() {
    let src = format!(
        "(define (loop n) (case (> n 0) ((#t) => (lambda (_) (loop (- n 1)))) (else 'done))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_when_body() {
    let src = format!(
        "(define (loop n) (if (= n 0) 'done (when #t (loop (- n 1))))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_unless_body() {
    let src = format!(
        "(define (loop n) (if (= n 0) 'done (unless #f (loop (- n 1))))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_and_last_expr() {
    let src = format!(
        "(define (loop n) (if (= n 0) 'done (and #t (loop (- n 1))))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_or_last_expr() {
    let src = format!(
        "(define (loop n) (if (= n 0) 'done (or #f (loop (- n 1))))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_begin_last_expr() {
    let src = format!(
        "(define (loop n) (if (= n 0) 'done (begin 1 (loop (- n 1))))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_let_body() {
    let src = format!(
        "(define (loop n) (if (= n 0) 'done (let ((m (- n 1))) (loop m)))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_let_star_body() {
    let src = format!(
        "(define (loop n) (if (= n 0) 'done (let* ((m (- n 1))) (loop m)))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_letrec_body() {
    let src = format!(
        "(define (loop n) (if (= n 0) 'done (letrec ((m (- n 1))) (loop m)))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_immediately_applied_lambda() {
    let src = format!(
        "(define (loop n) (if (= n 0) 'done ((lambda (m) (loop m)) (- n 1)))) (loop {TCO_DEPTH})"
    );
    assert_eq!(eval_ok(&src), "done");
}

#[test]
fn tco_negative_non_tail_argument_position() {
    assert_eq!(
        eval_ok("(define (sum n) (if (= n 0) 0 (+ (sum (- n 1)) 1))) (sum 5000)"),
        "5000"
    );
}

#[test]
fn tco_negative_non_last_begin_runs_all_ticks() {
    let (res, ticks) = eval_with_counter(
        "(define (f n) (if (= n 0) 0 (begin (f (- n 1)) (tick)))) (f 5000)",
        "tick",
    );
    assert!(res.is_ok(), "non-last begin failed: {res:?}");
    assert_eq!(ticks, 5000);
}

#[test]
fn tco_negative_non_last_begin_returns_trailing_expr() {
    assert_eq!(
        eval_ok("(define (side) 'ignored) (define (go) (begin (side) 'after)) (go)"),
        "after"
    );
}

#[test]
fn tco_return_value_countdown_1000() {
    assert_eq!(
        eval_ok("(define (cd n) (if (= n 0) 'liftoff (cd (- n 1)))) (cd 1000)"),
        "liftoff"
    );
}

#[test]
fn tco_return_value_named_let_factorial() {
    assert_eq!(
        eval_ok("(let loop ((n 5) (acc 1)) (if (= n 0) acc (loop (- n 1) (* acc n))))"),
        "120"
    );
}

// ============================================================================
// lambda-arity-door.test.ts
// ============================================================================

#[test]
fn lambda_arity_too_few_names_missing_param_and_rest_spelling() {
    let err = eval_err("((lambda (a b) a) 1)");
    assert!(
        err.contains("takes exactly 2 arguments (a b), got 1"),
        "unexpected error: {err}"
    );
    assert!(
        err.contains("supply `b`") && err.contains("(a . rest)"),
        "unexpected hint in error: {err}"
    );
}

#[test]
fn lambda_arity_too_many_explains_drop_or_rest() {
    let err = eval_err("((lambda (a) a) 1 2)");
    assert!(
        err.contains("takes exactly 1 argument (a), got 2"),
        "unexpected error: {err}"
    );
    assert!(
        err.contains("drop the extras") && err.contains("(a . rest)"),
        "unexpected hint in error: {err}"
    );
}

#[test]
fn lambda_arity_defined_function_is_named() {
    let err = eval_err("(define (f a b) a) (f 1 2 3)");
    assert!(
        err.contains("`f` takes exactly 2 arguments (a b), got 3"),
        "unexpected error: {err}"
    );
}

#[test]
fn lambda_arity_rest_parameters() {
    assert_eq!(eval_ok("((lambda (a . rest) rest) 1 2 3)"), "(2 3)");
    assert_eq!(eval_ok("((lambda args args))"), "()");
    let err = eval_err("((lambda (a b . rest) a))");
    assert!(
        err.contains("takes at least 2 arguments (a b . rest), got 0"),
        "unexpected error: {err}"
    );
}

#[test]
fn lambda_arity_exact_calls() {
    assert_eq!(eval_ok("((lambda (a b) (+ a b)) 1 2)"), "3");
    assert_eq!(eval_ok("((lambda () 7))"), "7");
}

#[test]
fn lambda_arity_named_let_enforces_binding_count() {
    assert_eq!(eval_ok("(let loop ((i 0)) (if (< i 3) (loop (+ i 1)) i))"), "3");
    let err = eval_err("(let loop ((i 0)) (if (< i 3) (loop (+ i 1) 9) i))");
    assert!(
        err.contains("`loop` takes exactly 1 argument (i), got 2"),
        "unexpected error: {err}"
    );
}

#[test]
fn lambda_arity_higher_order_callback_wrong_arity() {
    let _ = eval_err("(map (lambda (x y) x) '(1 2))");
    assert_eq!(eval_ok("(map (lambda (x) (* x x)) '(1 2 3))"), "(1 4 9)");
}
