// @here.build/arrival-syntax — R7RS/polyglot Scheme lexer, CST/AST forest & normalizer (Rust/Wasm-backed).

export type { DecodeFailure, DecodeResult, SymbolSegment } from "./decode.js";
export { ArrivalSyntaxError, type Span, type SyntaxDiagnostic } from "./errors.js";
export { type Dialect, type LexOptions, type LexResult, type Token, TokenFlags, TokenKind } from "./lexer.js";
export { type LineCol, LineIndex } from "./line-index.js";
export type { NormalizePolyglotOptions } from "./normalize.js";
export type { AtomNode, ListNode, ListOpen, Node, ParseSyntaxOptions, ParseSyntaxResult } from "./parse-syntax.js";
export {
  balanceSchemePrefix,
  closeSuffix,
  decodeBarSymbol,
  decodeComposedSymbol,
  decodeComposedSymbolSegments,
  decodeHexScalar,
  decodeSchemeString,
  decodeSchemeStringTolerant,
  encodeSchemeString,
  escapeBarContent,
  flipSuffixKey,
  formatBarSymbol,
  formatCharLiteral,
  formatSchemeNumber,
  isDelimiterCharCode,
  isWhitespaceCharCode,
  lexScheme,
  needsBarQuoting,
  normalizePolyglotScheme,
  parseHexScalarEscape,
  parseSexprs,
  parseSexprsTolerant,
  parseSyntax,
  tokenAtOffset,
  trailingAtomRange,
} from "./engine.js";
export {
  getSyntaxEngineMode,
  getSyntaxWasmSync,
  initSyntaxWasm,
  initSyntaxWasmSync,
  isSyntaxWasmReady,
  type SyntaxEngineMode,
  type SyntaxWasmApi,
} from "./wasm-bridge.js";
