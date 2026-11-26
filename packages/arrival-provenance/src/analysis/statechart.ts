/**
 * trace → causal statechart model (pure; no React, no layout engine).
 *
 * This is the data behind the flows-debugging view (the studio's `TraceGraph`):
 * a call-stack view renders `Invocation.ancestors()` — the dynamic CALL STACK
 * ("how the interpreter got here"); this renders `Invocation.provenance` — the
 * CAUSALITY ("what caused this"). Different graph entirely.
 *
 * Operates on a plain `PlainTrace` snapshot (see trace-snapshot.ts), not the live
 * trace — the snapshot decouples the O(n²) traversal below from a still-mutating
 * trace. `traceToStatechart` keeps its `EvalTrace` signature and snapshots
 * internally, so callers are unaffected.
 *
 * ── why the edge rule looks indirect ────────────────────────────────────────
 * Every `(infer …)` invocation is a provenance point, so its OWN `.provenance`
 * is the singleton `{self.id}` (an intentional override of the union rule below)
 * — that tells you nothing about what flowed IN. The inputs live one level down:
 * an infer's argument sub-expressions are its `.children`, and each child's
 * `.provenance` already encodes its whole subtree (the union rule propagates
 * upward at every exit). So the set of upstream infers feeding X is
 * `⋃ child.provenance` over X's direct children. Every id in that union is
 * necessarily another provenance point's id — non-points never put their own id
 * into a provenance set — so the union is exactly X's upstream-infer set.
 *
 * ── why the loop falls out for free ─────────────────────────────────────────
 * Collapsing invocations by Pair identity (the same AST node entered N times)
 * gives the ×N iteration/fan-out stack. Across a tail-recursive loop, iter-k's
 * reflect feeds iter-(k+1)'s react, so the collapsed react/reflect cells form a
 * 2-cycle: the layer-increasing edge is the within-iteration flow, the
 * layer-non-increasing edge is the `↺` loop-back. We classify edges by that
 * layer comparison instead of detecting "this is a loop" structurally.
 *
 * NOT YET MODELLED (v0): region NESTING. A ×3 persona fan-out sitting inside a
 * ×K loop collapses to one cell with count 3K — the two axes are conflated.
 * Distinguishing parallel-region-within-loop-region needs a mark hierarchy and
 * is a v1 follow-up; this v0 is the flat collapsed causal DAG.
 */
import type { APair } from "@here.build/arrival/reflect-internals";
import type { SchemeValue } from "@here.build/arrival";

import { carrierFieldEdges } from "./carrier-fields.js";
import { effectivePointSite } from "./forms.js";
import { isSymbol, snapshotTrace, symSourceName, type PlainInv, type EvalTrace } from "@here.build/arrival/provenance";

export type EdgeKind = "forward" | "loopback";

export interface ChartNode {
  /** Representative invocation id (the lowest id among the collapsed group). */
  id: number;
  /** Iteration/fan-out count — how many invocations share this AST node. */
  count: number;
  /** Lamport causal depth: longest upstream infer chain. 0 = source. */
  layer: number;
  /** Display label — the form's leading symbol, e.g. `infer/chat`. */
  label: string;
}

export interface ChartEdge {
  from: number;
  to: number;
  /** `forward` = within-iteration dataflow; `loopback` = the `↺` back-edge. */
  kind: EdgeKind;
  /**
   * Field-qualified provenance: the producer's output fields the consumer
   * actually plucked off this edge — `["verdict"]` for an edge whose consumer
   * read `(:verdict producer-result)`. Absent when the whole value flowed
   * unprojected (no keyword accessor between producer and consumer). This is
   * the per-property "pin" of the blueprint wire — read FORWARD it is which
   * output of the producer feeds the consumer; read BACKWARD it is the field
   * whose declaration a go-to-source jump should land on.
   *
   * Spec-derived, not editorial: a field appears here ONLY where it was
   * genuinely projected (a pluck site exists), so the graph can never claim a
   * property was used that the source never touched. v0 captures accessors
   * LEXICALLY NESTED in the consumer's argument subtree (the dominant pattern,
   * incl. `(infer … (:verdict (other-infer)))`); projection routed through an
   * intermediate `define`/`let` binding is not yet attributed (needs the field
   * to ride on the value, parallel to provenance — the v1 follow-up).
   */
  fields?: string[];
}

export interface Statechart {
  nodes: ChartNode[];
  edges: ChartEdge[];
  /** Number of Lamport layers (max layer + 1); 0 if empty. */
  layerCount: number;
}

/** Leading symbol of a form, e.g. `(infer/chat …)` → `"infer/chat"`. Falls back
 *  to `"?"` for shapes without a symbol head (rare for tracked infer nodes). */
function leadingSymbol(node: APair<SchemeValue, SchemeValue>): string {
  const head = (node as { car: unknown }).car;
  return isSymbol(head) ? symSourceName(head) : "?";
}

/**
 * Resolve a provenance id to its real producer point. Under FORWARD (the field-point
 * mint is retired) a value read across the structured-output membrane forwards the
 * producer's own point rather than a field-point that truncates to it — so a
 * provenance id is a producer point iff `points` holds it. A non-point id (only
 * possible mid-flight, before the producer resolved) yields null. The per-edge field
 * PINS are supplied separately by the carrier (`carrierFieldEdges`, step 5).
 */
function resolvePoint(points: Map<number, PlainInv>, u: number): { origin: number } | null {
  return points.has(u) ? { origin: u } : null;
}

/**
 * Extract the causal statechart from a finished (or in-flight) trace. Reads only
 * provenance-point invocations (the `(infer …)` calls — the "meaningful events"
 * the meta-plane cares about); intermediate plumbing invocations are folded into
 * the edge computation but never become nodes.
 *
 * `:fields` pins come from the static carrier (`carrierFieldEdges`, step 5) now that
 * the field-point mint is retired — `resolvePoint` (step 2) is plain identity (a
 * `(:field …)` projection forwards the producer's point, so a provenance id IS its
 * producer point; there is no `.field` half to walk). `opts.fieldEdges` lets a caller
 * pass an explicit `Map<"producer>consumer", Set<field>>` instead (tests supply a
 * curated map); same key-space (producer/consumer POINT ids), so the cell-lift in
 * step 5 is unchanged.
 */
export function traceToStatechart(trace: EvalTrace, opts: { fieldEdges?: Map<string, Set<string>> } = {}): Statechart {
  // Snapshot the trace into plain Sets/arrays once so the traversal below reads an
  // immutable view decoupled from any in-flight trace mutations.
  const snap = snapshotTrace(trace);

  // 1. Gather every provenance-point invocation, indexed by id.
  const points = new Map<number, PlainInv>();
  for (const inv of snap.invocations) {
    if (inv.isProvenancePoint) points.set(inv.id, inv);
  }
  if (points.size === 0) return { nodes: [], edges: [], layerCount: 0 };

  // 2. Uncollapsed causal edges (upstream infer id → this infer id). Each input
  //    provenance id resolves to a real producer point. (A non-point that resolves
  //    to nothing — only possible mid-flight — is dropped.) The per-edge field PINS
  //    are supplied separately by the carrier (`carrierFieldEdges`, step 5).
  const symbolsOf = new Map<number, Iterable<ReadonlySet<number>>>();
  for (const rec of trace.records.values()) {
    for (const inv of rec.bindings) {
      if (inv.isProvenancePoint && inv.symbolContributions) symbolsOf.set(inv.id, inv.symbolContributions);
    }
  }
  const upstream = new Map<number, Set<number>>();
  for (const [id, inv] of points) {
    const ups = new Set<number>();
    const take = (u: number): void => {
      const r = resolvePoint(points, u);
      if (r && r.origin !== id) ups.add(r.origin);
    };
    for (const child of inv.children) {
      for (const u of child.provenance) take(u);
    }
    for (const s of symbolsOf.get(id) ?? []) {
      for (const u of s) take(u);
    }
    upstream.set(id, ups);
  }

  // 3. Lamport layer per invocation = longest upstream chain in real DAG
  //    topological order (note: enter-minted `id` runs outer→inner on nested
  //    calls, opposite of dataflow, so ascending `id` cannot be used).
  const layerOf = new Map<number, number>();
  const visitState = new Map<number, 1 | 2>(); // 1 = active path (cycle guard), 2 = done
  const computeLayer = (id: number): number => {
    const cached = layerOf.get(id);
    if (cached !== undefined) return cached;
    if (visitState.get(id) === 1) return 0;
    visitState.set(id, 1);
    let layer = 0;
    for (const u of upstream.get(id)!) {
      if (visitState.get(u) === 1) continue;
      layer = Math.max(layer, computeLayer(u) + 1);
    }
    visitState.set(id, 2);
    layerOf.set(id, layer);
    return layer;
  };
  for (const id of [...points.keys()].sort((a, b) => a - b)) computeLayer(id);

  // 4. Collapse by Pair identity (projected via effectivePointSite for `.prompt`
  //    points) → one cell per AST node. Representative = lowest id; cell layer = lowest member layer.
  const cellByNode = new Map<
    APair<SchemeValue, SchemeValue>,
    { rep: number; count: number; layer: number; label: string }
  >();
  const cellIdOf = new Map<number, number>(); // invocation id → representative id
  for (const [id, inv] of points) {
    const node = effectivePointSite(inv).node;
    let cell = cellByNode.get(node);
    if (!cell) {
      cell = { rep: id, count: 0, layer: layerOf.get(id)!, label: leadingSymbol(node) };
      cellByNode.set(node, cell);
    }
    cell.count += 1;
    if (id < cell.rep) cell.rep = id;
    cell.layer = Math.min(cell.layer, layerOf.get(id)!);
  }
  for (const [id, inv] of points) cellIdOf.set(id, cellByNode.get(effectivePointSite(inv).node)!.rep);

  const nodes: ChartNode[] = [...cellByNode.values()].map((c) => ({
    id: c.rep,
    count: c.count,
    layer: c.layer,
    label: c.label,
  }));
  const layerByCell = new Map(nodes.map((n) => [n.id, n.layer]));

  // 5. Lift the per-point pins onto cell-edges: many point-edges collapse onto one
  //    cell-edge (a fan-out producer, a tail-recursive loop), so the field set unions
  //    across them. The pins come from the carrier (`carrierFieldEdges` reproduces them
  //    statically from the trace — the field-point mint that once supplied them is
  //    retired), unless an explicit `opts.fieldEdges` override is passed (tests).
  const fieldsByCellEdge = new Map<string, Set<string>>();
  const pinSource = opts.fieldEdges ?? carrierFieldEdges(trace);
  for (const [pointEdge, fields] of pinSource) {
    const [producer, consumer] = pointEdge.split(">").map(Number) as [number, number];
    const cellKey = `${cellIdOf.get(producer)!}>${cellIdOf.get(consumer)!}`;
    const set = fieldsByCellEdge.get(cellKey) ?? fieldsByCellEdge.set(cellKey, new Set()).get(cellKey)!;
    for (const f of fields) set.add(f);
  }

  // 6. Lift edges to cells, dedupe, and classify by layer: a non-increasing edge
  //    is the loop-back (iter k → iter k+1 collapsed onto the same cells).
  const seen = new Set<string>();
  const edges: ChartEdge[] = [];
  for (const [id, ups] of upstream) {
    const to = cellIdOf.get(id)!;
    for (const u of ups) {
      const from = cellIdOf.get(u)!;
      const key = `${from}>${to}`;
      if (seen.has(key)) continue;
      seen.add(key);
      const kind: EdgeKind = layerByCell.get(from)! < layerByCell.get(to)! ? "forward" : "loopback";
      const fields = fieldsByCellEdge.get(key);
      edges.push(fields ? { from, to, kind, fields: [...fields].sort() } : { from, to, kind });
    }
  }

  const layerCount = nodes.reduce((m, n) => Math.max(m, n.layer + 1), 0);
  return { nodes, edges, layerCount };
}

/**
 * Causal reachability over the chart's directed edges, ignoring `kind` — a
 * `loopback` edge (iter-k → iter-k+1) is a real causal edge, so changing a node
 * genuinely re-fires what its loop-back reaches. Cycles (the react⇄reflect tight
 * loop) terminate via the visited set; in a cycle a node's two cones overlap,
 * which is the honest answer (the loop is mutually entangled). Self is never
 * included in the returned set.
 *
 * `forward` = blast radius ("what re-fires if I change X"); `backward` = the
 * causal why ("what produced X").
 */
function cone(chart: Statechart, startId: number, direction: "forward" | "backward"): Set<number> {
  const adj = new Map<number, number[]>();
  for (const e of chart.edges) {
    const [from, to] = direction === "forward" ? [e.from, e.to] : [e.to, e.from];
    (adj.get(from) ?? adj.set(from, []).get(from)!).push(to);
  }
  const out = new Set<number>();
  const queue = [startId];
  while (queue.length > 0) {
    for (const next of adj.get(queue.shift()!) ?? []) {
      if (next === startId || out.has(next)) continue;
      out.add(next);
      queue.push(next);
    }
  }
  return out;
}

/** Blast radius: every node that re-fires if the given node changes. */
export const forwardCone = (chart: Statechart, id: number): Set<number> => cone(chart, id, "forward");

/** Causal why: every node whose output flowed into the given node. */
export const backwardCone = (chart: Statechart, id: number): Set<number> => cone(chart, id, "backward");
