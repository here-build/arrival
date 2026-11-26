/**
 * The run-introspection CONTRACT: the outline data as a stable, versioned JSON object.
 *
 * The outline (`--outline`) and drill-down (`--form`) are the human surfaces; this is the
 * MACHINE one — arrival's first audience is agents (the MCP/actor thesis), and an agent
 * that ran a program wants to know structurally what happened: which forms executed, how
 * many times each, what state, where in source. That is `runViewFromSigma`, so the export
 * is a thin, documented envelope around it — no second projection to drift out of sync.
 *
 * `version` is the compatibility handle: a consumer (a `--diff` later, a web viewer, an
 * MCP tool) pins it. Kept deliberately at the outline altitude — forms + counts + states +
 * locations + the invocation total — not per-invocation detail, which stays a `--form`
 * query (no full-fidelity dump).
 */
import { runViewFromSigma, type SigmaRunViewInput, type TemplateNode } from "./run-view.js";

/** Bump when the shape changes incompatibly. Consumers pin this. */
export const RUN_EXPORT_VERSION = 1;

export interface RunExport {
  readonly version: number;
  /** Total dynamic invocations or recorded crossings across the whole run. */
  readonly invocations: number;
  /** Source-ordered forms with aggregated state + `×count` multiplicity. */
  readonly forms: readonly TemplateNode[];
}

export function exportRunFromSigma(input: SigmaRunViewInput): RunExport {
  const forms = runViewFromSigma(input);
  return {
    version: RUN_EXPORT_VERSION,
    invocations: Math.max(input.mints.length, forms.length),
    forms,
  };
}
