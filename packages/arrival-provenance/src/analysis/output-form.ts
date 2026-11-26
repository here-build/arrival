/**
 * output-form.ts — shared final-form resolver for `verdict.ts` and `analysis/uneval.ts`.
 *
 * Bridges two gaps in `lastTopLevelForm(trace)`:
 *   1. Bare top-level atoms (e.g. a trailing symbol `keep`) never mint an `Invocation`
 *      in `trace`, so `lastTopLevelForm(trace)` points at an earlier `(define ...)` instead.
 *   2. Caller-provided re-parsed `forms` have different object identity from `trace`'s
 *      recorded AST nodes, so `buildSlice`'s `root === outputNode` misses inline reads
 *      unless re-associated to the matching `Invocation.node` in `trace`.
 */
import {
  decodeComposedSymbol,
  decodeSchemeStringTolerant,
  lexScheme,
  parseSyntax,
  TokenKind,
} from "@here.build/arrival-syntax";
import { parseSync } from "@here.build/arrival";
import { lastTopLevelForm, writeForm, type EvalTrace } from "@here.build/arrival/provenance";
import { AString, ASymbol } from "@here.build/arrival/reflect-internals";

export interface ResolvedOutputForm {
  node: unknown;
  terminalText?: string;
}

function tryWriteForm(node: unknown): string | undefined {
  try {
    return writeForm(node);
  } catch {
    return undefined;
  }
}

function matchTraceTopLevel(trace: EvalTrace, candidate: unknown): unknown {
  const log = trace.invocationLog;
  for (let i = log.length - 1; i >= 0; i--) {
    const inv = log[i]!;
    if (inv.parent === null && inv.node === candidate) return candidate;
  }
  const candText = tryWriteForm(candidate);
  if (candText !== undefined) {
    for (let i = log.length - 1; i >= 0; i--) {
      const inv = log[i]!;
      if (inv.parent === null && tryWriteForm(inv.node) === candText) return inv.node;
    }
  }
  return candidate;
}

export function resolveOutputForm(
  trace: EvalTrace | undefined,
  forms: readonly unknown[] | undefined,
  source?: string,
): ResolvedOutputForm {
  if (forms !== undefined && forms.length > 0) {
    return { node: trace === undefined ? forms.at(-1) : matchTraceTopLevel(trace, forms.at(-1)) };
  }
  if (source !== undefined && source.trim().length > 0) {
    const { forms: synForms } = parseSyntax(source, { tolerant: true });
    const lastSyn = synForms.at(-1);
    if (lastSyn !== undefined && !("list" in lastSyn)) {
      if (lastSyn.str === true) {
        return { node: new AString(lastSyn.decoded ?? decodeSchemeStringTolerant(lastSyn.atom)) };
      }
      const raw = lastSyn.raw ?? lastSyn.atom;
      const tok = lexScheme(raw, { tolerant: true }).tokens[0];
      if (tok?.kind === TokenKind.Symbol) {
        const decoded = decodeComposedSymbol(raw);
        if (decoded.ok) {
          return { node: new ASymbol(decoded.value, undefined, true, raw.includes("|")) };
        }
        return { node: new ASymbol(raw) };
      }
      return { node: undefined, terminalText: raw };
    }
    if (trace === undefined) {
      try {
        return { node: parseSync(source).at(-1) };
      } catch {
        return { node: undefined };
      }
    }
  }
  return { node: trace === undefined ? undefined : lastTopLevelForm(trace) };
}
