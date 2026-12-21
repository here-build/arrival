import {
  ArrivalSyntaxError,
  getSyntaxEngineMode,
  getSyntaxWasmSync,
  type Span,
  type SyntaxWasmApi,
} from "@here.build/arrival-syntax";

import type { SugarcoatAlignment, SugarcoatSpanPair } from "./sugarcoat-align.js";
import * as tsAlign from "./sugarcoat-align.js";
import * as tsRead from "./sugarcoat-read.js";
import { type ReadOpts, SugarcoatSyntaxError } from "./sugarcoat-read.js";
import * as tsRender from "./sugarcoat-render.js";
import { DEFAULT_OPTS, type Node, type SugarcoatOpts } from "./sugarcoat-render.js";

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

function summarizeDiffError(err: unknown): string {
  if (err instanceof ArrivalSyntaxError) {
    return `${err.code} [${err.span.join(",")}] ${err.message}`;
  }
  if (err instanceof Error) {
    return `${err.name}: ${err.message}`;
  }
  return String(err);
}

function errorsMatch(re: unknown, te: unknown): boolean {
  if (re instanceof ArrivalSyntaxError && te instanceof ArrivalSyntaxError) {
    return (
      re.code === te.code &&
      re.message === te.message &&
      deepEqual(re.span, te.span) &&
      re.unterminated === te.unterminated
    );
  }
  if (re instanceof SugarcoatSyntaxError && te instanceof SugarcoatSyntaxError) {
    return re.message === te.message;
  }
  if (re instanceof Error && te instanceof Error) {
    return re.name === te.name && re.message === te.message;
  }
  return deepEqual(re, te);
}

function runOp<T>(name: string, rustFn: (wasm: SyntaxWasmApi) => T, tsFn: () => T): T {
  const mode = getSyntaxEngineMode();
  if (mode === "ts") return tsFn();
  const wasm = getSyntaxWasmSync();
  if (wasm === null) return tsFn();
  if (mode === "rust") {
    try {
      return rustFn(wasm);
    } catch (error) {
      rethrowSugarcoatError(error);
    }
  }
  // mode === "diff": verify Rust/Wasm output matches TS reference identically.
  let rustOut: { ok: true; value: T } | { ok: false; err: unknown };
  try {
    rustOut = { ok: true, value: rustFn(wasm) };
  } catch (error) {
    try {
      rethrowSugarcoatError(error);
    } catch (normalized) {
      rustOut = { ok: false, err: normalized };
    }
  }
  let tsOut: { ok: true; value: T } | { ok: false; err: unknown };
  try {
    tsOut = { ok: true, value: tsFn() };
  } catch (error) {
    tsOut = { ok: false, err: error };
  }
  if (rustOut.ok && !tsOut.ok) {
    throw new Error(
      `ARRIVAL_ENGINE=diff mismatch in ${name}: rust=ok(${JSON.stringify(rustOut.value)}) vs ts=err(${summarizeDiffError(tsOut.err)})`,
    );
  }
  if (!rustOut.ok && tsOut.ok) {
    throw new Error(
      `ARRIVAL_ENGINE=diff mismatch in ${name}: rust=err(${summarizeDiffError(rustOut.err)}) vs ts=ok(${JSON.stringify(tsOut.value)})`,
    );
  }
  if (!rustOut.ok && !tsOut.ok) {
    if (!errorsMatch(rustOut.err, tsOut.err)) {
      throw new Error(
        `ARRIVAL_ENGINE=diff error mismatch in ${name}:\n  rust: ${summarizeDiffError(rustOut.err)}\n  ts:   ${summarizeDiffError(tsOut.err)}`,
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

export function printScheme(nd: Node, col = 0, width = DEFAULT_OPTS.width): string {
  if (col !== 0 || width !== DEFAULT_OPTS.width) {
    return tsRender.printScheme(nd, col, width);
  }
  return runOp(
    "printScheme",
    (wasm) => wasm.printScheme(nd),
    () => tsRender.printScheme(nd, col, width),
  );
}

export function printSchemeForms(forms: readonly Node[]): string {
  return runOp(
    "printSchemeForms",
    (wasm) => wasm.printSchemeForms(forms),
    () => forms.map((f) => tsRender.printScheme(f)).join("\n\n"),
  );
}

export function schemeToSugarcoat(src: string, opts: Partial<SugarcoatOpts> = {}): string {
  return runOp(
    "schemeToSugarcoat",
    (wasm) => wasm.schemeToSugarcoat(src, serializeSugarcoatOpts(opts)),
    () => tsRender.schemeToSugarcoat(src, opts),
  );
}

export function readSugarcoat(text: string, opts: ReadOpts = {}): Node[] {
  return runOp(
    "readSugarcoat",
    (wasm) => JSON.parse(wasm.readSugarcoatJson(text, serializeReadOpts(opts))) as Node[],
    () => tsRead.readSugarcoat(text, opts),
  );
}

export function sugarcoatToScheme(sugarcoatText: string, prevScheme: string, opts: ReadOpts = {}): string {
  return runOp(
    "sugarcoatToScheme",
    (wasm) => wasm.sugarcoatToScheme(sugarcoatText, prevScheme, serializeReadOpts(opts)),
    () => tsRead.sugarcoatToScheme(sugarcoatText, prevScheme, opts),
  );
}

export function alignSugarcoatScheme(sugarcoatText: string): SugarcoatAlignment | null {
  const raw = runOp<RawAlignResult | null>(
    "alignSugarcoatScheme",
    (wasm) => wasm.alignSugarcoatScheme(sugarcoatText) as RawAlignResult | null,
    () => {
      const res = tsAlign.alignSugarcoatScheme(sugarcoatText);
      return res === null ? null : { scheme: res.scheme, pairs: res.pairs };
    },
  );
  return raw === null ? null : buildAlignment(raw);
}

export function surfaceNeedsSugarReader(src: string): boolean {
  return runOp(
    "surfaceNeedsSugarReader",
    (wasm) => wasm.surfaceNeedsSugarReader(src),
    () => tsRender.surfaceNeedsSugarReader(src),
  );
}
