use crate::parse_syntax::{AtomNode, ListNode, ListOpen, Node};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NormalizePolyglotOptions {
    #[serde(default, rename = "allowCurlyInfix")]
    pub allow_curly_infix: bool,
    #[serde(default, rename = "lowerContainersInQuote")]
    pub lower_containers_in_quote: bool,
}

fn plain_atom(s: &str) -> Node {
    Node::Atom(AtomNode {
        atom: s.to_string(),
        is_str: None,
        decoded: None,
        raw: None,
        lead: None,
        trail: None,
        span: None,
    })
}

fn with_paren_list(nd: &ListNode, list: Vec<Node>) -> ListNode {
    ListNode {
        list,
        open: None,
        lead: nd.lead.clone(),
        trail: nd.trail.clone(),
        span: nd.span,
    }
}

fn is_non_str_atom(nd: &Node) -> Option<&str> {
    match nd {
        Node::Atom(a) if !a.is_str.unwrap_or(false) => Some(a.atom.as_str()),
        _ => None,
    }
}

fn is_pair_binding(nd: &Node) -> bool {
    matches!(nd, Node::List(l) if l.list.len() == 2 && matches!(l.list.first(), Some(Node::Atom(_))))
}

/// Suffix keyword flip for dict keys: `name:` -> `:name`, rejecting `::` (`name::` stays unflipped).
pub fn flip_suffix_key(nd: Node) -> Node {
    match nd {
        Node::Atom(mut a) if !a.is_str.unwrap_or(false) => {
            if a.atom.len() > 1
                && a.atom.ends_with(':')
                && !a.atom.ends_with("::")
                && !a.atom.starts_with(':')
            {
                let trimmed = &a.atom[..a.atom.len() - 1];
                a.atom = format!(":{trimmed}");
            }
            Node::Atom(a)
        }
        other => other,
    }
}

fn strip_json_colons(items: Vec<Node>) -> Vec<Node> {
    let mut out = Vec::with_capacity(items.len());
    let len = items.len();
    for (i, cur) in items.into_iter().enumerate() {
        if out.len() % 2 == 1 && is_non_str_atom(&cur) == Some(":") && i + 1 < len {
            continue;
        }
        out.push(cur);
    }
    out
}

fn lower_brace<F>(nd: &ListNode, map_child: &mut F, allow_curly_infix: bool) -> ListNode
where
    F: FnMut(&Node) -> Node,
{
    let raw_kids: Vec<Node> = nd.list.iter().map(|c| map_child(c)).collect();
    let kids = strip_json_colons(raw_kids);

    if allow_curly_infix && kids.len() >= 3 && kids.len() % 2 == 1 {
        if let Some(op) = is_non_str_atom(&kids[1]) {
            let op_owned = op.to_string();
            let all_match = kids
                .iter()
                .skip(1)
                .step_by(2)
                .all(|o| is_non_str_atom(o) == Some(op_owned.as_str()));
            if all_match {
                let mut out = Vec::with_capacity(kids.len() / 2 + 2);
                out.push(plain_atom(&op_owned));
                for (idx, kid) in kids.into_iter().enumerate() {
                    if idx % 2 == 0 {
                        out.push(kid);
                    }
                }
                return with_paren_list(nd, out);
            }
        }
    }

    if !allow_curly_infix || kids.len() % 2 == 0 {
        let mut out = Vec::with_capacity(kids.len() + 1);
        out.push(plain_atom("dict"));
        for (i, kid) in kids.into_iter().enumerate() {
            out.push(if i % 2 == 0 { flip_suffix_key(kid) } else { kid });
        }
        return with_paren_list(nd, out);
    }

    with_paren_list(nd, kids)
}

fn lower_bindings<F>(binds: &Node, form: &str, map_child: &mut F) -> Node
where
    F: FnMut(&Node) -> Node,
{
    let Node::List(l) = binds else {
        return binds.clone();
    };
    let open = l.open.unwrap_or(ListOpen::Paren);
    let els = &l.list;

    if open == ListOpen::Bracket && (els.is_empty() || !els.iter().all(is_pair_binding)) {
        if form == "do" || els.len() % 2 != 0 {
            let mut out = Vec::with_capacity(els.len() + 1);
            out.push(plain_atom("vector"));
            for el in els {
                out.push(map_child(el));
            }
            return Node::List(with_paren_list(l, out));
        }
        let mut pairs = Vec::with_capacity(els.len() / 2);
        let mut i = 0;
        while i + 1 < els.len() {
            pairs.push(Node::List(ListNode {
                list: vec![map_child(&els[i]), map_child(&els[i + 1])],
                open: None,
                lead: None,
                trail: None,
                span: None,
            }));
            i += 2;
        }
        return Node::List(with_paren_list(l, pairs));
    }

    let mapped = els
        .iter()
        .map(|el| match el {
            Node::List(el_list)
                if el_list.list.len() == 2 || (form == "do" && el_list.list.len() == 3) =>
            {
                let kids = el_list.list.iter().map(|k| map_child(k)).collect();
                Node::List(with_paren_list(el_list, kids))
            }
            Node::List(_) => map_child(el),
            other => other.clone(),
        })
        .collect();
    Node::List(with_paren_list(l, mapped))
}

fn lower_clause<F>(cl: &Node, is_case: bool, map_expr: &mut F) -> Node
where
    F: FnMut(&Node) -> Node,
{
    let Node::List(l) = cl else {
        return map_expr(cl);
    };
    if l.open != Some(ListOpen::Bracket) && l.open.is_some() {
        return map_expr(cl);
    }
    if is_case && !l.list.is_empty() {
        let mut out = Vec::with_capacity(l.list.len());
        out.push(l.list[0].clone());
        for item in &l.list[1..] {
            out.push(map_expr(item));
        }
        return Node::List(with_paren_list(l, out));
    }
    let out = l.list.iter().map(|item| map_expr(item)).collect();
    Node::List(with_paren_list(l, out))
}

fn is_flat_symbol_vector(nd: &Node) -> Option<&ListNode> {
    let Node::List(l) = nd else {
        return None;
    };
    if l.open == Some(ListOpen::Bracket)
        && l.list
            .iter()
            .all(|el| matches!(is_non_str_atom(el), Some(a) if a != "."))
    {
        Some(l)
    } else {
        None
    }
}

fn map_quote_node(nd: &Node, allow_curly_infix: bool, lower_containers_in_quote: bool) -> Node {
    let Node::List(l) = nd else {
        return nd.clone();
    };
    let open = l.open.unwrap_or(ListOpen::Paren);
    let mut rec = |n: &Node| map_quote_node(n, allow_curly_infix, lower_containers_in_quote);
    if lower_containers_in_quote {
        if open == ListOpen::Bracket {
            let mut out = Vec::with_capacity(l.list.len() + 1);
            out.push(plain_atom("vector"));
            for item in &l.list {
                out.push(rec(item));
            }
            return Node::List(with_paren_list(l, out));
        }
        if open == ListOpen::Brace {
            return Node::List(lower_brace(l, &mut rec, allow_curly_infix));
        }
    }
    if matches!(
        l.open,
        Some(ListOpen::Vector | ListOpen::Bytevector | ListOpen::Bracket | ListOpen::Brace)
    ) {
        return Node::List(ListNode {
            list: l.list.iter().map(&mut rec).collect(),
            open: l.open,
            lead: l.lead.clone(),
            trail: l.trail.clone(),
            span: l.span,
        });
    }
    if let Some(first) = l.list.first() {
        if matches!(is_non_str_atom(first), Some("quote" | "quasiquote")) {
            let mut out = Vec::with_capacity(l.list.len());
            out.push(first.clone());
            for item in &l.list[1..] {
                out.push(rec(item));
            }
            return Node::List(with_paren_list(l, out));
        }
    }
    let out = l.list.iter().map(&mut rec).collect();
    Node::List(with_paren_list(l, out))
}

fn map_expr_node(nd: &Node, allow_curly_infix: bool, lower_containers_in_quote: bool) -> Node {
    let Node::List(l) = nd else {
        return nd.clone();
    };
    let open = l.open.unwrap_or(ListOpen::Paren);
    let items = &l.list;

    if matches!(open, ListOpen::Vector | ListOpen::Bytevector) {
        return Node::List(ListNode {
            list: items
                .iter()
                .map(|c| map_expr_node(c, allow_curly_infix, lower_containers_in_quote))
                .collect(),
            open: l.open,
            lead: l.lead.clone(),
            trail: l.trail.clone(),
            span: l.span,
        });
    }

    let mut map_expr = |n: &Node| map_expr_node(n, allow_curly_infix, lower_containers_in_quote);

    if let Some(h) = items.first().and_then(is_non_str_atom) {
        if matches!(h, "define-syntax" | "define-syntax-rule" | "syntax-rules") {
            return nd.clone();
        }
        if matches!(h, "let-syntax" | "letrec-syntax") {
            let mut out = Vec::with_capacity(items.len());
            out.push(items[0].clone());
            if items.len() > 1 {
                out.push(items[1].clone());
            }
            for rest in items.iter().skip(2) {
                out.push(map_expr(rest));
            }
            return Node::List(with_paren_list(l, out));
        }
        if matches!(h, "quote" | "quasiquote") && items.len() >= 2 {
            let mut out = Vec::with_capacity(items.len());
            out.push(items[0].clone());
            out.push(map_quote_node(
                &items[1],
                allow_curly_infix,
                lower_containers_in_quote,
            ));
            for rest in items.iter().skip(2) {
                out.push(map_expr(rest));
            }
            return Node::List(with_paren_list(l, out));
        }
        if h == "lambda" && items.len() >= 2 {
            if let Some(vec_params) = is_flat_symbol_vector(&items[1]) {
                let mut out = Vec::with_capacity(items.len());
                out.push(items[0].clone());
                out.push(Node::List(with_paren_list(vec_params, vec_params.list.clone())));
                for rest in items.iter().skip(2) {
                    out.push(map_expr(rest));
                }
                return Node::List(with_paren_list(l, out));
            }
        }
        if matches!(h, "let" | "let*" | "letrec" | "letrec*" | "do") {
            let named = h != "do" && items.len() > 2 && is_non_str_atom(&items[1]).is_some();
            let bind_idx = if named { 2 } else { 1 };
            if items.len() > bind_idx {
                let mut out = Vec::with_capacity(items.len());
                out.push(items[0].clone());
                if named {
                    out.push(items[1].clone());
                }
                out.push(lower_bindings(&items[bind_idx], h, &mut map_expr));
                for (offset, rest) in items[bind_idx + 1..].iter().enumerate() {
                    if h == "do" && offset == 0 {
                        if let Node::List(rl) = rest {
                            if rl.open == Some(ListOpen::Bracket) {
                                let mapped = rl.list.iter().map(&mut map_expr).collect();
                                out.push(Node::List(with_paren_list(rl, mapped)));
                                continue;
                            }
                        }
                    }
                    out.push(map_expr(rest));
                }
                return Node::List(with_paren_list(l, out));
            }
        }
        if matches!(h, "cond" | "case") {
            let is_case = h == "case";
            let clause_start = if is_case { 2 } else { 1 };
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().take(clause_start).enumerate() {
                out.push(if i == 0 { item.clone() } else { map_expr(item) });
            }
            for cl in items.iter().skip(clause_start) {
                out.push(lower_clause(cl, is_case, &mut map_expr));
            }
            return Node::List(with_paren_list(l, out));
        }
    }

    if open == ListOpen::Bracket {
        let mut out = Vec::with_capacity(items.len() + 1);
        out.push(plain_atom("vector"));
        for item in items {
            out.push(map_expr(item));
        }
        return Node::List(with_paren_list(l, out));
    }
    if open == ListOpen::Brace {
        return Node::List(lower_brace(l, &mut map_expr, allow_curly_infix));
    }

    let out = items.iter().map(&mut map_expr).collect();
    Node::List(with_paren_list(l, out))
}

pub fn normalize_polyglot_scheme(forms: &[Node], opts: &NormalizePolyglotOptions) -> Vec<Node> {
    forms
        .iter()
        .map(|f| map_expr_node(f, opts.allow_curly_infix, opts.lower_containers_in_quote))
        .collect()
}
