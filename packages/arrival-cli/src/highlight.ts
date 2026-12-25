/**
 * Terminal syntax highlighting for Scheme / sugarcoat INPUT and settled source — the fuller
 * sibling of `sexpr-color.ts` (which is deliberately parens-only-subtle for VALUE output).
 * Here we colour code: definition forms, control forms, strings, comments, keywords,
 * booleans. Same discipline as the codemirror eject — the tokenizer emits colour, the
 * terminal is the theme; no `@codemirror/language` runtime is dragged in.
 *
 * Same hard invariant as the value colorizer: colour adds ONLY escapes, never a byte.
 * `stripAnsi(highlightScheme(s)) === s` for every input; `mode "none"` is exact identity.
 * The tokenizer preserves every character (whitespace, unterminated strings, partial input
 * mid-keystroke) and only wraps whole tokens.
 */
import { lexScheme, type Token, TokenFlags, TokenKind } from "@here.build/arrival-syntax";
import { colorMode, DARCULA, paint, paintHex } from "./tints.js";

type ColorMode = ReturnType<typeof colorMode>;

const NUMBER_RE =
  /^(?:[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?|[+-]?\d+\/\d+|[+-]?(?:inf|nan)\.0|#(?:[bodxei]#)?[bodxei][+-]?[0-9a-f./+-]+)$/i;

/** A number literal — decimal, signed, rational, inf/nan, or radix-prefixed (mirrors sexpr-color). */
function isNumber(atom: string): boolean {
  return NUMBER_RE.test(atom);
}

// Keyword classification — copied from arrival-codemirror's `scheme-sugarcoat.ts`
// (DEFINITION_KEYWORDS / CONTROL_KEYWORDS), the source of truth. Duplicated (not imported)
// because that module pulls the CodeMirror runtime; these sets are small and stable, and a
// terminal has no lezer highlighter to read from. If they drift, re-sync from there.
const DEFINITION_KEYWORDS = new Set(
  `define define-values define-syntax define-macro defmacro define-class define-record-type
   define/overridable lambda λ case-lambda opt-lambda
   let let* letrec letrec* letrec-syntax let-syntax let-values let*-values let/ec let/cc
   syntax-rules syntax-case`
    .split(/\s+/)
    .filter(Boolean),
);
const CONTROL_KEYWORDS = new Set(
  `if cond when unless case else and or not begin do while guard try for-each map
   delay force dynamic-wind call/cc call-with-current-continuation
   quote quasiquote unquote unquote-splicing set! require import`
    .split(/\s+/)
    .filter(Boolean),
);

/** Classify an unquoted atom → its darcula hex. Same palette as the value colorizer (sexpr-color.ts)
 *  so the input line, block source, and output value all agree: keywords orange, `:kw`
 *  purple, numbers/booleans blue, everything else the baseline symbol gray-blue. */
function atomColor(atom: string): string {
  if (DEFINITION_KEYWORDS.has(atom) || CONTROL_KEYWORDS.has(atom)) return DARCULA.keyword;
  if (atom === "#t" || atom === "#f" || atom === "#true" || atom === "#false" || atom === "nil" || atom === "null")
    return DARCULA.constant;
  if (atom.length > 1 && atom.startsWith(":")) return DARCULA.property; // :keyword
  if (isNumber(atom)) return DARCULA.number;
  return DARCULA.symbol;
}

function tokenHex(tok: Token): string | null {
  switch (tok.kind) {
    case TokenKind.Whitespace:
      return null;
    case TokenKind.LineComment:
    case TokenKind.BlockComment:
    case TokenKind.DatumComment:
      return DARCULA.comment;
    case TokenKind.String:
    case TokenKind.Char:
      return DARCULA.string;
    case TokenKind.LParen:
    case TokenKind.RParen:
    case TokenKind.LBracket:
    case TokenKind.RBracket:
    case TokenKind.LBrace:
    case TokenKind.RBrace:
    case TokenKind.VectorOpen:
    case TokenKind.BytevectorOpen:
      return DARCULA.delimiter;
    case TokenKind.Bool:
    case TokenKind.SpecialLit:
    case TokenKind.Directive:
      return DARCULA.constant;
    case TokenKind.Keyword:
      return DARCULA.property;
    case TokenKind.Quote:
    case TokenKind.Quasiquote:
    case TokenKind.Unquote:
    case TokenKind.UnquoteSplicing:
    case TokenKind.DatumLabelDef:
    case TokenKind.DatumLabelRef:
    case TokenKind.Dot:
      return DARCULA.symbol;
    case TokenKind.Invalid:
      if (tok.raw.startsWith("#\\")) return DARCULA.string;
      return DARCULA.symbol;
    case TokenKind.Symbol:
      if ((tok.flags & TokenFlags.HasBarEscape) !== 0) return DARCULA.symbol;
      return atomColor(tok.raw);
  }
}

function tint(text: string, hex: string, mode: ColorMode): string {
  return mode === "none" ? text : paintHex(text, hex, mode);
}

/** Highlight Scheme/sugarcoat source. `mode` defaults to the live terminal capability;
 *  `"none"` is exact identity. */
export function highlightScheme(src: string, mode: ColorMode = colorMode()): string {
  if (mode === "none") return src;
  const { tokens } = lexScheme(src, { flatStream: true, tolerant: true });
  let out = "";
  for (const tok of tokens) {
    const hex = tokenHex(tok);
    out += hex === null ? tok.raw : tint(tok.raw, hex, mode);
  }
  return out;
}

const OPEN_TO_CLOSE = new Map<TokenKind, TokenKind>([
  [TokenKind.LParen, TokenKind.RParen],
  [TokenKind.LBracket, TokenKind.RBracket],
  [TokenKind.LBrace, TokenKind.RBrace],
  [TokenKind.VectorOpen, TokenKind.RParen],
  [TokenKind.BytevectorOpen, TokenKind.RParen],
]);

const CLOSE_KINDS = new Set<TokenKind>([TokenKind.RParen, TokenKind.RBracket, TokenKind.RBrace]);

/**
 * Find the matching delimiter token index for the delimiter at `cursor` (or immediately
 * before `cursor`, the standard editor convention when standing just after `)`).
 * Returns the character span `[start, end]` of the matching partner token, or `null`.
 */
export function findMatchingDelimiter(tokens: readonly Token[], cursor: number): readonly [number, number] | null {
  const isDelim = (t: Token): boolean => OPEN_TO_CLOSE.has(t.kind) || CLOSE_KINDS.has(t.kind);
  // Prefer a delimiter directly under the cursor; fall back to one ending right at the cursor.
  let idx = tokens.findIndex((t) => isDelim(t) && t.span[0] <= cursor && cursor < t.span[1]);
  if (idx === -1 && cursor > 0) {
    idx = tokens.findIndex((t) => isDelim(t) && t.span[1] === cursor);
  }
  if (idx === -1) return null;

  const tok = tokens[idx]!;
  if (OPEN_TO_CLOSE.has(tok.kind)) {
    const stack: TokenKind[] = [OPEN_TO_CLOSE.get(tok.kind)!];
    for (let i = idx + 1; i < tokens.length; i++) {
      const cur = tokens[i]!;
      if (OPEN_TO_CLOSE.has(cur.kind)) {
        stack.push(OPEN_TO_CLOSE.get(cur.kind)!);
      } else if (CLOSE_KINDS.has(cur.kind)) {
        const expected = stack.pop();
        if (expected !== cur.kind) return null;
        if (stack.length === 0) return cur.span;
      }
    }
    return null;
  }

  // Closing delimiter: scan backwards.
  const stack: TokenKind[] = [tok.kind];
  for (let i = idx - 1; i >= 0; i--) {
    const cur = tokens[i]!;
    if (CLOSE_KINDS.has(cur.kind)) {
      stack.push(cur.kind);
    } else if (OPEN_TO_CLOSE.has(cur.kind)) {
      const closes = OPEN_TO_CLOSE.get(cur.kind)!;
      const expected = stack.pop();
      if (expected !== closes) return null;
      if (stack.length === 0) return cur.span;
    }
  }
  return null;
}

/** Step one Unicode code point forward from `offset` (never splits a UTF-16 surrogate pair). */
export function nextCodePointOffset(str: string, offset: number): number {
  if (offset >= str.length) return str.length;
  const hi = str.charCodeAt(offset);
  if (hi >= 0xd8_00 && hi <= 0xdb_ff && offset + 1 < str.length) {
    const lo = str.charCodeAt(offset + 1);
    if (lo >= 0xdc_00 && lo <= 0xdf_ff) return offset + 2;
  }
  return offset + 1;
}

/** Step one Unicode code point backward from `offset` (never splits a UTF-16 surrogate pair). */
export function prevCodePointOffset(str: string, offset: number): number {
  if (offset <= 0) return 0;
  const lo = str.charCodeAt(offset - 1);
  if (lo >= 0xdc_00 && lo <= 0xdf_ff && offset >= 2) {
    const hi = str.charCodeAt(offset - 2);
    if (hi >= 0xd8_00 && hi <= 0xdb_ff) return offset - 2;
  }
  return offset - 1;
}

/** Highlight one whole line with a block cursor at `cursor`, preserving strings/comments across
 *  the cursor split and accent-highlighting the matching delimiter partner when present. */
export function highlightSchemeWithCursor(
  line: string,
  cursor: number,
  mode: ColorMode = colorMode(),
): { before: string; atChar: string; after: string } {
  const afterStart = nextCodePointOffset(line, cursor);
  const atChar = line.slice(cursor, afterStart) || " ";
  if (mode === "none") {
    return { before: line.slice(0, cursor), atChar, after: line.slice(afterStart) };
  }
  const { tokens } = lexScheme(line, { flatStream: true, tolerant: true });
  const matchSpan = findMatchingDelimiter(tokens, cursor);
  let before = "";
  let after = "";
  for (const tok of tokens) {
    const [start, end] = tok.span;
    const isMatchedPartner = matchSpan !== null && start === matchSpan[0] && end === matchSpan[1];
    const hex = tokenHex(tok);
    const wrap = (text: string): string => {
      if (text === "") return "";
      if (isMatchedPartner) return paint(text, "accent", mode);
      return hex === null ? text : tint(text, hex, mode);
    };
    if (end <= cursor) {
      before += wrap(tok.raw);
    } else if (start >= afterStart) {
      after += wrap(tok.raw);
    } else {
      if (start < cursor) before += wrap(line.slice(start, cursor));
      if (end > afterStart) after += wrap(line.slice(afterStart, end));
    }
  }
  return { before, atChar, after };
}
