#![forbid(unsafe_code)]

mod common;

use arrival_sugarcoat::{
    PairStep, R7RS_ACCESSOR_DEPTH, ReadOpts, accessor_step_letters, decode_accessor,
    encode_accessor, print_scheme, read_sugarcoat_with_opts,
};
use common::{read1, render};

fn read_depth(sugarcoat: &str, accessor_depth: usize) -> String {
    let forms = read_sugarcoat_with_opts(sugarcoat, ReadOpts { accessor_depth })
        .unwrap_or_else(|e| panic!("read_sugarcoat_with_opts failed for {sugarcoat:?}: {e}"));
    assert_eq!(forms.len(), 1, "expected single form for {sugarcoat:?}");
    print_scheme(&forms[0])
}

#[test]
fn pair_accessor_decode_encode_roundtrip() {
    for w in [
        "car", "cdr", "cadr", "cddr", "caar", "cdar", "cadar", "caddr", "caadr", "cadadr", "cddddr",
    ] {
        let steps = decode_accessor(w).unwrap_or_else(|| panic!("expected Some for {w}"));
        assert_eq!(encode_accessor(&steps), w);
    }
}

#[test]
fn pair_accessor_rejects_non_accessor_heads() {
    for w in ["cr", "c", "cxr", "list", "cadr-ish", "ccar", "cara"] {
        assert_eq!(decode_accessor(w), None, "expected None for {w}");
    }
}

#[test]
fn pair_accessor_step_letter_cost_matches_word_length() {
    for w in ["car", "cadr", "caddr", "cddddr", "caadr", "cadadr"] {
        let letters: usize = decode_accessor(w)
            .unwrap_or_else(|| panic!("expected Some for {w}"))
            .into_iter()
            .map(accessor_step_letters)
            .sum();
        assert_eq!(letters, w.len() - 2, "letter count mismatch for {w}");
    }
}

#[test]
fn render_scheme_accessor_to_sugarcoat_subscripts() {
    let cases = [
        ("(car x)", "x[0]"),
        ("(cdr x)", "x[1:]"),
        ("(cadr x)", "x[1]"),
        ("(caddr x)", "x[2]"),
        ("(cadddr x)", "x[3]"),
        ("(cddddr x)", "x[4:]"),
        // mixed combos — beyond the linear family
        ("(caar x)", "x[0][0]"),
        ("(cdar x)", "x[0][1:]"),
        ("(caadr x)", "x[1][0]"),
        ("(cadadr x)", "x[1][1]"),
    ];
    for (scheme, sugarcoat) in cases {
        assert_eq!(render(scheme), sugarcoat, "{scheme} -> {sugarcoat}");
    }
}

#[test]
fn read_sugarcoat_subscripts_default_r7rs_mode() {
    let cases = [
        ("x[0]", "(car x)"),
        ("x[1:]", "(cdr x)"),
        ("x[0][0]", "(caar x)"),
        ("x[1][0]", "(caadr x)"),
        ("x[1][1]", "(cadadr x)"),
        // fusion capped at 4 letters: [0][1][2] = caddadar (7) splits into nested words
        ("x[0][1][2]", "(caddr (cadar x))"),
        // single inherently-deep subscript is NOT split
        ("x[4]", "(caddddr x)"),
        ("x[5]", "(cadddddr x)"),
    ];
    for (sugarcoat, scheme) in cases {
        assert_eq!(read1(sugarcoat), scheme, "{sugarcoat} -> {scheme}");
    }
    assert_eq!(R7RS_ACCESSOR_DEPTH, 4);
}

#[test]
fn read_sugarcoat_subscripts_unbounded_mode() {
    let cases = [
        ("x[0][1][2]", "(caddadar x)"),
        ("x[0][0][0][0][0]", "(caaaaar x)"),
        ("x[1][0]", "(caadr x)"),
    ];
    for (sugarcoat, scheme) in cases {
        assert_eq!(
            read_depth(sugarcoat, usize::MAX),
            scheme,
            "{sugarcoat} -> {scheme} (unbounded)"
        );
    }
}

#[test]
fn cyclic_idempotence_subscripts_default_and_unbounded() {
    let cases = [
        "x[0]",
        "x[1:]",
        "x[0][0]",
        "x[1][0]",
        "x[1][1]",
        "x[0][1][2]",
        "x[4:]",
        "x[2][3:]",
    ];
    for (mode, depth) in [
        ("default", R7RS_ACCESSOR_DEPTH),
        ("unbounded", usize::MAX),
    ] {
        for sugarcoat in cases {
            let scheme = read_depth(sugarcoat, depth);
            assert_eq!(render(&scheme), sugarcoat, "{sugarcoat} ({mode})");
        }
    }
}

#[test]
fn idempotence_scheme_accessor_roundtrip() {
    for word in [
        "car", "cdr", "cadr", "caddr", "caar", "cdar", "caadr", "cadadr",
    ] {
        let src = format!("({word} x)");
        let sugarcoat = render(&src);
        assert_eq!(read1(&sugarcoat), src, "({word} x)");
    }
}

#[test]
fn nested_accessor_calls_fuse_on_sugarcoat_side() {
    assert_eq!(render("(car (car x))"), "x[0][0]");
    assert_eq!(read1("x[0][0]"), "(caar x)");
}

#[test]
fn subscript_validation_rejects_drop_zero() {
    assert!(read_sugarcoat_with_opts("x[0:]", ReadOpts::default()).is_err());
}

#[test]
fn key_access_render_reuses_subscript_surface() {
    let cases = [
        ("(:verdict f)", "f[:verdict]"),
        ("(@ f key)", "f[key]"),
        (r#"(@ f "name")"#, r#"f["name"]"#),
        ("(car (:verdict f))", "f[:verdict][0]"),
        ("(:verdict (car f))", "f[0][:verdict]"),
        ("(:b (:a f))", "f[:a][:b]"),
    ];
    for (scheme, sugarcoat) in cases {
        assert_eq!(render(scheme), sugarcoat, "{scheme} -> {sugarcoat}");
    }
}

#[test]
fn key_access_read_reuses_subscript_surface() {
    let cases = [
        ("f[:verdict]", "(:verdict f)"),
        ("f[key]", "(@ f key)"),
        (r#"f["name"]"#, r#"(@ f "name")"#),
        ("f[:verdict][0]", "(car (:verdict f))"),
        ("f[0][:verdict]", "(:verdict (car f))"),
        ("f[:a][:b]", "(:b (:a f))"),
        // key interrupts c[ad]+r fusion — pairs on each side fuse independently
        ("f[0][1][:k][1][0]", "(caadr (:k (cadar f)))"),
        // depth cap still applies AFTER a key: [2][3] is 7 letters > 4, so it splits
        ("f[:k][2][3]", "(cadddr (caddr (:k f)))"),
    ];
    for (sugarcoat, scheme) in cases {
        assert_eq!(read1(sugarcoat), scheme, "{sugarcoat} -> {scheme}");
    }
}

#[test]
fn key_access_cyclic_idempotence() {
    for sugarcoat in [
        "f[:verdict]",
        "f[key]",
        r#"f["name"]"#,
        "f[:verdict][0]",
        "f[0][:verdict]",
        "f[:a][:b]",
    ] {
        assert_eq!(render(&read1(sugarcoat)), sugarcoat, "{sugarcoat}");
    }
}

#[test]
fn pair_step_type_sanity() {
    let step = PairStep::Pull { pull: 0 };
    assert_eq!(accessor_step_letters(step), 1);
}
