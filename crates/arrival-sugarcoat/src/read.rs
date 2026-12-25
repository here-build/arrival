use crate::SugarcoatError;
use crate::render::{
    PairStep, accessor_step_letters, encode_accessor, is_ident_start_char, is_interp_id_char,
    node_eq, normalize_polyglot, print_scheme,
};
use arrival_syntax::{
    AtomNode, ListNode, Node, ParseSyntaxOptions, Span, encode_scheme_string, parse_sexprs,
    parse_syntax,
};

/// R7RS `(scheme cxr)` maximum accessor-word depth (`car` .. `cddddr`).
pub const R7RS_ACCESSOR_DEPTH: usize = 4;

/// Options for [`read_sugarcoat_with_opts`] and [`sugarcoat_to_scheme_with_opts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadOpts {
    /// Maximum fused `c[ad]+r` letter count. Use `usize::MAX` for unbounded fusion.
    pub accessor_depth: usize,
}

impl Default for ReadOpts {
    fn default() -> Self {
        Self {
            accessor_depth: R7RS_ACCESSOR_DEPTH,
        }
    }
}

fn syntax_err(msg: impl Into<String>) -> SugarcoatError {
    SugarcoatError::Syntax(msg.into())
}

fn utf16_len(s: &str) -> u32 {
    s.chars().map(|c| c.len_utf16() as u32).sum()
}

pub(crate) fn utf16_to_byte_index(s: &str, target: u32) -> Option<usize> {
    let mut u16_pos = 0u32;
    for (byte_idx, ch) in s.char_indices() {
        if u16_pos == target {
            return Some(byte_idx);
        }
        u16_pos = u16_pos.saturating_add(ch.len_utf16() as u32);
    }
    if u16_pos == target {
        Some(s.len())
    } else {
        None
    }
}

fn advance_utf16_to_byte(
    s: &str,
    cursor_u16: &mut u32,
    cursor_byte: &mut usize,
    target_u16: u32,
) -> Option<usize> {
    if target_u16 < *cursor_u16 {
        return utf16_to_byte_index(s, target_u16);
    }
    for (rel_byte, ch) in s[*cursor_byte..].char_indices() {
        if *cursor_u16 == target_u16 {
            *cursor_byte += rel_byte;
            return Some(*cursor_byte);
        }
        *cursor_u16 = cursor_u16.saturating_add(ch.len_utf16() as u32);
    }
    if *cursor_u16 == target_u16 {
        *cursor_byte = s.len();
        Some(*cursor_byte)
    } else {
        None
    }
}

fn plain_atom(s: impl Into<String>) -> Node {
    Node::Atom(AtomNode {
        atom: s.into(),
        is_str: None,
        decoded: None,
        raw: None,
        lead: None,
        trail: None,
        span: None,
    })
}

fn str_atom(s: impl Into<String>) -> Node {
    Node::Atom(AtomNode {
        atom: s.into(),
        is_str: Some(true),
        decoded: None,
        raw: None,
        lead: None,
        trail: None,
        span: None,
    })
}

fn list_node(list: Vec<Node>) -> Node {
    Node::List(ListNode {
        list,
        open: None,
        lead: None,
        trail: None,
        span: None,
    })
}

fn set_span_if_empty(node: &mut Node, span: Span) {
    match node {
        Node::Atom(a) if a.span.is_none() => a.span = Some(span),
        Node::List(l) if l.span.is_none() => l.span = Some(span),
        _ => {}
    }
}

fn canon_keyword(w: &str) -> String {
    if w.len() > 2 && w.starts_with("#:") && !w.starts_with("#::") {
        format!(":{}", &w[2..])
    } else {
        w.to_string()
    }
}

fn canon_atom(w: &str, is_str: bool) -> Node {
    if is_str {
        str_atom(w)
    } else {
        plain_atom(canon_keyword(w))
    }
}

fn is_sym_atom(nd: &Node) -> Option<&str> {
    match nd {
        Node::Atom(a) if !a.is_str.unwrap_or(false) => Some(a.atom.as_str()),
        _ => None,
    }
}

fn is_atom_node(nd: &Node) -> bool {
    matches!(nd, Node::Atom(_))
}

fn op_of(glyph: &str) -> &str {
    match glyph {
        "==" | "≡" => "equal?",
        "&&" | "∧" => "and",
        "||" | "∨" => "or",
        "≈" => "eq?",
        "≃" => "eqv?",
        "≤" => "<=",
        "≥" => ">=",
        "lt" => "<",
        "gt" => ">",
        "lte" => "<=",
        "gte" => ">=",
        "∷" => "cons",
        "∈" => "member",
        "∘" => "compose",
        other => other,
    }
}

fn neg_read(glyph: &str) -> Option<&'static str> {
    match glyph {
        "≠" => Some("="),
        "≢" => Some("equal?"),
        "≉" => Some("eq?"),
        "≄" => Some("eqv?"),
        _ => None,
    }
}

fn glyph_prec(glyph: &str) -> Option<u8> {
    match glyph {
        "=>" | "↦" => Some(0),
        "or" | "||" | "∨" => Some(1),
        "and" | "&&" | "∧" => Some(2),
        "==" | "≡" | "=" | "eq?" | "≈" | "eqv?" | "≃" | "<" | ">" | "<=" | "≤" | ">=" | "≥"
        | "lt" | "gt" | "lte" | "gte" | "≠" | "≢" | "≉" | "≄" | "∷" | "∈" => Some(3),
        "+" | "-" => Some(4),
        "∘" | "*" | "/" | "modulo" | "quotient" | "remainder" => Some(5),
        _ => None,
    }
}

const OPERATORS_HELP: &str = "=> ↦ or || ∨ and && ∧ == ≡ = eq? ≈ eqv? ≃ < > <= ≤ >= ≥ lt gt lte gte ≠ ≢ ≉ ≄ ∷ ∈ + - ∘ * / modulo quotient remainder";

fn is_op(w: &str) -> bool {
    glyph_prec(w).is_some()
}

fn is_op_atom(nd: &Node) -> Option<&str> {
    is_sym_atom(nd).filter(|s| is_op(s))
}

fn is_logical_and(s: &str) -> bool {
    matches!(s, "and" | "&&" | "∧")
}

fn is_logical_or(s: &str) -> bool {
    matches!(s, "or" | "||" | "∨")
}

fn has_bare_mixed_logicals(items: &[Node]) -> bool {
    let mut saw_and = false;
    let mut saw_or = false;
    for item in items.iter().skip(1).step_by(2) {
        if let Some(op) = is_op_atom(item) {
            if is_logical_and(op) {
                saw_and = true;
            }
            if is_logical_or(op) {
                saw_or = true;
            }
        }
    }
    saw_and && saw_or
}

enum CurlyKind {
    Dict,
    Unwrap,
    Infix,
    Error,
}

fn classify_curly(items: &[Node]) -> CurlyKind {
    if items.is_empty() {
        return CurlyKind::Dict;
    }
    if items.len() == 1 {
        return CurlyKind::Unwrap;
    }
    if items.len() % 2 == 1 {
        let alt = items
            .iter()
            .enumerate()
            .all(|(i, item)| (i % 2 == 1) == is_op_atom(item).is_some());
        return if alt {
            CurlyKind::Infix
        } else {
            CurlyKind::Error
        };
    }
    if items.iter().any(|item| is_op_atom(item).is_some()) {
        return CurlyKind::Error;
    }
    CurlyKind::Dict
}

fn normalize_dict_keys(items: Vec<Node>) -> Vec<Node> {
    let mut out = Vec::with_capacity(items.len());
    let mut iter = items.into_iter();
    while let Some(k) = iter.next() {
        let flipped = match k {
            Node::Atom(mut a) if !a.is_str.unwrap_or(false) => {
                if a.atom.len() > 1
                    && a.atom.ends_with(':')
                    && !a.atom.starts_with(':')
                    && !a.atom.ends_with("::")
                {
                    a.atom = format!(":{}", &a.atom[..a.atom.len() - 1]);
                }
                Node::Atom(a)
            }
            other => other,
        };
        out.push(flipped);
        if let Some(v) = iter.next() {
            out.push(v);
        }
    }
    out
}

fn is_let_head(s: &str) -> bool {
    matches!(s, "let" | "let*" | "letrec" | "letrec*")
}

fn binding_shaped(n: &Node) -> bool {
    matches!(n, Node::List(l) if l.list.len() == 2 && is_atom_node(&l.list[0]))
}

fn regroup_let_family(node: Node) -> Node {
    let Node::List(ref l) = node else {
        return node;
    };
    if l.list.len() < 2 {
        return node;
    }
    if !is_sym_atom(&l.list[0]).is_some_and(is_let_head) {
        return node;
    }
    let named = is_atom_node(&l.list[1]) && l.list.len() > 2;
    let bind_start = if named { 2 } else { 1 };
    let already_bindings_list = match l.list.get(bind_start) {
        Some(Node::List(bl)) => bl.list.is_empty() || !is_atom_node(&bl.list[0]),
        _ => false,
    };
    if already_bindings_list {
        return node;
    }
    let mut i = bind_start;
    while i < l.list.len() - 1 && binding_shaped(&l.list[i]) {
        i += 1;
    }
    if i == bind_start {
        return node;
    }
    let mut items = l.list.clone();
    let tail = items.split_off(i);
    let bindings = items.split_off(bind_start);
    items.push(list_node(bindings));
    items.extend(tail);
    list_node(items)
}

#[derive(Debug, Clone)]
enum TokKind {
    Delim(char, bool), // char, tight
    Dot,
    Quote(&'static str),
    Word { v: String, is_str: bool },
    At(Node),
}

#[derive(Debug, Clone)]
struct Tok {
    kind: TokKind,
    span: Option<Span>,
}

fn mk_span(base: Option<u32>, start_u16: u32, end_u16: u32) -> Option<Span> {
    base.map(|b| [b.saturating_add(start_u16), b.saturating_add(end_u16)])
}

fn is_char_delim(c: char) -> bool {
    c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '\'' | ',' | '"' | ';' | '`')
}

fn is_at_head_char(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '{' | '}' | '(' | ')' | '[' | ']' | '"' | '@')
}

fn is_at_method_op_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '_' | '!' | '$' | '%' | '&' | '*' | '/' | '<' | '=' | '>' | '?' | '^' | '~' | '+' | '-'
        )
}

/// Cursor over a `&str` tracking exact UTF-8 byte offset and UTF-16 code-unit offset together.
struct Cursor<'a> {
    src: &'a str,
    byte: usize,
    u16_pos: u32,
}

impl<'a> Cursor<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            byte: 0,
            u16_pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.byte >= self.src.len()
    }

    fn rest(&self) -> &'a str {
        &self.src[self.byte..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn peek_second(&self) -> Option<char> {
        let mut it = self.rest().chars();
        it.next()?;
        it.next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.byte += ch.len_utf8();
        self.u16_pos = self.u16_pos.saturating_add(ch.len_utf16() as u32);
        Some(ch)
    }

    fn slice_from(&self, start_byte: usize) -> &'a str {
        &self.src[start_byte..self.byte]
    }
}

fn advance_char_literal(src: &str, hash_byte: usize) -> usize {
    let mut chars = src[hash_byte..].char_indices();
    let _ = chars.next(); // '#'
    let _ = chars.next(); // '\'
    let Some((rel, first)) = chars.next() else {
        return src.len();
    };
    let after_first = hash_byte + rel + first.len_utf8();
    if first.is_ascii_alphabetic() {
        let mut end = after_first;
        for (r, ch) in src[after_first..].char_indices() {
            if is_char_delim(ch) {
                break;
            }
            end = after_first + r + ch.len_utf8();
        }
        return end;
    }
    after_first
}

fn advance_bar_symbol(src: &str, bar_byte: usize) -> usize {
    let bytes = src.as_bytes();
    let mut j = bar_byte + 1;
    while j < bytes.len() {
        let ch = bytes[j];
        if ch == b'\\' {
            j += 1;
            if j < bytes.len() {
                if let Some(c) = src[j..].chars().next() {
                    j += c.len_utf8();
                }
            }
            continue;
        }
        if ch == b'|' {
            return j + 1;
        }
        if let Some(c) = src[j..].chars().next() {
            j += c.len_utf8();
        } else {
            break;
        }
    }
    src.len()
}

fn advance_block_comment(src: &str, hash_byte: usize) -> usize {
    let bytes = src.as_bytes();
    let mut j = hash_byte + 2;
    let mut depth = 1usize;
    while j < bytes.len() && depth > 0 {
        if bytes[j] == b'#' && j + 1 < bytes.len() && bytes[j + 1] == b'|' {
            depth += 1;
            j += 2;
            continue;
        }
        if bytes[j] == b'|' && j + 1 < bytes.len() && bytes[j + 1] == b'#' {
            depth -= 1;
            j += 2;
            continue;
        }
        if let Some(c) = src[j..].chars().next() {
            j += c.len_utf8();
        } else {
            break;
        }
    }
    j
}

fn match_at_head_brace_end(src: &str, at_byte: usize) -> Option<usize> {
    let mut j = at_byte + 1;
    while j < src.len() {
        let ch = src[j..].chars().next()?;
        if ch == '{' {
            return Some(j + 1);
        }
        if !is_at_head_char(ch) || ch == '.' {
            return None;
        }
        j += ch.len_utf8();
    }
    None
}

fn match_at_head_brace_end_for_strip(src: &str, at_byte: usize) -> Option<usize> {
    let mut j = at_byte + 1;
    while j < src.len() {
        let ch = src[j..].chars().next()?;
        if ch == '{' {
            return Some(j + 1);
        }
        if !is_at_head_char(ch) {
            return None;
        }
        j += ch.len_utf8();
    }
    None
}

fn split_method_dots(w: &str, start_u16: u32, base: Option<u32>) -> Vec<Tok> {
    let mut out = Vec::new();
    let chars: Vec<char> = w.chars().collect();
    let mut seg = String::new();
    let mut seg_start_u16 = start_u16;
    let mut cur_u16 = start_u16;
    let mut k = 0usize;

    while k < chars.len() {
        let c = chars[k];
        if c == '\\' && chars.get(k + 1) == Some(&'.') {
            seg.push('.');
            cur_u16 = cur_u16.saturating_add(2);
            k += 2;
            continue;
        }
        let prev = if k > 0 { Some(chars[k - 1]) } else { None };
        let next = chars.get(k + 1).copied();
        if c == '.'
            && prev != Some('.')
            && next != Some('.')
            && next.is_some_and(|nc| is_ident_start_char(nc) && !nc.is_ascii_digit())
        {
            if !seg.is_empty() {
                out.push(Tok {
                    kind: TokKind::Word {
                        v: std::mem::take(&mut seg),
                        is_str: false,
                    },
                    span: mk_span(base, seg_start_u16, cur_u16),
                });
            }
            out.push(Tok {
                kind: TokKind::Dot,
                span: mk_span(base, cur_u16, cur_u16.saturating_add(1)),
            });
            cur_u16 = cur_u16.saturating_add(1);
            seg_start_u16 = cur_u16;
            k += 1;
            continue;
        }
        seg.push(c);
        cur_u16 = cur_u16.saturating_add(c.len_utf16() as u32);
        k += 1;
    }

    if !seg.is_empty() || out.is_empty() {
        out.push(Tok {
            kind: TokKind::Word {
                v: seg,
                is_str: false,
            },
            span: mk_span(base, seg_start_u16, cur_u16),
        });
    }
    out
}

fn escape_scheme_inner(s: &str) -> String {
    let encoded = encode_scheme_string(s);
    if encoded.len() >= 2 {
        encoded[1..encoded.len() - 1].to_string()
    } else {
        String::new()
    }
}

fn escape_str_parts(parts: Vec<Node>) -> Vec<Node> {
    parts
        .into_iter()
        .map(|p| match p {
            Node::Atom(a) if a.is_str.unwrap_or(false) => str_atom(escape_scheme_inner(&a.atom)),
            other => other,
        })
        .collect()
}

fn dedent_parts(parts: Vec<Node>) -> Vec<Node> {
    let mut skel = String::new();
    for p in &parts {
        if let Node::Atom(a) = p {
            if a.is_str.unwrap_or(false) {
                skel.push_str(&a.atom);
                continue;
            }
        }
        skel.push('\u{0000}');
    }
    let lines: Vec<&str> = skel.split('\n').collect();
    let mut min_indent = usize::MAX;
    for line in lines.iter().skip(1) {
        if line.trim().is_empty() {
            continue;
        }
        let ws = line.chars().take_while(|&c| c == ' ' || c == '\t').count();
        min_indent = min_indent.min(ws);
    }
    if min_indent == usize::MAX || min_indent == 0 {
        return parts;
    }
    parts
        .into_iter()
        .map(|p| match p {
            Node::Atom(a) if a.is_str.unwrap_or(false) => {
                let mut out = String::with_capacity(a.atom.len());
                let mut chars = a.atom.chars().peekable();
                while let Some(c) = chars.next() {
                    out.push(c);
                    if c == '\n' {
                        let mut stripped = 0usize;
                        while stripped < min_indent {
                            match chars.peek() {
                                Some(' ' | '\t') => {
                                    chars.next();
                                    stripped += 1;
                                }
                                _ => break,
                            }
                        }
                    }
                }
                str_atom(out)
            }
            other => other,
        })
        .collect()
}

fn read_interp_id(src: &str, start: usize) -> (&str, usize) {
    let mut end = start;
    for (rel, ch) in src[start..].char_indices() {
        if !is_interp_id_char(ch) {
            break;
        }
        end = start + rel + ch.len_utf8();
    }
    (&src[start..end], end)
}

fn read_balanced_delim(src: &str, start: usize, open: char, close: char) -> usize {
    let mut depth = 0usize;
    let mut in_str = false;
    let mut i = start;
    while i < src.len() {
        let Some(c) = src[i..].chars().next() else {
            break;
        };
        if in_str {
            i += c.len_utf8();
            if c == '\\' {
                if let Some(esc) = src[i..].chars().next() {
                    i += esc.len_utf8();
                }
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        if c == '"' {
            in_str = true;
            i += 1;
            continue;
        }
        if c == open {
            depth += 1;
            i += c.len_utf8();
            continue;
        }
        if c == close {
            depth = depth.saturating_sub(1);
            i += c.len_utf8();
            if depth == 0 {
                return i;
            }
            continue;
        }
        i += c.len_utf8();
    }
    src.len()
}

fn read_tight_subscripts(src: &str, start: usize) -> usize {
    let mut i = start;
    while i < src.len() && src[i..].starts_with('[') {
        let end = read_balanced_delim(src, i, '[', ']');
        if end <= i {
            break;
        }
        i = end;
    }
    i
}

fn read_tight_method_chain(src: &str, start: usize) -> usize {
    let mut i = start;
    while i < src.len() && src[i..].starts_with('.') {
        let mut j = i + 1;
        let Some(first) = src[j..].chars().next() else {
            break;
        };
        if !is_at_method_op_char(first) {
            break;
        }
        while j < src.len() {
            let Some(ch) = src[j..].chars().next() else {
                break;
            };
            if !is_at_method_op_char(ch) {
                break;
            }
            j += ch.len_utf8();
        }
        if src[j..].starts_with('(') {
            j = read_balanced_delim(src, j, '(', ')');
        }
        if src[j..].starts_with('{') {
            j = read_balanced_delim(src, j, '{', '}');
        }
        i = j;
    }
    i
}

fn read_graft_paren(src: &str, start: usize, opts: ReadOpts) -> Result<(Node, usize), SugarcoatError> {
    let end = read_balanced_delim(src, start, '(', ')');
    let node = read_sugarcoat_expr_with_opts(&src[start..end], opts)?;
    Ok((node, end))
}

fn try_read_at_expr(
    src: &str,
    at_byte: usize,
    opts: ReadOpts,
) -> Result<Option<(Node, usize)>, SugarcoatError> {
    let mut j = at_byte + 1;
    while j < src.len() {
        let Some(ch) = src[j..].chars().next() else {
            return Ok(None);
        };
        if ch == '{' {
            break;
        }
        if !is_at_head_char(ch) {
            return Ok(None);
        }
        j += ch.len_utf8();
    }
    if !src[j..].starts_with('{') {
        return Ok(None);
    }
    let raw_head = &src[at_byte + 1..j];
    if raw_head.contains('.') {
        return Ok(None);
    }
    let head = if raw_head.is_empty() || raw_head == "str" {
        "str"
    } else {
        raw_head
    };
    let (parts, end) = parse_at_body(src, j + 1, opts)?;
    let final_parts = escape_str_parts(if head == "dedent" {
        dedent_parts(parts)
    } else {
        parts
    });
    let mut list = Vec::with_capacity(final_parts.len() + 1);
    list.push(plain_atom(if head == "dedent" { "str" } else { head }));
    list.extend(final_parts);
    Ok(Some((list_node(list), end)))
}

fn parse_at_body(
    src: &str,
    start: usize,
    opts: ReadOpts,
) -> Result<(Vec<Node>, usize), SugarcoatError> {
    let mut parts = Vec::new();
    let mut buf = String::new();
    let flush = |buf: &mut String, parts: &mut Vec<Node>| {
        if !buf.is_empty() {
            parts.push(str_atom(std::mem::take(buf)));
        }
    };
    let mut depth = 0usize;
    let mut i = start;
    while i < src.len() {
        let Some(c) = src[i..].chars().next() else {
            break;
        };
        if c == '}' {
            if depth == 0 {
                i += 1;
                break;
            }
            depth -= 1;
            buf.push('}');
            i += 1;
            continue;
        }
        if c == '{' {
            depth += 1;
            buf.push('{');
            i += 1;
            continue;
        }
        if c == '@' {
            let after_at = i + 1;
            if src[after_at..].starts_with('(') {
                flush(&mut buf, &mut parts);
                let (node, end) = read_graft_paren(src, after_at, opts)?;
                parts.push(node);
                i = end;
                continue;
            }
            if src[after_at..].starts_with('|') {
                let mut k = after_at + 1;
                let mut found = false;
                while k < src.len() {
                    let Some(ch) = src[k..].chars().next() else {
                        break;
                    };
                    if ch == '|' {
                        found = true;
                        break;
                    }
                    k += ch.len_utf8();
                }
                if found {
                    flush(&mut buf, &mut parts);
                    parts.push(plain_atom(&src[after_at + 1..k]));
                    i = k + 1;
                    continue;
                }
            }
            if let Some((node, end)) = try_read_at_expr(src, i, opts)? {
                flush(&mut buf, &mut parts);
                parts.push(node);
                i = end;
                continue;
            }
            let (id, id_end) = read_interp_id(src, after_at);
            if !id.is_empty() {
                flush(&mut buf, &mut parts);
                let after_subs = read_tight_subscripts(src, id_end);
                let chain_end = read_tight_method_chain(src, after_subs);
                if chain_end > id_end {
                    let node = read_sugarcoat_expr_with_opts(&src[after_at..chain_end], opts)?;
                    parts.push(node);
                    i = chain_end;
                } else {
                    parts.push(plain_atom(id));
                    i = id_end;
                }
                continue;
            }
            buf.push('@');
            i += 1;
            continue;
        }
        buf.push(c);
        i += c.len_utf8();
    }
    flush(&mut buf, &mut parts);
    Ok((parts, i))
}

fn tokenize(src: &str, base: Option<u32>, opts: ReadOpts) -> Result<Vec<Tok>, SugarcoatError> {
    let mut toks: Vec<Tok> = Vec::new();
    let mut cur = Cursor::new(src);
    let mut prev_char: Option<char> = None;

    while !cur.is_eof() {
        let Some(c) = cur.peek() else {
            break;
        };
        if c.is_whitespace() {
            prev_char = cur.bump();
            continue;
        }
        let s_byte = cur.byte;
        let s_u16 = cur.u16_pos;

        if c == '#' && cur.peek_second() == Some('|') {
            let end_byte = advance_block_comment(src, s_byte);
            let skipped = &src[s_byte..end_byte];
            cur.byte = end_byte;
            cur.u16_pos = cur.u16_pos.saturating_add(utf16_len(skipped));
            prev_char = skipped.chars().last();
            continue;
        }
        if c == '#' && cur.peek_second() == Some('\\') {
            let end_byte = advance_char_literal(src, s_byte);
            let raw = &src[s_byte..end_byte];
            cur.byte = end_byte;
            cur.u16_pos = cur.u16_pos.saturating_add(utf16_len(raw));
            toks.push(Tok {
                kind: TokKind::Word {
                    v: raw.to_string(),
                    is_str: false,
                },
                span: mk_span(base, s_u16, cur.u16_pos),
            });
            prev_char = raw.chars().last();
            continue;
        }
        if c == ':'
            && prev_char == Some('"')
            && cur.peek_second() != Some(':')
            && matches!(
                toks.last().map(|t| &t.kind),
                Some(TokKind::Word { is_str: true, .. })
            )
        {
            prev_char = cur.bump();
            toks.push(Tok {
                kind: TokKind::Word {
                    v: ":".to_string(),
                    is_str: false,
                },
                span: mk_span(base, s_u16, cur.u16_pos),
            });
            continue;
        }
        if matches!(c, '(' | ')' | '{' | '}' | '[' | ']') {
            let tight = prev_char.is_some_and(|pc| !pc.is_whitespace());
            prev_char = cur.bump();
            toks.push(Tok {
                kind: TokKind::Delim(c, tight),
                span: mk_span(base, s_u16, cur.u16_pos),
            });
            continue;
        }
        if c == '\'' {
            prev_char = cur.bump();
            toks.push(Tok {
                kind: TokKind::Quote("'"),
                span: mk_span(base, s_u16, cur.u16_pos),
            });
            continue;
        }
        if c == '`' {
            prev_char = cur.bump();
            toks.push(Tok {
                kind: TokKind::Quote("`"),
                span: mk_span(base, s_u16, cur.u16_pos),
            });
            continue;
        }
        if c == ',' {
            let v = if cur.peek_second() == Some('@') {
                cur.bump();
                prev_char = cur.bump();
                ",@"
            } else {
                prev_char = cur.bump();
                ","
            };
            toks.push(Tok {
                kind: TokKind::Quote(v),
                span: mk_span(base, s_u16, cur.u16_pos),
            });
            continue;
        }
        if c == '"' {
            let mut str_buf = String::new();
            cur.bump(); // opening quote
            while let Some(ch) = cur.peek() {
                if ch == '"' {
                    break;
                }
                if ch == '\\' {
                    str_buf.push(cur.bump().unwrap_or('\\'));
                    if let Some(esc) = cur.bump() {
                        str_buf.push(esc);
                    }
                } else {
                    str_buf.push(ch);
                    cur.bump();
                }
            }
            prev_char = cur.bump(); // closing quote (or None if EOF)
            toks.push(Tok {
                kind: TokKind::Word {
                    v: str_buf,
                    is_str: true,
                },
                span: mk_span(base, s_u16, cur.u16_pos),
            });
            continue;
        }
        if c == '@' {
            if let Some((node, end_byte)) = try_read_at_expr(src, s_byte, opts)? {
                let raw = &src[s_byte..end_byte];
                cur.byte = end_byte;
                cur.u16_pos = cur.u16_pos.saturating_add(utf16_len(raw));
                toks.push(Tok {
                    kind: TokKind::At(node),
                    span: mk_span(base, s_u16, cur.u16_pos),
                });
                prev_char = raw.chars().last();
                continue;
            }
        }

        let mut has_bar = false;
        while let Some(ch) = cur.peek() {
            if ch == '|' {
                has_bar = true;
                let end_byte = advance_bar_symbol(src, cur.byte);
                let skipped = &src[cur.byte..end_byte];
                cur.byte = end_byte;
                cur.u16_pos = cur.u16_pos.saturating_add(utf16_len(skipped));
                continue;
            }
            if ch.is_whitespace() || matches!(ch, '(' | ')' | '{' | '}' | '[' | ']' | '"') {
                break;
            }
            cur.bump();
        }
        let raw = cur.slice_from(s_byte);
        prev_char = raw.chars().last();
        if has_bar {
            toks.push(Tok {
                kind: TokKind::Word {
                    v: raw.to_string(),
                    is_str: false,
                },
                span: mk_span(base, s_u16, cur.u16_pos),
            });
        } else {
            toks.extend(split_method_dots(raw, s_u16, base));
        }
    }

    Ok(toks)
}

enum Subscript {
    Step(PairStep),
    Key(String),
    Dyn(Node),
}

fn parse_subscript(v: &str, is_str: bool) -> Result<Subscript, SugarcoatError> {
    if is_str {
        return Ok(Subscript::Dyn(str_atom(v)));
    }
    if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
        let k = v
            .parse::<usize>()
            .map_err(|_| syntax_err(format!("bad subscript '[{v}]'")))?;
        return Ok(Subscript::Step(PairStep::Pull { pull: k }));
    }
    if v.len() >= 2 && v.ends_with(':') && v[..v.len() - 1].bytes().all(|b| b.is_ascii_digit()) {
        let num = &v[..v.len() - 1];
        let k = num
            .parse::<usize>()
            .map_err(|_| syntax_err(format!("bad subscript '[{v}]'")))?;
        if k < 1 {
            return Err(syntax_err(format!("bad subscript '[{v}]'")));
        }
        return Ok(Subscript::Step(PairStep::Drop { drop: k }));
    }
    if v.starts_with(':') && v.len() > 1 {
        return Ok(Subscript::Key(v.to_string()));
    }
    Ok(Subscript::Dyn(canon_atom(v, false)))
}

fn is_colon_key(tok: &Tok) -> Option<&str> {
    match &tok.kind {
        TokKind::Word { v, is_str: false }
            if v.len() > 1 && v.ends_with(':') && !v[..v.len() - 1].contains(':') =>
        {
            Some(&v[..v.len() - 1])
        }
        _ => None,
    }
}

fn quote_wrap(v: &str) -> Option<&'static str> {
    match v {
        "'" => Some("quote"),
        "`" => Some("quasiquote"),
        "," => Some("unquote"),
        ",@" => Some("unquote-splicing"),
        _ => None,
    }
}

struct ElemParser<'a> {
    toks: &'a [Tok],
    pos: usize,
    accessor_depth: usize,
    quote_depth: usize,
}

impl<'a> ElemParser<'a> {
    fn new(toks: &'a [Tok], accessor_depth: usize) -> Self {
        Self {
            toks,
            pos: 0,
            accessor_depth,
            quote_depth: 0,
        }
    }

    fn peek(&self) -> Option<&'a Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<&'a Tok> {
        let tok = self.toks.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn spanned<F>(&mut self, f: F) -> Result<Node, SugarcoatError>
    where
        F: FnOnce(&mut Self) -> Result<Node, SugarcoatError>,
    {
        let start_pos = self.pos;
        let mut node = f(self)?;
        if let (Some(first), Some(last)) = (
            self.toks.get(start_pos).and_then(|t| t.span),
            self.pos
                .checked_sub(1)
                .and_then(|i| self.toks.get(i))
                .and_then(|t| t.span),
        ) {
            set_span_if_empty(&mut node, [first[0], last[1]]);
        }
        Ok(node)
    }

    fn word_node(&self, v: &str, is_str: bool) -> Node {
        if is_str {
            return str_atom(v);
        }
        if v == "nil" && self.quote_depth == 0 {
            return list_node(vec![plain_atom("quote"), list_node(Vec::new())]);
        }
        if matches!(v, "=?>" | "⇀" | "⇸") {
            return plain_atom("=>");
        }
        canon_atom(v, false)
    }

    fn with_subscripts(&mut self, node: Node) -> Result<Node, SugarcoatError> {
        let mut n = node;
        let mut pairs: Vec<PairStep> = Vec::new();
        let mut letters = 0usize;

        let flush = |n: &mut Node, pairs: &mut Vec<PairStep>, letters: &mut usize| {
            if pairs.is_empty() {
                return;
            }
            let word = encode_accessor(pairs);
            let prev = std::mem::replace(n, plain_atom(""));
            *n = list_node(vec![plain_atom(word), prev]);
            pairs.clear();
            *letters = 0;
        };

        loop {
            let Some(p) = self.peek() else {
                break;
            };
            match p.kind {
                TokKind::Delim('[', true) => {
                    self.next(); // '['
                    let Some(t) = self.next() else {
                        return Err(syntax_err("expected index inside '[ ]'"));
                    };
                    let (v, is_str) = match &t.kind {
                        TokKind::Word { v, is_str } => (v.clone(), *is_str),
                        _ => return Err(syntax_err("expected index inside '[ ]'")),
                    };
                    match self.next().map(|c| &c.kind) {
                        Some(TokKind::Delim(']', _)) => {}
                        _ => return Err(syntax_err("unbalanced '['")),
                    }
                    match parse_subscript(&v, is_str)? {
                        Subscript::Step(step) => {
                            let cost = accessor_step_letters(step);
                            if letters > 0 && letters.saturating_add(cost) > self.accessor_depth {
                                flush(&mut n, &mut pairs, &mut letters);
                            }
                            pairs.push(step);
                            letters = letters.saturating_add(cost);
                        }
                        Subscript::Key(key) => {
                            flush(&mut n, &mut pairs, &mut letters);
                            n = list_node(vec![canon_atom(&key, false), n]);
                        }
                        Subscript::Dyn(dyn_node) => {
                            flush(&mut n, &mut pairs, &mut letters);
                            n = list_node(vec![plain_atom("@"), n, dyn_node]);
                        }
                    }
                }
                TokKind::Dot => {
                    self.next(); // '.'
                    let Some(op_tok) = self.next() else {
                        return Err(syntax_err("expected method name after '.'"));
                    };
                    let op_name = match &op_tok.kind {
                        TokKind::Word { v, is_str: false } => v.clone(),
                        _ => return Err(syntax_err("expected method name after '.'")),
                    };
                    flush(&mut n, &mut pairs, &mut letters);
                    let op = canon_atom(&op_name, false);
                    let mut args = Vec::new();
                    if matches!(self.peek().map(|t| &t.kind), Some(TokKind::Delim('(', true))) {
                        self.next();
                        while let Some(tok) = self.peek() {
                            if matches!(tok.kind, TokKind::Delim(')', _)) {
                                break;
                            }
                            args.push(self.datum()?);
                        }
                        if !matches!(self.peek().map(|t| &t.kind), Some(TokKind::Delim(')', _))) {
                            return Err(syntax_err("unbalanced '(' in method args"));
                        }
                        self.next();
                    }
                    if matches!(self.peek().map(|t| &t.kind), Some(TokKind::Delim('{', true))) {
                        self.next();
                        let lam = self.trailing_lambda()?;
                        let mut call = Vec::with_capacity(args.len() + 3);
                        call.push(op);
                        call.push(lam);
                        call.extend(args);
                        call.push(n);
                        n = list_node(call);
                    } else {
                        let mut call = Vec::with_capacity(args.len() + 2);
                        call.push(op);
                        call.extend(args);
                        call.push(n);
                        n = list_node(call);
                    }
                }
                _ => break,
            }
        }
        flush(&mut n, &mut pairs, &mut letters);
        Ok(n)
    }

    fn quoted<F>(&mut self, f: &mut F) -> Result<Node, SugarcoatError>
    where
        F: FnMut(&mut Self) -> Result<Node, SugarcoatError>,
    {
        if let Some(Tok {
            kind: TokKind::Quote(q),
            ..
        }) = self.peek()
        {
            let head = quote_wrap(q).unwrap_or("quote");
            self.next();
            self.quote_depth += 1;
            let inner = self.quoted(f);
            self.quote_depth -= 1;
            return Ok(list_node(vec![plain_atom(head), inner?]));
        }
        f(self)
    }

    fn datum(&mut self) -> Result<Node, SugarcoatError> {
        self.spanned(|p| {
            let base = p.spanned(|q| q.quoted(&mut Self::scheme_datum))?;
            p.with_subscripts(base)
        })
    }

    fn scheme_list(&mut self) -> Result<Node, SugarcoatError> {
        let mut items = Vec::new();
        while let Some(tok) = self.peek() {
            if matches!(tok.kind, TokKind::Delim(')', _)) {
                break;
            }
            items.push(self.datum()?);
        }
        if !matches!(self.peek().map(|t| &t.kind), Some(TokKind::Delim(')', _))) {
            return Err(syntax_err("unbalanced ("));
        }
        self.next();
        Ok(list_node(items))
    }

    fn free_list(&mut self) -> Result<Node, SugarcoatError> {
        let mut items = vec![plain_atom("vector")];
        while let Some(tok) = self.peek() {
            if matches!(tok.kind, TokKind::Delim(']', _)) {
                break;
            }
            items.push(self.datum()?);
        }
        if !matches!(self.peek().map(|t| &t.kind), Some(TokKind::Delim(']', _))) {
            return Err(syntax_err("unbalanced ["));
        }
        self.next();
        Ok(list_node(items))
    }

    fn scheme_datum(&mut self) -> Result<Node, SugarcoatError> {
        let Some(t) = self.next() else {
            return Err(syntax_err("unexpected end of input"));
        };
        match &t.kind {
            TokKind::Delim('(', _) => self.scheme_list(),
            TokKind::Delim('[', _) => self.free_list(),
            TokKind::Delim('{', _) => self.curly(),
            TokKind::At(node) => Ok(node.clone()),
            TokKind::Word { v, is_str } => Ok(self.word_node(v, *is_str)),
            TokKind::Delim(c, _) => Err(syntax_err(format!("unexpected '{c}'"))),
            TokKind::Dot => Err(syntax_err("unexpected '.'")),
            TokKind::Quote(q) => Err(syntax_err(format!("unexpected '{q}'"))),
        }
    }

    fn curly_atomic(&mut self) -> Result<Node, SugarcoatError> {
        let Some(t) = self.peek() else {
            return Err(syntax_err("unexpected end in curly"));
        };
        match &t.kind {
            TokKind::Delim('(', _) => {
                self.next();
                self.scheme_list()
            }
            TokKind::Delim('[', _) => {
                self.next();
                self.free_list()
            }
            TokKind::Delim('{', _) => {
                self.next();
                self.curly()
            }
            TokKind::At(node) => {
                let cloned = node.clone();
                self.next();
                Ok(cloned)
            }
            TokKind::Word { v, is_str } if !is_op(v) => {
                let node = self.word_node(v, *is_str);
                self.next();
                Ok(node)
            }
            TokKind::Word { v, .. } => Err(syntax_err(format!(
                "expected operand in curly, got '{v}'"
            ))),
            TokKind::Delim(c, _) => Err(syntax_err(format!(
                "expected operand in curly, got '{c}'"
            ))),
            TokKind::Dot => Err(syntax_err("expected operand in curly, got '.'")),
            TokKind::Quote(q) => Err(syntax_err(format!(
                "expected operand in curly, got '{q}'"
            ))),
        }
    }

    fn curly_flat_item(&mut self) -> Result<Node, SugarcoatError> {
        self.spanned(|p| {
            let base = p.spanned(|q| {
                q.quoted(&mut |r| {
                    let Some(t) = r.peek() else {
                        return Err(syntax_err("unexpected end in curly"));
                    };
                    match &t.kind {
                        TokKind::Delim('(', _) => {
                            r.next();
                            r.scheme_list()
                        }
                        TokKind::Delim('[', _) => {
                            r.next();
                            r.free_list()
                        }
                        TokKind::Delim('{', _) => {
                            r.next();
                            r.curly()
                        }
                        TokKind::At(node) => {
                            let cloned = node.clone();
                            r.next();
                            Ok(cloned)
                        }
                        TokKind::Word { v, is_str } => {
                            let node = r.word_node(v, *is_str);
                            r.next();
                            Ok(node)
                        }
                        TokKind::Delim(c, _) => {
                            Err(syntax_err(format!("unexpected '{c}' in curly")))
                        }
                        TokKind::Dot => Err(syntax_err("unexpected '.' in curly")),
                        TokKind::Quote(q) => Err(syntax_err(format!("unexpected '{q}' in curly"))),
                    }
                })
            })?;
            p.with_subscripts(base)
        })
    }

    fn curly_operand(&mut self) -> Result<Node, SugarcoatError> {
        self.spanned(|p| {
            let base = p.spanned(|q| q.quoted(&mut Self::curly_atomic))?;
            p.with_subscripts(base)
        })
    }

    fn infix(&mut self, min_prec: u8) -> Result<Node, SugarcoatError> {
        let mut left = self.curly_operand()?;
        loop {
            let (glyph, p) = match self.peek().map(|t| &t.kind) {
                Some(TokKind::Word { v, is_str: false }) => match glyph_prec(v) {
                    Some(prec) if prec >= min_prec => (v.as_str(), prec),
                    _ => break,
                },
                _ => break,
            };
            if glyph == "=>" || glyph == "↦" {
                self.next();
                let body = self.infix(p)?;
                left = list_node(vec![plain_atom("lambda"), left, body]);
                continue;
            }
            let mut operands = vec![left];
            while matches!(
                self.peek().map(|t| &t.kind),
                Some(TokKind::Word { v, is_str: false }) if v == glyph
            ) {
                self.next();
                operands.push(self.infix(p + 1)?);
            }
            left = if let Some(relop) = neg_read(glyph) {
                let mut inner = Vec::with_capacity(operands.len() + 1);
                inner.push(plain_atom(relop));
                inner.extend(operands);
                list_node(vec![plain_atom("not"), list_node(inner)])
            } else {
                let mut call = Vec::with_capacity(operands.len() + 1);
                call.push(plain_atom(op_of(glyph)));
                call.extend(operands);
                list_node(call)
            };
        }
        Ok(left)
    }

    fn require_curly_close(&self, context: &str) -> Result<(), SugarcoatError> {
        match self.peek().map(|t| &t.kind) {
            Some(TokKind::Delim('}', _)) => Ok(()),
            Some(TokKind::Word { v, .. }) => Err(syntax_err(format!(
                "expected '}}' or an infix operator, got '{v}'{context} — operators: {OPERATORS_HELP}"
            ))),
            _ => Err(syntax_err(format!("unbalanced {{{context}"))),
        }
    }

    fn curly(&mut self) -> Result<Node, SugarcoatError> {
        if matches!(self.peek().map(|t| &t.kind), Some(TokKind::Delim('}', _))) {
            self.next();
            return Ok(list_node(vec![plain_atom("dict")]));
        }
        let start = self.pos;
        let mut items = Vec::new();
        while let Some(tok) = self.peek() {
            if matches!(tok.kind, TokKind::Delim('}', _)) {
                break;
            }
            items.push(self.curly_flat_item()?);
        }
        let mut compact: Vec<Node> = Vec::with_capacity(items.len());
        let len = items.len();
        for (k, cur) in items.into_iter().enumerate() {
            if compact.len() % 2 == 1 && is_sym_atom(&cur) == Some(":") && k + 1 < len {
                let is_valid_key = matches!(
                    compact.last(),
                    Some(Node::Atom(a)) if a.is_str.unwrap_or(false) || a.atom.starts_with(':')
                );
                if is_valid_key {
                    continue;
                }
            }
            compact.push(cur);
        }

        match classify_curly(&compact) {
            CurlyKind::Dict => {
                if !matches!(self.peek().map(|t| &t.kind), Some(TokKind::Delim('}', _))) {
                    return Err(syntax_err("unbalanced {"));
                }
                self.next();
                let mut out = Vec::with_capacity(compact.len() + 1);
                out.push(plain_atom("dict"));
                out.extend(normalize_dict_keys(compact));
                Ok(list_node(out))
            }
            CurlyKind::Unwrap => {
                if !matches!(self.peek().map(|t| &t.kind), Some(TokKind::Delim('}', _))) {
                    return Err(syntax_err("unbalanced {"));
                }
                self.next();
                compact
                    .into_iter()
                    .next()
                    .ok_or_else(|| syntax_err("empty curly unwrap"))
            }
            CurlyKind::Infix => {
                if has_bare_mixed_logicals(&compact) {
                    return Err(syntax_err(
                        "mixed 'and'/'or' in one '{…}' without braces — boolean mixing is licenseless; \
                         brace each group, e.g. {{a and b} or c} (not {a and b or c})",
                    ));
                }
                self.pos = start;
                let expr = self.infix(0)?;
                self.require_curly_close("")?;
                self.next();
                Ok(expr)
            }
            CurlyKind::Error => {
                if let Some(odd_slot) = compact.iter().enumerate().find_map(|(i, it)| {
                    if i % 2 == 1 {
                        is_sym_atom(it).filter(|s| !is_op(s))
                    } else {
                        None
                    }
                }) {
                    return Err(syntax_err(format!(
                        "expected '}}' or an infix operator, got '{odd_slot}' — operators: {OPERATORS_HELP}"
                    )));
                }
                Err(syntax_err(format!(
                    "ambiguous or broken '{{…}}' — even forms are a dict (kv pairs); \
                     odd operand·op·operand is an n-expr; operators: {OPERATORS_HELP}"
                )))
            }
        }
    }

    fn trailing_lambda(&mut self) -> Result<Node, SugarcoatError> {
        let body = self.infix(0)?;
        self.require_curly_close(
            " in trailing-lambda body (code context: indentation forms don't group inside braces — \
             write the body delimited, e.g. .map{(r) => (dict :id r[:id])}, or bind pieces in a let* first)",
        )?;
        self.next();
        let is_lam = matches!(
            &body,
            Node::List(l)
                if l.list.len() >= 2
                    && is_sym_atom(&l.list[0]) == Some("lambda")
                    && matches!(&l.list[1], Node::List(_))
        );
        if is_lam {
            Ok(body)
        } else {
            Ok(list_node(vec![
                plain_atom("lambda"),
                list_node(vec![plain_atom("it")]),
                body,
            ]))
        }
    }
}

fn parse_elements(toks: &[Tok], accessor_depth: usize) -> Result<Vec<Node>, SugarcoatError> {
    let mut parser = ElemParser::new(toks, accessor_depth);
    let mut elems = Vec::new();
    while parser.pos < toks.len() {
        elems.push(parser.datum()?);
    }
    Ok(elems)
}

/// Parse a single fully-delimited Sugarcoat expression using default options.
pub fn read_sugarcoat_expr(src: &str) -> Result<Node, SugarcoatError> {
    read_sugarcoat_expr_with_opts(src, ReadOpts::default())
}

/// Parse a single fully-delimited Sugarcoat expression using caller-supplied options.
pub fn read_sugarcoat_expr_with_opts(src: &str, opts: ReadOpts) -> Result<Node, SugarcoatError> {
    let stripped = strip_comments(src);
    let toks = tokenize(&stripped, None, opts)?;
    let elems = parse_elements(&toks, opts.accessor_depth)?;
    if elems.len() != 1 {
        return Err(syntax_err(format!(
            "expected one expression, got {}",
            elems.len()
        )));
    }
    elems
        .into_iter()
        .next()
        .ok_or_else(|| syntax_err("expected one expression, got 0"))
}

fn bracket_depth(s: &str) -> isize {
    let mut d = 0isize;
    let mut in_str = false;
    let mut at_depth: isize = -1;
    let bytes = s.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let Some(c) = s[i..].chars().next() else {
            break;
        };
        if in_str {
            i += c.len_utf8();
            if c == '\\' {
                if let Some(esc) = s[i..].chars().next() {
                    i += esc.len_utf8();
                }
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        if at_depth >= 0 {
            if c == '{' {
                at_depth += 1;
                i += 1;
                continue;
            }
            if c == '}' {
                at_depth -= 1;
                i += 1;
                continue;
            }
            if c == '@' && bytes.get(i + 1) == Some(&b'(') {
                i = scan_graft_balance(s, i + 2);
                continue;
            }
            i += c.len_utf8();
            continue;
        }
        if c == '"' {
            in_str = true;
            i += 1;
            continue;
        }
        if c == '#' && bytes.get(i + 1) == Some(&b'\\') {
            i = advance_char_literal(s, i);
            continue;
        }
        if c == '|' {
            i = advance_bar_symbol(s, i);
            continue;
        }
        if c == ';' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == '#' && bytes.get(i + 1) == Some(&b'|') {
            i = advance_block_comment(s, i);
            continue;
        }
        if c == '#' && bytes.get(i + 1) == Some(&b';') {
            i = advance_datum_comment(s, i);
            continue;
        }
        if c == '@' {
            if let Some(body_start) = match_at_head_brace_end(s, i) {
                at_depth = 0;
                i = body_start;
                continue;
            }
        }
        match c {
            '(' | '{' | '[' => d += 1,
            ')' | '}' | ']' => d -= 1,
            _ => {}
        }
        i += c.len_utf8();
    }

    d + if at_depth >= 0 { at_depth + 1 } else { 0 }
}

fn scan_graft_balance(s: &str, start: usize) -> usize {
    let mut depth = 1usize;
    let mut g_str = false;
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len() && depth > 0 {
        let Some(g) = s[i..].chars().next() else {
            break;
        };
        if g_str {
            i += g.len_utf8();
            if g == '\\' {
                if let Some(esc) = s[i..].chars().next() {
                    i += esc.len_utf8();
                }
            } else if g == '"' {
                g_str = false;
            }
            continue;
        }
        if g == '"' {
            g_str = true;
            i += 1;
            continue;
        }
        if g == '#' && bytes.get(i + 1) == Some(&b'\\') {
            i = advance_char_literal(s, i);
            continue;
        }
        if g == '|' {
            i = advance_bar_symbol(s, i);
            continue;
        }
        if g == ';' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if g == '#' && bytes.get(i + 1) == Some(&b'|') {
            i = advance_block_comment(s, i);
            continue;
        }
        if g == '(' {
            depth += 1;
        } else if g == ')' {
            depth -= 1;
        }
        i += g.len_utf8();
    }
    i
}

struct PhysLine<'a> {
    text: &'a str,
    base_u16: u32,
}

struct LogLine {
    indent: usize,
    content: String,
    base_u16: Option<u32>,
}

fn leading_ws_u16(s: &str) -> (usize, u32) {
    let mut chars = 0usize;
    let mut u16_units = 0u32;
    for ch in s.chars() {
        if !ch.is_whitespace() {
            break;
        }
        chars += 1;
        u16_units = u16_units.saturating_add(ch.len_utf16() as u32);
    }
    (chars, u16_units)
}

fn coalesce(physical: &[PhysLine<'_>]) -> Vec<LogLine> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < physical.len() {
        let (indent, indent_u16) = leading_ws_u16(physical[i].text);
        let mut content = physical[i].text.trim().to_string();
        let base_u16 = physical[i].base_u16.saturating_add(indent_u16);
        let mut joined = false;
        while i + 1 < physical.len() && bracket_depth(&content) > 0 {
            i += 1;
            content.push('\n');
            content.push_str(physical[i].text);
            joined = true;
        }
        out.push(LogLine {
            indent,
            content,
            base_u16: if joined { None } else { Some(base_u16) },
        });
        i += 1;
    }
    out
}

fn parse_node(
    lines: &[LogLine],
    idx: usize,
    opts: ReadOpts,
) -> Result<(Vec<Node>, usize), SugarcoatError> {
    let line = &lines[idx];
    let toks = tokenize(&line.content, line.base_u16, opts)?;
    let mut child_elems: Vec<Node> = Vec::new();
    let mut cont_toks: Vec<Tok> = Vec::new();
    let mut j = idx + 1;

    while j < lines.len() && lines[j].indent > line.indent {
        let child_toks = tokenize(&lines[j].content, lines[j].base_u16, opts)?;
        let is_step_line = matches!(child_toks.first().map(|t| &t.kind), Some(TokKind::Dot))
            && (j + 1 >= lines.len() || lines[j + 1].indent <= lines[j].indent);
        if child_elems.is_empty() && is_step_line {
            cont_toks.extend(child_toks);
            j += 1;
            continue;
        }
        let (elems, next) = parse_node(lines, j, opts)?;
        child_elems.extend(elems);
        j = next;
    }

    let head_toks: Vec<Tok> = if cont_toks.is_empty() {
        toks.clone()
    } else {
        let mut merged = toks.clone();
        merged.extend(cont_toks);
        merged
    };

    if let Some(first) = toks.first() {
        if let Some(key_name) = is_colon_key(first) {
            let key = canon_atom(&format!(":{key_name}"), false);
            let value_elems = parse_elements(&toks[1..], opts.accessor_depth)?;
            let mut all = value_elems;
            all.extend(child_elems);
            if all.is_empty() {
                return Err(syntax_err(format!("colon key '{key_name}:' has no value")));
            }
            let val = if all.len() == 1 {
                all.into_iter()
                    .next()
                    .ok_or_else(|| syntax_err("missing colon key value"))?
            } else {
                list_node(all)
            };
            return Ok((vec![key, val], j));
        }
    }

    let head = parse_elements(&head_toks, opts.accessor_depth)?;
    if child_elems.is_empty() {
        if head.len() > 1 {
            let mut node = list_node(head);
            if let Some(base) = line.base_u16 {
                set_span_if_empty(&mut node, [base, base.saturating_add(utf16_len(&line.content))]);
            }
            return Ok((vec![node], j));
        }
        return Ok((head, j));
    }

    let mut combined = head;
    combined.extend(child_elems);
    let mut node = regroup_let_family(list_node(combined));
    if let (Some(base), Some(last_base)) = (line.base_u16, lines[j - 1].base_u16) {
        let end = last_base.saturating_add(utf16_len(&lines[j - 1].content));
        set_span_if_empty(&mut node, [base, end]);
    }
    Ok((vec![node], j))
}

/// Advance past a `#;` datum comment and the single datum it discards (including
/// any intervening trivia, quote prefixes, or chained `#;` comments).
fn advance_datum_comment(text: &str, hash_byte: usize) -> usize {
    let bytes = text.as_bytes();
    let mut i = hash_byte + 2;
    let mut pending = 1usize;

    while pending > 0 && i < bytes.len() {
        let Some(c) = text[i..].chars().next() else {
            break;
        };
        if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        }
        if c == ';' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == '#' && bytes.get(i + 1) == Some(&b'|') {
            i = advance_block_comment(text, i);
            continue;
        }
        if c == '#' && bytes.get(i + 1) == Some(&b';') {
            pending += 1;
            i += 2;
            continue;
        }
        if matches!(c, ')' | ']' | '}') {
            break;
        }
        if c == '\'' || c == '`' {
            i += 1;
            continue;
        }
        if c == ',' {
            i += if bytes.get(i + 1) == Some(&b'@') { 2 } else { 1 };
            continue;
        }
        if c == '"' {
            i += 1;
            while i < bytes.len() {
                let Some(sc) = text[i..].chars().next() else {
                    break;
                };
                i += sc.len_utf8();
                if sc == '\\' {
                    if let Some(esc) = text[i..].chars().next() {
                        i += esc.len_utf8();
                    }
                } else if sc == '"' {
                    break;
                }
            }
            pending -= 1;
            continue;
        }
        if c == '#' && bytes.get(i + 1) == Some(&b'\\') {
            i = advance_char_literal(text, i);
            pending -= 1;
            continue;
        }
        if c == '|' {
            i = advance_bar_symbol(text, i);
            pending -= 1;
            continue;
        }
        if c == '@' {
            if let Some(body_start) = match_at_head_brace_end_for_strip(text, i) {
                i = read_balanced_delim(text, body_start - 1, '{', '}');
                pending -= 1;
                continue;
            }
        }
        let open_paren_at = if c == '#' && bytes.get(i + 1) == Some(&b'(') {
            Some((i + 1, '(', ')'))
        } else if text[i..].starts_with("#u8(") {
            Some((i + 3, '(', ')'))
        } else {
            match c {
                '(' => Some((i, '(', ')')),
                '[' => Some((i, '[', ']')),
                '{' => Some((i, '{', '}')),
                _ => None,
            }
        };
        if let Some((start, open, close)) = open_paren_at {
            let mut depth = 0usize;
            let mut in_str = false;
            let mut k = start;
            while k < bytes.len() {
                let Some(ch) = text[k..].chars().next() else {
                    break;
                };
                if in_str {
                    k += ch.len_utf8();
                    if ch == '\\' {
                        if let Some(esc) = text[k..].chars().next() {
                            k += esc.len_utf8();
                        }
                    } else if ch == '"' {
                        in_str = false;
                    }
                    continue;
                }
                if ch == '"' {
                    in_str = true;
                    k += 1;
                    continue;
                }
                if ch == '#' && bytes.get(k + 1) == Some(&b'\\') {
                    k = advance_char_literal(text, k);
                    continue;
                }
                if ch == '|' {
                    k = advance_bar_symbol(text, k);
                    continue;
                }
                if ch == '#' && bytes.get(k + 1) == Some(&b'|') {
                    k = advance_block_comment(text, k);
                    continue;
                }
                if ch == ';' {
                    while k < bytes.len() && bytes[k] != b'\n' {
                        k += 1;
                    }
                    continue;
                }
                if ch == open {
                    depth += 1;
                } else if ch == close {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        k += ch.len_utf8();
                        break;
                    }
                }
                k += ch.len_utf8();
            }
            i = k;
            pending -= 1;
            continue;
        }
        // Atom datum
        while i < bytes.len() {
            let Some(ch) = text[i..].chars().next() else {
                break;
            };
            if ch == '|' {
                i = advance_bar_symbol(text, i);
                continue;
            }
            if ch.is_whitespace() || matches!(ch, '(' | ')' | '[' | ']' | '{' | '}' | '"' | ';') {
                break;
            }
            i += ch.len_utf8();
        }
        pending -= 1;
    }

    i
}

/// Blank `;` line comments, `#|...|#` block comments, and `#;` datum comments with ASCII
/// spaces, preserving exact UTF-16 code-unit lengths and newlines so spans stay valid.
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_str = false;
    let mut at_depth: isize = -1;
    let bytes = text.as_bytes();
    let mut i = 0usize;

    let blank_range = |out: &mut String, from: usize, end: usize| {
        for ch in text[from..end].chars() {
            if ch == '\n' {
                out.push('\n');
            } else {
                for _ in 0..ch.len_utf16() {
                    out.push(' ');
                }
            }
        }
    };

    let find_line_comment_end = |from: usize| -> usize {
        let mut k = from;
        while k < bytes.len() && bytes[k] != b'\n' {
            k += 1;
        }
        k
    };

    while i < bytes.len() {
        let Some(c) = text[i..].chars().next() else {
            break;
        };
        if in_str {
            out.push(c);
            i += c.len_utf8();
            if c == '\\' {
                if let Some(esc) = text[i..].chars().next() {
                    out.push(esc);
                    i += esc.len_utf8();
                }
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        if at_depth >= 0 {
            if c == '{' {
                at_depth += 1;
                out.push('{');
                i += 1;
                continue;
            }
            if c == '}' {
                at_depth -= 1;
                out.push('}');
                i += 1;
                continue;
            }
            if c == '@' && bytes.get(i + 1) == Some(&b'(') {
                out.push_str("@(");
                i += 2;
                let mut depth = 1usize;
                let mut g_str = false;
                while i < bytes.len() && depth > 0 {
                    let Some(g) = text[i..].chars().next() else {
                        break;
                    };
                    if g_str {
                        out.push(g);
                        i += g.len_utf8();
                        if g == '\\' {
                            if let Some(esc) = text[i..].chars().next() {
                                out.push(esc);
                                i += esc.len_utf8();
                            }
                        } else if g == '"' {
                            g_str = false;
                        }
                        continue;
                    }
                    if g == '"' {
                        g_str = true;
                        out.push('"');
                        i += 1;
                        continue;
                    }
                    if g == '#' && bytes.get(i + 1) == Some(&b'\\') {
                        let end = advance_char_literal(text, i);
                        out.push_str(&text[i..end]);
                        i = end;
                        continue;
                    }
                    if g == '|' {
                        let end = advance_bar_symbol(text, i);
                        out.push_str(&text[i..end]);
                        i = end;
                        continue;
                    }
                    if g == '#' && bytes.get(i + 1) == Some(&b'|') {
                        let end = advance_block_comment(text, i);
                        blank_range(&mut out, i, end);
                        i = end;
                        continue;
                    }
                    if g == '#' && bytes.get(i + 1) == Some(&b';') {
                        let end = advance_datum_comment(text, i);
                        blank_range(&mut out, i, end);
                        i = end;
                        continue;
                    }
                    if g == ';' {
                        let end = find_line_comment_end(i);
                        blank_range(&mut out, i, end);
                        i = end;
                        continue;
                    }
                    if g == '(' {
                        depth += 1;
                    } else if g == ')' {
                        depth -= 1;
                    }
                    out.push(g);
                    i += g.len_utf8();
                }
                continue;
            }
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push('"');
            i += 1;
            continue;
        }
        if c == '#' && bytes.get(i + 1) == Some(&b'\\') {
            let end = advance_char_literal(text, i);
            out.push_str(&text[i..end]);
            i = end;
            continue;
        }
        if c == '|' {
            let end = advance_bar_symbol(text, i);
            out.push_str(&text[i..end]);
            i = end;
            continue;
        }
        if c == '#' && bytes.get(i + 1) == Some(&b'|') {
            let end = advance_block_comment(text, i);
            blank_range(&mut out, i, end);
            i = end;
            continue;
        }
        if c == '#' && bytes.get(i + 1) == Some(&b';') {
            let end = advance_datum_comment(text, i);
            blank_range(&mut out, i, end);
            i = end;
            continue;
        }
        if c == '@' {
            if let Some(body_start) = match_at_head_brace_end_for_strip(text, i) {
                out.push_str(&text[i..body_start]);
                at_depth = 0;
                i = body_start;
                continue;
            }
        }
        if c == ';' {
            let end = find_line_comment_end(i);
            blank_range(&mut out, i, end);
            i = end;
            continue;
        }
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Split `text` on blank lines (`\r?\n[ \t\r]*\n+`), keeping each chunk's UTF-16 base offset.
fn split_forms_with_base(text: &str) -> Vec<(&str, u32)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut last_byte = 0usize;
    let mut last_u16 = 0u32;
    let mut cur_u16 = 0u32;
    let mut i = 0usize;

    while i < bytes.len() {
        let first_nl_len = if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            2usize
        } else if bytes[i] == b'\n' {
            1usize
        } else {
            0usize
        };
        if first_nl_len > 0 {
            let sep_start_byte = i;
            let mut j = i + first_nl_len;
            let mut sep_u16 = cur_u16.saturating_add(first_nl_len as u32);
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\r') {
                j += 1;
                sep_u16 = sep_u16.saturating_add(1);
            }
            if j < bytes.len() && bytes[j] == b'\n' {
                loop {
                    j += 1;
                    sep_u16 = sep_u16.saturating_add(1);
                    let mut k = j;
                    let mut k_u16 = sep_u16;
                    while k < bytes.len() && matches!(bytes[k], b' ' | b'\t' | b'\r') {
                        k += 1;
                        k_u16 = k_u16.saturating_add(1);
                    }
                    if k < bytes.len() && bytes[k] == b'\n' {
                        j = k;
                        sep_u16 = k_u16;
                    } else {
                        break;
                    }
                }
                out.push((&text[last_byte..sep_start_byte], last_u16));
                last_byte = j;
                last_u16 = sep_u16;
                i = j;
                cur_u16 = sep_u16;
                continue;
            }
        }
        if let Some(ch) = text[i..].chars().next() {
            i += ch.len_utf8();
            cur_u16 = cur_u16.saturating_add(ch.len_utf16() as u32);
        } else {
            break;
        }
    }
    out.push((&text[last_byte..], last_u16));
    out
}

/// Read Sugarcoat source text into Scheme AST nodes using default options.
pub fn read_sugarcoat(src: &str) -> Result<Vec<Node>, SugarcoatError> {
    read_sugarcoat_with_opts(src, ReadOpts::default())
}

/// Read Sugarcoat source text into Scheme AST nodes using caller-supplied options.
pub fn read_sugarcoat_with_opts(src: &str, opts: ReadOpts) -> Result<Vec<Node>, SugarcoatError> {
    let mut forms = Vec::new();
    for (chunk, form_base_u16) in split_forms_with_base(src) {
        let stripped = strip_comments(chunk);
        if stripped.trim().is_empty() {
            continue;
        }
        let mut physical = Vec::new();
        let mut off_u16 = 0u32;
        for line_text in stripped.split('\n') {
            if !line_text.trim().is_empty() {
                physical.push(PhysLine {
                    text: line_text,
                    base_u16: form_base_u16.saturating_add(off_u16),
                });
            }
            off_u16 = off_u16.saturating_add(utf16_len(line_text)).saturating_add(1);
        }
        let lines = coalesce(&physical);
        let mut idx = 0usize;
        while idx < lines.len() {
            let (elems, next) = parse_node(&lines, idx, opts)?;
            forms.extend(elems);
            idx = next;
        }
    }
    Ok(forms)
}

/// Return UTF-16 spans `[start, end)` of top-level forms in Scheme source.
pub fn top_form_spans(src: &str) -> Vec<Span> {
    parse_syntax(
        src,
        &ParseSyntaxOptions {
            tolerant: true,
            ..Default::default()
        },
    )
    .map(|res| res.forms.into_iter().filter_map(|f| f.span()).collect())
    .unwrap_or_default()
}

/// Fold Sugarcoat text back to canonical Scheme.
///
/// When `prev_scheme` is `Some`, every unchanged top-level form (matching either the
/// raw Scheme AST or its polyglot-normalized AST) is preserved byte-for-byte from
/// `prev_scheme`, including surrounding comments and hand formatting.
pub fn sugarcoat_to_scheme(src: &str, prev_scheme: Option<&str>) -> Result<String, SugarcoatError> {
    sugarcoat_to_scheme_with_opts(src, prev_scheme, ReadOpts::default())
}

/// Fold Sugarcoat text back to canonical Scheme using caller-supplied reader options.
pub fn sugarcoat_to_scheme_with_opts(
    src: &str,
    prev_scheme: Option<&str>,
    opts: ReadOpts,
) -> Result<String, SugarcoatError> {
    let sugarcoat_forms = read_sugarcoat_with_opts(src, opts)?;
    let reprint_all = || {
        let mut s = sugarcoat_forms
            .iter()
            .map(print_scheme)
            .collect::<Vec<_>>()
            .join("\n\n");
        s.push('\n');
        s
    };

    let Some(prev) = prev_scheme else {
        return Ok(reprint_all());
    };

    let Ok(prev_parsed) = parse_syntax(
        prev,
        &ParseSyntaxOptions {
            tolerant: true,
            ..Default::default()
        },
    ) else {
        return Ok(reprint_all());
    };
    if prev_parsed.forms.len() != sugarcoat_forms.len() {
        return Ok(reprint_all());
    }

    let clean_parse = prev_parsed.diagnostics.is_empty();
    let mut cursor_u16 = 0u32;
    let mut cursor_byte = 0usize;
    let mut parsed_slices: Vec<(usize, usize, Node)> = Vec::with_capacity(prev_parsed.forms.len());
    for form in prev_parsed.forms {
        let Some(span) = form.span() else {
            return Ok(reprint_all());
        };
        let (Some(start_b), Some(end_b)) = (
            advance_utf16_to_byte(prev, &mut cursor_u16, &mut cursor_byte, span[0]),
            advance_utf16_to_byte(prev, &mut cursor_u16, &mut cursor_byte, span[1]),
        ) else {
            return Ok(reprint_all());
        };
        if start_b > end_b {
            return Ok(reprint_all());
        }
        if clean_parse {
            parsed_slices.push((start_b, end_b, form));
        } else {
            let Ok(forms) = parse_sexprs(&prev[start_b..end_b]) else {
                return Ok(reprint_all());
            };
            if forms.len() != 1 {
                return Ok(reprint_all());
            }
            if let Some(node) = forms.into_iter().next() {
                parsed_slices.push((start_b, end_b, node));
            } else {
                return Ok(reprint_all());
            }
        }
    }

    let mut out = prev.to_string();
    for i in (0..parsed_slices.len()).rev() {
        let (start_b, end_b, ref prev_node) = parsed_slices[i];
        let unchanged = node_eq(&sugarcoat_forms[i], prev_node)
            || normalize_polyglot(std::slice::from_ref(prev_node))
                .first()
                .is_some_and(|n| node_eq(&sugarcoat_forms[i], n));
        if unchanged {
            continue;
        }
        let replacement = print_scheme(&sugarcoat_forms[i]);
        out.replace_range(start_b..end_b, &replacement);
    }
    Ok(out)
}

#[cfg(test)]
mod wave0_regression_tests {
    use super::*;

    #[test]
    fn comp_03_3_curried_arrow_right_associative() {
        let curried = read_sugarcoat_expr("{(x) => (y) => x + y}").unwrap();
        assert_eq!(print_scheme(&curried), "(lambda (x) (lambda (y) (+ x y)))");

        let curried_math = read_sugarcoat_expr("{(x) ↦ (y) ↦ (z) ↦ x + y + z}").unwrap();
        assert_eq!(
            print_scheme(&curried_math),
            "(lambda (x) (lambda (y) (lambda (z) (+ x y z))))"
        );

        let trailing = read_sugarcoat_expr("xs.map{(x) => (y) => x + y}").unwrap();
        assert_eq!(
            print_scheme(&trailing),
            "(map (lambda (x) (lambda (y) (+ x y))) xs)"
        );
    }

    #[test]
    fn comp_03_3_datum_comment_skips_single_datum_not_rest_of_line() {
        let f1 = read_sugarcoat("#;foo (+ 1 2)").unwrap();
        assert_eq!(f1.len(), 1);
        assert_eq!(print_scheme(&f1[0]), "(+ 1 2)");

        let f2 = read_sugarcoat("(+ 1 #;2 3)").unwrap();
        assert_eq!(f2.len(), 1);
        assert_eq!(print_scheme(&f2[0]), "(+ 1 3)");

        let f3 = read_sugarcoat("#;(ignored 1 2) (+ 3 4)").unwrap();
        assert_eq!(f3.len(), 1);
        assert_eq!(print_scheme(&f3[0]), "(+ 3 4)");

        let f4 = read_sugarcoat("#;#;a b (+ 5 6)").unwrap();
        assert_eq!(f4.len(), 1);
        assert_eq!(print_scheme(&f4[0]), "(+ 5 6)");

        let f5 = read_sugarcoat("#;(multi\n   line)\n(+ 7 8)").unwrap();
        assert_eq!(f5.len(), 1);
        assert_eq!(print_scheme(&f5[0]), "(+ 7 8)");
    }

    #[test]
    fn comp_03_3_crlf_blank_line_splits_top_level_forms() {
        let src = "define (f x)\r\n  (+ x 1)\r\n\r\ndefine (g y)\r\n  (* y 2)\r\n";
        let forms = read_sugarcoat(src).unwrap();
        assert_eq!(forms.len(), 2);
        assert_eq!(print_scheme(&forms[0]), "(define (f x) (+ x 1))");
        assert_eq!(print_scheme(&forms[1]), "(define (g y) (* y 2))");

        let multi_blank = "(+ 1 2)\r\n  \r\n\r\n(+ 3 4)\r\n";
        let forms2 = read_sugarcoat(multi_blank).unwrap();
        assert_eq!(forms2.len(), 2);
        assert_eq!(print_scheme(&forms2[0]), "(+ 1 2)");
        assert_eq!(print_scheme(&forms2[1]), "(+ 3 4)");
        let span = forms2[1].span().expect("second form span");
        assert_eq!(&multi_blank[span[0] as usize..span[1] as usize], "(+ 3 4)");
    }
}
