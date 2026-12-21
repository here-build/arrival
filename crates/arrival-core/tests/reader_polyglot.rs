//! Polyglot reader tests ported from:
//! - `packages/arrival/src/reader/__tests__/polyglot/reader-baseline.spec.ts`
//! - `packages/arrival/src/reader/__tests__/polyglot/vector-bracket.spec.ts`
//! - `packages/arrival/src/reader/__tests__/polyglot/vector-hash.spec.ts`
//! - `packages/arrival/src/reader/__tests__/polyglot/curly-braces.spec.ts`
//! - `packages/arrival/src/reader/__tests__/polyglot/macro-special-brackets.spec.ts`
//! - `packages/arrival/src/reader/__tests__/polyglot/cond-case-do-bracket-clause.test.ts` (read/AST shapes)
//! - `packages/arrival/src/reader/__tests__/polyglot/let-bracket-binding-door.test.ts` (read/AST shapes)
//! - `packages/arrival/src/reader/__tests__/polyglot/member-accessor.spec.ts` (read/AST shapes)
//!
//! Full evaluation cases (`evalJson` / `exec`) belong to Layer 2 (`arrival-eval`/`arrival-stdlib`).

mod common;

use arrival_core::{ValueFlags, ValueKind};
use common::{read_ast, read_err, read_one};

// ---------------------------------------------------------------------------
// reader-baseline.spec.ts
// ---------------------------------------------------------------------------

#[test]
fn reader_baseline_specials_outside_literals() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "y_unquote_outside_literal_untouched",
            "`(a ,b)",
            "(quasiquote (a (unquote b)))",
        ),
        (
            "y_dotted_pair_outside_literals_unaffected",
            "(a . b)",
            "(a . b)",
        ),
        (
            "i_comma_is_delimiter_outside_literals",
            "(f 1, 2)",
            "(f 1 (unquote 2))",
        ),
    ];
    for (name, input, expected) in cases {
        assert_eq!(read_ast(input).unwrap(), *expected, "case: {name}");
    }
}

// ---------------------------------------------------------------------------
// vector-bracket.spec.ts
// ---------------------------------------------------------------------------

#[test]
fn vector_bracket_read_cases() {
    let cases: &[(&str, &str, &str)] = &[
        ("y_vector_basic", "[a b]", "[a b]"),
        ("y_vector_empty", "[]", "[]"),
        (
            "y_vector_elements_are_forms",
            "[1 (+ 1 1) 3]",
            "[1 (+ 1 1) 3]",
        ),
        ("y_vector_nested_dict", "[{:a 1}]", "[{:a 1}]"),
        ("y_vector_comma_separators", "[1, 2, 3]", "[1 2 3]"),
        ("y_vector_trailing_comma", "[1, 2,]", "[1 2]"),
        ("y_vector_separator_absorbs_one_comma", "[a ,b]", "[a b]"),
        (
            "y_vector_second_comma_is_unquote",
            "[a ,,b]",
            "[a (unquote b)]",
        ),
        (
            "y_vector_leading_comma_is_unquote",
            "[,a]",
            "[(unquote a)]",
        ),
        (
            "y_vector_unquote_splicing_never_separator",
            "[1 ,@xs]",
            "[1 (unquote-splicing xs)]",
        ),
        ("y_quote_vector_stays_data", "'[a b]", "(quote [a b])"),
        ("y_bracket_pair_reads_as_vector", "[a 1]", "[a 1]"),
    ];
    for (name, input, expected) in cases {
        assert_eq!(read_ast(input).unwrap(), *expected, "case: {name}");
    }
}

#[test]
fn vector_bracket_doors() {
    assert!(read_err("[a . b]").message().contains('.'));
    let _ = read_err("[1 2");
    let _ = read_err("]");
    let _ = read_err("(a]");
    let _ = read_err("[a)");
}

// ---------------------------------------------------------------------------
// vector-hash.spec.ts
// ---------------------------------------------------------------------------

#[test]
fn vector_hash_read_and_doors() {
    assert_eq!(read_ast("#(a b)").unwrap(), "#(a b)");
    assert_eq!(read_ast("(let #(a 1) a)").unwrap(), "(let #(a 1) a)");

    let _ = read_err("#(a . b)");
    let _ = read_err("#u8(1 . 2)");
}

// ---------------------------------------------------------------------------
// curly-braces.spec.ts
// ---------------------------------------------------------------------------

#[test]
fn curly_braces_read_cases() {
    let cases: &[(&str, &str, &str)] = &[
        ("y_vector_nested_dict", "[{:a 1}]", "[{:a 1}]"),
        ("y_dict_keyword_keys", "{:a 1 :b 2}", "{:a 1 :b 2}"),
        ("y_dict_empty", "{}", "{}"),
        ("y_dict_comma_separated", "{:a 1, :b 2}", "{:a 1 :b 2}"),
        ("y_dict_trailing_comma", "{:a 1,}", "{:a 1}"),
        ("y_dict_string_key", r#"{"a" 1}"#, r#"{"a" 1}"#),
        ("y_dict_mixed_keys", r#"{:a 1 "b" 2}"#, r#"{:a 1 "b" 2}"#),
        (
            "y_dict_odd_boundary_comma_is_unquote",
            "{:a ,x}",
            "{:a (unquote x)}",
        ),
        (
            "y_dict_unquote_key_after_separator",
            "{:a 1,,k v}",
            "{:a 1 (unquote k) v}",
        ),
        (
            "y_dict_canonical_mixed_comma_roles",
            "{:a ,quoted,,anotherQuoted ,quotedValue}",
            "{:a (unquote quoted) (unquote anotherQuoted) (unquote quotedValue)}",
        ),
        (
            "y_quote_dict_stays_data",
            "'{:a (f x)}",
            "(quote {:a (f x)})",
        ),
        (
            "y_dict_value_vector_nested",
            "{:a [1 2]}",
            "{:a [1 2]}",
        ),
        (
            "y_dict_suffix_key_flip",
            r#"{flight_number: "X"}"#,
            r#"{:flight_number "X"}"#,
        ),
        (
            "y_dict_suffix_mixed_with_prefix",
            "{:a 1 b: 2}",
            "{:a 1 :b 2}",
        ),
        (
            "y_dict_suffix_nested_in_vector_airline",
            r#"[{flight_number: "HAT136", date: "2024-05-20"}]"#,
            r#"[{:flight_number "HAT136" :date "2024-05-20"}]"#,
        ),
        (
            "y_quote_dict_suffix_key_flips_too",
            "'{a: 1}",
            "(quote {:a 1})",
        ),
        (
            "y_dict_string_key_json_colon",
            r#"{"a": 1}"#,
            r#"{"a" 1}"#,
        ),
        (
            "y_dict_glued_string_colon",
            r#"{"a":1}"#,
            r#"{"a" 1}"#,
        ),
    ];
    for (name, input, expected) in cases {
        assert_eq!(read_ast(input).unwrap(), *expected, "case: {name}");
    }
}

#[test]
fn curly_braces_read_doors() {
    for src in [
        "{:a}",
        "{:a 1 :b}",
        "{1 2}",
        "{a 1}",
        "{a:: 1}",
        "{a:1}",
        "{:a 1 :a 2}",
        r#"{:a 1 "a" 2}"#,
        "{:a 1 a: 2}",
        "{:a ,}",
        "{:a . 1}",
        "{:a 1",
        "}",
    ] {
        let _ = read_err(src);
    }
}

// ---------------------------------------------------------------------------
// macro-special-brackets.spec.ts (all read cases)
// ---------------------------------------------------------------------------

#[test]
fn macro_special_brackets_read_cases() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "y_bracket_whole_list_reads_as_vector",
            "(let [a 1 b 2] (+ a b))",
            "(let [a 1 b 2] (+ a b))",
        ),
        (
            "y_bracket_per_element_reads_as_list_of_vectors",
            "(let* ([a 1] [b 2]) b)",
            "(let* ([a 1] [b 2]) b)",
        ),
        (
            "y_quote_let_bracket_binding_is_plain_vector",
            "(quote (let [a 1] a))",
            "(quote (let [a 1] a))",
        ),
        (
            "y_quote_reader_macro_let_bracket",
            "'(let [a 1] a)",
            "(quote (let [a 1] a))",
        ),
        (
            "y_named_let_bracket_reads",
            "(let loop [i 0] (loop))",
            "(let loop [i 0] (loop))",
        ),
        (
            "y_mixed_paren_and_bracket_reads",
            "(let ([a 1] (b 2)) x)",
            "(let ([a 1] (b 2)) x)",
        ),
        (
            "y_do_bracket_step_reads",
            "(do ([i 0 (+ i 1)]) (= i 3) i)",
            "(do ([i 0 (+ i 1)]) (= i 3) i)",
        ),
        (
            "y_cond_bracket_clause_reads_as_vector",
            r#"(cond [(> x 1) "a"] [else "b"])"#,
            r#"(cond [(> x 1) "a"] [else "b"])"#,
        ),
        (
            "y_case_bracket_clause_reads_as_vector_datum_list_stays_list",
            r#"(case k [(1 2) "low"] [else "hi"])"#,
            r#"(case k [(1 2) "low"] [else "hi"])"#,
        ),
        (
            "y_do_bracket_test_clause_reads_as_vector",
            "(do ((i 0 (+ i 1))) [(= i n) acc])",
            "(do ((i 0 (+ i 1))) [(= i n) acc])",
        ),
        (
            "y_quote_cond_bracket_clause_is_plain_vector",
            "(quote (cond [#t 1]))",
            "(quote (cond [#t 1]))",
        ),
    ];
    for (name, input, expected) in cases {
        assert_eq!(read_ast(input).unwrap(), *expected, "case: {name}");
    }
}

// ---------------------------------------------------------------------------
// cond-case-do-bracket-clause.test.ts (AST shape invariants)
// ---------------------------------------------------------------------------

#[test]
fn bracket_clauses_preserve_eval_elements_vs_hash_vector_and_pair() {
    let (arena, form) = read_one(r#"(cond [(> 2 1) "a"] (#f "b") #(#t "c"))"#).unwrap();
    let (items, _) = arena.split_list(form);
    assert_eq!(arena.kind(items[1]), ValueKind::Vector);
    assert_ne!(arena.flags(items[1]) & ValueFlags::EVAL_ELEMENTS, 0);
    assert_eq!(arena.kind(items[2]), ValueKind::Pair);
    assert_eq!(arena.kind(items[3]), ValueKind::Vector);
    assert_eq!(arena.flags(items[3]) & ValueFlags::EVAL_ELEMENTS, 0);

    let (arena, case_form) = read_one(r#"(case k [(1 2) "low"] [[1 2] "bad"])"#).unwrap();
    let (c_items, _) = arena.split_list(case_form);
    let cl1 = arena.as_vector(c_items[2]).unwrap();
    assert_eq!(arena.kind(cl1[0]), ValueKind::Pair);
    let cl2 = arena.as_vector(c_items[3]).unwrap();
    assert_eq!(arena.kind(cl2[0]), ValueKind::Vector);
    assert_ne!(arena.flags(cl2[0]) & ValueFlags::EVAL_ELEMENTS, 0);
}

// ---------------------------------------------------------------------------
// let-bracket-binding-door.test.ts (AST shape invariants)
// ---------------------------------------------------------------------------

#[test]
fn let_bracket_bindings_preserve_shape_for_evaluator() {
    let (arena, form) = read_one("(let [a 1 b 2] (+ a b))").unwrap();
    let (items, _) = arena.split_list(form);
    let binds = items[1];
    assert_eq!(arena.kind(binds), ValueKind::Vector);
    assert_ne!(arena.flags(binds) & ValueFlags::EVAL_ELEMENTS, 0);
    assert_eq!(arena.as_vector(binds).unwrap().len(), 4);

    let (arena, form) = read_one("(let ([a 1] (b 2)) (+ a b))").unwrap();
    let (items, _) = arena.split_list(form);
    let (b_list, _) = arena.split_list(items[1]);
    assert_eq!(arena.kind(b_list[0]), ValueKind::Vector);
    assert_ne!(arena.flags(b_list[0]) & ValueFlags::EVAL_ELEMENTS, 0);
    assert_eq!(arena.kind(b_list[1]), ValueKind::Pair);

    let (arena, quoted) = read_one("'(let [a 1] a)").unwrap();
    let (q_items, _) = arena.split_list(quoted);
    assert_eq!(arena.symbol_name(arena.as_symbol(q_items[0]).unwrap()), "quote");
    let (inner, _) = arena.split_list(q_items[1]);
    assert_eq!(arena.kind(inner[1]), ValueKind::Vector);
    assert_eq!(
        arena.symbol_name(arena.as_symbol(arena.as_vector(inner[1]).unwrap()[0]).unwrap()),
        "a"
    );

    // #(...) constant vector in binding position is distinct from [...].
    let (arena, hform) = read_one("(let #(a 1) a)").unwrap();
    let (h_items, _) = arena.split_list(hform);
    assert_eq!(arena.kind(h_items[1]), ValueKind::Vector);
    assert_eq!(arena.flags(h_items[1]) & ValueFlags::EVAL_ELEMENTS, 0);
}

// ---------------------------------------------------------------------------
// member-accessor.spec.ts (AST shape invariants)
// ---------------------------------------------------------------------------

#[test]
fn member_accessor_read_shapes() {
    let (arena, form) = read_one("(:a {:a 1})").unwrap();
    let (items, _) = arena.split_list(form);
    assert_eq!(arena.symbol_name(arena.as_keyword(items[0]).unwrap()), "a");
    assert_eq!(arena.kind(items[1]), ValueKind::Dict);

    let (arena, form) = read_one(r#"(:x {"x" 5})"#).unwrap();
    let (items, _) = arena.split_list(form);
    assert_eq!(arena.symbol_name(arena.as_keyword(items[0]).unwrap()), "x");
    let entries = arena.as_dict(items[1]).unwrap();
    assert_eq!(arena.as_string(entries[0].0), Some("x"));

    assert_eq!(read_ast("(:a (:b {:b {:a 9}}))").unwrap(), "(:a (:b {:b {:a 9}}))");
}
