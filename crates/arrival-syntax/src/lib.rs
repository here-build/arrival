pub mod decode;
pub mod errors;
pub mod lexer;
pub mod line_index;
pub mod normalize;
pub mod parse_syntax;

pub use decode::{
    DecodeFailure, DecodeResult, SymbolSegment, decode_bar_symbol, decode_composed_symbol,
    decode_composed_symbol_segments, decode_hex_scalar, decode_scheme_string,
    decode_scheme_string_tolerant, encode_scheme_string, escape_bar_content, format_bar_symbol,
    format_char_literal, format_scheme_number, needs_bar_quoting, parse_hex_scalar_escape,
};
pub use errors::{ArrivalSyntaxError, Span, SyntaxDiagnostic};
pub use lexer::{
    Dialect, LexOptions, LexResult, LexSpansResult, Token, TokenFlags, TokenKind, TokenSpan,
    UnterminatedKind, balance_scheme_prefix, close_suffix, is_delimiter_char, is_whitespace_char,
    lex_scheme, lex_scheme_spans, token_at_offset, trailing_atom_range,
};
pub use line_index::{LineCol, LineIndex, SpanLineCols};
pub use normalize::{NormalizePolyglotOptions, flip_suffix_key, normalize_polyglot_scheme};
pub use parse_syntax::{
    AtomNode, ListNode, ListOpen, MAX_NESTING_DEPTH, Node, ParseSyntaxOptions, ParseSyntaxResult,
    TopLevelFormSlice, parse_sexprs, parse_sexprs_tolerant, parse_syntax, split_top_level_forms,
};
