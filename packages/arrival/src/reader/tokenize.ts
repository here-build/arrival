// The tokenizer: @here.build/arrival-syntax lexScheme-driven string -> meta-token lifting
// (comments arrive as tokens; Parser, not this module, skips them). Exact UTF-16 offsets
// without stripping \r, mapped through LineIndex.
import { lexScheme, LineIndex } from "@here.build/arrival-syntax";
import { AString } from "../values/primitives/AString.js";

export interface TokenMeta {
  token: string;
  col: number;
  offset: number;
  line: number;
}

/**
 * Lex `str` into per-token meta records preserving whitespace, comments, and exact UTF-16 coordinates.
 */
export function tokenize(str: string | AString, _meta = true): TokenMeta[] {
  const src = str instanceof AString ? str.valueOf() : str;
  const lineIndex = new LineIndex(src);
  const { tokens } = lexScheme(src, { attachTrivia: true, tolerant: true });
  return tokens.map((tok) => {
    const lc = lineIndex.offsetToLineCol(tok.span[0]);
    return {
      token: tok.raw,
      col: lc.col,
      offset: tok.span[0],
      line: lc.line,
    };
  });
}
