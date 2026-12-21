use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodeFailure {
    pub ok: bool,
    pub code: String,
    pub message: String,
    pub offset: u32,
}

impl DecodeFailure {
    fn new(code: &str, message: impl Into<String>, offset: u32) -> Self {
        Self {
            ok: false,
            code: code.to_string(),
            message: message.into(),
            offset,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DecodeResult {
    Ok { ok: bool, value: String },
    Err(DecodeFailure),
}

impl DecodeResult {
    fn ok(value: String) -> Self {
        Self::Ok { ok: true, value }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HexEscapeResult {
    Ok {
        ok: bool,
        value: String,
        #[serde(rename = "nextIndex")]
        next_index: u32,
    },
    Err(DecodeFailure),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolSegment {
    pub text: String,
    pub quoted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ComposedSymbolSegmentsResult {
    Ok {
        ok: bool,
        segments: Vec<SymbolSegment>,
    },
    Err(DecodeFailure),
}

fn single_char_escape(b: u8) -> Option<char> {
    match b {
        b'a' => Some('\u{0007}'),
        b'b' => Some('\u{0008}'),
        b't' => Some('\t'),
        b'n' => Some('\n'),
        b'r' => Some('\r'),
        b'"' => Some('"'),
        b'\\' => Some('\\'),
        b'|' => Some('|'),
        _ => None,
    }
}

fn is_ascii_hex(b: u8) -> bool {
    b.is_ascii_hexdigit()
}

fn is_intraline_ws(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

/// Convert a UTF-16 offset into a UTF-8 byte index in `s`, returning `None` if out of bounds.
fn utf16_to_byte_index(s: &str, u16_target: u32) -> Option<usize> {
    let mut u16_pos = 0u32;
    for (idx, ch) in s.char_indices() {
        if u16_pos == u16_target {
            return Some(idx);
        }
        u16_pos += ch.len_utf16() as u32;
    }
    if u16_pos == u16_target {
        Some(s.len())
    } else {
        None
    }
}

fn parse_hex_scalar_at_byte(
    src: &str,
    start_after_x_byte: usize,
    start_after_x_u16: u32,
    error_code: &str,
) -> Result<(char, usize, u32), DecodeFailure> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut j = start_after_x_byte;
    while j < n && is_ascii_hex(bytes[j]) {
        j += 1;
    }
    let err_offset = start_after_x_u16.saturating_sub(2);
    if j == start_after_x_byte {
        return Err(DecodeFailure::new(
            error_code,
            r"empty \x hex scalar escape; expected digits followed by ';'",
            err_offset,
        ));
    }
    if j >= n || bytes[j] != b';' {
        return Err(DecodeFailure::new(
            error_code,
            r"unterminated \x hex scalar escape; R7RS requires a trailing ';' (e.g. \x41;)",
            err_offset,
        ));
    }
    let hex_slice = &src[start_after_x_byte..j];
    let cp = u32::from_str_radix(hex_slice, 16).ok();
    let Some(cp) = cp else {
        return Err(DecodeFailure::new(
            error_code,
            format!("invalid Unicode scalar value U+{} in hex escape", hex_slice.to_ascii_uppercase()),
            err_offset,
        ));
    };
    let Some(ch) = char::from_u32(cp) else {
        return Err(DecodeFailure::new(
            error_code,
            format!("invalid Unicode scalar value U+{cp:X} in hex escape"),
            err_offset,
        ));
    };
    let consumed_ascii = (j - start_after_x_byte + 1) as u32;
    Ok((ch, j + 1, start_after_x_u16 + consumed_ascii))
}

/// Validate and decode `\x<hex>;` scalar escape starting right after `\x` (UTF-16 offset).
pub fn parse_hex_scalar_escape(src: &str, start_after_x: u32, error_code: &str) -> HexEscapeResult {
    let Some(start_byte) = utf16_to_byte_index(src, start_after_x) else {
        return HexEscapeResult::Err(DecodeFailure::new(
            error_code,
            r"empty \x hex scalar escape; expected digits followed by ';'",
            start_after_x.saturating_sub(2),
        ));
    };
    match parse_hex_scalar_at_byte(src, start_byte, start_after_x, error_code) {
        Ok((ch, _next_byte, next_u16)) => HexEscapeResult::Ok {
            ok: true,
            value: ch.to_string(),
            next_index: next_u16,
        },
        Err(f) => HexEscapeResult::Err(f),
    }
}

/// Skip R7RS intraline continuation: `<intraline>* <line-ending> <intraline>*`.
/// Returns `(next_byte, next_u16)` or `None`.
fn match_line_continuation(src: &str, after_slash_byte: usize, after_slash_u16: u32) -> Option<(usize, u32)> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut j = after_slash_byte;
    let mut u16_pos = after_slash_u16;
    while j < n && is_intraline_ws(bytes[j]) {
        j += 1;
        u16_pos += 1;
    }
    if j >= n {
        return None;
    }
    if bytes[j] == b'\r' {
        if j + 1 < n && bytes[j + 1] == b'\n' {
            j += 2;
            u16_pos += 2;
        } else {
            j += 1;
            u16_pos += 1;
        }
    } else if bytes[j] == b'\n' {
        j += 1;
        u16_pos += 1;
    } else {
        return None;
    }
    while j < n && is_intraline_ws(bytes[j]) {
        j += 1;
        u16_pos += 1;
    }
    Some((j, u16_pos))
}

/// Decode a single R7RS hex scalar digit run without `;`, returning `None` if invalid or surrogate.
pub fn decode_hex_scalar(hex: &str) -> Option<String> {
    if hex.is_empty() || !hex.bytes().all(is_ascii_hex) {
        return None;
    }
    let cp = u32::from_str_radix(hex, 16).ok()?;
    let ch = char::from_u32(cp)?;
    Some(ch.to_string())
}

/// Decode the raw interior of an R7RS double-quoted string (without surrounding `"`).
pub fn decode_scheme_string(raw_inner: &str) -> DecodeResult {
    let mut out = String::with_capacity(raw_inner.len());
    let bytes = raw_inner.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut u16_pos = 0u32;

    while i < n {
        let b = bytes[i];
        if b == b'\r' {
            if i + 1 < n && bytes[i + 1] == b'\n' {
                i += 2;
                u16_pos += 2;
            } else {
                i += 1;
                u16_pos += 1;
            }
            out.push('\n');
            continue;
        }
        if b != b'\\' {
            let ch = raw_inner[i..].chars().next().expect("i < n is on char boundary");
            out.push(ch);
            i += ch.len_utf8();
            u16_pos += ch.len_utf16() as u32;
            continue;
        }
        if i + 1 >= n {
            return DecodeResult::Err(DecodeFailure::new(
                "E-STRING-ESCAPE",
                "trailing backslash in string literal",
                u16_pos,
            ));
        }
        if let Some((next_b, next_u16)) = match_line_continuation(raw_inner, i + 1, u16_pos + 1) {
            i = next_b;
            u16_pos = next_u16;
            continue;
        }
        let esc = bytes[i + 1];
        if let Some(mapped) = single_char_escape(esc) {
            out.push(mapped);
            i += 2;
            u16_pos += 2;
            continue;
        }
        if esc == b'x' {
            match parse_hex_scalar_at_byte(raw_inner, i + 2, u16_pos + 2, "E-STRING-ESCAPE") {
                Ok((ch, next_b, next_u16)) => {
                    out.push(ch);
                    i = next_b;
                    u16_pos = next_u16;
                    continue;
                }
                Err(f) => return DecodeResult::Err(f),
            }
        }
        let esc_char = raw_inner[i + 1..].chars().next().expect("i + 1 < n");
        let msg = if esc == b'u' {
            r"invalid escape '\u' in R7RS string literal — use R7RS hex escape '\x<hex>;'".to_string()
        } else {
            format!("invalid escape sequence '\\{esc_char}' in string literal")
        };
        return DecodeResult::Err(DecodeFailure::new("E-STRING-ESCAPE", msg, u16_pos));
    }

    DecodeResult::ok(out)
}

/// Tolerant R7RS string decoder for IDE/lint paths: never fails, keeps malformed escapes verbatim.
pub fn decode_scheme_string_tolerant(raw_inner: &str) -> String {
    let mut out = String::with_capacity(raw_inner.len());
    let bytes = raw_inner.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut u16_pos = 0u32;

    while i < n {
        let b = bytes[i];
        if b == b'\r' {
            if i + 1 < n && bytes[i + 1] == b'\n' {
                i += 2;
                u16_pos += 2;
            } else {
                i += 1;
                u16_pos += 1;
            }
            out.push('\n');
            continue;
        }
        if b != b'\\' || i + 1 >= n {
            let ch = raw_inner[i..].chars().next().expect("i < n is on char boundary");
            out.push(ch);
            i += ch.len_utf8();
            u16_pos += ch.len_utf16() as u32;
            continue;
        }
        if let Some((next_b, next_u16)) = match_line_continuation(raw_inner, i + 1, u16_pos + 1) {
            i = next_b;
            u16_pos = next_u16;
            continue;
        }
        let esc = bytes[i + 1];
        if let Some(mapped) = single_char_escape(esc) {
            out.push(mapped);
            i += 2;
            u16_pos += 2;
            continue;
        }
        if esc == b'x' {
            if let Ok((ch, next_b, next_u16)) =
                parse_hex_scalar_at_byte(raw_inner, i + 2, u16_pos + 2, "E-STRING-ESCAPE")
            {
                out.push(ch);
                i = next_b;
                u16_pos = next_u16;
                continue;
            }
        }
        let esc_char = raw_inner[i + 1..].chars().next().expect("i + 1 < n");
        out.push('\\');
        out.push(esc_char);
        i += 1 + esc_char.len_utf8();
        u16_pos += 1 + esc_char.len_utf16() as u32;
    }

    out
}

/// Decode the raw interior of an R7RS bar-quoted symbol segment (without enclosing `|...|`).
pub fn decode_bar_symbol(raw_inner: &str) -> DecodeResult {
    let mut out = String::with_capacity(raw_inner.len());
    let bytes = raw_inner.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut u16_pos = 0u32;

    while i < n {
        if bytes[i] != b'\\' {
            let ch = raw_inner[i..].chars().next().expect("i < n");
            out.push(ch);
            i += ch.len_utf8();
            u16_pos += ch.len_utf16() as u32;
            continue;
        }
        if i + 1 >= n {
            return DecodeResult::Err(DecodeFailure::new(
                "E-SYMBOL-BAR-ESCAPE",
                "trailing backslash inside |...| symbol",
                u16_pos,
            ));
        }
        if let Some((next_b, next_u16)) = match_line_continuation(raw_inner, i + 1, u16_pos + 1) {
            i = next_b;
            u16_pos = next_u16;
            continue;
        }
        let esc = bytes[i + 1];
        if let Some(mapped) = single_char_escape(esc) {
            out.push(mapped);
            i += 2;
            u16_pos += 2;
            continue;
        }
        if esc == b'x' {
            match parse_hex_scalar_at_byte(raw_inner, i + 2, u16_pos + 2, "E-SYMBOL-BAR-ESCAPE") {
                Ok((ch, next_b, next_u16)) => {
                    out.push(ch);
                    i = next_b;
                    u16_pos = next_u16;
                    continue;
                }
                Err(f) => return DecodeResult::Err(f),
            }
        }
        let esc_char = raw_inner[i + 1..].chars().next().expect("i + 1 < n");
        return DecodeResult::Err(DecodeFailure::new(
            "E-SYMBOL-BAR-ESCAPE",
            format!("invalid escape '\\{esc_char}' inside |...| symbol"),
            u16_pos,
        ));
    }

    DecodeResult::ok(out)
}

/// Decode a symbol token that may compose unquoted and `|...|` bar-quoted runs.
pub fn decode_composed_symbol_segments(raw: &str) -> ComposedSymbolSegmentsResult {
    let mut segments = Vec::new();
    let bytes = raw.as_bytes();
    let n = bytes.len();
    let mut plain_start = 0usize;
    let mut i = 0usize;
    let mut u16_pos = 0u32;

    while i < n {
        if bytes[i] != b'|' {
            let ch = raw[i..].chars().next().expect("i < n");
            i += ch.len_utf8();
            u16_pos += ch.len_utf16() as u32;
            continue;
        }
        if i > plain_start {
            segments.push(SymbolSegment {
                text: raw[plain_start..i].to_string(),
                quoted: false,
            });
        }
        let bar_open_u16 = u16_pos;
        let bar_start = i + 1;
        let mut j = bar_start;
        let mut j_u16 = u16_pos + 1;
        while j < n {
            let b = bytes[j];
            if b == b'\\' {
                if j + 1 < n {
                    let next_ch = raw[j + 1..].chars().next().expect("j + 1 < n");
                    j += 1 + next_ch.len_utf8();
                    j_u16 += 1 + next_ch.len_utf16() as u32;
                } else {
                    j += 1;
                    j_u16 += 1;
                }
                continue;
            }
            if b == b'|' {
                break;
            }
            let ch = raw[j..].chars().next().expect("j < n");
            j += ch.len_utf8();
            j_u16 += ch.len_utf16() as u32;
        }
        if j >= n || bytes[j] != b'|' {
            return ComposedSymbolSegmentsResult::Err(DecodeFailure::new(
                "E-UNTERMINATED",
                "unterminated bar-quoted symbol '|'",
                bar_open_u16,
            ));
        }
        match decode_bar_symbol(&raw[bar_start..j]) {
            DecodeResult::Ok { value, .. } => {
                segments.push(SymbolSegment {
                    text: value,
                    quoted: true,
                });
            }
            DecodeResult::Err(f) => return ComposedSymbolSegmentsResult::Err(f),
        }
        i = j + 1;
        u16_pos = j_u16 + 1;
        plain_start = i;
    }

    if plain_start < n {
        segments.push(SymbolSegment {
            text: raw[plain_start..n].to_string(),
            quoted: false,
        });
    }

    ComposedSymbolSegmentsResult::Ok { ok: true, segments }
}

/// Convenience wrapper decoding a possibly-composed `|...|` symbol into one string.
pub fn decode_composed_symbol(raw: &str) -> DecodeResult {
    match decode_composed_symbol_segments(raw) {
        ComposedSymbolSegmentsResult::Ok { segments, .. } => {
            let mut out = String::new();
            for seg in segments {
                out.push_str(&seg.text);
            }
            DecodeResult::ok(out)
        }
        ComposedSymbolSegmentsResult::Err(f) => DecodeResult::Err(f),
    }
}

/// Matches `/^(?:[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?|[+-]?\d+\/\d+|[+-]?(?:inf|nan)\.0)$/i`
/// without pulling the `regex` crate into Wasm.
fn is_plain_number_lookalike(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    if bytes[i] == b'+' || bytes[i] == b'-' {
        i += 1;
    }
    let rest = &bytes[i..];
    if rest.is_empty() {
        return false;
    }
    // [+-]?(?:inf|nan)\.0
    if rest.len() == 5
        && (rest[0..3].eq_ignore_ascii_case(b"inf") || rest[0..3].eq_ignore_ascii_case(b"nan"))
        && rest[3] == b'.'
        && rest[4] == b'0'
    {
        return true;
    }
    // Check rational [+-]?\d+/\d+
    let mut j = i;
    while j < bytes.len() && bytes[j].is_ascii_digit() {
        j += 1;
    }
    if j > i && j < bytes.len() && bytes[j] == b'/' {
        let denom_start = j + 1;
        let mut k = denom_start;
        while k < bytes.len() && bytes[k].is_ascii_digit() {
            k += 1;
        }
        return k > denom_start && k == bytes.len();
    }
    // Decimal / scientific: (?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?
    let mut p = i;
    let has_int_digits = p < bytes.len() && bytes[p].is_ascii_digit();
    while p < bytes.len() && bytes[p].is_ascii_digit() {
        p += 1;
    }
    let mut has_frac_digits = false;
    if p < bytes.len() && bytes[p] == b'.' {
        p += 1;
        let frac_start = p;
        while p < bytes.len() && bytes[p].is_ascii_digit() {
            p += 1;
        }
        has_frac_digits = p > frac_start;
    }
    if !has_int_digits && !has_frac_digits {
        return false;
    }
    if p < bytes.len() && (bytes[p] == b'e' || bytes[p] == b'E') {
        p += 1;
        if p < bytes.len() && (bytes[p] == b'+' || bytes[p] == b'-') {
            p += 1;
        }
        let exp_start = p;
        while p < bytes.len() && bytes[p].is_ascii_digit() {
            p += 1;
        }
        if p == exp_start {
            return false;
        }
    }
    p == bytes.len()
}

fn is_delim_or_special_ascii(b: u8) -> bool {
    matches!(
        b,
        9 | 10 | 11 | 12 | 13 | 32 | b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'"' | b';' | b'|' | b'\\' | b',' | b'`' | b'\'' | b'#'
    )
}

/// True if printing `name` unquoted could fail to re-read as the exact same symbol.
pub fn needs_bar_quoting(name: &str) -> bool {
    if name.is_empty() || name == "." {
        return true;
    }
    for ch in name.chars() {
        let cp = ch as u32;
        if cp < 128 {
            let b = cp as u8;
            if b < 32 || b == 127 || is_delim_or_special_ascii(b) {
                return true;
            }
        } else if ch.is_whitespace() {
            return true;
        }
    }
    if name.starts_with(':') && name.len() > 1 {
        return false;
    }
    is_plain_number_lookalike(name)
}

/// Escape a symbol's characters for `|...|` representation (R7RS §7.1.1).
pub fn escape_bar_content(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '|' => out.push_str(r"\|"),
            '\\' => out.push_str(r"\\"),
            '\u{0007}' => out.push_str(r"\a"),
            '\u{0008}' => out.push_str(r"\b"),
            '\t' => out.push_str(r"\t"),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            c if (c as u32) < 32 || (c as u32) == 127 => {
                out.push_str(&format!("\\x{:x};", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Format `name` in R7RS external syntax so `parse(format_bar_symbol(name))` recovers `name`.
pub fn format_bar_symbol(name: &str) -> String {
    if !needs_bar_quoting(name) {
        return name.to_string();
    }
    format!("|{}|", escape_bar_content(name))
}

/// Encode `value` as an R7RS §6.7 double-quoted string literal (`"..."`).
pub fn encode_scheme_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            '\u{0007}' => out.push_str(r"\a"),
            '\u{0008}' => out.push_str(r"\b"),
            '\t' => out.push_str(r"\t"),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            c if (c as u32) < 32 || (c as u32) == 127 => {
                out.push_str(&format!("\\x{:x};", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Format an unboxed float in canonical R7RS external syntax (`-0.0`, `+nan.0`, `+inf.0`, `-inf.0`),
/// matching ECMAScript `Number.prototype.toString()` scientific thresholds (`|n| >= 1e21` or `0 < |n| < 1e-6`).
pub fn format_scheme_number(n: f64) -> String {
    if n.is_nan() {
        return "+nan.0".to_string();
    }
    if n == f64::INFINITY {
        return "+inf.0".to_string();
    }
    if n == f64::NEG_INFINITY {
        return "-inf.0".to_string();
    }
    if n == 0.0 {
        return if n.is_sign_negative() {
            "-0.0".to_string()
        } else {
            "0".to_string()
        };
    }
    let abs = n.abs();
    if !(1e-6..1e21).contains(&abs) {
        let raw = format!("{n:e}");
        if let Some((mantissa, exp)) = raw.split_once('e') {
            return if exp.starts_with('-') {
                format!("{mantissa}e{exp}")
            } else {
                format!("{mantissa}e+{exp}")
            };
        }
        return raw;
    }
    n.to_string()
}

/// Format a single character value in R7RS character-literal syntax (`#\space`, `#\x1`, `#\a`).
pub fn format_char_literal(ch: &str) -> String {
    match ch {
        "\u{0007}" => r"#\alarm".to_string(),
        "\u{0008}" => r"#\backspace".to_string(),
        "\u{007F}" => r"#\delete".to_string(),
        "\u{001B}" => r"#\escape".to_string(),
        "\n" => r"#\newline".to_string(),
        "\0" => r"#\null".to_string(),
        "\r" => r"#\return".to_string(),
        " " => r"#\space".to_string(),
        "\t" => r"#\tab".to_string(),
        other => {
            let mut chars = other.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                let cp = c as u32;
                if cp < 32 || cp == 127 {
                    return format!(r"#\x{cp:x}");
                }
            }
            format!(r"#\{other}")
        }
    }
}
