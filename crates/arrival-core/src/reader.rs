//! Full R7RS datum reader over `arrival_syntax::lex_scheme` producing `ValueId`s
//! inside a [`ValueArena`], with exact UTF-16 spans, `#0=`/`#0#` cyclic datum labels,
//! `#\char` named + hex literals, `#u8(...)` bytevectors, `#(...)` and `[...]` vectors,
//! `{...}` dict literals, and quote/quasiquote shorthands.

use crate::arena::ValueArena;
use crate::error::ArrivalError;
use crate::numbers::{SchemeNumber, looks_like_number, parse_scheme_number};
use crate::value::{ValueFlags, ValueId, ValuePayload};
use arrival_syntax::{
    DecodeResult, Dialect, LexOptions, Span, Token, TokenFlags, TokenKind,
    decode_composed_symbol, decode_composed_symbol_segments, decode_hex_scalar,
    decode_scheme_string, lex_scheme,
};
use std::collections::{HashMap, HashSet};

const MAX_NESTING_DEPTH: usize = 2000;

/// Configuration options for [`read_program_with_options`].
#[derive(Debug, Clone)]
pub struct ReadOptions {
    pub dialect: Option<Dialect>,
    pub strict: bool,
    pub max_nesting_depth: usize,
}

impl Default for ReadOptions {
    fn default() -> Self {
        Self {
            dialect: None,
            strict: false,
            max_nesting_depth: MAX_NESTING_DEPTH,
        }
    }
}

/// Read all top-level Scheme datums from `source` into `arena`.
pub fn read_program(source: &str, arena: &mut ValueArena) -> Result<Vec<ValueId>, ArrivalError> {
    read_program_with_options(source, arena, &ReadOptions::default())
}

/// Read all top-level Scheme datums from `source` with explicit [`ReadOptions`].
pub fn read_program_with_options(
    source: &str,
    arena: &mut ValueArena,
    options: &ReadOptions,
) -> Result<Vec<ValueId>, ArrivalError> {
    let lex_res = lex_scheme(
        source,
        &LexOptions {
            dialect: options.dialect,
            tolerant: false,
            strict: options.strict,
            attach_trivia: false,
            flat_stream: false,
        },
    );
    if let Some(diag) = lex_res.diagnostics.first() {
        let mut err = ArrivalError::syntax_with_code(&diag.code, &diag.message).with_span(diag.span);
        if let Some(hint) = &diag.hint {
            err = err.with_hint(hint.clone());
        }
        return Err(err);
    }

    let tokens: Vec<Token> = lex_res
        .tokens
        .into_iter()
        .filter(|t| {
            !matches!(
                t.kind,
                TokenKind::Whitespace
                    | TokenKind::LineComment
                    | TokenKind::BlockComment
                    | TokenKind::Directive
            )
        })
        .collect();

    let mut reader = Reader {
        source,
        tokens: &tokens,
        pos: 0,
        labels: HashMap::new(),
        arena,
        max_nesting_depth: options.max_nesting_depth,
        discard_depth: 0,
    };

    reader.read_all()
}

/// Read exactly one datum from `source` into `arena`.
pub fn read_datum(source: &str, arena: &mut ValueArena) -> Result<ValueId, ArrivalError> {
    let forms = read_program(source, arena)?;
    match forms.as_slice() {
        [only] => Ok(*only),
        [] => Err(ArrivalError::syntax("expected a datum, got end of input")),
        _ => Err(ArrivalError::syntax(
            "expected a single datum, got multiple top-level forms",
        )),
    }
}

/// Spelling of a top-level wrapper spliced by [`unwrap_top_level_forms`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TopLevelSpliceKind {
    Begin,
    List,
    Vector,
}

/// Result of splicing top-level `(begin ...)`, `(list ...)`, and `[...]` wrappers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopLevelUnwrap {
    pub forms: Vec<ValueId>,
    pub kinds: Vec<TopLevelSpliceKind>,
}

fn top_level_splice_body(
    form: ValueId,
    arena: &ValueArena,
) -> Option<(TopLevelSpliceKind, Vec<ValueId>)> {
    match arena.slot(form).payload {
        ValuePayload::Vector { .. } => {
            if (arena.flags(form) & ValueFlags::EVAL_ELEMENTS) == 0 {
                // Constant `#(...)` data vector is self-evaluating, not an executable splice.
                return None;
            }
            let elems = arena.as_vector(form)?.to_vec();
            Some((TopLevelSpliceKind::Vector, elems))
        }
        ValuePayload::Pair { car, cdr } => {
            let head_sym = arena.as_symbol(car)?;
            let kind = match arena.symbol_name(head_sym) {
                "begin" => TopLevelSpliceKind::Begin,
                "list" => TopLevelSpliceKind::List,
                _ => return None,
            };
            let (body, tail) = arena.split_list(cdr);
            if !matches!(arena.slot(tail).payload, ValuePayload::Nil) {
                // Improper `(begin . x)` / `(list . x)` is not a splice; leave it for eval.
                return None;
            }
            Some((kind, body))
        }
        _ => None,
    }
}

/// Recursively splice top-level `(begin ...)`, `(list ...)`, and `[...]` wrappers into a
/// flat statement list while preserving inner `ValueId`s (and their spans/flags).
pub fn unwrap_top_level_forms(forms: &[ValueId], arena: &ValueArena) -> TopLevelUnwrap {
    let mut out = Vec::with_capacity(forms.len());
    let mut kinds = Vec::new();
    let mut visited: HashSet<ValueId> = HashSet::new();
    let mut stack: Vec<ValueId> = forms.iter().rev().copied().collect();
    while let Some(form) = stack.pop() {
        if !visited.contains(&form)
            && let Some((kind, body)) = top_level_splice_body(form, arena)
        {
            visited.insert(form);
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
            for inner in body.into_iter().rev() {
                stack.push(inner);
            }
        } else {
            out.push(form);
        }
    }
    TopLevelUnwrap { forms: out, kinds }
}

struct Reader<'a> {
    source: &'a str,
    tokens: &'a [Token],
    pos: usize,
    labels: HashMap<u32, ValueId>,
    arena: &'a mut ValueArena,
    max_nesting_depth: usize,
    discard_depth: usize,
}

enum ReadFrame {
    DatumComment,
    List {
        open_span: Span,
        items: Vec<ValueId>,
    },
    ListDotTail {
        open_span: Span,
        items: Vec<ValueId>,
    },
    ListAfterDot {
        open_span: Span,
        items: Vec<ValueId>,
        tail: ValueId,
    },
    Vector {
        open_span: Span,
        closing: TokenKind,
        flags: u16,
        elems: Vec<ValueId>,
        sep_consumed: bool,
    },
    Bytevector {
        open_span: Span,
        bytes: Vec<u8>,
    },
    Dict {
        open_span: Span,
        forms: Vec<ValueId>,
        sep_consumed: bool,
        colon_consumed: bool,
    },
    Shorthand {
        head_name: &'static str,
        op_span: Span,
    },
    DatumLabel {
        placeholder: ValueId,
    },
}

impl<'a> Reader<'a> {
    fn is_eof(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn peek(&self) -> Option<&'a Token> {
        self.tokens.get(self.pos)
    }

    fn bump(&mut self) -> Option<&'a Token> {
        let tok = self.tokens.get(self.pos);
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn check_depth(&self, frames: &[ReadFrame], span: Span) -> Result<(), ArrivalError> {
        if frames.len() >= self.max_nesting_depth {
            return Err(ArrivalError::syntax(format!(
                "input nesting depth exceeded {}",
                self.max_nesting_depth
            ))
            .with_span(span));
        }
        Ok(())
    }

    fn read_all(&mut self) -> Result<Vec<ValueId>, ArrivalError> {
        let mut forms = Vec::new();
        let mut frames: Vec<ReadFrame> = Vec::new();

        loop {
            // Skip any datum comments (`#; <datum>`).
            while let Some(tok) = self.peek() {
                if tok.kind == TokenKind::DatumComment {
                    let comment_span = tok.span;
                    self.check_depth(&frames, comment_span)?;
                    self.bump();
                    if self.is_eof() {
                        return Err(ArrivalError::syntax_with_code(
                            "E-UNTERMINATED",
                            "expected datum after '#;'",
                        )
                        .with_span(comment_span));
                    }
                    if self.peek().is_some_and(|t| {
                        matches!(
                            t.kind,
                            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
                        )
                    }) {
                        return Err(ArrivalError::syntax_with_code(
                            "E-EXPECTING-DATUM",
                            "expected datum after '#;'",
                        )
                        .with_span(comment_span));
                    }
                    frames.push(ReadFrame::DatumComment);
                    self.discard_depth += 1;
                } else {
                    break;
                }
            }

            // Check if the innermost open container is closing or consuming a separator/dot.
            let mut completed: Option<ValueId> = None;
            let mut need_continue = false;
            match frames.last_mut() {
                Some(ReadFrame::List { open_span, items }) => {
                    let open_span = *open_span;
                    let Some(next) = self.peek() else {
                        return Err(ArrivalError::syntax_with_code(
                            "E-UNTERMINATED",
                            "unterminated list '('",
                        )
                        .with_span(open_span));
                    };
                    if next.kind == TokenKind::RParen {
                        let close_span = next.span;
                        self.bump();
                        let Some(ReadFrame::List { open_span, items }) = frames.pop() else {
                            unreachable!();
                        };
                        let id = self.arena.alloc_list(&items);
                        if !items.is_empty() {
                            self.set_list_spine_spans(id, items.len(), [open_span[0], close_span[1]]);
                        }
                        completed = Some(id);
                    } else if next.kind == TokenKind::RBracket || next.kind == TokenKind::RBrace {
                        return Err(ArrivalError::syntax_with_code(
                            "E-BRACKET-MISMATCH",
                            format!("mismatched closing '{}' for '('", next.raw),
                        )
                        .with_span(next.span));
                    } else if next.kind == TokenKind::Dot {
                        let dot_span = next.span;
                        if items.is_empty() {
                            // Loose reader treats leading `.` in `(.)` / `(. a)` as a plain symbol.
                            self.bump();
                            let id = self.arena.alloc_symbol(".");
                            self.arena.set_span(id, dot_span);
                            completed = Some(id);
                        } else {
                            let Some(ReadFrame::List { open_span, items }) = frames.pop() else {
                                unreachable!();
                            };
                            self.bump();
                            if self.is_eof()
                                || self.peek().is_some_and(|t| {
                                    matches!(
                                        t.kind,
                                        TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
                                    )
                                })
                            {
                                return Err(ArrivalError::syntax_with_code(
                                    "E-EXPECTING-DATUM",
                                    "expecting datum after '.'",
                                )
                                .with_span(dot_span));
                            }
                            frames.push(ReadFrame::ListDotTail { open_span, items });
                            need_continue = true;
                        }
                    }
                }
                Some(ReadFrame::ListAfterDot { open_span, .. }) => {
                    let open_span = *open_span;
                    let Some(close) = self.peek() else {
                        return Err(ArrivalError::syntax_with_code(
                            "E-UNTERMINATED",
                            "unterminated dotted list",
                        )
                        .with_span(open_span));
                    };
                    if close.kind == TokenKind::RBracket || close.kind == TokenKind::RBrace {
                        return Err(ArrivalError::syntax_with_code(
                            "E-BRACKET-MISMATCH",
                            format!("mismatched closing '{}' for '('", close.raw),
                        )
                        .with_span(close.span));
                    }
                    if close.kind != TokenKind::RParen {
                        return Err(ArrivalError::syntax_with_code(
                            "E-DOT-EXTRA-ELEMENT",
                            "more than one element after dot",
                        )
                        .with_span(close.span));
                    }
                    let close_span = close.span;
                    self.bump();
                    let Some(ReadFrame::ListAfterDot {
                        open_span,
                        items,
                        tail,
                    }) = frames.pop()
                    else {
                        unreachable!();
                    };
                    let id = self.arena.alloc_improper_list(&items, tail);
                    if !items.is_empty() {
                        self.set_list_spine_spans(id, items.len(), [open_span[0], close_span[1]]);
                    }
                    completed = Some(id);
                }
                Some(ReadFrame::Vector {
                    open_span,
                    closing,
                    flags,
                    elems,
                    sep_consumed,
                }) => {
                    let open_span = *open_span;
                    let closing = *closing;
                    let eval_vec = (*flags & ValueFlags::EVAL_ELEMENTS) != 0;
                    let Some(next) = self.peek() else {
                        return Err(ArrivalError::syntax_with_code(
                            "E-UNTERMINATED",
                            "unterminated vector",
                        )
                        .with_span(open_span));
                    };
                    if next.kind == closing {
                        let close_span = next.span;
                        self.bump();
                        let Some(ReadFrame::Vector {
                            open_span,
                            flags,
                            elems,
                            ..
                        }) = frames.pop()
                        else {
                            unreachable!();
                        };
                        let id = self.arena.alloc_vector(&elems, flags);
                        self.arena.set_span(id, [open_span[0], close_span[1]]);
                        completed = Some(id);
                    } else if matches!(
                        next.kind,
                        TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
                    ) {
                        return Err(ArrivalError::syntax_with_code(
                            "E-BRACKET-MISMATCH",
                            format!("mismatched closing '{}' for vector", next.raw),
                        )
                        .with_span(next.span));
                    } else if next.kind == TokenKind::Dot {
                        return Err(ArrivalError::syntax_with_code(
                            "E-LITERAL-DOT",
                            "'.' not allowed in a vector",
                        )
                        .with_span(next.span));
                    } else if eval_vec
                        && next.kind == TokenKind::Unquote
                        && !elems.is_empty()
                        && !*sep_consumed
                    {
                        self.bump();
                        *sep_consumed = true;
                        need_continue = true;
                    } else {
                        *sep_consumed = false;
                    }
                }
                Some(ReadFrame::Bytevector { open_span, .. }) => {
                    let open_span = *open_span;
                    let Some(next) = self.peek() else {
                        return Err(ArrivalError::syntax_with_code(
                            "E-UNTERMINATED",
                            "unterminated bytevector '#u8('",
                        )
                        .with_span(open_span));
                    };
                    if next.kind == TokenKind::RParen {
                        let close_span = next.span;
                        self.bump();
                        let Some(ReadFrame::Bytevector { open_span, bytes }) = frames.pop() else {
                            unreachable!();
                        };
                        let id = self.arena.alloc_bytevector(&bytes);
                        self.arena.set_span(id, [open_span[0], close_span[1]]);
                        completed = Some(id);
                    } else if next.kind == TokenKind::RBracket || next.kind == TokenKind::RBrace {
                        return Err(ArrivalError::syntax_with_code(
                            "E-BRACKET-MISMATCH",
                            format!("mismatched closing '{}' for '#u8('", next.raw),
                        )
                        .with_span(next.span));
                    } else if next.kind == TokenKind::Dot {
                        return Err(ArrivalError::syntax_with_code(
                            "E-LITERAL-DOT",
                            "'.' not allowed in a bytevector",
                        )
                        .with_span(next.span));
                    }
                }
                Some(ReadFrame::Dict {
                    open_span,
                    forms: dict_forms,
                    sep_consumed,
                    colon_consumed,
                }) => {
                    let open_span = *open_span;
                    let Some(next) = self.peek() else {
                        return Err(ArrivalError::syntax_with_code(
                            "E-UNTERMINATED",
                            "unterminated dict literal '{'",
                        )
                        .with_span(open_span));
                    };
                    if next.kind == TokenKind::RBrace {
                        let close_span = next.span;
                        self.bump();
                        let Some(ReadFrame::Dict {
                            open_span,
                            forms: dict_forms,
                            ..
                        }) = frames.pop()
                        else {
                            unreachable!();
                        };
                        let id = if self.discard_depth > 0 {
                            self.arena.nil()
                        } else {
                            self.finish_dict(open_span, close_span, dict_forms, &frames)?
                        };
                        completed = Some(id);
                    } else if next.kind == TokenKind::RParen || next.kind == TokenKind::RBracket {
                        return Err(ArrivalError::syntax_with_code(
                            "E-BRACKET-MISMATCH",
                            format!("mismatched closing '{}' for '{{'", next.raw),
                        )
                        .with_span(next.span));
                    } else if next.kind == TokenKind::Dot {
                        return Err(ArrivalError::syntax_with_code(
                            "E-LITERAL-DOT",
                            "'.' not allowed in a dict literal",
                        )
                        .with_span(next.span));
                    } else if next.kind == TokenKind::Unquote
                        && !dict_forms.is_empty()
                        && dict_forms.len() % 2 == 0
                        && !*sep_consumed
                    {
                        self.bump();
                        *sep_consumed = true;
                        need_continue = true;
                    } else if dict_forms.len() % 2 == 1
                        && next.kind == TokenKind::Unquote
                        && self
                            .tokens
                            .get(self.pos + 1)
                            .is_none_or(|n| (n.flags & TokenFlags::ADJACENT_TO_PREV) == 0)
                    {
                        return Err(ArrivalError::syntax_with_code(
                            "E-EXPECTING-DATUM",
                            "expected value after dict key before ','",
                        )
                        .with_span(next.span));
                    } else if dict_forms.len() % 2 == 1
                        && !*colon_consumed
                        && next.kind == TokenKind::Symbol
                        && next.raw == ":"
                    {
                        self.bump();
                        *colon_consumed = true;
                        need_continue = true;
                    } else {
                        *sep_consumed = false;
                        *colon_consumed = false;
                    }
                }
                None => {
                    if self.is_eof() {
                        return Ok(forms);
                    }
                }
                Some(ReadFrame::DatumComment) => {
                    if self.is_eof() {
                        return Err(ArrivalError::syntax_with_code(
                            "E-UNTERMINATED",
                            "expected datum after '#;'",
                        ));
                    }
                    if let Some(tok) = self.peek()
                        && matches!(
                            tok.kind,
                            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
                        )
                    {
                        return Err(ArrivalError::syntax_with_code(
                            "E-EXPECTING-DATUM",
                            "expected datum after '#;'",
                        )
                        .with_span(tok.span));
                    }
                }
                Some(ReadFrame::Shorthand { head_name, op_span }) => {
                    if self.is_eof() {
                        return Err(ArrivalError::syntax_with_code(
                            "E-UNTERMINATED",
                            format!("Expecting expression, eof found after '{head_name}' shorthand"),
                        )
                        .with_span(*op_span));
                    }
                    if let Some(tok) = self.peek()
                        && matches!(
                            tok.kind,
                            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
                        )
                    {
                        return Err(ArrivalError::syntax_with_code(
                            "E-EXPECTING-DATUM",
                            format!("expected datum after '{head_name}' shorthand"),
                        )
                        .with_span(*op_span));
                    }
                }
                Some(ReadFrame::ListDotTail { .. } | ReadFrame::DatumLabel { .. }) => {
                    if self.is_eof() {
                        return Err(ArrivalError::syntax_with_code(
                            "E-UNTERMINATED",
                            "expected datum before end of input",
                        ));
                    }
                    if let Some(tok) = self.peek()
                        && matches!(
                            tok.kind,
                            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
                        )
                    {
                        return Err(ArrivalError::syntax_with_code(
                            "E-EXPECTING-DATUM",
                            "expected datum before closing delimiter",
                        )
                        .with_span(tok.span));
                    }
                }
            }

            if need_continue {
                continue;
            }

            if completed.is_none() {
                let Some(tok) = self.bump() else {
                    return Err(ArrivalError::syntax("unexpected end of input"));
                };
                match tok.kind {
                    TokenKind::Invalid => {
                        let code = tok.error_code.as_deref().unwrap_or("E-SYNTAX");
                        let msg = tok.error_message.as_deref().unwrap_or("invalid token");
                        return Err(ArrivalError::syntax_with_code(code, msg).with_span(tok.span));
                    }
                    TokenKind::LParen => {
                        self.check_depth(&frames, tok.span)?;
                        frames.push(ReadFrame::List {
                            open_span: tok.span,
                            items: Vec::new(),
                        });
                    }
                    TokenKind::RParen => {
                        return Err(ArrivalError::syntax_with_code(
                            "E-BRACKET-UNEXPECTED",
                            "unexpected ')'",
                        )
                        .with_span(tok.span));
                    }
                    TokenKind::RBracket => {
                        return Err(ArrivalError::syntax_with_code(
                            "E-BRACKET-UNEXPECTED",
                            "unexpected ']'",
                        )
                        .with_span(tok.span));
                    }
                    TokenKind::RBrace => {
                        return Err(ArrivalError::syntax_with_code(
                            "E-BRACKET-UNEXPECTED",
                            "unexpected '}'",
                        )
                        .with_span(tok.span));
                    }
                    TokenKind::Dot => {
                        let id = self.arena.alloc_symbol(".");
                        self.arena.set_span(id, tok.span);
                        completed = Some(id);
                    }
                    TokenKind::VectorOpen => {
                        self.check_depth(&frames, tok.span)?;
                        frames.push(ReadFrame::Vector {
                            open_span: tok.span,
                            closing: TokenKind::RParen,
                            flags: ValueFlags::NONE,
                            elems: Vec::new(),
                            sep_consumed: false,
                        });
                    }
                    TokenKind::LBracket => {
                        self.check_depth(&frames, tok.span)?;
                        frames.push(ReadFrame::Vector {
                            open_span: tok.span,
                            closing: TokenKind::RBracket,
                            flags: ValueFlags::EVAL_ELEMENTS,
                            elems: Vec::new(),
                            sep_consumed: false,
                        });
                    }
                    TokenKind::BytevectorOpen => {
                        self.check_depth(&frames, tok.span)?;
                        frames.push(ReadFrame::Bytevector {
                            open_span: tok.span,
                            bytes: Vec::new(),
                        });
                    }
                    TokenKind::LBrace => {
                        self.check_depth(&frames, tok.span)?;
                        frames.push(ReadFrame::Dict {
                            open_span: tok.span,
                            forms: Vec::new(),
                            sep_consumed: false,
                            colon_consumed: false,
                        });
                    }
                    TokenKind::Quote => {
                        self.push_shorthand(&mut frames, "quote", tok.span)?;
                    }
                    TokenKind::Quasiquote => {
                        if self.discard_depth == 0 && self.looks_like_backtick_template(tok) {
                            return Err(ArrivalError::syntax_with_code(
                                "E-BACKTICK-TEMPLATE-STRING",
                                "Backticks are quasiquote, not JS template strings. Build strings with (str \"a \" b) or (join \", \" xs).",
                            )
                            .with_span(tok.span));
                        }
                        self.push_shorthand(&mut frames, "quasiquote", tok.span)?;
                    }
                    TokenKind::Unquote => {
                        self.push_shorthand(&mut frames, "unquote", tok.span)?;
                    }
                    TokenKind::UnquoteSplicing => {
                        self.push_shorthand(&mut frames, "unquote-splicing", tok.span)?;
                    }
                    TokenKind::DatumLabelDef => {
                        self.check_depth(&frames, tok.span)?;
                        let label = parse_datum_label(&tok.raw, '#', '=')
                            .map_err(|e| e.with_span(tok.span))?;
                        if self.is_eof()
                            || self.peek().is_some_and(|t| {
                                matches!(
                                    t.kind,
                                    TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
                                )
                            })
                        {
                            return Err(ArrivalError::syntax_with_code(
                                "E-EXPECTING-DATUM",
                                format!("expected datum after '#{label}='"),
                            )
                            .with_span(tok.span));
                        }
                        if self.discard_depth == 0 && self.labels.contains_key(&label) {
                            return Err(ArrivalError::syntax_with_code(
                                "E-DATUM-LABEL-DUPLICATE",
                                format!("duplicate datum label '#{label}='"),
                            )
                            .with_span(tok.span));
                        }
                        let placeholder = self.arena.alloc_placeholder();
                        if self.discard_depth == 0 {
                            self.labels.insert(label, placeholder);
                        }
                        frames.push(ReadFrame::DatumLabel { placeholder });
                    }
                    TokenKind::DatumLabelRef => {
                        completed = Some(self.read_datum_label_ref(tok)?);
                    }
                    TokenKind::Bool => completed = Some(self.read_bool(tok)?),
                    TokenKind::SpecialLit => match tok.raw.to_ascii_lowercase().as_str() {
                        "#null" => completed = Some(self.arena.nil()),
                        "#void" => completed = Some(self.arena.void()),
                        "#attachment" => {
                            self.push_shorthand(&mut frames, "attachment", tok.span)?;
                        }
                        other => {
                            return Err(ArrivalError::syntax(format!(
                                "unsupported special literal '{other}'"
                            ))
                            .with_span(tok.span));
                        }
                    },
                    TokenKind::Char => completed = Some(self.read_char(tok)?),
                    TokenKind::String => completed = Some(self.read_string(tok)?),
                    TokenKind::Keyword => completed = Some(self.read_keyword(tok)?),
                    TokenKind::Symbol => completed = Some(self.read_symbol_or_number(tok)?),
                    TokenKind::DatumComment
                    | TokenKind::Whitespace
                    | TokenKind::LineComment
                    | TokenKind::BlockComment
                    | TokenKind::Directive => unreachable!("filtered or handled above"),
                }
            }

            // Deliver any completed datum to its enclosing frame (unwinding shorthands/labels).
            while let Some(val) = completed.take() {
                match frames.last_mut() {
                    None => forms.push(val),
                    Some(ReadFrame::DatumComment) => {
                        frames.pop();
                        self.discard_depth = self.discard_depth.saturating_sub(1);
                    }
                    Some(ReadFrame::List { items, .. }) => items.push(val),
                    Some(ReadFrame::ListDotTail { .. }) => {
                        let Some(ReadFrame::ListDotTail { open_span, items }) = frames.pop() else {
                            unreachable!();
                        };
                        frames.push(ReadFrame::ListAfterDot {
                            open_span,
                            items,
                            tail: val,
                        });
                    }
                    Some(ReadFrame::ListAfterDot { .. }) => unreachable!("handled before reading"),
                    Some(ReadFrame::Vector { elems, .. }) => elems.push(val),
                    Some(ReadFrame::Bytevector { bytes, .. }) => {
                        bytes.push(self.validate_bytevector_elem(val)?);
                    }
                    Some(ReadFrame::Dict {
                        forms: dict_forms, ..
                    }) => dict_forms.push(val),
                    Some(ReadFrame::Shorthand { .. }) => {
                        let Some(ReadFrame::Shorthand { head_name, op_span }) = frames.pop() else {
                            unreachable!();
                        };
                        if self.discard_depth == 0
                            && let Some(after_tok) = self.peek()
                            && (after_tok.flags & TokenFlags::ADJACENT_TO_PREV) != 0
                        {
                            if head_name == "quote" && after_tok.kind == TokenKind::Quote {
                                return Err(ArrivalError::syntax_with_code(
                                    "E-SINGLE-QUOTED-STRING",
                                    "Single quotes '...' are not string delimiters ('x is (quote x)). Write strings with double quotes \"...\".",
                                )
                                .with_span(after_tok.span));
                            }
                            if head_name == "quasiquote" && after_tok.kind == TokenKind::Quasiquote
                            {
                                return Err(ArrivalError::syntax_with_code(
                                    "E-BACKTICK-TEMPLATE-STRING",
                                    "Backticks are quasiquote, not JS template strings. Build strings with (str \"a \" b) or (join \", \" xs).",
                                )
                                .with_span(after_tok.span));
                            }
                        }
                        let head = self.arena.alloc_symbol(head_name);
                        self.arena.set_span(head, op_span);
                        let end = self.arena.span(val).map_or(op_span[1], |s| s[1]);
                        let pair = self.arena.alloc_list(&[head, val]);
                        self.arena.set_span(pair, [op_span[0], end]);
                        if let Some((_, inner)) = self.arena.as_pair(pair) {
                            self.arena.set_span(inner, op_span);
                        }
                        completed = Some(pair);
                    }
                    Some(ReadFrame::DatumLabel { .. }) => {
                        let Some(ReadFrame::DatumLabel { placeholder }) = frames.pop() else {
                            unreachable!();
                        };
                        if self.arena.eq(placeholder, val) {
                            return Err(ArrivalError::syntax_with_code(
                                "E-DATUM-LABEL-CYCLE",
                                "self-referential datum label",
                            )
                            .with_span(self.arena.span(val).unwrap_or([0, 0])));
                        }
                        self.arena.tie_knot(placeholder, val);
                        completed = Some(placeholder);
                    }
                }
            }
        }
    }

    fn set_list_spine_spans(&mut self, head: ValueId, count: usize, span: Span) {
        let mut cur = head;
        for _ in 0..count {
            let Some((_, cdr)) = self.arena.as_pair(cur) else {
                break;
            };
            self.arena.set_span(cur, span);
            cur = cdr;
        }
    }

    fn push_shorthand(
        &self,
        frames: &mut Vec<ReadFrame>,
        head_name: &'static str,
        op_span: Span,
    ) -> Result<(), ArrivalError> {
        self.check_depth(frames, op_span)?;
        if self.is_eof() {
            return Err(ArrivalError::syntax_with_code(
                "E-UNTERMINATED",
                format!("Expecting expression, eof found after '{head_name}' shorthand"),
            )
            .with_span(op_span));
        }
        if self.peek().is_some_and(|t| {
            matches!(
                t.kind,
                TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace
            )
        }) {
            return Err(ArrivalError::syntax_with_code(
                "E-EXPECTING-DATUM",
                format!("expected datum after '{head_name}' shorthand"),
            )
            .with_span(op_span));
        }
        frames.push(ReadFrame::Shorthand { head_name, op_span });
        Ok(())
    }

    fn validate_bytevector_elem(&self, elem_id: ValueId) -> Result<u8, ArrivalError> {
        let elem_span = self.arena.span(elem_id);
        let Some(exact) = self.arena.as_exact(elem_id) else {
            let mut err = ArrivalError::syntax_with_code(
                "E-BYTEVECTOR-ELEMENT",
                "bytevector element must be an exact integer in 0..255",
            );
            if let Some(sp) = elem_span {
                err = err.with_span(sp);
            }
            return Err(err);
        };
        if !exact.is_integer() || exact.num() < 0 || exact.num() > 255 {
            let mut err = ArrivalError::syntax_with_code(
                "E-BYTEVECTOR-ELEMENT",
                format!("bytevector element {} out of range 0..255", exact),
            );
            if let Some(sp) = elem_span {
                err = err.with_span(sp);
            }
            return Err(err);
        }
        Ok(u8::try_from(exact.num()).expect("range checked 0..=255"))
    }

    fn looks_like_backtick_template(&self, qq_tok: &Token) -> bool {
        let qq_start = qq_tok.span[0] as usize;
        for idx in self.pos..self.tokens.len() {
            let t = &self.tokens[idx];
            if has_newline_between(self.source, qq_start, t.span[0] as usize) {
                break;
            }
            if t.kind == TokenKind::Symbol && t.raw == "$" {
                if let Some(next) = self.tokens.get(idx + 1)
                    && next.kind == TokenKind::LBrace
                    && (next.flags & TokenFlags::ADJACENT_TO_PREV) != 0
                {
                    for after in &self.tokens[idx + 2..] {
                        if has_newline_between(self.source, qq_start, after.span[0] as usize) {
                            break;
                        }
                        if after.kind == TokenKind::Quasiquote {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn finish_dict(
        &mut self,
        open_span: Span,
        close_span: Span,
        forms: Vec<ValueId>,
        frames: &[ReadFrame],
    ) -> Result<ValueId, ArrivalError> {
        let full_span = [open_span[0], close_span[1]];
        for &el in &forms {
            if frames.iter().any(|f| matches!(f, ReadFrame::DatumLabel { placeholder } if self.arena.eq(*placeholder, el))) {
                return Err(ArrivalError::syntax_with_code(
                    "E-DATUM-LABEL-CYCLE",
                    "cyclic datum label cannot appear inside a dict literal",
                )
                .with_span(full_span));
            }
        }
        if forms.len() % 2 != 0
            && forms.iter().any(|&el| {
                self.arena
                    .as_symbol(el)
                    .is_some_and(|s| self.arena.symbol_name(s) == "...")
            })
        {
            return Err(ArrivalError::syntax_with_code(
                "E-DICT-ELLIPSIS-UNSUPPORTED",
                "ellipsis `...` inside a `{...}` dict literal is not supported because dict literals require an even number of alternating key/value forms at read time — construct dynamic dicts in macro templates with `(apply dict ...)` or `(alist->dict (list (cons k v) ...))`",
            )
            .with_span(full_span));
        }
        // R6 infix-ban door: reject SRFI-105 n-expression shapes like `{a * b}`
        // before odd-arity reporting.
        if forms.len() >= 3
            && forms.len() % 2 == 1
            && !self.is_dict_key_like(forms[0])
            && let Some(op_sym) = self.arena.as_symbol(forms[1])
        {
            let op = self.arena.symbol_name(op_sym);
            return Err(ArrivalError::syntax_with_code(
                "E-DICT-INFIX-BANNED",
                format!(
                    "`{{...}}` is a dict literal (not SRFI-105 curly-infix). Operator '{op}' is not valid here; write `({op} …)` in prefix Scheme, or use `arrival-sugarcoat` for infix syntax."
                ),
            )
            .with_span(full_span));
        }
        let mut entries = Vec::with_capacity(forms.len() / 2);
        let mut seen_keys: HashSet<String> = HashSet::new();
        let mut iter = forms.into_iter();
        while let Some(raw_k) = iter.next() {
            let (k, key_name) = self.normalize_dict_key(raw_k)?;
            if let Some(name) = key_name
                && !seen_keys.insert(name.clone())
            {
                return Err(ArrivalError::syntax_with_code(
                    "E-DICT-DUP-KEY",
                    format!("duplicate dict key '{name}'"),
                )
                .with_span(self.arena.span(raw_k).unwrap_or(full_span)));
            }
            let Some(v) = iter.next() else {
                return Err(ArrivalError::syntax_with_code(
                    "E-DICT-ODD-ARITY",
                    "dict literal requires an even number of key/value forms",
                )
                .with_span(full_span));
            };
            entries.push((k, v));
        }
        let id = self.arena.alloc_dict(&entries, ValueFlags::DICT_LITERAL);
        self.arena.set_span(id, full_span);
        Ok(id)
    }

    fn is_unquote_form(&self, id: ValueId) -> bool {
        let Some((car, _)) = self.arena.as_pair(id) else {
            return false;
        };
        let Some(sym) = self.arena.as_symbol(car) else {
            return false;
        };
        matches!(
            self.arena.symbol_name(sym),
            "unquote" | "unquote-splicing"
        )
    }

    fn is_dict_key_like(&self, id: ValueId) -> bool {
        if self.arena.as_keyword(id).is_some()
            || self.arena.as_string(id).is_some()
            || self.is_unquote_form(id)
        {
            return true;
        }
        if let Some(sym) = self.arena.as_symbol(id) {
            let name = self.arena.symbol_name(sym);
            return name.len() > 1
                && name.ends_with(':')
                && !name.ends_with("::")
                && !name.starts_with(':');
        }
        false
    }

    fn normalize_dict_key(&mut self, id: ValueId) -> Result<(ValueId, Option<String>), ArrivalError> {
        if let Some(kw) = self.arena.as_keyword(id) {
            let name = self.arena.symbol_name(kw).to_owned();
            return Ok((id, Some(name)));
        }
        if let Some(s) = self.arena.as_string(id) {
            return Ok((id, Some(s.to_owned())));
        }
        if self.is_unquote_form(id) {
            return Ok((id, None));
        }
        if let Some(sym) = self.arena.as_symbol(id) {
            let name = self.arena.symbol_name(sym).to_owned();
            if name.len() > 1
                && name.ends_with(':')
                && !name.ends_with("::")
                && !name.starts_with(':')
            {
                let trimmed = name[..name.len() - 1].to_owned();
                let kw = self.arena.alloc_keyword_fresh(&trimmed);
                if let Some(sp) = self.arena.span(id) {
                    self.arena.set_span(kw, sp);
                }
                return Ok((kw, Some(trimmed)));
            }
        }
        let glued_hint = if let Some(sym) = self.arena.as_symbol(id) {
            let name = self.arena.symbol_name(sym);
            if is_glued_dict_key(name) {
                let spaced = name.replacen(':', ": ", 1);
                format!(" ({name} is glued — add a space after the colon: {{{spaced}}})")
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        let mut err = ArrivalError::syntax_with_code(
            "E-DICT-BAD-KEY",
            format!(
                "dict key must be a :keyword, \"string\", or trailing colon key (name:){glued_hint}"
            ),
        );
        if let Some(sp) = self.arena.span(id) {
            err = err.with_span(sp);
        }
        Err(err)
    }

    fn read_datum_label_ref(&mut self, tok: &Token) -> Result<ValueId, ArrivalError> {
        if self.discard_depth > 0 {
            return Ok(self.arena.nil());
        }
        let label = parse_datum_label(&tok.raw, '#', '#')
            .map_err(|e| e.with_span(tok.span))?;
        let Some(&target) = self.labels.get(&label) else {
            return Err(ArrivalError::syntax_with_code(
                "E-DATUM-LABEL-UNDEFINED",
                format!("undefined datum label '#{label}#'"),
            )
            .with_span(tok.span));
        };
        Ok(target)
    }

    fn read_bool(&mut self, tok: &Token) -> Result<ValueId, ArrivalError> {
        let val = matches!(tok.raw.to_ascii_lowercase().as_str(), "#t" | "#true");
        let id = self.arena.alloc_bool_fresh(val);
        self.arena.set_span(id, tok.span);
        Ok(id)
    }

    fn read_char(&mut self, tok: &Token) -> Result<ValueId, ArrivalError> {
        let ch = parse_char_token(&tok.raw).map_err(|e| e.with_span(tok.span))?;
        let id = self.arena.alloc_char(ch);
        self.arena.set_span(id, tok.span);
        Ok(id)
    }

    fn read_string(&mut self, tok: &Token) -> Result<ValueId, ArrivalError> {
        if tok.raw.len() < 2 || !tok.raw.starts_with('"') || !tok.raw.ends_with('"') {
            return Err(ArrivalError::syntax_with_code(
                "E-UNTERMINATED",
                "unterminated string literal",
            )
            .with_span(tok.span));
        }
        let inner = &tok.raw[1..tok.raw.len() - 1];
        let decoded = match decode_scheme_string(inner) {
            DecodeResult::Ok { value, .. } => value,
            DecodeResult::Err(f) => {
                return Err(ArrivalError::syntax_with_code(f.code, f.message).with_span(tok.span));
            }
        };
        let id = self.arena.alloc_string(decoded);
        self.arena.set_span(id, tok.span);
        Ok(id)
    }

    fn read_keyword(&mut self, tok: &Token) -> Result<ValueId, ArrivalError> {
        let body = tok
            .raw
            .strip_prefix("#:")
            .or_else(|| tok.raw.strip_prefix(':'))
            .unwrap_or(&tok.raw);
        let decoded = if (tok.flags & (TokenFlags::HAS_BAR_ESCAPE | TokenFlags::HAS_BACKSLASH_ESCAPE)) != 0 {
            match decode_composed_symbol(body) {
                DecodeResult::Ok { value, .. } => value,
                DecodeResult::Err(f) => {
                    return Err(ArrivalError::syntax_with_code(f.code, f.message).with_span(tok.span));
                }
            }
        } else {
            body.to_owned()
        };
        let id = self.arena.alloc_keyword_fresh(&decoded);
        self.arena.set_span(id, tok.span);
        Ok(id)
    }

    fn read_symbol_or_number(&mut self, tok: &Token) -> Result<ValueId, ArrivalError> {
        let has_escape =
            (tok.flags & (TokenFlags::HAS_BAR_ESCAPE | TokenFlags::HAS_BACKSLASH_ESCAPE)) != 0;
        let case_folded = (tok.flags & TokenFlags::CASE_FOLDED) != 0;
        if !has_escape && self.discard_depth == 0 {
            if tok.raw.starts_with("//") || tok.raw.starts_with("/*") {
                return Err(ArrivalError::syntax_with_code(
                    "E-COMMENT-STYLE-FOREIGN",
                    "Not a Scheme comment starter — use ';' for line comments, '#| ... |#' for block comments, or '#;datum' to discard one form.",
                )
                .with_span(tok.span));
            }
            if tok.raw.starts_with('^') {
                let adjacent = self
                    .peek()
                    .is_some_and(|n| (n.flags & TokenFlags::ADJACENT_TO_PREV) != 0);
                if tok.raw.len() > 1 || adjacent {
                    return Err(ArrivalError::syntax_with_code(
                        "E-READER-METADATA-PREFIX",
                        "Clojure '^' metadata syntax is not supported — Arrival tracks provenance automatically. Drop the '^...' prefix.",
                    )
                    .with_span(tok.span));
                }
            }
        }
        if !has_escape && !tok.raw.contains('|') && self.discard_depth == 0 {
            if let Some(msg) = foreign_numeric_door(&tok.raw) {
                return Err(
                    ArrivalError::syntax_with_code("E-NUMERIC-FOREIGN-LITERAL", msg)
                        .with_span(tok.span),
                );
            }
        }
        if !has_escape && looks_like_number(&tok.raw) {
            let num = parse_scheme_number(&tok.raw).map_err(|e| e.with_span(tok.span))?;
            let id = match num {
                SchemeNumber::Exact(e) => self.arena.alloc_exact_fresh(e),
                SchemeNumber::Inexact(i) => self.arena.alloc_inexact(i),
            };
            self.arena.set_span(id, tok.span);
            return Ok(id);
        }

        let name = if has_escape {
            if case_folded {
                match decode_composed_symbol_segments(&tok.raw) {
                    arrival_syntax::decode::ComposedSymbolSegmentsResult::Ok { segments, .. } => {
                        let mut out = String::new();
                        for seg in segments {
                            if seg.quoted {
                                out.push_str(&seg.text);
                            } else {
                                out.push_str(&unicode_fold_case(&seg.text));
                            }
                        }
                        out
                    }
                    arrival_syntax::decode::ComposedSymbolSegmentsResult::Err(f) => {
                        return Err(
                            ArrivalError::syntax_with_code(f.code, f.message).with_span(tok.span)
                        );
                    }
                }
            } else {
                match decode_composed_symbol(&tok.raw) {
                    DecodeResult::Ok { value, .. } => value,
                    DecodeResult::Err(f) => {
                        return Err(
                            ArrivalError::syntax_with_code(f.code, f.message).with_span(tok.span)
                        );
                    }
                }
            }
        } else if case_folded {
            unicode_fold_case(&tok.raw)
        } else {
            tok.raw.clone()
        };
        let id = self.arena.alloc_symbol(&name);
        self.arena.set_span(id, tok.span);
        Ok(id)
    }
}

fn parse_datum_label(raw: &str, prefix: char, suffix: char) -> Result<u32, ArrivalError> {
    let body = raw
        .strip_prefix(prefix)
        .and_then(|s| s.strip_suffix(suffix))
        .ok_or_else(|| ArrivalError::syntax(format!("invalid datum label '{raw}'")))?;
    body.parse::<u32>()
        .map_err(|_| ArrivalError::syntax(format!("datum label out of range: '{raw}'")))
}

fn has_newline_between(src: &str, start_u16: usize, end_u16: usize) -> bool {
    let mut u16_pos = 0usize;
    for ch in src.chars() {
        if u16_pos >= end_u16 {
            break;
        }
        if u16_pos >= start_u16 && (ch == '\n' || ch == '\r') {
            return true;
        }
        u16_pos += ch.len_utf16();
    }
    false
}

fn is_glued_dict_key(s: &str) -> bool {
    let Some(colon) = s.find(':') else {
        return false;
    };
    colon > 0
        && !s[..colon].chars().any(char::is_whitespace)
        && s[colon + 1..].chars().next().is_some_and(|c| c != ':')
}

fn foreign_numeric_door(arg: &str) -> Option<String> {
    let body = arg.strip_prefix('+').or_else(|| arg.strip_prefix('-')).unwrap_or(arg);
    if let Some(hex) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X"))
        && !hex.is_empty()
        && hex.bytes().all(|b| b.is_ascii_hexdigit() || b == b'_')
    {
        return Some(format!(
            "'{arg}' uses C/JS/Python hex syntax — R7RS writes #x{} instead.",
            hex.replace('_', "")
        ));
    }
    if let Some(bin) = body.strip_prefix("0b").or_else(|| body.strip_prefix("0B"))
        && !bin.is_empty()
        && bin.bytes().all(|b| b == b'0' || b == b'1' || b == b'_')
    {
        return Some(format!(
            "'{arg}' uses C/JS/Python binary syntax — R7RS writes #b{} instead.",
            bin.replace('_', "")
        ));
    }
    if let Some(oct) = body.strip_prefix("0o").or_else(|| body.strip_prefix("0O"))
        && !oct.is_empty()
        && oct.bytes().all(|b| matches!(b, b'0'..=b'7' | b'_'))
    {
        return Some(format!(
            "'{arg}' uses JS/Python octal syntax — R7RS writes #o{} instead.",
            oct.replace('_', "")
        ));
    }
    // [+-]?\d+(?:_\d+)+(?:\.\d+(?:_\d+)*)?
    let mut parts = body.split('.');
    let int_part = parts.next()?;
    let frac_part = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let valid_int = int_part.contains('_')
        && int_part.split('_').all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()));
    let valid_frac = match frac_part {
        None => true,
        Some(f) => f.split('_').all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit())),
    };
    if valid_int && valid_frac {
        return Some(format!(
            "'{arg}' uses underscore digit separators — write plain digits without underscores ({}).",
            arg.replace('_', "")
        ));
    }
    None
}

fn unicode_fold_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            'ß' | 'ẞ' => out.push_str("ss"),
            c => {
                for lc in c.to_lowercase() {
                    out.push(lc);
                }
            }
        }
    }
    out
}

fn parse_char_token(raw: &str) -> Result<char, ArrivalError> {
    let body = raw
        .strip_prefix("#\\")
        .ok_or_else(|| ArrivalError::syntax_with_code("E-CHAR-INVALID", format!("invalid character literal '{raw}'")))?;
    if body.is_empty() {
        return Err(ArrivalError::syntax_with_code("E-CHAR-INVALID", "empty character literal '#\\'"));
    }
    let mut chars = body.chars();
    let first = chars.next().expect("body non-empty");
    if chars.next().is_none() {
        return Ok(first);
    }
    match body.to_ascii_lowercase().as_str() {
        "alarm" | "bel" => Ok('\u{0007}'),
        "backspace" | "bs" => Ok('\u{0008}'),
        "delete" | "del" | "rubout" => Ok('\u{007F}'),
        "escape" | "esc" => Ok('\u{001B}'),
        "newline" | "linefeed" | "lf" => Ok('\n'),
        "null" => Ok('\0'),
        "return" | "cr" => Ok('\r'),
        "space" => Ok(' '),
        "tab" | "ht" => Ok('\t'),
        "page" | "ff" => Ok('\u{000C}'),
        "vtab" | "vt" => Ok('\u{000B}'),
        // SRFI-175 ASCII control names
        "soh" => Ok('\u{0001}'),
        "stx" => Ok('\u{0002}'),
        "etx" => Ok('\u{0003}'),
        "eot" => Ok('\u{0004}'),
        "enq" => Ok('\u{0005}'),
        "ack" => Ok('\u{0006}'),
        "so" => Ok('\u{000E}'),
        "si" => Ok('\u{000F}'),
        "dle" => Ok('\u{0010}'),
        "dc1" => Ok('\u{0011}'),
        "dc2" => Ok('\u{0012}'),
        "dc3" => Ok('\u{0013}'),
        "dc4" => Ok('\u{0014}'),
        "nak" => Ok('\u{0015}'),
        "syn" => Ok('\u{0016}'),
        "etb" => Ok('\u{0017}'),
        "can" => Ok('\u{0018}'),
        "em" => Ok('\u{0019}'),
        "sub" => Ok('\u{001A}'),
        "fs" => Ok('\u{001C}'),
        "gs" => Ok('\u{001D}'),
        "rs" => Ok('\u{001E}'),
        "us" => Ok('\u{001F}'),
        _ => {
            if let Some(hex) = body.strip_prefix('x').or_else(|| body.strip_prefix('X')) {
                match decode_hex_scalar(hex) {
                    Some(value) => {
                        let ch = value.chars().next().ok_or_else(|| {
                            ArrivalError::syntax_with_code("E-CHAR-INVALID", format!("invalid hex char literal '{raw}'"))
                        })?;
                        Ok(ch)
                    }
                    None => Err(ArrivalError::syntax_with_code(
                        "E-CHAR-INVALID",
                        format!("invalid hex char literal '{raw}'"),
                    )),
                }
            } else if let Some(u_hex) = body.strip_prefix('u').or_else(|| body.strip_prefix('U'))
                && u_hex.len() == 4
                && u_hex.bytes().all(|b| b.is_ascii_hexdigit())
            {
                Err(ArrivalError::syntax_with_code(
                    "E-CHAR-INVALID",
                    format!("Invalid character literal '{raw}' — R7RS uses hex scalar notation #\\x{u_hex}, not #\\u..."),
                ))
            } else {
                Err(ArrivalError::syntax_with_code(
                    "E-CHAR-INVALID",
                    format!("unknown character name '{raw}'"),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::numbers::AExact;

    #[test]
    fn reads_literals_containers_and_shorthands() {
        let mut arena = ValueArena::new();
        let forms = read_program(
            r#"42 1/3 1.5 #xff #b101 #t #f #\newline #\x41 "hi\n" :key #(1 2) [3 4] #u8(0 255) {:a 1 :b 2} '(a b)"#,
            &mut arena,
        )
        .unwrap();
        assert_eq!(forms.len(), 16);
        assert_eq!(arena.as_exact(forms[0]), Some(AExact::from_int(42).unwrap()));
        assert_eq!(arena.as_exact(forms[1]), Some(AExact::new(1, 3).unwrap()));
        assert_eq!(arena.as_inexact(forms[2]).unwrap().value(), 1.5);
        assert_eq!(arena.as_exact(forms[3]), Some(AExact::from_int(255).unwrap()));
        assert_eq!(arena.as_exact(forms[4]), Some(AExact::from_int(5).unwrap()));
        assert_eq!(arena.as_bool(forms[5]), Some(true));
        assert_eq!(arena.as_bool(forms[6]), Some(false));
        assert_eq!(arena.as_char(forms[7]), Some('\n'));
        assert_eq!(arena.as_char(forms[8]), Some('A'));
        assert_eq!(arena.as_string(forms[9]), Some("hi\n"));
        assert_eq!(arena.symbol_name(arena.as_keyword(forms[10]).unwrap()), "key");
        assert_eq!(arena.as_vector(forms[11]).unwrap().len(), 2);
        assert_eq!(arena.flags(forms[11]) & ValueFlags::EVAL_ELEMENTS, 0);
        assert_eq!(arena.as_vector(forms[12]).unwrap().len(), 2);
        assert_ne!(arena.flags(forms[12]) & ValueFlags::EVAL_ELEMENTS, 0);
        assert_eq!(arena.as_bytevector(forms[13]), Some(&[0u8, 255u8][..]));
        assert_eq!(arena.as_dict(forms[14]).unwrap().len(), 2);
        assert_eq!(arena.format_datum(forms[15]), "(quote (a b))");
    }

    #[test]
    fn reads_cyclic_datum_labels() {
        let mut arena = ValueArena::new();
        let x = read_datum("#0=(1 . #0#)", &mut arena).unwrap();
        let (car, cdr) = arena.as_pair(x).unwrap();
        assert_eq!(arena.as_exact(car), Some(AExact::ONE));
        assert!(arena.eq(x, cdr));
        assert_eq!(arena.format_datum(x), "(1 . #<cycle>)");

        let v = read_datum("#0=[42 #0#]", &mut arena).unwrap();
        let elems = arena.as_vector(v).unwrap();
        assert_eq!(arena.as_exact(elems[0]), Some(AExact::from_int(42).unwrap()));
        assert!(arena.eq(v, elems[1]));
    }

    #[test]
    fn rejects_invalid_datum_labels_and_utf16_spans() {
        let mut arena = ValueArena::new();
        assert_eq!(
            read_datum("#9#", &mut arena).unwrap_err().code(),
            "E-DATUM-LABEL-UNDEFINED"
        );
        assert_eq!(
            read_datum("#0=(#0=(1))", &mut arena).unwrap_err().code(),
            "E-DATUM-LABEL-DUPLICATE"
        );
        assert_eq!(
            read_datum("#u8(256)", &mut arena).unwrap_err().code(),
            "E-BYTEVECTOR-ELEMENT"
        );
        assert_eq!(
            read_datum("{:a}", &mut arena).unwrap_err().code(),
            "E-DICT-ODD-ARITY"
        );

        // Surrogate pair emoji takes 2 UTF-16 code units before `42`.
        let forms = read_program(r#""😀" 42"#, &mut arena).unwrap();
        assert_eq!(arena.span(forms[0]), Some([0, 4]));
        assert_eq!(arena.span(forms[1]), Some([5, 7]));
    }

    #[test]
    fn rejects_excessive_nesting_depth_without_overflow() {
        let mut arena = ValueArena::new();
        let deep = format!("{}1{}", "(".repeat(10_000), ")".repeat(10_000));
        let err = read_datum(&deep, &mut arena).unwrap_err();
        let msg = err.message().to_lowercase();
        assert!(msg.contains("nesting depth"), "got: {msg}");
        assert!(!msg.contains("maximum call stack"), "got: {msg}");

        let deep_quotes = format!("{}1", "'".repeat(10_000));
        let err_q = read_datum(&deep_quotes, &mut arena).unwrap_err();
        assert!(err_q.message().to_lowercase().contains("nesting depth"));
    }

    #[test]
    fn reads_cl_racket_and_srfi175_char_aliases_and_unicode_fold_case() {
        let mut arena = ValueArena::new();
        let forms = read_program(r"#\Linefeed #\Page #\Rubout #\Vtab #\lf #\ff #\del #\vt", &mut arena).unwrap();
        assert_eq!(forms.len(), 8);
        assert_eq!(arena.as_char(forms[0]), Some('\n'));
        assert_eq!(arena.as_char(forms[1]), Some('\u{000C}'));
        assert_eq!(arena.as_char(forms[2]), Some('\u{007F}'));
        assert_eq!(arena.as_char(forms[3]), Some('\u{000B}'));
        assert_eq!(arena.as_char(forms[4]), Some('\n'));
        assert_eq!(arena.as_char(forms[5]), Some('\u{000C}'));
        assert_eq!(arena.as_char(forms[6]), Some('\u{007F}'));
        assert_eq!(arena.as_char(forms[7]), Some('\u{000B}'));

        let folded = read_program("#!fold-case Straße strasse", &mut arena).unwrap();
        assert_eq!(folded.len(), 2);
        assert_eq!(
            arena.as_symbol(folded[0]),
            arena.as_symbol(folded[1]),
            "Straße must fold-case to strasse"
        );
    }

    #[test]
    fn emits_polyglot_reader_doors_with_exact_codes() {
        let mut arena = ValueArena::new();
        assert_eq!(read_datum("{a:1}", &mut arena).unwrap_err().code(), "E-DICT-BAD-KEY");
        assert!(
            read_datum("{a:1}", &mut arena)
                .unwrap_err()
                .message()
                .contains("space after the colon")
        );
        assert_eq!(
            read_datum("{k v ...}", &mut arena).unwrap_err().code(),
            "E-DICT-ELLIPSIS-UNSUPPORTED"
        );
        assert_eq!(
            read_datum("^{:a 1} 42", &mut arena).unwrap_err().code(),
            "E-READER-METADATA-PREFIX"
        );
        assert_eq!(
            read_datum("// comment\n42", &mut arena).unwrap_err().code(),
            "E-COMMENT-STYLE-FOREIGN"
        );
        assert_eq!(
            read_datum("/* comment */ 42", &mut arena).unwrap_err().code(),
            "E-COMMENT-STYLE-FOREIGN"
        );
        assert_eq!(
            read_program("(list 'hello' 1)", &mut arena).unwrap_err().code(),
            "E-SINGLE-QUOTED-STRING"
        );
        assert_eq!(
            read_datum("`hello`", &mut arena).unwrap_err().code(),
            "E-BACKTICK-TEMPLATE-STRING"
        );
        assert_eq!(
            read_datum("`a ${b}`", &mut arena).unwrap_err().code(),
            "E-BACKTICK-TEMPLATE-STRING"
        );
        assert_eq!(
            read_program("(+ 1 0x10)", &mut arena).unwrap_err().code(),
            "E-NUMERIC-FOREIGN-LITERAL"
        );
        assert_eq!(
            read_program("(+ 1 0b10)", &mut arena).unwrap_err().code(),
            "E-NUMERIC-FOREIGN-LITERAL"
        );
        assert_eq!(
            read_program("(+ 1 1_000)", &mut arena).unwrap_err().code(),
            "E-NUMERIC-FOREIGN-LITERAL"
        );
        // `#;` discard suppresses dict container doors.
        let discarded = read_program("#; {a * b} 42", &mut arena).unwrap();
        assert_eq!(discarded.len(), 1);
    }

    #[test]
    fn unwrap_top_level_forms_splices_begin_list_vector_and_preserves_improper() {
        let mut arena = ValueArena::new();
        let forms = read_program("(begin 1 (list 2 [3 4])) (begin . 5)", &mut arena).unwrap();
        let unwrapped = unwrap_top_level_forms(&forms, &arena);
        assert_eq!(unwrapped.forms.len(), 5);
        assert_eq!(
            unwrapped.kinds,
            vec![
                TopLevelSpliceKind::Begin,
                TopLevelSpliceKind::List,
                TopLevelSpliceKind::Vector
            ]
        );
        assert_eq!(arena.as_exact(unwrapped.forms[0]), Some(AExact::from_int(1).unwrap()));
        assert_eq!(arena.as_exact(unwrapped.forms[3]), Some(AExact::from_int(4).unwrap()));
        assert_eq!(arena.format_datum(unwrapped.forms[4]), "(begin . 5)");

        // Constant `#(...)` data vectors must NOT be spliced as executable code.
        let const_vec = read_program("#((side-effect!) 42)", &mut arena).unwrap();
        let unwrapped_const = unwrap_top_level_forms(&const_vec, &arena);
        assert_eq!(unwrapped_const.forms.len(), 1);
        assert!(unwrapped_const.kinds.is_empty());

        // Cyclic `#0=(begin #0#)` and `#0=[#0#]` must terminate safely without infinite loop.
        let cyclic_begin = read_program("#0=(begin #0#)", &mut arena).unwrap();
        let unwrapped_cb = unwrap_top_level_forms(&cyclic_begin, &arena);
        assert_eq!(unwrapped_cb.forms.len(), 1);

        let cyclic_vec = read_program("#0=[#0#]", &mut arena).unwrap();
        let unwrapped_cv = unwrap_top_level_forms(&cyclic_vec, &arena);
        assert_eq!(unwrapped_cv.forms.len(), 1);

        // Trailing `#;` datum comments before closer or EOF emit E-EXPECTING-DATUM / E-UNTERMINATED.
        assert_eq!(
            read_program("(' #; a)", &mut arena).unwrap_err().code(),
            "E-EXPECTING-DATUM"
        );
        assert_eq!(
            read_program("(#; #; a)", &mut arena).unwrap_err().code(),
            "E-EXPECTING-DATUM"
        );
        assert_eq!(
            read_program("' #; a", &mut arena).unwrap_err().code(),
            "E-UNTERMINATED"
        );
    }
}
