//! Pure Polyglot behavior tests ported from `packages/arrival/src/env/__tests__/polyglot/`.
//!
//! Ported suites (5 files, pure Scheme behavior halves):
//! - `polyglot-clojure.test.ts`
//! - `polyglot-lisp.test.ts`
//! - `polyglot-racket.test.ts`
//! - `polyglot.test.ts`
//! - `threading-composition.test.ts`

use arrival_core::{
    ArrivalError, ExtensionRegistry, ValueArena, ValueId, expand_program, read_program,
};
use arrival_eval::{EnvStore, Evaluator, StepOutcome};
use arrival_stdlib::{assemble_base_vocabulary, base_macro_prelude};
use std::sync::Arc;

fn try_eval(src: &str) -> Result<(String, ValueArena, ValueId), ArrivalError> {
    let mut arena = ValueArena::new();
    let mut envs = EnvStore::new();
    let exts = ExtensionRegistry::new();
    let chain = assemble_base_vocabulary(&[], &mut arena, &mut envs, &exts)
        .expect("assemble_base_vocabulary");
    let full = format!("{}\n{}", base_macro_prelude(), src);
    let raw = read_program(&full, &mut arena).map_err(ArrivalError::from)?;
    let expanded = expand_program(&raw, &mut arena).map_err(ArrivalError::from)?;
    let root = envs.alloc_frame(Some(arrival_eval::FrameId(0)));
    let mut eval = Evaluator::with_state(arena, envs, Arc::new(chain), Arc::new(exts), false);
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

fn assert_err_contains_all(src: &str, needles: &[&str]) {
    let err = eval_err(src);
    let full = err_full(&err).to_lowercase();
    for needle in needles {
        assert!(
            full.contains(&needle.to_lowercase()),
            "for `{src}`, expected error containing {needle:?}, got: {}",
            err_full(&err)
        );
    }
}

// =============================================================================
// polyglot-clojure.test.ts
// =============================================================================

#[test]
fn polyglot_clojure_threading_and_comp() {
    assert_eq!(eval_str("(-> 5 (+ 1) (* 2))"), "12");
    assert_eq!(eval_str("(->> 5 (- 20))"), "15");
    assert_eq!(
        eval_str("((comp (lambda (x) (* x 2)) (lambda (x) (+ x 1))) 5)"),
        "12"
    );
}

#[test]
fn polyglot_clojure_str() {
    assert_eq!(eval_text(r#"(str "a" "b")"#), "ab");
    assert_eq!(eval_text(r#"(str "n=" 5)"#), "n=5");
    assert_eq!(eval_text("(str)"), "");
}

#[test]
fn polyglot_clojure_get_in_assoc_in_update_in() {
    assert_eq!(
        eval_str(r#"(get-in (dict "a" (dict "b" 1)) (list "a" "b"))"#),
        "1"
    );
    assert_eq!(
        eval_str(r#"(get-in (assoc-in (dict) (list "a" "b") 42) (list "a" "b"))"#),
        "42"
    );
    assert_eq!(
        eval_str(r#"(get-in (update-in (dict "a" (dict "b" 1)) (list "a" "b") (lambda (x) (+ x 1))) (list "a" "b"))"#),
        "2"
    );
    assert_eq!(
        eval_str(r#"(let ((d (dict "a" 1))) (assoc-in d (list "a") 99) (:a d))"#),
        "1"
    );

    assert_eq!(eval_str("(equal? (get-in (dict :a 1) '()) (dict :a 1))"), "#t");
    assert_eq!(eval_str("(null? (get-in (dict :a 1) (list :nope)))"), "#t");
    assert_eq!(eval_str("(null? (get-in (dict :a '()) (list :a :b)))"), "#t");

    assert_eq!(eval_str("(assoc-in (dict :a 1) '() 5)"), "5");
    assert_eq!(eval_str("(let ((d (dict :a 1))) (assoc-in d '() 5) (:a d))"), "1");
    assert_eq!(eval_str("(get-in (assoc-in '() (list :a :b) 1) (list :a :b))"), "1");
    assert_eq!(
        eval_str("(let ((d (dict :a (dict :b 1)))) (assoc-in d (list :a :b) 9) (get-in d (list :a :b)))"),
        "1"
    );
    assert_eq!(
        eval_str("(get-in (assoc-in (dict :a 1 :b 2) (list :a) 9) (list :a))"),
        "9"
    );
    assert_eq!(
        eval_str(r#"(equal? (dict-keys (assoc-in (dict :a 1 :b 2) (list :a) 9)) (list "a" "b"))"#),
        "#t"
    );
    assert_eq!(
        eval_str(r#"(dict-ref (assoc-in (dict "a" 1) (list :a) 2) "a")"#),
        "2"
    );
    assert_eq!(eval_str(r#"(dict-count (assoc-in (dict "a" 1) (list :a) 2))"#), "1");

    assert_eq!(
        eval_str("(get-in (update-in (dict) (list :a) (lambda (x) (if (null? x) 1 (+ x 1)))) (list :a))"),
        "1"
    );
}

#[test]
fn polyglot_clojure_collections_and_combinators() {
    assert_eq!(eval_str(r#"(:a (zipmap (list "a" "b") (list 1 2)))"#), "1");
    assert_eq!(eval_str(r#"(:b (zipmap (list "a" "b") (list 1 2)))"#), "2");

    assert_eq!(eval_str(r#"(@ (frequencies (list "a" "b" "a")) "a")"#), "2");
    assert_eq!(eval_str(r#"(@ (frequencies (list "a" "b" "a")) "b")"#), "1");

    assert_eq!(
        eval_str(r#"(@ (group-by (lambda (x) (if (> x 2) "big" "small")) (list 1 2 3 4)) "big")"#),
        "(3 4)"
    );
    assert_eq!(
        eval_str(r#"(@ (group-by (lambda (x) (if (> x 2) "big" "small")) (list 1 2 3 4)) "small")"#),
        "(1 2)"
    );

    assert_eq!(eval_str("((partial + 1 2) 3)"), "6");
    assert_eq!(eval_str("((juxt (lambda (x) x) (lambda (x) (* x 2))) 5)"), "(5 10)");

    assert_eq!(eval_str("(vector? (mapv (lambda (x) (* x x)) (list 1 2 3)))"), "#t");
    assert_eq!(
        eval_str("(vector->list (mapv (lambda (x) (* x x)) (list 1 2 3)))"),
        "(1 4 9)"
    );
    assert_eq!(
        eval_str("(vector->list (filterv (lambda (x) (> x 1)) (list 1 2 3)))"),
        "(2 3)"
    );

    assert_eq!(eval_str("(conj (list 1 2 3) 4 5)"), "(5 4 1 2 3)");
    assert_eq!(eval_str("(vector->list (conj (vector 1 2 3) 4))"), "(1 2 3 4)");
    assert_eq!(eval_str("(into '() (list 1 2 3))"), "(3 2 1)");
    assert_eq!(eval_str("(vector->list (into (vector) (list 1 2 3)))"), "(1 2 3)");

    assert_eq!(eval_str("(rest (list 1 2 3))"), "(2 3)");
    assert_eq!(eval_str("(rest '())"), "()");

    assert_eq!(eval_str("(empty? '())"), "#t");
    assert_eq!(eval_str("(empty? (list 1))"), "#f");
    assert_eq!(eval_str(r#"(empty? "")"#), "#t");
    assert_eq!(eval_str(r#"(empty? "x")"#), "#f");
    assert_eq!(eval_str("(empty? (vector))"), "#t");
    assert_eq!(eval_str("(empty? (dict))"), "#t");
    assert_eq!(eval_str("(empty? (dict :a 1))"), "#f");

    assert_eq!(eval_str("(first (list 1 2 3))"), "1");
    assert_eq!(eval_str("((curry (lambda (a b) (+ a b)) 1) 2)"), "3");
}

// =============================================================================
// polyglot-lisp.test.ts
// =============================================================================

#[test]
fn polyglot_lisp_mapcar_remove_if() {
    assert_eq!(
        eval_str("(mapcar (lambda (x) (* x x)) (list 1 2 3))"),
        "(1 4 9)"
    );
    assert_eq!(
        eval_str("(remove-if (lambda (x) (> x 2)) (list 1 2 3 4))"),
        "(1 2)"
    );
    assert_eq!(
        eval_str("(remove-if-not (lambda (x) (> x 2)) (list 1 2 3 4))"),
        "(3 4)"
    );
}

// =============================================================================
// polyglot-racket.test.ts
// =============================================================================

#[test]
fn polyglot_racket_threading_and_dict_basics() {
    assert_eq!(eval_str("(~> 5 (+ 10))"), "15");
    assert_eq!(eval_str("(~>> 5 (- 20))"), "15");
    assert_eq!(eval_str("(dict-count (dict :a 1 :b 2))"), "2");

    assert_eq!(eval_str("(dict-ref (dict :a 1) :a)"), "1");
    assert_eq!(eval_str(r#"(dict-ref (dict "a" 1) 'a)"#), "1");
    assert_eq!(eval_str(r#"(dict-ref (dict "a" 1) "a")"#), "1");
    assert_eq!(eval_str("(dict-ref (dict :a 1) :b 99)"), "99");
    assert_eq!(eval_str("(dict-ref (dict :a 1) :b)"), "()");
    assert_eq!(
        eval_str("(dict-ref (dict-ref (dict :a (dict :b 2)) :a) :b)"),
        "2"
    );

    assert_eq!(eval_str("(dict-has-key? (dict :a 1) :a)"), "#t");
    assert_eq!(eval_str("(dict-has-key? (dict :a 1) :b)"), "#f");
    assert_eq!(eval_str("(length (dict-keys (dict :a 1 :b 2)))"), "2");
    assert_eq!(eval_str("(dict-keys (dict :a 1))"), r#"("a")"#);
    assert_eq!(eval_str("(dict-values (dict :a 1))"), "(1)");
    assert_eq!(eval_str("(dict-count (dict :a 1 :b 2 :c 3))"), "3");
    assert_eq!(eval_str("(dict-count (dict))"), "0");

    assert_eq!(
        eval_str(r#"(cdr (assoc "a" (dict->alist (dict :a 1))))"#),
        "1"
    );
    assert_eq!(
        eval_str(r#"(dict-ref (alist->dict (list (cons "a" 1) (cons "b" 2))) :b)"#),
        "2"
    );
    assert_eq!(eval_str("(assoc-ref (dict :a 1) :a)"), "1");
    assert_eq!(eval_str("(assoc-ref (dict :a 1) :b 42)"), "42");
}

#[test]
fn polyglot_racket_dict_edge_cases_and_doors() {
    assert_eq!(eval_str("(dict-ref (dict :a '()) :a 99)"), "()");
    assert_eq!(eval_str("(dict-has-key? (dict :a '()) :a)"), "#t");
    assert_eq!(eval_str("(dict-ref (dict :a '()) :missing 99)"), "99");
    assert_eq!(eval_str("(dict-has-key? (dict :a '()) :missing)"), "#f");
    assert_eq!(eval_str("(dict-ref (dict) :a 7 8)"), "7");
    assert_eq!(eval_str("(assoc-ref (dict :a 1) :b 7 8)"), "7");

    assert_eq!(eval_str("(null? (dict-keys (dict)))"), "#t");
    assert_eq!(eval_str("(null? (dict-values (dict)))"), "#t");
    assert_eq!(eval_str("(dict-has-key? (dict) :a)"), "#f");
    assert_eq!(eval_str("(dict-ref (dict) :a 7)"), "7");

    assert_eq!(
        eval_str(r#"(equal? (dict-keys (dict :b 1 :a 2)) (list "b" "a"))"#),
        "#t"
    );
    assert_eq!(
        eval_str("(equal? (dict-values (dict :b 1 :a 2)) (list 1 2))"),
        "#t"
    );
    assert_eq!(
        eval_str(r#"(equal? (dict->alist (dict :a 1)) (list (cons "a" 1)))"#),
        "#t"
    );
    assert_eq!(
        eval_str(r#"(dict-ref (alist->dict (list (cons :a 1) (cons "a" 2))) :a)"#),
        "2"
    );
    assert_eq!(
        eval_str(r#"(dict-count (alist->dict (list (cons :a 1) (cons "a" 2))))"#),
        "1"
    );
    assert_eq!(eval_str("(dict-ref (alist->dict '()) :a 3)"), "3");
    let _ = eval_err("(alist->dict (list 1))");

    assert_err_contains_all(
        "(dict-set (dict :a 1) :a 2)",
        &["dict-set", "immutable", "assoc-in"],
    );
    assert_err_contains_all(
        "(dict-update (dict :a 1) :a (lambda (x) (+ x 1)))",
        &["dict-update", "immutable", "update-in"],
    );
}

#[test]
fn polyglot_racket_dict_guard_carrier_names() {
    let cases = [
        ("dict-ref", "(list 1)", "a pair/list"),
        ("dict-ref", "(vector 1)", "a vector"),
        ("dict-ref", r#""x""#, "a string"),
        ("dict-ref", "1", "a number"),
        ("dict-ref", "'()", "'() (empty list)"),
        ("dict-ref", "(lambda () 1)", "a procedure"),
        ("dict-ref", "#t", "a foreign/membrane value"),
        ("dict-has-key?", "(vector 1)", "a vector"),
        ("dict-keys", "1", "a number"),
        ("dict-values", "'()", "'() (empty list)"),
        ("dict-count", "(lambda () 1)", "a procedure"),
        ("dict->alist", "#t", "a foreign/membrane value"),
        ("assoc-ref", "(list 1)", "a pair/list"),
    ];
    for (verb, carrier, phrase) in cases {
        let who = if verb == "assoc-ref" { "dict-ref" } else { verb };
        let call = if verb == "dict-ref" || verb == "dict-has-key?" || verb == "assoc-ref" {
            format!("({verb} {carrier} :a)")
        } else {
            format!("({verb} {carrier})")
        };
        assert_err_contains_all(&call, &[who, "expected a dict", phrase]);
    }
}

// =============================================================================
// polyglot.test.ts
// =============================================================================

#[test]
fn polyglot_core_member_access_compose_pipe_flow_nil() {
    assert_eq!(
        eval_str("((compose (lambda (x) (* x 2)) (lambda (x) (+ x 1))) 5)"),
        "12"
    );
    assert_eq!(
        eval_str("((pipe (lambda (x) (+ x 1)) (lambda (x) (* x 2))) 5)"),
        "12"
    );
    assert_eq!(
        eval_str("((flow (lambda (x) (+ x 1)) (lambda (x) (* x 2))) 5)"),
        "12"
    );
    assert_eq!(eval_str("(@ (dict :a 1) :a)"), "1");
    assert_eq!(eval_str("(vector-length (@keys (dict :a 1 :b 2)))"), "2");
    assert_eq!(eval_text("(vector-ref (@keys (dict :a 1)) 0)"), "a");
    assert_eq!(
        eval_str("(@ (dict :a 1) (vector-ref (@keys (dict :a 1)) 0))"),
        "1"
    );
    assert_eq!(eval_str("(null? nil)"), "#t");
}

// =============================================================================
// threading-composition.test.ts
// =============================================================================

#[test]
fn threading_macros_first_vs_last_table() {
    let cases = [
        ("(-> 10 (- 3))", "7"),
        ("(-> 1 (+ 2) (* 10))", "30"),
        ("(->> 10 (- 3))", "-7"),
        ("(->> 1 (- 10) (* 2))", "18"),
        ("(~> 10 (- 3))", "7"),
        ("(~>> 10 (- 3))", "-7"),
        ("(-> (list 1 2 3) car)", "1"),
        ("(->> (list 1 2 3) reverse car)", "3"),
    ];
    for (src, expected) in cases {
        assert_eq!(eval_str(src), expected, "{src}");
    }
}

#[test]
fn composition_combinators_direction_and_aliases_table() {
    let cases = [
        ("((compose (lambda (x) (* x 2)) (lambda (x) (+ x 1))) 5)", "12"),
        ("((pipe (lambda (x) (* x 2)) (lambda (x) (+ x 1))) 5)", "11"),
        ("((comp car cdr) (list 1 2 3))", "2"),
        ("((flow cdr car) (list 1 2 3))", "2"),
        ("((pipe + (lambda (x) (* x 10))) 2 3)", "50"),
        ("((compose (lambda (x) (* x 10)) +) 2 3)", "50"),
    ];
    for (src, expected) in cases {
        assert_eq!(eval_str(src), expected, "{src}");
    }
}
