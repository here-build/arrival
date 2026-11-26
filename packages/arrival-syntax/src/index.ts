// @here.build/arrival-syntax — zero-dependency R7RS/polyglot Scheme lexer, CST/AST forest & normalizer.

export {
  decodeBarSymbol,
  decodeComposedSymbol,
  decodeComposedSymbolSegments,
  decodeHexScalar,
  type DecodeFailure,
  type DecodeResult,
  decodeSchemeString,
  decodeSchemeStringTolerant,
  encodeSchemeString,
  escapeBarContent,
  formatBarSymbol,
  formatCharLiteral,
  formatSchemeNumber,
  needsBarQuoting,
  parseHexScalarEscape,
  type SymbolSegment,
} from "./decode.js";
export { ArrivalSyntaxError, type Span, type SyntaxDiagnostic } from "./errors.js";
export {
  balanceSchemePrefix,
  closeSuffix,
  type Dialect,
  isDelimiterCharCode,
  isWhitespaceCharCode,
  type LexOptions,
  type LexResult,
  lexScheme,
  type Token,
  tokenAtOffset,
  TokenFlags,
  TokenKind,
  trailingAtomRange,
} from "./lexer.js";
export { type LineCol, LineIndex } from "./line-index.js";
export { flipSuffixKey, normalizePolyglotScheme, type NormalizePolyglotOptions } from "./normalize.js";
export {
  type AtomNode,
  type ListNode,
  type ListOpen,
  type Node,
  parseSexprs,
  parseSexprsTolerant,
  parseSyntax,
  type ParseSyntaxOptions,
  type ParseSyntaxResult,
} from "./parse-syntax.js";
