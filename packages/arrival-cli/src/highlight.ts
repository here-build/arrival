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
import { colorMode, DARCULA, paintHex } from "./tints.js";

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
   let let* letrec letrec-syntax let-syntax let-values let*-values let/ec let/cc
   syntax-rules syntax-case`
    .split(/\s+/)
    .filter(Boolean),
);
const CONTROL_KEYWORDS = new Set(
  `if cond when unless case else and or not begin do for-each map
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

/** Highlight one whole line with a block cursor at `cursor`, preserving strings/comments across the cursor split. */
export function highlightSchemeWithCursor(
  line: string,
  cursor: number,
  mode: ColorMode = colorMode(),
): { before: string; atChar: string; after: string } {
  const atChar = line.slice(cursor, cursor + 1) || " ";
  if (mode === "none") {
    return { before: line.slice(0, cursor), atChar, after: line.slice(cursor + 1) };
  }
  const { tokens } = lexScheme(line, { flatStream: true, tolerant: true });
  let before = "";
  let after = "";
  const afterStart = cursor + 1;
  for (const tok of tokens) {
    const [start, end] = tok.span;
    const hex = tokenHex(tok);
    const wrap = (text: string): string => {
      if (text === "") return "";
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
