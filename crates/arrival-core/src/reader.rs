//! Full R7RS datum reader over `arrival_syntax::lex_scheme` producing `ValueId`s
//! inside a [`ValueArena`], with exact UTF-16 spans, `#0=`/`#0#` cyclic datum labels,
//! `#\char` named + hex literals, `#u8(...)` bytevectors, `#(...)` and `[...]` vectors,
//! `{...}` dict literals, and quote/quasiquote shorthands.

use crate::arena::ValueArena;
use crate::error::ArrivalError;
use crate::numbers::{SchemeNumber, looks_like_number, parse_scheme_number};
use crate::value::{ValueFlags, ValueId};
use arrival_syntax::{
    DecodeResult, Dialect, LexOptions, Span, Token, TokenFlags, TokenKind,
    decode_composed_symbol, decode_hex_scalar, decode_scheme_string, lex_scheme,
};
use std::collections::HashMap;

/// Configuration options for [`read_program_with_options`].
#[derive(Debug, Clone, Default)]
pub struct ReadOptions {
    pub dialect: Option<Dialect>,
    pub strict: bool,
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
        tokens: &tokens,
        pos: 0,
        labels: HashMap::new(),
        arena,
    };

    let mut forms = Vec::new();
    while !reader.is_eof() {
        forms.push(reader.read_datum()?);
    }
    Ok(forms)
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

struct Reader<'a> {
    tokens: &'a [Token],
    pos: usize,
    labels: HashMap<u32, ValueId>,
    arena: &'a mut ValueArena,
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

    fn read_datum(&mut self) -> Result<ValueId, ArrivalError> {
        // Skip any datum comments (`#; <datum>`).
        while let Some(tok) = self.peek() {
            if tok.kind == TokenKind::DatumComment {
                let comment_span = tok.span;
                self.bump();
                if self.is_eof() {
                    return Err(ArrivalError::syntax("expected datum after '#;'")
                        .with_span(comment_span));
                }
                let _ = self.read_datum()?;
            } else {
                break;
            }
        }

        let Some(tok) = self.bump() else {
            return Err(ArrivalError::syntax("unexpected end of input"));
        };

        match tok.kind {
            TokenKind::Invalid => {
                let code = tok.error_code.as_deref().unwrap_or("E-SYNTAX");
                let msg = tok.error_message.as_deref().unwrap_or("invalid token");
                Err(ArrivalError::syntax_with_code(code, msg).with_span(tok.span))
            }
            TokenKind::LParen => self.read_list(tok.span),
            TokenKind::RParen => Err(ArrivalError::syntax("unexpected ')'").with_span(tok.span)),
            TokenKind::RBracket => Err(ArrivalError::syntax("unexpected ']'").with_span(tok.span)),
            TokenKind::RBrace => Err(ArrivalError::syntax("unexpected '}'").with_span(tok.span)),
            TokenKind::Dot => {
                Err(ArrivalError::syntax("unexpected '.' outside list").with_span(tok.span))
            }
            TokenKind::VectorOpen => self.read_vector(tok.span, TokenKind::RParen, ValueFlags::NONE),
            TokenKind::LBracket => {
                self.read_vector(tok.span, TokenKind::RBracket, ValueFlags::EVAL_ELEMENTS)
            }
            TokenKind::BytevectorOpen => self.read_bytevector(tok.span),
            TokenKind::LBrace => self.read_dict(tok.span),
            TokenKind::Quote => self.read_shorthand("quote", tok.span),
            TokenKind::Quasiquote => self.read_shorthand("quasiquote", tok.span),
            TokenKind::Unquote => self.read_shorthand("unquote", tok.span),
            TokenKind::UnquoteSplicing => self.read_shorthand("unquote-splicing", tok.span),
            TokenKind::DatumLabelDef => self.read_datum_label_def(tok),
            TokenKind::DatumLabelRef => self.read_datum_label_ref(tok),
            TokenKind::Bool => self.read_bool(tok),
            TokenKind::SpecialLit => self.read_special_lit(tok),
            TokenKind::Char => self.read_char(tok),
            TokenKind::String => self.read_string(tok),
            TokenKind::Keyword => self.read_keyword(tok),
            TokenKind::Symbol => self.read_symbol_or_number(tok),
            TokenKind::DatumComment
            | TokenKind::Whitespace
            | TokenKind::LineComment
            | TokenKind::BlockComment
            | TokenKind::Directive => unreachable!("filtered or handled above"),
        }
    }

    fn skip_datum_comments(&mut self) -> Result<(), ArrivalError> {
        while let Some(tok) = self.peek() {
            if tok.kind == TokenKind::DatumComment {
                let comment_span = tok.span;
                self.bump();
                if self.is_eof() {
                    return Err(ArrivalError::syntax("expected datum after '#;'")
                        .with_span(comment_span));
                }
                let _ = self.read_datum()?;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn read_list(&mut self, open_span: Span) -> Result<ValueId, ArrivalError> {
        let mut items = Vec::new();
        let mut tail: Option<ValueId> = None;

        loop {
            self.skip_datum_comments()?;
            let Some(next) = self.peek() else {
                return Err(ArrivalError::syntax("unterminated list '('").with_span(open_span));
            };
            if next.kind == TokenKind::RParen {
                let close_span = next.span;
                self.bump();
                let full_span: Span = [open_span[0], close_span[1]];
                let id = if let Some(t) = tail {
                    self.arena.alloc_improper_list(&items, t)
                } else {
                    self.arena.alloc_list(&items)
                };
                if !items.is_empty() {
                    self.arena.set_span(id, full_span);
                }
                return Ok(id);
            }
            if next.kind == TokenKind::Dot {
                let dot_span = next.span;
                if items.is_empty() {
                    return Err(ArrivalError::syntax("missing datum before '.' in list")
                        .with_span(dot_span));
                }
                self.bump();
                let t = self.read_datum()?;
                self.skip_datum_comments()?;
                let Some(close) = self.peek() else {
                    return Err(ArrivalError::syntax("unterminated dotted list")
                        .with_span(open_span));
                };
                if close.kind != TokenKind::RParen {
                    return Err(ArrivalError::syntax("expected ')' after dotted pair tail")
                        .with_span(close.span));
                }
                tail = Some(t);
                continue;
            }
            items.push(self.read_datum()?);
        }
    }

    fn read_vector(
        &mut self,
        open_span: Span,
        closing: TokenKind,
        flags: u16,
    ) -> Result<ValueId, ArrivalError> {
        let mut elems = Vec::new();
        loop {
            self.skip_datum_comments()?;
            let Some(next) = self.peek() else {
                return Err(ArrivalError::syntax("unterminated vector").with_span(open_span));
            };
            if next.kind == closing {
                let close_span = next.span;
                self.bump();
                let id = self.arena.alloc_vector(&elems, flags);
                self.arena.set_span(id, [open_span[0], close_span[1]]);
                return Ok(id);
            }
            elems.push(self.read_datum()?);
        }
    }

    fn read_bytevector(&mut self, open_span: Span) -> Result<ValueId, ArrivalError> {
        let mut bytes = Vec::new();
        loop {
            self.skip_datum_comments()?;
            let Some(next) = self.peek() else {
                return Err(
                    ArrivalError::syntax("unterminated bytevector '#u8('").with_span(open_span)
                );
            };
            if next.kind == TokenKind::RParen {
                let close_span = next.span;
                self.bump();
                let id = self.arena.alloc_bytevector(&bytes);
                self.arena.set_span(id, [open_span[0], close_span[1]]);
                return Ok(id);
            }
            let elem_id = self.read_datum()?;
            let elem_span = self.arena.span(elem_id);
            let Some(exact) = self.arena.as_exact(elem_id) else {
                let mut err = ArrivalError::syntax(
                    "bytevector element must be an exact integer in 0..255",
                );
                if let Some(sp) = elem_span {
                    err = err.with_span(sp);
                }
                return Err(err);
            };
            if !exact.is_integer() || exact.num() < 0 || exact.num() > 255 {
                let mut err = ArrivalError::syntax(format!(
                    "bytevector element {} out of range 0..255",
                    exact
                ));
                if let Some(sp) = elem_span {
                    err = err.with_span(sp);
                }
                return Err(err);
            }
            bytes.push(u8::try_from(exact.num()).expect("range checked 0..=255"));
        }
    }

    fn read_dict(&mut self, open_span: Span) -> Result<ValueId, ArrivalError> {
        let mut forms = Vec::new();
        loop {
            self.skip_datum_comments()?;
            let Some(next) = self.peek() else {
                return Err(ArrivalError::syntax("unterminated dict '{'").with_span(open_span));
            };
            if next.kind == TokenKind::RBrace {
                let close_span = next.span;
                self.bump();
                if forms.len() % 2 != 0 {
                    return Err(ArrivalError::syntax(
                        "dict literal requires an even number of key/value forms",
                    )
                    .with_span([open_span[0], close_span[1]]));
                }
                let mut entries = Vec::with_capacity(forms.len() / 2);
                let mut iter = forms.into_iter();
                while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
                    entries.push((k, v));
                }
                let id = self.arena.alloc_dict(&entries, ValueFlags::DICT_LITERAL);
                self.arena.set_span(id, [open_span[0], close_span[1]]);
                return Ok(id);
            }
            forms.push(self.read_datum()?);
        }
    }

    fn read_shorthand(&mut self, head_name: &str, op_span: Span) -> Result<ValueId, ArrivalError> {
        if self.is_eof() {
            return Err(
                ArrivalError::syntax(format!("expected datum after '{head_name}' shorthand"))
                    .with_span(op_span),
            );
        }
        let head = self.arena.alloc_symbol(head_name);
        self.arena.set_span(head, op_span);
        let inner = self.read_datum()?;
        let end = self.arena.span(inner).map_or(op_span[1], |s| s[1]);
        let pair = self.arena.alloc_list(&[head, inner]);
        self.arena.set_span(pair, [op_span[0], end]);
        Ok(pair)
    }

    fn read_datum_label_def(&mut self, tok: &Token) -> Result<ValueId, ArrivalError> {
        let label = parse_datum_label(&tok.raw, '#', '=')
            .map_err(|e| e.with_span(tok.span))?;
        if self.labels.contains_key(&label) {
            return Err(ArrivalError::syntax(format!("duplicate datum label '#{label}='"))
                .with_span(tok.span));
        }
        let placeholder = self.arena.alloc_placeholder();
        self.labels.insert(label, placeholder);
        let target = self.read_datum()?;
        self.arena.tie_knot(placeholder, target);
        Ok(placeholder)
    }

    fn read_datum_label_ref(&mut self, tok: &Token) -> Result<ValueId, ArrivalError> {
        let label = parse_datum_label(&tok.raw, '#', '#')
            .map_err(|e| e.with_span(tok.span))?;
        let Some(&target) = self.labels.get(&label) else {
            return Err(ArrivalError::syntax(format!("undefined datum label '#{label}#'"))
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

    fn read_special_lit(&mut self, tok: &Token) -> Result<ValueId, ArrivalError> {
        match tok.raw.to_ascii_lowercase().as_str() {
            "#null" => Ok(self.arena.nil()),
            "#void" => Ok(self.arena.void()),
            other => Err(ArrivalError::syntax(format!("unsupported special literal '{other}'"))
                .with_span(tok.span)),
        }
    }

    fn read_char(&mut self, tok: &Token) -> Result<ValueId, ArrivalError> {
        let ch = parse_char_token(&tok.raw).map_err(|e| e.with_span(tok.span))?;
        let id = self.arena.alloc_char(ch);
        self.arena.set_span(id, tok.span);
        Ok(id)
    }

    fn read_string(&mut self, tok: &Token) -> Result<ValueId, ArrivalError> {
        if tok.raw.len() < 2 || !tok.raw.starts_with('"') || !tok.raw.ends_with('"') {
            return Err(ArrivalError::syntax("unterminated string literal").with_span(tok.span));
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
        let id = self.arena.alloc_keyword(&decoded);
        self.arena.set_span(id, tok.span);
        Ok(id)
    }

    fn read_symbol_or_number(&mut self, tok: &Token) -> Result<ValueId, ArrivalError> {
        let has_escape =
            (tok.flags & (TokenFlags::HAS_BAR_ESCAPE | TokenFlags::HAS_BACKSLASH_ESCAPE)) != 0;
        if !has_escape && looks_like_number(&tok.raw) {
            let num = parse_scheme_number(&tok.raw).map_err(|e| e.with_span(tok.span))?;
            let id = match num {
                SchemeNumber::Exact(e) => self.arena.alloc_exact(e),
                SchemeNumber::Inexact(i) => self.arena.alloc_inexact(i),
            };
            self.arena.set_span(id, tok.span);
            return Ok(id);
        }

        let name = if has_escape {
            match decode_composed_symbol(&tok.raw) {
                DecodeResult::Ok { value, .. } => value,
                DecodeResult::Err(f) => {
                    return Err(ArrivalError::syntax_with_code(f.code, f.message).with_span(tok.span));
                }
            }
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

fn parse_char_token(raw: &str) -> Result<char, ArrivalError> {
    let body = raw
        .strip_prefix("#\\")
        .ok_or_else(|| ArrivalError::syntax(format!("invalid character literal '{raw}'")))?;
    if body.is_empty() {
        return Err(ArrivalError::syntax("empty character literal '#\\'"));
    }
    let mut chars = body.chars();
    let first = chars.next().expect("body non-empty");
    if chars.next().is_none() {
        return Ok(first);
    }
    match body.to_ascii_lowercase().as_str() {
        "alarm" => Ok('\u{0007}'),
        "backspace" => Ok('\u{0008}'),
        "delete" => Ok('\u{007F}'),
        "escape" => Ok('\u{001B}'),
        "newline" => Ok('\n'),
        "null" => Ok('\0'),
        "return" => Ok('\r'),
        "space" => Ok(' '),
        "tab" => Ok('\t'),
        _ => {
            if let Some(hex) = body.strip_prefix('x').or_else(|| body.strip_prefix('X')) {
                match decode_hex_scalar(hex) {
                    Some(value) => {
                        let ch = value.chars().next().ok_or_else(|| {
                            ArrivalError::syntax(format!("invalid hex char literal '{raw}'"))
                        })?;
                        Ok(ch)
                    }
                    None => Err(ArrivalError::syntax(format!(
                        "invalid hex char literal '{raw}'"
                    ))),
                }
            } else {
                Err(ArrivalError::syntax(format!("unknown character name '{raw}'")))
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
        assert_eq!(read_datum("#9#", &mut arena).unwrap_err().code(), "E-SYNTAX");
        assert_eq!(read_datum("#0=(#0=(1))", &mut arena).unwrap_err().code(), "E-SYNTAX");
        assert_eq!(read_datum("#u8(256)", &mut arena).unwrap_err().code(), "E-SYNTAX");
        assert_eq!(read_datum("{:a}", &mut arena).unwrap_err().code(), "E-SYNTAX");

        // Surrogate pair emoji takes 2 UTF-16 code units before `42`.
        let forms = read_program(r#""😀" 42"#, &mut arena).unwrap();
        assert_eq!(arena.span(forms[0]), Some([0, 4]));
        assert_eq!(arena.span(forms[1]), Some([5, 7]));
    }
}
