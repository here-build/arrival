use arrival_syntax::{ListOpen, Node, parse_sexprs};

fn atom(n: &Node) -> &str {
    match n {
        Node::Atom(a) => a.atom.as_str(),
        Node::List(l) => panic!("expected atom node, got list: {l:?}"),
    }
}

fn list(n: &Node) -> &[Node] {
    match n {
        Node::List(l) => l.list.as_slice(),
        Node::Atom(a) => panic!("expected list node, got atom: {a:?}"),
    }
}

#[test]
fn parses_a_paren_list_and_stamps_a_span() {
    let forms = parse_sexprs("(map f xs)").unwrap();
    let form = &forms[0];
    let items: Vec<&str> = list(form).iter().map(atom).collect();
    assert_eq!(items, vec!["map", "f", "xs"]);
    assert_eq!(form.span(), Some([0, 10]));
}

#[test]
fn stamps_open_bracket_on_bracket_lists() {
    let forms = parse_sexprs("[1 2]").unwrap();
    let form = &forms[0];
    match form {
        Node::List(l) => assert_eq!(l.open, Some(ListOpen::Bracket)),
        _ => panic!("expected list"),
    }
    let items: Vec<&str> = list(form).iter().map(atom).collect();
    assert_eq!(items, vec!["1", "2"]);
}

#[test]
fn stamps_open_brace_on_brace_lists_not_atom_glue() {
    let forms = parse_sexprs("{:a 1}").unwrap();
    let form = &forms[0];
    match form {
        Node::List(l) => assert_eq!(l.open, Some(ListOpen::Brace)),
        _ => panic!("expected list"),
    }
    let items: Vec<&str> = list(form).iter().map(atom).collect();
    assert_eq!(items, vec![":a", "1"]);
}

#[test]
fn rewrites_racket_keyword_to_colon_keyword() {
    let forms = parse_sexprs("(#:limit 3)").unwrap();
    let items: Vec<&str> = list(&forms[0]).iter().map(atom).collect();
    assert_eq!(items, vec![":limit", "3"]);
}

#[test]
fn expands_quote_at_parse_time() {
    let forms = parse_sexprs("'x").unwrap();
    let items: Vec<&str> = list(&forms[0]).iter().map(atom).collect();
    assert_eq!(items, vec!["quote", "x"]);
}

#[test]
fn attaches_same_line_comment_as_trail_and_own_line_comment_as_lead() {
    let forms = parse_sexprs("; lead\nfoo ; trail").unwrap();
    let form = &forms[0];
    match form {
        Node::Atom(a) => {
            assert_eq!(a.atom, "foo");
            assert_eq!(a.lead.as_deref(), Some(&["; lead".to_string()][..]));
            assert_eq!(a.trail.as_deref(), Some(&["; trail".to_string()][..]));
        }
        Node::List(l) => panic!("expected atom node, got list: {l:?}"),
    }
}
