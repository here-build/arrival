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

const log2 = (k: number): number => (k <= 1 ? 0 : Math.log2(k));
/** Rissanen universal integer code length (bits). Exact constant log2(2.865). */
const universalIntBits = (n: number): number => log2(n) + Math.log2(2.865);

/** Count scopes in the forest → the grammar alphabet size; a reference names one
 *  symbol, so refBits = log2(alphabet). */
function countScopes(forest: CandidateBox[]): number {
  let c = 0;
  const walk = (b: CandidateBox): void => {
    c++;
    for (const ch of b.children) walk(ch);
  };
  for (const b of forest) walk(b);
  return c;
}

interface Ctx {
  lambda: number;
  refBits: number;
}

interface DpEntry {
  cost: number;
  decision: Decision;
  childMult: number;
}

/** Per-occurrence reference cost: name the nonterminal + its ×n count + bind its
 *  ports. Scaled by λ (the zoom knob). */
function refCost(box: CandidateBox, ctx: Ctx): number {
  const ports = box.boundaryPorts ?? 0;
  return ctx.lambda * (ctx.refBits + universalIntBits(box.n) + ports * ctx.refBits);
}

/** Fully-expanded (raw) description length: every instance's local structure
 *  written out, no references/ports. Σ over scopes of ancestorMult·n·localBits. */
function rawCost(forest: CandidateBox[]): number {
  let total = 0;
  const walk = (b: CandidateBox, ancestorMult: number): void => {
    total += ancestorMult * b.n * b.localBits;
    for (const ch of b.children) walk(ch, ancestorMult * b.n);
  };
  for (const b of forest) walk(b, 1);
  return total;
}

/**
 * Run the optimizer. Children/forest are processed in id-sorted order so the
 * decision map is deterministic regardless of input array order.
 */
export function collapseMDL(forest: CandidateBox[], params: CollapseParams = {}): CollapseResult {
  const sortById = (boxes: CandidateBox[]): CandidateBox[] =>
    [...boxes]
      .sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))
      .map((b) => ({ ...b, children: sortById(b.children) }));
  const sorted = sortById(forest);

  const ctx: Ctx = { lambda: params.lambda ?? 1, refBits: log2(countScopes(sorted)) || 1 };
  const memo = new Map<CandidateBox, Map<number, DpEntry>>();

  // Memoized top-down DP over `(box, mult)` where `mult` is the number of enclosing
  // template copies (`1` when directly inside a collapsed ancestor, else `ancestorMult`).
  const dp = (box: CandidateBox, mult: number): DpEntry => {
    let byMult = memo.get(box);
    const hit = byMult?.get(mult);
    if (hit !== undefined) return hit;

    const computeCollapsed = (): number => {
      let body = box.localBits;
      for (const child of box.children) body += dp(child, 1).cost;
      const shapeSelector = mult * box.n * log2(box.distinctShapes ?? 1);
      return body + mult * refCost(box, ctx) + shapeSelector;
    };

    const computeExpanded = (): number => {
      const nextMult = mult * box.n;
      let cost = nextMult * box.localBits;
      for (const child of box.children) cost += dp(child, nextMult).cost;
      return cost;
    };

    let entry: DpEntry;
    if (box.force === "collapsed") {
      entry = { cost: computeCollapsed(), decision: "collapsed", childMult: 1 };
    } else if (box.force === "expanded") {
      entry = { cost: computeExpanded(), decision: "expanded", childMult: mult * box.n };
    } else {
      const collapsedCost = computeCollapsed();
      const expandedCost = computeExpanded();
      entry =
        collapsedCost <= expandedCost
          ? { cost: collapsedCost, decision: "collapsed", childMult: 1 }
          : { cost: expandedCost, decision: "expanded", childMult: mult * box.n };
    }

    if (byMult === undefined) {
      byMult = new Map();
      memo.set(box, byMult);
    }
    byMult.set(mult, entry);
    return entry;
  };

  const decisions = new Map<string, Decision>();
  const assignDecisions = (box: CandidateBox, mult: number): void => {
    const entry = dp(box, mult);
    decisions.set(box.id, entry.decision);
    for (const child of box.children) assignDecisions(child, entry.childMult);
  };

  let totalBits = 0;
  for (const root of sorted) {
    totalBits += dp(root, 1).cost;
    assignDecisions(root, 1);
  }
  return { decisions, totalBits, rawBits: rawCost(sorted) };
}
