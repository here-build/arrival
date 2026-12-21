import {
  ArrivalSyntaxError,
  getSyntaxWasmSync,
  type Node,
  type Span,
  type SyntaxWasmApi,
} from "@here.build/arrival-syntax";

import {
  type ReadOpts,
  type SugarcoatAlignment,
  type SugarcoatOpts,
  type SugarcoatSpanPair,
  SugarcoatSyntaxError,
} from "./helpers.js";

interface RawWasmSyntaxError {
  readonly code: string;
  readonly message: string;
  readonly span: Span;
  readonly unterminated?: boolean;
  readonly hint?: string;
}

interface RawWasmSugarcoatError {
  readonly kind: string;
  readonly message: string;
}

function requireWasm(): SyntaxWasmApi {
  const wasm = getSyntaxWasmSync();
  if (wasm === null) {
    throw new Error(
      "@here.build/arrival-sugarcoat requires @here.build/arrival-syntax Wasm to be initialized (call initSyntaxWasm() first in browser/worker environments).",
    );
  }
  return wasm;
}

function rethrowSugarcoatError(err: unknown): never {
  if (err instanceof SugarcoatSyntaxError || err instanceof ArrivalSyntaxError) throw err;
  if (typeof err === "object" && err !== null) {
    if ("kind" in err && "message" in err) {
      const raw = err as RawWasmSugarcoatError;
      if (raw.kind === "syntax") {
        throw new SugarcoatSyntaxError(raw.message);
      }
      throw new Error(raw.message);
    }
    if ("code" in err && "message" in err && "span" in err) {
      const raw = err as RawWasmSyntaxError;
      throw new ArrivalSyntaxError(raw.code, raw.message, raw.span, {
        unterminated: raw.unterminated,
        hint: raw.hint,
      });
    }
  }
  throw err;
}

function callWasm<T>(fn: (wasm: SyntaxWasmApi) => T): T {
  const wasm = requireWasm();
  try {
    return fn(wasm);
  } catch (error) {
    rethrowSugarcoatError(error);
  }
}

function serializeSugarcoatOpts(opts: Partial<SugarcoatOpts> | undefined): Record<string, unknown> | undefined {
  if (opts === undefined) return undefined;
  let out: Record<string, unknown> | undefined;
  if (opts.width !== undefined) (out ??= {}).width = opts.width;
  if (opts.neoteric !== undefined) (out ??= {}).neoteric = opts.neoteric;
  if (opts.curly !== undefined) (out ??= {}).curly = opts.curly;
  if (opts.kwargHeads !== undefined) (out ??= {}).kwargHeads = Array.from(opts.kwargHeads);
  if (opts.skin !== undefined) (out ??= {}).skin = opts.skin;
  if (opts.nilGlyph !== undefined) (out ??= {}).nilGlyph = opts.nilGlyph;
  if (opts.strTolerant !== undefined) (out ??= {}).strTolerant = opts.strTolerant;
  return out;
}

function serializeReadOpts(opts: ReadOpts): Record<string, unknown> | undefined {
  if (opts.accessorDepth === undefined) return undefined;
  return { accessorDepth: opts.accessorDepth };
}

interface RawAlignResult {
  readonly scheme: string;
  readonly pairs: SugarcoatSpanPair[];
}

function innermost(
  pairs: SugarcoatSpanPair[],
  contains: (p: SugarcoatSpanPair) => boolean,
  sizeOf: (p: SugarcoatSpanPair) => number,
): SugarcoatSpanPair | null {
  let best: SugarcoatSpanPair | null = null;
  for (const p of pairs) {
    if (!contains(p)) continue;
    if (best === null || sizeOf(p) < sizeOf(best)) best = p;
  }
  return best;
}

function buildAlignment(raw: RawAlignResult): SugarcoatAlignment {
  const { scheme, pairs } = raw;
  const toScheme = (sugarcoatPos: number): number | null => {
    const p = innermost(
      pairs,
      (q) => q.exact && q.sugarcoatStart <= sugarcoatPos && sugarcoatPos <= q.sugarcoatEnd,
      (q) => q.sugarcoatEnd - q.sugarcoatStart,
    );
    if (p === null) return null;
    return p.schemeStart + Math.min(sugarcoatPos - p.sugarcoatStart, p.schemeEnd - p.schemeStart);
  };
  const toSugarcoat = (schemeStart: number, schemeLength: number): { start: number; length: number } | null => {
    const end = schemeStart + schemeLength;
    const p = innermost(
      pairs,
      (q) => q.schemeStart <= schemeStart && end <= q.schemeEnd,
      (q) => q.schemeEnd - q.schemeStart,
    );
    if (p === null) return null;
    if (p.exact) return { start: p.sugarcoatStart + (schemeStart - p.schemeStart), length: schemeLength };
    return { start: p.sugarcoatStart, length: p.sugarcoatEnd - p.sugarcoatStart };
  };
  return { scheme, pairs, toScheme, toSugarcoat };
}

export function printScheme(nd: Node): string {
  return callWasm((wasm) => wasm.printScheme(nd));
}

export function printSchemeForms(forms: readonly Node[]): string {
  return callWasm((wasm) => wasm.printSchemeForms(forms));
}

export function schemeToSugarcoat(src: string, opts: Partial<SugarcoatOpts> = {}): string {
  return callWasm((wasm) => wasm.schemeToSugarcoat(src, serializeSugarcoatOpts(opts)));
}

export function readSugarcoat(text: string, opts: ReadOpts = {}): Node[] {
  return callWasm((wasm) => JSON.parse(wasm.readSugarcoatJson(text, serializeReadOpts(opts))) as Node[]);
}

/** Single fully-delimited expression — throws if `src` does not parse to exactly one form. */
export function readSugarcoatExpr(src: string, opts: ReadOpts = {}): Node {
  const forms = readSugarcoat(src, opts);
  if (forms.length !== 1) {
    throw new SugarcoatSyntaxError(`expected one expression, got ${forms.length}`);
  }
  return forms[0]!;
}

export function sugarcoatToScheme(sugarcoatText: string, prevScheme: string, opts: ReadOpts = {}): string {
  return callWasm((wasm) => wasm.sugarcoatToScheme(sugarcoatText, prevScheme, serializeReadOpts(opts)));
}

export function alignSugarcoatScheme(sugarcoatText: string): SugarcoatAlignment | null {
  const raw = callWasm((wasm) => wasm.alignSugarcoatScheme(sugarcoatText) as RawAlignResult | null);
  return raw === null ? null : buildAlignment(raw);
}

export function surfaceNeedsSugarReader(src: string): boolean {
  return callWasm((wasm) => wasm.surfaceNeedsSugarReader(src));
}
