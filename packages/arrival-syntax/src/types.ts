import type { Span, SyntaxDiagnostic } from "./errors.js";

// --- Lexer types & constants ---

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

// --- Parser CST/AST types ---

/** Opener that minted a list/vector node. Absent or `"("` means a plain paren list. */
export type ListOpen = "(" | "[" | "{" | "#(" | "#u8(";

export type AtomNode = {
  atom: string;
  str?: boolean;
  decoded?: string;
  raw?: string;
  lead?: string[];
  trail?: string[];
  span?: Span;
};

export type ListNode = {
  list: Node[];
  open?: ListOpen;
  lead?: string[];
  trail?: string[];
  span?: Span;
};

export type Node = AtomNode | ListNode;

export interface ParseSyntaxOptions {
  /** Return partial trees + diagnostics instead of throwing {@link ArrivalSyntaxError}. Default: `false`. */
  readonly tolerant?: boolean;
  /** Report strict R7RS diagnostics on Arrival/Clojure sugar (`#null`, `#void`, `#_`). Default: `false`. */
  readonly strict?: boolean;
  /** Also throw on lexical `Invalid` tokens such as unknown `#...` prefixes when `tolerant: false`. Default: `false`. */
  readonly rejectInvalidTokens?: boolean;
}

export interface ParseSyntaxResult {
  readonly forms: Node[];
  readonly diagnostics: readonly SyntaxDiagnostic[];
  readonly closeSuffix: string;
  readonly closeable: boolean;
  readonly danglingPrefix: boolean;
}

// --- Escape/symbol decoding types ---

export type DecodeFailure = {
  readonly ok: false;
  readonly code: string;
  readonly message: string;
  readonly offset: number;
};

/** Result of strict R7RS escape decoding without throwing host exceptions. */
export type DecodeResult = { readonly ok: true; readonly value: string } | DecodeFailure;

export interface SymbolSegment {
  readonly text: string;
  readonly quoted: boolean;
}

// --- Normalizer options ---

export interface NormalizePolyglotOptions {
  /** Allow `{a + b}` curly-infix lowering for odd brace forms (used by Sugarcoat). Default: `false`. */
  readonly allowCurlyInfix?: boolean;
  /** Also rewrite `[...]` / `{...}` inside `quote` / `quasiquote` (used by Sugarcoat). Default: `false`. */
  readonly lowerContainersInQuote?: boolean;
}
