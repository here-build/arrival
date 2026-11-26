/**
 * LOOP WIREFRAMING. Two independent halves live here:
 *
 *  1. Pure, GraphBuilder-free PARSING of `do`'s surface shape — `(do ((var init
 *     step?)…) (test result…) body…)`. Mirrors `../lineage.js`'s `classifyDo`
 *     (same raw-Pair walk, same R7RS default-step rule) rather than the evaluator's
 *     `normalizeBindings`/`normalizeClause` — this is a STATIC pre-execution read,
 *     same category as that file's own header note ("a bracket-clause surface is a
 *     known gap, untested by any corpus today"). `builder.ts`'s `GraphBuilder`
 *     consumes these to build a `do` binder's interior (deep private-state access
 *     — `addNode`/`emitWire`/`walkDropped`/`emitEgress` — keeps that construction a
 *     `GraphBuilder` method; this file supplies only the shape).
 *
 *     Named-let needs no equivalent extractor: its shape is the ordinary `let`
 *     binding-list `letEntries` (builder.ts) already parses, plus the loop name —
 *     `buildNamedLetBinder` reads both directly.
 *
 *  2. `reachableNodes` — a backward reachability walk over ONE `WireframeGraph`,
 *     carrying an explicit visited-set. `../lineage.js`'s `walk()` earns
 *     termination FOR FREE from classify()'s finite downward structural recursion
 *     (its own header: "no `LineageNode` object can reach itself through
 *     `.children`/`.child`" — an object-identity argument). A `WireframeGraph`
 *     node is addressed by ARRAY INDEX, not by the object-identity tree classify()
 *     builds, and a `binder.interior` graph contains a genuine BACKEDGE (`recur`)
 *     alongside the very designated nodes its ingress wires reference — so a
 *     traversal over this shape does not inherit classify()'s free acyclicity
 *     proof and must earn termination directly. The wireframe-builder law rows
 *     (`__tests__/wireframe-builder.test.ts`) exercise this both over a REAL loop
 *     interior (a DAG today — terminates trivially) and over a SYNTHETIC
 *     index-level cycle (the honest proof the guard is load-bearing, not
 *     decorative).
 *
 *  3. `reachableNodesForDemand` — the SAME backward walk, GRADED by demand:
 *     `"value"` reproduces `reachableNodes` exactly (every ingress wire is followed,
 *     tagged or not); `"count"` follows a wire only if it carries `builder.ts`'s
 *     `factTagOf` TAG **or** is a `fan` node's own container-source wire (the
 *     STRUCTURAL PRODUCER — the PROXIED/PROVENANCED container-fact discipline says
 *     a fan's container ALWAYS contributes to its result's length fact, so this wire
 *     is never "element" even though it carries no fact tag itself: its consumer is
 *     the fan, not a length-verb). Every OTHER untagged wire is pruned WHOLESALE the
 *     instant it would be expanded, never contributing a node to the returned set —
 *     a count-demand cone traverses fact wires ONLY, touching ZERO element wires,
 *     made structural: mirrors `../lineage.js`'s retrospective
 *     `countCone`/`walk`'s `countOnly` knob, whose fan arm calls `walk(n.source, …)`
 *     UNCONDITIONALLY and only prunes the per-element TRANSFORM when
 *     `countOnly && lengthPreserving`. The prospective graph never had a wire for
 *     that transform to begin with (I5: a fan's callback body is a PRIVATE
 *     interior, never spliced into the enclosing graph) — so the fan-source carve-
 *     out above is this walk's one needed departure from "tag-only," and it is the
 *     WHOLE departure. `reachableNodes` is kept as the un-graded call (every
 *     existing caller) for `"value"` demand, byte-stable.
 */
import { bindingEntries, clauseElements } from "../surface.js";
import type { WireframeGraph } from "./types.js";

/** One `do` binding: `(var init step?)`. `step` is NEVER absent in the returned
 *  shape — R7RS: an omitted step has "the same effect as if `(<variable> <init>
 *  <variable>)` had been written," i.e. the var carries its OWN current binding
 *  forward unchanged; that default is expressed here as `binding.car` ITSELF (the
 *  same `ASymbol` the var name came from), so a caller wiring `step` through the
 *  interior's ordinary `emitWire` resolves it exactly like any other variable read
 *  — no synthetic node, no special case. */
export interface DoBinding {
  readonly name: string;
  readonly init: unknown;
  readonly step: unknown;
}

/** Parse `do`'s binding-list datum `((var init step?)…)` into `DoBinding[]`. A
 *  malformed entry (not `(sym …)`) is skipped — mirrors `classifyDo`'s own
 *  tolerance (walks whatever bindings ARE well-formed; a caller building a graph
 *  from a malformed program has bigger problems than this parser catching it). */
export function parseDoBindings(bindingList: unknown): DoBinding[] {
  // Bracket entries `[var init step?]` read like paren ones (`normalizeBindings`' twin);
  // the whole-list bracket form is a runtime door for `do`, so it yields nothing here.
  return bindingEntries(bindingList, false)
    .filter((b) => b.rest.length > 0)
    .map((b) => ({
      name: b.name,
      init: b.rest[0],
      step: b.rest.length > 1 ? b.rest[1] : b.symbol, // R7RS default: carry the var itself
    }));
}

export interface DoClause {
  readonly test: unknown;
  readonly resultForms: readonly unknown[];
}

/** The empty clause (a malformed/absent `do` clause) — no test, no result forms;
 *  `buildDoBinder` treats this as "the loop never wireframes a terminal egress." */
export const EMPTY_DO_CLAUSE: DoClause = { test: undefined, resultForms: [] };

export function parseDoClause(clause: unknown): DoClause {
  const parts = clauseElements(clause); // bracket `[test result…]` ≡ paren clause
  if (parts === undefined || parts.length === 0) return EMPTY_DO_CLAUSE;
  return { test: parts[0], resultForms: parts.slice(1) };
}

/** Every node index reachable backward from `from` within one `WireframeGraph`.
 *  Follows ingress wires (`consumer.node` → `paramRefs` of kind `"node"`).
 *  Carries its own visited-set: the graph is index-addressed and may cycle. */
export function reachableNodes(graph: WireframeGraph, from: number): ReadonlySet<number> {
  return reachableNodesForDemand(graph, from, "value");
}

/** The demand grade: `"value"` follows every ingress wire; `"count"` follows only a
 *  wire the builder tagged `fact` PLUS a fan's own container-source wire (see this
 *  file's header, item 3, and `builder.ts`'s `factTagOf`). */
export type DemandGrade = "value" | "count";

function isCountStructuralProducer(node: WireframeGraph["nodes"][number] | undefined, slot: string): boolean {
  if (node === undefined) return false;
  if (node.kind === "mux" || node.kind === "guard" || node.kind === "binder") return true;
  if (node.kind !== "fan") return false;
  if (slot.startsWith("source")) return true;
  return !node.lengthPreserving && (slot === "fn" || slot.startsWith("capture:"));
}

/** `reachableNodes`, graded by demand. Same visited-set discipline as the ungraded walk.
 *  `"count"` follows `fact` tags plus fan structural producers and mux/guard/binder control-flow wires. */
export function reachableNodesForDemand(graph: WireframeGraph, from: number, demand: DemandGrade): ReadonlySet<number> {
  const visited = new Set<number>();
  const stack: number[] = [from];
  while (stack.length > 0) {
    const idx = stack.pop() as number;
    if (visited.has(idx)) continue; // the termination guard — without it, a cyclic
    visited.add(idx); // index topology sends this loop into unbounded iteration.
    const expanding = graph.nodes[idx];
    for (const w of graph.wires) {
      if (w.consumer.node !== idx) continue;
      if (demand === "count" && w.fact === undefined && !isCountStructuralProducer(expanding, w.consumer.slot)) {
        continue;
      }
      for (const ref of w.paramRefs) {
        if (ref.kind === "node" && !visited.has(ref.node)) stack.push(ref.node);
      }
    }
  }
  return visited;
}
