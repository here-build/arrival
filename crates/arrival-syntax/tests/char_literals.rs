use arrival_syntax::{Node, parse_sexprs};

fn atom_of(src: &str) -> String {
    let forms = parse_sexprs(src).expect("expected valid parse");
    assert_eq!(forms.len(), 1, "expected 1 form for {src:?}");
    match &forms[0] {
        Node::Atom(a) => a.atom.clone(),
        Node::List(l) => panic!("expected atom node for {src:?}, got list: {l:?}"),
    }
}

#[test]
fn reads_quote_char_literal_as_one_atom_not_broken_string() {
    assert_eq!(atom_of(r#"#\""#), r#"#\""#);
}

#[test]
fn reads_quote_char_mid_expression_without_swallowing_rest_of_program() {
    let forms = parse_sexprs(r#"(char=? #\" (car chars))"#).unwrap();
    assert_eq!(forms.len(), 1);
    let list = match &forms[0] {
        Node::List(l) => &l.list,
        _ => panic!("expected list"),
    };
    let head = match &list[0] {
        Node::Atom(a) => a.atom.as_str(),
        _ => panic!("expected atom"),
    };
    let first_arg = match &list[1] {
        Node::Atom(a) => a.atom.as_str(),
        _ => panic!("expected atom"),
    };
    assert_eq!(head, "char=?");
    assert_eq!(first_arg, r#"#\""#);
}

#[test]
fn reproduces_real_world_csv_quote_toggle_parser_without_error() {
    let src = r#"
      (let loop ((chars (string->list line)) (current '()) (fields '()) (in-quotes? #f))
        (cond ((null? chars) (reverse (cons (list->string (reverse current)) fields)))
              ((and (char=? #\" (car chars)) (not in-quotes?)) (loop (cdr chars) current fields #t))
              ((and (char=? #\" (car chars)) in-quotes?) (loop (cdr chars) current fields #f))
              (else (loop (cdr chars) (cons (car chars) current) fields in-quotes?))))
    "#;
    assert!(parse_sexprs(src).is_ok());
}

#[test]
fn reads_backslash_char_literal_as_one_atom() {
    assert_eq!(atom_of(r"#\\"), r"#\\");
}

#[test]
fn reads_paren_char_literals_as_one_atom_each() {
    assert_eq!(atom_of(r"#\("), r"#\(");
    assert_eq!(atom_of(r"#\)"), r"#\)");
}

#[test]
fn reads_semicolon_char_literal_as_one_atom() {
    assert_eq!(atom_of(r"#\;"), r"#\;");
}

#[test]
fn reads_comma_char_literal_as_one_atom() {
    assert_eq!(atom_of(r"#\,"), r"#\,");
}

#[test]
fn reads_space_and_newline_named_char_literals() {
    assert_eq!(atom_of(r"#\space"), r"#\space");
    assert_eq!(atom_of(r"#\newline"), r"#\newline");
}

#[test]
fn reads_bare_single_letter_literal_without_over_consuming_following_symbol() {
    let forms = parse_sexprs(r"(list #\a foo)").unwrap();
    let list = match &forms[0] {
        Node::List(l) => &l.list,
        _ => panic!("expected list"),
    };
    let char_node = match &list[1] {
        Node::Atom(a) => a.atom.as_str(),
        _ => panic!("expected atom"),
    };
    let sym_node = match &list[2] {
        Node::Atom(a) => a.atom.as_str(),
        _ => panic!("expected atom"),
    };
    assert_eq!(char_node, r"#\a");
    assert_eq!(sym_node, "foo");
}

#[test]
fn reads_hex_escape_char_literal_as_one_atom() {
    assert_eq!(atom_of(r"#\x41"), r"#\x41");
}

#[test]
fn still_reads_normal_string_literal_correctly() {
    let forms = parse_sexprs(r#""hello world""#).unwrap();
    assert_eq!(forms.len(), 1);
    match &forms[0] {
        Node::Atom(a) => {
            assert_eq!(a.atom, "hello world");
            assert_eq!(a.is_str, Some(true));
        }
        _ => panic!("expected string atom"),
    }
}

#[test]
fn still_reads_string_containing_escaped_quote_correctly() {
    let forms = parse_sexprs(r#""a\"b""#).unwrap();
    assert_eq!(forms.len(), 1);
    match &forms[0] {
        Node::Atom(a) => assert_eq!(a.atom, r#"a\"b"#),
        _ => panic!("expected string atom"),
    }
}
