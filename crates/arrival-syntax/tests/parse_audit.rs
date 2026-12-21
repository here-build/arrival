use arrival_syntax::{Node, parse_sexprs};

fn list_atoms(node: &Node) -> Vec<&str> {
    match node {
        Node::List(l) => l
            .list
            .iter()
            .map(|n| match n {
                Node::Atom(a) => a.atom.as_str(),
                Node::List(inner) => panic!("expected atom, got list: {inner:?}"),
            })
            .collect(),
        Node::Atom(a) => panic!("expected list, got atom: {a:?}"),
    }
}

#[test]
fn strips_line_comments_and_parses_single_form() {
    let forms = parse_sexprs("; line comment\n(+ 1 2)").unwrap();
    assert_eq!(forms.len(), 1);
}

#[test]
fn skips_block_comments() {
    let forms = parse_sexprs("#| block comment |# (+ 1 2)").unwrap();
    assert_eq!(forms.len(), 1);
}

#[test]
fn skips_datum_comments() {
    let forms = parse_sexprs("#; (ignored 1 2)\n(+ 1 2)").unwrap();
    assert_eq!(forms.len(), 1);
}

#[test]
fn parses_bar_quoted_symbol_as_single_atom() {
    let forms = parse_sexprs("|hello world|").unwrap();
    assert_eq!(forms.len(), 1);
}

#[test]
fn parses_vector_literal_as_single_form() {
    let forms = parse_sexprs("#(1 2)").unwrap();
    assert_eq!(forms.len(), 1);
}

#[test]
fn rejects_mismatched_delimiters() {
    assert!(parse_sexprs("(+ 1 2]").is_err());
}

#[test]
fn splits_comma_separators_cleanly_without_gluing_or_bogus_unquote() {
    let glued = parse_sexprs("[1, 2]").unwrap();
    assert_eq!(glued.len(), 1);
    assert_eq!(list_atoms(&glued[0]), vec!["1", "2"]);

    let spaced = parse_sexprs("[1 , 2]").unwrap();
    assert_eq!(spaced.len(), 1);
    assert_eq!(list_atoms(&spaced[0]), vec!["1", "2"]);
}

#[test]
fn preserves_astral_surrogate_pair_as_single_character_atom() {
    let forms = parse_sexprs(r"#\😀").unwrap();
    assert_eq!(forms.len(), 1);
    match &forms[0] {
        Node::Atom(a) => assert_eq!(a.atom, r"#\😀"),
        _ => panic!("expected atom"),
    }
}

#[test]
fn parses_bytevector_literal_and_skips_clojure_datum_discard() {
    assert_eq!(parse_sexprs("#u8(1 2)").unwrap().len(), 1);
    assert_eq!(parse_sexprs("#_ (ignored 1 2) (+ 1 2)").unwrap().len(), 1);
}

#[test]
fn does_not_normalize_sharp_double_colon_into_keyword_and_tracks_exact_crlf_spans() {
    let forms = parse_sexprs("#::foo").unwrap();
    match &forms[0] {
        Node::Atom(a) => assert_ne!(a.atom, "::foo"),
        _ => panic!("expected atom"),
    }

    let src = "(+ 1 2)\r\n(+ 3 4)";
    let forms = parse_sexprs(src).unwrap();
    let span = forms[1].span().expect("expected span on second form");
    assert_eq!(&src[span[0] as usize..span[1] as usize], "(+ 3 4)");
}
