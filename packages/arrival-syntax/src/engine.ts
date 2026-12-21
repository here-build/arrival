import * as tsDecode from "./decode.js";
import type { DecodeFailure, DecodeResult, SymbolSegment } from "./decode.js";
import { ArrivalSyntaxError, type Span, type SyntaxDiagnostic } from "./errors.js";
import * as tsLexer from "./lexer.js";
import type { LexOptions, LexResult, Token, TokenKind } from "./lexer.js";
import * as tsNormalize from "./normalize.js";
import type { NormalizePolyglotOptions } from "./normalize.js";
import * as tsParse from "./parse-syntax.js";
import type { Node, ParseSyntaxOptions, ParseSyntaxResult } from "./parse-syntax.js";
import { getSyntaxEngineMode, getSyntaxWasmSync, rethrowSyntaxError } from "./wasm-bridge.js";

function deepEqual(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (a === null || b === null || typeof a !== "object" || typeof b !== "object") return false;
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) {
      if (!deepEqual(a[i], b[i])) return false;
    }
    return true;
  }
  const ra = a as Record<string, unknown>;
  const rb = b as Record<string, unknown>;
  const ka = Object.keys(ra).filter((k) => ra[k] !== undefined);
  const kb = Object.keys(rb).filter((k) => rb[k] !== undefined);
  if (ka.length !== kb.length) return false;
  for (const k of ka) {
    if (!Object.hasOwn(rb, k) || !deepEqual(ra[k], rb[k])) return false;
  }
  return true;
}

function runOp<T>(name: string, rustFn: () => T, tsFn: () => T): T {
  const mode = getSyntaxEngineMode();
  if (mode === "ts") return tsFn();
  const wasm = getSyntaxWasmSync();
  if (wasm === null) return tsFn();
  if (mode === "rust") {
    try {
      return rustFn();
    } catch (error) {
      rethrowSyntaxError(error);
    }
  }
  // mode === "diff": verify Rust/Wasm output matches TS reference identically.
  let rustOut: { ok: true; value: T } | { ok: false; err: unknown };
  try {
    rustOut = { ok: true, value: rustFn() };
  } catch (error) {
    try {
      rethrowSyntaxError(error);
    } catch (error) {
      rustOut = { ok: false, err: error };
    }
  }
  let tsOut: { ok: true; value: T } | { ok: false; err: unknown };
  try {
    tsOut = { ok: true, value: tsFn() };
  } catch (error) {
    tsOut = { ok: false, err: error };
  }
  if (rustOut.ok !== tsOut.ok) {
    throw new Error(
      `ARRIVAL_ENGINE=diff mismatch in ${name}: rust=${rustOut.ok ? "ok" : "err"} vs ts=${tsOut.ok ? "ok" : "err"}`,
    );
  }
  if (!rustOut.ok && !tsOut.ok) {
    const re = rustOut.err;
    const te = tsOut.err;
    if (
      re instanceof ArrivalSyntaxError &&
      te instanceof ArrivalSyntaxError &&
      (re.code !== te.code ||
        re.message !== te.message ||
        !deepEqual(re.span, te.span) ||
        re.unterminated !== te.unterminated)
    ) {
      throw new Error(
        `ARRIVAL_ENGINE=diff error mismatch in ${name}:\n  rust: ${re.code} [${re.span.join(",")}] ${re.message}\n  ts:   ${te.code} [${te.span.join(",")}] ${te.message}`,
      );
    }
    throw rustOut.err;
  }
  if (rustOut.ok && tsOut.ok) {
    if (!deepEqual(rustOut.value, tsOut.value)) {
      throw new Error(
        `ARRIVAL_ENGINE=diff value mismatch in ${name}:\n  rust: ${JSON.stringify(rustOut.value)}\n  ts:   ${JSON.stringify(tsOut.value)}`,
      );
    }
    return rustOut.value;
  }
  throw new Error("unreachable");
}

export function parseHexScalarEscape(
  src: string,
  startAfterX: number,
  errorCode: string,
): { readonly ok: true; readonly value: string; readonly nextIndex: number } | DecodeFailure {
  return runOp(
    "parseHexScalarEscape",
    () =>
      getSyntaxWasmSync()!.parseHexScalarEscape(src, startAfterX, errorCode) as
        | { readonly ok: true; readonly value: string; readonly nextIndex: number }
        | DecodeFailure,
    () => tsDecode.parseHexScalarEscape(src, startAfterX, errorCode),
  );
}

export function decodeHexScalar(hex: string): string | null {
  return runOp(
    "decodeHexScalar",
    () => getSyntaxWasmSync()!.decodeHexScalar(hex) ?? null,
    () => tsDecode.decodeHexScalar(hex),
  );
}

export function decodeSchemeString(rawInner: string): DecodeResult {
  return runOp(
    "decodeSchemeString",
    () => getSyntaxWasmSync()!.decodeSchemeString(rawInner) as DecodeResult,
    () => tsDecode.decodeSchemeString(rawInner),
  );
}

export function decodeSchemeStringTolerant(rawInner: string): string {
  return runOp(
    "decodeSchemeStringTolerant",
    () => getSyntaxWasmSync()!.decodeSchemeStringTolerant(rawInner),
    () => tsDecode.decodeSchemeStringTolerant(rawInner),
  );
}

export function decodeBarSymbol(rawInner: string): DecodeResult {
  return runOp(
    "decodeBarSymbol",
    () => getSyntaxWasmSync()!.decodeBarSymbol(rawInner) as DecodeResult,
    () => tsDecode.decodeBarSymbol(rawInner),
  );
}

export function decodeComposedSymbolSegments(
  raw: string,
): { readonly ok: true; readonly segments: readonly SymbolSegment[] } | DecodeFailure {
  return runOp(
    "decodeComposedSymbolSegments",
    () =>
      getSyntaxWasmSync()!.decodeComposedSymbolSegments(raw) as
        | { readonly ok: true; readonly segments: readonly SymbolSegment[] }
        | DecodeFailure,
    () => tsDecode.decodeComposedSymbolSegments(raw),
  );
}

export function decodeComposedSymbol(raw: string): DecodeResult {
  return runOp(
    "decodeComposedSymbol",
    () => getSyntaxWasmSync()!.decodeComposedSymbol(raw) as DecodeResult,
    () => tsDecode.decodeComposedSymbol(raw),
  );
}

export function needsBarQuoting(name: string): boolean {
  return runOp(
    "needsBarQuoting",
    () => getSyntaxWasmSync()!.needsBarQuoting(name),
    () => tsDecode.needsBarQuoting(name),
  );
}

export function escapeBarContent(name: string): string {
  return runOp(
    "escapeBarContent",
    () => getSyntaxWasmSync()!.escapeBarContent(name),
    () => tsDecode.escapeBarContent(name),
  );
}

export function formatBarSymbol(name: string): string {
  return runOp(
    "formatBarSymbol",
    () => getSyntaxWasmSync()!.formatBarSymbol(name),
    () => tsDecode.formatBarSymbol(name),
  );
}

export function encodeSchemeString(value: string): string {
  return runOp(
    "encodeSchemeString",
    () => getSyntaxWasmSync()!.encodeSchemeString(value),
    () => tsDecode.encodeSchemeString(value),
  );
}

export function formatSchemeNumber(n: number): string {
  return runOp(
    "formatSchemeNumber",
    () => getSyntaxWasmSync()!.formatSchemeNumber(n),
    () => tsDecode.formatSchemeNumber(n),
  );
}

export function formatCharLiteral(ch: string): string {
  return runOp(
    "formatCharLiteral",
    () => getSyntaxWasmSync()!.formatCharLiteral(ch),
    () => tsDecode.formatCharLiteral(ch),
  );
}

export function isWhitespaceCharCode(cc: number): boolean {
  return runOp(
    "isWhitespaceCharCode",
    () => getSyntaxWasmSync()!.isWhitespaceCharCode(cc),
    () => tsLexer.isWhitespaceCharCode(cc),
  );
}

export function isDelimiterCharCode(cc: number): boolean {
  return runOp(
    "isDelimiterCharCode",
    () => getSyntaxWasmSync()!.isDelimiterCharCode(cc),
    () => tsLexer.isDelimiterCharCode(cc),
  );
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

function lexSchemeFast(src: string, opts: LexOptions): LexResult {
  const wasm = getSyntaxWasmSync()!;
  const buf = wasm.lexSchemePackedEx(src, encodeLexOpts(opts));
  const hasMeta = buf[0] !== 0;
  const count = (buf.length - 1) >>> 2;
  const tokens = new Array<Token>(count);
  for (let i = 0, p = 1; i < count; i++, p += 4) {
    const start = buf[p + 1]!;
    const end = buf[p + 2]!;
    tokens[i] = {
      kind: KIND_BY_TAG[buf[p]!]!,
      span: [start, end],
      raw: src.slice(start, end),
      flags: buf[p + 3]!,
    };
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
  return runOp(
    "lexScheme",
    () => lexSchemeFast(src, opts),
    () => tsLexer.lexScheme(src, opts),
  );
}

export function tokenAtOffset(src: string, offset: number): Token | null {
  return runOp(
    "tokenAtOffset",
    () => getSyntaxWasmSync()!.tokenAtOffset(src, offset) as Token | null,
    () => tsLexer.tokenAtOffset(src, offset),
  );
}

export function trailingAtomRange(src: string): Span {
  return runOp(
    "trailingAtomRange",
    () => getSyntaxWasmSync()!.trailingAtomRange(src) as Span,
    () => tsLexer.trailingAtomRange(src),
  );
}

export function closeSuffix(src: string): string {
  return runOp(
    "closeSuffix",
    () => getSyntaxWasmSync()!.closeSuffix(src),
    () => tsLexer.closeSuffix(src),
  );
}

export function balanceSchemePrefix(src: string): string {
  return runOp(
    "balanceSchemePrefix",
    () => getSyntaxWasmSync()!.balanceSchemePrefix(src),
    () => tsLexer.balanceSchemePrefix(src),
  );
}

export function parseSyntax(src: string, opts: ParseSyntaxOptions = {}): ParseSyntaxResult {
  return runOp(
    "parseSyntax",
    () => JSON.parse(getSyntaxWasmSync()!.parseSyntaxJson(src, encodeParseSyntaxOpts(opts))) as ParseSyntaxResult,
    () => tsParse.parseSyntax(src, opts),
  );
}

export function parseSexprs(src: string): Node[] {
  return runOp(
    "parseSexprs",
    () => JSON.parse(getSyntaxWasmSync()!.parseSexprsJson(src)) as Node[],
    () => tsParse.parseSexprs(src),
  );
}

export function parseSexprsTolerant(src: string): ParseSyntaxResult {
  return runOp(
    "parseSexprsTolerant",
    () => JSON.parse(getSyntaxWasmSync()!.parseSexprsTolerantJson(src)) as ParseSyntaxResult,
    () => tsParse.parseSexprsTolerant(src),
  );
}

export function flipSuffixKey(nd: Node): Node {
  return runOp(
    "flipSuffixKey",
    () => getSyntaxWasmSync()!.flipSuffixKey(nd) as Node,
    () => tsNormalize.flipSuffixKey(nd),
  );
}

export function normalizePolyglotScheme(forms: readonly Node[], opts: NormalizePolyglotOptions = {}): Node[] {
  return runOp(
    "normalizePolyglotScheme",
    () => getSyntaxWasmSync()!.normalizePolyglotScheme(forms, opts) as Node[],
    () => tsNormalize.normalizePolyglotScheme(forms, opts),
  );
}
