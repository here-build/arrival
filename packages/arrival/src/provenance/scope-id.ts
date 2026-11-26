/**
 * Structural scope identity off an AST Pair: `headOf` + `scopeId` (`head@line:col`
 * / `head@source:line:col`). Pure leaf so snapshot, forest, and workers share
 * identity without import cycles.
 */

import { isSymbol, kindOf, symSourceName } from "./surface.js";

/** Non-enumerable structural node path stamped by pre-execution expansion. */
export const SITE_ID = Symbol.for("arrival/site-id");

/** Read the pre-execution structural site identifier attached to an AST node, if present. */
export function siteIdOf(node: unknown): string | undefined {
  if (typeof node !== "object" || node === null) return undefined;
  const val = (node as Record<symbol, unknown>)[SITE_ID];
  return typeof val === "string" ? val : undefined;
}

function setSiteId(node: object, id: string): void {
  Object.defineProperty(node, SITE_ID, {
    value: id,
    writable: true,
    configurable: true,
    enumerable: false,
  });
}

/**
 * Deterministically stamp non-enumerable structural `[SITE_ID]` strings (`f0`, `f0.0`, ...,
 * or `${prefix}:f0.1`) onto `APair` spines, dotted tails (`t`), evaluated `AVector`s (`vK`),
 * and literal `ADict` forms (`dK`). Guarded against cycles and shared references.
 */
export function stampSiteIds(forms: readonly unknown[], prefix?: string): void {
  const seen = new Set<object>();
  const basePrefix = prefix !== undefined && prefix !== "" ? `${prefix}:` : "";

  const walk = (node: unknown, path: string): void => {
    if (typeof node !== "object" || node === null || seen.has(node)) return;
    const k = kindOf(node);
    if (k === "pair") {
      seen.add(node);
      setSiteId(node, path);
      let idx = 0;
      let cur: unknown = node;
      while (kindOf(cur) === "pair") {
        const pair = cur as { car: unknown; cdr: unknown };
        if (idx > 0) {
          if (seen.has(pair)) return;
          seen.add(pair);
        }
        walk(pair.car, `${path}.${idx}`);
        cur = pair.cdr;
        idx++;
      }
      if (cur !== null && cur !== undefined && kindOf(cur) !== "nil") {
        walk(cur, `${path}.t`);
      }
      return;
    }
    if (k === "vector" && (node as { evalElements?: boolean }).evalElements === true) {
      seen.add(node);
      setSiteId(node, path);
      const vec = (node as { __vector__: readonly unknown[] }).__vector__;
      for (let i = 0; i < vec.length; i++) {
        walk(vec[i], `${path}.v${i}`);
      }
      return;
    }
    if (k === "dict") {
      const literalForms = (node as { literalForms?: readonly unknown[] }).literalForms;
      if (literalForms !== undefined) {
        seen.add(node);
        setSiteId(node, path);
        for (let i = 0; i < literalForms.length; i++) {
          walk(literalForms[i], `${path}.d${i}`);
        }
      }
    }
  };

  for (let i = 0; i < forms.length; i++) {
    walk(forms[i], `${basePrefix}f${i}`);
  }
}

export function headOf(node: unknown): string {
  const car = (node as { car?: unknown } | null)?.car;
  return isSymbol(car) ? symSourceName(car) : "?";
}

/**
 * Stable scope id: `head@source:line:col` when located with a source file,
 * `head@line:col` when sourceless, `head` if unlocated. Parser stamps
 * `__location__` (symbol key) on located Pairs.
 *
 * WHY source is part of identity: line:col alone collides across files —
 * same position in different required modules or `.prompt`-generated lambdas
 * would merge distinct call sites in every scope-keyed consumer. Identity is
 * file+line+col; sourceless main-body forms keep the short shape.
 *
 * `__location__` is symbol-keyed: survives on the live Pair, stripped by
 * `structuredClone`. Cross-worker payloads must pre-derive `scope` while the
 * live Pair is in hand (`trace-snapshot`), not call `scopeId` on a clone.
 */
export function scopeId(node: unknown): string {
  const head = headOf(node);
  if (node && typeof node === "object") {
    for (const s of Object.getOwnPropertySymbols(node)) {
      if (s.description === "__location__") {
        const loc = (node as Record<symbol, unknown>)[s] as
          | { line?: number; col?: number; source?: string }
          | undefined;
        if (loc && typeof loc.line === "number") {
          const at = typeof loc.source === "string" && loc.source !== "" ? `${loc.source}:` : "";
          return `${head}@${at}${loc.line}:${loc.col ?? 0}`;
        }
      }
    }
  }
  return head;
}

/** Marker in `.prompt` generated-lambda source (`parse(…, \`dotprompt:${path}\`)`).
 *  A scope containing this was minted on the resolver's `(infer/run …)`, not the
 *  author's call site. */
const DOTPROMPT_SOURCE_MARKER = "@dotprompt:";

/** Minimal parent-chain shape for `userCallSite` (keeps this leaf import-free). */
export interface ScopedParented {
  readonly scope: string;
  readonly parent: ScopedParented | null;
}

/**
 * Project a `.prompt` provenance point back to the author's call site: walk
 * parents to the nearest ancestor whose scope lacks `@dotprompt:`. Returns the
 * input when it isn't a dotprompt point, or when no such ancestor exists.
 */
export function userCallSite<T extends ScopedParented>(inv: T): T {
  if (!inv.scope.includes(DOTPROMPT_SOURCE_MARKER)) return inv;
  for (let p = inv.parent; p; p = p.parent) {
    if (!p.scope.includes(DOTPROMPT_SOURCE_MARKER)) return p as T;
  }
  return inv;
}
