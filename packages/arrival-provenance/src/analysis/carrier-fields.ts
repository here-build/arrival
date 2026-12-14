/**
 * The dag `:fields` point-edge map, derived STATICALLY from the trace — the SOLE source
 * of the per-edge field pins. It reads the auto-bound lineage carrier rather than walking
 * any runtime field-point registry:
 *
 *   for each consumer source-point, classify its ARGUMENT sub-expressions (`classify` stops
 *   at the source head — lineage.ts's `isRosettaIn` cut — so the whole call would be inert; the keyword
 *   plucks live in the args), collect the `field` nodes, and resolve each auto-bound to
 *   `{ base: producer-ids, key }`. Fold to `Map<"producer>consumer", Set<field>>` —
 *   `traceToStatechart` reads this function's output directly (`statechart.ts`).
 *
 * ADDITIVE + flag-gated: returns an EMPTY map when no `AutoBindings` sidecar is attached
 * (`trace.withAutoBindings()` is the flag), so a trace built without one carries no `:fields`.
 * `traceToStatechart` defaults to this reader unconditionally (an explicit `opts.fieldEdges`
 * override exists only for tests).
 *
 * SLOT SCOPING: each field node's slots resolve ONLY against auto-bindings recorded within the
 * CONSUMER point's invocation subtree (`subtreeIds`), NOT the global first-match — so two
 * consumers reading the same slot name bind to their OWN producer, and a looped consumer's
 * iterations each bind their own (unioned per cell by the statechart's fan-collapse).
 * GENESIS: `collectFieldNodes` implements the field-projection absorption rule — a keyword plucked
 * off a fresh constructor (`(:a (list (:b x)))`) does NOT pin the upstream producer (only the inner
 * `:b` that reaches it does), guarded by `hasKeywordField`.
 * KNOWN GAPS (corpus-gated `it.todo`): (1) an INLINE-SOURCE pluck `(:k (car (infer …)))`
 * loses its pin — the operator slot `infer` carries no provenance so it never auto-binds (the
 * symbol-bound `(:k (car x))` form works). (2) an `(@ x :k)` membrane read pins where the
 * keyword-only runtime `accessorField` (trace.ts) recognizes nothing — the carrier is the faithful side.
 */
import {
  bindingEntries,
  chain,
  classify,
  clauseElements,
  fieldResolve,
  headOf,
  isPair,
  isSymbol,
  slotsOf,
  symSourceName,
  type Bindings,
  type Classifier,
  type LineageNode,
  type AutoBindings,
  type EvalTrace,
  type Invocation,
} from "@here.build/arrival/provenance";

import { FANOUT_OPS, LET_FORMS, loweredOf } from "./forms.js";

// The AST type `classify` actually accepts — derived from its own signature (via indexed
// access) rather than named, so this file never needs to import the value union directly.
type Ast = Parameters<typeof classify>[0];

/** The operand expressions of a call AST `(head a b c)` → `[a, b, c]`. */
export function operandsOf(node: unknown): Ast[] {
  const out: Ast[] = [];
  let n: unknown = isPair(node) ? node.cdr : null;
  while (isPair(n)) {
    out.push(n.car);
    n = n.cdr;
  }
  return out;
}

/** Does `n`'s subtree contain a KEYWORD field node? (A positional `car`/`index` step does not
 *  count — it never pins.) Implements the field-projection absorption rule: a keyword plucked
 *  off a value that ALREADY had a keyword plucked from it absorbs into the inner one. */
function hasKeywordField(n: LineageNode): boolean {
  switch (n.kind) {
    case "field":
      return "field" in n.step || hasKeywordField(n.child);
    case "pipe":
      return hasKeywordField(n.child);
    case "closure":
      return hasKeywordField(n.body);
    case "fan":
      return hasKeywordField(n.source) || (n.template ? hasKeywordField(n.template) : false);
    case "mux":
      return hasKeywordField(n.selector) || n.arms.some(hasKeywordField);
    case "merge":
    case "opaque":
    case "sink":
    case "binder":
      return n.children.some(hasKeywordField);
    default:
      return false; // leaf / source / literal
  }
}

/** The KEYWORD `field` nodes in a classified skeleton that actually PIN — i.e. whose base
 *  reaches a producer with NO intervening keyword field. A keyword plucked off an already-plucked
 *  value ABSORBS into the inner one (a nested `(:a (:b x))` collapses to the innermost key `b`,
 *  origin P) — so the outer key pins nothing new on the producer. This guards the
 *  GENESIS over-pin `(:a (list (:b x)))`: `:a` is plucked off a fresh constructor, not the producer
 *  `:b` reaches, so only `:b` pins. A positional `car`/`index` field (key=null) never pins; we
 *  don't collect it, but we still descend its child for deeper keyword plucks. */
function collectFieldNodes(n: LineageNode, out: LineageNode[] = []): LineageNode[] {
  switch (n.kind) {
    case "field":
      if ("field" in n.step && !hasKeywordField(n.child)) out.push(n);
      collectFieldNodes(n.child, out);
      break;
    case "pipe":
      collectFieldNodes(n.child, out);
      break;
    case "closure":
      collectFieldNodes(n.body, out);
      break;
    case "fan":
      collectFieldNodes(n.source, out);
      if (n.template) collectFieldNodes(n.template, out);
      break;
    case "mux":
      collectFieldNodes(n.selector, out);
      n.arms.forEach((a) => collectFieldNodes(a, out));
      break;
    case "merge":
    case "opaque":
    case "sink":
    case "binder":
      n.children.forEach((ch) => collectFieldNodes(ch, out));
      break;
    default:
      // leaf / source / literal carry no pluck.
      break;
  }
  return out;
}

/** Every invocation id in a consumer point's SUBTREE (itself + transitive children). A field
 *  pluck's symbol resolution is recorded under the child invocation that read it (e.g. the `car`
 *  invocation), which is a descendant of the consumer point — so this is the scope to resolve the
 *  pluck's slots against, isolating each consumer from another that reads the same slot name. */
export function subtreeIds(root: Invocation): Set<number> {
  const ids = new Set<number>();
  const stack: Invocation[] = [root];
  while (stack.length > 0) {
    const n = stack.pop()!;
    ids.add(n.id);
    for (const c of n.children) stack.push(c);
  }
  return ids;
}

/**
 * Assemble a `Bindings` for a skeleton's free LEAF/SOURCE `slots`, resolved ONLY against
 * auto-bindings recorded WITHIN a consumer point's invocation `scope` (its `subtreeIds`) — the
 * per-value, per-consumer grounding both the carrier's `fieldResolve` and the lineage producer
 * need. Distinct from `AutoBindings.bindingsFor` (global first-match): scoping to the consumer's
 * subtree keeps two consumers reading the same slot name bound to their OWN producer, and each
 * iteration of a looped consumer bound to its own (unioned per cell downstream).
 */
export function scopedBindings(auto: AutoBindings, scope: Set<number>, slots: Iterable<string>): Bindings {
  const b: Record<string, readonly number[]> = {};
  for (const slot of slots) {
    const ids = auto.producersFor(slot, (cands) => {
      const u = new Set<number>();
      for (const c of cands) if (scope.has(c.invocationId)) for (const x of c.ids) u.add(x);
      return [...u];
    });
    if (ids.length > 0) b[slot] = ids;
  }
  return b;
}

/** Leading op-symbol of a call AST `(head . args)` → its source name, else null. */
function headSymbol(node: unknown): string | null {
  if (!isPair(node)) return null;
  return isSymbol(node.car) ? symSourceName(node.car) : null;
}

function letBindingsOf(node: unknown): { name: string; valExpr: Ast }[] {
  const parts = operandsOf(node);
  if (parts.length === 0) return [];
  const bindingsNode = isSymbol(parts[0]) ? parts[1] : parts[0];
  const out: { name: string; valExpr: Ast }[] = [];
  for (const b of bindingEntries(bindingsNode)) {
    if (b.rest.length > 0) {
      out.push({ name: b.name, valExpr: b.rest[0] as Ast });
    }
  }
  return out;
}

function paramNamesOf(params: unknown): string[] {
  const names: string[] = [];
  if (isPair(params)) {
    let cur: unknown = params;
    while (isPair(cur)) {
      if (isSymbol(cur.car)) names.push(symSourceName(cur.car));
      cur = cur.cdr;
    }
    if (isSymbol(cur)) names.push(symSourceName(cur));
    return names;
  }
  if (isSymbol(params)) {
    names.push(symSourceName(params));
    return names;
  }
  const vec = params as { kind?: string; evalElements?: boolean; __vector__?: unknown[] } | null;
  if (vec !== null && typeof vec === "object" && vec.kind === "vector" && vec.evalElements === true) {
    for (const el of vec.__vector__ ?? []) {
      if (isSymbol(el)) names.push(symSourceName(el));
    }
  }
  return names;
}

function descendFindTarget(
  node: unknown,
  target: unknown,
  bound: ReadonlySet<string>,
  seen: Set<unknown>,
): Set<string> | null {
  if (node === null || typeof node !== "object" || seen.has(node)) return null;
  if (node === target || loweredOf(node) === target) {
    return new Set(bound);
  }
  seen.add(node);
  try {
    if (isPair(node)) {
      const head = isSymbol(node.car) ? symSourceName(node.car) : null;
      if (head === "quote") return null;

      if (head === "lambda" && isPair(node.cdr)) {
        const nextBound = new Set(bound);
        for (const p of paramNamesOf(node.cdr.car)) nextBound.add(p);
        for (const form of chain(node.cdr.cdr)) {
          const hit = descendFindTarget(form, target, nextBound, seen);
          if (hit !== null) return hit;
        }
        return null;
      }

      if (head !== null && LET_FORMS.has(head) && isPair(node.cdr)) {
        const items = chain(node.cdr);
        const isNamed = isSymbol(items[0]);
        const bindings = isNamed ? items[1] : items[0];
        const body = items.slice(isNamed ? 2 : 1);
        const entries = bindingEntries(bindings);
        const allNames = entries.map((e) => e.name);
        const nextBound = new Set(bound);
        if (isNamed && isSymbol(items[0])) nextBound.add(symSourceName(items[0]));

        if (head === "let") {
          for (const e of entries) {
            for (const init of e.rest) {
              const hit = descendFindTarget(init, target, bound, seen);
              if (hit !== null) return hit;
            }
          }
        } else if (head === "let*") {
          const seqBound = new Set(bound);
          for (const e of entries) {
            for (const init of e.rest) {
              const hit = descendFindTarget(init, target, seqBound, seen);
              if (hit !== null) return hit;
            }
            seqBound.add(e.name);
          }
        } else {
          const recBound = new Set(nextBound);
          for (const n of allNames) recBound.add(n);
          for (const e of entries) {
            for (const init of e.rest) {
              const hit = descendFindTarget(init, target, recBound, seen);
              if (hit !== null) return hit;
            }
          }
        }
        for (const n of allNames) nextBound.add(n);
        for (const form of body) {
          const hit = descendFindTarget(form, target, nextBound, seen);
          if (hit !== null) return hit;
        }
        return null;
      }

      if (head === "do" && isPair(node.cdr)) {
        const items = chain(node.cdr);
        const entries = bindingEntries(items[0], false);
        const nextBound = new Set(bound);
        for (const e of entries) {
          if (e.rest[0] !== undefined) {
            const hit = descendFindTarget(e.rest[0], target, bound, seen);
            if (hit !== null) return hit;
          }
          nextBound.add(e.name);
        }
        for (const e of entries) {
          if (e.rest[1] !== undefined) {
            const hit = descendFindTarget(e.rest[1], target, nextBound, seen);
            if (hit !== null) return hit;
          }
        }
        for (const restForm of items.slice(1)) {
          const els = clauseElements(restForm);
          if (els) {
            for (const x of els) {
              const hit = descendFindTarget(x, target, nextBound, seen);
              if (hit !== null) return hit;
            }
          } else {
            const hit = descendFindTarget(restForm, target, nextBound, seen);
            if (hit !== null) return hit;
          }
        }
        return null;
      }

      if (head === "guard" && isPair(node.cdr)) {
        const items = chain(node.cdr);
        if (isPair(items[0])) {
          const guardBound = new Set(bound);
          if (isSymbol(items[0].car)) guardBound.add(symSourceName(items[0].car));
          for (const cl of chain(items[0].cdr)) {
            for (const x of clauseElements(cl) ?? [cl]) {
              const hit = descendFindTarget(x, target, guardBound, seen);
              if (hit !== null) return hit;
            }
          }
        }
        for (const form of items.slice(1)) {
          const hit = descendFindTarget(form, target, bound, seen);
          if (hit !== null) return hit;
        }
        return null;
      }

      if (head === "try" && isPair(node.cdr)) {
        for (const item of chain(node.cdr)) {
          if (isPair(item) && isSymbol(item.car) && symSourceName(item.car) === "catch" && isPair(item.cdr)) {
            const catchBound = new Set(bound);
            const varSpec = item.cdr.car;
            if (isPair(varSpec) && isSymbol(varSpec.car)) catchBound.add(symSourceName(varSpec.car));
            for (const form of chain(item.cdr.cdr)) {
              const hit = descendFindTarget(form, target, catchBound, seen);
              if (hit !== null) return hit;
            }
            continue;
          }
          const hit = descendFindTarget(item, target, bound, seen);
          if (hit !== null) return hit;
        }
        return null;
      }

      if ((head === "cond" || head === "case") && isPair(node.cdr)) {
        const items = chain(node.cdr);
        if (head === "case" && items.length > 0) {
          const keyHit = descendFindTarget(items[0], target, bound, seen);
          if (keyHit !== null) return keyHit;
        }
        const start = head === "case" ? 1 : 0;
        for (const cl of items.slice(start)) {
          const els = clauseElements(cl);
          if (els) {
            const body = head === "case" ? els.slice(1) : els;
            for (const x of body) {
              const hit = descendFindTarget(x, target, bound, seen);
              if (hit !== null) return hit;
            }
          } else {
            const hit = descendFindTarget(cl, target, bound, seen);
            if (hit !== null) return hit;
          }
        }
        return null;
      }

      for (let cur: unknown = node; isPair(cur); cur = cur.cdr) {
        const hit = descendFindTarget(cur.car, target, bound, seen);
        if (hit !== null) return hit;
      }
      return null;
    }

    const vecOrDict = node as {
      kind?: string;
      evalElements?: boolean;
      __vector__?: unknown[];
      literalForms?: readonly unknown[];
    };
    const els =
      vecOrDict.kind === "vector" && vecOrDict.evalElements === true
        ? vecOrDict.__vector__
        : vecOrDict.kind === "dict"
          ? vecOrDict.literalForms
          : undefined;
    if (els !== undefined) {
      for (const el of els) {
        const hit = descendFindTarget(el, target, bound, seen);
        if (hit !== null) return hit;
      }
    }
    return null;
  } finally {
    seen.delete(node);
  }
}

interface LetTargetPlacement {
  /** Which entries of this `let` are in scope at `targetNode` (excluding any shadowed below). */
  visibleCount: number;
  /** Variable names shadowed by inner forms strictly below `letNode` along the path to `targetNode`. */
  innerShadowed: Set<string>;
}

/** Check whether `targetNode` lies lexically inside `letNode` (either an init or body),
 *  returning which bindings of `letNode` are visible and any inner parameter shadows. */
function lexicalPlacementInLet(letNode: unknown, targetNode: unknown): LetTargetPlacement | null {
  const head = headSymbol(letNode);
  if (head === null || !LET_FORMS.has(head) || !isPair(letNode)) return null;
  const items = operandsOf(letNode);
  const isNamed = isSymbol(items[0]);
  const bindingsNode = isNamed ? items[1] : items[0];
  const body = items.slice(isNamed ? 2 : 1);
  const entries = bindingEntries(bindingsNode);
  const seen = new Set<unknown>();

  for (let i = 0; i < entries.length; i++) {
    for (const init of entries[i]!.rest) {
      const hit = descendFindTarget(init, targetNode, new Set(), seen);
      if (hit !== null) {
        const visibleCount = head === "let" ? 0 : head === "let*" ? i : entries.length;
        return { visibleCount, innerShadowed: hit };
      }
    }
  }
  for (const form of body) {
    const hit = descendFindTarget(form, targetNode, new Set(), seen);
    if (hit !== null) {
      return { visibleCount: entries.length, innerShadowed: hit };
    }
  }
  return null;
}

export function letContextFor(
  inv: Invocation,
  classifier: Classifier,
): {
  subst: Map<string, LineageNode>;
  scopeForArg: (argExpr: Ast, baseScope: Set<number>) => { scope: Set<number>; roots: Invocation[] };
} {
  const ancestors: Invocation[] = [];
  for (let p = inv.parent; p !== null; p = p.parent) {
    if (LET_FORMS.has(headSymbol(p.node) ?? "")) ancestors.push(p);
  }
  ancestors.reverse();

  const subst = new Map<string, LineageNode>();
  const rhsInvByName = new Map<string, Invocation | undefined>();
  const depsByName = new Map<string, Set<string>>();

  for (const anc of ancestors) {
    const placement = lexicalPlacementInLet(anc.node, inv.node);
    if (placement === null) continue;
    const isSeq = headSymbol(anc.node) !== "let";
    const outerSubst = new Map(subst);
    const bindings = letBindingsOf(anc.node);
    for (let i = 0; i < placement.visibleCount && i < bindings.length; i++) {
      const { name, valExpr } = bindings[i]!;
      const rawSlots = slotsOf(classify(valExpr, classifier));
      const rhsNode = classify(valExpr, classifier, isSeq ? subst : outerSubst);
      const lowered = loweredOf(valExpr);
      const rhsInv = anc.children.find((c) => c.node === valExpr || c.node === lowered);
      if (collectFieldNodes(rhsNode).length > 0) {
        subst.set(name, rhsNode);
        rhsInvByName.set(name, rhsInv);
        depsByName.set(name, rawSlots);
      } else if (subst.has(name)) {
        subst.delete(name);
        rhsInvByName.delete(name);
        depsByName.delete(name);
      }
    }
    for (const shadowed of placement.innerShadowed) {
      subst.delete(shadowed);
      rhsInvByName.delete(shadowed);
      depsByName.delete(shadowed);
    }
  }

  const scopeForArg = (argExpr: Ast, baseScope: Set<number>): { scope: Set<number>; roots: Invocation[] } => {
    const loweredArg = loweredOf(argExpr);
    const argInv = inv.children.find((c) => c.node === argExpr || c.node === loweredArg);
    if (subst.size === 0) {
      return { scope: baseScope, roots: argInv ? [argInv] : [] };
    }
    const queue = [...slotsOf(classify(argExpr, classifier))];
    const visited = new Set<string>();
    const extraRoots: Invocation[] = [];
    while (queue.length > 0) {
      const s = queue.pop()!;
      if (visited.has(s)) continue;
      visited.add(s);
      const rInv = rhsInvByName.get(s);
      if (rInv) extraRoots.push(rInv);
      for (const dep of depsByName.get(s) ?? []) queue.push(dep);
    }
    if (extraRoots.length === 0) {
      return { scope: baseScope, roots: argInv ? [argInv] : [] };
    }
    const scope = new Set(baseScope);
    for (const rInv of extraRoots) {
      for (const id of subtreeIds(rInv)) scope.add(id);
    }
    return { scope, roots: [...(argInv ? [argInv] : []), ...extraRoots] };
  };

  return { subst, scopeForArg };
}

export function inlineSourceProducers(
  roots: readonly Invocation[],
  key: string,
  classifier: Classifier,
  consumer: number,
): number[] {
  const producers = new Set<number>();
  const stack: Invocation[] = [...roots];
  while (stack.length > 0) {
    const cur = stack.pop()!;
    if (cur.id === consumer || cur.isProvenancePoint) continue;
    const skel = classify(cur.node as Ast, classifier);
    if (skel.kind === "field" && "field" in skel.step && skel.step.field === key && !hasKeywordField(skel.child)) {
      const pStack: Invocation[] = [...cur.children];
      while (pStack.length > 0) {
        const p = pStack.pop()!;
        if (p.isProvenancePoint) {
          if (p.id !== consumer) producers.add(p.id);
        } else {
          pStack.push(...p.children);
        }
      }
      continue;
    }
    stack.push(...cur.children);
  }
  return [...producers];
}

/** Collect topmost provenance-point ids inside `roots` (excluding `consumer`) grouped by source op head. */
export function inlineSourcesByOp(roots: readonly Invocation[], consumer: number): Map<string, number[]> {
  const byOp = new Map<string, Set<number>>();
  const stack: Invocation[] = [...roots];
  while (stack.length > 0) {
    const cur = stack.pop()!;
    if (cur.id === consumer) continue;
    if (cur.isProvenancePoint) {
      const op = headOf(cur.node);
      (byOp.get(op) ?? byOp.set(op, new Set<number>()).get(op)!).add(cur.id);
      continue;
    }
    stack.push(...cur.children);
  }
  const out = new Map<string, number[]>();
  for (const [op, ids] of byOp) out.set(op, [...ids]);
  return out;
}

type ClassifierMeta = NonNullable<ReturnType<Classifier["metaOf"]>>;

const TRACE_SOURCE_META: ClassifierMeta = Object.freeze({
  effectful: true,
  outputOrigin: "all-source",
  sink: false,
  callables: Object.freeze([]),
  parallelizing: false,
  outOfTime: false,
});

const TRACE_FAN_META: ClassifierMeta = Object.freeze({
  effectful: false,
  outputOrigin: "all-pipe",
  sink: false,
  callables: Object.freeze([]),
  parallelizing: true,
  outOfTime: false,
});

/**
 * A `Classifier` derived from the TRACE — no env, no caller-supplied source list. The source ops
 * (`metaOf(op).outputOrigin === "all-source"`) are exactly the head-symbols of the run's
 * provenance-point invocations: under schema-first provenance, a rosetta mints unless declared
 * pure pipe, so the trace's points ARE the sources that actually fired (http/sql/db included;
 * new sources automatic) — this is a fact READ OFF THE TRACE (what actually crossed the membrane
 * at runtime), not a caller-injected heuristic (`provenance/lineage-classifier-from-env.ts` reads
 * the same declaration-driven spirit off the env instead). This is what lets the dag self-serve
 * the carrier — the SOLE `:fields` source — with nothing wired in
 * (no env source-registry seam exists).
 */
export function classifierFromTrace(trace: EvalTrace): Classifier {
  const sources = new Set<string>();
  for (const inv of trace.invocationLog) {
    if (!inv.isProvenancePoint) continue;
    const head = headSymbol(inv.node);
    if (head !== null) sources.add(head);
  }
  return {
    metaOf: (op) => (sources.has(op) ? TRACE_SOURCE_META : FANOUT_OPS.has(op) ? TRACE_FAN_META : undefined),
  };
}

/**
 * The statechart's `:fields` source: `Map<"producer>consumer", Set<field>>`. Empty when no
 * `AutoBindings` sidecar is attached (so a trace built without it carries no `:fields`). The
 * classifier defaults to `classifierFromTrace` — the trace self-describes its sources, so the dag
 * needs no env or source list.
 */
export function carrierFieldEdges(
  trace: EvalTrace,
  classifier: Classifier = classifierFromTrace(trace),
): Map<string, Set<string>> {
  const out = new Map<string, Set<string>>();
  const auto = trace.autoBindings;
  if (!auto) return out; // flag OFF — the carrier contributes nothing

  for (const inv of trace.invocationLog) {
    if (!inv.isProvenancePoint) continue; // consumers are the source-points (infer/effect calls)
    const consumer = inv.id;
    const baseScope = subtreeIds(inv); // resolve this consumer's slots only against ITS subtree's bindings
    const { subst, scopeForArg } = letContextFor(inv, classifier);
    for (const argExpr of operandsOf(inv.node)) {
      const { scope, roots } = scopeForArg(argExpr, baseScope);
      for (const fieldNode of collectFieldNodes(classify(argExpr, classifier, subst))) {
        const { base, key } = fieldResolve(fieldNode, scopedBindings(auto, scope, slotsOf(fieldNode)));
        if (key === null) continue; // positional-forward (car / index) — no pin (D-v02-4)
        const producers = base.length > 0 ? base : inlineSourceProducers(roots, key, classifier, consumer);
        for (const producer of producers) {
          if (producer === consumer) continue; // self-edge — a mid-flight artifact (matches statechart.ts:176)
          const edge = `${producer}>${consumer}`;
          (out.get(edge) ?? out.set(edge, new Set<string>()).get(edge)!).add(key);
        }
      }
    }
  }
  return out;
}
