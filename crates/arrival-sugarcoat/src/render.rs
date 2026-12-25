use crate::SugarcoatError;
use arrival_syntax::{
    AtomNode, LineIndex, ListNode, ListOpen, Node, NormalizePolyglotOptions, TokenFlags, TokenKind,
    lex_scheme, normalize_polyglot_scheme, parse_sexprs,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Default line-width budget for both `print_scheme` and `scheme_to_sugarcoat`.
pub const DEFAULT_WIDTH: usize = 120;
const STRING_APPEND_WIDTH: usize = 160;

/// Glyph vocabulary for rendered operators and arrows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Skin {
    #[default]
    Ascii,
    Math,
}

/// Configuration for the Scheme -> Sugarcoat renderer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SugarcoatOpts {
    pub width: usize,
    pub neoteric: bool,
    pub curly: bool,
    pub kwarg_heads: BTreeSet<String>,
    pub skin: Skin,
    pub nil_glyph: bool,
    pub str_tolerant: bool,
}

impl Default for SugarcoatOpts {
    fn default() -> Self {
        let mut kwarg_heads = BTreeSet::new();
        kwarg_heads.insert("dict".to_string());
        Self {
            width: DEFAULT_WIDTH,
            neoteric: false,
            curly: true,
            kwarg_heads,
            skin: Skin::Ascii,
            nil_glyph: false,
            str_tolerant: true,
        }
    }
}

/// One step of a decomposed `c[ad]+r` pair accessor in operand order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PairStep {
    Pull { pull: usize },
    Drop { drop: usize },
}

/// Decompose a `c[ad]+r` accessor word into its pull/drop chain in operand order.
pub fn decode_accessor(head: &str) -> Option<Vec<PairStep>> {
    let bytes = head.as_bytes();
    if bytes.len() < 3 || bytes[0] != b'c' || bytes[bytes.len() - 1] != b'r' {
        return None;
    }
    let letters = &bytes[1..bytes.len() - 1];
    if !letters.iter().all(|&b| b == b'a' || b == b'd') {
        return None;
    }
    let mut steps = Vec::new();
    let mut d = 0usize;
    for &ch in letters.iter().rev() {
        if ch == b'd' {
            d += 1;
        } else {
            steps.push(PairStep::Pull { pull: d });
            d = 0;
        }
    }
    if d > 0 {
        steps.push(PairStep::Drop { drop: d });
    }
    Some(steps)
}

/// Inverse of [`decode_accessor`]: convert a pull/drop chain back to a `c[ad]+r` word.
pub fn encode_accessor(steps: &[PairStep]) -> String {
    let mut out = String::from('c');
    for step in steps.iter().rev() {
        match *step {
            PairStep::Pull { pull } => {
                out.push('a');
                for _ in 0..pull {
                    out.push('d');
                }
            }
            PairStep::Drop { drop } => {
                for _ in 0..drop {
                    out.push('d');
                }
            }
        }
    }
    out.push('r');
    out
}

/// Cost of one pair-accessor step in `c[ad]+r` letters.
pub fn accessor_step_letters(step: PairStep) -> usize {
    match step {
        PairStep::Pull { pull } => pull + 1,
        PairStep::Drop { drop } => drop,
    }
}

fn accessor_subscript(head: &str) -> Option<String> {
    let steps = decode_accessor(head)?;
    let mut out = String::new();
    for step in steps {
        match step {
            PairStep::Pull { pull } => {
                out.push('[');
                out.push_str(&pull.to_string());
                out.push(']');
            }
            PairStep::Drop { drop } => {
                out.push('[');
                out.push_str(&drop.to_string());
                out.push_str(":]");
            }
        }
    }
    Some(out)
}

/// Lower Arrival polyglot supersets and free `[]`/`{}` containers to R7RS-shaped nodes.
pub fn normalize_polyglot(forms: &[Node]) -> Vec<Node> {
    normalize_polyglot_scheme(
        forms,
        &NormalizePolyglotOptions {
            allow_curly_infix: true,
            lower_containers_in_quote: true,
        },
    )
}

/// Structural equality on parsed trees (atom text + string-ness; list shape).
pub fn node_eq(a: &Node, b: &Node) -> bool {
    match (a, b) {
        (Node::Atom(x), Node::Atom(y)) => {
            x.atom == y.atom && x.is_str.unwrap_or(false) == y.is_str.unwrap_or(false)
        }
        (Node::List(x), Node::List(y)) => {
            x.list.len() == y.list.len() && x.list.iter().zip(&y.list).all(|(l, r)| node_eq(l, r))
        }
        _ => false,
    }
}

fn is_str_atom(nd: &Node) -> Option<&str> {
    match nd {
        Node::Atom(a) if a.is_str.unwrap_or(false) => Some(a.atom.as_str()),
        _ => None,
    }
}

fn is_sym_atom(nd: &Node) -> Option<&str> {
    match nd {
        Node::Atom(a) if !a.is_str.unwrap_or(false) => Some(a.atom.as_str()),
        _ => None,
    }
}

fn is_atom(nd: &Node) -> bool {
    matches!(nd, Node::Atom(_))
}

fn as_list(nd: &Node) -> Option<&ListNode> {
    match nd {
        Node::List(l) => Some(l),
        Node::Atom(_) => None,
    }
}

fn is_keyword(nd: &Node) -> bool {
    is_sym_atom(nd).is_some_and(|s| s.starts_with(':') && s.len() > 1)
}

fn quote_prefix(head: &str) -> Option<&'static str> {
    match head {
        "quote" => Some("'"),
        "quasiquote" => Some("`"),
        "unquote" => Some(","),
        "unquote-splicing" => Some(",@"),
        _ => None,
    }
}

fn is_quote_form(items: &[Node]) -> Option<(&'static str, &Node)> {
    if items.len() != 2 {
        return None;
    }
    let pre = quote_prefix(is_sym_atom(&items[0])?)?;
    Some((pre, &items[1]))
}

fn is_empty_quote(items: &[Node]) -> bool {
    items.len() == 2
        && is_sym_atom(&items[0]) == Some("quote")
        && matches!(&items[1], Node::List(l) if l.list.is_empty())
}

fn has_dot(items: &[Node]) -> bool {
    items.iter().any(|it| is_sym_atom(it) == Some("."))
}

fn is_infix_op(op: &str) -> bool {
    matches!(
        op,
        "+" | "-"
            | "*"
            | "/"
            | "<"
            | ">"
            | "<="
            | ">="
            | "lt"
            | "gt"
            | "lte"
            | "gte"
            | "modulo"
            | "quotient"
            | "remainder"
            | "="
            | "equal?"
            | "eq?"
            | "eqv?"
            | "and"
            | "or"
    )
}

fn is_math_infix_op(op: &str) -> bool {
    matches!(op, "member" | "compose")
}

fn glyph_of<'a>(op: &'a str, o: &SugarcoatOpts) -> &'a str {
    if o.skin == Skin::Math {
        match op {
            "equal?" => return "≡",
            "and" => return "∧",
            "or" => return "∨",
            "eq?" => return "≈",
            "eqv?" => return "≃",
            "<=" => return "≤",
            ">=" => return "≥",
            "member" => return "∈",
            "compose" => return "∘",
            _ => {}
        }
    }
    match op {
        "equal?" => "==",
        "lt" => "<",
        "gt" => ">",
        "lte" => "<=",
        "gte" => ">=",
        other => other,
    }
}

fn lam_arrow(o: &SugarcoatOpts) -> &'static str {
    if o.skin == Skin::Math { "↦" } else { "=>" }
}

fn cond_arrow(o: &SugarcoatOpts) -> &'static str {
    if o.skin == Skin::Math { "⇀" } else { "=?>" }
}

fn neg_glyph(op: &str) -> Option<&'static str> {
    match op {
        "=" => Some("≠"),
        "equal?" => Some("≢"),
        "eq?" => Some("≉"),
        "eqv?" => Some("≄"),
        _ => None,
    }
}

fn neg_comparison<'a>(items: &'a [Node], o: &SugarcoatOpts) -> Option<(&'static str, &'a [Node])> {
    if o.skin != Skin::Math || items.len() != 2 || is_sym_atom(&items[0]) != Some("not") {
        return None;
    }
    let inner = as_list(&items[1])?;
    if inner.list.len() < 3 {
        return None;
    }
    let glyph = neg_glyph(is_sym_atom(&inner.list[0])?)?;
    Some((glyph, &inner.list[1..]))
}

fn prec_of(op: &str) -> u8 {
    match op {
        "or" => 1,
        "and" => 2,
        "=" | "equal?" | "eq?" | "eqv?" | "<" | ">" | "<=" | ">=" | "lt" | "gt" | "lte"
        | "gte" | "member" => 3,
        "+" | "-" => 4,
        "*" | "/" | "modulo" | "quotient" | "remainder" | "compose" => 5,
        _ => 3,
    }
}

fn is_assoc_infix(op: &str) -> bool {
    matches!(op, "and" | "or")
}

fn flatten_assoc_operands<'a>(op: &str, operands: &'a [Node], out: &mut Vec<&'a Node>) {
    if !is_assoc_infix(op) {
        out.extend(operands.iter());
        return;
    }
    for x in operands {
        if let Some(l) = as_list(x) {
            if l.list.len() >= 3 && is_sym_atom(&l.list[0]) == Some(op) {
                flatten_assoc_operands(op, &l.list[1..], out);
                continue;
            }
        }
        out.push(x);
    }
}

fn may_elide_infix_braces(child_op: &str, parent_op: Option<&str>, parent_prec: u8) -> bool {
    let op_prec = prec_of(child_op);
    if parent_op == Some(child_op) && is_assoc_infix(child_op) {
        return true;
    }
    if let Some(p_op) = parent_op {
        if is_assoc_infix(child_op) && is_assoc_infix(p_op) && child_op != p_op {
            return false;
        }
    }
    op_prec > parent_prec
}

fn neg_content(glyph: &str, operands: &[Node], o: &SugarcoatOpts) -> String {
    let sep = format!(" {glyph} ");
    operands
        .iter()
        .map(|x| infix_operand(x, 3, None, o))
        .collect::<Vec<_>>()
        .join(&sep)
}

fn infix_content(items: &[Node], o: &SugarcoatOpts) -> String {
    let op = is_sym_atom(&items[0]).unwrap_or("");
    let my_prec = prec_of(op);
    let mut operands = Vec::new();
    flatten_assoc_operands(op, &items[1..], &mut operands);
    let sep = format!(" {} ", glyph_of(op, o));
    operands
        .iter()
        .map(|x| infix_operand(x, my_prec, Some(op), o))
        .collect::<Vec<_>>()
        .join(&sep)
}

fn infix_operand(nd: &Node, parent_prec: u8, parent_op: Option<&str>, o: &SugarcoatOpts) -> String {
    if let Some(l) = as_list(nd) {
        if let Some((glyph, operands)) = neg_comparison(&l.list, o) {
            let content = neg_content(glyph, operands, o);
            return if 3 <= parent_prec {
                format!("{{{content}}}")
            } else {
                content
            };
        }
        if l.list.len() >= 3 && is_infix(&l.list, o) {
            let child_op = is_sym_atom(&l.list[0]).unwrap_or("");
            let content = infix_content(&l.list, o);
            return if may_elide_infix_braces(child_op, parent_op, parent_prec) {
                content
            } else {
                format!("{{{content}}}")
            };
        }
    }
    inline_sugarcoat(nd, o)
}

fn is_arrow_lambda(items: &[Node]) -> bool {
    items.len() == 3 && is_sym_atom(&items[0]) == Some("lambda") && matches!(&items[1], Node::List(_))
}

fn inline_arrow_body(nd: &Node, o: &SugarcoatOpts) -> String {
    infix_operand(nd, 0, Some("=>"), o)
}

fn is_require_prompt(nd: &Node) -> bool {
    let Some(l) = as_list(nd) else {
        return false;
    };
    l.list.len() == 2
        && is_sym_atom(&l.list[0]) == Some("require")
        && is_str_atom(&l.list[1]).is_some_and(|s| s.ends_with(".prompt"))
}

fn is_kwarg_head(items: &[Node], o: &SugarcoatOpts) -> bool {
    let Some(first) = items.first() else {
        return false;
    };
    is_sym_atom(first).is_some_and(|s| o.kwarg_heads.contains(s)) || is_require_prompt(first)
}

fn is_infix(items: &[Node], o: &SugarcoatOpts) -> bool {
    if !o.curly || items.len() < 3 || has_dot(items) {
        return false;
    }
    let Some(op) = is_sym_atom(&items[0]) else {
        return false;
    };
    (is_infix_op(op) || (o.skin == Skin::Math && is_math_infix_op(op))) && !is_kwarg_head(items, o)
}

fn is_at_text_head(h: &str) -> bool {
    matches!(h, "str" | "string-append")
}

pub(crate) fn is_interp_id_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '_' | '!' | '$' | '%' | '&' | '*' | '/' | ':' | '<' | '=' | '>' | '?' | '^' | '~' | '+' | '-'
        )
}

fn is_interp_id(s: &str) -> bool {
    !s.is_empty() && s.chars().all(is_interp_id_char)
}

pub(crate) fn is_ident_start_char(c: char) -> bool {
    c.is_ascii_alphabetic()
        || matches!(
            c,
            '!' | '$' | '%' | '&' | '*' | '/' | ':' | '<' | '=' | '>' | '?' | '^' | '_' | '~'
        )
}

fn unescape_scheme(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn strip_coercion(nd: &Node) -> &Node {
    if let Some(l) = as_list(nd) {
        if l.list.len() == 2
            && matches!(
                is_sym_atom(&l.list[0]),
                Some("number->string" | "symbol->string" | "->string")
            )
        {
            return &l.list[1];
        }
    }
    nd
}

fn bare_interp_accessor(nd: &Node, o: &SugarcoatOpts) -> Option<String> {
    let (base, steps, emit) = peel_chain(nd, o);
    if !emit || steps.is_empty() {
        return None;
    }
    if !steps.iter().all(|s| matches!(s, RStep::Sub(_))) {
        return None;
    }
    let name = is_sym_atom(base)?;
    if !is_interp_id(name) {
        return None;
    }
    let mut out = String::with_capacity(name.len() + 8);
    out.push('@');
    out.push_str(name);
    for step in steps {
        if let RStep::Sub(sub) = step {
            out.push_str(&sub);
        }
    }
    Some(out)
}

fn bare_at_interp_surface(sugar: &str) -> bool {
    let Some(first) = sugar.chars().next() else {
        return false;
    };
    is_interp_id_char(first) && !matches!(first, '(' | '{' | '@')
}

fn interp_piece(p: &Node, next: Option<&Node>, o: &SugarcoatOpts) -> Option<String> {
    if let Node::Atom(a) = p {
        if a.is_str.unwrap_or(false) || !is_interp_id(&a.atom) {
            return None;
        }
        let glue = next
            .and_then(is_str_atom)
            .map(unescape_scheme)
            .and_then(|s| s.chars().next())
            .is_some_and(is_interp_id_char);
        return Some(if glue {
            format!("@|{}|", a.atom)
        } else {
            format!("@{}", a.atom)
        });
    }
    if let Some(bare) = bare_interp_accessor(p, o) {
        return Some(bare);
    }
    let list = as_list(p)?;
    if let Some(nested) = render_at_expr(&list.list, o) {
        return Some(nested);
    }
    let sugar = inline_sugarcoat(p, o);
    if bare_at_interp_surface(&sugar) {
        return Some(format!("@{sugar}"));
    }
    if sugar.starts_with('(') && sugar.ends_with(')') {
        return Some(format!("@{sugar}"));
    }
    Some(format!("@{}", inline_scheme(p)))
}

fn render_at_expr(items: &[Node], o: &SugarcoatOpts) -> Option<String> {
    if !o.curly {
        return None;
    }
    let raw_head = is_sym_atom(items.first()?)?;
    if !is_at_text_head(raw_head) {
        return None;
    }
    let head = if o.str_tolerant && raw_head == "string-append" {
        "str"
    } else {
        raw_head
    };
    let parts: Vec<&Node> = items[1..]
        .iter()
        .map(|p| if o.str_tolerant { strip_coercion(p) } else { p })
        .collect();
    if parts.is_empty() {
        return None;
    }
    let mut prev_was_str = false;
    let mut saw_literal = false;
    let mut saw_prose = false;
    let mut saw_interp = false;
    let mut body = String::new();

    for (k, &p) in parts.iter().enumerate() {
        if let Some(atom_str) = is_str_atom(p) {
            if prev_was_str {
                return None;
            }
            prev_was_str = true;
            let raw = unescape_scheme(atom_str);
            if raw.chars().any(|c| matches!(c, '\n' | '\r' | '@' | '{' | '}')) {
                return None;
            }
            if !raw.is_empty() {
                saw_literal = true;
            }
            if raw.contains(' ') || raw.contains('"') {
                saw_prose = true;
            }
            body.push_str(&raw);
        } else {
            prev_was_str = false;
            let piece = interp_piece(p, parts.get(k + 1).copied(), o)?;
            saw_interp = true;
            body.push_str(&piece);
        }
    }

    if !saw_literal || (!saw_prose && !saw_interp) {
        return None;
    }
    Some(if head == "str" {
        format!("@{{{body}}}")
    } else {
        format!("@{head}{{{body}}}")
    })
}

fn render_at_dedent_block(nd: &Node, col: usize, o: &SugarcoatOpts) -> Option<String> {
    if !o.curly {
        return None;
    }
    let items = &as_list(nd)?.list;
    let h0 = is_sym_atom(items.first()?)?;
    if h0 != "str" && !(o.str_tolerant && h0 == "string-append") {
        return None;
    }
    let parts: Vec<&Node> = items[1..]
        .iter()
        .map(|p| if o.str_tolerant { strip_coercion(p) } else { p })
        .collect();
    if parts.is_empty() {
        return None;
    }
    let mut prev_was_str = false;
    let mut has_newline = false;
    let mut joined = String::new();
    for (k, &p) in parts.iter().enumerate() {
        if let Some(atom_str) = is_str_atom(p) {
            if prev_was_str {
                return None;
            }
            prev_was_str = true;
            let raw = unescape_scheme(atom_str);
            if raw.contains('@') || raw.contains('{') || raw.contains('}') {
                return None;
            }
            if raw.contains('\n') {
                has_newline = true;
            }
            joined.push_str(&raw);
        } else {
            prev_was_str = false;
            let piece = interp_piece(p, parts.get(k + 1).copied(), o)?;
            joined.push_str(&piece);
        }
    }
    if !has_newline {
        return None;
    }
    let lines: Vec<&str> = joined.split('\n').collect();
    let mut vmin = usize::MAX;
    for line in lines.iter().skip(1) {
        if line.trim().is_empty() {
            continue;
        }
        let ws = line.chars().take_while(|&c| c == ' ' || c == '\t').count();
        vmin = vmin.min(ws);
    }
    if vmin == usize::MAX {
        return None;
    }
    if vmin > 0 {
        return Some(format!("@{{{}}}", lines.join("\n")));
    }
    let pad = " ".repeat(col + 2);
    let body = lines
        .iter()
        .enumerate()
        .map(|(k, ln)| {
            if k == 0 || ln.trim().is_empty() {
                (*ln).to_string()
            } else {
                format!("{pad}{ln}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some(format!("@dedent{{{body}}}"))
}

/// Collect kwarg-taking heads: `dict` plus any name bound to `(require "...prompt")`.
pub fn collect_kwarg_heads(forms: &[Node]) -> BTreeSet<String> {
    let mut heads = BTreeSet::new();
    heads.insert("dict".to_string());
    for f in forms {
        let Some(l) = as_list(f) else {
            continue;
        };
        if l.list.len() < 3 {
            continue;
        }
        if is_sym_atom(&l.list[0]) == Some("define") {
            if let Some(name) = is_sym_atom(&l.list[1]) {
                if is_require_prompt(&l.list[2]) {
                    heads.insert(name.to_string());
                }
            }
        }
    }
    heads
}

fn esc_sym(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for k in 0..chars.len() {
        let c = chars[k];
        let prev = if k > 0 { Some(chars[k - 1]) } else { None };
        let next = chars.get(k + 1).copied();
        if c == '.'
            && k > 0
            && prev != Some('.')
            && next != Some('.')
            && next.is_some_and(|nc| is_ident_start_char(nc) && !nc.is_ascii_digit())
        {
            out.push_str(r"\.");
        } else {
            out.push(c);
        }
    }
    out
}

fn is_never_method(op: &str) -> bool {
    matches!(
        op,
        "quote"
            | "quasiquote"
            | "unquote"
            | "unquote-splicing"
            | "lambda"
            | "named-lambda"
            | "define"
            | "define-values"
            | "define-syntax"
            | "define-record-type"
            | "if"
            | "cond"
            | "case"
            | "when"
            | "unless"
            | "and"
            | "or"
            | "begin"
            | "do"
            | "set!"
            | "not"
            | "let"
            | "let*"
            | "letrec"
            | "letrec*"
            | "let-values"
            | "let*-values"
            | "let-syntax"
            | "letrec-syntax"
            | "else"
            | "=>"
            | "delay"
            | "delay-force"
            | "parameterize"
            | "guard"
            | "syntax-rules"
            | "@"
            | "+"
            | "-"
            | "*"
            | "/"
            | "<"
            | ">"
            | "<="
            | ">="
            | "="
            | "equal?"
            | "eq?"
            | "eqv?"
            | "modulo"
            | "quotient"
            | "remainder"
    )
}

fn is_element_hof(op: &str) -> bool {
    matches!(
        op,
        "map"
            | "filter"
            | "for-each"
            | "find"
            | "find-tail"
            | "remove"
            | "partition"
            | "count"
            | "filter-map"
            | "append-map"
            | "take-while"
            | "drop-while"
            | "any"
            | "every"
            | "list-index"
    )
}

fn is_plain_method_op(nd: &Node) -> Option<&str> {
    let s = is_sym_atom(nd)?;
    if !is_never_method(s) && !s.starts_with(':') && decode_accessor(s).is_none() {
        Some(s)
    } else {
        None
    }
}

fn should_flip_unary(op: &str) -> bool {
    op.ends_with('?')
        || op.contains("->")
        || matches!(
            op,
            "length" | "reverse" | "abs" | "string-length" | "string-upcase" | "string-downcase"
        )
}

fn is_relational_predicate(op: &str) -> bool {
    let bytes = op.as_bytes();
    let n = bytes.len();
    if n < 2 || bytes[n - 1] != b'?' {
        return false;
    }
    if matches!(bytes[n - 2], b'<' | b'>' | b'=') {
        return true;
    }
    n >= 3 && bytes[n - 2] == b'=' && matches!(bytes[n - 3], b'<' | b'>' | b'=')
}

fn is_literal_scalar(nd: &Node) -> bool {
    let Some(a) = is_sym_atom(nd) else {
        return false;
    };
    if matches!(a, "#t" | "#f" | "#true" | "#false") || a.starts_with("#\\") {
        return true;
    }
    let rest = a
        .strip_prefix('+')
        .or_else(|| a.strip_prefix('-'))
        .unwrap_or(a);
    let mut chars = rest.chars();
    match chars.next() {
        Some(c) if c.is_ascii_digit() => true,
        Some('.') => chars.next().is_some_and(|c| c.is_ascii_digit()),
        Some('#') => chars
            .next()
            .is_some_and(|c| matches!(c.to_ascii_lowercase(), 'x' | 'b' | 'o' | 'd' | 'e' | 'i')),
        _ => false,
    }
}

fn render_trailing_lambda(lam: &Node, o: &SugarcoatOpts) -> Option<String> {
    let items = &as_list(lam)?.list;
    let params = &as_list(items.get(1)?)?.list;
    let mut names = Vec::with_capacity(params.len());
    for p in params {
        names.push(atom_display_text(p)?);
    }
    let body = items.get(2)?;
    let body_txt = inline_arrow_body(body, o);
    let body_is_arrow = as_list(body).is_some_and(|l| is_arrow_lambda(&l.list));
    let implicit = names.len() == 1 && names[0] == "it" && !body_is_arrow;
    Some(if implicit {
        format!("{{ {body_txt} }}")
    } else {
        format!("{{({}) {} {body_txt}}}", names.join(" "), lam_arrow(o))
    })
}

fn atom_display_text(nd: &Node) -> Option<&str> {
    match nd {
        Node::Atom(a) => Some(a.atom.as_str()),
        Node::List(_) => None,
    }
}

fn text_width(s: &str) -> usize {
    s.chars().count()
}

fn format_brace_body(nd: &Node, col: usize, o: &SugarcoatOpts) -> String {
    let flat = inline_sugarcoat(nd, o);
    let Node::List(l) = nd else {
        return flat;
    };
    if col + text_width(&flat) <= o.width || l.list.len() <= 1 {
        return flat;
    }
    let items = &l.list;
    let head = inline_sugarcoat(&items[0], o);
    let pair = format!("{head} {}", inline_sugarcoat(&items[1], o));
    let pull = is_atom(&items[0]) && items.len() > 2 && col + 1 + text_width(&pair) <= o.width;
    let lead = if pull { pair } else { head };
    let pad = " ".repeat(col + 2);
    let start = if pull { 2 } else { 1 };
    let rest = items[start..]
        .iter()
        .map(|it| format!("{pad}{}", format_brace_body(it, col + 2, o)))
        .collect::<Vec<_>>();
    format!("({lead}\n{})", rest.join("\n"))
}

fn format_braced_method(
    base_flat: &str,
    op: &str,
    lam: &Node,
    args: &[&Node],
    col: usize,
    o: &SugarcoatOpts,
) -> Option<String> {
    let items = &as_list(lam)?.list;
    let params = &as_list(items.get(1)?)?.list;
    let mut names = Vec::with_capacity(params.len());
    for p in params {
        names.push(atom_display_text(p)?);
    }
    let body = items.get(2)?;
    let args_txt = if args.is_empty() {
        String::new()
    } else {
        format!(
            "({})",
            args.iter()
                .map(|a| inline_sugarcoat(a, o))
                .collect::<Vec<_>>()
                .join(" ")
        )
    };
    let op_txt = format!(".{}{}", esc_sym(op), args_txt);
    let pad = " ".repeat(col);
    let pad2 = " ".repeat(col + 2);
    let body_flat = inline_sugarcoat(body, o);
    let body_is_arrow = as_list(body).is_some_and(|l| is_arrow_lambda(&l.list));
    let implicit = names.len() == 1 && names[0] == "it" && !body_is_arrow;

    if implicit {
        if col + text_width(base_flat) + text_width(&op_txt) + 3 + text_width(&body_flat) + 1
            <= o.width
        {
            return Some(format!("{base_flat}{op_txt}{{ {body_flat} }}"));
        }
        return Some(format!(
            "{base_flat}{op_txt}{{\n{pad2}{}\n{pad}}}",
            format_brace_body(body, col + 2, o)
        ));
    }
    let head = format!(
        "{base_flat}{op_txt}{{({}) {}",
        names.join(" "),
        lam_arrow(o)
    );
    if col + text_width(&head) + 1 + text_width(&body_flat) + 1 <= o.width {
        return Some(format!("{head} {body_flat}}}"));
    }
    Some(format!(
        "{head}\n{pad2}{}\n{pad}}}",
        format_brace_body(body, col + 2, o)
    ))
}

enum RStep<'a> {
    Sub(String),
    Method {
        op: &'a str,
        lam: Option<&'a Node>,
        args: Vec<&'a Node>,
    },
}

fn as_step<'a>(nd: &'a Node, o: &SugarcoatOpts) -> Option<(&'a Node, RStep<'a>)> {
    let items = &as_list(nd)?.list;
    if let Some(h) = items.first().and_then(is_sym_atom) {
        if matches!(h, "list" | "dict" | "cons" | "vector") || is_at_text_head(h) {
            return None;
        }
    }
    if items.len() == 2 {
        if let Some(h) = is_sym_atom(&items[0]) {
            if let Some(sub) = accessor_subscript(h) {
                return Some((&items[1], RStep::Sub(sub)));
            }
            if is_keyword(&items[0]) {
                return Some((&items[1], RStep::Sub(format!("[{h}]"))));
            }
        }
    }
    if items.len() == 3 && is_sym_atom(&items[0]) == Some("@") {
        return Some((
            &items[1],
            RStep::Sub(format!("[{}]", inline_sugarcoat(&items[2], o))),
        ));
    }
    if items.len() == 3 {
        if let Some(op) = is_plain_method_op(&items[0]) {
            if as_list(&items[1]).is_some_and(|l| is_arrow_lambda(&l.list)) {
                return Some((
                    &items[2],
                    RStep::Method {
                        op,
                        lam: Some(&items[1]),
                        args: Vec::new(),
                    },
                ));
            }
        }
    }
    if items.len() == 3 {
        if let Some(op) = is_plain_method_op(&items[0]) {
            if is_element_hof(op) && (!is_atom(&items[1]) || is_plain_method_op(&items[1]).is_some())
            {
                return Some((
                    &items[2],
                    RStep::Method {
                        op,
                        lam: None,
                        args: vec![&items[1]],
                    },
                ));
            }
        }
    }
    if items.len() == 2 {
        if let Some(op) = is_plain_method_op(&items[0]) {
            return Some((
                &items[1],
                RStep::Method {
                    op,
                    lam: None,
                    args: Vec::new(),
                },
            ));
        }
    }
    if items.len() >= 3 {
        if let Some(op) = is_plain_method_op(&items[0]) {
            if op.ends_with('?') && !is_relational_predicate(op) {
                return Some((
                    &items[items.len() - 1],
                    RStep::Method {
                        op,
                        lam: None,
                        args: items[1..items.len() - 1].iter().collect(),
                    },
                ));
            }
        }
    }
    None
}

fn peel_chain<'a>(nd: &'a Node, o: &SugarcoatOpts) -> (&'a Node, Vec<RStep<'a>>, bool) {
    let mut steps = Vec::new();
    let mut cur = nd;
    while let Some((recv, step)) = as_step(cur, o) {
        if is_literal_scalar(recv) {
            break;
        }
        steps.push(step);
        cur = recv;
    }
    steps.reverse();
    let emit = steps.len() >= 2
        || matches!(
            steps.first(),
            Some(RStep::Sub(_))
                | Some(RStep::Method { lam: Some(_), .. })
        )
        || matches!(
            steps.first(),
            Some(RStep::Method { op, args, .. })
                if should_flip_unary(op) || !args.is_empty()
        );
    (cur, steps, emit)
}

fn step_text(step: &RStep<'_>, o: &SugarcoatOpts) -> String {
    match step {
        RStep::Sub(s) => s.clone(),
        RStep::Method { op, lam, args } => {
            let args_txt = if args.is_empty() {
                String::new()
            } else {
                format!(
                    "({})",
                    args.iter()
                        .map(|a| inline_sugarcoat(a, o))
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            };
            let lam_txt = lam
                .and_then(|l| render_trailing_lambda(l, o))
                .unwrap_or_default();
            format!(".{}{}{}", esc_sym(op), args_txt, lam_txt)
        }
    }
}

fn is_vector_lit(items: &[Node]) -> bool {
    items.first().and_then(is_sym_atom) == Some("vector")
}

fn is_dict_lit(items: &[Node]) -> bool {
    items.first().and_then(is_sym_atom) == Some("dict")
}

/// One-line Sugarcoat rendering without width checks.
pub fn inline_sugarcoat(nd: &Node, o: &SugarcoatOpts) -> String {
    inline_sugarcoat_inner(nd, o, false)
}

fn inline_sugarcoat_inner(nd: &Node, o: &SugarcoatOpts, in_quote: bool) -> String {
    let l = match nd {
        Node::Atom(a) => {
            if a.is_str.unwrap_or(false) {
                return format!("\"{}\"", a.atom);
            }
            if !in_quote && a.atom == "=>" {
                return cond_arrow(o).to_string();
            }
            return esc_sym(&a.atom);
        }
        Node::List(l) => l,
    };
    if matches!(l.open, Some(ListOpen::Vector | ListOpen::Bytevector)) {
        let open = l.open.map_or("(", ListOpen::as_str);
        return format!(
            "{open}{})",
            l.list
                .iter()
                .map(|it| inline_sugarcoat_inner(it, o, in_quote))
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
    let items = &l.list;
    if items.is_empty() {
        return "()".to_string();
    }
    if !in_quote && o.nil_glyph && is_empty_quote(items) {
        return "nil".to_string();
    }
    if let Some((pre, target)) = is_quote_form(items) {
        return format!("{pre}{}", inline_sugarcoat_inner(target, o, true));
    }
    if !in_quote {
        if is_vector_lit(items) {
            return format!(
                "[{}]",
                items[1..]
                    .iter()
                    .map(|it| inline_sugarcoat(it, o))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
        if is_dict_lit(items) {
            return format!(
                "{{{}}}",
                items[1..]
                    .iter()
                    .map(|it| inline_sugarcoat(it, o))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
        }
        if let Some(at) = render_at_expr(items, o) {
            return at;
        }
        if let Some((glyph, operands)) = neg_comparison(items, o) {
            return format!("{{{}}}", neg_content(glyph, operands, o));
        }
        if is_infix(items, o) {
            return format!("{{{}}}", infix_content(items, o));
        }
        if is_arrow_lambda(items) {
            return format!(
                "{{{} {} {}}}",
                inline_sugarcoat(&items[1], o),
                lam_arrow(o),
                inline_arrow_body(&items[2], o)
            );
        }
        let (base, steps, emit) = peel_chain(nd, o);
        if emit {
            let mut out = inline_sugarcoat(base, o);
            for s in &steps {
                out.push_str(&step_text(s, o));
            }
            return out;
        }
        if o.neoteric && !is_kwarg_head(items, o) && !has_dot(items) {
            if let Some(head) = is_sym_atom(&items[0]) {
                if quote_prefix(head).is_none() {
                    return format!(
                        "{head}({})",
                        items[1..]
                            .iter()
                            .map(|it| inline_sugarcoat(it, o))
                            .collect::<Vec<_>>()
                            .join(" ")
                    );
                }
            }
        }
    }
    format!(
        "({})",
        items
            .iter()
            .map(|it| inline_sugarcoat_inner(it, o, in_quote))
            .collect::<Vec<_>>()
            .join(" ")
    )
}

fn is_flat_list(nd: &Node) -> bool {
    matches!(nd, Node::List(l) if !l.list.is_empty() && l.list.iter().all(is_atom))
}

fn is_fn_define(nd: &Node) -> bool {
    let Some(l) = as_list(nd) else {
        return false;
    };
    l.list.len() >= 2
        && matches!(
            is_sym_atom(&l.list[0]),
            Some("define" | "define/overridable")
        )
        && is_flat_list(&l.list[1])
}

fn is_cond_form(nd: &Node) -> bool {
    as_list(nd).is_some_and(|l| l.list.first().and_then(is_sym_atom) == Some("cond"))
}

fn is_if_form(nd: &Node) -> bool {
    as_list(nd).is_some_and(|l| l.list.len() >= 3 && is_sym_atom(&l.list[0]) == Some("if"))
}

fn is_trivial_if(nd: &Node) -> bool {
    as_list(nd).is_some_and(|l| {
        is_if_form(nd) && l.list[1..].iter().all(|a| is_atom(a) || is_flat_list(a))
    })
}

fn is_begin_form(nd: &Node) -> bool {
    as_list(nd).is_some_and(|l| l.list.len() >= 2 && is_sym_atom(&l.list[0]) == Some("begin"))
}

fn is_string_append(nd: &Node) -> bool {
    as_list(nd).is_some_and(|l| l.list.first().and_then(is_sym_atom) == Some("string-append"))
}

fn is_let_head(h: &str) -> bool {
    matches!(h, "let" | "let*" | "letrec" | "letrec*")
}

fn is_let_form(nd: &Node) -> bool {
    as_list(nd).is_some_and(|l| {
        l.list.len() >= 2 && is_sym_atom(&l.list[0]).is_some_and(is_let_head)
    })
}

fn is_binding_shaped(nd: &Node) -> bool {
    as_list(nd).is_some_and(|l| l.list.len() == 2 && is_atom(&l.list[0]))
}

fn is_let_elidable(nd: &Node) -> bool {
    let Some(l) = as_list(nd) else {
        return false;
    };
    if l.list.len() < 2 {
        return false;
    }
    if !is_sym_atom(&l.list[0]).is_some_and(is_let_head) {
        return false;
    }
    let named = is_atom(&l.list[1]) && l.list.len() > 2;
    let bind_idx = if named { 2 } else { 1 };
    let Some(binds) = l.list.get(bind_idx).and_then(as_list) else {
        return false;
    };
    if binds.list.is_empty() || !binds.list.iter().all(is_binding_shaped) {
        return false;
    }
    let body = &l.list[bind_idx + 1..];
    body.len() == 1 || (body.len() > 1 && !is_binding_shaped(&body[0]))
}

fn format_infix(items: &[Node], col: usize, o: &SugarcoatOpts) -> String {
    let op = is_sym_atom(&items[0]).unwrap_or("");
    let operands = &items[1..];
    let mut out = format!("{{{}", format_sugarcoat(&operands[0], col + 1, o));
    let cont_col = col + 2;
    let pad = " ".repeat(cont_col);
    let g = glyph_of(op, o);
    let g_width = text_width(g);
    for operand in &operands[1..] {
        out.push('\n');
        out.push_str(&pad);
        out.push_str(g);
        out.push(' ');
        out.push_str(&format_sugarcoat(operand, cont_col + g_width + 1, o));
    }
    out.push('}');
    out
}

fn with_comments(nd: &Node, body: String, col: usize) -> String {
    let (lead, trail) = match nd {
        Node::Atom(a) => (&a.lead, &a.trail),
        Node::List(l) => (&l.lead, &l.trail),
    };
    let mut out = body;
    if let Some(lead_lines) = lead {
        if !lead_lines.is_empty() {
            let pad = " ".repeat(col);
            let mut prefix = lead_lines.join(&format!("\n{pad}"));
            prefix.push('\n');
            prefix.push_str(&pad);
            prefix.push_str(&out);
            out = prefix;
        }
    }
    if let Some(trail_lines) = trail {
        if !trail_lines.is_empty() {
            out.push_str("  ");
            out.push_str(&trail_lines.join(" "));
        }
    }
    out
}

fn format_quoted_sugarcoat(nd: &Node, col: usize, o: &SugarcoatOpts) -> String {
    let flat = inline_sugarcoat_inner(nd, o, true);
    let Node::List(l) = nd else {
        return flat;
    };
    if col + text_width(&flat) <= o.width
        || l.list.len() <= 1
        || matches!(l.open, Some(ListOpen::Vector | ListOpen::Bytevector))
    {
        return flat;
    }
    let items = &l.list;
    if let Some((pre, target)) = is_quote_form(items) {
        return format!("{pre}{}", format_quoted_sugarcoat(target, col + pre.len(), o));
    }
    let head = inline_sugarcoat_inner(&items[0], o, true);
    let pair = format!("{head} {}", inline_sugarcoat_inner(&items[1], o, true));
    let pull = is_atom(&items[0]) && items.len() > 2 && col + 1 + text_width(&pair) <= o.width;
    let lead = if pull { pair } else { head };
    let pad = " ".repeat(col + 2);
    let start = if pull { 2 } else { 1 };
    let rest = items[start..]
        .iter()
        .map(|it| format!("{pad}{}", format_quoted_sugarcoat(it, col + 2, o)))
        .collect::<Vec<_>>();
    format!("({lead}\n{})", rest.join("\n"))
}

fn format_sugarcoat(nd: &Node, col: usize, o: &SugarcoatOpts) -> String {
    with_comments(nd, format_sugarcoat_core(nd, col, o), col)
}

fn format_sugarcoat_core(nd: &Node, col: usize, o: &SugarcoatOpts) -> String {
    if let Some(at_block) = render_at_dedent_block(nd, col, o) {
        return at_block;
    }
    if let Some(l) = as_list(nd) {
        if let Some(at_inline) = render_at_expr(&l.list, o) {
            return at_inline;
        }
    }
    let flat = inline_sugarcoat(nd, o);
    let budget = if is_string_append(nd) {
        o.width.max(STRING_APPEND_WIDTH)
    } else {
        o.width
    };
    if col + text_width(&flat) <= budget
        && !is_fn_define(nd)
        && !is_cond_form(nd)
        && !is_let_form(nd)
        && (!is_if_form(nd) || is_trivial_if(nd))
        && !is_begin_form(nd)
    {
        return flat;
    }
    let Node::List(l) = nd else {
        return flat;
    };
    if matches!(l.open, Some(ListOpen::Vector | ListOpen::Bytevector)) {
        return flat;
    }
    let items = &l.list;
    if items.is_empty() {
        return "()".to_string();
    }
    if items.len() == 1 {
        return flat;
    }

    if is_fn_define(nd) {
        let pad2 = " ".repeat(col + 2);
        let sig_items = match as_list(&items[1]) {
            Some(sig) => sig
                .list
                .iter()
                .filter_map(atom_display_text)
                .collect::<Vec<_>>()
                .join(" "),
            None => String::new(),
        };
        let head = atom_display_text(&items[0]).unwrap_or("");
        let mut out = vec![format!("{head} ({sig_items})")];
        for body_expr in &items[2..] {
            out.push(format!("{pad2}{}", format_sugarcoat(body_expr, col + 2, o)));
        }
        return out.join("\n");
    }

    if is_let_elidable(nd) {
        let pad2 = " ".repeat(col + 2);
        let pad4 = " ".repeat(col + 4);
        let named = is_atom(&items[1]) && items.len() > 2;
        let bind_idx = if named { 2 } else { 1 };
        let head_tok = atom_display_text(&items[0]).unwrap_or("");
        let head_line = if named {
            format!("{head_tok} {}", atom_display_text(&items[1]).unwrap_or(""))
        } else {
            head_tok.to_string()
        };
        let mut out = vec![head_line];
        if let Some(binds) = as_list(&items[bind_idx]) {
            for b in &binds.list {
                if let Some(bl) = as_list(b) {
                    if bl.list.len() >= 2 {
                        out.push(format!("{pad2}{}", format_sugarcoat(&bl.list[0], col + 2, o)));
                        out.push(format!("{pad4}{}", format_sugarcoat(&bl.list[1], col + 4, o)));
                    }
                }
            }
        }
        for body_expr in &items[bind_idx + 1..] {
            out.push(format!("{pad2}{}", format_sugarcoat(body_expr, col + 2, o)));
        }
        return out.join("\n");
    }

    if is_let_form(nd) {
        let pad2 = " ".repeat(col + 2);
        let named = is_atom(&items[1]);
        let bind_idx = if named { 2 } else { 1 };
        let head = format!(
            "{}{}",
            atom_display_text(&items[0]).unwrap_or(""),
            if named {
                format!(" {}", atom_display_text(&items[1]).unwrap_or(""))
            } else {
                String::new()
            }
        );
        let mut out = Vec::new();
        if let Some(binds_node) = items.get(bind_idx) {
            match as_list(binds_node) {
                None => out.push(format!("{head} {}", inline_sugarcoat(binds_node, o))),
                Some(binds_list) => {
                    if binds_list.list.len() <= 1 {
                        let inner = binds_list
                            .list
                            .iter()
                            .map(|b| match as_list(b) {
                                Some(bl) if bl.list.len() >= 2 => format!(
                                    "({} {})",
                                    atom_display_text(&bl.list[0]).unwrap_or(""),
                                    inline_sugarcoat(&bl.list[1], o)
                                ),
                                _ => inline_sugarcoat(b, o),
                            })
                            .collect::<Vec<_>>()
                            .join(" ");
                        out.push(format!("{head} ({inner})"));
                    } else {
                        let value_pad = " ".repeat(col + 6);
                        out.push(head);
                        let last_idx = binds_list.list.len() - 1;
                        for (i, b) in binds_list.list.iter().enumerate() {
                            let last = i == last_idx;
                            let closer = if last { ")" } else { "" };
                            if let Some(bl) = as_list(b) {
                                if bl.list.len() >= 2 {
                                    let opener = if i == 0 { "((" } else { " (" };
                                    out.push(format!(
                                        "{pad2}{opener}{}",
                                        atom_display_text(&bl.list[0]).unwrap_or("")
                                    ));
                                    out.push(format!(
                                        "{value_pad}{}){closer}",
                                        inline_sugarcoat(&bl.list[1], o)
                                    ));
                                    continue;
                                }
                            }
                            let opener = if i == 0 { "(" } else { " " };
                            out.push(format!("{pad2}{opener}{}{closer}", inline_sugarcoat(b, o)));
                        }
                    }
                }
            }
        }
        if bind_idx + 1 < items.len() {
            for body_expr in &items[bind_idx + 1..] {
                out.push(format!("{pad2}{}", format_sugarcoat(body_expr, col + 2, o)));
            }
        }
        return out.join("\n");
    }

    if is_cond_form(nd) {
        let pad2 = " ".repeat(col + 2);
        let pad4 = " ".repeat(col + 4);
        let mut out = vec!["cond".to_string()];
        for clause in &items[1..] {
            let Some(cl) = as_list(clause) else {
                out.push(format!("{pad2}{}", inline_sugarcoat(clause, o)));
                continue;
            };
            if cl.list.len() < 2 {
                out.push(format!("{pad2}{}", inline_sugarcoat(clause, o)));
                continue;
            }
            if cl.list.len() == 3 && is_sym_atom(&cl.list[1]) == Some("=>") {
                let test_flat = inline_sugarcoat(&cl.list[0], o);
                let recv_flat = inline_sugarcoat(&cl.list[2], o);
                let arrow = cond_arrow(o);
                if col + 2 + text_width(&test_flat) + text_width(arrow) + 2 + text_width(&recv_flat)
                    <= o.width
                {
                    out.push(format!("{pad2}{test_flat} {arrow} {recv_flat}"));
                } else {
                    out.push(format!("{pad2}{test_flat} {arrow}"));
                    out.push(format!("{pad4}{}", format_sugarcoat(&cl.list[2], col + 4, o)));
                }
                continue;
            }
            out.push(format!("{pad2}{}", format_sugarcoat(&cl.list[0], col + 2, o)));
            for cons in &cl.list[1..] {
                out.push(format!("{pad4}{}", format_sugarcoat(cons, col + 4, o)));
            }
        }
        return out.join("\n");
    }

    if let Some((pre, target)) = is_quote_form(items) {
        return format!("{pre}{}", format_quoted_sugarcoat(target, col + pre.len(), o));
    }
    if is_infix(items, o) {
        return format_infix(items, col, o);
    }

    {
        let (base, steps, emit) = peel_chain(nd, o);
        if emit {
            let base_flat = inline_sugarcoat(base, o);
            if col + text_width(&base_flat) <= o.width {
                if steps.len() >= 2 && steps.iter().all(|s| matches!(s, RStep::Method { .. })) {
                    let pad = " ".repeat(col + 2);
                    let mut out = vec![base_flat];
                    for s in &steps {
                        out.push(format!("{pad}{}", step_text(s, o)));
                    }
                    return out.join("\n");
                }
                if steps.len() == 1 {
                    if let RStep::Method {
                        op,
                        lam: Some(lam),
                        args,
                    } = &steps[0]
                    {
                        if let Some(formatted) =
                            format_braced_method(&base_flat, op, lam, args, col, o)
                        {
                            return formatted;
                        }
                    }
                }
            }
        }
    }

    if is_dict_lit(items) {
        let pad = " ".repeat(col + 2);
        let pad4 = " ".repeat(col + 4);
        let mut out = vec!["{".to_string()];
        let mut i = 1;
        while i < items.len() {
            if is_keyword(&items[i]) && i + 1 < items.len() {
                let raw = atom_display_text(&items[i]).unwrap_or("");
                let key_part = format!("{}:", &raw[1..]);
                let v_flat = inline_sugarcoat(&items[i + 1], o);
                if col + 2 + text_width(&key_part) + 1 + text_width(&v_flat) <= o.width {
                    out.push(format!("{pad}{key_part} {v_flat}"));
                } else {
                    out.push(format!("{pad}{key_part}"));
                    out.push(format!(
                        "{pad4}{}",
                        format_sugarcoat(&items[i + 1], col + 4, o)
                    ));
                }
                i += 2;
            } else {
                out.push(format!("{pad}{}", format_sugarcoat(&items[i], col + 2, o)));
                i += 1;
            }
        }
        out.push(format!("{}}}", " ".repeat(col)));
        return out.join("\n");
    }

    if is_vector_lit(items) {
        let pad = " ".repeat(col + 2);
        let mut out = vec!["[".to_string()];
        for el in &items[1..] {
            out.push(format!("{pad}{}", format_sugarcoat(el, col + 2, o)));
        }
        out.push(format!("{}]", " ".repeat(col)));
        return out.join("\n");
    }

    if is_kwarg_head(items, o) && is_sym_atom(&items[0]) != Some("dict") {
        let mut line = inline_sugarcoat(&items[0], o);
        let mut i = 1;
        if i < items.len() && !is_keyword(&items[i]) {
            let a1 = inline_sugarcoat(&items[i], o);
            if col + text_width(&line) + 1 + text_width(&a1) <= o.width {
                line.push(' ');
                line.push_str(&a1);
                i += 1;
            }
        }
        let pad = " ".repeat(col + 2);
        let pad4 = " ".repeat(col + 4);
        let mut out = vec![line];
        while i < items.len() {
            if is_keyword(&items[i]) && i + 1 < items.len() {
                let raw = atom_display_text(&items[i]).unwrap_or("");
                let key_part = format!("{}:", &raw[1..]);
                let v_flat = inline_sugarcoat(&items[i + 1], o);
                if col + 2 + text_width(&key_part) + 1 + text_width(&v_flat) <= o.width {
                    out.push(format!("{pad}{key_part} {v_flat}"));
                } else {
                    out.push(format!("{pad}{key_part}"));
                    out.push(format!(
                        "{pad4}{}",
                        format_sugarcoat(&items[i + 1], col + 4, o)
                    ));
                }
                i += 2;
            } else {
                out.push(format!("{pad}{}", format_sugarcoat(&items[i], col + 2, o)));
                i += 1;
            }
        }
        return out.join("\n");
    }

    let head_flat = inline_sugarcoat(&items[0], o);
    let head_fits = col + text_width(&head_flat) <= o.width;
    let mut line = if head_fits {
        head_flat.clone()
    } else {
        format_sugarcoat(&items[0], col, o)
    };
    let mut idx = 1;
    if head_fits && items.len() > 2 && !is_begin_form(nd) {
        let a1 = inline_sugarcoat(&items[1], o);
        if col + text_width(&head_flat) + 1 + text_width(&a1) <= o.width {
            line.push(' ');
            line.push_str(&a1);
            idx = 2;
        }
    }
    let pad = " ".repeat(col + 2);
    let mut out = vec![line];
    for item in &items[idx..] {
        out.push(format!("{pad}{}", format_sugarcoat(item, col + 2, o)));
    }
    out.join("\n")
}

/// Single-line canonical Scheme serialization of a [`Node`].
pub fn inline_scheme(nd: &Node) -> String {
    match nd {
        Node::Atom(AtomNode {
            atom, is_str, ..
        }) => {
            if is_str.unwrap_or(false) {
                format!("\"{atom}\"")
            } else {
                atom.clone()
            }
        }
        Node::List(ListNode { list, open, .. }) => {
            let inner = list
                .iter()
                .map(inline_scheme)
                .collect::<Vec<_>>()
                .join(" ");
            match open {
                Some(ListOpen::Vector) => format!("#({inner})"),
                Some(ListOpen::Bytevector) => format!("#u8({inner})"),
                _ => format!("({inner})"),
            }
        }
    }
}

/// Pretty prefix-only Scheme serialization of a [`Node`].
pub fn print_scheme(node: &Node) -> String {
    print_scheme_at(node, 0, DEFAULT_WIDTH)
}

pub(crate) fn print_scheme_at(node: &Node, col: usize, width: usize) -> String {
    let flat = inline_scheme(node);
    let Node::List(l) = node else {
        return flat;
    };
    if col + text_width(&flat) <= width || l.list.len() <= 1 {
        return flat;
    }
    let items = &l.list;
    let head = inline_scheme(&items[0]);
    let pair = format!("{head} {}", inline_scheme(&items[1]));
    let pull = is_atom(&items[0]) && items.len() > 2 && col + 1 + text_width(&pair) <= width;
    let lead = if pull { pair } else { head };
    let pad = " ".repeat(col + 2);
    let start = if pull { 2 } else { 1 };
    let rest = items[start..]
        .iter()
        .map(|it| format!("{pad}{}", print_scheme_at(it, col + 2, width)))
        .collect::<Vec<_>>();
    format!("({lead}\n{})", rest.join("\n"))
}

/// Pretty canonical Scheme serialization of a slice of top-level forms, blank-line separated.
pub fn print_scheme_forms(forms: &[Node]) -> String {
    forms
        .iter()
        .map(print_scheme)
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn params_include_nil(nd: &Node) -> bool {
    match nd {
        Node::Atom(_) => is_sym_atom(nd) == Some("nil"),
        Node::List(l) => l.list.iter().any(|p| is_sym_atom(p) == Some("nil")),
    }
}

fn binds_nil_to_non_empty(nd: &Node) -> bool {
    let Some(l) = as_list(nd) else {
        return false;
    };
    let items = &l.list;
    if items.is_empty() {
        return false;
    }
    let h = is_sym_atom(&items[0]);
    if h == Some("define") && items.len() >= 2 {
        let name = &items[1];
        if is_sym_atom(name) == Some("nil") {
            let agrees = items
                .get(2)
                .and_then(as_list)
                .is_some_and(|val| is_empty_quote(&val.list));
            if !agrees {
                return true;
            }
        }
        if !is_atom(name) && params_include_nil(name) {
            return true;
        }
    }
    if matches!(h, Some("lambda" | "named-lambda")) {
        let idx = if h == Some("lambda") { 1 } else { 2 };
        if items.get(idx).is_some_and(params_include_nil) {
            return true;
        }
    }
    if matches!(h, Some("let" | "let*" | "letrec" | "letrec*" | "do")) && items.len() >= 2 {
        if is_sym_atom(&items[1]) == Some("nil") {
            return true;
        }
        let bind_idx = if is_atom(&items[1]) { 2 } else { 1 };
        if let Some(binds) = items.get(bind_idx).and_then(as_list) {
            for b in &binds.list {
                if let Some(bl) = as_list(b) {
                    if bl.list.first().and_then(is_sym_atom) == Some("nil") {
                        return true;
                    }
                }
            }
        }
    }
    items.iter().any(binds_nil_to_non_empty)
}

/// True unless `nil` is bound to a non-empty value somewhere in `forms`.
pub fn collect_nil_allowed(forms: &[Node]) -> bool {
    !forms.iter().any(binds_nil_to_non_empty)
}

/// Render already-parsed Scheme nodes as blank-line-separated Sugarcoat forms.
pub fn render_forms_as_sugarcoat(forms: &[Node], opts: &SugarcoatOpts) -> String {
    forms
        .iter()
        .map(|f| format_sugarcoat(f, 0, opts))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn is_i_expr_head(sym: &str) -> bool {
    matches!(
        sym,
        "define"
            | "let"
            | "let*"
            | "letrec"
            | "letrec*"
            | "if"
            | "cond"
            | "case"
            | "lambda"
            | "begin"
            | "do"
            | "when"
            | "unless"
            | "and"
            | "or"
    )
}

fn ends_with_dot_word(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let Some(dot_pos) = bytes.iter().rposition(|&b| b == b'.') else {
        return false;
    };
    dot_pos + 1 < bytes.len()
        && bytes[dot_pos + 1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

/// True when `src` uses Sugarcoat orthography that the Scheme parser cannot recover
/// on its own (I-expressions, at-expressions, arrow-lambda braces, method-dot calls,
/// cond receiver arrows).
pub fn surface_needs_sugar_reader(src: &str) -> bool {
    let lexed = lex_scheme(
        src,
        &arrival_syntax::LexOptions {
            tolerant: true,
            ..Default::default()
        },
    );
    let tokens = &lexed.tokens;
    let lines = LineIndex::new(src);
    let mut stack: Vec<char> = Vec::new();
    let mut has_top_level_bare_head = false;
    let mut last_line: Option<u32> = None;

    for (idx, tok) in tokens.iter().enumerate() {
        let next = tokens.get(idx + 1);
        let start_lc = lines.offset_to_line_col(i64::from(tok.span[0]));
        let is_line_first = last_line != Some(start_lc.line);
        if is_line_first {
            if stack.is_empty() && tok.kind == TokenKind::Symbol && is_i_expr_head(&tok.raw) {
                has_top_level_bare_head = true;
            }
            last_line = Some(start_lc.line);
        }

        if tok.kind == TokenKind::Symbol {
            if tok.raw.starts_with('@') && tok.raw.len() > 1 && tok.raw != "@?" {
                return true;
            }
            if tok.raw == "@" {
                if let Some(nt) = next {
                    if (nt.flags & TokenFlags::ADJACENT_TO_PREV) != 0
                        && matches!(nt.kind, TokenKind::LBrace | TokenKind::LParen)
                    {
                        return true;
                    }
                }
            }
            if matches!(tok.raw.as_str(), "↦" | "=?>" | "⇀" | "⇸") {
                return true;
            }
            if tok.raw == "=>" && stack.last() == Some(&'{') {
                return true;
            }
            if let Some(nt) = next {
                if (nt.flags & TokenFlags::ADJACENT_TO_PREV) != 0
                    && matches!(
                        nt.kind,
                        TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace
                    )
                    && !tok.raw.starts_with("..")
                    && ends_with_dot_word(&tok.raw)
                {
                    return true;
                }
            }
        }

        match tok.kind {
            TokenKind::LParen
            | TokenKind::LBracket
            | TokenKind::VectorOpen
            | TokenKind::BytevectorOpen => stack.push('('),
            TokenKind::LBrace => stack.push('{'),
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                stack.pop();
            }
            _ => {}
        }
    }

    has_top_level_bare_head
}

/// Render a source file's top-level forms as Sugarcoat using default options.
pub fn scheme_to_sugarcoat(src: &str) -> Result<String, SugarcoatError> {
    let forms = parse_for_sugarcoat(src)?;
    let opts = SugarcoatOpts {
        kwarg_heads: collect_kwarg_heads(&forms),
        nil_glyph: collect_nil_allowed(&forms),
        ..SugarcoatOpts::default()
    };
    Ok(render_forms_as_sugarcoat(&forms, &opts))
}

/// Render a source file's top-level forms as Sugarcoat using caller-supplied options.
pub fn scheme_to_sugarcoat_with_opts(
    src: &str,
    opts: &SugarcoatOpts,
) -> Result<String, SugarcoatError> {
    let forms = parse_for_sugarcoat(src)?;
    Ok(render_forms_as_sugarcoat(&forms, opts))
}

fn parse_for_sugarcoat(src: &str) -> Result<Vec<Node>, SugarcoatError> {
    if surface_needs_sugar_reader(src) {
        crate::read::read_sugarcoat(src)
    } else {
        Ok(normalize_polyglot(&parse_sexprs(src)?))
    }
}

#[cfg(test)]
mod wave0_regression_tests {
    use super::*;
    use crate::read::read_sugarcoat_expr;

    #[test]
    fn comp_03_3_double_quoted_empty_list_roundtrips_without_nil_corruption() {
        let rendered = scheme_to_sugarcoat("''()").unwrap();
        assert_eq!(rendered, "''()");
        let reparsed = read_sugarcoat_expr(&rendered).unwrap();
        assert_eq!(print_scheme(&reparsed), "(quote (quote ()))");

        let nested = scheme_to_sugarcoat("'(1 '())").unwrap();
        assert_eq!(nested, "'(1 '())");
        let reparsed_nested = read_sugarcoat_expr(&nested).unwrap();
        assert_eq!(print_scheme(&reparsed_nested), "(quote (1 (quote ())))");

        let quoted_car = scheme_to_sugarcoat("'(car x)").unwrap();
        assert_eq!(quoted_car, "'(car x)");
        let reparsed_car = read_sugarcoat_expr(&quoted_car).unwrap();
        assert_eq!(print_scheme(&reparsed_car), "(quote (car x))");

        let quoted_add = scheme_to_sugarcoat("'(+ 1 2)").unwrap();
        assert_eq!(quoted_add, "'(+ 1 2)");
        let reparsed_add = read_sugarcoat_expr(&quoted_add).unwrap();
        assert_eq!(print_scheme(&reparsed_add), "(quote (+ 1 2))");

        // Unquoted empty list still renders as `nil` when not shadowed.
        assert_eq!(scheme_to_sugarcoat("'()").unwrap(), "nil");
    }
}
