use arrival_syntax::{
    DecodeResult, decode_scheme_string, encode_scheme_string, format_char_literal,
    format_scheme_number,
};

#[test]
fn encode_scheme_string_round_trips_without_json_only_escapes() {
    let round_trips = [
        "",
        "hello world",
        r#"say "hi""#,
        r"back\slash",
        "pipe|char",
        "\u{0007}\u{0008}\t\n\r",
        "\u{000C}\0\u{001B}\u{007F}\u{0001}\u{001F}",
        "a\r\nb",
        "Привет λ 🚀",
    ];
    for (idx, original) in round_trips.iter().enumerate() {
        let encoded = encode_scheme_string(original);
        assert!(encoded.starts_with('"'), "sample {idx}: missing opening quote");
        assert!(encoded.ends_with('"'), "sample {idx}: missing closing quote");
        assert!(!encoded.contains(r"\u"), "sample {idx}: unexpected \\u in {encoded:?}");
        assert!(!encoded.contains(r"\f"), "sample {idx}: unexpected \\f in {encoded:?}");
        let inner = &encoded[1..encoded.len() - 1];
        assert_eq!(
            decode_scheme_string(inner),
            DecodeResult::Ok {
                ok: true,
                value: (*original).to_string(),
            },
            "sample {idx} ({original:?}) failed round-trip"
        );
    }
}

#[test]
fn uses_r7rs_hex_scalar_escapes_for_c0_control_chars_and_del() {
    assert_eq!(encode_scheme_string("\0"), r#""\x0;""#);
    assert_eq!(encode_scheme_string("\u{000C}"), r#""\xc;""#);
    assert_eq!(encode_scheme_string("\u{001B}"), r#""\x1b;""#);
    assert_eq!(encode_scheme_string("\u{007F}"), r#""\x7f;""#);
    assert_eq!(encode_scheme_string("\u{0001}\u{001F}"), r#""\x1;\x1f;""#);
}

#[test]
fn uses_canonical_r7rs_mnemonic_escapes_for_a_b_t_n_r() {
    assert_eq!(encode_scheme_string("\u{0007}\u{0008}\t\n\r"), r#""\a\b\t\n\r""#);
}

#[test]
fn format_scheme_number_formats_signed_zero_non_finites_and_finite_values() {
    assert_eq!(format_scheme_number(-0.0), "-0.0");
    assert_eq!(format_scheme_number(0.0), "0");
    assert_eq!(format_scheme_number(42.0), "42");
    assert_eq!(format_scheme_number(f64::NAN), "+nan.0");
    assert_eq!(format_scheme_number(f64::INFINITY), "+inf.0");
    assert_eq!(format_scheme_number(f64::NEG_INFINITY), "-inf.0");
    assert_eq!(format_scheme_number(1.5e300), "1.5e+300");
}

#[test]
fn format_char_literal_formats_all_nine_r7rs_named_characters() {
    assert_eq!(format_char_literal("\u{0007}"), r"#\alarm");
    assert_eq!(format_char_literal("\u{0008}"), r"#\backspace");
    assert_eq!(format_char_literal("\u{007F}"), r"#\delete");
    assert_eq!(format_char_literal("\u{001B}"), r"#\escape");
    assert_eq!(format_char_literal("\n"), r"#\newline");
    assert_eq!(format_char_literal("\0"), r"#\null");
    assert_eq!(format_char_literal("\r"), r"#\return");
    assert_eq!(format_char_literal(" "), r"#\space");
    assert_eq!(format_char_literal("\t"), r"#\tab");
}

#[test]
fn format_char_literal_formats_printable_ascii_unicode_and_unnamed_c0_chars() {
    assert_eq!(format_char_literal("a"), r"#\a");
    assert_eq!(format_char_literal("λ"), r"#\λ");
    assert_eq!(format_char_literal("\u{0001}"), r"#\x1");
    assert_eq!(format_char_literal("\u{000C}"), r"#\xc");
}
