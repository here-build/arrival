/**
 * The interactive-run NAV MODEL — the semantic handle the render sits on, built BEFORE
 * any tint, so the projection is honest by construction.
 *
 * One source form (a parser Pair = a TEMPLATE, keyed by `scopeId`) can map to N
 * dynamic crossings, so `runViewFromSigma` aggregates per-site `SigmaMintEntry` counts
 * and states alongside top-level parsed forms. No TTY, no ANSI — leaving rendering to the painter.
 */
import { headOf, scopeId, type SigmaMintEntry } from "@here.build/arrival/provenance";

/** A source form's aggregated execution state. `unreached` = dim (no invocation yet);
 *  `running` = the one live glyph; `error` = at least one invocation rejected. */
export type TemplateState = "unreached" | "running" | "done" | "error";

export interface TemplateNode {
  /** Stable structural id `head@[source:]line:col` — the drill-down key. */
  readonly scope: string;
  /** Head symbol (`map`, `fib`, `*`, `if`) — what the eye reads. */
  readonly head: string;
  readonly line: number;
  readonly col: number;
  /** Invocation multiplicity. `>1` earns the `×N` badge (auto-promote to "poke me"). */
  readonly count: number;
  readonly state: TemplateState;
}

const LOCATION = Symbol.for("__location__");

/** Line/col off a located Pair's `__location__` symbol (present on reader Pairs; `null` on synthetic forms). */
function locationOf(node: unknown): { line: number; col: number } | null {
  if (node !== null && typeof node === "object") {
    const loc = (node as Record<symbol, unknown>)[LOCATION] as { line?: number; col?: number } | undefined;
    if (loc !== undefined && typeof loc.line === "number") return { line: loc.line, col: loc.col ?? 0 };
  }
  return null;
}

export interface SigmaRunViewInput {
  readonly forms: readonly unknown[];
  readonly mints: readonly SigmaMintEntry[];
  readonly failed?: boolean;
}

function parseScopeLoc(scope: string): { head: string; line: number; col: number } {
  const at = scope.indexOf("@");
  if (at === -1) return { head: scope, line: 0, col: 0 };
  const head = scope.slice(0, at);
  const parts = scope.slice(at + 1).split(":");
  const lineStr = parts.at(-2);
  const colStr = parts.at(-1);
  if (lineStr !== undefined && colStr !== undefined && /^\d+$/.test(lineStr) && /^\d+$/.test(colStr)) {
    return { head, line: Number(lineStr), col: Number(colStr) };
  }
  return { head, line: 0, col: 0 };
}

export function runViewFromSigma(input: SigmaRunViewInput): TemplateNode[] {
  const mintsBySite = new Map<string, SigmaMintEntry[]>();
  for (const m of input.mints) {
    const site = m.record.site;
    if (site === undefined) continue;
    const arr = mintsBySite.get(site);
    if (arr) arr.push(m);
    else mintsBySite.set(site, [m]);
  }

  const byScope = new Map<string, TemplateNode>();

  for (const [site, entries] of mintsBySite) {
    const { head, line, col } = parseScopeLoc(site);
    const raised = entries.some((e) => e.payload.raised === true);
    byScope.set(site, {
      scope: site,
      head: entries[0]?.record.op ?? head,
      line,
      col,
      count: entries.length,
      state: raised ? "error" : "done",
    });
  }

  for (const form of input.forms) {
    const loc = locationOf(form);
    if (loc === null) continue;
    const scope = scopeId(form);
    if (byScope.has(scope)) continue;
    byScope.set(scope, {
      scope,
      head: headOf(form),
      line: loc.line,
      col: loc.col,
      count: 1,
      state: input.failed === true ? "error" : "done",
    });
  }

  const nodes = [...byScope.values()];
  nodes.sort((a, b) => a.line - b.line || a.col - b.col);
  return nodes;
}
