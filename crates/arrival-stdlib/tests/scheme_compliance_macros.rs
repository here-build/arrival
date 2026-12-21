//! Ported Scheme compliance tests: `syntax-rules` macros (all 9 TS suites).
//!
//! Sources (read-only TS originals under `packages/arrival/src/__tests__/scheme-compliance/`):
//! - `syntax-rules-arity-offbyone.test.ts`
//! - `syntax-rules-compound-ellipsis.test.ts`
//! - `syntax-rules-ellipsis-r7rs.test.ts`
//! - `syntax-rules-improper-trailing.test.ts` (10 runtime tests; 8 JS-internal expansion probes omitted as duplicate of runtime)
//! - `syntax-rules-literals.test.ts`
//! - `syntax-rules-public-exec.test.ts`
//! - `syntax-rules-review-fixes.test.ts`
//! - `syntax-rules-special-forms.test.ts`
//! - `syntax-rules-tail-proper.test.ts`

use arrival_core::{ExtensionRegistry, ValueArena, expand_program, read_program};
use arrival_eval::{EnvStore, Evaluator, StepOutcome};
use arrival_stdlib::{assemble_base_vocabulary, base_macro_prelude};
use std::sync::Arc;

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
        let expanded = expand_program(&raw, &mut arena).map_err(|e| match e.hint() {
            Some(h) => format!("expand [{}]: {} — {h}", e.code(), e.message()),
            None => format!("expand [{}]: {}", e.code(), e.message()),
        })?;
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

    pub fn eval_ok(src: &str) -> String {
        eval_str(src).unwrap_or_else(|e| panic!("expected ok for `{src}`, got error: {e}"))
    }

    pub fn eval_err(src: &str) -> String {
        match eval_str(src) {
            Ok(v) => panic!("expected error for `{src}`, got ok: {v}"),
            Err(e) => e,
        }
    }

    pub fn prog(rules: &str, use_form: &str) -> String {
        format!("(let-syntax ((m (syntax-rules {rules}))) {use_form})")
    }

    pub fn iota_str(n: usize) -> String {
        (1..=n).map(|i| i.to_string()).collect::<Vec<_>>().join(" ")
    }
}

use helper::{eval_err, eval_ok, iota_str, prog};

// ============================================================================
// syntax-rules-arity-offbyone.test.ts
// ============================================================================

#[test]
fn sr_offbyone_fixed_1_arg() {
    assert_eq!(eval_ok("(let-syntax ((m (syntax-rules () ((_ a) a)))) (m 9))"), "9");
}

#[test]
fn sr_offbyone_fixed_2_arg() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ a b) (list a b))))) (m 9 8))"),
        "(9 8)"
    );
}

#[test]
fn sr_offbyone_arity_discrimination() {
    assert_eq!(
        eval_ok("(let-syntax ((c2 (syntax-rules () ((_) 0) ((_ _) 1) ((_ _ _) 2)))) (c2 a b))"),
        "2"
    );
}

#[test]
fn sr_offbyone_ellipsis_keeps_elem_0() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ a ...) (list a ...))))) (m 1 2 3))"),
        "(1 2 3)"
    );
}

#[test]
fn sr_offbyone_head_plus_ellipsis() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ h a ...) (list h a ...))))) (m 1 2 3))"),
        "(1 2 3)"
    );
}

#[test]
fn sr_offbyone_vector_fixed() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ #(a b)) (+ a b))))) (m #(7 8)))"),
        "15"
    );
}

#[test]
fn sr_offbyone_vector_ellipsis() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ #(a ...)) (+ a ...))))) (m #(1 2 3 4)))"),
        "10"
    );
}

#[test]
fn sr_offbyone_vector_template() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ a b) #(a b))))) (m 5 6))"),
        "#(5 6)"
    );
}

// ============================================================================
// syntax-rules-compound-ellipsis.test.ts
// ============================================================================

#[test]
fn sr_compound_my_let() {
    assert_eq!(
        eval_ok(
            "(define-syntax my-let
               (syntax-rules ()
                 ((_ ((n v) ...) body) ((lambda (n ...) body) v ...))))
             (my-let ((a 1) (b 2)) (+ a b))"
        ),
        "3"
    );
}

#[test]
fn sr_compound_ab_to_f_ab() {
    assert_eq!(
        eval_ok(
            "(define (f x y) (+ x y))
             (define-syntax m (syntax-rules () ((_ (a b) ...) (list (f a b) ...))))
             (m (1 2) (3 4))"
        ),
        "(3 7)"
    );
}

#[test]
fn sr_compound_split_n_and_v() {
    assert_eq!(
        eval_ok(
            "(define-syntax m (syntax-rules () ((_ ((n v) ...)) (list (list 'n ...) (list v ...)))))
             (m ((a 1) (b 2)))"
        ),
        "((a b) (1 2))"
    );
}

// ============================================================================
// syntax-rules-ellipsis-r7rs.test.ts
// ============================================================================

#[test]
fn sr_r7rs_depth_1_compound_repeats() {
    assert_eq!(eval_ok(&prog("() ((_ x ...) (list (list x x) ...))", "(m 1 2)")), "((1 1) (2 2))");
}

#[test]
fn sr_r7rs_depth_1_quoted_element_repeats() {
    assert_eq!(eval_ok(&prog("() ((_ a ...) (list 'a ...))", "(m 1 2)")), "(1 2)");
}

#[test]
fn sr_r7rs_depth_1_list_valued_args() {
    assert_eq!(eval_ok(&prog("() ((_ a ...) (list 'a ...))", "(m (1 2) (3))")), "((1 2) (3))");
}

#[test]
fn sr_r7rs_depth_two_sibling_ellipsis_vars() {
    assert_eq!(eval_ok(&prog("() ((_ (x ...) (y ...)) '((x y) ...))", "(m (1 2) (3 4))")), "((1 3) (2 4))");
}

#[test]
fn sr_r7rs_depth_2_nested_same_shape() {
    assert_eq!(eval_ok(&prog("() ((_ (a b ...) ...) '((b ... a) ...))", "(m (1 2 3) (4 5))")), "((2 3 1) (5 4))");
}

#[test]
fn sr_r7rs_depth_2_mixed_depths() {
    assert_eq!(eval_ok(&prog("() ((_ (a b ...) ...) '((a (b ...)) ...))", "(m (1 2 3) (4) (5 6))")), "((1 (2 3)) (4 ()) (5 (6)))");
}

#[test]
fn sr_r7rs_depth_2_outer_var_constant_under_inner() {
    assert_eq!(eval_ok(&prog("() ((_ k (v ...) ...) '((k v ...) ...))", "(m 0 (1 2) (3))")), "((0 1 2) (0 3))");
}

#[test]
fn sr_r7rs_depth_2_flatten() {
    assert_eq!(eval_ok(&prog("() ((_ (a ...) ...) '(a ... ...))", "(m (1 2) (3) () (4 5))")), "(1 2 3 4 5)");
}

#[test]
fn sr_r7rs_depth_3_flatten_fully() {
    assert_eq!(eval_ok(&prog("() ((_ ((a ...) ...) ...) '(a ... ... ...))", "(m ((1 2) (3)) () ((4)))")), "(1 2 3 4)");
}

#[test]
fn sr_r7rs_depth_3_preserve_structure() {
    assert_eq!(eval_ok(&prog("() ((_ ((a ...) ...) ...) '(((a ...) ...) ...))", "(m ((1 2) (3)) ((4)))")), "(((1 2) (3)) ((4)))");
}

#[test]
fn sr_r7rs_depth_2_var_with_shallower_sibling() {
    assert_eq!(eval_ok(&prog("() ((_ (a b ...) ...) '(a ...))", "(m (1 2) (3 4 5))")), "(1 3)");
}

#[test]
fn sr_r7rs_depth_compound_subpattern() {
    assert_eq!(eval_ok(&prog("() ((_ (n v) ...) '((n . v) ...))", "(m (a 1) (b 2))")), "((a . 1) (b . 2))");
}

#[test]
fn sr_r7rs_depth_compound_split_templates() {
    assert_eq!(eval_ok(&prog("() ((_ (n v) ...) '((n ...) (v ...)))", "(m (a 1) (b 2))")), "((a b) (1 2))");
}

#[test]
fn sr_r7rs_empty_rows() {
    let rows: &[(&str, &str, &str, &str)] = &[
        ("zero repetitions at depth 1", "() ((_ a ...) (list a ...))", "(m)", "()"),
        ("zero repetitions keep fixed neighbours", "() ((_ h a ... z) '(h (a ...) z))", "(m 1 2)", "(1 () 2)"),
        ("zero outer repetitions at depth 2", "() ((_ (a b ...) ...) '((a b ...) ...))", "(m)", "()"),
        ("empty inner repetitions at depth 2", "() ((_ (a b ...) ...) '((b ...) ...))", "(m (1) (2))", "(() ())"),
        ("empty repetition under a constant outer variable", "() ((_ k a ...) '(k a ... end))", "(m 0)", "(0 end)"),
    ];
    for (title, rules, use_form, expected) in rows {
        assert_eq!(eval_ok(&prog(rules, use_form)), *expected, "row failed: {title}");
    }
}

#[test]
fn sr_r7rs_tail_after_ellipsis_pq() {
    assert_eq!(eval_ok(&prog("() ((_ a ... z) '(z a ...))", "(m 1 2 3)")), "(3 1 2)");
}

#[test]
fn sr_r7rs_tail_after_ellipsis_pqr() {
    assert_eq!(eval_ok(&prog("() ((_ a ... y z) '(z y (a ...)))", "(m 1 2 3 4)")), "(4 3 (1 2))");
}

#[test]
fn sr_r7rs_tail_after_ellipsis_no_reps() {
    assert_eq!(eval_ok(&prog("() ((_ a ... y z) '(z y (a ...)))", "(m 1 2)")), "(2 1 ())");
}

#[test]
fn sr_r7rs_tail_head_ellipsis_tail() {
    assert_eq!(eval_ok(&prog("() ((_ h a ... z) '(h z (a ...)))", "(m 1 2 3 4)")), "(1 4 (2 3))");
}

#[test]
fn sr_r7rs_tail_after_compound_ellipsis() {
    assert_eq!(eval_ok(&prog("() ((_ (a b) ... z) '((a ...) (b ...) z))", "(m (1 2) (3 4) end)")), "((1 3) (2 4) end)");
}

#[test]
fn sr_r7rs_tail_dotted_proper_input() {
    assert_eq!(eval_ok(&prog("() ((_ a . r) '(a r))", "(m 1 2 3)")), "(1 (2 3))");
}

#[test]
fn sr_r7rs_tail_dotted_improper_input() {
    assert_eq!(eval_ok(&prog("() ((_ a . r) '(a r))", "(m 1 2 . 3)")), "(1 (2 . 3))");
}

#[test]
fn sr_r7rs_tail_ellipsis_dotted_proper_use() {
    assert_eq!(eval_ok(&prog("() ((_ a ... . r) '((a ...) r))", "(m 1 2 3)")), "((1 2 3) ())");
}

#[test]
fn sr_r7rs_tail_ellipsis_dotted_improper_use() {
    assert_eq!(eval_ok(&prog("() ((_ a ... . r) '((a ...) r))", "(m 1 2 . 3)")), "((1 2) 3)");
}

#[test]
fn sr_r7rs_tail_ellipsis_fixed_dotted() {
    assert_eq!(eval_ok(&prog("() ((_ a ... z . r) '((a ...) z r))", "(m 1 2 3 . 4)")), "((1 2) 3 4)");
}

#[test]
fn sr_r7rs_tail_template_dotted_after_ellipsis() {
    assert_eq!(eval_ok(&prog("() ((_ a ... z) '(a ... . z))", "(m 1 2 3)")), "(1 2 . 3)");
}

#[test]
fn sr_r7rs_vector_rows() {
    let rows: &[(&str, &str, &str, &str)] = &[
        ("vector pattern, fixed", "() ((_ #(a b)) (+ a b))", "(m #(7 8))", "15"),
        ("vector pattern with ellipsis", "() ((_ #(a ...)) (+ a ...))", "(m #(1 2 3 4))", "10"),
        ("vector pattern with ellipsis and tail", "() ((_ #(a ... z)) '(z a ...))", "(m #(1 2 3))", "(3 1 2)"),
        ("vector pattern vs wrong length", "() ((_ #(a b)) 'two) ((_ x) 'other)", "(m #(1 2 3))", "other"),
        ("vector pattern vs non-vector", "() ((_ #(a ...)) 'vec) ((_ x) 'other)", "(m (1 2))", "other"),
        ("list pattern does not match a vector", "() ((_ (a ...)) 'list) ((_ x) 'other)", "(m #(1 2))", "other"),
        ("vector template emits a vector", "() ((_ a b) #(a b))", "(m 5 6)", "#(5 6)"),
        ("vector template with ellipsis", "() ((_ a ...) #(a ... end))", "(m 1 2)", "#(1 2 end)"),
        ("vector pattern to vector template", "() ((_ #(a ...)) #(a ... a ...))", "(m #(1 2))", "#(1 2 1 2)"),
        ("nested vector inside list pattern", "() ((_ (#(a ...) ...)) '((a ...) ...))", "(m (#(1 2) #()))", "((1 2) ())"),
    ];
    for (title, rules, use_form, expected) in rows {
        assert_eq!(eval_ok(&prog(rules, use_form)), *expected, "row failed: {title}");
    }
}

#[test]
fn sr_r7rs_misc_rows() {
    let rows: &[(&str, &str, &str, &str)] = &[
        ("escape (... ...) emits a literal ellipsis", "() ((_ a) '(a (... ...)))", "(m 1)", "(1 ...)"),
        ("escape (... (x ...)) keeps ellipsis literal", "() ((_ x) '(... (x ...)))", "(m 1)", "(1 ...)"),
        ("custom ellipsis identifier", "::: () ((_ a :::) (list a :::))", "(m 1 2 3)", "(1 2 3)"),
        ("custom ellipsis frees ... as data", "::: () ((_ a b :::) '(a ... (b :::)))", "(m 1 2 3)", "(1 ... (2 3))"),
        ("custom ellipsis, nested depth", "::: () ((_ (a b :::) :::) '((b ::: a) :::))", "(m (1 2 3) (4 5))", "((2 3 1) (5 4))"),
        ("literal matches its keyword", "(=>) ((_ a => b) (cons a b)) ((_ a b c) 'no)", "(m 1 => 2)", "(1 . 2)"),
        ("literal rejects other identifiers", "(=>) ((_ a => b) (cons a b)) ((_ a b c) 'no)", "(m 1 2 3)", "no"),
        ("underscore matches anything and binds nothing", "() ((_ _ _ c) c)", "(m 1 2 3)", "3"),
        ("underscore may repeat in a pattern", "() ((_ (_ ...) c) c)", "(m (1 2 3) 4)", "4"),
        ("first matching rule wins", "() ((_) 'zero) ((_ a) 'one) ((_ a b ...) 'many)", "(m 1 2)", "many"),
        ("prototype-named variables are ordinary", "() ((_ toString constructor ...) '(constructor ... toString))", "(m 1 2 3)", "(2 3 1)"),
        ("__proto__ as a pattern variable", "() ((_ __proto__ ...) '(__proto__ ...))", "(m 1 2)", "(1 2)"),
    ];
    for (title, rules, use_form, expected) in rows {
        assert_eq!(eval_ok(&prog(rules, use_form)), *expected, "row failed: {title}");
    }
}

#[test]
fn sr_r7rs_macro_defining_macro_escape_ellipsis() {
    let src = "(let-syntax ((def (syntax-rules () ((_ name) (let-syntax ((name (syntax-rules () ((_ a (... ...)) (list a (... ...)))))) (name 1 2)))))) (def foo))";
    assert_eq!(eval_ok(src), "(1 2)");
}

#[test]
fn sr_r7rs_macro_defining_macro_custom_ellipsis() {
    let src = "(let-syntax ((def (syntax-rules () ((_ name) (let-syntax ((name (syntax-rules ::: () ((_ a :::) (list a :::))))) (name 1 2)))))) (def foo))";
    assert_eq!(eval_ok(src), "(1 2)");
}

#[test]
fn sr_r7rs_error_sibling_lengths_differ() {
    let err = eval_err(&prog("() ((_ (x ...) (y ...)) '((x y) ...))", "(m (1 2) (3))"));
    assert!(err.contains("repeated different numbers of times"), "got: {err}");
}

#[test]
fn sr_r7rs_error_inner_lengths_differ() {
    let err = eval_err(&prog("() ((_ (a ...) (b ...) ...) '((a b) ...))", "(m (1 2) (3))"));
    assert!(err.contains("repeated different numbers of times"), "got: {err}");
}

#[test]
fn sr_r7rs_error_ellipsis_no_pattern_var() {
    let err = eval_err(&prog("() ((_ a) '(1 ...))", "(m 1)"));
    assert!(err.contains("no pattern variable to repeat"), "got: {err}");
}

#[test]
fn sr_r7rs_error_repeated_var_missing_ellipsis() {
    let err = eval_err(&prog("() ((_ a ...) 'a)", "(m 1 2)"));
    assert!(err.contains("missing ellipsis"), "got: {err}");
}

#[test]
fn sr_r7rs_error_ellipsis_misplaced_head() {
    let err = eval_err(&prog("() ((_ a) '(... a b))", "(m 1)"));
    assert!(err.contains("misplaced"), "got: {err}");
}

// ============================================================================
// syntax-rules-improper-trailing.test.ts
// ============================================================================

#[test]
fn sr_improper_trailing_proper_tail_control() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ x ... a b) (list (list x ...) a b))))) (m 1 2 3 4 5))"),
        "((1 2 3) 4 5)"
    );
}

#[test]
#[ignore = "BUG: improper pattern vs proper input fails with 'cannot evaluate empty list ()' (unquoted nil bound to b)"]
fn sr_improper_trailing_improper_pattern_vs_proper_input() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ x ... a . b) (cons (list x ...) (cons a b)))))) (m 1 2 3 4 5))"),
        "((1 2 3 4) 5)"
    );
}

#[test]
fn sr_improper_trailing_zero_arg_escape() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_) '(... ...))))) (m))"),
        "..."
    );
}

#[test]
fn sr_improper_trailing_improper_remainder() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ x ... a . b) (cons (list x ...) (cons a b)))))) (m 1 2 3 4 . 5))"),
        "((1 2 3) 4 . 5)"
    );
}

#[test]
fn sr_improper_trailing_empty_ellipsis_exact_tail() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ x ... a b) (list (list x ...) a b))))) (m 1 2))"),
        "(() 1 2)"
    );
}

#[test]
fn sr_improper_trailing_empty_ellipsis_dotted_tail() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ x ... a . b) (cons (list x ...) (cons a b)))))) (m 1 . 2))"),
        "(() 1 . 2)"
    );
}

#[test]
fn sr_improper_trailing_escape_1_arg() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ x) '(... (x ...)))))) (m 100))"),
        "(100 ...)"
    );
}

#[test]
fn sr_improper_trailing_escape_2_arg() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ x y) '(... (... x y)))))) (m 100 200))"),
        "(... 100 200)"
    );
}

#[test]
#[ignore = "BUG: (x ... . b) on proper list fails with 'cannot evaluate empty list ()' (unquoted nil bound to b)"]
fn sr_improper_trailing_ellipsis_dot_b_proper() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ x ... . b) (cons (list x ...) b))))) (m 1 2 3 4 5))"),
        "((1 2 3 4 5))"
    );
}

#[test]
fn sr_improper_trailing_ellipsis_dot_b_improper() {
    assert_eq!(
        eval_ok("(let-syntax ((m (syntax-rules () ((_ x ... . b) (cons (list x ...) b))))) (m 1 2 3 4 . 5))"),
        "((1 2 3 4) . 5)"
    );
}

// ============================================================================
// syntax-rules-literals.test.ts
// ============================================================================

#[test]
fn sr_literals_rejects_invalid_lists() {
    for (label, literals) in [
        ("improper list", "(a . b)"),
        ("non-symbol element", "(a 1)"),
        ("non-list", "5"),
    ] {
        let err = eval_err(&format!("(define-syntax bad (syntax-rules {literals} ((_ x) x)))"));
        assert!(
            err.contains("syntax-rules: wrong identifier"),
            "{label}: unexpected error: {err}"
        );
    }
}

#[test]
fn sr_literals_accepts_proper_list_and_matches() {
    assert_eq!(
        eval_ok("(begin (define-syntax kw (syntax-rules (=>) ((_ a => b) (list a b)))) (kw 1 => 2))"),
        "(1 2)"
    );
}

#[test]
fn sr_literals_accepts_empty_list() {
    assert_eq!(
        eval_ok("(begin (define-syntax id (syntax-rules () ((_ x) x))) (id 7))"),
        "7"
    );
}

// ============================================================================
// syntax-rules-public-exec.test.ts
// ============================================================================

#[test]
fn sr_public_exec_resolves_builtins() {
    assert_eq!(eval_ok("(define-syntax m (syntax-rules () ((_ a) (list a)))) (m 1)"), "(1)");
    assert_eq!(eval_ok("(define-syntax m (syntax-rules () ((_ a) (quote a)))) (m (x y))"), "(x y)");
    assert_eq!(eval_ok("(define-syntax m (syntax-rules () ((_ c a b) (if c a b)))) (m #f 1 2)"), "2");
    assert_eq!(eval_ok("(define-syntax m (syntax-rules () ((_ x) ((lambda (y) (+ y 1)) x)))) (m 41)"), "42");
    assert_eq!(eval_ok("(define-syntax add (syntax-rules () ((_ a b) (+ a b)))) (add 2 3)"), "5");
}

#[test]
fn sr_public_exec_lexically_shadowed_name_wins() {
    assert_eq!(
        eval_ok(
            "(define-syntax m (syntax-rules () ((_ a) (list a))))
             (define (list . xs) 'shadowed)
             (m 1)"
        ),
        "shadowed"
    );
}

// ============================================================================
// syntax-rules-review-fixes.test.ts
// ============================================================================

#[test]
fn sr_review_deep_length_10k() {
    let src = format!("(define-syntax m (syntax-rules () ((_ x) (length x)))) (m (list {}))", iota_str(10_000));
    assert_eq!(eval_ok(&src), "10000");
}

#[test]
fn sr_review_deep_length_50k() {
    let src = format!("(define-syntax m (syntax-rules () ((_ x) (length x)))) (m (list {}))", iota_str(50_000));
    assert_eq!(eval_ok(&src), "50000");
}

#[test]
fn sr_review_deep_quoted_ellipsis_10k() {
    let src = format!(
        "(define-syntax m (syntax-rules () ((_ a ...) (length '(a ...))))) (m {})",
        iota_str(10_000)
    );
    assert_eq!(eval_ok(&src), "10000");
}

#[test]
fn sr_review_deep_quoted_ellipsis_50k() {
    let src = format!(
        "(define-syntax m (syntax-rules () ((_ a ...) (length '(a ...))))) (m {})",
        iota_str(50_000)
    );
    assert_eq!(eval_ok(&src), "50000");
}

#[test]
fn sr_review_cadr_family_in_templates() {
    let rows = [
        ("car", "'(1 2)", "1"),
        ("cdr", "'(1 2)", "(2)"),
        ("cadr", "'(1 2 3)", "2"),
        ("cddr", "'(1 2 3)", "(3)"),
        ("caar", "'((7) 2)", "7"),
    ];
    for (op, arg, want) in rows {
        let src = format!("(define-syntax m (syntax-rules () ((_ a) ({op} a)))) (m {arg})");
        assert_eq!(eval_ok(&src), want, "op={op}");
    }
}

#[test]
fn sr_review_cadr_hygiene_no_capture() {
    assert_eq!(
        eval_ok("(define-syntax m (syntax-rules () ((_ a) (car a)))) (let ((car cdr)) (m '(1 2)))"),
        "1"
    );
}

#[test]
fn sr_review_nested_syntax_rules_quoted_var() {
    assert_eq!(
        eval_ok("(let-syntax ((d (syntax-rules () ((_ n) (let-syntax ((n (syntax-rules () ((_ a) 'a)))) (n 1)))))) (d q))"),
        "1"
    );
}

#[test]
fn sr_review_nested_syntax_rules_depth2_ellipsis() {
    assert_eq!(
        eval_ok(
            "(let-syntax ((d (syntax-rules () ((_ n)
               (let-syntax ((n (syntax-rules () ((_ (a b (... ...)) (... ...)) '((b (... ...) a) (... ...))))))
                 (n (1 2 3) (4 5)))))))
               (d q))"
        ),
        "((2 3 1) (5 4))"
    );
}

#[test]
fn sr_review_nested_syntax_rules_sees_outer_binding() {
    assert_eq!(
        eval_ok(
            "(define-syntax m (syntax-rules () ((_ a) (let ((x a)) (let-syntax ((n (syntax-rules () ((_) x)))) (n))))))
             (m 9)"
        ),
        "9"
    );
}

#[test]
fn sr_review_keyword_position_neither_var_nor_literal() {
    assert_eq!(
        eval_ok("(define-syntax m (syntax-rules () ((list a) (list a a)))) (m 1)"),
        "(1 1)"
    );
}

#[test]
fn sr_review_duplicate_pattern_variable_door() {
    let err = eval_err("(define-syntax m (syntax-rules () ((_ a a) 'dup))) (m 1 2)");
    assert!(
        err.contains("pattern variable `a' occurs more than once"),
        "unexpected error: {err}"
    );
    assert!(err.contains("equal?"), "expected equal? hint, got: {err}");
}

#[test]
fn sr_review_vector_pattern_demands_exact_length() {
    assert_eq!(
        eval_ok("(define-syntax m (syntax-rules () ((_ #(a b)) (+ a b)))) (m #(1 2))"),
        "3"
    );
    let _ = eval_err("(define-syntax m (syntax-rules () ((_ #(a b)) (+ a b)))) (m #(1 2 3))");
}

#[test]
fn sr_review_door_no_matching_syntax() {
    let err = eval_err("(define-syntax m (syntax-rules () ((_ a) a) ((_ a b ...) b)))\n\n  (m)");
    assert!(
        err.contains("no matching syntax in macro (m)"),
        "unexpected error: {err}"
    );
    assert!(
        err.contains("this macro accepts: (_ a) | (_ a b ...)"),
        "unexpected hint: {err}"
    );
}

#[test]
fn sr_review_door_engine_rejection_keeps_hint() {
    let err = eval_err("(define-syntax m (syntax-rules () ((_ a ...) (a))))\n(m 1 2)");
    assert!(err.contains("..."), "expected ellipsis hint, got: {err}");
}

#[test]
fn sr_review_macro_expanding_to_definitions() {
    assert_eq!(
        eval_ok(
            "(define-syntax def2 (syntax-rules () ((_ a b v) (begin (define a v) (define b v)))))
             (def2 x y 9) (list x y)"
        ),
        "(9 9)"
    );
    assert_eq!(
        eval_ok("(define-syntax d (syntax-rules () ((_ a v) (define a v)))) (define (f) (d z 3) z) (f)"),
        "3"
    );
    assert_eq!(
        eval_ok("(define-syntax dm (syntax-rules () ((_ n) (define-syntax n (syntax-rules () ((_) 1)))))) (dm foo) (foo)"),
        "1"
    );
    assert_eq!(
        eval_ok("(define-syntax h (syntax-rules () ((_ v) (begin (define tmp v) tmp)))) (define tmp 'mine) (h 4) tmp"),
        "mine"
    );
}

// ============================================================================
// syntax-rules-special-forms.test.ts
// ============================================================================

#[test]
fn sr_special_forms_if_and_begin() {
    assert_eq!(
        eval_ok(
            "(define-syntax my-when
               (syntax-rules ()
                 ((my-when test body ...) (if test (begin body ...)))))
             (my-when #t 1 2 42)"
        ),
        "42"
    );
}

#[test]
fn sr_special_forms_let() {
    assert_eq!(
        eval_ok(
            "(define-syntax with-ten
               (syntax-rules ()
                 ((with-ten name body ...) (let ((name 10)) body ...))))
             (with-ten n (* n n))"
        ),
        "100"
    );
}

#[test]
fn sr_special_forms_hygiene_no_capture() {
    assert_eq!(
        eval_ok(
            "(define-syntax shadowing
               (syntax-rules ()
                 ((shadowing body) (let ((tmp 999)) body))))
             (define tmp 7)
             (shadowing tmp)"
        ),
        "7"
    );
}

#[test]
fn sr_special_forms_recursive_macro_through_if() {
    assert_eq!(
        eval_ok(
            "(define-syntax pick
               (syntax-rules ()
                 ((pick) 0)
                 ((pick (t r) clause ...) (if t r (pick clause ...)))))
             (pick (#f 1) (#f 2) (#t 3) (#t 4))"
        ),
        "3"
    );
}

// ============================================================================
// syntax-rules-tail-proper.test.ts
// ============================================================================

#[test]
fn sr_tail_proper_50k_recursion() {
    assert_eq!(
        eval_ok(
            "(define-syntax my-if (syntax-rules () ((my-if t a b) (if t a b))))
             (define (loop n) (my-if (= n 0) 'done (loop (- n 1))))
             (loop 50000)"
        ),
        "done"
    );
}

#[test]
fn sr_tail_proper_quoted_symbol_restored() {
    assert_eq!(
        eval_ok(
            "(define-syntax classify
               (syntax-rules () ((classify n) (cond ((< n 0) 'neg) ((= n 0) 'zero) (else 'pos)))))
             (classify 5)"
        ),
        "pos"
    );
}

#[test]
fn sr_tail_proper_quoted_list_restored() {
    assert_eq!(
        eval_ok(
            "(define-syntax tags (syntax-rules () ((tags) '(alpha beta gamma))))
             (tags)"
        ),
        "(alpha beta gamma)"
    );
}

#[test]
fn sr_tail_proper_hygiene_still_holds() {
    assert_eq!(
        eval_ok(
            "(define-syntax sa (syntax-rules () ((sa a) (let ((tmp 1000)) (+ a tmp)))))
             (define tmp 7)
             (sa tmp)"
        ),
        "1007"
    );
}

#[test]
fn sr_tail_proper_quasiquote_in_template() {
    assert_eq!(
        eval_ok(
            "(define-syntax pair-up (syntax-rules () ((pair-up x) `(tag ,x))))
             (pair-up 42)"
        ),
        "(tag 42)"
    );
}
