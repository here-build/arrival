#![forbid(unsafe_code)]

mod common;

use arrival_sugarcoat::{align_sugarcoat_scheme, scheme_to_sugarcoat};
use common::{utf16_byte_index, utf16_offset_of, utf16_slice};

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '_' | '-'
                | '!'
                | '$'
                | '%'
                | '&'
                | '*'
                | '+'
                | '.'
                | '/'
                | '<'
                | '='
                | '>'
                | '?'
                | '@'
                | '^'
                | '~'
        )
}

fn scheme_token_at(sugarcoat: &str, needle: &str) -> Option<String> {
    let a = align_sugarcoat_scheme(sugarcoat).ok()?;
    let pos = utf16_offset_of(sugarcoat, needle);
    let s_pos = a.to_scheme(pos)?;
    let byte_idx = utf16_byte_index(&a.scheme, s_pos);
    let tail = &a.scheme[byte_idx..];
    let tok: String = tail.chars().take_while(|&c| is_ident_char(c)).collect();
    if tok.is_empty() {
        tail.chars().next().map(|c| c.to_string())
    } else {
        Some(tok)
    }
}

#[test]
fn derives_canonical_scheme_from_sugarcoat_buffer() {
    let sugarcoat = scheme_to_sugarcoat("(define (double n) (* n 2))").unwrap();
    let a = align_sugarcoat_scheme(&sugarcoat).unwrap();
    assert!(a.scheme.contains("(define (double n)"));
    assert!(a.scheme.contains("(* n 2)"));
}

#[test]
fn maps_positions_through_exact_atom_pairs_offset_precise() {
    let sugarcoat = scheme_to_sugarcoat("(define (double n) (* n 2))").unwrap();
    assert_eq!(
        scheme_token_at(&sugarcoat, "double").as_deref(),
        Some("double")
    );
    // Mid-atom: position on 'u' of double still lands inside the Scheme atom.
    let a = align_sugarcoat_scheme(&sugarcoat).unwrap();
    let pos = utf16_offset_of(&sugarcoat, "double") + 2;
    let s_pos = a.to_scheme(pos).expect("exact mid-atom match");
    assert_eq!(utf16_slice(&a.scheme, s_pos - 2, 6), "double");
}

#[test]
fn maps_atoms_inside_curly_infix_back_to_prefix_form() {
    let sugarcoat = scheme_to_sugarcoat("(define (dec n) (- n 1))").unwrap();
    assert!(sugarcoat.contains("{n - 1}"));
    assert_eq!(scheme_token_at(&sugarcoat, "n -").as_deref(), Some("n"));
}

#[test]
fn declines_positions_on_sugar_infix_glyph() {
    let sugarcoat = scheme_to_sugarcoat("(define (eq-check a b) (equal? a b))").unwrap();
    assert!(sugarcoat.contains("=="));
    let a = align_sugarcoat_scheme(&sugarcoat).unwrap();
    assert_eq!(a.to_scheme(utf16_offset_of(&sugarcoat, "==")), None);
}

#[test]
fn lifts_scheme_span_inside_sugar_to_enclosing_paired_node() {
    let sugarcoat = scheme_to_sugarcoat("(define (eq-check a b) (equal? a b))").unwrap();
    let a = align_sugarcoat_scheme(&sugarcoat).unwrap();
    let eq_pos = utf16_offset_of(&a.scheme, "equal?");
    let span = a.to_sugarcoat(eq_pos, 6).expect("lifted span");
    let lifted = utf16_slice(&sugarcoat, span.start, span.length);
    assert!(lifted.contains("=="), "got: {lifted:?}");
}

#[test]
fn round_trips_spans_through_elided_let_bindings() {
    let scheme = "(define (f xs) (let ((head (car xs)) (rest (cdr xs))) (cons head rest)))";
    let sugarcoat = scheme_to_sugarcoat(scheme).unwrap();
    assert!(!sugarcoat.contains("(("));
    let a = align_sugarcoat_scheme(&sugarcoat).unwrap();
    let s_pos = a.to_scheme(utf16_offset_of(&sugarcoat, "head")).unwrap();
    assert_eq!(utf16_slice(&a.scheme, s_pos, 4), "head");

    let r_pos = utf16_offset_of(&a.scheme, "rest");
    let span = a.to_sugarcoat(r_pos, 4).unwrap();
    assert_eq!(utf16_slice(&sugarcoat, span.start, span.length), "rest");
}

#[test]
fn maps_string_literals_including_quotes() {
    let sugarcoat = scheme_to_sugarcoat(r#"(define greeting (list "hello" name))"#).unwrap();
    let a = align_sugarcoat_scheme(&sugarcoat).unwrap();
    let q_pos = utf16_offset_of(&sugarcoat, r#""hello""#);
    let s_pos = a.to_scheme(q_pos + 1).expect("inside string literal");
    assert_eq!(utf16_slice(&a.scheme, s_pos - 1, 7), r#""hello""#);
}

#[test]
fn returns_err_on_mid_edit_unparseable_buffer() {
    assert!(align_sugarcoat_scheme("define (f x\n  {x +").is_err());
}

#[test]
fn survives_sugarcoat_only_edits() {
    let sugarcoat = "define (triple n)\n  {n * 3}";
    let a = align_sugarcoat_scheme(sugarcoat).unwrap();
    assert_eq!(a.scheme, "(define (triple n) (* n 3))");
    let s_pos = a.to_scheme(utf16_offset_of(sugarcoat, "triple")).unwrap();
    assert_eq!(utf16_slice(&a.scheme, s_pos, 6), "triple");
}
