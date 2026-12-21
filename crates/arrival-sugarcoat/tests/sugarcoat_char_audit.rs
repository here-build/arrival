#![forbid(unsafe_code)]

use arrival_sugarcoat::{align_sugarcoat_scheme, scheme_to_sugarcoat, sugarcoat_to_scheme};

#[test]
fn char_literal_ordinary_string_and_letter() {
    let src = r#"(list "a" #\a)"#;
    let sweet = scheme_to_sugarcoat(src).unwrap();
    assert!(sugarcoat_to_scheme(&sweet, Some("")).unwrap().contains(r"#\a"));
}

#[test]
fn char_literal_semicolon_not_stripped_as_comment() {
    let src = r#"(list #\; "ok")"#;
    let sweet = scheme_to_sugarcoat(src).unwrap();
    let back = sugarcoat_to_scheme(&sweet, Some("")).unwrap();
    assert!(back.contains(r"#\;"), "got: {back}");
}

#[test]
fn char_literal_quote_does_not_corrupt_string_scanning() {
    let src = r#"(list #\" "ok")"#;
    let sweet = scheme_to_sugarcoat(src).unwrap();
    let back = sugarcoat_to_scheme(&sweet, Some("")).unwrap();
    assert!(back.contains(r#"#\""#), "got: {back}");
    assert!(back.contains(r#""ok""#), "got: {back}");
}

#[test]
fn char_literal_lparen_does_not_corrupt_bracket_depth() {
    let src = r#"(list #\( "ok")"#;
    let sweet = scheme_to_sugarcoat(src).unwrap();
    let back = sugarcoat_to_scheme(&sweet, Some("")).unwrap();
    assert!(back.contains(r"#\("), "got: {back}");
}

#[test]
fn pure_r7rs_define_preserves_comments_on_roundtrip() {
    let prev = "; keep comment\n(define x 1)";
    let sweet = scheme_to_sugarcoat(prev).unwrap();
    assert_eq!(sugarcoat_to_scheme(&sweet, Some(prev)).unwrap(), prev);
}

#[test]
fn r7rs_cond_arrow_and_string_arrow_do_not_misroute_into_sugar_reader() {
    let sweet = scheme_to_sugarcoat(r#"(define s (list "a => b" '|foo bar|))"#).unwrap();
    assert!(sweet.contains("|foo bar|"), "got: {sweet}");

    let with_block = "#| block |#\n; keep me\n(cond ((assv 'a xs) => cdr))";
    let rendered = scheme_to_sugarcoat(with_block).unwrap();
    assert_eq!(
        sugarcoat_to_scheme(&rendered, Some(with_block)).unwrap(),
        with_block
    );
}

#[test]
fn quoted_key_double_colon_and_case_datum_keep_scheme_parity() {
    let qk = sugarcoat_to_scheme(r#"{"a": 1}"#, Some("")).unwrap();
    assert!(!qk.contains(r#"(: "a" 1)"#), "got: {qk}");

    let dc = sugarcoat_to_scheme("{a:: 1}", Some("")).unwrap();
    assert!(!dc.contains(":a:"), "got: {dc}");

    let case_out = sugarcoat_to_scheme(r#"(case x ((let a) "hit"))"#, Some("")).unwrap();
    assert!(case_out.contains("(let a)"), "got: {case_out}");
}

#[test]
fn incremental_splice_handles_dict_datum_comment_and_at_paren() {
    let prev = "{:a 1}\n#; (skipped)\n(define keep 2)";
    let updated = sugarcoat_to_scheme("{:a 1}\ndefine keep 3", Some(prev)).unwrap();
    assert!(updated.contains("{:a 1}"), "got:\n{updated}");
    assert!(updated.contains("#; (skipped)"), "got:\n{updated}");

    let at_balanced = sugarcoat_to_scheme("@head{prose with (}\n(define x 1)", Some("")).unwrap();
    assert!(at_balanced.contains("(define x 1)"), "got:\n{at_balanced}");
}

#[test]
fn align_must_not_match_exact_length_on_normalized_hash_keyword() {
    let aligned = align_sugarcoat_scheme("(take #:limit 5)").unwrap();
    let bad = aligned.pairs.iter().find(|p| {
        p.exact && p.sugarcoat_end - p.sugarcoat_start != p.scheme_end - p.scheme_start
    });
    assert_eq!(bad, None, "unexpected mismatched exact pair: {bad:?}");
}
