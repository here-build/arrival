use crate::residual::WitnessEntry;
use arrival_semantic_model::{
    CoreForm, CoreFormKind, Literal, ParamList, SchemeSemanticModel,
};
use arrival_syntax::Span;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;

/// Output of virtual TypeScript generation for `arrival-lsp` (`tsc` type lens).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VirtualTsOutput {
    pub code: String,
    pub span_map: Vec<WitnessEntry>,
}

/// Errors produced when decoding a malformed encoded Scheme identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentDecodeError {
    UnclosedDelimiter { index: usize },
    EmptyToken { index: usize },
    IncompleteDigitPrefix,
    MidStreamEmpty,
    InvalidHexScalar { token: String },
    UnknownToken { token: String },
}

impl fmt::Display for IdentDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnclosedDelimiter { index } => write!(f, "unclosed `$` at byte {index}"),
            Self::EmptyToken { index } => write!(f, "empty `$$` token at byte {index}"),
            Self::IncompleteDigitPrefix => f.write_str("incomplete `$n$` leading-digit prefix"),
            Self::MidStreamEmpty => f.write_str("`$empty$` is only valid as a whole identifier"),
            Self::InvalidHexScalar { token } => write!(f, "invalid hex scalar token `${token}$`"),
            Self::UnknownToken { token } => write!(f, "unknown identifier token `${token}$`"),
        }
    }
}

impl std::error::Error for IdentDecodeError {}

const CHAR_TOKENS: &[(char, &str)] = &[
    ('$', "dollar"),
    ('-', "dash"),
    ('?', "qmark"),
    ('!', "bang"),
    ('*', "star"),
    ('/', "slash"),
    ('+', "plus"),
    ('=', "eq"),
    ('<', "less"),
    ('>', "greater"),
    ('@', "at"),
    (':', "colon"),
    ('.', "dot"),
    ('%', "percent"),
    ('&', "amp"),
    ('^', "caret"),
    ('~', "tilde"),
];

const RESERVED_WORDS: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
    "let",
    "static",
    "await",
    "async",
    "implements",
    "interface",
    "package",
    "private",
    "protected",
    "public",
    "arguments",
    "eval",
];

fn token_for_char(ch: char) -> Option<&'static str> {
    CHAR_TOKENS
        .iter()
        .find_map(|&(c, tok)| (c == ch).then_some(tok))
}

fn char_for_token(tok: &str) -> Option<char> {
    CHAR_TOKENS
        .iter()
        .find_map(|&(c, t)| (t == tok).then_some(c))
}

fn is_reserved_word(s: &str) -> bool {
    RESERVED_WORDS.contains(&s)
}

fn is_plain_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Losslessly encodes a Scheme identifier into a legal TypeScript `IdentifierName`.
///
/// Matches `@here.build/arrival-types-bridge`'s `encodeSchemeIdent` contract so
/// `decode_scheme_ident(&encode_scheme_ident(s)) == Ok(s)` for every `s`.
pub fn encode_scheme_ident(scheme: &str) -> String {
    if scheme.is_empty() {
        return "$empty$".to_string();
    }

    if is_reserved_word(scheme) && is_plain_ident(scheme) {
        return format!("${scheme}$");
    }

    let mut out = String::with_capacity(scheme.len() + 8);
    for ch in scheme.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else if let Some(tok) = token_for_char(ch) {
            out.push('$');
            out.push_str(tok);
            out.push('$');
        } else {
            out.push_str(&format!("$u{:x}$", ch as u32));
        }
    }

    if out.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        out.insert_str(0, "$n$");
    }

    if is_reserved_word(&out) && is_plain_ident(&out) {
        return format!("${out}$");
    }

    out
}

/// Inverse of [`encode_scheme_ident`], restoring the exact original Scheme symbol.
///
/// # Errors
/// Returns [`IdentDecodeError`] if `encoded` contains an unclosed `$`, an empty
/// token, an invalid `$u<hex>$` scalar, or an unrecognized `$token$`.
pub fn decode_scheme_ident(encoded: &str) -> Result<String, IdentDecodeError> {
    if encoded == "$empty$" {
        return Ok(String::new());
    }
    if encoded == "$n$" {
        return Err(IdentDecodeError::IncompleteDigitPrefix);
    }

    // Check whole-name reserved word wrap (`$import$`, `$class$`, etc.).
    if let Some(inner) = encoded.strip_prefix('$').and_then(|s| s.strip_suffix('$'))
        && !inner.is_empty()
        && !inner.contains('$')
        && is_reserved_word(inner)
        && char_for_token(inner).is_none()
    {
        return Ok(inner.to_string());
    }

    let mut out = String::with_capacity(encoded.len());
    let mut i = 0usize;
    let bytes = encoded.as_bytes();
    while i < bytes.len() {
        if bytes[i] != b'$' {
            let ch = encoded[i..]
                .chars()
                .next()
                .expect("i points to a valid UTF-8 boundary");
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let Some(rel_close) = encoded[i + 1..].find('$') else {
            return Err(IdentDecodeError::UnclosedDelimiter { index: i });
        };
        let close = i + 1 + rel_close;
        let tok = &encoded[i + 1..close];
        if tok.is_empty() {
            return Err(IdentDecodeError::EmptyToken { index: i });
        }
        if tok == "n" {
            i = close + 1;
            continue;
        }
        if tok == "empty" {
            return Err(IdentDecodeError::MidStreamEmpty);
        }
        if let Some(ch) = char_for_token(tok) {
            out.push(ch);
            i = close + 1;
            continue;
        }
        if let Some(hex) = tok.strip_prefix('u')
            && !hex.is_empty()
            && hex.bytes().all(|b| b.is_ascii_hexdigit())
        {
            let cp = u32::from_str_radix(hex, 16)
                .ok()
                .and_then(char::from_u32)
                .ok_or_else(|| IdentDecodeError::InvalidHexScalar {
                    token: tok.to_string(),
                })?;
            out.push(cp);
            i = close + 1;
            continue;
        }
        if is_reserved_word(tok) && tok.bytes().all(|b| b.is_ascii_alphanumeric()) {
            out.push_str(tok);
            i = close + 1;
            continue;
        }
        return Err(IdentDecodeError::UnknownToken {
            token: tok.to_string(),
        });
    }

    Ok(out)
}

/// Lowers `model`'s `CoreProgram` to value-level virtual TypeScript for `tsc` type checking.
///
/// Follows Law V (no async/await) and Law T (non-narrowing conditions wrap in `__scmTruth`),
/// emitting pure block scopes for `let` forms so control-flow narrowing stays intact.
pub fn emit_virtual_ts(model: &SchemeSemanticModel) -> VirtualTsOutput {
    let mut narrows = BTreeSet::new();
    for (name, sym) in &model.manifest().symbols {
        if sym.narrows {
            narrows.insert(name.clone());
        }
    }

    let mut emitter = VirtualEmitter {
        out: String::new(),
        utf16_len: 0,
        indent: 0,
        span_map: Vec::new(),
        narrows,
    };

    for (idx, form) in model.program().forms.iter().enumerate() {
        if idx > 0 {
            emitter.push_char('\n');
        }
        emitter.emit_top_level(form);
    }

    VirtualTsOutput {
        code: emitter.out,
        span_map: emitter.span_map,
    }
}

struct VirtualEmitter {
    out: String,
    utf16_len: u32,
    indent: usize,
    span_map: Vec<WitnessEntry>,
    narrows: BTreeSet<String>,
}

impl VirtualEmitter {
    fn push_str(&mut self, s: &str) {
        self.out.push_str(s);
        for ch in s.chars() {
            self.utf16_len = self.utf16_len.saturating_add(ch.len_utf16() as u32);
        }
    }

    fn push_char(&mut self, ch: char) {
        self.out.push(ch);
        self.utf16_len = self.utf16_len.saturating_add(ch.len_utf16() as u32);
    }

    fn push_indent(&mut self) {
        for _ in 0..self.indent {
            self.push_str("  ");
        }
    }

    fn record(&mut self, node: &CoreForm, start: u32) {
        if self.utf16_len > start {
            self.span_map.push(WitnessEntry {
                node_id: node.id,
                source_span: node.span,
                emitted_span: [start, self.utf16_len],
            });
        }
    }

    fn record_raw(&mut self, node_id: arrival_semantic_model::NodeId, span: Span, start: u32) {
        if self.utf16_len > start {
            self.span_map.push(WitnessEntry {
                node_id,
                source_span: span,
                emitted_span: [start, self.utf16_len],
            });
        }
    }

    fn is_narrowing_form(&self, form: &CoreForm) -> bool {
        match &form.kind {
            CoreFormKind::App { callee, args } => {
                let CoreFormKind::Ref { name } = &callee.kind else {
                    return false;
                };
                if name == "not" && args.len() == 1 {
                    return self.is_narrowing_form(&args[0]);
                }
                self.narrows.contains(name)
            }
            CoreFormKind::And { args } | CoreFormKind::Or { args } => {
                !args.is_empty() && args.iter().all(|a| self.is_narrowing_form(a))
            }
            _ => false,
        }
    }

    fn emit_top_level(&mut self, form: &CoreForm) {
        let start = self.utf16_len;
        match &form.kind {
            CoreFormKind::Define { name, value } => {
                self.push_str("const ");
                self.push_str(&encode_scheme_ident(name));
                self.push_str(" = ");
                self.emit_expr(value);
                self.push_str(";\n");
                self.record(form, start);
            }
            CoreFormKind::DefineFn { name, params, body } => {
                self.push_str("function ");
                self.push_str(&encode_scheme_ident(name));
                self.push_char('(');
                self.emit_params(params);
                self.push_str(") {\n");
                self.indent += 1;
                self.emit_block_body(body);
                self.indent -= 1;
                self.push_indent();
                self.push_str("}\n");
                self.record(form, start);
            }
            CoreFormKind::Let { bindings, body, .. }
            | CoreFormKind::NamedLet { bindings, body, .. } => {
                self.push_str("{\n");
                self.indent += 1;
                for b in bindings {
                    let b_start = self.utf16_len;
                    self.push_indent();
                    self.push_str("const ");
                    self.push_str(&encode_scheme_ident(&b.name));
                    self.push_str(" = ");
                    self.emit_expr(&b.value);
                    self.push_str(";\n");
                    self.record_raw(b.value.id, b.span, b_start);
                }
                for expr in body {
                    self.emit_top_level_indented(expr);
                }
                self.indent -= 1;
                self.push_indent();
                self.push_str("}\n");
                self.record(form, start);
            }
            CoreFormKind::Require { spec, alias } => {
                if let Some(a) = alias {
                    self.push_str("import * as ");
                    self.push_str(&encode_scheme_ident(a));
                    self.push_str(" from ");
                    self.write_js_string(spec);
                    self.push_str(";\n");
                } else {
                    self.push_str("import ");
                    self.write_js_string(spec);
                    self.push_str(";\n");
                }
                self.record(form, start);
            }
            _ => {
                self.emit_expr(form);
                self.push_str(";\n");
                self.record(form, start);
            }
        }
    }

    fn emit_top_level_indented(&mut self, form: &CoreForm) {
        self.push_indent();
        let start = self.utf16_len;
        self.emit_expr(form);
        self.push_str(";\n");
        self.record(form, start);
    }

    fn emit_params(&mut self, params: &ParamList) {
        let mut first = true;
        for p in &params.params {
            if !first {
                self.push_str(", ");
            }
            first = false;
            self.push_str(&encode_scheme_ident(p));
            self.push_str(": unknown");
        }
        if let Some(rest) = &params.rest {
            if !first {
                self.push_str(", ");
            }
            self.push_str("...");
            self.push_str(&encode_scheme_ident(rest));
            self.push_str(": unknown[]");
        }
    }

    fn emit_block_body(&mut self, body: &[CoreForm]) {
        let Some((last, prefix)) = body.split_last() else {
            self.push_indent();
            self.push_str("return undefined;\n");
            return;
        };
        for expr in prefix {
            self.emit_stmt(expr);
        }
        self.emit_return_stmt(last);
    }

    fn emit_stmt(&mut self, form: &CoreForm) {
        match &form.kind {
            CoreFormKind::Let { bindings, body, .. }
            | CoreFormKind::NamedLet { bindings, body, .. } => {
                let start = self.utf16_len;
                self.push_indent();
                self.push_str("{\n");
                self.indent += 1;
                for b in bindings {
                    let b_start = self.utf16_len;
                    self.push_indent();
                    self.push_str("const ");
                    self.push_str(&encode_scheme_ident(&b.name));
                    self.push_str(" = ");
                    self.emit_expr(&b.value);
                    self.push_str(";\n");
                    self.record_raw(b.value.id, b.span, b_start);
                }
                for expr in body {
                    self.emit_stmt(expr);
                }
                self.indent -= 1;
                self.push_indent();
                self.push_str("}\n");
                self.record(form, start);
            }
            _ => {
                self.emit_top_level_indented(form);
            }
        }
    }

    fn emit_return_stmt(&mut self, form: &CoreForm) {
        match &form.kind {
            CoreFormKind::Let { bindings, body, .. }
            | CoreFormKind::NamedLet { bindings, body, .. } => {
                let start = self.utf16_len;
                self.push_indent();
                self.push_str("{\n");
                self.indent += 1;
                for b in bindings {
                    let b_start = self.utf16_len;
                    self.push_indent();
                    self.push_str("const ");
                    self.push_str(&encode_scheme_ident(&b.name));
                    self.push_str(" = ");
                    self.emit_expr(&b.value);
                    self.push_str(";\n");
                    self.record_raw(b.value.id, b.span, b_start);
                }
                self.emit_block_body(body);
                self.indent -= 1;
                self.push_indent();
                self.push_str("}\n");
                self.record(form, start);
            }
            CoreFormKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                let start = self.utf16_len;
                self.push_indent();
                self.push_str("if (");
                self.emit_cond(cond);
                self.push_str(") {\n");
                self.indent += 1;
                self.emit_return_stmt(then_branch);
                self.indent -= 1;
                self.push_indent();
                self.push_str("} else {\n");
                self.indent += 1;
                if let Some(el) = else_branch {
                    self.emit_return_stmt(el);
                } else {
                    self.push_indent();
                    self.push_str("return undefined;\n");
                }
                self.indent -= 1;
                self.push_indent();
                self.push_str("}\n");
                self.record(form, start);
            }
            _ => {
                let start = self.utf16_len;
                self.push_indent();
                self.push_str("return ");
                self.emit_expr(form);
                self.push_str(";\n");
                self.record(form, start);
            }
        }
    }

    fn emit_cond(&mut self, cond: &CoreForm) {
        if self.is_narrowing_form(cond) {
            self.emit_narrowing_expr(cond);
        } else {
            self.push_str("__scmTruth(");
            self.emit_expr(cond);
            self.push_char(')');
        }
    }

    fn emit_narrowing_expr(&mut self, form: &CoreForm) {
        let start = self.utf16_len;
        match &form.kind {
            CoreFormKind::App { callee, args } => {
                if let CoreFormKind::Ref { name } = &callee.kind
                    && name == "not"
                    && args.len() == 1
                {
                    self.push_str("!(");
                    self.emit_narrowing_expr(&args[0]);
                    self.push_char(')');
                    self.record(form, start);
                    return;
                }
                self.emit_expr(form);
            }
            CoreFormKind::And { args } => {
                self.push_char('(');
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.push_str(" && ");
                    }
                    self.emit_narrowing_expr(a);
                }
                self.push_char(')');
                self.record(form, start);
            }
            CoreFormKind::Or { args } => {
                self.push_char('(');
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.push_str(" || ");
                    }
                    self.emit_narrowing_expr(a);
                }
                self.push_char(')');
                self.record(form, start);
            }
            _ => self.emit_expr(form),
        }
    }

    fn emit_expr(&mut self, form: &CoreForm) {
        let start = self.utf16_len;
        match &form.kind {
            CoreFormKind::Ref { name } => {
                self.push_str(&encode_scheme_ident(name));
            }
            CoreFormKind::Lit { value } => match value {
                Literal::Bool(true) => self.push_str("true"),
                Literal::Bool(false) => self.push_str("false"),
                Literal::Number(n) => self.push_str(n),
                Literal::String(s) | Literal::Char(s) => self.write_js_string(s),
                Literal::Keyword(k) => {
                    let bare = k.strip_prefix(':').unwrap_or(k);
                    self.write_js_string(bare);
                }
                Literal::Nil => self.push_str("([] as const)"),
            },
            CoreFormKind::App { callee, args } => {
                self.emit_expr(callee);
                self.push_char('(');
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        self.push_str(", ");
                    }
                    self.emit_expr(a);
                }
                self.push_char(')');
            }
            CoreFormKind::Lambda { params, body } => {
                self.push_char('(');
                self.emit_params(params);
                self.push_str(") => {\n");
                self.indent += 1;
                self.emit_block_body(body);
                self.indent -= 1;
                self.push_indent();
                self.push_char('}');
            }
            CoreFormKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                self.push_char('(');
                self.emit_cond(cond);
                self.push_str(" ? ");
                self.emit_expr(then_branch);
                self.push_str(" : ");
                if let Some(el) = else_branch {
                    self.emit_expr(el);
                } else {
                    self.push_str("undefined");
                }
                self.push_char(')');
            }
            CoreFormKind::And { args } => {
                if args.is_empty() {
                    self.push_str("true");
                } else {
                    self.push_char('(');
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            self.push_str(" && ");
                        }
                        self.emit_expr(a);
                    }
                    self.push_char(')');
                }
            }
            CoreFormKind::Or { args } => {
                if args.is_empty() {
                    self.push_str("false");
                } else {
                    self.push_char('(');
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            self.push_str(" || ");
                        }
                        self.emit_expr(a);
                    }
                    self.push_char(')');
                }
            }
            CoreFormKind::Vector { items } => {
                self.push_char('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        self.push_str(", ");
                    }
                    self.emit_expr(item);
                }
                self.push_char(']');
            }
            CoreFormKind::Dict { entries } => {
                self.push_str("{ ");
                for (i, e) in entries.iter().enumerate() {
                    if i > 0 {
                        self.push_str(", ");
                    }
                    match &e.key.kind {
                        CoreFormKind::Lit {
                            value: Literal::Keyword(k),
                        } => {
                            let bare = k.strip_prefix(':').unwrap_or(k);
                            self.write_js_string(bare);
                        }
                        CoreFormKind::Lit {
                            value: Literal::String(s),
                        } => self.write_js_string(s),
                        _ => {
                            self.push_char('[');
                            self.emit_expr(&e.key);
                            self.push_char(']');
                        }
                    }
                    self.push_str(": ");
                    self.emit_expr(&e.value);
                }
                self.push_str(" }");
            }
            CoreFormKind::Quote { datum, .. } => {
                self.write_js_string(datum);
            }
            CoreFormKind::Let { bindings, body, .. }
            | CoreFormKind::NamedLet { bindings, body, .. } => {
                // Keep let as block scope inside an arrow for control-flow soundness.
                self.push_str("(() => {\n");
                self.indent += 1;
                for b in bindings {
                    let b_start = self.utf16_len;
                    self.push_indent();
                    self.push_str("const ");
                    self.push_str(&encode_scheme_ident(&b.name));
                    self.push_str(" = ");
                    self.emit_expr(&b.value);
                    self.push_str(";\n");
                    self.record_raw(b.value.id, b.span, b_start);
                }
                self.emit_block_body(body);
                self.indent -= 1;
                self.push_indent();
                self.push_str("})()");
            }
            CoreFormKind::Begin { body } => {
                if let Some((last, prefix)) = body.split_last() {
                    if prefix.is_empty() {
                        self.emit_expr(last);
                    } else {
                        self.push_char('(');
                        for p in prefix {
                            self.emit_expr(p);
                            self.push_str(", ");
                        }
                        self.emit_expr(last);
                        self.push_char(')');
                    }
                } else {
                    self.push_str("undefined");
                }
            }
            CoreFormKind::Door { reason, .. } => {
                self.push_str("((() => { throw new Error(");
                self.write_js_string(reason);
                self.push_str("); })() as never)");
            }
            CoreFormKind::Define { .. }
            | CoreFormKind::DefineFn { .. }
            | CoreFormKind::Require { .. } => {
                self.push_str("undefined");
            }
        }
        self.record(form, start);
    }

    fn write_js_string(&mut self, s: &str) {
        self.push_char('"');
        for ch in s.chars() {
            match ch {
                '\\' => self.push_str("\\\\"),
                '"' => self.push_str("\\\""),
                '\n' => self.push_str("\\n"),
                '\r' => self.push_str("\\r"),
                '\t' => self.push_str("\\t"),
                c => self.push_char(c),
            }
        }
        self.push_char('"');
    }
}
