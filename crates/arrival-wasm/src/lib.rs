use arrival_sugarcoat::{
    R7RS_ACCESSOR_DEPTH, ReadOpts, Skin, SugarcoatError, SugarcoatOpts, align_sugarcoat_scheme,
    collect_kwarg_heads, collect_nil_allowed, normalize_polyglot, print_scheme,
    print_scheme_forms, read_sugarcoat, read_sugarcoat_with_opts, render_forms_as_sugarcoat,
    sugarcoat_to_scheme_with_opts, surface_needs_sugar_reader,
};
use arrival_syntax::{
    AtomNode, Dialect, LexOptions, LineIndex, ListNode, Node, NormalizePolyglotOptions,
    ParseSyntaxOptions, ParseSyntaxResult, Span, SyntaxDiagnostic, TokenKind, UnterminatedKind,
    balance_scheme_prefix, close_suffix, decode_bar_symbol, decode_composed_symbol,
    decode_composed_symbol_segments, decode_hex_scalar, decode_scheme_string,
    decode_scheme_string_tolerant, encode_scheme_string, escape_bar_content, flip_suffix_key,
    format_bar_symbol, format_char_literal, format_scheme_number, is_delimiter_char,
    is_whitespace_char, lex_scheme, lex_scheme_spans, needs_bar_quoting,
    normalize_polyglot_scheme, parse_hex_scalar_escape, parse_sexprs, parse_sexprs_tolerant,
    parse_syntax, token_at_offset, trailing_atom_range,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeSet;
use wasm_bindgen::prelude::*;

thread_local! {
    static LAST_LEX_META_JSON: RefCell<String> = const { RefCell::new(String::new()) };
}

fn push_u32(out: &mut String, mut n: u32) {
    let mut buf = [0u8; 10];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    // SAFETY: `buf[i..]` contains only ASCII digits.
    out.push_str(unsafe { std::str::from_utf8_unchecked(&buf[i..]) });
}

fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    let bytes = s.as_bytes();
    let mut start = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'"' || b == b'\\' || b < 0x20 {
            if start < i {
                out.push_str(&s[start..i]);
            }
            match b {
                b'"' => out.push_str("\\\""),
                b'\\' => out.push_str("\\\\"),
                b'\x08' => out.push_str("\\b"),
                b'\x0c' => out.push_str("\\f"),
                b'\n' => out.push_str("\\n"),
                b'\r' => out.push_str("\\r"),
                b'\t' => out.push_str("\\t"),
                _ => {
                    const HEX: &[u8; 16] = b"0123456789abcdef";
                    out.push_str("\\u00");
                    out.push(HEX[(b >> 4) as usize] as char);
                    out.push(HEX[(b & 0xf) as usize] as char);
                }
            }
            start = i + 1;
        }
    }
    if start < bytes.len() {
        out.push_str(&s[start..]);
    }
    out.push('"');
}

fn write_json_str_slice(out: &mut String, items: &[String]) {
    out.push('[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_json_str(out, item);
    }
    out.push(']');
}

fn write_span_json(out: &mut String, span: Span) {
    out.push('[');
    push_u32(out, span[0]);
    out.push(',');
    push_u32(out, span[1]);
    out.push(']');
}

fn write_diagnostic_json(out: &mut String, d: &SyntaxDiagnostic) {
    out.push_str("{\"code\":");
    write_json_str(out, &d.code);
    out.push_str(",\"message\":");
    write_json_str(out, &d.message);
    out.push_str(",\"span\":");
    write_span_json(out, d.span);
    if let Some(unterminated) = d.unterminated {
        out.push_str(if unterminated {
            ",\"unterminated\":true"
        } else {
            ",\"unterminated\":false"
        });
    }
    if let Some(ref hint) = d.hint {
        out.push_str(",\"hint\":");
        write_json_str(out, hint);
    }
    out.push('}');
}

fn write_diagnostics_json(out: &mut String, diags: &[SyntaxDiagnostic]) {
    out.push('[');
    for (i, d) in diags.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_diagnostic_json(out, d);
    }
    out.push(']');
}

fn write_atom_json(out: &mut String, a: &AtomNode) {
    out.push_str("{\"atom\":");
    write_json_str(out, &a.atom);
    if let Some(is_str) = a.is_str {
        out.push_str(if is_str {
            ",\"str\":true"
        } else {
            ",\"str\":false"
        });
    }
    if let Some(ref decoded) = a.decoded {
        out.push_str(",\"decoded\":");
        write_json_str(out, decoded);
    }
    if let Some(ref raw) = a.raw {
        out.push_str(",\"raw\":");
        write_json_str(out, raw);
    }
    if let Some(ref lead) = a.lead {
        out.push_str(",\"lead\":");
        write_json_str_slice(out, lead);
    }
    if let Some(ref trail) = a.trail {
        out.push_str(",\"trail\":");
        write_json_str_slice(out, trail);
    }
    if let Some(span) = a.span {
        out.push_str(",\"span\":");
        write_span_json(out, span);
    }
    out.push('}');
}

fn json_output_capacity(src_len: usize) -> usize {
    src_len.saturating_mul(2).min(1 << 20).max(64)
}

enum JsonFrame<'a> {
    Node(&'a Node),
    ListTail(&'a ListNode),
    Slice { nodes: &'a [Node], idx: usize },
}

fn write_nodes_json(out: &mut String, nodes: &[Node]) {
    out.push('[');
    let mut stack = vec![JsonFrame::Slice { nodes, idx: 0 }];
    while let Some(frame) = stack.pop() {
        match frame {
            JsonFrame::Node(Node::Atom(a)) => write_atom_json(out, a),
            JsonFrame::Node(Node::List(l)) => {
                out.push_str("{\"list\":[");
                stack.push(JsonFrame::ListTail(l));
                stack.push(JsonFrame::Slice {
                    nodes: &l.list,
                    idx: 0,
                });
            }
            JsonFrame::ListTail(l) => {
                out.push(']');
                if let Some(open) = l.open {
                    out.push_str(",\"open\":");
                    write_json_str(out, open.as_str());
                }
                if let Some(ref lead) = l.lead {
                    out.push_str(",\"lead\":");
                    write_json_str_slice(out, lead);
                }
                if let Some(ref trail) = l.trail {
                    out.push_str(",\"trail\":");
                    write_json_str_slice(out, trail);
                }
                if let Some(span) = l.span {
                    out.push_str(",\"span\":");
                    write_span_json(out, span);
                }
                out.push('}');
            }
            JsonFrame::Slice { nodes, idx } => {
                if idx < nodes.len() {
                    if idx > 0 {
                        out.push(',');
                    }
                    stack.push(JsonFrame::Slice {
                        nodes,
                        idx: idx + 1,
                    });
                    stack.push(JsonFrame::Node(&nodes[idx]));
                }
            }
        }
    }
    out.push(']');
}

fn write_parse_syntax_result_json(out: &mut String, res: &ParseSyntaxResult) {
    out.push_str("{\"forms\":");
    write_nodes_json(out, &res.forms);
    out.push_str(",\"diagnostics\":");
    write_diagnostics_json(out, &res.diagnostics);
    out.push_str(",\"closeSuffix\":");
    write_json_str(out, &res.close_suffix);
    out.push_str(if res.closeable {
        ",\"closeable\":true"
    } else {
        ",\"closeable\":false"
    });
    out.push_str(if res.dangling_prefix {
        ",\"danglingPrefix\":true}"
    } else {
        ",\"danglingPrefix\":false}"
    });
}

fn token_kind_tag(kind: TokenKind) -> u32 {
    match kind {
        TokenKind::LParen => 0,
        TokenKind::RParen => 1,
        TokenKind::LBracket => 2,
        TokenKind::RBracket => 3,
        TokenKind::LBrace => 4,
        TokenKind::RBrace => 5,
        TokenKind::VectorOpen => 6,
        TokenKind::BytevectorOpen => 7,
        TokenKind::Quote => 8,
        TokenKind::Quasiquote => 9,
        TokenKind::Unquote => 10,
        TokenKind::UnquoteSplicing => 11,
        TokenKind::DatumComment => 12,
        TokenKind::DatumLabelDef => 13,
        TokenKind::DatumLabelRef => 14,
        TokenKind::Dot => 15,
        TokenKind::String => 16,
        TokenKind::Char => 17,
        TokenKind::Bool => 18,
        TokenKind::SpecialLit => 19,
        TokenKind::Directive => 20,
        TokenKind::Keyword => 21,
        TokenKind::Symbol => 22,
        TokenKind::Whitespace => 23,
        TokenKind::LineComment => 24,
        TokenKind::BlockComment => 25,
        TokenKind::Invalid => 26,
    }
}

fn decode_lex_opts(flags: u32) -> LexOptions {
    let dialect = match (flags >> 4) & 3 {
        1 => Some(Dialect::Scheme),
        2 => Some(Dialect::Sweet),
        3 => Some(Dialect::Sugarcoat),
        _ => None,
    };
    LexOptions {
        dialect,
        tolerant: (flags & 1) != 0,
        strict: (flags & 2) != 0,
        attach_trivia: (flags & 4) != 0,
        flat_stream: (flags & 8) != 0,
    }
}

fn decode_parse_opts(flags: u32) -> ParseSyntaxOptions {
    ParseSyntaxOptions {
        tolerant: (flags & 1) != 0,
        strict: (flags & 2) != 0,
        reject_invalid_tokens: (flags & 4) != 0,
    }
}

fn to_js<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    let serializer = serde_wasm_bindgen::Serializer::new()
        .serialize_maps_as_objects(true)
        .serialize_missing_as_null(true);
    value
        .serialize(&serializer)
        .map_err(|e| JsValue::from_str(&e.to_string()))
}

#[wasm_bindgen(js_name = "parseHexScalarEscape")]
pub fn wasm_parse_hex_scalar_escape(
    src: &str,
    start_after_x: u32,
    error_code: &str,
) -> Result<JsValue, JsValue> {
    to_js(&parse_hex_scalar_escape(src, start_after_x, error_code))
}

#[wasm_bindgen(js_name = "decodeHexScalar")]
pub fn wasm_decode_hex_scalar(hex: &str) -> Option<String> {
    decode_hex_scalar(hex)
}

#[wasm_bindgen(js_name = "decodeSchemeString")]
pub fn wasm_decode_scheme_string(raw_inner: &str) -> Result<JsValue, JsValue> {
    to_js(&decode_scheme_string(raw_inner))
}

#[wasm_bindgen(js_name = "decodeSchemeStringTolerant")]
pub fn wasm_decode_scheme_string_tolerant(raw_inner: &str) -> String {
    decode_scheme_string_tolerant(raw_inner)
}

#[wasm_bindgen(js_name = "decodeBarSymbol")]
pub fn wasm_decode_bar_symbol(raw_inner: &str) -> Result<JsValue, JsValue> {
    to_js(&decode_bar_symbol(raw_inner))
}

#[wasm_bindgen(js_name = "decodeComposedSymbolSegments")]
pub fn wasm_decode_composed_symbol_segments(raw: &str) -> Result<JsValue, JsValue> {
    to_js(&decode_composed_symbol_segments(raw))
}

#[wasm_bindgen(js_name = "decodeComposedSymbol")]
pub fn wasm_decode_composed_symbol(raw: &str) -> Result<JsValue, JsValue> {
    to_js(&decode_composed_symbol(raw))
}

#[wasm_bindgen(js_name = "needsBarQuoting")]
pub fn wasm_needs_bar_quoting(name: &str) -> bool {
    needs_bar_quoting(name)
}

#[wasm_bindgen(js_name = "escapeBarContent")]
pub fn wasm_escape_bar_content(name: &str) -> String {
    escape_bar_content(name)
}

#[wasm_bindgen(js_name = "formatBarSymbol")]
pub fn wasm_format_bar_symbol(name: &str) -> String {
    format_bar_symbol(name)
}

#[wasm_bindgen(js_name = "encodeSchemeString")]
pub fn wasm_encode_scheme_string(value: &str) -> String {
    encode_scheme_string(value)
}

#[wasm_bindgen(js_name = "formatSchemeNumber")]
pub fn wasm_format_scheme_number(n: f64) -> String {
    format_scheme_number(n)
}

#[wasm_bindgen(js_name = "formatCharLiteral")]
pub fn wasm_format_char_literal(ch: &str) -> String {
    format_char_literal(ch)
}

#[wasm_bindgen(js_name = "isWhitespaceCharCode")]
pub fn wasm_is_whitespace_char_code(cc: f64) -> bool {
    if !cc.is_finite() || cc < 0.0 || cc > 0x10_FFFF as f64 {
        return false;
    }
    char::from_u32(cc as u32).is_some_and(is_whitespace_char)
}

#[wasm_bindgen(js_name = "isDelimiterCharCode")]
pub fn wasm_is_delimiter_char_code(cc: f64) -> bool {
    if !cc.is_finite() {
        return true;
    }
    if cc < 0.0 || cc > 0x10_FFFF as f64 {
        return false;
    }
    char::from_u32(cc as u32).is_some_and(is_delimiter_char)
}

#[wasm_bindgen(js_name = "lexScheme")]
pub fn wasm_lex_scheme(src: &str, opts: JsValue) -> Result<JsValue, JsValue> {
    let parsed_opts: LexOptions = if opts.is_undefined() || opts.is_null() {
        LexOptions::default()
    } else {
        serde_wasm_bindgen::from_value(opts).map_err(|e| JsValue::from_str(&e.to_string()))?
    };
    to_js(&lex_scheme(src, &parsed_opts))
}

/// Packed token stream with 4 `u32` words per token: `[kind_tag, start, end, flags]`.
#[wasm_bindgen(js_name = "lexSchemePacked")]
pub fn wasm_lex_scheme_packed(src: &str) -> Vec<u32> {
    let res = lex_scheme_spans(src, &LexOptions::default());
    let mut out = Vec::with_capacity(res.tokens.len() * 4);
    for tok in &res.tokens {
        out.push(token_kind_tag(tok.kind));
        out.push(tok.span[0]);
        out.push(tok.span[1]);
        out.push(tok.flags);
    }
    out
}

/// Packed token stream prefixed by a single `has_meta` flag word (`0` = clean, `1` = call `takeLexMetaJson`).
#[wasm_bindgen(js_name = "lexSchemePackedEx")]
pub fn wasm_lex_scheme_packed_ex(src: &str, opts_flags: u32) -> Vec<u32> {
    let opts = decode_lex_opts(opts_flags);
    let res = lex_scheme_spans(src, &opts);
    let mut out = Vec::with_capacity(1 + res.tokens.len() * 4);
    out.push(0);
    let mut has_token_errors = false;
    for tok in &res.tokens {
        out.push(token_kind_tag(tok.kind));
        out.push(tok.span[0]);
        out.push(tok.span[1]);
        out.push(tok.flags);
        if tok.error_code.is_some() || tok.error_message.is_some() {
            has_token_errors = true;
        }
    }
    let has_meta = has_token_errors
        || !res.diagnostics.is_empty()
        || !res.open_delims.is_empty()
        || res.unterminated_kind.is_some()
        || res.trailing_backslash_in_string
        || res.unclosed_block_comment_depth != 0;
    if has_meta {
        out[0] = 1;
        LAST_LEX_META_JSON.with(|slot| {
            let mut s = slot.borrow_mut();
            s.clear();
            s.push_str("{\"diagnostics\":");
            write_diagnostics_json(&mut s, &res.diagnostics);
            s.push_str(",\"openDelims\":");
            write_json_str_slice(&mut s, &res.open_delims);
            s.push_str(",\"unterminatedKind\":");
            match res.unterminated_kind {
                None => s.push_str("null"),
                Some(UnterminatedKind::String) => s.push_str("\"string\""),
                Some(UnterminatedKind::BlockComment) => s.push_str("\"block-comment\""),
                Some(UnterminatedKind::BarSymbol) => s.push_str("\"bar-symbol\""),
                Some(UnterminatedKind::Char) => s.push_str("\"char\""),
            }
            s.push_str(if res.trailing_backslash_in_string {
                ",\"trailingBackslashInString\":true"
            } else {
                ",\"trailingBackslashInString\":false"
            });
            s.push_str(",\"unclosedBlockCommentDepth\":");
            push_u32(&mut s, res.unclosed_block_comment_depth);
            s.push_str(",\"tokenErrors\":[");
            if has_token_errors {
                let mut first = true;
                for (idx, tok) in res.tokens.iter().enumerate() {
                    if tok.error_code.is_none() && tok.error_message.is_none() {
                        continue;
                    }
                    if !first {
                        s.push(',');
                    }
                    first = false;
                    s.push('[');
                    push_u32(&mut s, idx as u32);
                    s.push(',');
                    match tok.error_code {
                        Some(ref c) => write_json_str(&mut s, c),
                        None => s.push_str("null"),
                    }
                    s.push(',');
                    match tok.error_message {
                        Some(ref m) => write_json_str(&mut s, m),
                        None => s.push_str("null"),
                    }
                    s.push(']');
                }
            }
            s.push_str("]}");
        });
    }
    out
}

#[wasm_bindgen(js_name = "takeLexMetaJson")]
pub fn wasm_take_lex_meta_json() -> String {
    LAST_LEX_META_JSON.with(|slot| std::mem::take(&mut *slot.borrow_mut()))
}

#[wasm_bindgen(js_name = "tokenAtOffset")]
pub fn wasm_token_at_offset(src: &str, offset: u32) -> Result<JsValue, JsValue> {
    match token_at_offset(src, offset) {
        Some(tok) => to_js(&tok),
        None => Ok(JsValue::NULL),
    }
}

#[wasm_bindgen(js_name = "trailingAtomRange")]
pub fn wasm_trailing_atom_range(src: &str) -> Result<JsValue, JsValue> {
    to_js(&trailing_atom_range(src))
}

#[wasm_bindgen(js_name = "closeSuffix")]
pub fn wasm_close_suffix(src: &str) -> String {
    close_suffix(src)
}

#[wasm_bindgen(js_name = "balanceSchemePrefix")]
pub fn wasm_balance_scheme_prefix(src: &str) -> String {
    balance_scheme_prefix(src)
}

#[wasm_bindgen(js_name = "buildLineIndex")]
pub fn wasm_build_line_index(src: &str) -> Result<JsValue, JsValue> {
    to_js(&LineIndex::new(src))
}

#[wasm_bindgen(js_name = "parseSyntax")]
pub fn wasm_parse_syntax(src: &str, opts: JsValue) -> Result<JsValue, JsValue> {
    let parsed_opts: ParseSyntaxOptions = if opts.is_undefined() || opts.is_null() {
        ParseSyntaxOptions::default()
    } else {
        serde_wasm_bindgen::from_value(opts).map_err(|e| JsValue::from_str(&e.to_string()))?
    };
    match parse_syntax(src, &parsed_opts) {
        Ok(res) => to_js(&res),
        Err(err) => Err(to_js(&err)?),
    }
}

#[wasm_bindgen(js_name = "parseSyntaxJson")]
pub fn wasm_parse_syntax_json(src: &str, opts_flags: u32) -> Result<String, JsValue> {
    match parse_syntax(src, &decode_parse_opts(opts_flags)) {
        Ok(res) => {
            let mut out = String::with_capacity(json_output_capacity(src.len()));
            write_parse_syntax_result_json(&mut out, &res);
            Ok(out)
        }
        Err(err) => Err(to_js(&err)?),
    }
}

#[wasm_bindgen(js_name = "parseSexprs")]
pub fn wasm_parse_sexprs(src: &str) -> Result<JsValue, JsValue> {
    match parse_sexprs(src) {
        Ok(forms) => to_js(&forms),
        Err(err) => Err(to_js(&err)?),
    }
}

#[wasm_bindgen(js_name = "parseSexprsJson")]
pub fn wasm_parse_sexprs_json(src: &str) -> Result<String, JsValue> {
    match parse_sexprs(src) {
        Ok(forms) => {
            let mut out = String::with_capacity(json_output_capacity(src.len()));
            write_nodes_json(&mut out, &forms);
            Ok(out)
        }
        Err(err) => Err(to_js(&err)?),
    }
}

#[wasm_bindgen(js_name = "parseSexprsTolerant")]
pub fn wasm_parse_sexprs_tolerant(src: &str) -> Result<JsValue, JsValue> {
    to_js(&parse_sexprs_tolerant(src))
}

#[wasm_bindgen(js_name = "parseSexprsTolerantJson")]
pub fn wasm_parse_sexprs_tolerant_json(src: &str) -> String {
    let res = parse_sexprs_tolerant(src);
    let mut out = String::with_capacity(json_output_capacity(src.len()));
    write_parse_syntax_result_json(&mut out, &res);
    out
}

#[wasm_bindgen(js_name = "flipSuffixKey")]
pub fn wasm_flip_suffix_key(node: JsValue) -> Result<JsValue, JsValue> {
    let parsed: Node =
        serde_wasm_bindgen::from_value(node).map_err(|e| JsValue::from_str(&e.to_string()))?;
    to_js(&flip_suffix_key(parsed))
}

#[wasm_bindgen(js_name = "normalizePolyglotScheme")]
pub fn wasm_normalize_polyglot_scheme(forms: JsValue, opts: JsValue) -> Result<JsValue, JsValue> {
    let parsed_forms: Vec<Node> =
        serde_wasm_bindgen::from_value(forms).map_err(|e| JsValue::from_str(&e.to_string()))?;
    let parsed_opts: NormalizePolyglotOptions = if opts.is_undefined() || opts.is_null() {
        NormalizePolyglotOptions::default()
    } else {
        serde_wasm_bindgen::from_value(opts).map_err(|e| JsValue::from_str(&e.to_string()))?
    };
    to_js(&normalize_polyglot_scheme(&parsed_forms, &parsed_opts))
}

#[derive(Serialize)]
struct JsSugarcoatSyntaxError {
    kind: &'static str,
    message: String,
}

fn sugarcoat_err_to_js(err: SugarcoatError) -> JsValue {
    match err {
        SugarcoatError::Syntax(message) => to_js(&JsSugarcoatSyntaxError {
            kind: "syntax",
            message,
        })
        .unwrap_or_else(|e| e),
        SugarcoatError::SchemeParse(e) => to_js(&e).unwrap_or_else(|e| e),
        SugarcoatError::AlignMismatch { .. } => to_js(&JsSugarcoatSyntaxError {
            kind: "alignMismatch",
            message: err.to_string(),
        })
        .unwrap_or_else(|e| e),
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct JsSugarcoatOpts {
    width: Option<usize>,
    neoteric: Option<bool>,
    curly: Option<bool>,
    kwarg_heads: Option<BTreeSet<String>>,
    skin: Option<Skin>,
    nil_glyph: Option<bool>,
    str_tolerant: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct JsReadOpts {
    accessor_depth: Option<f64>,
}

impl JsReadOpts {
    fn into_read_opts(self) -> ReadOpts {
        let accessor_depth = match self.accessor_depth {
            None => R7RS_ACCESSOR_DEPTH,
            Some(v) if v.is_infinite() && v.is_sign_positive() => usize::MAX,
            Some(v) if !v.is_finite() || v < 0.0 => R7RS_ACCESSOR_DEPTH,
            Some(v) => v as usize,
        };
        ReadOpts { accessor_depth }
    }
}

fn parse_read_opts(opts: JsValue) -> Result<ReadOpts, JsValue> {
    if opts.is_undefined() || opts.is_null() {
        return Ok(ReadOpts::default());
    }
    let parsed: JsReadOpts =
        serde_wasm_bindgen::from_value(opts).map_err(|e| JsValue::from_str(&e.to_string()))?;
    Ok(parsed.into_read_opts())
}

#[wasm_bindgen(js_name = "printScheme")]
pub fn wasm_print_scheme(node: JsValue) -> Result<String, JsValue> {
    let parsed: Node =
        serde_wasm_bindgen::from_value(node).map_err(|e| JsValue::from_str(&e.to_string()))?;
    Ok(print_scheme(&parsed))
}

#[wasm_bindgen(js_name = "printSchemeForms")]
pub fn wasm_print_scheme_forms(forms: JsValue) -> Result<String, JsValue> {
    let parsed: Vec<Node> =
        serde_wasm_bindgen::from_value(forms).map_err(|e| JsValue::from_str(&e.to_string()))?;
    Ok(print_scheme_forms(&parsed))
}

#[wasm_bindgen(js_name = "schemeToSugarcoat")]
pub fn wasm_scheme_to_sugarcoat(src: &str, opts: JsValue) -> Result<String, JsValue> {
    let parsed_opts: JsSugarcoatOpts = if opts.is_undefined() || opts.is_null() {
        JsSugarcoatOpts::default()
    } else {
        serde_wasm_bindgen::from_value(opts).map_err(|e| JsValue::from_str(&e.to_string()))?
    };
    let forms = if surface_needs_sugar_reader(src) {
        read_sugarcoat(src)
    } else {
        parse_sexprs(src)
            .map(|f| normalize_polyglot(&f))
            .map_err(SugarcoatError::from)
    }
    .map_err(sugarcoat_err_to_js)?;

    let defaults = SugarcoatOpts::default();
    let resolved = SugarcoatOpts {
        width: parsed_opts.width.unwrap_or(defaults.width),
        neoteric: parsed_opts.neoteric.unwrap_or(defaults.neoteric),
        curly: parsed_opts.curly.unwrap_or(defaults.curly),
        kwarg_heads: parsed_opts
            .kwarg_heads
            .unwrap_or_else(|| collect_kwarg_heads(&forms)),
        skin: parsed_opts.skin.unwrap_or(defaults.skin),
        nil_glyph: parsed_opts
            .nil_glyph
            .unwrap_or_else(|| collect_nil_allowed(&forms)),
        str_tolerant: parsed_opts.str_tolerant.unwrap_or(defaults.str_tolerant),
    };
    Ok(render_forms_as_sugarcoat(&forms, &resolved))
}

#[wasm_bindgen(js_name = "readSugarcoat")]
pub fn wasm_read_sugarcoat(src: &str, opts: JsValue) -> Result<JsValue, JsValue> {
    let read_opts = parse_read_opts(opts)?;
    let forms = read_sugarcoat_with_opts(src, read_opts).map_err(sugarcoat_err_to_js)?;
    to_js(&forms)
}

#[wasm_bindgen(js_name = "readSugarcoatJson")]
pub fn wasm_read_sugarcoat_json(src: &str, opts: JsValue) -> Result<String, JsValue> {
    let read_opts = parse_read_opts(opts)?;
    let forms = read_sugarcoat_with_opts(src, read_opts).map_err(sugarcoat_err_to_js)?;
    let mut out = String::with_capacity(json_output_capacity(src.len()));
    write_nodes_json(&mut out, &forms);
    Ok(out)
}

#[wasm_bindgen(js_name = "sugarcoatToScheme")]
pub fn wasm_sugarcoat_to_scheme(
    src: &str,
    prev_scheme: Option<String>,
    opts: JsValue,
) -> Result<String, JsValue> {
    let read_opts = parse_read_opts(opts)?;
    sugarcoat_to_scheme_with_opts(src, prev_scheme.as_deref(), read_opts)
        .map_err(sugarcoat_err_to_js)
}

#[wasm_bindgen(js_name = "alignSugarcoatScheme")]
pub fn wasm_align_sugarcoat_scheme(src: &str) -> Result<JsValue, JsValue> {
    match align_sugarcoat_scheme(src) {
        Ok(res) => to_js(&res),
        Err(_) => Ok(JsValue::NULL),
    }
}

#[wasm_bindgen(js_name = "surfaceNeedsSugarReader")]
pub fn wasm_surface_needs_sugar_reader(src: &str) -> bool {
    surface_needs_sugar_reader(src)
}

#[cfg(test)]
mod wave0_regression_tests {
    use super::*;

    #[test]
    fn vm_02_1_json_output_capacity_is_bounded() {
        assert_eq!(json_output_capacity(0), 64);
        assert_eq!(json_output_capacity(100), 200);
        assert_eq!(json_output_capacity(10_000_000), 1 << 20);
        assert_eq!(json_output_capacity(usize::MAX), 1 << 20);
    }

    #[test]
    fn vm_02_1_write_nodes_json_iterative_handles_deep_ast_without_stack_overflow() {
        let handle = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut node = Node::Atom(AtomNode {
                    atom: "ok".to_string(),
                    is_str: None,
                    decoded: None,
                    raw: None,
                    lead: None,
                    trail: None,
                    span: None,
                });
                for _ in 0..10_000 {
                    node = Node::List(ListNode {
                        list: vec![node],
                        open: None,
                        lead: None,
                        trail: None,
                        span: None,
                    });
                }
                let mut out = String::new();
                write_nodes_json(&mut out, std::slice::from_ref(&node));
                assert!(out.starts_with("[{\"list\":["));
                assert!(out.contains("{\"atom\":\"ok\"}"));
                assert!(out.ends_with("]}]"));
                drop(node);
            })
            .expect("spawn small-stack thread");
        handle
            .join()
            .expect("deep JSON serialization must not overflow stack");
    }

    #[test]
    fn write_nodes_json_matches_expected_structure() {
        let forms = parse_sexprs("(a [1 2])").unwrap();
        let mut out = String::new();
        write_nodes_json(&mut out, &forms);
        assert_eq!(
            out,
            r#"[{"list":[{"atom":"a","span":[1,2]},{"list":[{"atom":"1","span":[4,5]},{"atom":"2","span":[6,7]}],"open":"[","span":[3,8]}],"span":[0,9]}]"#
        );
    }
}
