use crate::errors::{Span, SyntaxDiagnostic};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dialect {
    Scheme,
    Sweet,
    Sugarcoat,
}

pub struct TokenFlags;

impl TokenFlags {
    pub const NONE: u32 = 0;
    pub const ADJACENT_TO_PREV: u32 = 1;
    pub const UNTERMINATED: u32 = 1 << 1;
    pub const HAS_BAR_ESCAPE: u32 = 1 << 2;
    pub const HAS_BACKSLASH_ESCAPE: u32 = 1 << 3;
    pub const CASE_FOLDED: u32 = 1 << 4;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TokenKind {
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    VectorOpen,
    BytevectorOpen,
    Quote,
    Quasiquote,
    Unquote,
    UnquoteSplicing,
    DatumComment,
    DatumLabelDef,
    DatumLabelRef,
    Dot,
    String,
    Char,
    Bool,
    SpecialLit,
    Directive,
    Keyword,
    Symbol,
    Whitespace,
    LineComment,
    BlockComment,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UnterminatedKind {
    String,
    BlockComment,
    BarSymbol,
    Char,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    pub raw: String,
    pub flags: u32,
    #[serde(skip_serializing_if = "Option::is_none", rename = "errorCode")]
    pub error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "errorMessage")]
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LexOptions {
    #[serde(default)]
    pub dialect: Option<Dialect>,
    #[serde(default)]
    pub tolerant: bool,
    #[serde(default)]
    pub strict: bool,
    #[serde(default, rename = "attachTrivia")]
    pub attach_trivia: bool,
    #[serde(default, rename = "flatStream")]
    pub flat_stream: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LexResult {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<SyntaxDiagnostic>,
    #[serde(rename = "openDelims")]
    pub open_delims: Vec<String>,
    #[serde(rename = "unterminatedKind")]
    pub unterminated_kind: Option<UnterminatedKind>,
    #[serde(rename = "trailingBackslashInString")]
    pub trailing_backslash_in_string: bool,
    #[serde(rename = "unclosedBlockCommentDepth")]
    pub unclosed_block_comment_depth: u32,
}

/// Token metadata without allocating a per-token `raw: String` copy of the source slice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenSpan {
    pub kind: TokenKind,
    pub span: Span,
    pub flags: u32,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

/// Result of [`lex_scheme_spans`], matching [`LexResult`] without allocating `Token.raw`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LexSpansResult {
    pub tokens: Vec<TokenSpan>,
    pub diagnostics: Vec<SyntaxDiagnostic>,
    pub open_delims: Vec<String>,
    pub unterminated_kind: Option<UnterminatedKind>,
    pub trailing_backslash_in_string: bool,
    pub unclosed_block_comment_depth: u32,
}

fn is_unicode_ws(cp: u32) -> bool {
    matches!(
        cp,
        0x0085
            | 0x00A0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
            | 0xFEFF
    )
}

pub fn is_whitespace_char(ch: char) -> bool {
    let cp = ch as u32;
    if cp < 128 {
        matches!(cp as u8, 9 | 10 | 11 | 12 | 13 | 32)
    } else {
        is_unicode_ws(cp)
    }
}

pub fn is_delimiter_char(ch: char) -> bool {
    let cp = ch as u32;
    if cp < 128 {
        matches!(
            cp as u8,
            9 | 10 | 11 | 12 | 13 | 32 | b'(' | b')' | b'[' | b']' | b'{' | b'}' | b'"' | b';' | b',' | b'\'' | b'`'
        )
    } else {
        is_unicode_ws(cp)
    }
}

fn is_simple_open(kind: TokenKind) -> Option<&'static str> {
    match kind {
        TokenKind::LParen => Some("("),
        TokenKind::LBracket => Some("["),
        TokenKind::LBrace => Some("{"),
        TokenKind::VectorOpen => Some("#("),
        TokenKind::BytevectorOpen => Some("#u8("),
        _ => None,
    }
}

fn matching_open_for(kind: TokenKind) -> Option<&'static str> {
    match kind {
        TokenKind::RParen => Some("("),
        TokenKind::RBracket => Some("["),
        TokenKind::RBrace => Some("{"),
        _ => None,
    }
}

fn closes_paren_family(top: &str) -> bool {
    top == "(" || top == "#(" || top == "#u8("
}

/// UTF-8 cursor maintaining exact UTF-16 code-unit offsets for lossless JS span parity.
#[derive(Clone, Copy)]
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

    fn peek(&self) -> Option<char> {
        self.src[self.byte..].chars().next()
    }

    fn peek_at_byte(&self, offset_bytes: usize) -> Option<char> {
        let pos = self.byte + offset_bytes;
        if pos >= self.src.len() {
            None
        } else {
            self.src[pos..].chars().next()
        }
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.byte += ch.len_utf8();
        self.u16_pos += ch.len_utf16() as u32;
        Some(ch)
    }

    fn bump_ascii(&mut self, count: usize) {
        self.byte += count;
        self.u16_pos += count as u32;
    }

    fn rest(&self) -> &'a str {
        &self.src[self.byte..]
    }
}

struct ScanAtomResult {
    end_byte: usize,
    end_u16: u32,
    flags: u32,
    unterminated_bar: bool,
}

fn scan_composed_atom(mut cur: Cursor<'_>) -> ScanAtomResult {
    let mut flags = TokenFlags::NONE;
    while let Some(ch) = cur.peek() {
        if ch == '|' {
            flags |= TokenFlags::HAS_BAR_ESCAPE;
            cur.bump_ascii(1);
            let mut closed = false;
            while let Some(bc) = cur.peek() {
                if bc == '\\' {
                    flags |= TokenFlags::HAS_BACKSLASH_ESCAPE;
                    cur.bump_ascii(1);
                    cur.bump();
                    continue;
                }
                if bc == '|' {
                    cur.bump_ascii(1);
                    closed = true;
                    break;
                }
                cur.bump();
            }
            if !closed {
                return ScanAtomResult {
                    end_byte: cur.byte,
                    end_u16: cur.u16_pos,
                    flags: flags | TokenFlags::UNTERMINATED,
                    unterminated_bar: true,
                };
            }
            continue;
        }
        if is_delimiter_char(ch) {
            break;
        }
        cur.bump();
    }
    ScanAtomResult {
        end_byte: cur.byte,
        end_u16: cur.u16_pos,
        flags,
        unterminated_bar: false,
    }
}

struct ScanStringResult {
    end_byte: usize,
    end_u16: u32,
    flags: u32,
    closed: bool,
    trailing_backslash: bool,
}

fn scan_string(mut cur: Cursor<'_>) -> ScanStringResult {
    cur.bump_ascii(1); // opening `"`
    let mut flags = TokenFlags::NONE;
    while let Some(ch) = cur.peek() {
        if ch == '\\' {
            flags |= TokenFlags::HAS_BACKSLASH_ESCAPE;
            cur.bump_ascii(1);
            if cur.is_eof() {
                return ScanStringResult {
                    end_byte: cur.byte,
                    end_u16: cur.u16_pos,
                    flags: flags | TokenFlags::UNTERMINATED,
                    closed: false,
                    trailing_backslash: true,
                };
            }
            cur.bump();
            continue;
        }
        if ch == '"' {
            cur.bump_ascii(1);
            return ScanStringResult {
                end_byte: cur.byte,
                end_u16: cur.u16_pos,
                flags,
                closed: true,
                trailing_backslash: false,
            };
        }
        cur.bump();
    }
    ScanStringResult {
        end_byte: cur.byte,
        end_u16: cur.u16_pos,
        flags: flags | TokenFlags::UNTERMINATED,
        closed: false,
        trailing_backslash: false,
    }
}

fn scan_block_comment(mut cur: Cursor<'_>) -> (usize, u32, u32) {
    cur.bump_ascii(2); // `#|`
    let mut depth = 1u32;
    while !cur.is_eof() && depth > 0 {
        let rest = cur.rest();
        if rest.starts_with("#|") {
            depth += 1;
            cur.bump_ascii(2);
            continue;
        }
        if rest.starts_with("|#") {
            depth -= 1;
            cur.bump_ascii(2);
            continue;
        }
        cur.bump();
    }
    (cur.byte, cur.u16_pos, depth)
}

fn is_numeric_prefix_letter(b: u8) -> bool {
    matches!(b.to_ascii_lowercase(), b'b' | b'o' | b'd' | b'x' | b'e' | b'i')
}

fn is_numeric_hash_atom(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() <= 2 || bytes[0] != b'#' {
        return false;
    }
    let c1 = bytes[1];
    // `#x` / `#X` followed by hex/invalid digits (#XZZZ -> parser raises E-NUMERIC-CONSTANT)
    if (c1 == b'x' || c1 == b'X')
        && bytes[2..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.' | b'/'))
    {
        return true;
    }
    if !is_numeric_prefix_letter(c1) {
        return false;
    }
    let mut idx = 2;
    if idx + 1 < bytes.len() && bytes[idx] == b'#' && is_numeric_prefix_letter(bytes[idx + 1]) {
        idx += 2;
        if idx >= bytes.len() {
            return false;
        }
    }
    if idx < bytes.len() {
        let b = bytes[idx];
        // Also accept `#e#x...` / `#i#x...` with hex letters
        if idx >= 4 && (bytes[3] == b'x' || bytes[3] == b'X') {
            return bytes[idx..]
                .iter()
                .all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'-' | b'.' | b'/'));
        }
        return b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'#');
    }
    false
}

struct HashLexStep {
    kind: TokenKind,
    end_byte: usize,
    end_u16: u32,
    flags: u32,
    fold_case: Option<bool>,
    error_code: Option<&'static str>,
    error_message: Option<String>,
    unterminated: Option<UnterminatedKind>,
    unclosed_block_depth: u32,
}

impl HashLexStep {
    fn simple(kind: TokenKind, end_byte: usize, end_u16: u32, flags: u32) -> Self {
        Self {
            kind,
            end_byte,
            end_u16,
            flags,
            fold_case: None,
            error_code: None,
            error_message: None,
            unterminated: None,
            unclosed_block_depth: 0,
        }
    }

    fn invalid(
        end_byte: usize,
        end_u16: u32,
        flags: u32,
        code: &'static str,
        msg: impl Into<String>,
    ) -> Self {
        Self {
            kind: TokenKind::Invalid,
            end_byte,
            end_u16,
            flags,
            fold_case: None,
            error_code: Some(code),
            error_message: Some(msg.into()),
            unterminated: None,
            unclosed_block_depth: 0,
        }
    }
}

fn lex_hash_punct(cur: Cursor<'_>, c1: char, strict: bool) -> Option<HashLexStep> {
    let i = cur.byte;
    let u = cur.u16_pos;
    match c1 {
        '(' => Some(HashLexStep::simple(TokenKind::VectorOpen, i + 2, u + 2, TokenFlags::NONE)),
        '|' => {
            let (end_byte, end_u16, depth) = scan_block_comment(cur);
            if depth > 0 {
                Some(HashLexStep {
                    kind: TokenKind::BlockComment,
                    end_byte,
                    end_u16,
                    flags: TokenFlags::UNTERMINATED,
                    fold_case: None,
                    error_code: Some("E-UNTERMINATED"),
                    error_message: Some("unterminated block comment '#|'".to_string()),
                    unterminated: Some(UnterminatedKind::BlockComment),
                    unclosed_block_depth: depth,
                })
            } else {
                Some(HashLexStep::simple(TokenKind::BlockComment, end_byte, end_u16, TokenFlags::NONE))
            }
        }
        ';' => Some(HashLexStep::simple(TokenKind::DatumComment, i + 2, u + 2, TokenFlags::NONE)),
        '_' => Some(HashLexStep {
            kind: TokenKind::DatumComment,
            end_byte: i + 2,
            end_u16: u + 2,
            flags: TokenFlags::NONE,
            fold_case: None,
            error_code: if strict { Some("E-STRICT-CLOJURE-DISCARD") } else { None },
            error_message: if strict {
                Some("`#_' is Clojure's datum discard comment; strict R7RS spells it `#;'.".to_string())
            } else {
                None
            },
            unterminated: None,
            unclosed_block_depth: 0,
        }),
        '{' => Some(HashLexStep::invalid(
            i + 2,
            u + 2,
            TokenFlags::NONE,
            "E-READER-SET-LITERAL",
            "`#{...}' (Clojure set) is not supported — use (delete-duplicates (list 1 2)) with (member x xs), or a dict {:a #t :b #t} with (@? d :a).",
        )),
        '"' => Some(HashLexStep::invalid(
            i + 2,
            u + 2,
            TokenFlags::NONE,
            "E-READER-REGEX-LITERAL",
            "Reader regex literals (#\"...\" / #rx\"...\" / #px\"...\") are not supported — use string-contains, string-prefix?, string-split, string-replace, or char predicates with string-index.",
        )),
        '\'' => Some(HashLexStep::invalid(
            i + 2,
            u + 2,
            TokenFlags::NONE,
            "E-READER-SHARP-QUOTE",
            "`#'fn' is not used in Arrival — this is a Lisp-1; reference functions directly by name: (map car xs), not #'car.",
        )),
        _ => None,
    }
}

fn lex_hash_char(mut cur: Cursor<'_>) -> HashLexStep {
    cur.bump_ascii(2); // `#\`
    let Some(ch) = cur.bump() else {
        return HashLexStep {
            kind: TokenKind::Invalid,
            end_byte: cur.byte,
            end_u16: cur.u16_pos,
            flags: TokenFlags::UNTERMINATED,
            fold_case: None,
            error_code: Some("E-UNTERMINATED"),
            error_message: Some(r"unterminated character literal '#\'".to_string()),
            unterminated: Some(UnterminatedKind::Char),
            unclosed_block_depth: 0,
        };
    };
    if ch.is_ascii_alphabetic() {
        while let Some(next) = cur.peek() {
            if is_delimiter_char(next) {
                break;
            }
            cur.bump();
        }
    }
    HashLexStep::simple(TokenKind::Char, cur.byte, cur.u16_pos, TokenFlags::NONE)
}

fn lex_hash_directive_or_label(cur: Cursor<'_>, c1: char) -> Option<HashLexStep> {
    let i = cur.byte;
    if c1 == '!' {
        let mut after_bang = cur;
        after_bang.bump_ascii(2);
        let atom = scan_composed_atom(after_bang);
        let raw = &cur.src[i..atom.end_byte];
        if atom.unterminated_bar {
            return Some(HashLexStep {
                kind: TokenKind::Invalid,
                end_byte: atom.end_byte,
                end_u16: atom.end_u16,
                flags: atom.flags,
                fold_case: None,
                error_code: Some("E-UNTERMINATED"),
                error_message: Some("unterminated bar-quoted symbol '|'".to_string()),
                unterminated: Some(UnterminatedKind::BarSymbol),
                unclosed_block_depth: 0,
            });
        }
        if raw.eq_ignore_ascii_case("#!fold-case") {
            return Some(HashLexStep {
                kind: TokenKind::Directive,
                end_byte: atom.end_byte,
                end_u16: atom.end_u16,
                flags: atom.flags,
                fold_case: Some(true),
                error_code: None,
                error_message: None,
                unterminated: None,
                unclosed_block_depth: 0,
            });
        }
        if raw.eq_ignore_ascii_case("#!no-fold-case") {
            return Some(HashLexStep {
                kind: TokenKind::Directive,
                end_byte: atom.end_byte,
                end_u16: atom.end_u16,
                flags: atom.flags,
                fold_case: Some(false),
                error_code: None,
                error_message: None,
                unterminated: None,
                unclosed_block_depth: 0,
            });
        }
        return Some(HashLexStep::invalid(
            atom.end_byte,
            atom.end_u16,
            atom.flags,
            "E-READER-UNKNOWN-SHARP",
            format!("Unknown '#!' directive '{raw}' — expected '#!fold-case' or '#!no-fold-case'."),
        ));
    }

    if c1.is_ascii_digit() {
        let mut scan = cur;
        scan.bump_ascii(1); // `#`
        while let Some(d) = scan.peek() {
            if d.is_ascii_digit() {
                scan.bump_ascii(1);
            } else {
                break;
            }
        }
        if scan.peek() == Some('=') {
            scan.bump_ascii(1);
            return Some(HashLexStep::simple(
                TokenKind::DatumLabelDef,
                scan.byte,
                scan.u16_pos,
                TokenFlags::NONE,
            ));
        }
        if scan.peek() == Some('#') {
            scan.bump_ascii(1);
            return Some(HashLexStep::simple(
                TokenKind::DatumLabelRef,
                scan.byte,
                scan.u16_pos,
                TokenFlags::NONE,
            ));
        }
        let rest = scan_composed_atom(scan);
        return Some(HashLexStep {
            kind: TokenKind::Invalid,
            end_byte: rest.end_byte,
            end_u16: rest.end_u16,
            flags: rest.flags,
            fold_case: None,
            error_code: Some(if rest.unterminated_bar {
                "E-UNTERMINATED"
            } else {
                "E-LEXER-INVALID-TOKEN"
            }),
            error_message: Some(if rest.unterminated_bar {
                "unterminated bar-quoted symbol '|'".to_string()
            } else {
                format!("invalid datum label or '#' token '{}'", &cur.src[i..rest.end_byte])
            }),
            unterminated: if rest.unterminated_bar {
                Some(UnterminatedKind::BarSymbol)
            } else {
                None
            },
            unclosed_block_depth: 0,
        });
    }

    None
}

fn lex_hash_word(cur: Cursor<'_>, c1: Option<char>, fold_case: bool, strict: bool) -> HashLexStep {
    let i = cur.byte;
    let u = cur.u16_pos;
    let Some(c1) = c1 else {
        return HashLexStep::invalid(
            i + 1,
            u + 1,
            TokenFlags::NONE,
            "E-COMMENT-STYLE-FOREIGN",
            "Bare '#' is not a Scheme comment starter — use ';' for line comments, '#| ... |#' for block comments, or '#;datum' to discard one form.",
        );
    };
    if is_delimiter_char(c1) {
        return HashLexStep::invalid(
            i + 1,
            u + 1,
            TokenFlags::NONE,
            "E-COMMENT-STYLE-FOREIGN",
            "Bare '#' is not a Scheme comment starter — use ';' for line comments, '#| ... |#' for block comments, or '#;datum' to discard one form.",
        );
    }

    if c1 == ':' {
        let c2 = cur.peek_at_byte(2);
        if c2.is_none_or(is_delimiter_char) {
            return HashLexStep::invalid(
                i + 2,
                u + 2,
                TokenFlags::NONE,
                "E-READER-BARE-HASH-COLON",
                "Bare '#:' is not a valid keyword — attach the name without a space: :key (preferred) or #:key.",
            );
        }
        let mut after = cur;
        after.bump_ascii(2);
        let atom = scan_composed_atom(after);
        if atom.unterminated_bar {
            return HashLexStep {
                kind: TokenKind::Invalid,
                end_byte: atom.end_byte,
                end_u16: atom.end_u16,
                flags: atom.flags,
                fold_case: None,
                error_code: Some("E-UNTERMINATED"),
                error_message: Some("unterminated bar-quoted symbol '|'".to_string()),
                unterminated: Some(UnterminatedKind::BarSymbol),
                unclosed_block_depth: 0,
            };
        }
        if c2 == Some(':') {
            return HashLexStep::invalid(
                atom.end_byte,
                atom.end_u16,
                atom.flags,
                "E-READER-UNKNOWN-SHARP",
                format!(
                    "Invalid keyword '{}' — write :key or #:key (single colon).",
                    &cur.src[i..atom.end_byte]
                ),
            );
        }
        return HashLexStep::simple(TokenKind::Keyword, atom.end_byte, atom.end_u16, atom.flags);
    }

    let rest = cur.rest();
    if (c1 == 'u' || (fold_case && c1 == 'U'))
        && rest.len() >= 4
        && rest[..4].eq_ignore_ascii_case("#u8(")
    {
        return HashLexStep::simple(TokenKind::BytevectorOpen, i + 4, u + 4, TokenFlags::NONE);
    }
    if (c1 == 'c' || c1 == 'C') && cur.peek_at_byte(2) == Some('(') {
        return HashLexStep::invalid(
            i + 3,
            u + 3,
            TokenFlags::NONE,
            "E-COMPLEX-UNSUPPORTED",
            "Complex number literals (#c(...)) are not supported in Arrival's sandbox.",
        );
    }
    if (c1 == 'p' || c1 == 'P') && cur.peek_at_byte(2) == Some('"') {
        return HashLexStep::invalid(
            i + 3,
            u + 3,
            TokenFlags::NONE,
            "E-READER-PATHNAME-LITERAL",
            r#"`#p"..."' pathnames are not supported — pass paths as plain strings "..."."#,
        );
    }
    if rest.starts_with("#rx\"") || rest.starts_with("#px\"") {
        return HashLexStep::invalid(
            i + 4,
            u + 4,
            TokenFlags::NONE,
            "E-READER-REGEX-LITERAL",
            "Reader regex literals (#\"...\" / #rx\"...\" / #px\"...\") are not supported — use string-contains, string-prefix?, string-split, string-replace, or char predicates with string-index.",
        );
    }

    let mut after_hash = cur;
    after_hash.bump_ascii(1);
    let atom = scan_composed_atom(after_hash);
    if atom.unterminated_bar {
        return HashLexStep {
            kind: TokenKind::Invalid,
            end_byte: atom.end_byte,
            end_u16: atom.end_u16,
            flags: atom.flags,
            fold_case: None,
            error_code: Some("E-UNTERMINATED"),
            error_message: Some("unterminated bar-quoted symbol '|'".to_string()),
            unterminated: Some(UnterminatedKind::BarSymbol),
            unclosed_block_depth: 0,
        };
    }

    let raw = &cur.src[i..atom.end_byte];
    let is_folded_eq = |target: &str| {
        if fold_case {
            raw.eq_ignore_ascii_case(target)
        } else {
            raw == target
        }
    };
    if is_folded_eq("#t") || is_folded_eq("#f") || is_folded_eq("#true") || is_folded_eq("#false") {
        return HashLexStep::simple(TokenKind::Bool, atom.end_byte, atom.end_u16, atom.flags);
    }
    if is_folded_eq("#null") || is_folded_eq("#void") || is_folded_eq("#attachment") {
        if strict && (is_folded_eq("#null") || is_folded_eq("#void")) {
            return HashLexStep {
                kind: TokenKind::SpecialLit,
                end_byte: atom.end_byte,
                end_u16: atom.end_u16,
                flags: atom.flags,
                fold_case: None,
                error_code: Some("E-STRICT-SPECIAL-LIT"),
                error_message: Some(format!(
                    "'{raw}' is an arrival non-R7RS extension; use '() (empty list) or omit trailing return in strict R7RS."
                )),
                unterminated: None,
                unclosed_block_depth: 0,
            };
        }
        return HashLexStep::simple(TokenKind::SpecialLit, atom.end_byte, atom.end_u16, atom.flags);
    }
    if is_numeric_hash_atom(raw) {
        return HashLexStep::simple(TokenKind::Symbol, atom.end_byte, atom.end_u16, atom.flags);
    }
    if matches!(raw, "#hash" | "#hasheq" | "#hasheqv" | "#hashequal") {
        return HashLexStep::invalid(
            atom.end_byte,
            atom.end_u16,
            atom.flags,
            "E-READER-HASH-LITERAL",
            "Racket `#hash(...)' literals are not supported — use {:a 1 :b 2}, (dict :a 1), or (alist->dict '((a . 1))).",
        );
    }
    if raw == "#lang" {
        return HashLexStep::invalid(
            atom.end_byte,
            atom.end_u16,
            atom.flags,
            "E-READER-LANG-DIRECTIVE",
            "`#lang' directives are not used — remove the #lang line; Arrival libraries are preloaded in the sandbox environment.",
        );
    }

    HashLexStep::invalid(
        atom.end_byte,
        atom.end_u16,
        atom.flags,
        "E-READER-UNKNOWN-SHARP",
        format!(
            r"Unknown '#' reader form '{raw}' — valid '#' forms in Arrival are #t, #f, #true, #false, #(...), #u8(...), #\char, #|...|#, #;, #n=/#n#, #!fold-case, #e/#i/#b/#o/#d/#x numbers, and #:keyword."
        ),
    )
}

fn lex_hash(cur: Cursor<'_>, fold_case: bool, strict: bool) -> HashLexStep {
    let c1 = cur.peek_at_byte(1);
    if let Some(ch) = c1 {
        if let Some(punct) = lex_hash_punct(cur, ch, strict) {
            return punct;
        }
        if ch == '\\' {
            return lex_hash_char(cur);
        }
        if let Some(dl) = lex_hash_directive_or_label(cur, ch) {
            return dl;
        }
    }
    lex_hash_word(cur, c1, fold_case, strict)
}

trait TokenSink {
    fn push_tok(
        &mut self,
        src: &str,
        kind: TokenKind,
        start_b: usize,
        end_b: usize,
        start_u16: u32,
        end_u16: u32,
        flags: u32,
        error_code: Option<&str>,
        error_message: Option<String>,
    );
}

impl TokenSink for Vec<Token> {
    #[inline]
    fn push_tok(
        &mut self,
        src: &str,
        kind: TokenKind,
        start_b: usize,
        end_b: usize,
        start_u16: u32,
        end_u16: u32,
        flags: u32,
        error_code: Option<&str>,
        error_message: Option<String>,
    ) {
        self.push(Token {
            kind,
            span: [start_u16, end_u16],
            raw: src[start_b..end_b].to_string(),
            flags,
            error_code: error_code.map(str::to_string),
            error_message,
        });
    }
}

impl TokenSink for Vec<TokenSpan> {
    #[inline]
    fn push_tok(
        &mut self,
        _src: &str,
        kind: TokenKind,
        _start_b: usize,
        _end_b: usize,
        start_u16: u32,
        end_u16: u32,
        flags: u32,
        error_code: Option<&str>,
        error_message: Option<String>,
    ) {
        self.push(TokenSpan {
            kind,
            span: [start_u16, end_u16],
            flags,
            error_code: error_code.map(str::to_string),
            error_message,
        });
    }
}

struct DiscardSink;

impl TokenSink for DiscardSink {
    #[inline]
    fn push_tok(
        &mut self,
        _src: &str,
        _kind: TokenKind,
        _start_b: usize,
        _end_b: usize,
        _start_u16: u32,
        _end_u16: u32,
        _flags: u32,
        _error_code: Option<&str>,
        _error_message: Option<String>,
    ) {
    }
}

struct LexerState<'a, S: TokenSink> {
    src: &'a str,
    tokens: S,
    diagnostics: Vec<SyntaxDiagnostic>,
    open_delims: Vec<String>,
    fold_case: bool,
    prev_sig_kind: Option<TokenKind>,
    prev_sig_end: Option<u32>,
    unterminated_kind: Option<UnterminatedKind>,
    trailing_backslash_in_string: bool,
    unclosed_block_comment_depth: u32,
}

impl<'a, S: TokenSink> LexerState<'a, S> {
    fn push_sig(
        &mut self,
        kind: TokenKind,
        start_b: usize,
        end_b: usize,
        start_u16: u32,
        end_u16: u32,
        base_flags: u32,
        error_code: Option<&str>,
        error_message: Option<String>,
    ) {
        let mut flags = base_flags;
        if self.prev_sig_end == Some(start_u16) {
            flags |= TokenFlags::ADJACENT_TO_PREV;
        }
        if self.fold_case {
            flags |= TokenFlags::CASE_FOLDED;
        }
        self.tokens.push_tok(
            self.src,
            kind,
            start_b,
            end_b,
            start_u16,
            end_u16,
            flags,
            error_code,
            error_message,
        );
        self.prev_sig_kind = Some(kind);
        self.prev_sig_end = Some(end_u16);
        if let Some(opened) = is_simple_open(kind) {
            self.open_delims.push(opened.to_string());
        } else if let Some(match_open) = matching_open_for(kind) {
            if let Some(top) = self.open_delims.last() {
                let matches = if match_open == "(" {
                    closes_paren_family(top)
                } else {
                    top == match_open
                };
                if matches {
                    self.open_delims.pop();
                }
            }
        }
    }
}

fn lex_scheme_into<'a, S: TokenSink>(src: &'a str, opts: &LexOptions, tokens: S) -> LexerState<'a, S> {
    let include_trivia = opts.attach_trivia || opts.flat_stream;
    let strict = opts.strict;
    let mut state = LexerState {
        src,
        tokens,
        diagnostics: Vec::new(),
        open_delims: Vec::new(),
        fold_case: false,
        prev_sig_kind: None,
        prev_sig_end: None,
        unterminated_kind: None,
        trailing_backslash_in_string: false,
        unclosed_block_comment_depth: 0,
    };

    let mut cur = Cursor::new(src);
    while let Some(ch) = cur.peek() {
        let start_b = cur.byte;
        let start_u16 = cur.u16_pos;

        if is_whitespace_char(ch) {
            cur.bump();
            while let Some(next) = cur.peek() {
                if is_whitespace_char(next) {
                    cur.bump();
                } else {
                    break;
                }
            }
            if include_trivia {
                state.tokens.push_tok(
                    src,
                    TokenKind::Whitespace,
                    start_b,
                    cur.byte,
                    start_u16,
                    cur.u16_pos,
                    TokenFlags::NONE,
                    None,
                    None,
                );
            }
            continue;
        }

        if ch == ';' {
            cur.bump_ascii(1);
            while let Some(c) = cur.peek() {
                if c == '\n' || c == '\r' {
                    break;
                }
                cur.bump();
            }
            if include_trivia {
                state.tokens.push_tok(
                    src,
                    TokenKind::LineComment,
                    start_b,
                    cur.byte,
                    start_u16,
                    cur.u16_pos,
                    TokenFlags::NONE,
                    None,
                    None,
                );
            }
            continue;
        }

        if ch == '"' {
            let s = scan_string(cur);
            if !s.closed {
                state.unterminated_kind = Some(UnterminatedKind::String);
                state.trailing_backslash_in_string = s.trailing_backslash;
                state.diagnostics.push(SyntaxDiagnostic {
                    code: "E-UNTERMINATED".to_string(),
                    message: "unterminated string literal '\"'".to_string(),
                    span: [start_u16, s.end_u16],
                    unterminated: Some(true),
                    hint: None,
                });
            }
            state.push_sig(
                TokenKind::String,
                start_b,
                s.end_byte,
                start_u16,
                s.end_u16,
                s.flags,
                None,
                None,
            );
            cur.byte = s.end_byte;
            cur.u16_pos = s.end_u16;
            continue;
        }

        match ch {
            '(' => {
                cur.bump_ascii(1);
                state.push_sig(TokenKind::LParen, start_b, cur.byte, start_u16, cur.u16_pos, TokenFlags::NONE, None, None);
                continue;
            }
            ')' => {
                cur.bump_ascii(1);
                state.push_sig(TokenKind::RParen, start_b, cur.byte, start_u16, cur.u16_pos, TokenFlags::NONE, None, None);
                continue;
            }
            '[' => {
                cur.bump_ascii(1);
                state.push_sig(TokenKind::LBracket, start_b, cur.byte, start_u16, cur.u16_pos, TokenFlags::NONE, None, None);
                continue;
            }
            ']' => {
                cur.bump_ascii(1);
                state.push_sig(TokenKind::RBracket, start_b, cur.byte, start_u16, cur.u16_pos, TokenFlags::NONE, None, None);
                continue;
            }
            '{' => {
                cur.bump_ascii(1);
                state.push_sig(TokenKind::LBrace, start_b, cur.byte, start_u16, cur.u16_pos, TokenFlags::NONE, None, None);
                continue;
            }
            '}' => {
                cur.bump_ascii(1);
                state.push_sig(TokenKind::RBrace, start_b, cur.byte, start_u16, cur.u16_pos, TokenFlags::NONE, None, None);
                continue;
            }
            '\'' => {
                cur.bump_ascii(1);
                state.push_sig(TokenKind::Quote, start_b, cur.byte, start_u16, cur.u16_pos, TokenFlags::NONE, None, None);
                continue;
            }
            '`' => {
                if cur.rest().starts_with("```") {
                    cur.bump_ascii(3);
                    while cur.peek() == Some('`') {
                        cur.bump_ascii(1);
                    }
                    let msg = "Markdown fences (```) are not Scheme syntax — pass raw s-expressions without surrounding code-block fences.".to_string();
                    state.diagnostics.push(SyntaxDiagnostic {
                        code: "E-MARKDOWN-CODE-FENCE".to_string(),
                        message: msg.clone(),
                        span: [start_u16, cur.u16_pos],
                        unterminated: None,
                        hint: None,
                    });
                    state.push_sig(
                        TokenKind::Invalid,
                        start_b,
                        cur.byte,
                        start_u16,
                        cur.u16_pos,
                        TokenFlags::NONE,
                        Some("E-MARKDOWN-CODE-FENCE"),
                        Some(msg),
                    );
                    continue;
                }
                cur.bump_ascii(1);
                state.push_sig(TokenKind::Quasiquote, start_b, cur.byte, start_u16, cur.u16_pos, TokenFlags::NONE, None, None);
                continue;
            }
            ',' => {
                if cur.peek_at_byte(1) == Some('@') {
                    cur.bump_ascii(2);
                    state.push_sig(
                        TokenKind::UnquoteSplicing,
                        start_b,
                        cur.byte,
                        start_u16,
                        cur.u16_pos,
                        TokenFlags::NONE,
                        None,
                        None,
                    );
                } else {
                    cur.bump_ascii(1);
                    state.push_sig(
                        TokenKind::Unquote,
                        start_b,
                        cur.byte,
                        start_u16,
                        cur.u16_pos,
                        TokenFlags::NONE,
                        None,
                        None,
                    );
                }
                continue;
            }
            '#' => {
                let step = lex_hash(cur, state.fold_case, strict);
                if let Some(fc) = step.fold_case {
                    state.fold_case = fc;
                }
                if let Some(uk) = step.unterminated {
                    state.unterminated_kind = Some(uk);
                    if step.unclosed_block_depth > 0 {
                        state.unclosed_block_comment_depth = step.unclosed_block_depth;
                    }
                }
                if let Some(code) = step.error_code {
                    state.diagnostics.push(SyntaxDiagnostic {
                        code: code.to_string(),
                        message: step
                            .error_message
                            .clone()
                            .unwrap_or_else(|| code.to_string()),
                        span: [start_u16, step.end_u16],
                        unterminated: if step.unterminated.is_some() {
                            Some(true)
                        } else {
                            None
                        },
                        hint: None,
                    });
                }
                if step.kind == TokenKind::BlockComment {
                    if include_trivia {
                        state.tokens.push_tok(
                            src,
                            TokenKind::BlockComment,
                            start_b,
                            step.end_byte,
                            start_u16,
                            step.end_u16,
                            step.flags,
                            step.error_code,
                            step.error_message,
                        );
                    }
                } else {
                    state.push_sig(
                        step.kind,
                        start_b,
                        step.end_byte,
                        start_u16,
                        step.end_u16,
                        step.flags,
                        step.error_code,
                        step.error_message,
                    );
                }
                cur.byte = step.end_byte;
                cur.u16_pos = step.end_u16;
                continue;
            }
            _ => {}
        }

        // Glued JSON `:` right after a closing string `"` directly inside `{...}`
        if ch == ':'
            && state.open_delims.last().map(String::as_str) == Some("{")
            && state.prev_sig_kind == Some(TokenKind::String)
            && state.prev_sig_end == Some(start_u16)
            && cur.peek_at_byte(1) != Some(':')
        {
            cur.bump_ascii(1);
            state.push_sig(
                TokenKind::Symbol,
                start_b,
                cur.byte,
                start_u16,
                cur.u16_pos,
                TokenFlags::NONE,
                None,
                None,
            );
            continue;
        }

        let atom = scan_composed_atom(cur);
        let raw = &src[start_b..atom.end_byte];
        if atom.unterminated_bar {
            state.unterminated_kind = Some(UnterminatedKind::BarSymbol);
            let msg = "unterminated bar-quoted symbol '|'".to_string();
            state.diagnostics.push(SyntaxDiagnostic {
                code: "E-UNTERMINATED".to_string(),
                message: msg.clone(),
                span: [start_u16, atom.end_u16],
                unterminated: Some(true),
                hint: None,
            });
            state.push_sig(
                TokenKind::Invalid,
                start_b,
                atom.end_byte,
                start_u16,
                atom.end_u16,
                atom.flags,
                Some("E-UNTERMINATED"),
                Some(msg),
            );
            cur.byte = atom.end_byte;
            cur.u16_pos = atom.end_u16;
            continue;
        }
        let kind = if raw == "." {
            TokenKind::Dot
        } else if raw.len() > 1 && raw.starts_with(':') && !raw.starts_with("::") {
            TokenKind::Keyword
        } else {
            TokenKind::Symbol
        };
        state.push_sig(
            kind,
            start_b,
            atom.end_byte,
            start_u16,
            atom.end_u16,
            atom.flags,
            None,
            None,
        );
        cur.byte = atom.end_byte;
        cur.u16_pos = atom.end_u16;
    }

    state
}

/// Single-pass DFA lexer over `src`, returning lossless spans `[start, end)` in UTF-16 code units.
pub fn lex_scheme(src: &str, opts: &LexOptions) -> LexResult {
    let state = lex_scheme_into(src, opts, Vec::with_capacity(src.len() / 5));
    LexResult {
        tokens: state.tokens,
        diagnostics: state.diagnostics,
        open_delims: state.open_delims,
        unterminated_kind: state.unterminated_kind,
        trailing_backslash_in_string: state.trailing_backslash_in_string,
        unclosed_block_comment_depth: state.unclosed_block_comment_depth,
    }
}

/// Single-pass DFA lexer returning token spans and metadata without allocating per-token `raw` strings.
pub fn lex_scheme_spans(src: &str, opts: &LexOptions) -> LexSpansResult {
    let state = lex_scheme_into(src, opts, Vec::with_capacity(src.len() / 5));
    LexSpansResult {
        tokens: state.tokens,
        diagnostics: state.diagnostics,
        open_delims: state.open_delims,
        unterminated_kind: state.unterminated_kind,
        trailing_backslash_in_string: state.trailing_backslash_in_string,
        unclosed_block_comment_depth: state.unclosed_block_comment_depth,
    }
}

fn is_atom_token_kind(kind: TokenKind) -> bool {
    matches!(
        kind,
        TokenKind::Symbol
            | TokenKind::Keyword
            | TokenKind::Dot
            | TokenKind::Bool
            | TokenKind::SpecialLit
            | TokenKind::Invalid
    )
}

pub fn token_at_offset(src: &str, offset: u32) -> Option<Token> {
    let lex = lex_scheme(
        src,
        &LexOptions {
            tolerant: true,
            ..Default::default()
        },
    );
    for tok in lex.tokens {
        if tok.span[0] <= offset && offset < tok.span[1] {
            return Some(tok);
        }
        if tok.span[1] == offset && is_atom_token_kind(tok.kind) {
            return Some(tok);
        }
    }
    None
}

pub fn trailing_atom_range(src: &str) -> Span {
    let u16_len: u32 = src.chars().map(|c| c.len_utf16() as u32).sum();
    let lex = lex_scheme(
        src,
        &LexOptions {
            tolerant: true,
            ..Default::default()
        },
    );
    let Some(last) = lex.tokens.last() else {
        return [u16_len, u16_len];
    };
    if last.span[1] != u16_len {
        return [u16_len, u16_len];
    }
    if is_atom_token_kind(last.kind) {
        return last.span;
    }
    [u16_len, u16_len]
}

fn closing_char_for_opener(open: &str) -> &'static str {
    match open {
        "[" => "]",
        "{" => "}",
        _ => ")",
    }
}

pub(crate) fn format_close_suffix(
    unterminated_kind: Option<UnterminatedKind>,
    unclosed_block_comment_depth: u32,
    trailing_backslash_in_string: bool,
    open_delims: &[String],
) -> String {
    let mut suffix = String::new();
    match unterminated_kind {
        Some(UnterminatedKind::BlockComment) => {
            let count = unclosed_block_comment_depth.max(1);
            for _ in 0..count {
                suffix.push_str("|#");
            }
        }
        Some(UnterminatedKind::String) => {
            if trailing_backslash_in_string {
                suffix.push_str(r#"\""#);
            } else {
                suffix.push('"');
            }
        }
        Some(UnterminatedKind::BarSymbol) => suffix.push('|'),
        Some(UnterminatedKind::Char) => suffix.push('a'),
        None => {}
    }
    for open in open_delims.iter().rev() {
        suffix.push_str(closing_char_for_opener(open));
    }
    suffix
}

pub fn close_suffix(src: &str) -> String {
    let state = lex_scheme_into(
        src,
        &LexOptions {
            tolerant: true,
            ..Default::default()
        },
        DiscardSink,
    );
    format_close_suffix(
        state.unterminated_kind,
        state.unclosed_block_comment_depth,
        state.trailing_backslash_in_string,
        &state.open_delims,
    )
}

pub fn balance_scheme_prefix(src: &str) -> String {
    let mut out = String::with_capacity(src.len() + 8);
    out.push_str(src);
    out.push_str(&close_suffix(src));
    out
}
