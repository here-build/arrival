//! Pure SRFI behavior and door regression tests ported from `packages/arrival/src/env/srfi/__tests__/`.
//!
//! Ported suites (12 files, pure Scheme behavior & door halves; `srfi-95.test.ts` is pure Zod schema inspection):
//! - `srfi-13-strings.test.ts`
//! - `srfi-151-bitwise.test.ts`
//! - `srfi-behavior.test.ts`
//! - `srfi-stubs.test.ts`
//! - `srfi-28-format.test.ts` (behavior half)
//! - `srfi-1-symbol-define.test.ts` (behavior half)
//! - `srfi-128-symbol-define.test.ts` (behavior half)
//! - `srfi-189-symbol-define.test.ts` (behavior half)
//! - `srfi-235-symbol-define.test.ts` (behavior half)
//! - `srfi-26-symbol-define.test.ts` (behavior half)
//! - `srfi-43-symbol-define.test.ts` (behavior half)
//! - `srfi-8-symbol-define.test.ts` (door behavior half)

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

fn assert_err_contains_any(src: &str, needles: &[&str]) {
    let err = eval_err(src);
    let full = err_full(&err).to_lowercase();
    assert!(
        needles.iter().any(|n| full.contains(&n.to_lowercase())),
        "for `{src}`, expected error matching any of {needles:?}, got: {}",
        err_full(&err)
    );
}

fn assert_purity_door(src: &str) {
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
}

// =============================================================================
// srfi-13-strings.test.ts
// =============================================================================

#[test]
fn srfi13_string_null_prefix_suffix() {
    assert_eq!(eval_str(r#"(string-null? "")"#), "#t");
    assert_eq!(eval_str(r#"(string-null? "a")"#), "#f");
    assert_eq!(eval_str(r#"(string-prefix? "foo" "foobar")"#), "#t");
    assert_eq!(eval_str(r#"(string-prefix? "bar" "foobar")"#), "#f");
    assert_eq!(eval_str(r#"(string-prefix? "" "foobar")"#), "#t");
    assert_eq!(eval_str(r#"(string-suffix? "bar" "foobar")"#), "#t");
    assert_eq!(eval_str(r#"(string-suffix? "foo" "foobar")"#), "#f");
}

#[test]
fn srfi13_string_contains_optional_bounds() {
    assert_eq!(eval_str(r#"(string-contains "hello world" "world")"#), "6");
    assert_eq!(eval_str(r#"(string-contains "hello world" "hello" 1)"#), "#f");
    assert_eq!(eval_str(r#"(string-contains "abcabc" "abc" 1)"#), "3");
    assert_eq!(eval_str(r#"(string-contains "abcabc" "abc" 1 5)"#), "#f");
    assert_eq!(eval_str(r#"(string-contains "abcabc" "xxabcxx" 1 6 2 5)"#), "3");
    assert_eq!(eval_str(r#"(string-contains "héllo héllo" "héllo" 2)"#), "6");
    assert_eq!(eval_str(r#"(string-contains "abc" "" 2)"#), "2");
    assert_eq!(eval_str(r#"(string-contains "abc" "xyz" 1 2 0 0)"#), "1");
    assert_err_contains_any(r#"(string-contains "abc" "a" 2 1)"#, &["out of range"]);
    assert_err_contains_any(r#"(string-contains "abc" "ab" 0 3 0 5)"#, &["out of range"]);
}

#[test]
fn srfi13_string_contains_predicate_optional_bounds() {
    assert_eq!(eval_str(r#"(string-contains? "hello world" "world")"#), "#t");
    assert_eq!(eval_str(r#"(string-contains? "hello world" "xyz")"#), "#f");
    assert_eq!(eval_str(r#"(string-contains? "hello world" "hello" 1)"#), "#f");
    assert_eq!(eval_str(r#"(string-contains? "abcabc" "abc" 1)"#), "#t");
    assert_eq!(eval_str(r#"(string-contains? "abcabc" "abc" 1 5)"#), "#f");
    assert_eq!(eval_str(r#"(string-contains? "abcabc" "xxabcxx" 1 6 2 5)"#), "#t");
    assert_eq!(eval_str(r#"(string-contains? "héllo héllo" "héllo" 2)"#), "#t");
    assert_eq!(eval_str(r#"(string-contains? "abc" "" 2)"#), "#t");
    assert_eq!(eval_str(r#"(string-contains? "abc" "xyz" 1 2 0 0)"#), "#t");
    assert_err_contains_any(r#"(string-contains? "abc" "a" 2 1)"#, &["out of range"]);
    assert_err_contains_any(r#"(string-contains? "abc" "ab" 0 3 0 5)"#, &["out of range"]);
}

#[test]
fn srfi13_string_index_and_count() {
    assert_eq!(eval_str(r#"(string-index "abc" #\b)"#), "1");
    assert_eq!(eval_str(r#"(string-index "abc" #\z)"#), "#f");
    assert_eq!(eval_str(r#"(if (string-index "abc" #\a) 1 0)"#), "1");
    assert_eq!(eval_str(r#"(string-index "abc" #\a)"#), "0");
    assert_eq!(eval_str(r#"(string-index "hello world" char-whitespace?)"#), "5");
    assert_eq!(
        eval_str(r#"(string-index "abc123" (lambda (c) (char-numeric? c)))"#),
        "3"
    );
    assert_eq!(eval_str(r#"(string-index "" #\a)"#), "#f");
    assert_eq!(eval_str(r#"(string-count "banana" #\a)"#), "3");
    assert_eq!(eval_str(r#"(string-count "a1b2c3" char-numeric?)"#), "3");
    assert_eq!(eval_str(r#"(string-count "" #\a)"#), "0");
}

#[test]
fn srfi13_take_drop_and_range_errors() {
    assert_eq!(eval_text(r#"(string-take "hello" 2)"#), "he");
    assert_eq!(eval_text(r#"(string-drop "hello" 2)"#), "llo");
    assert_eq!(eval_text(r#"(string-take-right "hello" 2)"#), "lo");
    assert_eq!(eval_text(r#"(string-drop-right "hello" 2)"#), "hel");
    assert_eq!(eval_text(r#"(string-take "hello" 0)"#), "");
    assert_eq!(eval_text(r#"(string-take "hello" 5)"#), "hello");
    assert_eq!(eval_text(r#"(string-drop "hello" 0)"#), "hello");
    assert_eq!(eval_text(r#"(string-drop "hello" 5)"#), "");
    assert_err_contains_any(r#"(string-take "hi" 3)"#, &["out of range"]);
    assert_err_contains_any(r#"(string-drop-right "hi" 3)"#, &["out of range"]);
}

#[test]
fn srfi13_trim_family() {
    let cases = [
        (r#"(string-trim "  hi  ")"#, "hi  "),
        (r#"(string-trim-both "  hi  ")"#, "hi"),
        (r#"(string-trim-left "  hi  ")"#, "hi  "),
        (r#"(string-trim-right "  hi  ")"#, "  hi"),
        (r#"(string-trim "xxhixx" #\x)"#, "hixx"),
        (r#"(string-trim-both "xxhixx" #\x)"#, "hi"),
        (r#"(string-trim "12hi34" char-numeric?)"#, "hi34"),
        (r#"(string-trim-both "12hi34" char-numeric?)"#, "hi"),
        (r#"(string-trim "   ")"#, ""),
        (r#"(string-trim-both "   ")"#, ""),
        (r#"(string-trim "")"#, ""),
    ];
    for (src, expected) in cases {
        assert_eq!(eval_text(src), expected, "{src}");
    }
}

#[test]
fn srfi13_pad_reverse_join_tokenize_split() {
    assert_eq!(eval_text(r#"(string-pad "7" 3)"#), "  7");
    assert_eq!(eval_text(r#"(string-pad-right "7" 3)"#), "7  ");
    assert_eq!(eval_text(r#"(string-pad "7" 3 #\0)"#), "007");
    assert_eq!(eval_text(r#"(string-pad "hello" 3)"#), "llo");
    assert_eq!(eval_text(r#"(string-pad-right "hello" 3)"#), "hel");
    assert_eq!(eval_text(r#"(string-pad "abc" 3)"#), "abc");

    assert_eq!(eval_text(r#"(string-reverse "abc")"#), "cba");
    assert_eq!(eval_text(r#"(string-reverse "")"#), "");

    assert_eq!(eval_text(r#"(string-join (list "a" "b" "c"))"#), "a b c");
    assert_eq!(eval_text(r#"(string-join (list "a" "b" "c") ", ")"#), "a, b, c");
    assert_eq!(eval_text("(string-join '())"), "");

    assert_eq!(eval_str(r#"(length (string-tokenize "  foo bar  baz "))"#), "3");
    assert_eq!(eval_text(r#"(car (string-tokenize "  foo bar"))"#), "foo");
    assert_eq!(eval_text(r#"(car (string-tokenize "12ab34" char-numeric?))"#), "12");
    assert_eq!(eval_str(r#"(length (string-tokenize "12ab34" char-numeric?))"#), "2");
    assert_eq!(eval_str(r#"(null? (string-tokenize "   "))"#), "#t");

    assert_eq!(eval_str(r#"(length (string-split "a,b,c" ","))"#), "3");
    assert_eq!(eval_text(r#"(cadr (string-split "a,b,c" ","))"#), "b");
    assert_eq!(eval_str(r#"(length (string-split "abc" ","))"#), "1");
    assert_eq!(eval_text(r#"(car (string-split "abc" ","))"#), "abc");
    assert_eq!(eval_str(r#"(null? (string-split "" ","))"#), "#t");
    assert_eq!(eval_str(r#"(length (string-split "a," ","))"#), "2");
    assert_eq!(eval_str(r#"(length (string-split "a,b,c" #\,))"#), "3");
    assert_eq!(eval_text(r#"(cadr (string-split "a,b,c" #\,))"#), "b");
    assert_eq!(eval_text(r#"(car (string-split "abc" #\,))"#), "abc");
    assert_eq!(eval_str(r#"(null? (string-split "" #\,))"#), "#t");
    assert_err_contains_any(r#"(string-split "a,b,c" 42)"#, &["string-split"]);
}

// =============================================================================
// srfi-151-bitwise.test.ts
// =============================================================================

#[test]
fn srfi151_bitwise_doored_in_full() {
    let forms = [
        "(bitwise-and 12 10)",
        "(bitwise-ior 12 10)",
        "(bitwise-xor 12 10)",
        "(bitwise-not 5)",
        "(arithmetic-shift 1 4)",
        "(& 12 10)",
        "(~ 5)",
        "(>> 16 4)",
        "(<< 1 4)",
        "(bit-count 7)",
    ];
    for form in forms {
        assert_err_contains_any(form, &["is not available", "dragons"]);
    }
    assert_err_contains_any("(bit-count 7)", &["truncates to 32 bits", "32 bit"]);
}

// =============================================================================
// srfi-behavior.test.ts
// =============================================================================

#[test]
fn srfi_behavior_srfi1_table() {
    let cases = [
        ("(take-while even? '(2 4 6 1 8))", "(2 4 6)"),
        ("(drop-while even? '(2 4 6 1 8))", "(1 8)"),
        ("(partition even? '(1 2 3 4 5 6))", "((2 4 6) (1 3 5))"),
        ("(span even? '(2 4 1 3))", "((2 4) (1 3))"),
        ("(break odd? '(2 4 1 3))", "((2 4) (1 3))"),
        ("(last '(1 2 3))", "3"),
        ("(find-tail even? '(1 3 4 5))", "(4 5)"),
        ("(find-tail even? '(1 3 5))", "#f"),
        ("(fold-right cons '() '(1 2 3))", "(1 2 3)"),
        ("(reduce-right + 0 '(1 2 3 4))", "10"),
        ("(concatenate '((1 2) (3) (4 5)))", "(1 2 3 4 5)"),
        ("(list-tabulate 4 (lambda (i) (* i i)))", "(0 1 4 9)"),
        ("(delete 2 '(1 2 3 2 4))", "(1 3 4)"),
        ("(length+ '(1 2 3 4))", "4"),
    ];
    for (src, expected) in cases {
        assert_eq!(eval_str(src), expected, "{src}");
    }
}

#[test]
fn srfi_behavior_srfi43_table() {
    let cases = [
        ("(vector-fold + 0 #(1 2 3 4))", "10"),
        ("(vector-fold-right + 0 #(1 2 3 4))", "10"),
        ("(vector-count even? #(1 2 3 4))", "2"),
        ("(vector-index odd? #(2 4 5 6))", "2"),
        ("(vector-empty? #())", "#t"),
        ("(vector-any even? #(1 3 4))", "#t"),
        ("(vector-every even? #(2 4 6))", "#t"),
        ("(vector-every even? #(2 4 5))", "#f"),
    ];
    for (src, expected) in cases {
        assert_eq!(eval_str(src), expected, "{src}");
    }
}

#[test]
fn srfi_behavior_srfi189_table() {
    let cases = [
        ("(maybe-bind (just 5) (lambda (x) (just (* x x))))", "(just 25)"),
        ("(maybe-bind (nothing) (lambda (x) (just x)))", "(nothing)"),
        ("(maybe-ref/default (just 7) 0)", "7"),
        ("(maybe-ref/default (nothing) 0)", "0"),
        ("(either-map (lambda (x) (+ x 1)) (right 4))", "(right 5)"),
        ("(either-bind (left 'err) (lambda (x) (right x)))", "(left err)"),
        ("(just? (just 1))", "#t"),
        ("(maybe? (nothing))", "#t"),
        ("(either? (left 1))", "#t"),
    ];
    for (src, expected) in cases {
        assert_eq!(eval_str(src), expected, "{src}");
    }
}

#[test]
fn srfi_behavior_srfi8_and_srfi2() {
    assert_err_contains_any(
        "(receive 1 2)",
        &["multiple-value returns are omitted", "continuation arity", "not available", "prohibited"],
    );
    assert_eq!(eval_str("(and-let* ((x 5) (y (* x 2))) (+ x y))"), "15");
    assert_eq!(eval_str("(and-let* ((x #f)) x)"), "#f");
    assert_eq!(eval_str("(and-let* ((x 3) ((> x 0))) (* x 10))"), "30");
    assert_eq!(eval_str("(and-let* ((x 3) ((< x 0))) (* x 10))"), "#f");
}

#[test]
fn srfi_behavior_srfi128_table() {
    let cases = [
        ("(<? (default-comparator) 1 2)", "#t"),
        ("(>? (default-comparator) 3 2 1)", "#t"),
        ("(<=? (default-comparator) 1 1 2)", "#t"),
        (r#"(=? (default-comparator) "a" "a")"#, "#t"),
        (r#"(<? (default-comparator) 1 "a")"#, "#t"),
        ("(comparator-hashable? (default-comparator))", "#f"),
    ];
    for (src, expected) in cases {
        assert_eq!(eval_str(src), expected, "{src}");
    }
}

// =============================================================================
// srfi-stubs.test.ts
// =============================================================================

#[test]
fn srfi_stubs_representative_doors() {
    let cases: [(&str, &[&str]); 9] = [
        ("(make-hash-table)", &["dicts are native", "is not available"]),
        (r#"(open-input-file "x.txt")"#, &["filesystem", "is not available"]),
        ("(random-integer 10)", &["ambient", "is not available"]),
        ("(char-set-contains? 1 2)", &["predicate", "is not available"]),
        ("(current-date)", &["ambient", "is not available"]),
        (
            r#"(string-filter char-numeric? "a1b2")"#,
            &["list->string (filter pred (string->list s))", "is not available"],
        ),
        ("(list->set (list 1 2))", &["no set type", "is not available"]),
        ("(set-contains? (list 1 2) 1)", &["is not available"]),
        (
            r#"(call-with-input-string "x" (lambda (p) p))"#,
            &["string ports are omitted", "is not available"],
        ),
    ];
    for (src, needles) in cases {
        assert_purity_door(src);
        assert_err_contains_any(src, needles);
    }
}

// =============================================================================
// srfi-28-format.test.ts (behavior half)
// =============================================================================

#[test]
fn srfi28_format_basic_and_fixed_point() {
    let cases = [
        (r#"(format "hello world")"#, "hello world"),
        (r#"(format "~a" "hi")"#, "hi"),
        (r#"(format "n=~a" 42)"#, "n=42"),
        (r#"(format "~a and ~a" 1 2)"#, "1 and 2"),
        (r#"(format "~s" 42)"#, "42"),
        (r#"(format "~d" 42)"#, "42"),
        (r#"(format "count: ~d" 7)"#, "count: 7"),
        (r#"(format "a~%b")"#, "a\nb"),
        (r#"(format "100~~")"#, "100~"),
        (r#"(format "~a = ~d~%" "x" 5)"#, "x = 5\n"),
        (r#"(format "~,2f" 3.14159)"#, "3.14"),
        (r#"(format "~f" 3.5)"#, "3.5"),
        (r#"(format "[~8,2f]" 3.14159)"#, "[    3.14]"),
        (r#"(format "[~6f]" 3.5)"#, "[   3.5]"),
        (r#"(format "~,0f" 2.5)"#, "3"),
        (r#"(format "~,2f" 1)"#, "1.00"),
        (r#"(format "~s" "hi")"#, r#""hi""#),
        (r#"(format "~s" "a\"b")"#, r#""a\"b""#),
        (r#"(format #f "~a-~a" 1 2)"#, "1-2"),
        (r#"(format #f "plain")"#, "plain"),
    ];
    for (src, expected) in cases {
        assert_eq!(eval_text(src), expected, "{src}");
    }
    assert_eq!(
        eval_text(r#"(format "~,1F" 2.25)"#),
        eval_text(r#"(format "~,1f" 2.25)"#)
    );
}

#[test]
fn srfi28_format_errors_and_destinations() {
    assert_err_contains_any(r#"(format "~r" 42)"#, &["unknown directive ~r"]);
    assert_err_contains_any(r#"(format "~r" 42)"#, &["~F"]);
    assert_err_contains_any(r#"(format "~,2f" "not-a-number")"#, &["~,2f directive expects a number"]);
    assert_err_contains_any("(format #f 42)", &["format string as its second argument"]);
    assert_err_contains_any(r#"(format #t "~a" 1)"#, &["string-only"]);
    assert_err_contains_any(r#"(format #t "~a" 1)"#, &["no IO surface"]);
    assert_err_contains_any(r#"(format (vector 1 2) "~a" 1)"#, &["string-only"]);
    assert_err_contains_any(r#"(format "~z" 1)"#, &["unknown directive ~z"]);
    assert_err_contains_any(r#"(format "abc~")"#, &["dangling ~"]);
    assert_err_contains_any(r#"(format "~a ~a" 1)"#, &["too few arguments"]);
    assert_err_contains_any(r#"(format "~a" 1 2)"#, &["too many arguments"]);
    assert_err_contains_any(r#"(format "~d" "not-a-number")"#, &["~d directive expects a number"]);
    assert_err_contains_any("(format)", &["expected a format string"]);
}

// =============================================================================
// srfi-1-symbol-define.test.ts (behavior half)
// =============================================================================

#[test]
fn srfi1_take_drop_dotted_and_vectors() {
    assert_eq!(eval_str("(take '(1 2 3 4 5) 2)"), "(1 2)");
    assert_eq!(eval_str("(drop '(1 2 3 4 5) 2)"), "(3 4 5)");
    assert_eq!(eval_str("(take '(1 2 3 . d) 2)"), "(1 2)");
    assert_eq!(eval_str("(drop '(1 2 3 . d) 2)"), "(3 . d)");
    assert_eq!(eval_str("(take '(1 2) 99)"), "(1 2)");
    assert_err_contains_any("(take 5 3)", &["does not support take", "take"]);
    assert_err_contains_any("(drop 5 3)", &["does not support drop", "drop"]);

    assert_eq!(eval_str("(take #(1 2 3 4 5) 2)"), "#(1 2)");
    assert_eq!(eval_str("(drop #(1 2 3) 1)"), "#(2 3)");
    assert_eq!(eval_str("(take #(1 2) 99)"), "#(1 2)");
    assert_eq!(eval_str("(drop #(1 2) 99)"), "#()");
    assert_eq!(eval_str("(take-while even? #(2 4 6 1 8))"), "#(2 4 6)");
    assert_eq!(eval_str("(drop-while even? #(2 4 6 1 8))"), "#(1 8)");
    assert_eq!(eval_str("(take-while even? '())"), "()");
    assert_eq!(eval_str("(take '() 3)"), "()");
    assert_err_contains_any("(take-while even? 42)", &["does not support", "take-while"]);
    assert_err_contains_any("(drop-while even? 42)", &["does not support", "drop-while"]);
}

#[test]
fn srfi1_nth_quantifiers_and_value_returning_any_every() {
    assert_eq!(eval_str("(first '(1 2 3))"), "1");
    assert_eq!(eval_str("(tenth '(1 2 3 4 5 6 7 8 9 10))"), "10");
    assert_err_contains_any("(first '())", &["first: list has no elements", "list too short"]);
    assert_err_contains_any("(third '(1 2))", &["third: list has fewer than 3 elements", "list too short"]);

    assert_eq!(eval_str("(some odd? '(2 4 5))"), "#t");
    assert_eq!(eval_str("(some odd? '(2 4 6))"), "#f");
    assert_eq!(eval_str("(some odd? '())"), "#f");
    assert_eq!(eval_str("(any? odd? '(2 4 5))"), "#t");
    assert_eq!(eval_str("(any? odd? '(2 4 6))"), "#f");
    assert_eq!(eval_str("(any? odd? '())"), "#f");
    assert_eq!(eval_str("(every? odd? '(1 3 5))"), "#t");
    assert_eq!(eval_str("(every? odd? '(1 3 4))"), "#f");
    assert_eq!(eval_str("(every? odd? '())"), "#t");
    assert_eq!(
        eval_str("(some (lambda (a b) (= (+ a b) 5)) '(1 2 3) '(9 3 9))"),
        "#t"
    );

    assert_eq!(eval_str("(any (lambda (x) (assv x '((1 . a)))) '(0 1))"), "(1 . a)");
    assert_eq!(eval_str("(any odd? '(2 4))"), "#f");
    assert_eq!(eval_str("(every (lambda (x) (* x 2)) '(1 2))"), "4");
    assert_eq!(eval_str("(every odd? '(1 3 5))"), "#t");
    assert_eq!(eval_str("(any odd? '())"), "#f");
    assert_eq!(eval_str("(every odd? '())"), "#t");
    assert_eq!(eval_str("(any (lambda (x) '()) '(1))"), "()");
    assert_eq!(eval_str("(any (lambda (x) (if (odd? x) 99 #f)) '(2 4 5))"), "99");
}

#[test]
fn srfi1_vector_list_alike_and_remaining_ops() {
    assert_eq!(eval_str("(every even? #(2 4 6))"), "#t");
    assert_eq!(eval_str("(every? odd? #(1 3 5))"), "#t");
    assert_eq!(eval_str("(every? odd? #(1 3 4))"), "#f");
    assert_eq!(eval_str("(every even? #())"), "#t");
    assert_eq!(eval_str("(any odd? #(2 4 5))"), "#t");
    assert_eq!(eval_str("(first #(9 8))"), "9");
    assert_eq!(eval_str("(delete-duplicates #(1 2 1))"), "(1 2)");
    assert_eq!(eval_str("(count even? #(1 2 3 4))"), "2");

    assert_eq!(eval_str("(zip '(1 2 3) '(a b))"), "((1 a) (2 b))");
    assert_eq!(eval_str("(zip '() '(a b))"), "()");
    assert_eq!(eval_str("(zip)"), "()");

    assert_eq!(eval_str("(find-tail odd? '(2 4 5 6))"), "(5 6)");
    assert_eq!(eval_str("(find-tail odd? '(2 4 6))"), "#f");
    assert_eq!(eval_str("(list-index odd? '(2 4 5 6))"), "2");
    assert_eq!(eval_str("(list-index odd? '(2 4 6))"), "#f");
    assert_eq!(
        eval_str("(unfold (lambda (x) (if (< x 4) (cons x (+ x 1)) #f)) 1)"),
        "(1 2 3)"
    );

    assert_eq!(eval_str("(iota 4)"), "(0 1 2 3)");
    assert_eq!(eval_str("(iota 3 1 2)"), "(1 3 5)");
    assert_eq!(eval_str("(range 3)"), "(0 1 2)");
    assert_eq!(eval_str("(delete-duplicates '(1 2 1 3 2))"), "(1 2 3)");
    assert_eq!(eval_str("(remove odd? '(1 2 3 4))"), "(2 4)");
    assert_eq!(eval_str("(reduce-right - 0 '(2 3 4))"), "3");
    assert_eq!(eval_str("(reduce-right - 42 '())"), "42");
    assert_eq!(eval_str("(concatenate '((1 2) () (3)))"), "(1 2 3)");
    assert_eq!(eval_str("(append-reverse '(3 2 1) '(4 5))"), "(1 2 3 4 5)");
    assert_eq!(eval_str("(append-map (lambda (x) (list x x)) '(1 2))"), "(1 1 2 2)");
    assert_eq!(
        eval_str("(filter-map (lambda (x) (if (odd? x) (* x 10) #f)) '(1 2 3))"),
        "(10 30)"
    );
    assert_eq!(eval_str("(count odd? '(1 2 3 4 5))"), "3");
    assert_eq!(eval_str("(last-pair '(1 2 3))"), "(3)");
    assert_eq!(eval_str("(first? '())"), "#f");
    assert_eq!(eval_str("(first? '(7))"), "7");
    assert_eq!(eval_str("(first? 5)"), "#f");
    assert_eq!(eval_str("(first-or '() 9)"), "9");
    assert_eq!(eval_str("(length+ '(1 2 3))"), "3");
    assert_eq!(eval_str("(length+ '(1 2 . 3))"), "2");
    assert_eq!(eval_str("(break even? '(1 3 2 4))"), "((1 3) (2 4))");

    let _ = eval_err(r#"(delete-duplicates "not-a-list")"#);
    let _ = eval_err(r#"(fold-right "not-a-procedure" 0 (list 1 2))"#);
    let _ = eval_err("(length+ 42)");
    let _ = eval_err("(last-pair '())");
}

#[test]
fn srfi1_linear_update_and_unshipped_doors() {
    for name in ["take!", "filter!", "reverse!", "xcons", "lset-union", "car+cdr", "split-at"] {
        assert_purity_door(&format!("({name})"));
    }
}

// =============================================================================
// srfi-128-symbol-define.test.ts (behavior half)
// =============================================================================

#[test]
fn srfi128_comparator_api_and_ordering() {
    assert_eq!(eval_str("(comparator? (make-comparator number? = <))"), "#t");
    assert_eq!(eval_str("(comparator? 5)"), "#f");
    assert_eq!(eval_str(r#"(comparator? "hello")"#), "#f");
    assert_eq!(
        eval_str("(let ((c (make-comparator number? = <))) (list ((comparator-type-test-predicate c) 3) ((comparator-equality-predicate c) 3 3) ((comparator-ordering-predicate c) 2 3)))"),
        "(#t #t #t)"
    );
    assert_eq!(
        eval_str("(comparator? (make-comparator number? = < (lambda (x) 0)))"),
        "#t"
    );
    assert_eq!(eval_str("(=? (default-comparator) 1 1 1)"), "#t");
    assert_eq!(eval_str("(<? (default-comparator) 1 2 3)"), "#t");
    assert_eq!(eval_str("(>? (default-comparator) 3 2 1)"), "#t");
    assert_eq!(eval_str("(<=? (default-comparator) 1 1 2)"), "#t");
    assert_eq!(eval_str("(>=? (default-comparator) 2 2 1)"), "#t");
    assert_eq!(eval_str("(<? (default-comparator) 1 3 2)"), "#f");
    assert_eq!(eval_str(r#"(<? (default-comparator) 1 "a")"#), "#t");
    assert_eq!(eval_str(r#"(<? (default-comparator) #\a "aa")"#), "#t");
    assert_eq!(eval_str("(<? (default-comparator) 'sym '())"), "#t");
    assert_eq!(eval_str("(<? (default-comparator) #f #t)"), "#t");
    assert_eq!(eval_str("(<? (make-default-comparator) 1 2)"), "#t");

    let _ = eval_err(r#"(make-comparator "not-a-procedure" = <)"#);
    let _ = eval_err("(comparator-type-test-predicate 5)");
    let _ = eval_err("(comparator-ordering-predicate (cons 1 2))");
}

// =============================================================================
// srfi-189-symbol-define.test.ts (behavior half)
// =============================================================================

#[test]
fn srfi189_maybe_and_either_full_api() {
    assert_eq!(eval_str("(just? (just 42))"), "#t");
    assert_eq!(eval_str("(nothing? (just 42))"), "#f");
    assert_eq!(eval_str("(nothing? (nothing))"), "#t");
    assert_eq!(eval_str("(just? (nothing))"), "#f");
    assert_eq!(eval_str("(maybe? (just 1))"), "#t");
    assert_eq!(eval_str("(maybe? (nothing))"), "#t");
    assert_eq!(eval_str(r#"(maybe? "not-a-maybe")"#), "#f");

    assert_eq!(eval_str("(left? (left 'err))"), "#t");
    assert_eq!(eval_str("(right? (right 42))"), "#t");
    assert_eq!(eval_str("(right? (left 'err))"), "#f");
    assert_eq!(eval_str("(either? (left 'err))"), "#t");
    assert_eq!(eval_str("(either? (right 1))"), "#t");
    assert_eq!(eval_str("(either? 42)"), "#f");

    assert_eq!(eval_str("(maybe-ref (just 7))"), "7");
    assert_eq!(eval_str("(maybe-ref (nothing) (lambda () 'fallback))"), "fallback");
    assert_err_contains_any("(maybe-ref (nothing))", &["maybe-ref: nothing"]);
    assert_eq!(eval_str("(maybe-ref/default (just 1) 99)"), "1");
    assert_eq!(eval_str("(maybe-ref/default (nothing) 99)"), "99");
    assert_eq!(eval_str("(maybe-ref (maybe-bind (just 1) (lambda (x) (just (+ x 1)))))"), "2");
    assert_eq!(eval_str("(nothing? (maybe-bind (nothing) (lambda (x) (just x))))"), "#t");
    assert_eq!(eval_str("(maybe-ref (maybe-map (lambda (x) (* x 2)) (just 5)))"), "10");
    assert_eq!(eval_str("(nothing? (maybe-map (lambda (x) (* x 2)) (nothing)))"), "#t");
    assert_eq!(eval_str("(maybe->list (just 5))"), "(5)");
    assert_eq!(eval_str("(maybe->list (nothing))"), "()");
    assert_eq!(eval_str("(nothing? (list->maybe '()))"), "#t");
    assert_eq!(eval_str("(maybe-ref (list->maybe '(9 10)))"), "9");
    assert_eq!(eval_str("(right? (maybe->either (just 1) 'no-just))"), "#t");
    assert_eq!(eval_str("(left? (maybe->either (nothing) 'no-just))"), "#t");
    assert_eq!(
        eval_str("(either-ref/default (maybe->either (nothing) 'no-just) 'unused)"),
        "unused"
    );

    assert_eq!(eval_str("(either-ref (right 7))"), "7");
    assert_eq!(eval_str("(either-ref (left 'boom) (lambda (v) v))"), "boom");
    assert_err_contains_any("(either-ref (left 'boom))", &["either-ref: left"]);
    assert_eq!(eval_str("(either-ref/default (right 1) 99)"), "1");
    assert_eq!(eval_str("(either-ref/default (left 'boom) 99)"), "99");
    assert_eq!(
        eval_str("(either-ref (either-bind (right 1) (lambda (x) (right (+ x 1)))))"),
        "2"
    );
    assert_eq!(
        eval_str("(left? (either-bind (left 'boom) (lambda (x) (right x))))"),
        "#t"
    );
    assert_eq!(eval_str("(either-ref (either-map (lambda (x) (* x 2)) (right 5)))"), "10");
    assert_eq!(eval_str("(left? (either-map (lambda (x) (* x 2)) (left 'boom)))"), "#t");
    assert_eq!(eval_str("(either->list (right 5))"), "(5)");
    assert_eq!(eval_str("(either->list (left 'boom))"), "()");
    assert_eq!(eval_str("(right? (either-swap (left 'x)))"), "#t");
    assert_eq!(eval_str("(left? (either-swap (right 1)))"), "#t");
    assert_err_contains_any(r#"(either-swap "not-an-either")"#, &["either-swap: not an either", "expected an either"]);

    assert_err_contains_any(
        "(with-exception-handler (lambda (exn) 'caught-by-handler) (lambda () (maybe-ref (nothing))))",
        &[
            "exception handler returned for non-continuable exception",
            "exception handler returned from non-continuable raise",
        ],
    );
    assert_eq!(eval_str("(guard (exn (#t 'caught)) (either-swap 42))"), "caught");
    assert_eq!(eval_str("(car (maybe->list (just 5)))"), "5");
    assert_eq!(eval_str("(null? (maybe->list (nothing)))"), "#t");

    let _ = eval_err(r#"(maybe-bind (just 1) "not-a-procedure")"#);
    let _ = eval_err(r#"(either-map "not-a-procedure" (right 1))"#);
}

// =============================================================================
// srfi-235-symbol-define.test.ts (behavior half)
// =============================================================================

#[test]
fn srfi235_combinators() {
    assert_eq!(eval_str("((complement not) #t)"), "#t");
    assert_eq!(eval_str("((complement not) #f)"), "#f");
    assert_eq!(eval_str("((constantly 42) 1 2 3)"), "42");
    assert_eq!(eval_str("(always 7 8 9)"), "#t");
    assert_eq!(eval_str("(never 7 8 9)"), "#f");
    assert_eq!(
        eval_str("(define (add3 a b c) (+ a b c)) (list (curry add3 1 2 3) (((curry add3 1) 2) 3) ((curry add3 1 2) 3))"),
        "(6 6 6)"
    );
    assert_eq!(
        eval_str("(define (add2 a b) (+ a b)) (define add-five (curry add2 5)) (list (add-five 1) (add-five 100))"),
        "(6 105)"
    );
    let _ = eval_err(r#"(complement "not-a-procedure")"#);
    let _ = eval_err("(curry 5)");
}

// =============================================================================
// srfi-26-symbol-define.test.ts (behavior half)
// =============================================================================

#[test]
fn srfi26_cut_and_cute() {
    assert_eq!(eval_str("((cut cons <> 1) 0)"), "(0 . 1)");
    assert_eq!(eval_str("((cut list 1 <> 3) 2)"), "(1 2 3)");
    assert_eq!(eval_str("((cut list <...>) 1 2 3)"), "(1 2 3)");
    assert_eq!(eval_str("((cut list <> <...>) 1 2 3)"), "(1 2 3)");
    assert_eq!(eval_str("((cute cons <> 1) 0)"), "(0 . 1)");
    assert_eq!(eval_str(r#"((cut list 5 "x"))"#), r#"(5 "x")"#);
}

// =============================================================================
// srfi-43-symbol-define.test.ts (behavior half)
// =============================================================================

#[test]
fn srfi43_vector_ops_and_binary_search() {
    let kons = "(lambda (acc elt) (cons elt acc))";
    assert_eq!(eval_str(&format!("(vector-fold {kons} '() #(1 2 3))")), "(3 2 1)");
    assert_eq!(
        eval_str(&format!("(vector-fold-right {kons} '() #(1 2 3))")),
        "(1 2 3)"
    );
    assert_eq!(eval_str("(vector-count even? #(1 2 3 4 5))"), "2");
    assert_eq!(eval_str("(vector-index odd? #(2 4 5 6))"), "2");
    assert_eq!(eval_str("(vector-index odd? #(2 4 6))"), "#f");
    assert_eq!(eval_str("(vector-empty? #())"), "#t");
    assert_eq!(eval_str("(vector-empty? #(1))"), "#f");
    assert_eq!(eval_str("(vector-any even? #(1 3 4))"), "#t");
    assert_eq!(eval_str("(vector-any even? #(1 3 5))"), "#f");
    assert_eq!(eval_str("(vector-every even? #(2 4 6))"), "#t");
    assert_eq!(eval_str("(vector-every even? #(2 4 5))"), "#f");
    assert_eq!(eval_str("(vector-every even? #())"), "#t");

    let sorted = "#(1 3 5 7 9 11)";
    let cmp = "(lambda (elt v) (- elt v))";
    assert_eq!(eval_str(&format!("(vector-binary-search {sorted} 7 {cmp})")), "3");
    assert_eq!(eval_str(&format!("(vector-binary-search {sorted} 8 {cmp})")), "#f");
    assert_eq!(eval_str(&format!("(vector-binary-search {sorted} 1 {cmp})")), "0");
    assert_eq!(eval_str(&format!("(vector-binary-search {sorted} 11 {cmp})")), "5");

    let _ = eval_err(r#"(vector-count "not-a-procedure" #(1 2 3))"#);
    let _ = eval_err(r#"(vector-fold cons (list) "not-a-vector")"#);
    let _ = eval_err(r#"(vector-binary-search #(1 2 3) 2 "not-a-procedure")"#);
}

// =============================================================================
// srfi-8-symbol-define.test.ts (door behavior half)
// =============================================================================

#[test]
fn srfi8_receive_is_purity_door() {
    assert_purity_door("(receive 1 2)");
    assert_err_contains_any(
        "(receive 1 2)",
        &["multiple-value returns are omitted", "continuation arity", "not available", "prohibited"],
    );
}
