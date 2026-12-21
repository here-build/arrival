#![forbid(unsafe_code)]

mod common;

use arrival_sugarcoat::{print_scheme, read_sugarcoat};
use arrival_syntax::parse_sexprs;
use common::{ast_eq, canon, read1, render, roundtrip};

fn is_infix_door_msg(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("infix operator") || lower.contains("ambiguous") || lower.contains("broken")
}

#[test]
fn dict_empty_and_even_pairs_vs_nexpr() {
    assert_eq!(read1("{}"), "(dict)");
    assert_eq!(render("(dict)"), "{}");

    assert_eq!(read1("{:a 1 :b 2}"), "(dict :a 1 :b 2)");
    assert_eq!(read1(r#"{name: "Ada" age: 36}"#), r#"(dict :name "Ada" :age 36)"#);
    assert_eq!(render("(dict :a 1 :b 2)"), "{:a 1 :b 2}");

    // n-expr wins on odd op alternation
    assert_eq!(read1("{a + b}"), "(+ a b)");
    assert_eq!(read1("{a and b}"), "(and a b)");
    assert_eq!(
        read1("{a == b or c == d}"),
        "(or (equal? a b) (equal? c d))"
    );
    assert_eq!(render("(+ a b)"), "{a + b}");

    // single-form curly unwraps (SRFI-105)
    assert_eq!(read1("{x}"), "x");
    assert_eq!(read1("{(f x)}"), "(f x)");

    // nested dict inside n-expr
    assert_eq!(read1("{d == {:a 1}}"), "(equal? d (dict :a 1))");
}

#[test]
fn broken_infix_is_a_door_not_a_silent_dict() {
    for bad in ["{a + b c}", "{a b c}"] {
        let err = read_sugarcoat(bad).expect_err(&format!("expected error for {bad}"));
        let msg = err.to_string();
        assert!(
            is_infix_door_msg(&msg),
            "unexpected error for {bad}: {msg}"
        );
    }
}

#[test]
fn roundtrip_dict_and_mixed_forms() {
    for s in [
        "(dict)",
        "(dict :a 1)",
        "(dict :a 1 :b 2)",
        "(equal? d (dict :k v))",
        "(and p (dict :ok #t))",
    ] {
        assert_eq!(roundtrip(s), canon(s), "round-trip {s}");
    }
}

#[test]
fn legacy_dict_block_form_still_reads() {
    let got = read_sugarcoat("dict\n  a: 1\n  b: 2").expect("read dict block");
    assert_eq!(got.len(), 1);
    assert!(ast_eq(&print_scheme(&got[0]), "(dict :a 1 :b 2)"));
}

#[test]
fn vector_freestanding_vs_tight_subscript() {
    assert_eq!(read1("[]"), "(vector)");
    assert_eq!(read1("[1 2 3]"), "(vector 1 2 3)");
    assert_eq!(read1("[:a :b]"), "(vector :a :b)");

    assert_eq!(render("(vector)"), "[]");
    assert_eq!(render("(vector 1 2 3)"), "[1 2 3]");

    // lists stay prefix — [] is not a list
    assert_eq!(render("(list)"), "(list)");
    assert_eq!(render("(list 1 2 3)"), "(list 1 2 3)");
    assert_ne!(read1("[1 2 3]"), "(list 1 2 3)");

    // tight subscript still peels
    assert_eq!(read1("xs[0]"), "(car xs)");
    assert_eq!(read1("f[:verdict]"), "(:verdict f)");
    assert_eq!(render("(car xs)"), "xs[0]");

    // vector as an argument is free, not a subscript
    assert_eq!(read1("(f [1 2])"), "(f (vector 1 2))");
    assert_eq!(render("(f (vector 1 2))"), "(f [1 2])");

    // vector of dicts
    assert_eq!(read1("[{:a 1} {:b 2}]"), "(vector (dict :a 1) (dict :b 2))");
    assert_eq!(render("(vector (dict :a 1) (dict :b 2))"), "[{:a 1} {:b 2}]");

    for s in [
        "(vector)",
        "(vector 1 2 3)",
        "(vector (dict :a 1))",
        "(map f (vector 1 2))",
    ] {
        assert_eq!(roundtrip(s), canon(s), "round-trip {s}");
    }
}

#[test]
fn dedicated_surface_outranks_peel() {
    assert_eq!(
        render(r#"(compile-skill (vector (dict :path "SKILL.md" :content markdown)))"#),
        r#"(compile-skill [{:path "SKILL.md" :content markdown}])"#
    );
    assert_eq!(render("(g (vector x))"), "(g [x])");
    assert_eq!(render("(vector (f x))"), "[(f x)]");
    assert_eq!(render("(map f (vector 1 2))"), "[1 2].map(f)");
    assert_eq!(render("(list 1 2 3)"), "(list 1 2 3)");
    assert_eq!(render("(compile-skill (list x))"), "(compile-skill (list x))");
    assert_eq!(render("(foo (str x))"), "(foo (str x))");
}

#[test]
fn r7rs_constant_vector_datum_parse_sexprs_vs_sugarcoat_read() {
    let parsed: Vec<String> = parse_sexprs("#(1 2 3)")
        .expect("parse #(1 2 3)")
        .iter()
        .map(print_scheme)
        .collect();
    assert_eq!(parsed, vec!["#(1 2 3)"]);

    let sugar: Vec<String> = read_sugarcoat("#(1 2 3)")
        .expect("read_sugarcoat #(1 2 3)")
        .iter()
        .map(print_scheme)
        .collect();
    assert_eq!(sugar, vec!["(# (1 2 3))"]);

    assert_eq!(render("(vector 1 2 3)"), "[1 2 3]");
}
