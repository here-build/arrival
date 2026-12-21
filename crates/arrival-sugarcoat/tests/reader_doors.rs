#![forbid(unsafe_code)]

use arrival_sugarcoat::read_sugarcoat;

#[test]
fn curly_close_check_unknown_infix_operator_is_named() {
    let err = read_sugarcoat("{a ?? b}").expect_err("expected syntax error");
    let msg = err.to_string();
    assert!(
        msg.contains("expected '}' or an infix operator, got '??'"),
        "unexpected error: {msg}"
    );
    assert!(
        msg.contains("operators: "),
        "expected operator vocabulary in error: {msg}"
    );
}

#[test]
fn curly_unbalanced_brace_still_says_unbalanced() {
    let err = read_sugarcoat("{a + b").expect_err("expected syntax error");
    let msg = err.to_string();
    assert!(msg.contains("unbalanced {"), "unexpected error: {msg}");
}

#[test]
fn trailing_lambda_indentation_forms_teach_code_context_rule() {
    let src = "rows.map{(r) => dict\n  id: r[:id]\n  label: r[:label]}";
    let err = read_sugarcoat(src).expect_err("expected syntax error");
    let msg = err.to_string();
    assert!(msg.contains("trailing-lambda body"), "unexpected error: {msg}");
    assert!(
        msg.contains("indentation forms don't group inside braces"),
        "unexpected error: {msg}"
    );
    assert!(msg.contains("delimited"), "unexpected error: {msg}");
}

#[test]
fn trailing_lambda_unknown_operator_names_operator() {
    let err = read_sugarcoat("xs.map{ it ?? fallback }").expect_err("expected syntax error");
    let msg = err.to_string();
    assert!(msg.contains("got '??'"), "unexpected error: {msg}");
    assert!(
        msg.contains("trailing-lambda body"),
        "unexpected error: {msg}"
    );
}
