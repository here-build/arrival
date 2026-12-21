import type { Span, SyntaxDiagnostic } from "./errors.js";
import type {
  DecodeFailure,
  DecodeResult,
  LexOptions,
  LexResult,
  Node,
  NormalizePolyglotOptions,
  ParseSyntaxOptions,
  ParseSyntaxResult,
  SymbolSegment,
  Token,
  TokenKind,
} from "./types.js";
import { requireSyntaxWasm, rethrowSyntaxError, type SyntaxWasmApi } from "./wasm-bridge.js";

export type {
  DecodeFailure,
  DecodeResult,
  LexOptions,
  LexResult,
  Node,
  NormalizePolyglotOptions,
  ParseSyntaxOptions,
  ParseSyntaxResult,
  SymbolSegment,
  Token,
  TokenKind,
} from "./types.js";

function callWasm<T>(fn: (wasm: SyntaxWasmApi) => T): T {
  const wasm = requireSyntaxWasm();
  try {
    return fn(wasm);
  } catch (error) {
    rethrowSyntaxError(error);
  }
}

export function parseHexScalarEscape(
  src: string,
  startAfterX: number,
  errorCode: string,
): { readonly ok: true; readonly value: string; readonly nextIndex: number } | DecodeFailure {
  return callWasm(
    (wasm) =>
      wasm.parseHexScalarEscape(src, startAfterX, errorCode) as
        | { readonly ok: true; readonly value: string; readonly nextIndex: number }
        | DecodeFailure,
  );
}

export function decodeHexScalar(hex: string): string | null {
  return callWasm((wasm) => wasm.decodeHexScalar(hex) ?? null);
}

export function decodeSchemeString(rawInner: string): DecodeResult {
  return callWasm((wasm) => wasm.decodeSchemeString(rawInner) as DecodeResult);
}

export function decodeSchemeStringTolerant(rawInner: string): string {
  return callWasm((wasm) => wasm.decodeSchemeStringTolerant(rawInner));
}

export function decodeBarSymbol(rawInner: string): DecodeResult {
  return callWasm((wasm) => wasm.decodeBarSymbol(rawInner) as DecodeResult);
}

export function decodeComposedSymbolSegments(
  raw: string,
): { readonly ok: true; readonly segments: readonly SymbolSegment[] } | DecodeFailure {
  return callWasm(
    (wasm) =>
      wasm.decodeComposedSymbolSegments(raw) as
        | { readonly ok: true; readonly segments: readonly SymbolSegment[] }
        | DecodeFailure,
  );
}

export function decodeComposedSymbol(raw: string): DecodeResult {
  return callWasm((wasm) => wasm.decodeComposedSymbol(raw) as DecodeResult);
}

export function needsBarQuoting(name: string): boolean {
  return callWasm((wasm) => wasm.needsBarQuoting(name));
}

export function escapeBarContent(name: string): string {
  return callWasm((wasm) => wasm.escapeBarContent(name));
}

export function formatBarSymbol(name: string): string {
  return callWasm((wasm) => wasm.formatBarSymbol(name));
}

export function encodeSchemeString(value: string): string {
  return callWasm((wasm) => wasm.encodeSchemeString(value));
}

export function formatSchemeNumber(n: number): string {
  return callWasm((wasm) => wasm.formatSchemeNumber(n));
}

export function formatCharLiteral(ch: string): string {
  return callWasm((wasm) => wasm.formatCharLiteral(ch));
}

export function isWhitespaceCharCode(cc: number): boolean {
  return callWasm((wasm) => wasm.isWhitespaceCharCode(cc));
}

export function isDelimiterCharCode(cc: number): boolean {
  return callWasm((wasm) => wasm.isDelimiterCharCode(cc));
}

const KIND_BY_TAG: readonly TokenKind[] = [
  "LParen",
  "RParen",
  "LBracket",
  "RBracket",
  "LBrace",
  "RBrace",
  "VectorOpen",
  "BytevectorOpen",
  "Quote",
  "Quasiquote",
  "Unquote",
  "UnquoteSplicing",
  "DatumComment",
  "DatumLabelDef",
  "DatumLabelRef",
  "Dot",
  "String",
  "Char",
  "Bool",
  "SpecialLit",
  "Directive",
  "Keyword",
  "Symbol",
  "Whitespace",
  "LineComment",
  "BlockComment",
  "Invalid",
];

function encodeLexOpts(opts: LexOptions): number {
  let flags = 0;
  if (opts.tolerant) flags |= 1;
  if (opts.strict) flags |= 2;
  if (opts.attachTrivia) flags |= 4;
  if (opts.flatStream) flags |= 8;
  if (opts.dialect === "scheme") flags |= 1 << 4;
  else if (opts.dialect === "sweet") flags |= 2 << 4;
  else if (opts.dialect === "sugarcoat") flags |= 3 << 4;
  return flags;
}

function encodeParseSyntaxOpts(opts: ParseSyntaxOptions): number {
  let flags = 0;
  if (opts.tolerant) flags |= 1;
  if (opts.strict) flags |= 2;
  if (opts.rejectInvalidTokens) flags |= 4;
  return flags;
}

interface RawLexMeta {
  readonly diagnostics: SyntaxDiagnostic[];
  readonly openDelims: string[];
  readonly unterminatedKind: LexResult["unterminatedKind"];
  readonly trailingBackslashInString: boolean;
  readonly unclosedBlockCommentDepth: number;
  readonly tokenErrors: readonly [number, string | null, string | null][];
}

function lexSchemeFast(wasm: SyntaxWasmApi, src: string, opts: LexOptions): LexResult {
  const buf = wasm.lexSchemePackedEx(src, encodeLexOpts(opts));
  const hasMeta = buf[0] !== 0;
  const count = (buf.length - 1) >>> 2;
  const tokens: Token[] = [];
  for (let i = 0, p = 1; i < count; i++, p += 4) {
    const start = buf[p + 1]!;
    const end = buf[p + 2]!;
    tokens.push({
      kind: KIND_BY_TAG[buf[p]!]!,
      span: [start, end],
      raw: src.slice(start, end),
      flags: buf[p + 3]!,
    });
  }
  if (!hasMeta) {
    return {
      tokens,
      diagnostics: [],
      openDelims: [],
      unterminatedKind: null,
      trailingBackslashInString: false,
      unclosedBlockCommentDepth: 0,
    };
  }
  const meta = JSON.parse(wasm.takeLexMetaJson()) as RawLexMeta;
  for (const [idx, errorCode, errorMessage] of meta.tokenErrors) {
    const tok = tokens[idx]!;
    const patched: {
      kind: TokenKind;
      span: Span;
      raw: string;
      flags: number;
      errorCode?: string;
      errorMessage?: string;
    } = {
      kind: tok.kind,
      span: tok.span,
      raw: tok.raw,
      flags: tok.flags,
    };
    if (errorCode !== null) patched.errorCode = errorCode;
    if (errorMessage !== null) patched.errorMessage = errorMessage;
    tokens[idx] = patched;
  }
  return {
    tokens,
    diagnostics: meta.diagnostics,
    openDelims: meta.openDelims,
    unterminatedKind: meta.unterminatedKind,
    trailingBackslashInString: meta.trailingBackslashInString,
    unclosedBlockCommentDepth: meta.unclosedBlockCommentDepth,
  };
}

export function lexScheme(src: string, opts: LexOptions = {}): LexResult {
  return callWasm((wasm) => lexSchemeFast(wasm, src, opts));
}

export function tokenAtOffset(src: string, offset: number): Token | null {
  return callWasm((wasm) => wasm.tokenAtOffset(src, offset) as Token | null);
}

export function trailingAtomRange(src: string): Span {
  return callWasm((wasm) => wasm.trailingAtomRange(src) as Span);
}

export function closeSuffix(src: string): string {
  return callWasm((wasm) => wasm.closeSuffix(src));
}

export function balanceSchemePrefix(src: string): string {
  return callWasm((wasm) => wasm.balanceSchemePrefix(src));
}

export function parseSyntax(src: string, opts: ParseSyntaxOptions = {}): ParseSyntaxResult {
  return callWasm((wasm) => JSON.parse(wasm.parseSyntaxJson(src, encodeParseSyntaxOpts(opts))) as ParseSyntaxResult);
}

export function parseSexprs(src: string): Node[] {
  return callWasm((wasm) => JSON.parse(wasm.parseSexprsJson(src)) as Node[]);
}

export function parseSexprsTolerant(src: string): ParseSyntaxResult {
  return callWasm((wasm) => JSON.parse(wasm.parseSexprsTolerantJson(src)) as ParseSyntaxResult);
}

export function flipSuffixKey(nd: Node): Node {
  return callWasm((wasm) => wasm.flipSuffixKey(nd) as Node);
}

export function normalizePolyglotScheme(forms: readonly Node[], opts: NormalizePolyglotOptions = {}): Node[] {
  return callWasm((wasm) => wasm.normalizePolyglotScheme(forms, opts) as Node[]);
}
