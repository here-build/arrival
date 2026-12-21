use arrival_syntax::{
    Node, NormalizePolyglotOptions, normalize_polyglot_scheme, parse_sexprs,
};

#[test]
fn lowers_bracket_and_brace_literals_in_ordinary_expression_position() {
    let parsed = parse_sexprs("[1 {:a 2}]").unwrap();
    let lowered = normalize_polyglot_scheme(&parsed, &NormalizePolyglotOptions::default());
    assert_eq!(lowered.len(), 1);
    let root = match &lowered[0] {
        Node::List(l) => &l.list,
        _ => panic!("expected list"),
    };
    match &root[0] {
        Node::Atom(a) => assert_eq!(a.atom, "vector"),
        _ => panic!("expected vector head atom"),
    }
    match &root[2] {
        Node::List(dict_form) => match &dict_form.list[0] {
            Node::Atom(a) => assert_eq!(a.atom, "dict"),
            _ => panic!("expected dict head atom"),
        },
        _ => panic!("expected dict list"),
    }
}

#[test]
fn preserves_brackets_and_braces_verbatim_inside_macro_definition_forms() {
    let parsed = parse_sexprs(
        r#"
        (define-syntax mk
          (syntax-rules [=>]
            [(mk [a b] {:v x}) {:pair [b a] :val x}]
            [(mk x => f) (f [x])]))
        (define-syntax-rule (pair-up [a b]) {:first a :second b})
        "#,
    )
    .unwrap();
    let lowered = normalize_polyglot_scheme(&parsed, &NormalizePolyglotOptions::default());
    assert_eq!(lowered.len(), 2);

    fn assert_no_vector_or_dict(node: &Node) {
        match node {
            Node::Atom(a) => {
                assert_ne!(a.atom, "vector", "unexpected lowered vector atom");
                assert_ne!(a.atom, "dict", "unexpected lowered dict atom");
            }
            Node::List(l) => {
                for child in &l.list {
                    assert_no_vector_or_dict(child);
                }
            }
        }
    }

    for form in &lowered {
        assert_no_vector_or_dict(form);
    }
}
