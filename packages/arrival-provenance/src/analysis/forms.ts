/**
 * forms.ts — unified special-form, control-op, and `.prompt`-projection helpers
 * shared across the analysis stack (forest, regions, fold, flow-graph, statechart,
 * carrier-fields, lineage).
 */
import { userCallSite, type PlainInv } from "@here.build/arrival/provenance";

import type { BoxType } from "./trace-to-forest.js";

/** Control operators modeled as structural boxes (`try`/`while`/`do` lower via separate paths). */
export const CONTROL_TYPE: Readonly<Record<string, BoxType>> = {
  map: "unfold",
  filter: "unfold",
  "for-each": "unfold",
  "vector-map": "unfold",
  mapcat: "unfold",
  "flat-map": "unfold",
  flatmap: "unfold",
  reduce: "fold",
  fold: "fold",
  "fold-left": "fold",
  "fold-right": "fold",
  cond: "dnf",
  case: "dnf",
  when: "dnf",
  unless: "dnf",
};

export const FANOUT_OPS: ReadonlySet<string> = new Set(
  Object.entries(CONTROL_TYPE)
    .filter(([, kind]) => kind === "unfold" || kind === "fold")
    .map(([op]) => op),
);

export const BRANCH_FORMS: ReadonlySet<string> = new Set(["if", "cond", "case", "when", "unless"]);

export const LET_FORMS: ReadonlySet<string> = new Set(["let", "let*", "letrec", "letrec*"]);

/** Non-user-function special forms excluded from dynamic self-recursion detection. */
export const STRUCTURAL_FORMS: ReadonlySet<string> = new Set([
  "let",
  "let*",
  "letrec",
  "letrec*",
  "if",
  "cond",
  "case",
  "when",
  "unless",
  "begin",
  "lambda",
  "define",
  "and",
  "or",
  "quote",
  "quasiquote",
  "set!",
  "do",
  "while",
  "try",
  "guard",
]);

/** Project an internal `.prompt` provenance point (`@dotprompt:...`) back to the user's call site. */
export function effectivePointSite(inv: PlainInv): PlainInv {
  return inv.isProvenancePoint ? userCallSite(inv) : inv;
}

/** Lowered AST node for `[...]` / `{...}` reader literals when present, else the node itself. */
export function loweredOf(v: unknown): unknown {
  return (v as { "arrival/tagless-final/lower"?: () => unknown } | null)?.["arrival/tagless-final/lower"]?.() ?? v;
}
