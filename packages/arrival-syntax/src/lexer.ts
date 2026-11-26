import type { Span, SyntaxDiagnostic } from "./errors.js";

export type Dialect = "scheme" | "sweet" | "sugarcoat";

/** Bitmask metadata carried by every lexed {@link Token}. */
export const TokenFlags = {
  None: 0,
  /** `token.span[0] === prevSignificant.span[1]` — TIGHT adjacency (`r[:id]`, `.op{}`, `@()`). */
  AdjacentToPrev: Math.trunc(1),
  /** Unclosed string, block comment, bar symbol, or truncated `#\` at EOF in tolerant mode. */
  Unterminated: 1 << 1,
  /** Token contains `|...|` bar-quoted escape segment(s). */
  HasBarEscape: 1 << 2,
  /** Token contains `\` escape sequence(s). */
  HasBackslashEscape: 1 << 3,
  /** `#!fold-case` was active when this token was lexed. */
  CaseFolded: 1 << 4,
} as const;

export const TokenKind = {
  LParen: "LParen",
  RParen: "RParen",
  LBracket: "LBracket",
  RBracket: "RBracket",
  LBrace: "LBrace",
  RBrace: "RBrace",
  VectorOpen: "VectorOpen",
  BytevectorOpen: "BytevectorOpen",
  Quote: "Quote",
  Quasiquote: "Quasiquote",
  Unquote: "Unquote",
  UnquoteSplicing: "UnquoteSplicing",
  DatumComment: "DatumComment",
  DatumLabelDef: "DatumLabelDef",
  DatumLabelRef: "DatumLabelRef",
  Dot: "Dot",
  String: "String",
  Char: "Char",
  Bool: "Bool",
  SpecialLit: "SpecialLit",
  Directive: "Directive",
  Keyword: "Keyword",
  Symbol: "Symbol",
  Whitespace: "Whitespace",
  LineComment: "LineComment",
  BlockComment: "BlockComment",
  Invalid: "Invalid",
} as const;

export type TokenKind = (typeof TokenKind)[keyof typeof TokenKind];

export interface Token {
  readonly kind: TokenKind;
  readonly span: Span;
  readonly raw: string;
  readonly flags: number;
  readonly errorCode?: string;
  readonly errorMessage?: string;
}

export interface LexOptions {
  readonly dialect?: Dialect;
  readonly tolerant?: boolean;
  readonly strict?: boolean;
  readonly attachTrivia?: boolean;
  readonly flatStream?: boolean;
}

export interface LexResult {
  readonly tokens: readonly Token[];
  readonly diagnostics: readonly SyntaxDiagnostic[];
  readonly openDelims: readonly string[];
  readonly unterminatedKind: "string" | "block-comment" | "bar-symbol" | "char" | null;
  readonly trailingBackslashInString: boolean;
  readonly unclosedBlockCommentDepth: number;
}

// ASCII 128-entry LUT: bit 0 = whitespace, bit 1 = delimiter (ws or ()[]{};",'`)
const ASCII_WS = Math.trunc(1);
const ASCII_DELIM = 1 << 1;
const ASCII_DIGIT = 1 << 2;
const ASCII_ALPHA = 1 << 3;

const ASCII_LUT = new Uint8Array(128);
for (const cc of [9, 10, 11, 12, 13, 32]) {
  ASCII_LUT[cc] |= ASCII_WS | ASCII_DELIM;
}
for (const ch of "()[]{}\";,'`") {
  ASCII_LUT[ch.charCodeAt(0)] |= ASCII_DELIM;
}
for (let c = 48; c <= 57; c++) ASCII_LUT[c] |= ASCII_DIGIT;
for (let c = 65; c <= 90; c++) ASCII_LUT[c] |= ASCII_ALPHA;
for (let c = 97; c <= 122; c++) ASCII_LUT[c] |= ASCII_ALPHA;

function isUnicodeWs(cc: number): boolean {
  return (
    cc === 0x00_85 ||
    cc === 0x00_a0 ||
    cc === 0x16_80 ||
    (cc >= 0x20_00 && cc <= 0x20_0a) ||
    cc === 0x20_28 ||
    cc === 0x20_29 ||
    cc === 0x20_2f ||
    cc === 0x20_5f ||
    cc === 0x30_00 ||
    cc === 0xfe_ff
  );
}

/** True when UTF-16 code unit `cc` acts as whitespace. */
export function isWhitespaceCharCode(cc: number): boolean {
  if (Number.isNaN(cc)) return false;
  if (cc < 128) return (ASCII_LUT[cc]! & ASCII_WS) !== 0;
  return isUnicodeWs(cc);
}

/** True when UTF-16 code unit `cc` terminates unquoted Scheme tokens (R7RS §7.1.1 + Arrival containers/commas). */
export function isDelimiterCharCode(cc: number): boolean {
  if (Number.isNaN(cc)) return true;
  if (cc < 128) return (ASCII_LUT[cc]! & ASCII_DELIM) !== 0;
  return isUnicodeWs(cc);
}

function isAsciiDigit(cc: number): boolean {
  return cc < 128 && (ASCII_LUT[cc]! & ASCII_DIGIT) !== 0;
}

function isAsciiAlpha(cc: number): boolean {
  return cc < 128 && (ASCII_LUT[cc]! & ASCII_ALPHA) !== 0;
}

function isSimpleOpen(kind: TokenKind): string | null {
  switch (kind) {
    case TokenKind.LParen:
      return "(";
    case TokenKind.LBracket:
      return "[";
    case TokenKind.LBrace:
      return "{";
    case TokenKind.VectorOpen:
      return "#(";
    case TokenKind.BytevectorOpen:
      return "#u8(";
    default:
      return null;
  }
}

function matchingOpenFor(kind: TokenKind): string | null {
  switch (kind) {
    case TokenKind.RParen:
      return "(";
    case TokenKind.RBracket:
      return "[";
    case TokenKind.RBrace:
      return "{";
    default:
      return null;
  }
}

function closesParenFamily(top: string): boolean {
  return top === "(" || top === "#(" || top === "#u8(";
}

interface ScanAtomResult {
  readonly end: number;
  readonly flags: number;
  readonly unterminatedBar: boolean;
}

/** Scan an unquoted atom, entering `|...|` bar-quoted mode without treating `|` as a delimiter. */
function scanComposedAtom(src: string, start: number, n: number): ScanAtomResult {
  let i = start;
  let flags = TokenFlags.None;
  while (i < n) {
    const cc = src.charCodeAt(i);
    if (cc === 124 /* | */) {
      flags |= TokenFlags.HasBarEscape;
      i++;
      let closed = false;
      while (i < n) {
        const bc = src.charCodeAt(i);
        if (bc === 92 /* \ */) {
          flags |= TokenFlags.HasBackslashEscape;
          i += i + 1 < n ? 2 : 1;
          continue;
        }
        if (bc === 124 /* | */) {
          i++;
          closed = true;
          break;
        }
        i++;
      }
      if (!closed) {
        return { end: n, flags: flags | TokenFlags.Unterminated, unterminatedBar: true };
      }
      continue;
    }
    if (isDelimiterCharCode(cc)) break;
    i++;
  }
  return { end: i, flags, unterminatedBar: false };
}

function scanString(
  src: string,
  start: number,
  n: number,
): {
  readonly end: number;
  readonly flags: number;
  readonly closed: boolean;
  readonly trailingBackslash: boolean;
} {
  let i = start + 1;
  let flags = TokenFlags.None;
  while (i < n) {
    const cc = src.charCodeAt(i);
    if (cc === 92 /* \ */) {
      flags |= TokenFlags.HasBackslashEscape;
      if (i + 1 >= n) {
        return { end: n, flags: flags | TokenFlags.Unterminated, closed: false, trailingBackslash: true };
      }
      i += 2;
      continue;
    }
    if (cc === 34 /* " */) {
      return { end: i + 1, flags, closed: true, trailingBackslash: false };
    }
    i++;
  }
  return { end: n, flags: flags | TokenFlags.Unterminated, closed: false, trailingBackslash: false };
}

function scanBlockComment(
  src: string,
  start: number,
  n: number,
): {
  readonly end: number;
  readonly unclosedDepth: number;
} {
  let i = start + 2;
  let depth = 1;
  while (i < n && depth > 0) {
    const cc = src.charCodeAt(i);
    if (cc === 35 /* # */ && src.charCodeAt(i + 1) === 124 /* | */) {
      depth++;
      i += 2;
      continue;
    }
    if (cc === 124 /* | */ && src.charCodeAt(i + 1) === 35 /* # */) {
      depth--;
      i += 2;
      continue;
    }
    i++;
  }
  return { end: i, unclosedDepth: depth };
}

const PREFIXED_NUMBER_START_RE = /^#[bodxei](?:#[bodxei])?(?:[0-9+\-.#]|$)/i;
const HEX_NUMBER_CANDIDATE_RE = /^#(?:[ei])?#?x[0-9a-zA-Z+\-./]+$/i;

function isNumericHashAtom(raw: string): boolean {
  if (raw.length <= 2) return false;
  const c1 = raw.charCodeAt(1);
  // #x / #X followed by hex/invalid digits (#XZZZ -> parser raises E-NUMERIC-CONSTANT)
  if ((c1 === 120 || c1 === 88) && HEX_NUMBER_CANDIDATE_RE.test(raw)) return true;
  if (!PREFIXED_NUMBER_START_RE.test(raw)) return false;
  // Require at least one payload character beyond the 1-or-2 prefix tags.
  if (raw.charCodeAt(2) === 35 /* # */) return raw.length > 4;
  return true;
}

const SHARP_PREFIX_MESSAGES: Record<string, string> = {
  "E-READER-SET-LITERAL":
    "`#{...}' (Clojure set) is not supported — use (delete-duplicates (list 1 2)) with (member x xs), or a dict {:a #t :b #t} with (@? d :a).",
  "E-READER-REGEX-LITERAL":
    'Reader regex literals (#"..." / #rx"..." / #px"...") are not supported — use string-contains, string-prefix?, string-split, string-replace, or char predicates with string-index.',
  "E-READER-SHARP-QUOTE":
    "`#'fn' is not used in Arrival — this is a Lisp-1; reference functions directly by name: (map car xs), not #'car.",
  "E-COMPLEX-UNSUPPORTED": "Complex number literals (#c(...)) are not supported in Arrival's sandbox.",
  "E-READER-PATHNAME-LITERAL": '`#p"..."\' pathnames are not supported — pass paths as plain strings "...".',
  "E-READER-HASH-LITERAL":
    "Racket `#hash(...)' literals are not supported — use {:a 1 :b 2}, (dict :a 1), or (alist->dict '((a . 1))).",
  "E-READER-LANG-DIRECTIVE":
    "`#lang' directives are not used — remove the #lang line; Arrival libraries are preloaded in the sandbox environment.",
  "E-READER-BARE-HASH-COLON":
    "Bare '#:' is not a valid keyword — attach the name without a space: :key (preferred) or #:key.",
};

interface HashLexStep {
  readonly kind: TokenKind;
  readonly end: number;
  readonly flags: number;
  readonly foldCase?: boolean;
  readonly errorCode?: string;
  readonly errorMessage?: string;
  readonly unterminated?: "block-comment" | "bar-symbol" | "char";
  readonly unclosedBlockDepth?: number;
}

function lexHashPunct(src: string, i: number, c1: number, strict: boolean): HashLexStep | null {
  if (c1 === 40 /* ( */) return { kind: TokenKind.VectorOpen, end: i + 2, flags: TokenFlags.None };
  if (c1 === 124 /* | */) {
    const bc = scanBlockComment(src, i, src.length);
    if (bc.unclosedDepth > 0) {
      return {
        kind: TokenKind.BlockComment,
        end: bc.end,
        flags: TokenFlags.Unterminated,
        errorCode: "E-UNTERMINATED",
        errorMessage: "unterminated block comment '#|'",
        unterminated: "block-comment",
        unclosedBlockDepth: bc.unclosedDepth,
      };
    }
    return { kind: TokenKind.BlockComment, end: bc.end, flags: TokenFlags.None };
  }
  if (c1 === 59 /* ; */) return { kind: TokenKind.DatumComment, end: i + 2, flags: TokenFlags.None };
  if (c1 === 95 /* _ */) {
    return {
      kind: TokenKind.DatumComment,
      end: i + 2,
      flags: TokenFlags.None,
      ...(strict
        ? {
            errorCode: "E-STRICT-CLOJURE-DISCARD",
            errorMessage: "`#_' is Clojure's datum discard comment; strict R7RS spells it `#;'.",
          }
        : {}),
    };
  }
  if (c1 === 123 /* { */) {
    return {
      kind: TokenKind.Invalid,
      end: i + 2,
      flags: TokenFlags.None,
      errorCode: "E-READER-SET-LITERAL",
      errorMessage: SHARP_PREFIX_MESSAGES["E-READER-SET-LITERAL"],
    };
  }
  if (c1 === 34 /* " */) {
    return {
      kind: TokenKind.Invalid,
      end: i + 2,
      flags: TokenFlags.None,
      errorCode: "E-READER-REGEX-LITERAL",
      errorMessage: SHARP_PREFIX_MESSAGES["E-READER-REGEX-LITERAL"],
    };
  }
  if (c1 === 39 /* ' */) {
    return {
      kind: TokenKind.Invalid,
      end: i + 2,
      flags: TokenFlags.None,
      errorCode: "E-READER-SHARP-QUOTE",
      errorMessage: SHARP_PREFIX_MESSAGES["E-READER-SHARP-QUOTE"],
    };
  }
  return null;
}

function lexHashChar(src: string, i: number, n: number): HashLexStep {
  if (i + 2 >= n) {
    return {
      kind: TokenKind.Invalid,
      end: n,
      flags: TokenFlags.Unterminated,
      errorCode: "E-UNTERMINATED",
      errorMessage: String.raw`unterminated character literal '#\'`,
      unterminated: "char",
    };
  }
  const cp = src.codePointAt(i + 2)!;
  const step = cp > 0xff_ff ? 2 : 1;
  if (isAsciiAlpha(cp)) {
    let end = i + 3;
    while (end < n && !isDelimiterCharCode(src.charCodeAt(end))) end++;
    return { kind: TokenKind.Char, end, flags: TokenFlags.None };
  }
  return { kind: TokenKind.Char, end: i + 2 + step, flags: TokenFlags.None };
}

function lexHashDirectiveOrLabel(src: string, i: number, c1: number, n: number): HashLexStep | null {
  if (c1 === 33 /* ! */) {
    const atom = scanComposedAtom(src, i + 2, n);
    const lower = src.slice(i, atom.end).toLowerCase();
    if (atom.unterminatedBar) {
      return {
        kind: TokenKind.Invalid,
        end: atom.end,
        flags: atom.flags,
        errorCode: "E-UNTERMINATED",
        errorMessage: "unterminated bar-quoted symbol '|'",
        unterminated: "bar-symbol",
      };
    }
    if (lower === "#!fold-case") return { kind: TokenKind.Directive, end: atom.end, flags: atom.flags, foldCase: true };
    if (lower === "#!no-fold-case") {
      return { kind: TokenKind.Directive, end: atom.end, flags: atom.flags, foldCase: false };
    }
    return {
      kind: TokenKind.Invalid,
      end: atom.end,
      flags: atom.flags,
      errorCode: "E-READER-UNKNOWN-SHARP",
      errorMessage: `Unknown '#!' directive '${src.slice(i, atom.end)}' — expected '#!fold-case' or '#!no-fold-case'.`,
    };
  }
  if (isAsciiDigit(c1)) {
    let j = i + 1;
    while (j < n && isAsciiDigit(src.charCodeAt(j))) j++;
    const after = src.charCodeAt(j);
    if (after === 61 /* = */) return { kind: TokenKind.DatumLabelDef, end: j + 1, flags: TokenFlags.None };
    if (after === 35 /* # */) return { kind: TokenKind.DatumLabelRef, end: j + 1, flags: TokenFlags.None };
    const rest = scanComposedAtom(src, j, n);
    return {
      kind: TokenKind.Invalid,
      end: rest.end,
      flags: rest.flags,
      errorCode: rest.unterminatedBar ? "E-UNTERMINATED" : "E-LEXER-INVALID-TOKEN",
      errorMessage: rest.unterminatedBar
        ? "unterminated bar-quoted symbol '|'"
        : `invalid datum label or '#' token '${src.slice(i, rest.end)}'`,
      ...(rest.unterminatedBar ? { unterminated: "bar-symbol" as const } : {}),
    };
  }
  return null;
}

function lexHashWord(src: string, i: number, c1: number, foldCase: boolean, strict: boolean): HashLexStep {
  const n = src.length;
  // Immediate delimiter/EOF after `#` (e.g. Python `# comment\n`)
  if (Number.isNaN(c1) || isDelimiterCharCode(c1)) {
    return {
      kind: TokenKind.Invalid,
      end: i + 1,
      flags: TokenFlags.None,
      errorCode: "E-COMMENT-STYLE-FOREIGN",
      errorMessage:
        "Bare '#' is not a Scheme comment starter — use ';' for line comments, '#| ... |#' for block comments, or '#;datum' to discard one form.",
    };
  }
  if (c1 === 58 /* : */) {
    const c2 = src.charCodeAt(i + 2);
    if (Number.isNaN(c2) || isDelimiterCharCode(c2)) {
      return {
        kind: TokenKind.Invalid,
        end: i + 2,
        flags: TokenFlags.None,
        errorCode: "E-READER-BARE-HASH-COLON",
        errorMessage: SHARP_PREFIX_MESSAGES["E-READER-BARE-HASH-COLON"],
      };
    }
    const atom = scanComposedAtom(src, i + 2, n);
    if (atom.unterminatedBar) {
      return {
        kind: TokenKind.Invalid,
        end: atom.end,
        flags: atom.flags,
        errorCode: "E-UNTERMINATED",
        errorMessage: "unterminated bar-quoted symbol '|'",
        unterminated: "bar-symbol",
      };
    }
    if (c2 === 58 /* : */) {
      return {
        kind: TokenKind.Invalid,
        end: atom.end,
        flags: atom.flags,
        errorCode: "E-READER-UNKNOWN-SHARP",
        errorMessage: `Invalid keyword '${src.slice(i, atom.end)}' — write :key or #:key (single colon).`,
      };
    }
    return { kind: TokenKind.Keyword, end: atom.end, flags: atom.flags };
  }
  if ((c1 === 117 || (foldCase && c1 === 85)) && src.slice(i, i + 4).toLowerCase() === "#u8(") {
    return { kind: TokenKind.BytevectorOpen, end: i + 4, flags: TokenFlags.None };
  }
  if ((c1 === 99 || c1 === 67) && src.charCodeAt(i + 2) === 40 /* ( */) {
    return {
      kind: TokenKind.Invalid,
      end: i + 3,
      flags: TokenFlags.None,
      errorCode: "E-COMPLEX-UNSUPPORTED",
      errorMessage: SHARP_PREFIX_MESSAGES["E-COMPLEX-UNSUPPORTED"],
    };
  }
  if ((c1 === 112 || c1 === 80) && src.charCodeAt(i + 2) === 34 /* " */) {
    return {
      kind: TokenKind.Invalid,
      end: i + 3,
      flags: TokenFlags.None,
      errorCode: "E-READER-PATHNAME-LITERAL",
      errorMessage: SHARP_PREFIX_MESSAGES["E-READER-PATHNAME-LITERAL"],
    };
  }
  if ((src.startsWith('#rx"', i) || src.startsWith('#px"', i)) && i + 4 <= n) {
    return {
      kind: TokenKind.Invalid,
      end: i + 4,
      flags: TokenFlags.None,
      errorCode: "E-READER-REGEX-LITERAL",
      errorMessage: SHARP_PREFIX_MESSAGES["E-READER-REGEX-LITERAL"],
    };
  }

  const atom = scanComposedAtom(src, i + 1, n);
  if (atom.unterminatedBar) {
    return {
      kind: TokenKind.Invalid,
      end: atom.end,
      flags: atom.flags,
      errorCode: "E-UNTERMINATED",
      errorMessage: "unterminated bar-quoted symbol '|'",
      unterminated: "bar-symbol",
    };
  }
  const raw = src.slice(i, atom.end);
  const folded = foldCase ? raw.toLowerCase() : raw;
  if (folded === "#t" || folded === "#f" || folded === "#true" || folded === "#false") {
    return { kind: TokenKind.Bool, end: atom.end, flags: atom.flags };
  }
  if (folded === "#null" || folded === "#void" || folded === "#attachment") {
    if (strict && (folded === "#null" || folded === "#void")) {
      return {
        kind: TokenKind.SpecialLit,
        end: atom.end,
        flags: atom.flags,
        errorCode: "E-STRICT-SPECIAL-LIT",
        errorMessage: `'${raw}' is an arrival non-R7RS extension; use '() (empty list) or omit trailing return in strict R7RS.`,
      };
    }
    return { kind: TokenKind.SpecialLit, end: atom.end, flags: atom.flags };
  }
  if (isNumericHashAtom(raw)) {
    return { kind: TokenKind.Symbol, end: atom.end, flags: atom.flags };
  }
  if (raw === "#hash" || raw === "#hasheq" || raw === "#hasheqv" || raw === "#hashequal") {
    return {
      kind: TokenKind.Invalid,
      end: atom.end,
      flags: atom.flags,
      errorCode: "E-READER-HASH-LITERAL",
      errorMessage: SHARP_PREFIX_MESSAGES["E-READER-HASH-LITERAL"],
    };
  }
  if (raw === "#lang") {
    return {
      kind: TokenKind.Invalid,
      end: atom.end,
      flags: atom.flags,
      errorCode: "E-READER-LANG-DIRECTIVE",
      errorMessage: SHARP_PREFIX_MESSAGES["E-READER-LANG-DIRECTIVE"],
    };
  }
  return {
    kind: TokenKind.Invalid,
    end: atom.end,
    flags: atom.flags,
    errorCode: "E-READER-UNKNOWN-SHARP",
    errorMessage: String.raw`Unknown '#' reader form '${raw}' — valid '#' forms in Arrival are #t, #f, #true, #false, #(...), #u8(...), #\char, #|...|#, #;, #n=/#n#, #!fold-case, #e/#i/#b/#o/#d/#x numbers, and #:keyword.`,
  };
}

function lexHash(src: string, i: number, foldCase: boolean, strict: boolean): HashLexStep {
  const n = src.length;
  const c1 = src.charCodeAt(i + 1);
  const punct = lexHashPunct(src, i, c1, strict);
  if (punct) return punct;
  if (c1 === 92 /* \ */) return lexHashChar(src, i, n);
  const dl = lexHashDirectiveOrLabel(src, i, c1, n);
  if (dl) return dl;
  return lexHashWord(src, i, c1, foldCase, strict);
}

/**
 * Single-pass charCode DFA lexer over `src`, returning lossless spans `[start, end)` in original UTF-16
 * code units (never stripping `\r` and never state-hijacking across whitespace/delimiters).
 */
export function lexScheme(src: string, opts: LexOptions = {}): LexResult {
  const n = src.length;
  const includeTrivia = Boolean(opts.attachTrivia || opts.flatStream);
  const strict = Boolean(opts.strict);
  const tokens: Token[] = [];
  const diagnostics: SyntaxDiagnostic[] = [];
  const openDelims: string[] = [];

  let foldCase = false;
  let prevSigKind: TokenKind | null = null;
  let prevSigEnd = -1;
  let unterminatedKind: LexResult["unterminatedKind"] = null;
  let trailingBackslashInString = false;
  let unclosedBlockCommentDepth = 0;

  const pushSig = (
    kind: TokenKind,
    start: number,
    end: number,
    baseFlags: number,
    errorCode?: string,
    errorMessage?: string,
  ): void => {
    let flags = baseFlags;
    if (prevSigEnd === start) flags |= TokenFlags.AdjacentToPrev;
    if (foldCase) flags |= TokenFlags.CaseFolded;
    const tok: Token = {
      kind,
      span: [start, end],
      raw: src.slice(start, end),
      flags,
      ...(errorCode === undefined ? {} : { errorCode }),
      ...(errorMessage === undefined ? {} : { errorMessage }),
    };
    tokens.push(tok);
    prevSigKind = kind;
    prevSigEnd = end;
    const opened = isSimpleOpen(kind);
    if (opened === null) {
      const matchOpen = matchingOpenFor(kind);
      if (matchOpen !== null && openDelims.length > 0) {
        const top = openDelims[openDelims.length - 1]!;
        if (matchOpen === "(" ? closesParenFamily(top) : top === matchOpen) {
          openDelims.pop();
        }
      }
    } else {
      openDelims.push(opened);
    }
  };

  let i = 0;
  while (i < n) {
    const cc = src.charCodeAt(i);
    if (isWhitespaceCharCode(cc)) {
      const start = i;
      i++;
      while (i < n && isWhitespaceCharCode(src.charCodeAt(i))) i++;
      if (includeTrivia) {
        tokens.push({
          kind: TokenKind.Whitespace,
          span: [start, i],
          raw: src.slice(start, i),
          flags: TokenFlags.None,
        });
      }
      continue;
    }

    if (cc === 59 /* ; */) {
      const start = i;
      i++;
      while (i < n) {
        const c = src.charCodeAt(i);
        if (c === 10 /* \n */ || c === 13 /* \r */) break;
        i++;
      }
      if (includeTrivia) {
        tokens.push({
          kind: TokenKind.LineComment,
          span: [start, i],
          raw: src.slice(start, i),
          flags: TokenFlags.None,
        });
      }
      continue;
    }

    if (cc === 34 /* " */) {
      const s = scanString(src, i, n);
      if (!s.closed) {
        unterminatedKind = "string";
        trailingBackslashInString = s.trailingBackslash;
        diagnostics.push({
          code: "E-UNTERMINATED",
          message: "unterminated string literal '\"'",
          span: [i, s.end],
          unterminated: true,
        });
      }
      pushSig(TokenKind.String, i, s.end, s.flags);
      i = s.end;
      continue;
    }

    if (cc === 40 /* ( */) {
      pushSig(TokenKind.LParen, i, i + 1, TokenFlags.None);
      i++;
      continue;
    }
    if (cc === 41 /* ) */) {
      pushSig(TokenKind.RParen, i, i + 1, TokenFlags.None);
      i++;
      continue;
    }
    if (cc === 91 /* [ */) {
      pushSig(TokenKind.LBracket, i, i + 1, TokenFlags.None);
      i++;
      continue;
    }
    if (cc === 93 /* ] */) {
      pushSig(TokenKind.RBracket, i, i + 1, TokenFlags.None);
      i++;
      continue;
    }
    if (cc === 123 /* { */) {
      pushSig(TokenKind.LBrace, i, i + 1, TokenFlags.None);
      i++;
      continue;
    }
    if (cc === 125 /* } */) {
      pushSig(TokenKind.RBrace, i, i + 1, TokenFlags.None);
      i++;
      continue;
    }
    if (cc === 39 /* ' */) {
      pushSig(TokenKind.Quote, i, i + 1, TokenFlags.None);
      i++;
      continue;
    }
    if (cc === 96 /* ` */) {
      if (src.charCodeAt(i + 1) === 96 && src.charCodeAt(i + 2) === 96) {
        let fenceEnd = i + 3;
        while (fenceEnd < n && src.charCodeAt(fenceEnd) === 96) fenceEnd++;
        const msg =
          "Markdown fences (```) are not Scheme syntax — pass raw s-expressions without surrounding code-block fences.";
        diagnostics.push({ code: "E-MARKDOWN-CODE-FENCE", message: msg, span: [i, fenceEnd] });
        pushSig(TokenKind.Invalid, i, fenceEnd, TokenFlags.None, "E-MARKDOWN-CODE-FENCE", msg);
        i = fenceEnd;
        continue;
      }
      pushSig(TokenKind.Quasiquote, i, i + 1, TokenFlags.None);
      i++;
      continue;
    }
    if (cc === 44 /* , */) {
      if (src.charCodeAt(i + 1) === 64 /* @ */) {
        pushSig(TokenKind.UnquoteSplicing, i, i + 2, TokenFlags.None);
        i += 2;
      } else {
        pushSig(TokenKind.Unquote, i, i + 1, TokenFlags.None);
        i++;
      }
      continue;
    }

    if (cc === 35 /* # */) {
      const step = lexHash(src, i, foldCase, strict);
      if (step.foldCase !== undefined) foldCase = step.foldCase;
      if (step.unterminated) {
        unterminatedKind = step.unterminated;
        if (step.unclosedBlockDepth) unclosedBlockCommentDepth = step.unclosedBlockDepth;
      }
      if (step.errorCode) {
        diagnostics.push({
          code: step.errorCode,
          message: step.errorMessage ?? step.errorCode,
          span: [i, step.end],
          ...(step.unterminated ? { unterminated: true } : {}),
        });
      }
      if (step.kind === TokenKind.BlockComment) {
        if (includeTrivia) {
          tokens.push({
            kind: TokenKind.BlockComment,
            span: [i, step.end],
            raw: src.slice(i, step.end),
            flags: step.flags,
            ...(step.errorCode ? { errorCode: step.errorCode, errorMessage: step.errorMessage } : {}),
          });
        }
      } else {
        pushSig(step.kind, i, step.end, step.flags, step.errorCode, step.errorMessage);
      }
      i = step.end;
      continue;
    }

    // Glued JSON `:` right after a closing string `"` directly inside `{...}`
    if (
      cc === 58 /* : */ &&
      openDelims[openDelims.length - 1] === "{" &&
      prevSigKind === TokenKind.String &&
      prevSigEnd === i &&
      src.charCodeAt(i + 1) !== 58
    ) {
      pushSig(TokenKind.Symbol, i, i + 1, TokenFlags.None);
      i++;
      continue;
    }

    const atom = scanComposedAtom(src, i, n);
    const raw = src.slice(i, atom.end);
    if (atom.unterminatedBar) {
      unterminatedKind = "bar-symbol";
      const msg = "unterminated bar-quoted symbol '|'";
      diagnostics.push({ code: "E-UNTERMINATED", message: msg, span: [i, atom.end], unterminated: true });
      pushSig(TokenKind.Invalid, i, atom.end, atom.flags, "E-UNTERMINATED", msg);
      i = atom.end;
      continue;
    }
    let kind: TokenKind = TokenKind.Symbol;
    if (raw === ".") kind = TokenKind.Dot;
    else if (raw.length > 1 && raw.charCodeAt(0) === 58 /* : */ && raw.charCodeAt(1) !== 58) {
      kind = TokenKind.Keyword;
    }
    pushSig(kind, i, atom.end, atom.flags);
    i = atom.end;
  }

  return {
    tokens,
    diagnostics,
    openDelims,
    unterminatedKind,
    trailingBackslashInString,
    unclosedBlockCommentDepth,
  };
}

function isAtomTokenKind(kind: TokenKind): boolean {
  return (
    kind === TokenKind.Symbol ||
    kind === TokenKind.Keyword ||
    kind === TokenKind.Dot ||
    kind === TokenKind.Bool ||
    kind === TokenKind.SpecialLit ||
    kind === TokenKind.Invalid
  );
}

/** Find the non-trivia token covering `offset` (or abutting `offset - 1` at atom end), or `null`. */
export function tokenAtOffset(src: string, offset: number): Token | null {
  const { tokens } = lexScheme(src, { tolerant: true });
  for (const tok of tokens) {
    if (tok.span[0] <= offset && offset < tok.span[1]) return tok;
    if (tok.span[1] === offset && isAtomTokenKind(tok.kind)) {
      return tok;
    }
  }
  return null;
}

/**
 * Compute `[start, src.length]` for the incomplete atom immediately preceding EOF (or cursor offset),
 * cleanly stopping at true R7RS delimiters including `,` and `` ` ``.
 */
export function trailingAtomRange(src: string): Span {
  const { tokens } = lexScheme(src, { tolerant: true });
  if (tokens.length === 0) return [src.length, src.length];
  const last = tokens[tokens.length - 1]!;
  if (last.span[1] !== src.length) return [src.length, src.length];
  if (isAtomTokenKind(last.kind)) {
    return last.span;
  }
  return [src.length, src.length];
}

function closingCharForOpener(open: string): string {
  if (open === "[") return "]";
  if (open === "{") return "}";
  return ")";
}

/** Return the exact closing suffix (including unterminated block-comment / string / bar / containers) for `src`. */
export function closeSuffix(src: string): string {
  const lex = lexScheme(src, { tolerant: true });
  const suffix: string[] = [];
  if (lex.unterminatedKind === "block-comment") {
    suffix.push("|#".repeat(Math.max(1, lex.unclosedBlockCommentDepth)));
  } else if (lex.unterminatedKind === "string") {
    suffix.push(lex.trailingBackslashInString ? String.raw`\"` : '"');
  } else if (lex.unterminatedKind === "bar-symbol") {
    suffix.push("|");
  } else if (lex.unterminatedKind === "char") {
    suffix.push("a");
  }
  for (let i = lex.openDelims.length - 1; i >= 0; i--) {
    suffix.push(closingCharForOpener(lex.openDelims[i]!));
  }
  return suffix.join("");
}

/** Balance an incomplete Scheme prefix so IDE cursor queries parse cleanly without throwing. */
export function balanceSchemePrefix(src: string): string {
  return src + closeSuffix(src);
}
