/**
 * Type-aware ANSI coloring of serializer s-expr output — the "human looking at a TTY" view
 * of a value. The repo's compensated-darcula palette (`tints.ts` DARCULA, shared with the
 * code highlighter) dispatched on the LEAF TYPE, so a value reads by type at a glance:
 * strings & chars green, numbers / booleans / `nil` blue, `:keywords` purple, plain symbols
 * the baseline gray-blue, delimiters dim. (Structure itself is the sugarcoat lens's job — it
 * already renders dicts as `key:` and breaks big forms; this only paints the tokens.)
 *
 * The one hard invariant: coloring adds ONLY escape sequences, never a character of text.
 * `stripAnsi(colorizeSexpr(s)) === s` for every input, and `colorizeSexpr(s, "none") === s`
 * exactly. The tokenizer preserves every byte (whitespace included) and only wraps whole
 * tokens — never reflows, trims, or normalizes. Safe over the serializer's extras
 * (`#| … |#` truncation markers, `#attachment` tags): an unrecognized run is just a symbol,
 * passed through in the default foreground.
 */
import { lexScheme, type Token, TokenFlags, TokenKind } from "@here.build/arrival-syntax";
import { colorMode, DARCULA, paintHex } from "./tints.js";

type ColorMode = ReturnType<typeof colorMode>;

const NUMBER_RE =
  /^(?:[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?|[+-]?\d+\/\d+|[+-]?(?:inf|nan)\.0|#(?:[bodxei]#)?[bodxei][+-]?[0-9a-f./+-]+)$/i;

/** A number literal — decimal, signed, rational (`1/2`), inf/nan, or radix-prefixed (`#xff`). */
function isNumber(atom: string): boolean {
  return NUMBER_RE.test(atom);
}

/** The darcula hex for a leaf atom. Every leaf gets a color (symbols the baseline gray-blue),
 *  so the value palette matches the code highlighter exactly. */
function atomColor(atom: string): string {
  if (atom.length > 1 && atom.startsWith(":")) return DARCULA.property; // :keyword → purple
  if (atom === "#t" || atom === "#f" || atom === "#true" || atom === "#false" || atom === "nil" || atom === "null")
    return DARCULA.constant;
  if (atom.startsWith("#\\")) return DARCULA.string; // char literal → green (like a string)
  if (isNumber(atom)) return DARCULA.number; // number → blue
  return DARCULA.symbol; // plain identifier → baseline gray-blue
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

/** Emit `text` in `hex` unless the mode is `none` (then raw). */
function tint(text: string, hex: string, mode: ColorMode): string {
  return mode === "none" ? text : paintHex(text, hex, mode);
}

/**
 * Color a serializer s-expr string by leaf type. `mode` defaults to the live terminal's
 * capability; pass `"none"` for a guaranteed-identity pass. The POLICY of whether to color
 * lives in `output-mode.ts` — this only renders once that's decided yes.
 */
export function colorizeSexpr(src: string, mode: ColorMode = colorMode()): string {
  if (mode === "none") return src;
  const { tokens } = lexScheme(src, { flatStream: true, tolerant: true });
  let out = "";
  for (const tok of tokens) {
    const hex = tokenHex(tok);
    out += hex === null ? tok.raw : tint(tok.raw, hex, mode);
  }
  return out;
}
