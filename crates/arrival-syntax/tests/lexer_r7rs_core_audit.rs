use arrival_syntax::{
    DecodeResult, LexOptions, LineCol, LineIndex, Node, ParseSyntaxOptions, TokenKind,
    close_suffix, decode_composed_symbol, decode_scheme_string, format_bar_symbol, lex_scheme,
    parse_sexprs, parse_syntax,
};

fn atom_str(node: &Node) -> &str {
    match node {
        Node::Atom(a) => a.atom.as_str(),
        Node::List(l) => panic!("expected atom node, got list: {l:?}"),
    }
}

fn list_nodes(node: &Node) -> &[Node] {
    match node {
        Node::List(l) => l.list.as_slice(),
        Node::Atom(a) => panic!("expected list node, got atom: {a:?}"),
    }
}

fn raws(src: &str, attach_trivia: bool) -> Vec<String> {
    lex_scheme(
        src,
        &LexOptions {
            attach_trivia,
            ..Default::default()
        },
    )
    .tokens
    .into_iter()
    .map(|t| t.raw)
    .collect()
}

// ── Stage A — Core Lexer: CRLF, CR & multiline coordinates ──

#[test]
fn lf_delimited_tokens_report_accurate_offsets_and_columns() {
    let src = "(+ 1 2)\n(+ 3 4)";
    let forms = parse_sexprs(src).unwrap();
    let span = forms[1].span().unwrap();
    let li = LineIndex::new(src);
    assert_eq!(span[0] as usize, src.find("(+ 3 4)").unwrap());
    assert_eq!(li.offset_to_line1_col0(i64::from(span[0])), LineCol { line: 2, col: 0 });
}

#[test]
fn crlf_source_offsets_match_exact_utf16_offsets_without_stripping_cr() {
    let src = "(+ 1 2)\r\n(+ 3 4)";
    let forms = parse_sexprs(src).unwrap();
    let span = forms[1].span().unwrap();
    let li = LineIndex::new(src);
    assert_eq!(span[0] as usize, src.find("(+ 3 4)").unwrap());
    assert_eq!(li.offset_to_line1_col0(i64::from(span[0])), LineCol { line: 2, col: 0 });
}

#[test]
fn standalone_cr_acts_as_r7rs_line_ending_between_symbols_and_comments() {
    let syms = parse_sexprs("a\rb").unwrap();
    assert_eq!(syms.len(), 2);
    assert_eq!(syms.iter().map(atom_str).collect::<Vec<_>>(), vec!["a", "b"]);

    let after_comment = parse_sexprs(";comment\rfoo").unwrap();
    assert_eq!(after_comment.len(), 1);
    assert_eq!(atom_str(&after_comment[0]), "foo");
}

#[test]
fn multiline_block_comments_and_strings_report_start_line_and_reset_column() {
    let opts = LexOptions {
        attach_trivia: true,
        ..Default::default()
    };

    let block_src = "#| a\nb |# foo";
    let block_li = LineIndex::new(block_src);
    let block_toks = lex_scheme(block_src, &opts).tokens;
    let foo_after_block = block_toks.iter().find(|t| t.raw == "foo").unwrap();
    assert_eq!(
        block_li.offset_to_line_col(i64::from(foo_after_block.span[0])),
        LineCol { line: 1, col: 5 }
    );

    let str_src = "\"a\nb\" foo";
    let str_li = LineIndex::new(str_src);
    let str_toks = lex_scheme(str_src, &opts).tokens;
    let str_tok = str_toks.iter().find(|t| t.raw.starts_with('"')).unwrap();
    let foo_after_str = str_toks.iter().find(|t| t.raw == "foo").unwrap();
    assert_eq!(str_li.offset_to_line_col(i64::from(str_tok.span[0])).line, 0);
    assert_eq!(
        str_li.offset_to_line_col(i64::from(foo_after_str.span[0])),
        LineCol { line: 1, col: 3 }
    );
}

#[test]
fn lex_scheme_retains_trailing_line_comment_at_eof() {
    assert_eq!(raws("1 ;eof", true), vec!["1", " ", ";eof"]);
}

// ── Stage A — Core Lexer: #-dispatch state hijack & boundary guards ──

#[test]
fn exact_hash_literals_tokenize_cleanly_when_delimited() {
    let toks = lex_scheme("(list #true #false #null #void)", &LexOptions::default()).tokens;
    let raw: Vec<&str> = toks.iter().map(|t| t.raw.as_str()).collect();
    assert_eq!(raw, vec!["(", "list", "#true", "#false", "#null", "#void", ")"]);
    assert_eq!(toks[2].kind, TokenKind::Bool);
    assert_eq!(toks[3].kind, TokenKind::Bool);
    assert_eq!(toks[4].kind, TokenKind::SpecialLit);
    assert_eq!(toks[5].kind, TokenKind::SpecialLit);
}

#[test]
fn unknown_sharp_forms_do_not_split_mid_identifier_and_reject_under_reject_invalid() {
    for src in ["#nullable", "#void?", "#!fold-case-foo"] {
        let toks = lex_scheme(
            src,
            &LexOptions {
                attach_trivia: true,
                ..Default::default()
            },
        )
        .tokens;
        assert_eq!(toks.iter().map(|t| t.raw.as_str()).collect::<Vec<_>>(), vec![src]);
        assert_eq!(toks[0].kind, TokenKind::Invalid, "expected Invalid for {src:?}");
        assert!(
            parse_syntax(
                src,
                &ParseSyntaxOptions {
                    reject_invalid_tokens: true,
                    ..Default::default()
                },
            )
            .is_err(),
            "expected parse_syntax(reject_invalid_tokens=true) to reject {src:?}"
        );
    }
}

#[test]
fn unknown_sharp_prefixed_forms_never_state_hijack_across_whitespace_or_parens() {
    let toks = raws("(#table blue)", true);
    assert!(!toks.iter().any(|t| t == "#table blue"));
    assert_eq!(toks, vec!["(", "#table", " ", "blue", ")"]);
}

#[test]
fn malformed_datum_label_prefix_does_not_swallow_across_whitespace() {
    assert_eq!(raws("#123 foo", true), vec!["#123", " ", "foo"]);
}

// ── Stage A — Core Lexer: R7RS delimiters, pipe symbols & escaping ──

#[test]
fn bar_quoted_delimiter_preservation_and_polyglot_keyword_composition() {
    let forms = parse_sexprs("|a;b| :|24|").unwrap();
    assert_eq!(forms.len(), 2);
    assert_eq!(
        decode_composed_symbol(atom_str(&forms[0])),
        DecodeResult::Ok {
            ok: true,
            value: "a;b".to_string(),
        }
    );
    assert_eq!(
        decode_composed_symbol(atom_str(&forms[1])),
        DecodeResult::Ok {
            ok: true,
            value: ":24".to_string(),
        }
    );
}

#[test]
fn quotes_and_semicolons_act_as_r7rs_delimiters() {
    let num = parse_sexprs("1;comment").unwrap();
    assert_eq!(num.len(), 1);
    assert_eq!(atom_str(&num[0]), "1");

    let ch = parse_sexprs(r"#\a;comment").unwrap();
    assert_eq!(ch.len(), 1);
    assert_eq!(atom_str(&ch[0]), r"#\a");

    let pair = parse_sexprs(r#"(1"x")"#).unwrap();
    assert_eq!(pair.len(), 1);
    let items = list_nodes(&pair[0]);
    assert_eq!(items.len(), 2);
    assert_eq!(atom_str(&items[0]), "1");
    assert_eq!(atom_str(&items[1]), "x");
}

#[test]
fn pipe_symbols_handle_spaces_after_escaped_bar_mid_token_bars_and_escaped_slashes() {
    let cases = [
        (r"|with\| bar|", "with| bar"),
        ("a|b c|d", "ab cd"),
        (":|foo bar|", ":foo bar"),
        (r"|a\\|", r"a\"),
        (r"|a\\q|", r"a\q"),
    ];
    for (src, expected) in cases {
        let forms = parse_sexprs(src).unwrap();
        assert_eq!(forms.len(), 1, "expected 1 form for {src:?}");
        assert_eq!(
            decode_composed_symbol(atom_str(&forms[0])),
            DecodeResult::Ok {
                ok: true,
                value: expected.to_string(),
            },
            "mismatch for {src:?}"
        );
    }
}

#[test]
fn out_of_range_or_surrogate_hex_scalar_in_pipe_symbol_fails_cleanly() {
    assert!(matches!(
        decode_composed_symbol(r"|\x110000;|"),
        DecodeResult::Err(_)
    ));
    assert!(matches!(
        decode_composed_symbol(r"|\xd800;|"),
        DecodeResult::Err(_)
    ));
}

#[test]
fn format_bar_symbol_round_trips_braces_commas_quotes_and_hash() {
    for raw in ["a{b", "a}b", "a,b", r#"a"b"#, "a#b"] {
        let printed = format_bar_symbol(raw);
        let parsed = parse_sexprs(&printed).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(
            decode_composed_symbol(atom_str(&parsed[0])),
            DecodeResult::Ok {
                ok: true,
                value: raw.to_string(),
            }
        );
    }
}

// ── Stage A — Core Reader: Strings, Block/Datum Comments & Directives ──

#[test]
fn r7rs_string_decoding_handles_continuation_escaped_hex_tab_and_pipe() {
    assert_eq!(
        decode_scheme_string("a\\\nb"),
        DecodeResult::Ok {
            ok: true,
            value: "ab".to_string(),
        }
    );
    assert_eq!(
        decode_scheme_string(r"\\x41;"),
        DecodeResult::Ok {
            ok: true,
            value: r"\x41;".to_string(),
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
        decode_scheme_string(r"a\|b"),
        DecodeResult::Ok {
            ok: true,
            value: "a|b".to_string(),
        }
    );
    assert!(matches!(
        decode_scheme_string(r"\x110000;"),
        DecodeResult::Err(_)
    ));
    assert!(matches!(
        decode_scheme_string(r"\xd800;"),
        DecodeResult::Err(_)
    ));
}

#[test]
fn unterminated_block_comment_emits_e_unterminated_and_dangling_datum_comments_reject() {
    let err = parse_sexprs("#| unclosed block comment").unwrap_err();
    assert_eq!(err.code, "E-UNTERMINATED");
    assert!(err.unterminated);

    for bad in ["(1 #;)", "[1 #;]"] {
        let err = parse_sexprs(bad).unwrap_err();
        assert_eq!(err.code, "E-EXPECTING-DATUM", "unexpected code for {bad:?}");
    }
}

#[test]
fn discarded_datum_comment_skips_brace_form_cleanly() {
    let forms = parse_sexprs("#; {a * b} 42").unwrap();
    assert_eq!(forms.len(), 1);
    assert_eq!(atom_str(&forms[0]), "42");
}

#[test]
fn fold_case_directives_and_mixed_case_hash_tokens_lex_cleanly() {
    let toks = lex_scheme("#!fold-case #tRue #U8(1 2) #!NO-FOLD-CASE Foo", &LexOptions::default())
        .tokens;
    assert_eq!(toks[0].kind, TokenKind::Directive);
    assert_eq!(toks[1].kind, TokenKind::Bool);
    assert_eq!(toks[2].kind, TokenKind::BytevectorOpen);
    assert_eq!(toks[5].kind, TokenKind::RParen);
    assert_eq!(toks[6].kind, TokenKind::Directive);
    assert_eq!(toks[7].kind, TokenKind::Symbol);
    assert_eq!(toks[7].raw, "Foo");
}

// ── Stage A — Close Suffix / Balance Parity ──

#[test]
fn close_suffix_and_parse_syntax_match_balanced_bar_bracket_and_dangling_quote() {
    let balanced = parse_syntax("(a b)", &ParseSyntaxOptions { tolerant: true, ..Default::default() }).unwrap();
    assert!(balanced.closeable);
    assert_eq!(balanced.close_suffix, "");

    assert_eq!(close_suffix("(|a ( b|)"), "");
    assert_eq!(close_suffix("[1 2"), "]");

    let dangling = parse_syntax("'", &ParseSyntaxOptions { tolerant: true, ..Default::default() }).unwrap();
    assert!(!dangling.closeable);
    assert!(dangling.dangling_prefix);
}
