use arrival_syntax::{
    DecodeResult, LineCol, LineIndex, ListOpen, Node, ParseSyntaxOptions, TokenKind,
    balance_scheme_prefix, decode_bar_symbol, decode_composed_symbol, decode_scheme_string,
    format_bar_symbol, lex_scheme, LexOptions, normalize_polyglot_scheme, NormalizePolyglotOptions,
    parse_sexprs, parse_syntax, trailing_atom_range,
};

fn unwrap_list(node: &Node) -> &arrival_syntax::ListNode {
    match node {
        Node::List(l) => l,
        Node::Atom(a) => panic!("expected list node, got atom: {:?}", a),
    }
}

fn unwrap_atom(node: &Node) -> &arrival_syntax::AtomNode {
    match node {
        Node::Atom(a) => a,
        Node::List(l) => panic!("expected atom node, got list: {:?}", l),
    }
}

#[test]
fn line_index_tracks_lf_crlf_and_standalone_cr_without_stripping_cr() {
    let crlf = "(+ 1 2)\r\n(+ 3 4)";
    let li = LineIndex::new(crlf);
    let second_offset = crlf.find("(+ 3 4)").unwrap() as i64;
    assert_eq!(li.offset_to_line_col(second_offset), LineCol { line: 1, col: 0 });
    assert_eq!(li.offset_to_line1_col0(second_offset), LineCol { line: 2, col: 0 });

    let standalone_cr = "(+ 1)\r(+ 2)";
    let cr_index = LineIndex::new(standalone_cr);
    let second_cr_offset = standalone_cr.find("(+ 2)").unwrap() as i64;
    assert_eq!(cr_index.offset_to_line_col(second_cr_offset), LineCol { line: 1, col: 0 });
}

#[test]
fn partitions_every_input_byte_for_byte_with_attach_trivia_and_tolerant() {
    let corpus = [
        "",
        "1 ;eof",
        "(+ 1 2)\r\n#| outer #| inner |# end |# 'x `y ,@zs",
        r#"{"a":1,"b":false,"c":"hi","d":null}"#,
        r#"|with\| bar| a|b c|d :|24| |a\\|"#,
        r##"#\😀 #\" #\; #\( #\space #\x41"##,
        "#nullable #void? #!fold-case-foo (#table blue) #123 foo #::bar",
        "#| unclosed #| nested",
        r#""unclosed string \"#,
        "|unclosed bar",
        r"#\",
        "```scheme\n(+ 1 2)",
    ];
    let opts = LexOptions {
        attach_trivia: true,
        tolerant: true,
        ..Default::default()
    };
    for src in corpus {
        let res = lex_scheme(src, &opts);
        let rebuilt: String = res.tokens.iter().map(|t| t.raw.as_str()).collect();
        assert_eq!(rebuilt, src, "failed lossless rebuild for {src:?}");
        let mut cursor = 0u32;
        for tok in &res.tokens {
            assert_eq!(tok.span[0], cursor, "span gap for {src:?} at {tok:?}");
            cursor = tok.span[1];
        }
        let u16_len: u32 = src.chars().map(|c| c.len_utf16() as u32).sum();
        assert_eq!(cursor, u16_len, "end offset mismatch for {src:?}");
    }
}

#[test]
fn decodes_r7rs_strings_line_continuations_tabs_alarm_pipe_and_hex_scalars() {
    assert_eq!(
        decode_scheme_string(r#"\a\b\t\n\r\"\\\|"#),
        DecodeResult::Ok {
            ok: true,
            value: "\u{0007}\u{0008}\t\n\r\"\\|".to_string(),
        }
    );
    assert_eq!(
        decode_scheme_string("a\\\n  b"),
        DecodeResult::Ok {
            ok: true,
            value: "ab".to_string(),
        }
    );
    assert_eq!(
        decode_scheme_string("a\tb"),
        DecodeResult::Ok {
            ok: true,
            value: "a\tb".to_string(),
        }
    );
    assert_eq!(
        decode_scheme_string(r"\x03BB;"),
        DecodeResult::Ok {
            ok: true,
            value: "λ".to_string(),
        }
    );
    assert_eq!(
        decode_scheme_string("a\r\nb"),
        DecodeResult::Ok {
            ok: true,
            value: "a\nb".to_string(),
        }
    );

    assert!(matches!(decode_scheme_string(r"\x110000;"), DecodeResult::Err(_)));
    assert!(matches!(decode_scheme_string(r"\xd800;"), DecodeResult::Err(_)));
    assert!(matches!(decode_scheme_string(r"\u0041"), DecodeResult::Err(_)));
}

#[test]
fn decodes_composed_bar_symbols_and_preserves_escaped_slashes() {
    assert_eq!(
        decode_bar_symbol(r"a\\"),
        DecodeResult::Ok {
            ok: true,
            value: r"a\".to_string(),
        }
    );
    assert_eq!(
        decode_bar_symbol(r"a\\q"),
        DecodeResult::Ok {
            ok: true,
            value: r"a\q".to_string(),
        }
    );
    assert!(matches!(decode_composed_symbol(r"with\|bar"), DecodeResult::Err(_)));
    assert_eq!(
        decode_composed_symbol(r"|with\|bar|"),
        DecodeResult::Ok {
            ok: true,
            value: "with|bar".to_string(),
        }
    );
    assert_eq!(
        decode_composed_symbol(r"|with\| bar|"),
        DecodeResult::Ok {
            ok: true,
            value: "with| bar".to_string(),
        }
    );
    assert_eq!(
        decode_composed_symbol("a|b c|d"),
        DecodeResult::Ok {
            ok: true,
            value: "ab cd".to_string(),
        }
    );
    assert_eq!(
        decode_composed_symbol(":|24|"),
        DecodeResult::Ok {
            ok: true,
            value: ":24".to_string(),
        }
    );
    assert_eq!(
        decode_composed_symbol("||"),
        DecodeResult::Ok {
            ok: true,
            value: String::new(),
        }
    );
    assert!(matches!(decode_composed_symbol(r"|\x110000;|"), DecodeResult::Err(_)));

    for sym in ["a{b", "a}b", "a,b", r#"a"b"#, "a#b", ""] {
        let printed = format_bar_symbol(sym);
        let parsed = parse_sexprs(&printed).expect("format_bar_symbol output must parse");
        assert_eq!(parsed.len(), 1);
        let atom = &unwrap_atom(&parsed[0]).atom;
        assert_eq!(
            decode_composed_symbol(atom),
            DecodeResult::Ok {
                ok: true,
                value: sym.to_string(),
            }
        );
    }
}

#[test]
fn prevents_sharp_state_hijack_and_preserves_unknown_sharp_tokens() {
    let opts = LexOptions {
        attach_trivia: true,
        ..Default::default()
    };

    let nullable = lex_scheme("#nullable", &opts).tokens;
    let raw: Vec<&str> = nullable.iter().map(|t| t.raw.as_str()).collect();
    assert_eq!(raw, vec!["#nullable"]);
    assert_eq!(nullable[0].kind, TokenKind::Invalid);
    assert_eq!(nullable[0].error_code.as_deref(), Some("E-READER-UNKNOWN-SHARP"));

    let fold_bad = lex_scheme("#!fold-case-foo", &opts).tokens;
    let raw: Vec<&str> = fold_bad.iter().map(|t| t.raw.as_str()).collect();
    assert_eq!(raw, vec!["#!fold-case-foo"]);

    let table = lex_scheme("(#table blue)", &opts).tokens;
    let raw: Vec<&str> = table.iter().map(|t| t.raw.as_str()).collect();
    assert_eq!(raw, vec!["(", "#table", " ", "blue", ")"]);

    let bad_label = lex_scheme("#123 foo", &opts).tokens;
    let raw: Vec<&str> = bad_label.iter().map(|t| t.raw.as_str()).collect();
    assert_eq!(raw, vec!["#123", " ", "foo"]);
}

#[test]
fn splits_glued_json_colon_after_string_in_braces_while_leaving_a_colon_1_intact() {
    let json_forms = parse_sexprs(r#"{"a":1,"b":false,"c":"hi","d":null}"#).unwrap();
    assert_eq!(json_forms.len(), 1);
    let list = &unwrap_list(&json_forms[0]).list;
    let rendered: Vec<String> = list
        .iter()
        .map(|n| {
            let a = unwrap_atom(n);
            if a.is_str.unwrap_or(false) {
                format!("\"{}\"", a.atom)
            } else {
                a.atom.clone()
            }
        })
        .collect();
    assert_eq!(
        rendered,
        vec![r#""a""#, "1", r#""b""#, "false", r#""c""#, r#""hi""#, r#""d""#, "null"]
    );

    let bad_dict = lex_scheme("{a:1}", &LexOptions::default()).tokens;
    let raw: Vec<&str> = bad_dict.iter().map(|t| t.raw.as_str()).collect();
    assert_eq!(raw, vec!["{", "a:1", "}"]);
}

#[test]
fn handles_strict_clojure_discard_diagnostic_balanced_prefixes_and_trailing_atom_range() {
    let strict_res = parse_syntax(
        "#_ 1 2",
        &ParseSyntaxOptions {
            strict: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(strict_res.forms.len(), 1);
    assert!(
        strict_res
            .diagnostics
            .iter()
            .any(|d| d.code == "E-STRICT-CLOJURE-DISCARD")
    );

    assert!(parse_sexprs(&balance_scheme_prefix("{:a 1")).is_ok());
    assert!(parse_sexprs(&balance_scheme_prefix(r#""abc\"#)).is_ok());
    assert!(parse_sexprs(&balance_scheme_prefix("(+ 1 #| open")).is_ok());

    assert_eq!(trailing_atom_range("[1,foo"), [3, 6]);
    assert_eq!(trailing_atom_range("`(foo"), [2, 5]);
    assert!(parse_sexprs("(+ 1 2]").is_err());
}

#[test]
fn normalizes_polyglot_forms_while_preserving_case_datum_lists_and_vector_hash_paren() {
    let parsed = parse_sexprs(
        r#"(let [a 1 b 2] (+ a b)) (cond [(> x 0) 1] [else 2]) (case x [(let a) "hit"]) #(1 2)"#,
    )
    .unwrap();
    let lowered = normalize_polyglot_scheme(&parsed, &NormalizePolyglotOptions::default());

    let let_binds = unwrap_list(&unwrap_list(&lowered[0]).list[1]);
    assert_eq!(let_binds.list.len(), 2);

    let case_form = unwrap_list(&lowered[2]);
    // First element of case clause (`(let a)`) stays intact as `(let a)`.
    let clause = unwrap_list(&case_form.list[2]);
    let datum_atoms: Vec<&str> = unwrap_list(&clause.list[0])
        .list
        .iter()
        .map(|n| unwrap_atom(n).atom.as_str())
        .collect();
    assert_eq!(datum_atoms, vec!["let", "a"]);

    // Constant vector preserves `open: "#("`.
    assert_eq!(unwrap_list(&lowered[3]).open, Some(ListOpen::Vector));
}
