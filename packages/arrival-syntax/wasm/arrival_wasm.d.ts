/* tslint:disable */
/* eslint-disable */

export function alignSugarcoatScheme(src: string): any;

export function balanceSchemePrefix(src: string): string;

export function buildLineIndex(src: string): any;

export function closeSuffix(src: string): string;

export function decodeBarSymbol(raw_inner: string): any;

export function decodeComposedSymbol(raw: string): any;

export function decodeComposedSymbolSegments(raw: string): any;

export function decodeHexScalar(hex: string): string | undefined;

export function decodeSchemeString(raw_inner: string): any;

export function decodeSchemeStringTolerant(raw_inner: string): string;

export function encodeSchemeString(value: string): string;

export function escapeBarContent(name: string): string;

export function flipSuffixKey(node: any): any;

export function formatBarSymbol(name: string): string;

export function formatCharLiteral(ch: string): string;

export function formatSchemeNumber(n: number): string;

export function isDelimiterCharCode(cc: number): boolean;

export function isWhitespaceCharCode(cc: number): boolean;

export function lexScheme(src: string, opts: any): any;

/**
 * Packed token stream with 4 `u32` words per token: `[kind_tag, start, end, flags]`.
 */
export function lexSchemePacked(src: string): Uint32Array;

/**
 * Packed token stream prefixed by a single `has_meta` flag word (`0` = clean, `1` = call `takeLexMetaJson`).
 */
export function lexSchemePackedEx(src: string, opts_flags: number): Uint32Array;

export function needsBarQuoting(name: string): boolean;

export function normalizePolyglotScheme(forms: any, opts: any): any;

export function parseHexScalarEscape(src: string, start_after_x: number, error_code: string): any;

export function parseSexprs(src: string): any;

export function parseSexprsJson(src: string): string;

export function parseSexprsTolerant(src: string): any;

export function parseSexprsTolerantJson(src: string): string;

export function parseSyntax(src: string, opts: any): any;

export function parseSyntaxJson(src: string, opts_flags: number): string;

export function printScheme(node: any): string;

export function printSchemeForms(forms: any): string;

export function readSugarcoat(src: string, opts: any): any;

export function readSugarcoatJson(src: string, opts: any): string;

export function schemeToSugarcoat(src: string, opts: any): string;

export function sugarcoatToScheme(src: string, prev_scheme: string | null | undefined, opts: any): string;

export function surfaceNeedsSugarReader(src: string): boolean;

export function takeLexMetaJson(): string;

export function tokenAtOffset(src: string, offset: number): any;

export function trailingAtomRange(src: string): any;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly alignSugarcoatScheme: (a: number, b: number) => [number, number, number];
    readonly balanceSchemePrefix: (a: number, b: number) => [number, number];
    readonly buildLineIndex: (a: number, b: number) => [number, number, number];
    readonly closeSuffix: (a: number, b: number) => [number, number];
    readonly decodeBarSymbol: (a: number, b: number) => [number, number, number];
    readonly decodeComposedSymbol: (a: number, b: number) => [number, number, number];
    readonly decodeComposedSymbolSegments: (a: number, b: number) => [number, number, number];
    readonly decodeHexScalar: (a: number, b: number) => [number, number];
    readonly decodeSchemeString: (a: number, b: number) => [number, number, number];
    readonly decodeSchemeStringTolerant: (a: number, b: number) => [number, number];
    readonly encodeSchemeString: (a: number, b: number) => [number, number];
    readonly escapeBarContent: (a: number, b: number) => [number, number];
    readonly flipSuffixKey: (a: any) => [number, number, number];
    readonly formatBarSymbol: (a: number, b: number) => [number, number];
    readonly formatCharLiteral: (a: number, b: number) => [number, number];
    readonly formatSchemeNumber: (a: number) => [number, number];
    readonly isDelimiterCharCode: (a: number) => number;
    readonly isWhitespaceCharCode: (a: number) => number;
    readonly lexScheme: (a: number, b: number, c: any) => [number, number, number];
    readonly lexSchemePacked: (a: number, b: number) => [number, number];
    readonly lexSchemePackedEx: (a: number, b: number, c: number) => [number, number];
    readonly needsBarQuoting: (a: number, b: number) => number;
    readonly normalizePolyglotScheme: (a: any, b: any) => [number, number, number];
    readonly parseHexScalarEscape: (a: number, b: number, c: number, d: number, e: number) => [number, number, number];
    readonly parseSexprs: (a: number, b: number) => [number, number, number];
    readonly parseSexprsJson: (a: number, b: number) => [number, number, number, number];
    readonly parseSexprsTolerant: (a: number, b: number) => [number, number, number];
    readonly parseSexprsTolerantJson: (a: number, b: number) => [number, number];
    readonly parseSyntax: (a: number, b: number, c: any) => [number, number, number];
    readonly parseSyntaxJson: (a: number, b: number, c: number) => [number, number, number, number];
    readonly printScheme: (a: any) => [number, number, number, number];
    readonly printSchemeForms: (a: any) => [number, number, number, number];
    readonly readSugarcoat: (a: number, b: number, c: any) => [number, number, number];
    readonly readSugarcoatJson: (a: number, b: number, c: any) => [number, number, number, number];
    readonly schemeToSugarcoat: (a: number, b: number, c: any) => [number, number, number, number];
    readonly sugarcoatToScheme: (a: number, b: number, c: number, d: number, e: any) => [number, number, number, number];
    readonly surfaceNeedsSugarReader: (a: number, b: number) => number;
    readonly takeLexMetaJson: () => [number, number];
    readonly tokenAtOffset: (a: number, b: number, c: number) => [number, number, number];
    readonly trailingAtomRange: (a: number, b: number) => [number, number, number];
    readonly __wbindgen_malloc: (a: number, b: number) => number;
    readonly __wbindgen_realloc: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_free: (a: number, b: number, c: number) => void;
    readonly __wbindgen_exn_store: (a: number) => void;
    readonly __externref_table_alloc: () => number;
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __externref_table_dealloc: (a: number) => void;
    readonly __wbindgen_start: () => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 *
 * @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
 *
 * @returns {InitOutput}
 */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, calls `WebAssembly.instantiate` directly.
 *
 * @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
 *
 * @returns {Promise<InitOutput>}
 */
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
