use crate::decode::decode_scheme_string_tolerant;
use crate::errors::{ArrivalSyntaxError, Span, SyntaxDiagnostic};
use crate::lexer::{
    LexOptions, Token, TokenFlags, TokenKind, UnterminatedKind, format_close_suffix, lex_scheme,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ListOpen {
    #[serde(rename = "(")]
    Paren,
    #[serde(rename = "[")]
    Bracket,
    #[serde(rename = "{")]
    Brace,
    #[serde(rename = "#(")]
    Vector,
    #[serde(rename = "#u8(")]
    Bytevector,
}

impl ListOpen {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Paren => "(",
            Self::Bracket => "[",
            Self::Brace => "{",
            Self::Vector => "#(",
            Self::Bytevector => "#u8(",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtomNode {
    pub atom: String,
    #[serde(skip_serializing_if = "Option::is_none", rename = "str")]
    pub is_str: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decoded: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lead: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trail: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListNode {
    pub list: Vec<Node>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<ListOpen>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lead: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trail: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Node {
    Atom(AtomNode),
    List(ListNode),
}

impl Node {
    pub fn span(&self) -> Option<Span> {
        match self {
            Self::Atom(a) => a.span,
            Self::List(l) => l.span,
        }
    }

    fn set_lead(&mut self, lead: Vec<String>) {
        if lead.is_empty() {
            return;
        }
        match self {
            Self::Atom(a) => a.lead = Some(lead),
            Self::List(l) => l.lead = Some(lead),
        }
    }

    fn push_trail(&mut self, comment: String) {
        let slot = match self {
            Self::Atom(a) => &mut a.trail,
            Self::List(l) => &mut l.trail,
        };
        slot.get_or_insert_with(Vec::new).push(comment);
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ParseSyntaxOptions {
    #[serde(default)]
    pub tolerant: bool,
    #[serde(default)]
    pub strict: bool,
    #[serde(default, rename = "rejectInvalidTokens")]
    pub reject_invalid_tokens: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseSyntaxResult {
    pub forms: Vec<Node>,
    pub diagnostics: Vec<SyntaxDiagnostic>,
    #[serde(rename = "closeSuffix")]
    pub close_suffix: String,
    pub closeable: bool,
    #[serde(rename = "danglingPrefix")]
    pub dangling_prefix: bool,
}

#[derive(Clone, Copy)]
struct OpenerSpec {
    open: ListOpen,
    close_kind: TokenKind,
    close_char: char,
}

fn opener_spec(kind: TokenKind) -> Option<OpenerSpec> {
    match kind {
        TokenKind::LParen => Some(OpenerSpec {
            open: ListOpen::Paren,
            close_kind: TokenKind::RParen,
            close_char: ')',
        }),
        TokenKind::LBracket => Some(OpenerSpec {
            open: ListOpen::Bracket,
            close_kind: TokenKind::RBracket,
            close_char: ']',
        }),
        TokenKind::LBrace => Some(OpenerSpec {
            open: ListOpen::Brace,
            close_kind: TokenKind::RBrace,
            close_char: '}',
        }),
        TokenKind::VectorOpen => Some(OpenerSpec {
            open: ListOpen::Vector,
            close_kind: TokenKind::RParen,
            close_char: ')',
        }),
        TokenKind::BytevectorOpen => Some(OpenerSpec {
            open: ListOpen::Bytevector,
            close_kind: TokenKind::RParen,
            close_char: ')',
        }),
        _ => None,
    }
}

fn prefix_head(kind: TokenKind) -> Option<&'static str> {
    match kind {
        TokenKind::Quote => Some("quote"),
        TokenKind::Quasiquote => Some("quasiquote"),
        TokenKind::Unquote => Some("unquote"),
        TokenKind::UnquoteSplicing => Some("unquote-splicing"),
        _ => None,
    }
}

fn is_closing_kind(kind: TokenKind) -> bool {
    matches!(kind, TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace)
}

fn is_trivia_kind(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Whitespace | TokenKind::LineComment | TokenKind::BlockComment
    )
}

fn normalize_atom_raw(raw: &str) -> (String, Option<String>) {
    if raw.len() > 2 && raw.starts_with("#:") && !raw.starts_with("#::") {
        (format!(":{}", &raw[2..]), Some(raw.to_string()))
    } else {
        (raw.to_string(), None)
    }
}

struct Parser<'a> {
    src_u16_len: u32,
    toks: &'a [Token],
    pos: usize,
    tolerant: bool,
    reject_invalid_tokens: bool,
    diagnostics: Vec<SyntaxDiagnostic>,
    pending_lead: Vec<String>,
    saw_newline_since_node: bool,
    dangling_prefix: bool,
}

impl<'a> Parser<'a> {
    fn skip_trivia(&mut self, mut last_node: Option<&mut Node>) {
        while self.pos < self.toks.len() {
            let t = &self.toks[self.pos];
            match t.kind {
                TokenKind::Whitespace | TokenKind::BlockComment => {
                    if t.raw.contains('\n') || t.raw.contains('\r') {
                        self.saw_newline_since_node = true;
                    }
                    self.pos += 1;
                }
                TokenKind::LineComment => {
                    let text = t.raw.trim_end().to_string();
                    if !self.saw_newline_since_node {
                        if let Some(node) = last_node.as_deref_mut() {
                            node.push_trail(text);
                            self.pos += 1;
                            continue;
                        }
                    }
                    self.pending_lead.push(text);
                    self.pos += 1;
                }
                _ => break,
            }
        }
    }

    fn peek_sig_after_current(&self) -> Option<&'a Token> {
        for k in (self.pos + 1)..self.toks.len() {
            if !is_trivia_kind(self.toks[k].kind) {
                return Some(&self.toks[k]);
            }
        }
        None
    }

    fn record_syntax_error(&mut self, diag: SyntaxDiagnostic) -> Result<(), ArrivalSyntaxError> {
        self.diagnostics.push(diag.clone());
        if !self.tolerant {
            return Err(ArrivalSyntaxError::new(
                diag.code,
                diag.message,
                diag.span,
                diag.unterminated.unwrap_or(false),
                diag.hint,
            ));
        }
        Ok(())
    }

    fn finish_node(&mut self, mut node: Node, lead: Vec<String>) -> Node {
        node.set_lead(lead);
        self.saw_newline_since_node = false;
        node
    }

    fn read_datum(&mut self, last_sibling: Option<&mut Node>) -> Result<Node, ArrivalSyntaxError> {
        self.skip_trivia(last_sibling);
        while self.pos < self.toks.len() && self.toks[self.pos].kind == TokenKind::DatumComment {
            let dc_tok = &self.toks[self.pos];
            self.pos += 1;
            let saved_lead = std::mem::take(&mut self.pending_lead);
            let saved_nl = self.saw_newline_since_node;
            self.skip_trivia(None);
            if self.pos >= self.toks.len() || is_closing_kind(self.toks[self.pos].kind) {
                self.dangling_prefix = true;
                let eof = self.pos >= self.toks.len();
                let res = self.record_syntax_error(SyntaxDiagnostic {
                    code: if eof {
                        "E-UNTERMINATED".to_string()
                    } else {
                        "E-EXPECTING-DATUM".to_string()
                    },
                    message: if eof {
                        "Expecting expression, eof found after datum comment".to_string()
                    } else {
                        format!("expected datum after '{}'", dc_tok.raw)
                    },
                    span: dc_tok.span,
                    unterminated: Some(eof),
                    hint: None,
                });
                self.pending_lead = saved_lead;
                self.saw_newline_since_node = saved_nl;
                res?;
                break;
            }
            let _discarded = self.read_datum(None)?;
            self.pending_lead = saved_lead;
            self.saw_newline_since_node = saved_nl;
            self.skip_trivia(None);
        }

        let lead = std::mem::take(&mut self.pending_lead);
        let Some(t) = self.toks.get(self.pos) else {
            self.record_syntax_error(SyntaxDiagnostic {
                code: "E-UNTERMINATED".to_string(),
                message: "Expecting expression, eof found".to_string(),
                span: [self.src_u16_len, self.src_u16_len],
                unterminated: Some(true),
                hint: None,
            })?;
            return Ok(self.finish_node(
                Node::Atom(AtomNode {
                    atom: String::new(),
                    is_str: None,
                    decoded: None,
                    raw: None,
                    lead: None,
                    trail: None,
                    span: Some([self.src_u16_len, self.src_u16_len]),
                }),
                lead,
            ));
        };

        if let Some(spec) = opener_spec(t.kind) {
            let list = self.read_list(t, spec)?;
            return Ok(self.finish_node(Node::List(list), lead));
        }

        if is_closing_kind(t.kind) {
            self.pos += 1;
            self.record_syntax_error(SyntaxDiagnostic {
                code: "E-UNEXPECTED-CLOSER".to_string(),
                message: format!("unexpected '{}' at offset {}", t.raw, t.span[0]),
                span: t.span,
                unterminated: None,
                hint: None,
            })?;
            return Ok(self.finish_node(
                Node::Atom(AtomNode {
                    atom: t.raw.clone(),
                    is_str: None,
                    decoded: None,
                    raw: None,
                    lead: None,
                    trail: None,
                    span: Some(t.span),
                }),
                lead,
            ));
        }

        if let Some(head) = prefix_head(t.kind) {
            self.pos += 1;
            self.skip_trivia(None);
            let next_tok = self.toks.get(self.pos);
            if next_tok.is_none() || next_tok.is_some_and(|nt| is_closing_kind(nt.kind)) {
                self.dangling_prefix = true;
                self.record_syntax_error(SyntaxDiagnostic {
                    code: if next_tok.is_some() {
                        "E-EXPECTING-DATUM".to_string()
                    } else {
                        "E-UNTERMINATED".to_string()
                    },
                    message: match next_tok {
                        Some(nt) => format!("expected datum after '{}' before '{}'", t.raw, nt.raw),
                        None => "Expecting expression, eof found".to_string(),
                    },
                    span: t.span,
                    unterminated: Some(next_tok.is_none()),
                    hint: None,
                })?;
                return Ok(self.finish_node(
                    Node::List(ListNode {
                        list: vec![
                            Node::Atom(AtomNode {
                                atom: head.to_string(),
                                is_str: None,
                                decoded: None,
                                raw: None,
                                lead: None,
                                trail: None,
                                span: None,
                            }),
                            Node::Atom(AtomNode {
                                atom: String::new(),
                                is_str: None,
                                decoded: None,
                                raw: None,
                                lead: None,
                                trail: None,
                                span: None,
                            }),
                        ],
                        open: None,
                        lead: None,
                        trail: None,
                        span: Some(t.span),
                    }),
                    lead,
                ));
            }
            let target = self.read_datum(None)?;
            let end = target.span().map_or(self.src_u16_len, |s| s[1]);
            return Ok(self.finish_node(
                Node::List(ListNode {
                    list: vec![
                        Node::Atom(AtomNode {
                            atom: head.to_string(),
                            is_str: None,
                            decoded: None,
                            raw: None,
                            lead: None,
                            trail: None,
                            span: None,
                        }),
                        target,
                    ],
                    open: None,
                    lead: None,
                    trail: None,
                    span: Some([t.span[0], end]),
                }),
                lead,
            ));
        }

        if t.kind == TokenKind::DatumLabelDef || t.kind == TokenKind::DatumLabelRef {
            self.pos += 1;
            if t.kind == TokenKind::DatumLabelDef {
                self.skip_trivia(None);
                let next_tok = self.toks.get(self.pos);
                if next_tok.is_none() || next_tok.is_some_and(|nt| is_closing_kind(nt.kind)) {
                    self.dangling_prefix = true;
                    self.record_syntax_error(SyntaxDiagnostic {
                        code: if next_tok.is_some() {
                            "E-EXPECTING-DATUM".to_string()
                        } else {
                            "E-UNTERMINATED".to_string()
                        },
                        message: if next_tok.is_some() {
                            format!("expected datum after '{}'", t.raw)
                        } else {
                            "Expecting expression, eof found".to_string()
                        },
                        span: t.span,
                        unterminated: Some(next_tok.is_none()),
                        hint: None,
                    })?;
                    return Ok(self.finish_node(
                        Node::Atom(AtomNode {
                            atom: t.raw.clone(),
                            is_str: None,
                            decoded: None,
                            raw: None,
                            lead: None,
                            trail: None,
                            span: Some(t.span),
                        }),
                        lead,
                    ));
                }
                let datum = self.read_datum(None)?;
                let end = datum.span().map_or(self.src_u16_len, |s| s[1]);
                return Ok(self.finish_node(
                    Node::List(ListNode {
                        list: vec![
                            Node::Atom(AtomNode {
                                atom: t.raw.clone(),
                                is_str: None,
                                decoded: None,
                                raw: None,
                                lead: None,
                                trail: None,
                                span: None,
                            }),
                            datum,
                        ],
                        open: None,
                        lead: None,
                        trail: None,
                        span: Some([t.span[0], end]),
                    }),
                    lead,
                ));
            }
            return Ok(self.finish_node(
                Node::Atom(AtomNode {
                    atom: t.raw.clone(),
                    is_str: None,
                    decoded: None,
                    raw: None,
                    lead: None,
                    trail: None,
                    span: Some(t.span),
                }),
                lead,
            ));
        }

        if t.kind == TokenKind::String {
            self.pos += 1;
            let unterminated = (t.flags & TokenFlags::UNTERMINATED) != 0;
            if !self.tolerant && unterminated {
                return Err(ArrivalSyntaxError::new(
                    "E-UNTERMINATED",
                    "unterminated string literal '\"'",
                    t.span,
                    true,
                    None,
                ));
            }
            let inner = if !unterminated && t.raw.len() >= 2 {
                &t.raw[1..t.raw.len() - 1]
            } else if !t.raw.is_empty() {
                &t.raw[1..]
            } else {
                ""
            };
            return Ok(self.finish_node(
                Node::Atom(AtomNode {
                    atom: inner.to_string(),
                    is_str: Some(true),
                    decoded: Some(decode_scheme_string_tolerant(inner)),
                    raw: None,
                    lead: None,
                    trail: None,
                    span: Some(t.span),
                }),
                lead,
            ));
        }

        self.pos += 1;
        let unterminated = (t.flags & TokenFlags::UNTERMINATED) != 0;
        if self.reject_invalid_tokens && t.kind == TokenKind::Invalid {
            if let Some(code) = &t.error_code {
                self.record_syntax_error(SyntaxDiagnostic {
                    code: code.clone(),
                    message: t.error_message.clone().unwrap_or_else(|| code.clone()),
                    span: t.span,
                    unterminated: Some(unterminated),
                    hint: None,
                })?;
            }
        } else if !self.tolerant && unterminated {
            return Err(ArrivalSyntaxError::new(
                t.error_code.as_deref().unwrap_or("E-UNTERMINATED"),
                t.error_message
                    .clone()
                    .unwrap_or_else(|| format!("unterminated token '{}'", t.raw)),
                t.span,
                true,
                None,
            ));
        }

        let (atom, raw_original) = normalize_atom_raw(&t.raw);
        Ok(self.finish_node(
            Node::Atom(AtomNode {
                atom,
                is_str: None,
                decoded: None,
                raw: raw_original,
                lead: None,
                trail: None,
                span: Some(t.span),
            }),
            lead,
        ))
    }

    fn read_list(&mut self, open_tok: &'a Token, spec: OpenerSpec) -> Result<ListNode, ArrivalSyntaxError> {
        self.pos += 1;
        let mut items: Vec<Node> = Vec::new();
        let mut sep_consumed = false;
        let mut colon_consumed = false;

        loop {
            self.skip_trivia(items.last_mut());
            let Some(t) = self.toks.get(self.pos) else {
                self.pending_lead.clear();
                self.record_syntax_error(SyntaxDiagnostic {
                    code: "E-UNTERMINATED".to_string(),
                    message: format!("unbalanced '{}'", spec.open.as_str()),
                    span: [open_tok.span[0], self.src_u16_len],
                    unterminated: Some(true),
                    hint: None,
                })?;
                return Ok(ListNode {
                    list: items,
                    open: (spec.open != ListOpen::Paren).then_some(spec.open),
                    lead: None,
                    trail: None,
                    span: Some([open_tok.span[0], self.src_u16_len]),
                });
            };

            if t.kind == spec.close_kind {
                self.pending_lead.clear();
                self.pos += 1;
                return Ok(ListNode {
                    list: items,
                    open: (spec.open != ListOpen::Paren).then_some(spec.open),
                    lead: None,
                    trail: None,
                    span: Some([open_tok.span[0], t.span[1]]),
                });
            }

            if is_closing_kind(t.kind) {
                self.pending_lead.clear();
                self.pos += 1;
                self.record_syntax_error(SyntaxDiagnostic {
                    code: "E-MISMATCHED-DELIMITER".to_string(),
                    message: format!(
                        "mismatched delimiter: expected '{}' to close '{}', got '{}'",
                        spec.close_char,
                        spec.open.as_str(),
                        t.raw
                    ),
                    span: t.span,
                    unterminated: None,
                    hint: None,
                })?;
                return Ok(ListNode {
                    list: items,
                    open: (spec.open != ListOpen::Paren).then_some(spec.open),
                    lead: None,
                    trail: None,
                    span: Some([open_tok.span[0], t.span[1]]),
                });
            }

            if spec.open == ListOpen::Bracket && t.kind == TokenKind::Unquote {
                let next_sig = self.peek_sig_after_current();
                let detached = next_sig.is_none_or(|ns| ns.span[0] > t.span[1]);
                if (!items.is_empty() && !sep_consumed) || detached {
                    self.pos += 1;
                    sep_consumed = true;
                    continue;
                }
            }
            if spec.open == ListOpen::Brace {
                if t.kind == TokenKind::Unquote {
                    let next_sig = self.peek_sig_after_current();
                    let detached = next_sig.is_none_or(|ns| ns.span[0] > t.span[1]);
                    if (!items.is_empty() && items.len() % 2 == 0 && !sep_consumed) || detached {
                        self.pos += 1;
                        sep_consumed = true;
                        continue;
                    }
                }
                if items.len() % 2 == 1
                    && !colon_consumed
                    && t.kind == TokenKind::Symbol
                    && t.raw == ":"
                {
                    self.pos += 1;
                    colon_consumed = true;
                    continue;
                }
            }

            let datum = self.read_datum(items.last_mut())?;
            items.push(datum);
            sep_consumed = false;
            colon_consumed = false;
        }
    }
}

fn parse_syntax_inner(
    src: &str,
    opts: &ParseSyntaxOptions,
    compute_close_suffix: bool,
) -> Result<ParseSyntaxResult, ArrivalSyntaxError> {
    let lex = lex_scheme(
        src,
        &LexOptions {
            attach_trivia: true,
            tolerant: true,
            strict: opts.strict,
            ..Default::default()
        },
    );

    if !opts.tolerant && lex.unterminated_kind == Some(UnterminatedKind::BlockComment) {
        if let Some(diag) = lex.diagnostics.iter().find(|d| d.code == "E-UNTERMINATED") {
            return Err(ArrivalSyntaxError::new(
                diag.code.clone(),
                diag.message.clone(),
                diag.span,
                true,
                None,
            ));
        }
    }

    let src_u16_len: u32 = lex.tokens.last().map(|t| t.span[1]).unwrap_or(0);
    let mut parser = Parser {
        src_u16_len,
        toks: &lex.tokens,
        pos: 0,
        tolerant: opts.tolerant,
        reject_invalid_tokens: opts.reject_invalid_tokens,
        diagnostics: lex.diagnostics,
        pending_lead: Vec::new(),
        saw_newline_since_node: false,
        dangling_prefix: false,
    };

    let mut forms: Vec<Node> = Vec::new();
    loop {
        parser.skip_trivia(forms.last_mut());
        if parser.pos >= parser.toks.len() {
            break;
        }
        if parser.toks[parser.pos].kind == TokenKind::DatumComment {
            let dc_tok = &parser.toks[parser.pos];
            parser.pos += 1;
            let saved_lead = std::mem::take(&mut parser.pending_lead);
            let saved_nl = parser.saw_newline_since_node;
            parser.skip_trivia(None);
            if parser.pos >= parser.toks.len() {
                parser.dangling_prefix = true;
                let res = parser.record_syntax_error(SyntaxDiagnostic {
                    code: "E-UNTERMINATED".to_string(),
                    message: "Expecting expression, eof found after datum comment".to_string(),
                    span: dc_tok.span,
                    unterminated: Some(true),
                    hint: None,
                });
                parser.pending_lead = saved_lead;
                res?;
                break;
            }
            let _discarded = parser.read_datum(None)?;
            parser.pending_lead = saved_lead;
            parser.saw_newline_since_node = saved_nl;
            continue;
        }
        let form = parser.read_datum(forms.last_mut())?;
        forms.push(form);
    }

    let close_suffix = if compute_close_suffix {
        format_close_suffix(
            lex.unterminated_kind,
            lex.unclosed_block_comment_depth,
            lex.trailing_backslash_in_string,
            &lex.open_delims,
        )
    } else {
        String::new()
    };

    Ok(ParseSyntaxResult {
        forms,
        diagnostics: parser.diagnostics,
        close_suffix,
        closeable: lex.unterminated_kind.is_none() && !parser.dangling_prefix,
        dangling_prefix: parser.dangling_prefix,
    })
}

/// Parse `src` into span- and comment-preserving `Node` trees using `lex_scheme`.
pub fn parse_syntax(src: &str, opts: &ParseSyntaxOptions) -> Result<ParseSyntaxResult, ArrivalSyntaxError> {
    parse_syntax_inner(src, opts, true)
}

pub fn parse_sexprs(src: &str) -> Result<Vec<Node>, ArrivalSyntaxError> {
    Ok(parse_syntax_inner(src, &ParseSyntaxOptions::default(), false)?.forms)
}

pub fn parse_sexprs_tolerant(src: &str) -> ParseSyntaxResult {
    parse_syntax_inner(
        src,
        &ParseSyntaxOptions {
            tolerant: true,
            ..Default::default()
        },
        true,
    )
    .expect("tolerant parse_syntax never returns Err")
}

/// One top-level Scheme form sliced directly from source text with its exact UTF-16 `span`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopLevelFormSlice {
    pub span: Span,
    pub text: String,
}

fn utf16_to_byte_offsets(src: &str) -> Vec<usize> {
    let mut map = Vec::with_capacity(src.len() + 1);
    for (byte_idx, ch) in src.char_indices() {
        let units = ch.len_utf16();
        for _ in 0..units {
            map.push(byte_idx);
        }
    }
    map.push(src.len());
    map
}

/// Split `src` into its top-level forms with exact UTF-16 spans and trimmed source slices.
///
/// Uses the real tolerant parser so line comments, `#|...|#` block comments, `#;` datum
/// comments, strings, bar-quoted symbols, quote prefixes, and UTF-16 surrogate pairs are
/// handled accurately without ad-hoc bracket counting.
pub fn split_top_level_forms(src: &str) -> Vec<TopLevelFormSlice> {
    let parsed = parse_sexprs_tolerant(src);
    if parsed.forms.is_empty() {
        return Vec::new();
    }
    let utf16_map = utf16_to_byte_offsets(src);
    let max_u16 = utf16_map.len().saturating_sub(1);
    let mut out = Vec::with_capacity(parsed.forms.len());
    for node in &parsed.forms {
        if let Some(span) = node.span() {
            let s = (span[0] as usize).min(max_u16);
            let e = (span[1] as usize).min(max_u16);
            if s <= e {
                let text = src[utf16_map[s]..utf16_map[e]].trim().to_string();
                if !text.is_empty() {
                    out.push(TopLevelFormSlice { span, text });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod split_tests {
    use super::*;

    #[test]
    fn split_top_level_forms_skips_comments_and_handles_utf16_spans() {
        let src = "; leading comment\n(define x \"🚀\") #;(ignored form)\n(+ 1 2)\n";
        let forms = split_top_level_forms(src);
        assert_eq!(forms.len(), 2);
        assert_eq!(forms[0].text, "(define x \"🚀\")");
        assert_eq!(forms[1].text, "(+ 1 2)");
        assert!(forms[0].span[1] < forms[1].span[0]);
    }
}
