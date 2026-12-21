/**
 * MDL collapse optimizer — decides which AST-licensed boxes to fold in the
 * causal graph, by minimizing a Minimum-Description-Length cost. This is the
 * anti-spaghetti core of the causal-graph view.
 *
 * ── Formally-correct grammar (SLP) cost ──────────────────────────────────────
 * The description is a straight-line grammar over the provenance trace. A
 * collapsed box is a NONTERMINAL: its body (definition) is written ONCE, and
 * every occurrence pays only a REFERENCE (a symbol id + the ×n count + its port
 * bindings). An expanded box is inlined: its body is written at every
 * occurrence. This def/ref split is load-bearing: a single per-node cost
 * (`n × bodyBits`) re-charges a shared child's whole body inside every inlined
 * parent copy, producing answers up to 3.5× over optimal whenever a collapsed box
 * nests under an expanded one (the exact binding-residual regime the design leans
 * on) — the def/ref split is what avoids that double-count.
 *
 * ── Why it's optimal AND a linear two-state tree DP ─────────────────────────
 * Candidates are GIVEN by the AST (every map/reduce=unfold/fold, cond/case=dnf,
 * named-let=loop) and NEST → a laminar family = containment forest. When an
 * ancestor box COLLAPSES, its body is defined ONCE as a nonterminal, so direct
 * children occupy 1 slot inside that single definition; when an ancestor box
 * EXPANDS, its children are inlined `mult * n` times. Thus each box's subproblem
 * depends only on the enclosing template multiplicity `mult` (at most two states
 * per node: inside a collapsed ancestor with `mult = 1`, or uncollapsed down to
 * the root with `mult = ∏ ancestor multiplicities`), so top-down memoized DP
 * finds the global optimum in O(V) time. (Refs: VoG additive L(M)+L(E) —
 * Koutra et al., https://arxiv.org/abs/1406.3411 — NOT SUBDUE's ratio, which
 * doesn't decompose over the DP; SLP/grammar compression — Lohrey.)
 *
 * ── Stability (grouping is run-invariant up to topology) ─────────────────────
 * Every quantity in the objective is STRUCTURAL: `localBits` (a scope's own
 * sub-DAG size), `boundaryPorts` (its external bindings), `distinctShapes` (how
 * many distinct sub-DAG SHAPES its instances take — topology, NOT values), and
 * `n` (trace multiplicity). No per-instance VALUE enters the decision, so value
 * noise never jitters the layout — a per-instance residual term is excluded for
 * exactly that reason. Box existence is invariant across all runs; only ×n labels
 * and which boxes are collapsed at a given zoom vary with trace topology —
 * which is correct (a loop that ran once should not read as a stack).
 *
 * Scope: this is the decision engine. `localBits`/`boundaryPorts` are abstract
 * structural bit-counts; the bit-exact prefix-coded adjacency accounting (E⁺/E⁻
 * matrices) and the AST→candidate-forest extraction are the productionization
 * steps. The cost ALGEBRA here is the formally-correct one.
 */

import { collapseMdlWasm, type WasmCandidateBox } from "@here.build/arrival/wasm-host";

import type { CandidateBox, Decision } from "./trace-to-forest.js";

export interface CollapseParams {
  /** λ — zoom knob, scales the per-occurrence reference overhead. LOW λ ⇒ cheap
   *  references ⇒ MORE collapse ⇒ fewer visible nodes (zoomed OUT); HIGH λ ⇒
   *  expensive references ⇒ instances inlined (zoomed IN). #collapsed is monotone
   *  non-increasing in λ. Lagrangian dual of a hard box-limit K. Default 1. */
  lambda?: number;
}

export interface CollapseResult {
  decisions: Map<string, Decision>;
  /** Total description length (bits) of the optimal grouping. */
  totalBits: number;
  /** Fully-expanded (raw) description length — the admissibility anchor: a
   *  grouping is only admitted if it beats this. `totalBits <= rawBits` always. */
  rawBits: number;
}

function toWasmBox(box: CandidateBox): WasmCandidateBox {
  return {
    id: box.id,
    boxType: box.type,
    n: box.n,
    localBits: box.localBits,
    ...(box.boundaryPorts === undefined ? {} : { boundaryPorts: box.boundaryPorts }),
    ...(box.distinctShapes === undefined ? {} : { distinctShapes: box.distinctShapes }),
    ...(box.force === undefined ? {} : { force: box.force }),
    ...(box.children.length === 0 ? {} : { children: box.children.map(toWasmBox) }),
  };
}

/**
 * Run the Rust/Wasm MDL collapse optimizer. Children/forest are processed in
 * id-sorted order inside `arrival_provenance::collapse_mdl` so the decision map
 * is deterministic regardless of input array order.
 */
export function collapseMDL(forest: CandidateBox[], params: CollapseParams = {}): CollapseResult {
  const result = collapseMdlWasm(forest.map(toWasmBox), params.lambda ?? 1);
  return {
    decisions: new Map<string, Decision>(Object.entries(result.decisions)),
    totalBits: result.totalBits,
    rawBits: result.rawBits,
  };
}
