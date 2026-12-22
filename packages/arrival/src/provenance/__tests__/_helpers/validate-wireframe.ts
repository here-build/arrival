/**
 * Wireframe structural validator — the closure-nodes invariant (P17): every slot param of every
 * wire is BOUND at the level that reads it.
 *
 *   main                : slot params ⊆ `declaredIngress` (default ∅ — a closed program)
 *   define template     : slot params ⊆ template.params
 *   closure.template    : slot params ⊆ params ∪ {rest} ∪ captures
 *   fan.template        : slot params ⊆ elementParams ∪ captures
 *   binder.interior     : slot params ⊆ binder.params ∪ captures
 *
 * and the capture/guard wiring is complete: every declared capture has EXACTLY ONE
 * `capture:<name>` wire in the enclosing graph (and no stray ones); a guard has exactly one
 * `body` wire and the `selector{k}`/`arm{k}` wires its clause count implies.
 *
 * Findings, not throws: a law asserts `unboundSlots(program)` is empty.
 */
import type { WireframeGraph, WireframeNode, WireframeProgram } from "../../wireframe/types.js";

export interface UnboundSlot {
  /** Path of the graph the finding sits in (`main`, `template:f`, `main/#3:closure`, …). */
  readonly graph: string;
  /** Index of the offending wire in that graph's `wires` (-1 for a node-level wiring finding). */
  readonly wire: number;
  /** The unbound slot name, or a `capture:<name>` / `body` / `selector{k}` / `arm{k}` wiring finding. */
  readonly name: string;
}

export interface UnboundSlotsOptions {
  /** Main-program ingress names the run's environment legitimately binds. Default ∅. */
  readonly declaredIngress?: ReadonlySet<string>;
}

/** The interior graph a node owns, with the names that bind it, or undefined. */
function interiorOf(
  node: WireframeNode,
): { graph: WireframeGraph; bound: readonly string[]; captures: readonly string[] } | undefined {
  switch (node.kind) {
    case "closure":
      return node.template === undefined
        ? undefined
        : {
            graph: node.template,
            bound: [...node.params, ...(node.rest === undefined ? [] : [node.rest]), ...node.captures],
            captures: node.captures,
          };
    case "fan":
      return node.template === undefined
        ? undefined
        : {
            graph: node.template,
            bound: [
              ...(node.elementParams ?? []),
              ...(node.elementRest === undefined ? [] : [node.elementRest]),
              ...node.captures,
            ],
            captures: node.captures,
          };
    case "binder":
      return { graph: node.interior, bound: [...node.params, ...node.captures], captures: node.captures };
    default:
      return undefined;
  }
}

function validateCaptureWires(
  into: readonly { readonly consumer: { readonly slot: string } }[],
  declared: ReadonlySet<string>,
  here: string,
  out: UnboundSlot[],
  preSeeded: ReadonlySet<string> = new Set(),
): void {
  const seen = new Set<string>(preSeeded);
  for (const name of declared) {
    const n = into.filter((w) => w.consumer.slot === `capture:${name}`).length;
    if (n !== 1 && !seen.has(`capture:${name}`)) {
      seen.add(`capture:${name}`);
      out.push({ graph: here, wire: -1, name: `capture:${name}` });
    }
  }
  for (const w of into) {
    if (w.consumer.slot.startsWith("capture:")) {
      const capName = w.consumer.slot.slice("capture:".length);
      if (!declared.has(capName) && !seen.has(w.consumer.slot)) {
        seen.add(w.consumer.slot);
        out.push({ graph: here, wire: -1, name: w.consumer.slot });
      }
    }
  }
}

function validateGuardNode(
  node: Extract<WireframeNode, { kind: "guard" }>,
  into: readonly { readonly consumer: { readonly slot: string } }[],
  here: string,
  out: UnboundSlot[],
): void {
  if (into.filter((w) => w.consumer.slot === "body").length !== 1) out.push({ graph: here, wire: -1, name: "body" });
  for (let k = 0; k < node.clauses; k++) {
    if (into.filter((w) => w.consumer.slot === `arm${k}`).length !== 1) {
      out.push({ graph: here, wire: -1, name: `arm${k}` });
    }
  }
  const selCounts = new Map<number, number>();
  let invalidSel = false;
  for (const w of into) {
    if (!w.consumer.slot.startsWith("selector")) continue;
    const suffix = w.consumer.slot.slice("selector".length);
    if (/^\d+$/.test(suffix)) {
      const idx = Number(suffix);
      selCounts.set(idx, (selCounts.get(idx) ?? 0) + 1);
    } else {
      out.push({ graph: here, wire: -1, name: w.consumer.slot });
      invalidSel = true;
    }
  }
  for (const [k, count] of selCounts) {
    if (count !== 1 || k >= node.clauses) out.push({ graph: here, wire: -1, name: `selector${k}` });
  }
  if (invalidSel) return;
  const minSelectors = node.op === "try" ? node.clauses : Math.max(0, node.clauses - 1);
  const checkUpTo = selCounts.size > 0 ? Math.max(minSelectors, Math.max(...selCounts.keys()) + 1) : minSelectors;
  for (let k = 0; k < checkUpTo; k++) {
    if (!selCounts.has(k)) out.push({ graph: here, wire: -1, name: `selector${k}` });
  }
}

export function unboundSlots(program: WireframeProgram, opts: UnboundSlotsOptions = {}): UnboundSlot[] {
  const out: UnboundSlot[] = [];

  const check = (graph: WireframeGraph, path: string, bound: ReadonlySet<string>): void => {
    graph.wires.forEach((w, wi) => {
      for (const ref of w.paramRefs) {
        if (ref.kind === "slot" && !bound.has(ref.name)) out.push({ graph: path, wire: wi, name: ref.name });
      }
    });
    graph.nodes.forEach((node, ni) => {
      const here = `${path}/#${ni}:${node.kind}`;
      const into = graph.wires.filter((w) => w.consumer.node === ni);
      const interior = interiorOf(node);
      if (interior !== undefined) {
        validateCaptureWires(into, new Set(interior.captures), here, out);
        check(interior.graph, here, new Set(interior.bound));
      } else if (node.kind === "closure" && node.ref?.kind === "define") {
        const tpl = program.templates.get(node.ref.name);
        if (tpl === undefined) {
          out.push({ graph: here, wire: -1, name: `define:${node.ref.name}` });
          validateCaptureWires(into, new Set(node.captures), here, out);
        } else {
          const tplCaps = new Set(tpl.captures);
          const nodeCaps = new Set(node.captures);
          const pre = new Set<string>();
          for (const name of tplCaps) {
            if (!nodeCaps.has(name)) {
              pre.add(`capture:${name}`);
              out.push({ graph: here, wire: -1, name: `capture:${name}` });
            }
          }
          for (const name of nodeCaps) {
            if (!tplCaps.has(name)) {
              pre.add(`capture:${name}`);
              out.push({ graph: here, wire: -1, name: `capture:${name}` });
            }
          }
          validateCaptureWires(into, tplCaps, here, out, pre);
        }
      } else if (node.kind === "closure" || node.kind === "template-ref") {
        const declared = new Set(
          node.kind === "closure" ? node.captures : (program.templates.get(node.name)?.captures ?? []),
        );
        if (node.kind === "template-ref" && !program.templates.has(node.name)) {
          out.push({ graph: here, wire: -1, name: `template:${node.name}` });
        }
        validateCaptureWires(into, declared, here, out);
      }
      if (node.kind === "guard") validateGuardNode(node, into, here, out);
      if (node.kind === "field" && into.filter((w) => w.consumer.slot === "value").length !== 1) {
        out.push({ graph: here, wire: -1, name: "value" });
      }
    });
  };

  check(program.main, "main", opts.declaredIngress ?? new Set());
  for (const [name, t] of program.templates) {
    check(
      t.graph,
      `template:${name}`,
      new Set([...t.params, ...(t.rest === undefined ? [] : [t.rest]), ...(t.captures ?? [])]),
    );
  }
  return out;
}
