#![forbid(unsafe_code)]

mod common;

use arrival_sugarcoat::{normalize_polyglot, print_scheme};
use arrival_syntax::parse_sexprs;
use common::{ast_eq, read_all, render, scheme_to_sugarcoat_raw};

fn norm(src: &str) -> String {
    let forms = parse_sexprs(src).unwrap_or_else(|e| panic!("parse_sexprs failed for {src:?}: {e}"));
    normalize_polyglot(&forms)
        .iter()
        .map(print_scheme)
        .collect::<Vec<_>>()
        .join("\n")
}

fn roundtrip(src: &str) -> String {
    read_all(&scheme_to_sugarcoat_raw(src))
}

#[test]
fn bindings_bg2b_per_element_racket() {
    let cases = [
        ("let*", "(let* ([a 1] [b 2]) (+ a b))", "(let* ((a 1) (b 2)) (+ a b))"),
        ("let", "(let ([a 1]) a)", "(let ((a 1)) a)"),
        (
            "letrec",
            "(letrec ([f (lambda () 1)]) (f))",
            "(letrec ((f (lambda () 1))) (f))",
        ),
        (
            "letrec*",
            "(letrec* ([a 1] [b (+ a 1)]) b)",
            "(letrec* ((a 1) (b (+ a 1))) b)",
        ),
        ("named let", "(let loop ([i 0]) i)", "(let loop ((i 0)) i)"),
        (
            "do steps",
            "(do ([i 0 (+ i 1)]) (= i 3) i)",
            "(do ((i 0 (+ i 1))) (= i 3) i)",
        ),
    ];
    for (name, poly, image) in cases {
        assert!(ast_eq(&norm(poly), image), "{name}: norm mismatch for {poly}");
        assert!(
            ast_eq(&roundtrip(poly), image),
            "{name}: roundtrip mismatch for {poly}"
        );
        assert!(
            ast_eq(&roundtrip(image), image),
            "{name}: image not stable for {image}"
        );
    }
}

#[test]
fn bindings_bg2a_whole_list_clojure() {
    let cases = [
        ("let", "(let [a 1 b 2] (+ a b))", "(let ((a 1) (b 2)) (+ a b))"),
        (
            "let*",
            "(let* [a 1 b 2] (+ a b))",
            "(let* ((a 1) (b 2)) (+ a b))",
        ),
        ("named let", "(let loop [i 0] i)", "(let loop ((i 0)) i)"),
        ("letrec", "(letrec [f 1] f)", "(letrec ((f 1)) f)"),
    ];
    for (name, poly, image) in cases {
        assert!(ast_eq(&norm(poly), image), "{name}: norm mismatch for {poly}");
        assert!(
            ast_eq(&roundtrip(poly), image),
            "{name}: roundtrip mismatch for {poly}"
        );
    }

    let sugar = scheme_to_sugarcoat_raw("(let [a 1 b 2] (+ a b))");
    assert!(sugar.contains("a"), "expected a in {sugar:?}");
    assert!(sugar.contains("b"), "expected b in {sugar:?}");
    assert!(
        !sugar.contains("[a 1 b 2]"),
        "expected brackets lowered in {sugar:?}"
    );
}

#[test]
fn bindings_bg2c_mixed_paren_and_bracket_pairs() {
    let poly = "(let ([a 1] (b 2)) (+ a b))";
    let image = "(let ((a 1) (b 2)) (+ a b))";
    assert!(ast_eq(&norm(poly), image));
    assert!(ast_eq(&roundtrip(poly), image));
}

#[test]
fn clauses_bg9_bracket_clauses_to_paren_clauses() {
    let cases = [
        (
            "cond",
            r#"(cond [(> x 1) "a"] [else "b"])"#,
            r#"(cond ((> x 1) "a") (else "b"))"#,
        ),
        (
            "case",
            r#"(case k [(1 2) "low"] [else "hi"])"#,
            r#"(case k ((1 2) "low") (else "hi"))"#,
        ),
        (
            "do test clause",
            "(do ((i 0 (+ i 1))) [(= i 3) i])",
            "(do ((i 0 (+ i 1))) ((= i 3) i))",
        ),
    ];
    for (name, poly, image) in cases {
        assert!(ast_eq(&norm(poly), image), "{name}: norm mismatch for {poly}");
        assert!(
            ast_eq(&roundtrip(poly), image),
            "{name}: roundtrip mismatch for {poly}"
        );
    }
}

#[test]
fn free_brackets_and_braces_lower_to_vector_dict_heads() {
    let cases = [
        ("[1 2 3]", "(vector 1 2 3)"),
        ("[]", "(vector)"),
        ("{:a 1 :b 2}", "(dict :a 1 :b 2)"),
        ("{}", "(dict)"),
        ("[{:form 'notify}]", "(vector (dict :form (quote notify)))"),
        ("{a + b}", "(+ a b)"),
        ("{flight_number: 1}", "(dict :flight_number 1)"),
    ];
    for (poly, image) in cases {
        assert!(ast_eq(&norm(poly), image), "norm mismatch for {poly}");
        assert!(
            ast_eq(&roundtrip(poly), image),
            "roundtrip mismatch for {poly}"
        );
    }

    assert!(ast_eq(&norm("(list 1 2)"), "(list 1 2)"));
    assert!(ast_eq(&norm("(dict :a 1)"), "(dict :a 1)"));
    assert!(ast_eq(&norm("(vector 1 2 3)"), "(vector 1 2 3)"));

    assert_eq!(render("(vector 1 2 3)"), "[1 2 3]");
    assert_eq!(render("(list 1 2 3)"), "(list 1 2 3)");
}

#[test]
fn mode_override_vector_of_dict_intent() {
    let scheme = r#"(vector (dict :form (quote notify) :level (quote error) :message "hi"))"#;
    let once = render(scheme);
    assert!(once.starts_with("[{"), "got:\n{once}");
    let twice = render(&once);
    assert!(!twice.starts_with("({:form"), "got:\n{twice}");
    assert!(ast_eq(&roundtrip(&once), scheme));
    assert!(ast_eq(&roundtrip(&twice), scheme));

    let sweet = r#"[{:form 'notify :level 'error :message "hi"}]"#;
    assert!(ast_eq(&norm(sweet), scheme));
    assert!(ast_eq(&roundtrip(sweet), scheme));
}
